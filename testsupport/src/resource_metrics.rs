use crate::reader::TestMetricsReader;
use opentelemetry::metrics::{Meter, MeterProvider};
use opentelemetry::{InstrumentationScope, KeyValue};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::metrics::data::ResourceMetrics;
use opentelemetry_sdk::metrics::reader::MetricReader;
use opentelemetry_sdk::metrics::{SdkMeterProvider, Temporality};

/// Builds a meter provider fed by a manual reader and collects whatever the
/// `record` closure has instrumented into a [`ResourceMetrics`] snapshot.
///
/// The resource is built with [`Resource::builder_empty`] so the payload is
/// independent of the environment (`OTEL_RESOURCE_ATTRIBUTES`), keeping test
/// and benchmark measurements comparable.
pub fn collect_metrics(record: impl FnOnce(&Meter)) -> ResourceMetrics {
    collect_metrics_with_temporality(Temporality::Cumulative, record)
}

/// Like [`collect_metrics`], but the reader requests `temporality` for every
/// instrument kind.
pub fn collect_metrics_with_temporality(
    temporality: Temporality,
    record: impl FnOnce(&Meter),
) -> ResourceMetrics {
    let reader = TestMetricsReader::with_temporality(temporality);
    let meter_provider = SdkMeterProvider::builder()
        .with_resource(
            Resource::builder_empty()
                .with_service_name("ottotom-testsupport")
                .build(),
        )
        .with_reader(reader.clone())
        .build();
    let meter = meter_provider.meter_with_scope(
        InstrumentationScope::builder("ottotom.bench")
            .with_version("0.1.0")
            .with_attributes([KeyValue::new("scopek", "scopev")])
            .build(),
    );

    record(&meter);

    let mut metrics = ResourceMetrics::default();
    reader.collect(&mut metrics).unwrap();
    metrics
}

/// Like [`collect_metrics`], but with one meter per scope in `scopes`, passed
/// to `record` in the same order.
pub fn collect_from_scopes(
    scopes: impl IntoIterator<Item = InstrumentationScope>,
    record: impl FnOnce(&[Meter]),
) -> ResourceMetrics {
    let reader = TestMetricsReader::default();
    let meter_provider = SdkMeterProvider::builder()
        .with_resource(
            Resource::builder_empty()
                .with_service_name("ottotom-testsupport")
                .build(),
        )
        .with_reader(reader.clone())
        .build();
    let meters: Vec<Meter> = scopes
        .into_iter()
        .map(|scope| meter_provider.meter_with_scope(scope))
        .collect();

    record(&meters);

    let mut metrics = ResourceMetrics::default();
    reader.collect(&mut metrics).unwrap();
    metrics
}

/// A monotonic sum named `http.server.requests`, scaled to `points` distinct
/// attribute sets.
pub fn counter_metrics(points: usize) -> ResourceMetrics {
    collect_metrics(|meter| {
        let counter = meter
            .u64_counter("http.server.requests")
            .with_unit("s")
            .with_description("Number of handled requests")
            .build();
        for i in 0..points {
            counter.add(
                42 * i as u64,
                &[
                    KeyValue::new("http.route", format!("/api/v1/resource/{i}")),
                    KeyValue::new("http.response.status_code", 200),
                ],
            );
        }
    })
}

/// A monotonic sum named `http.server.requests` with eight attributes per
/// point, scaled to `points` distinct attribute sets. Every point lists its
/// attributes in another order, as call sites that build them independently
/// would.
pub fn shuffled_counter_metrics(points: usize) -> ResourceMetrics {
    const KEYS: [&str; 8] = [
        "http.route",
        "http.request.method",
        "http.response.status_code",
        "server.address",
        "url.scheme",
        "network.protocol.version",
        "user_agent.original",
        "deployment.environment",
    ];
    collect_metrics(|meter| {
        let counter = meter
            .u64_counter("http.server.requests")
            .with_unit("s")
            .with_description("Number of handled requests")
            .build();
        // A fixed linear congruential generator keeps the orders reproducible.
        let mut state = 1_u32;
        for i in 0..points {
            let mut attributes: Vec<KeyValue> = KEYS
                .iter()
                .enumerate()
                // Only the first value is unique, so the attribute sets differ.
                .map(|(k, key)| KeyValue::new(*key, format!("{key}-{}", i % (k * 3 + 1))))
                .collect();
            attributes[0] = KeyValue::new(KEYS[0], format!("/api/v1/resource/{i}"));
            for j in (1..attributes.len()).rev() {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                attributes.swap(j, (state >> 16) as usize % (j + 1));
            }
            counter.add(42 * i as u64, &attributes);
        }
    })
}

