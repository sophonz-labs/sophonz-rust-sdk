use opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge;
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::Layer;

/// Targets of the exporter's own HTTP stack and of OpenTelemetry itself. Their events would be
/// exported by the same pipeline that produced them, so the log half drops them.
const EXPORTER_TARGETS: [&str; 4] = ["opentelemetry", "hyper", "h2", "reqwest"];

impl crate::Sophonz {
    /// A `tracing` layer: spans become OpenTelemetry spans (`tracing-opentelemetry`) and events
    /// become Sophonz log records (`opentelemetry-appender-tracing`).
    ///
    /// ```ignore
    /// use tracing_subscriber::prelude::*;
    /// tracing_subscriber::registry().with(sophonz.tracing_layer()).init();
    /// ```
    pub fn tracing_layer<S>(&self) -> impl Layer<S>
    where
        S: tracing::Subscriber + for<'span> LookupSpan<'span>,
    {
        let logs =
            OpenTelemetryTracingBridge::new(&self.logger_provider).with_filter(filter_fn(|meta| {
                !EXPORTER_TARGETS
                    .iter()
                    .any(|t| meta.target().starts_with(t))
            }));
        tracing_opentelemetry::layer()
            .with_tracer(self.tracer())
            .with_filter(filter_fn(|meta| {
                !meta.target().starts_with("opentelemetry")
            }))
            .and_then(logs)
    }
}
