//! A document sent through an OpenWebUI compatibility route is counted as one extraction.

#![cfg(all(feature = "api-compat", feature = "otel", feature = "tokio-runtime"))]

use std::time::Duration;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData};
use opentelemetry_sdk::metrics::{InMemoryMetricExporter, PeriodicReader, SdkMeterProvider};
use tower::ServiceExt;
use xberg::ExtractionConfig;
use xberg::telemetry::conventions::metrics as names;

fn extraction_total(provider: &SdkMeterProvider, exporter: &InMemoryMetricExporter) -> u64 {
    exporter.reset();
    provider.force_flush().expect("in-memory exporter flushes");
    exporter
        .get_finished_metrics()
        .expect("in-memory exporter is readable")
        .iter()
        .flat_map(|resource| resource.scope_metrics())
        .flat_map(|scope| scope.metrics())
        .filter(|metric| metric.name() == names::EXTRACTION_TOTAL)
        .filter_map(|metric| match metric.data() {
            AggregatedMetrics::U64(MetricData::Sum(sum)) => {
                Some(sum.data_points().map(|point| point.value()).sum::<u64>())
            }
            _ => None,
        })
        .sum()
}

#[tokio::test]
async fn one_process_request_should_count_one_extraction() {
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    let router = xberg::api::router(config, xberg::ServerConfig::default()).expect("valid server configuration");
    // Installed after the router, which may install its own provider, and before the first
    // extraction, which binds the instruments to whichever provider is global.
    let exporter = InMemoryMetricExporter::default();
    let provider = SdkMeterProvider::builder()
        .with_reader(
            PeriodicReader::builder(exporter.clone())
                .with_interval(Duration::from_secs(3600))
                .build(),
        )
        .build();
    opentelemetry::global::set_meter_provider(provider.clone());

    let request = Request::builder()
        .method("PUT")
        .uri("/process")
        .header("content-type", "text/plain")
        .body(Body::from("compatibility route counter fixture"))
        .expect("valid request");
    let response = router.oneshot(request).await.expect("handler responded");

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(extraction_total(&provider, &exporter), 1);
}
