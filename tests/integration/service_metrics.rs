use opentelemetry_sdk::metrics::data::ScopeMetrics;
use ottotom::convert::WriteOpenMetrics;
use ottotom_testsupport::service_metrics::make_service_metrics;

/// The benchmarks convert this payload, so a metric that the conversion drops
/// would make them measure less work than they claim. The strict
/// `openmetrics-parser` rejects histograms with a unit, which the payload has
/// on purpose, so the output is not checked with it here.
#[test]
fn test_service_metrics_are_written_completely() {
    let metrics = make_service_metrics();
    let metric_count = metrics
        .scope_metrics()
        .flat_map(ScopeMetrics::metrics)
        .count();

    let formatted = metrics.to_openmetrics_string().unwrap();

    // `target_info` and `otel_scope_info` come on top of the metrics.
    let family_count = formatted
        .lines()
        .filter(|line| line.starts_with("# TYPE "))
        .count();
    assert_eq!(family_count, metric_count + 2);
}
