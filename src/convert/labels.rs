//! Writing names and label sets: sanitizing, escaping and hashing attributes.

use std::fmt::Write;
use std::hash::{DefaultHasher, Hasher};

use opentelemetry::{Array, Key, KeyValue, Value};
use rustc_hash::FxHasher;
use ufmt::uWrite;

/// The labels the converter writes itself. A point attribute must not be
/// written under one of these names.
const RESERVED_LABELS: [&str; 3] = ["le", "otel_scope_name", "otel_scope_version"];

/// The reserved labels that a label set must not take, and the labels of the
/// set that are exempt.
#[derive(Clone, Copy)]
pub(super) struct Reserved {
    /// bit `i` is set if `RESERVED_LABELS[i]` is reserved
    pub(super) labels: u8,
    /// how many labels at the end of the set the converter adds itself
    pub(super) own: usize,
}

impl Reserved {
    /// the bit of `le`
    pub(super) const LE: u8 = 0b001;
    /// the bits of `otel_scope_name` and `otel_scope_version`
    pub(super) const SCOPE: u8 = 0b110;
    /// Every attribute may be written as it is.
    pub(super) const NONE: Self = Self { labels: 0, own: 0 };
}

/// An attribute that would be written under a reserved label.
pub(super) struct Shadowing<'a> {
    /// the key of the attribute
    pub(super) key: &'a str,
    /// the reserved label it would be written as
    pub(super) label: &'static str,
}

/// Write the attribute string for attrs. Does not write curly braces.
pub(super) fn write_attrs<'a, I: Iterator<Item = &'a KeyValue>, U: uWrite>(
    f: &mut U,
    attrs: I,
) -> Result<(), U::Error> {
    write_attrs_with(f, &mut LabelScratch::default(), attrs, Reserved::NONE).map(drop)
}

/// Like [`write_attrs`], but reuses `scratch`, so the per-point writers
/// allocate nothing new. Writes nothing and returns the first attribute that
/// would take a `reserved` label.
pub(super) fn write_attrs_with<'a, I: Iterator<Item = &'a KeyValue>, U: uWrite>(
    f: &mut U,
    scratch: &mut LabelScratch,
    attrs: I,
    reserved: Reserved,
) -> Result<Option<Shadowing<'a>>, U::Error> {
    write_attrs_tuple(f, scratch, attrs.map(|kv| (&kv.key, &kv.value)), reserved)
}

/// One label while a label set is written: its original key and its value.
type Label<'a> = (&'a Key, &'a Value);

/// How many key plans a [`LabelScratch`] keeps.
const CACHED_PLANS: usize = 4;

/// Reusable buffers for writing one label set.
#[derive(Default)]
pub(super) struct LabelScratch {
    /// the plans of recent key sets, most recently used first
    plans: [KeyPlan; CACHED_PLANS],
    /// the hash of each key of the label set being written
    key_hashes: Vec<u64>,
    /// for each key of the plan, the index of its label in the label set being written
    label_of: Vec<usize>,
    /// the memory of a `Vec<Label>`, kept empty between label sets
    labels: Vec<(usize, usize)>,
}

#[cfg(test)]
impl LabelScratch {
    /// The keys of each cached plan, back to back.
    pub(super) fn cached_keys(&self) -> Vec<&str> {
        self.plans.iter().map(|plan| plan.keys.as_str()).collect()
    }
}

// The label list reuses the memory of `LabelScratch::labels`, so both
// element types must have the same layout.
const _: () = {
    assert!(size_of::<Label<'static>>() == size_of::<(usize, usize)>());
    assert!(align_of::<Label<'static>>() == align_of::<(usize, usize)>());
};

/// The label names of one label set and the order they are written in. The
/// points of one metric usually share their keys, though not their order, so
/// the plan of one label set serves the next, and only the values are
/// rendered again.
#[derive(Default)]
struct KeyPlan {
    /// the sum of the key hashes, which does not depend on the order of the keys
    hash: u64,
    /// the hash of each key
    key_hashes: Vec<u64>,
    /// the original keys, back to back
    keys: String,
    /// where each key ends in `keys`
    key_ends: Vec<usize>,
    /// the sanitized label names, back to back, in key order
    names: String,
    /// where each name ends in `names`
    name_ends: Vec<usize>,
    /// the indices of the keys, sorted by label name and then by key
    order: Vec<usize>,
    /// the keys written as a reserved label, with the bits of those labels
    reserved_keys: Vec<(usize, u8)>,
}

/// The `i`-th piece of `text`, where `ends` holds where each piece ends.
fn piece<'t>(text: &'t str, ends: &[usize], i: usize) -> &'t str {
    let start = if i == 0 { 0 } else { ends[i - 1] };
    &text[start..ends[i]]
}