/// A gauge named `system.memory.utilization`, scaled to `points` distinct
/// attribute sets.
pub fn gauge_metrics(points: usize) -> ResourceMetrics {
    collect_metrics(|meter| {
        let gauge = meter
            .f64_gauge("system.memory.utilization")
            .with_description("Memory utilization")
            .build();
        for i in 0..points {
            gauge.record(
                4.2 * i as f64,
                &[KeyValue::new("system.device", format!("dev{i}"))],
            );
        }
    })
}

/// A histogram named `http.server.duration`, scaled to `points` distinct
/// attribute sets.
pub fn histogram_metrics(points: usize) -> ResourceMetrics {
    collect_metrics(|meter| {
        let histogram = meter
            .f64_histogram("http.server.duration")
            .with_unit("s")
            .with_description("Request duration")
            .build();
        for i in 0..points {
            histogram.record(
                4.22 / (i + 1) as f64,
                &[
                    KeyValue::new("http.route", format!("/api/v1/resource/{i}")),
                    KeyValue::new("http.request.method", "GET"),
                ],
            );
        }
    })
}

pub fn make_test_metrics() -> ResourceMetrics {
    let reader = TestMetricsReader::default();
    let meter_provider = SdkMeterProvider::builder()
        .with_resource(
            Resource::builder()
                .with_service_name("ottotom-testsupport")
                .build(),
        )
        .with_reader(reader.clone())
        .build();
    let meter = meter_provider.meter_with_scope(
        InstrumentationScope::builder("meter.1")
            .with_version("0.0.1")
            .with_schema_url("http://example.com/schema")
            .with_attributes([KeyValue::new("scopek", "scopev")])
            .build(),
    );

    let gauge = meter
        .f64_gauge("f64.gauge")
        .with_description("A \"gauge\"\nFor testing")
        .build();
    gauge.record(4.2, &[KeyValue::new("kk", "v1")]);
    gauge.record(4.22, &[KeyValue::new("kk", "v1")]);
    gauge.record(4.23, &[KeyValue::new("kk", "v2")]);

    let counter = meter.u64_counter("u64.counter").with_unit("s").build();
    counter.add(125, &[]);

    let hist = meter.f64_histogram("histo").build();
    hist.record(0.0, &[]);
    hist.record(1.3, &[]);
    hist.record(1.4, &[]);
    hist.record(13.0, &[]);

    let mut metrics = ResourceMetrics::default();
    reader.collect(&mut metrics).unwrap();

    metrics
}

pub fn make_large_test_metrics() -> ResourceMetrics {
    let reader = TestMetricsReader::default();
    let meter_provider = SdkMeterProvider::builder()
        .with_reader(reader.clone())
        .build();
    let meter = meter_provider.meter("meter.1");

    let gauge = meter
        .f64_gauge("f64.gauge")
        .with_description("A \"gauge\"\nFor testing")
        .build();
    for i in 0..100 {
        gauge.record(4.22, &[KeyValue::new("foo.bar", format!("a{i}"))]);
    }

    let counter = meter.u64_counter("u64.counter").with_unit("s").build();
    for i in 0..1000 {
        counter.add(422 * i, &[KeyValue::new("high-low", format!("v\n{i}"))]);
    }

    let hist = meter.f64_histogram("histo").build();
    for i in 0..1000 {
        hist.record(
            4.22 / f64::from(i),
            &[
                KeyValue::new("x.y.z", format!("v{i}")),
                KeyValue::new("z.z.z", "fixed"),
                KeyValue::new("z.y.z", format!("0{}0", i + 1)),
            ],
        );
    }

    let mut metrics = ResourceMetrics::default();
    reader.collect(&mut metrics).unwrap();

    metrics
}
