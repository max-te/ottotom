//! Benchmarks for the OpenMetrics conversion.
//!
//! Installs a global allocator that never grows an allocation in place, so that
//! buffer-growth costs show up in the measurements instead of hiding behind
//! `realloc`. That needs `unsafe`, which the workspace otherwise denies.
#![allow(unsafe_code, clippy::missing_panics_doc)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::rc::Rc;

use opentelemetry_sdk::metrics::data::ResourceMetrics;
use ottotom::convert::{Config, WriteOpenMetrics};
use ottotom_testsupport::resource_metrics::{
    counter_metrics, gauge_metrics, histogram_metrics, make_large_test_metrics, make_test_metrics,
    shuffled_counter_metrics,
};
use ottotom_testsupport::service_metrics::make_service_metrics;
use tango_bench::{Benchmark, IntoBenchmarks, benchmark_fn, tango_benchmarks};

/// Number of distinct attribute sets used by the scaling benchmarks.
const POINT_COUNTS: [usize; 3] = [16, 256, 2048];

/// Fixes glibc's malloc thresholds, which it otherwise adapts while running.
///
/// The output of `histogram/2048` is a few MiB. Depending on the thresholds at
/// that moment, its memory either stays in the heap or goes back to the kernel
/// after each iteration and is page-faulted in again, which costs about twice
/// as much. Which of the two a run gets is arbitrary, and in a comparison one
/// side can get the slow one.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn pin_malloc_thresholds() {
    use std::ffi::c_int;

    const M_TRIM_THRESHOLD: c_int = -1;
    const M_MMAP_THRESHOLD: c_int = -3;
    /// The largest mmap threshold glibc accepts on 64-bit targets.
    const MMAP_THRESHOLD: c_int = 32 << 20;
    const TRIM_THRESHOLD: c_int = 1 << 30;

    unsafe extern "C" {
        fn mallopt(param: c_int, value: c_int) -> c_int;
    }

    // SAFETY: `mallopt` only reads its two integer arguments, and no
    // benchmark has run yet.
    let accepted = unsafe {
        mallopt(M_MMAP_THRESHOLD, MMAP_THRESHOLD) == 1
            && mallopt(M_TRIM_THRESHOLD, TRIM_THRESHOLD) == 1
    };
    assert!(accepted, "glibc rejected the malloc thresholds");
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn pin_malloc_thresholds() {}

#[must_use]
pub fn benchmarks() -> impl IntoBenchmarks {
    pin_malloc_thresholds();
    let mut all = vec![
        // Full conversion of a small, mixed set of metrics into a fresh String.
        benchmark_fn("small_to_string", |b| {
            let metrics = Rc::new(make_test_metrics());
            b.iter(move || black_box(&metrics).to_openmetrics_string().unwrap())
        }),
        // Full conversion of the large mixed metric set into a fresh String.
        benchmark_fn("large_to_string", |b| {
            let metrics = Rc::new(make_large_test_metrics());
            b.iter(move || black_box(&metrics).to_openmetrics_string().unwrap())
        }),
        // Conversion into an already allocated buffer, as done by the exporter.
        benchmark_fn("large_into_reused_buffer", |b| {
            let metrics = Rc::new(make_large_test_metrics());
            let mut buffer = String::new();
            b.iter(move || {
                buffer.clear();
                black_box(&metrics).write_as_openmetrics(black_box(&mut buffer))
            })
        }),
        // Full conversion of the metrics of one pod of a web service, which has
        // many metrics of every kind, units, and attributes in no fixed order.
        benchmark_fn("service_to_string", |b| {
            let metrics = Rc::new(make_service_metrics());
            b.iter(move || black_box(&metrics).to_openmetrics_string().unwrap())
        }),
        // The same conversion into a reused buffer, as done by the exporter.
        benchmark_fn("service_into_reused_buffer", |b| {
            let metrics = Rc::new(make_service_metrics());
            let mut buffer = String::new();
            b.iter(move || {
                buffer.clear();
                black_box(&metrics).write_as_openmetrics(black_box(&mut buffer))
            })
        }),
        // Same payload, but with the `otel_scope_info` and `target_info` metrics disabled.
        benchmark_fn("large_without_scope_and_target_info", |b| {
            let metrics = Rc::new(make_large_test_metrics());
            let config = Config::builder()
                .scope_info_enabled(false)
                .target_info_enabled(false)
                .build();
            b.iter(move || {
                black_box(&metrics)
                    .to_openmetrics_string_with_config(black_box(config))
                    .unwrap()
            })
        }),
    ];
    all.extend(scaling_benchmarks());
    all
}

/// Monotonic sums, gauges and histograms, each scaled by the number of
/// attribute sets.
fn scaling_benchmarks() -> Vec<Benchmark> {
    let mut benchmarks = Vec::new();
    for &points in &POINT_COUNTS {
        benchmarks.push(benchmark_fn(
            format!("counter/{points}"),
            scale_bench(counter_metrics(points)),
        ));
        benchmarks.push(benchmark_fn(
            format!("counter_shuffled_labels/{points}"),
            scale_bench(shuffled_counter_metrics(points)),
        ));
        benchmarks.push(benchmark_fn(
            format!("gauge/{points}"),
            scale_bench(gauge_metrics(points)),
        ));
        benchmarks.push(benchmark_fn(
            format!("histogram/{points}"),
            scale_bench(histogram_metrics(points)),
        ));
    }
    benchmarks
}

fn scale_bench<M: tango_bench::Metric + 'static>(
    metrics: ResourceMetrics,
) -> impl FnMut(tango_bench::Bencher<M>) -> Box<dyn tango_bench::ErasedSampler> {
    let metrics = Rc::new(metrics);
    move |b| {
        let metrics = metrics.clone();
        b.iter(move || black_box(&metrics).to_openmetrics_string().unwrap())
    }
}

tango_benchmarks!(benchmarks());

#[global_allocator]
static GLOBAL: NeverGrowInPlaceAllocator = NeverGrowInPlaceAllocator;

struct NeverGrowInPlaceAllocator;

unsafe impl GlobalAlloc for NeverGrowInPlaceAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe {
            System.dealloc(ptr, layout);
        }
    }
}