impl KeyPlan {
    /// Whether `labels` have exactly the keys of this plan, in the same order.
    fn fits(&self, labels: &[Label<'_>]) -> bool {
        self.key_ends.len() == labels.len()
            && labels
                .iter()
                .enumerate()
                .all(|(i, (key, _))| piece(&self.keys, &self.key_ends, i) == key.as_str())
    }

    /// Computes the key hashes of this plan when they have not been cached yet.
    /// Plans matched only in order skip hashing.
    fn ensure_hashes(&mut self) {
        if self.key_hashes.len() == self.key_ends.len() {
            return;
        }
        self.key_hashes.clear();
        let mut sum = 0_u64;
        for k in 0..self.key_ends.len() {
            let h = key_hash(piece(&self.keys, &self.key_ends, k));
            self.key_hashes.push(h);
            sum = sum.wrapping_add(h);
        }
        self.hash = sum;
    }

    /// Stores already-computed key hashes for this plan, so a later out-of-order
    /// match does not hash the plan's keys again.
    fn set_hashes(&mut self, hash: u64, key_hashes: &[u64]) {
        self.hash = hash;
        self.key_hashes.clear();
        self.key_hashes.extend_from_slice(key_hashes);
    }

    /// Whether `labels` have exactly the keys of this plan, in any order. If
    /// so, `label_of[k]` becomes the index of the label with the `k`-th key.
    ///
    /// `hash` and `key_hashes` belong to `labels`. They only select
    /// candidates: the keys themselves decide, so a collision cannot misplace
    /// a label. The caller must ensure this plan's hashes are populated via
    /// [`Self::ensure_hashes`].
    fn place(
        &self,
        labels: &[Label<'_>],
        hash: u64,
        key_hashes: &[u64],
        label_of: &mut Vec<usize>,
    ) -> bool {
        let count = labels.len();
        if self.hash != hash || self.key_ends.len() != count {
            return false;
        }
        label_of.clear();
        label_of.resize(count, usize::MAX);
        let plan_hashes = &self.key_hashes[..count];
        let label_of = &mut label_of[..count];
        for (i, ((key, _), &key_hash)) in labels.iter().zip(key_hashes).enumerate() {
            let Some((k, _)) = plan_hashes.iter().enumerate().find(|&(k, &h)| {
                h == key_hash
                    && label_of[k] == usize::MAX
                    && piece(&self.keys, &self.key_ends, k) == key.as_str()
            }) else {
                return false;
            };
            label_of[k] = i;
        }
        true
    }

    /// The first of the leading `attributes` labels that would be written as
    /// one of the `reserved` labels. `index` maps each key index of this plan
    /// to its position in `labels`.
    // om[impl labels.unique] - an attribute must not repeat a label the converter adds
    fn shadowing<'a>(
        &self,
        labels: &[Label<'a>],
        index: impl Fn(usize) -> usize,
        attributes: usize,
        reserved: u8,
    ) -> Option<Shadowing<'a>> {
        let (i, bits) = self
            .reserved_keys
            .iter()
            .map(|&(k, bits)| (index(k), bits & reserved))
            .filter(|&(i, bits)| bits != 0 && i < attributes)
            .min_by_key(|&(i, _)| i)?;
        let key: &'a Key = labels[i].0;
        Some(Shadowing {
            key: key.as_str(),
            label: RESERVED_LABELS[bits.trailing_zeros() as usize],
        })
    }

    /// Writes `labels` in this plan's order. `index` maps each key index of
    /// this plan to its position in `labels`.
    fn write<U: uWrite>(
        &self,
        f: &mut U,
        labels: &[Label<'_>],
        index: impl Fn(usize) -> usize,
    ) -> Result<(), U::Error> {
        let mut previous_name: Option<&str> = None;
        for &k in &self.order {
            let name = piece(&self.names, &self.name_ends, k);
            if previous_name == Some(name) {
                // c[impl mattrs.key-sanitize.collisions] - values of one label are joined with `;`
                f.write_char(';')?;
            } else {
                if previous_name.is_some() {
                    f.write_str("\",")?;
                }
                f.write_str(name)?;
                f.write_str("=\"")?;
            }
            // c[impl mattrs.type-conversion] - non-string values are stringified
            // c[impl attrs.stringify] - as opentelemetry-sdk's `Value::as_str` does
            write_escaped_value(f, labels[index(k)].1)?;
            previous_name = Some(name);
        }
        if previous_name.is_some() {
            f.write_char('"')?;
        }
        Ok(())
    }

    /// Makes this the plan of the keys of `labels`.
    fn rebuild(&mut self, labels: &[Label<'_>]) {
        self.hash = 0;
        self.key_hashes.clear();
        self.keys.clear();
        self.key_ends.clear();
        self.names.clear();
        self.name_ends.clear();
        // Reserving once saves the reallocations of a plan's first use.
        let key_bytes = labels.iter().map(|(key, _)| key.as_str().len()).sum();
        self.keys.reserve(key_bytes);
        self.key_ends.reserve(labels.len());
        self.names.reserve(key_bytes);
        self.name_ends.reserve(labels.len());
        for (key, _) in labels {
            self.keys.push_str(key.as_str());
            self.key_ends.push(self.keys.len());
            let Ok(()) =
                write_sanitized_name(&mut self.names, key.as_str(), NameKind::AttributeLabel);
            self.name_ends.push(self.names.len());
        }
        self.reserved_keys.clear();
        for k in 0..labels.len() {
            let name = piece(&self.names, &self.name_ends, k);
            let bits = RESERVED_LABELS
                .iter()
                .enumerate()
                .filter(|(_, label)| name == **label)
                .fold(0, |bits, (i, _)| bits | 1 << i);
            if bits != 0 {
                self.reserved_keys.push((k, bits));
            }
        }
        self.order.clear();
        self.order.extend(0..labels.len());
        let (names, name_ends) = (&self.names, &self.name_ends);
        // c[impl mattrs.key-sanitize.collisions] - colliding labels become adjacent,
        // in the order of their original keys
        self.order.sort_unstable_by(|&a, &b| {
            piece(names, name_ends, a)
                .cmp(piece(names, name_ends, b))
                .then_with(|| labels[a].0.cmp(labels[b].0))
        });
    }
}

/// A fast, non-cryptographic hash of `key`.
fn key_hash(key: &str) -> u64 {
    let mut hasher = FxHasher::default();
    hasher.write(key.as_bytes());
    hasher.finish()
}

/// Moves the plan for the keys of `labels` to the front of `plans`. If no plan
/// has these keys, the least recently used plan is rebuilt for them.
///
/// Returns whether the labels are in a different order than the keys of the
/// front plan. In that case, `label_of[k]` is the index of the label with the
/// `k`-th key.
fn select_plan(
    plans: &mut [KeyPlan; CACHED_PLANS],
    labels: &[Label<'_>],
    key_hashes: &mut Vec<u64>,
    label_of: &mut Vec<usize>,
) -> bool {
    // Exact key order is tried on all plans first, because it needs no hashing.
    if let Some(i) = plans.iter().position(|plan| plan.fits(labels)) {
        plans[..=i].rotate_right(1);
        return false;
    }

    let mut hash = None;
    for i in 0..plans.len() {
        if plans[i].key_ends.len() != labels.len() {
            continue;
        }
        let hash = *hash.get_or_insert_with(|| {
            key_hashes.clear();
            key_hashes.extend(labels.iter().map(|(key, _)| key_hash(key.as_str())));
            key_hashes
                .iter()
                .fold(0, |sum, h| u64::wrapping_add(sum, *h))
        });
        plans[i].ensure_hashes();
        if plans[i].place(labels, hash, key_hashes, label_of) {
            plans[..=i].rotate_right(1);
            return true;
        }
    }

    plans.rotate_right(1);
    plans[0].rebuild(labels);
    if let Some(hash) = hash {
        plans[0].set_hashes(hash, key_hashes);
    }
    false
}

/// Turns an empty `Vec<T>` into an empty `Vec<V>`. The standard library
/// collects a mapped `vec::IntoIter` in place when `T` and `V` have the same
/// layout, so the memory is reused and nothing is allocated.
fn recycle<T, V>(mut vec: Vec<T>) -> Vec<V> {
    vec.clear();
    vec.into_iter()
        .map(|_| -> V { unreachable!("the vector is empty") })
        .collect()
}

pub(super) fn write_attrs_tuple<'a, I: Iterator<Item = Label<'a>>, U: uWrite>(
    f: &mut U,
    scratch: &mut LabelScratch,
    attrs: I,
    reserved: Reserved,
) -> Result<Option<Shadowing<'a>>, U::Error> {
    // c[impl mattrs.to-labels] - attribute keys/values are emitted as label name/value pairs
    let mut labels: Vec<Label<'a>> = recycle(std::mem::take(&mut scratch.labels));
    labels.extend(attrs);
    let LabelScratch {
        plans,
        key_hashes,
        label_of,
        ..
    } = scratch;

    let reordered = select_plan(plans, &labels, key_hashes, label_of);
    let plan = &plans[0];

    let attributes = labels.len().saturating_sub(reserved.own);
    let shadowing = if reordered {
        plan.shadowing(&labels, |k| label_of[k], attributes, reserved.labels)
    } else {
        plan.shadowing(&labels, |k| k, attributes, reserved.labels)
    };
    if let Some(shadowing) = shadowing {
        scratch.labels = recycle(labels);
        return Ok(Some(shadowing));
    }

    if reordered {
        plan.write(f, &labels, |k| label_of[k])?;
    } else {
        plan.write(f, &labels, |k| k)?;
    }
    scratch.labels = recycle(labels);
    Ok(None)
}

/// Calculates a hash of the [`KeyValue`] pairs which is invariant under reordering of the [`KeyValue`]s within the [`Iterator`].
pub(super) fn hash_attrs<'a, I: Iterator<Item = &'a KeyValue>>(attrs: I) -> u64 {
    let mut hash = 0;
    for kv in attrs {
        let mut hasher = DefaultHasher::default();
        hasher.write(kv.key.as_str().as_bytes());
        // The type tells apart values that stringify alike, such as 1 and "1".
        hasher.write_u8(value_type(&kv.value));
        write!(HashWriter(&mut hasher), "{}", kv.value).expect("hashing cannot fail");
        hash ^= hasher.finish(); // XOR to be order-invariant
    }
    hash
}

/// Feeds formatted text into a hasher. [`DefaultHasher::write`] hashes a stream
/// of bytes, so the pieces hash like the whole text.
struct HashWriter<'h>(&'h mut DefaultHasher);

impl Write for HashWriter<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.write(s.as_bytes());
        Ok(())
    }
}

