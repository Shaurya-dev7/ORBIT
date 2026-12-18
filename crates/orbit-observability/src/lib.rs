//! OpenTelemetry GenAI Distributed Tracing & Structured Logging (`orbit-observability`).
//!
//! Libraries emit `tracing` spans only; `orbitd` (and tests) install the subscriber once.

use std::collections::HashMap;

use opentelemetry::propagation::{Extractor, Injector, TextMapPropagator};
use opentelemetry::trace::TracerProvider as _;
use opentelemetry::Context;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
use opentelemetry_sdk::Resource;
use tracing::Span;
use tracing_opentelemetry::OpenTelemetrySpanExt;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

/// Configuration for ORBIT telemetry & OpenTelemetry GenAI export.
#[derive(Debug, Clone)]
pub struct TelemetryConfig {
    pub service_name: String,
    pub otlp_http_endpoint: Option<String>,
    pub json_logs: bool,
    pub capture_content: bool,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self {
            service_name: "orbitd".to_string(),
            otlp_http_endpoint: std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT")
                .ok()
                .filter(|s| !s.is_empty()),
            json_logs: std::env::var("ORBIT_LOG_FORMAT")
                .map(|v| v.eq_ignore_ascii_case("json"))
                .unwrap_or(false),
            capture_content: std::env::var("ORBIT_OTEL_CAPTURE_CONTENT")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false),
        }
    }
}

/// Guard holding the `SdkTracerProvider` so spans flush cleanly on shutdown.
pub struct TelemetryGuard {
    provider: Option<SdkTracerProvider>,
}

impl TelemetryGuard {
    /// Flushes pending spans and shuts down the OpenTelemetry tracer provider.
    pub fn shutdown(mut self) {
        if let Some(p) = self.provider.take() {
            let _ = p.shutdown();
        }
    }
}

impl Drop for TelemetryGuard {
    fn drop(&mut self) {
        if let Some(p) = self.provider.take() {
            let _ = p.shutdown();
        }
    }
}

fn otel_noise_filter() -> Targets {
    Targets::new()
        .with_default(LevelFilter::INFO)
        .with_target("hyper", LevelFilter::OFF)
        .with_target("h2", LevelFilter::OFF)
        .with_target("reqwest", LevelFilter::OFF)
        .with_target("opentelemetry", LevelFilter::OFF)
}

/// Installs the global `tracing` subscriber and optional OTLP HTTP tracer provider.
pub fn init_telemetry(config: &TelemetryConfig) -> TelemetryGuard {
    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());

    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,orbitd=debug,orbit_worker=debug"));

    let provider = config.otlp_http_endpoint.as_ref().and_then(|endpoint| {
        let exporter = opentelemetry_otlp::SpanExporter::builder()
            .with_http()
            .with_endpoint(endpoint)
            .build()
            .ok()?;
        Some(
            SdkTracerProvider::builder()
                .with_resource(
                    Resource::builder()
                        .with_service_name(config.service_name.clone())
                        .build(),
                )
                .with_batch_exporter(exporter)
                .build(),
        )
    });

    let otel_layer = provider.as_ref().map(|p| {
        let tracer = p.tracer(config.service_name.clone());
        tracing_opentelemetry::layer()
            .with_tracer(tracer)
            .with_filter(otel_noise_filter())
    });

    let fmt_layer = if config.json_logs {
        tracing_subscriber::fmt::layer()
            .json()
            .with_filter(env_filter)
            .boxed()
    } else {
        tracing_subscriber::fmt::layer()
            .compact()
            .with_filter(env_filter)
            .boxed()
    };

    let _ = tracing_subscriber::registry()
        .with(fmt_layer)
        .with(otel_layer)
        .try_init();

    TelemetryGuard { provider }
}

/// Builds a `tracing` OTel layer backed by an [`InMemorySpanExporter`] for deterministic tests.
pub fn build_in_memory_otel_layer(
    service_name: &str,
) -> (
    impl Layer<tracing_subscriber::Registry> + Send + Sync,
    InMemorySpanExporter,
    SdkTracerProvider,
) {
    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_resource(
            Resource::builder()
                .with_service_name(service_name.to_string())
                .build(),
        )
        .with_simple_exporter(exporter.clone())
        .build();
    let tracer = provider.tracer(service_name.to_string());
    let layer = tracing_opentelemetry::layer()
        .with_tracer(tracer)
        .with_filter(otel_noise_filter());
    (layer, exporter, provider)
}

struct MapCarrier<'a>(&'a mut HashMap<String, String>);

impl Injector for MapCarrier<'_> {
    fn set(&mut self, key: &str, value: String) {
        self.0.insert(key.to_ascii_lowercase(), value);
    }
}

struct ReadCarrier<'a>(&'a HashMap<String, String>);

impl Extractor for ReadCarrier<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(&key.to_ascii_lowercase()).map(String::as_str)
    }

    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(String::as_str).collect()
    }
}

/// Injects the current `tracing` span's W3C `traceparent` header string (if active).
#[must_use]
pub fn inject_current_traceparent() -> Option<String> {
    let cx = Span::current().context();
    let mut map = HashMap::new();
    TraceContextPropagator::new().inject_context(&cx, &mut MapCarrier(&mut map));
    map.remove("traceparent")
}

/// Extracts a parent OpenTelemetry [`Context`] from a W3C `traceparent` header value.
#[must_use]
pub fn context_from_traceparent(traceparent: &str) -> Context {
    let mut map = HashMap::new();
    map.insert("traceparent".to_string(), traceparent.to_string());
    TraceContextPropagator::new().extract(&ReadCarrier(&map))
}

/// Sets the parent of `span` from an optional W3C `traceparent` string.
pub fn attach_traceparent(span: &Span, traceparent: Option<&str>) {
    if let Some(tp) = traceparent {
        if !tp.is_empty() {
            let cx = context_from_traceparent(tp);
            let _ = span.set_parent(cx);
        }
    }
}