/// A number for each type of attribute value.
fn value_type(value: &Value) -> u8 {
    match value {
        Value::Bool(_) => 0,
        Value::I64(_) => 1,
        Value::F64(_) => 2,
        Value::String(_) => 3,
        Value::Array(Array::Bool(_)) => 4,
        Value::Array(Array::I64(_)) => 5,
        Value::Array(Array::F64(_)) => 6,
        Value::Array(Array::String(_)) => 7,
        _ => 8,
    }
}

/// Writes `value` escaped, as [`Value::as_str`] renders it, but without
/// allocating: non-string values are formatted straight into `f`.
pub(super) fn write_escaped_value<U: uWrite>(f: &mut U, value: &Value) -> Result<(), U::Error> {
    if let Value::String(value) = value {
        return write_escaped(f, value.as_str());
    }
    let mut writer = EscapingWriter { f, error: None };
    match write!(writer, "{value}") {
        Ok(()) => Ok(()),
        Err(std::fmt::Error) => Err(writer.error.expect("only the output can fail")),
    }
}

/// Escapes formatted text into a [`uWrite`]. It keeps the output's error,
/// because [`Write`] can only report [`std::fmt::Error`].
struct EscapingWriter<'f, U: uWrite> {
    f: &'f mut U,
    error: Option<U::Error>,
}

impl<U: uWrite> Write for EscapingWriter<'_, U> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        write_escaped(self.f, s).map_err(|error| {
            self.error = Some(error);
            std::fmt::Error
        })
    }
}

/// Writes to `f` the contents of `value` as an escaped string. Does not put quotes around the value.
/// The chars to escape are `\`, `"` and `\n`.
// om[impl escaping.chars]
pub(super) fn write_escaped<U: uWrite>(f: &mut U, value: &str) -> Result<(), U::Error> {
    #[inline]
    fn next_escape_char(bytes: &[u8]) -> Option<usize> {
        memchr::memchr3(b'\\', b'"', b'\n', bytes)
    }

    let mut bytes = value.as_bytes();

    while let Some(next_escape) = next_escape_char(bytes) {
        let (head, tail) = bytes.split_at(next_escape);
        f.write_str(str::from_utf8(head).expect("escapable chars should be on a char boundary"))?;
        match tail[0] {
            b'\\' => f.write_str("\\\\"),
            b'"' => f.write_str("\\\""),
            b'\n' => f.write_str("\\n"),
            _ => unreachable!("next_escape_char should find one of the 3 escapable chars"),
        }?;
        bytes = &tail[1..];
    }
    // om[impl strings.utf8] - strings are written as valid UTF-8
    f.write_str(str::from_utf8(bytes).expect("escaped string should be valid utf-8"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NameKind {
    Metric,
    AttributeLabel,
}

/// Write `name` as an OpenMetrics metrics name, replacing any illegal characters with underscore according to the
/// [spec](https://github.com/open-telemetry/opentelemetry-specification/blob/v1.45.0/specification/compatibility/prometheus_and_openmetrics.md#metric-metadata-1).
// c[impl metadata.name-sanitize]
// c[impl mattrs.key-sanitize]
// om[related labels.reserved] - a leading illegal character is sanitized to
// a `_` prefix (e.g. `1.label` -> `_1_label`), producing an underscore-leading
// label name that technically violates om[labels.reserved]; accepted deviation,
// matching the opentelemetry-prometheus reference impl.
pub(super) fn write_sanitized_name<U: uWrite>(
    f: &mut U,
    name: &str,
    kind: NameKind,
) -> Result<(), U::Error> {
    // Multiple consecutive `_` characters MUST be replaced with a single `_` character
    let mut previous_was_underscore = false;
    // The name must not start with a digit
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        f.write_char('_')?;
        previous_was_underscore = true;
    }
    // Allowed characters are written in runs, one `write_str` per run. They are
    // all ASCII, so scanning bytes is enough: the bytes of a multi-byte char are
    // all invalid and collapse into one `_`, and every run boundary sits next to
    // an ASCII byte, which is always a char boundary.
    let mut run_start = 0;
    for (i, &byte) in name.as_bytes().iter().enumerate() {
        // Allowed characters are `a-z A-Z 0-9 : _`, except for ':' in labels
        // Invalid characters in the metric name MUST be replaced with the `_` character.
        if byte.is_ascii_alphanumeric() || (byte == b':' && kind == NameKind::Metric) {
            if previous_was_underscore {
                run_start = i;
                previous_was_underscore = false;
            }
        } else if !previous_was_underscore {
            f.write_str(&name[run_start..i])?;
            f.write_char('_')?;
            previous_was_underscore = true;
        }
    }
    if !previous_was_underscore {
        f.write_str(&name[run_start..])?;
    }
    Ok(())
}
