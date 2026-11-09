//! Sophonz SDK for Rust: OpenTelemetry traces and logs sent to the Sophonz collector over OTLP http/protobuf.

use std::collections::HashMap;
use std::fmt;
use std::sync::OnceLock;

use opentelemetry::logs::{AnyValue, LogRecord, Logger, LoggerProvider, Severity};
use opentelemetry::trace::TracerProvider;
use opentelemetry::{Context, KeyValue};
use opentelemetry_otlp::{
    ExporterBuildError, LogExporter, Protocol, SpanExporter, WithExportConfig, WithHttpConfig,
};
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::logs::{LogProcessor, SdkLogRecord, SdkLoggerProvider};
use opentelemetry_sdk::trace::{SdkTracer, SdkTracerProvider, Span, SpanData, SpanProcessor};
use opentelemetry_sdk::Resource;

pub use opentelemetry;

const DEFAULT_ENDPOINT: &str = "https://in.sophonz.ai";
const MAX_STACKTRACE: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Desktop,
    Server,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub service_key: String,
    pub service_name: String,
    pub service_version: Option<String>,
    pub service_namespace: Option<String>,
    pub deployment_environment: Option<String>,
    pub platform: Platform,
    /// Collector base URL, default `https://in.sophonz.ai`.
    pub endpoint: Option<String>,
}

impl Config {
    pub fn new(
        service_key: impl Into<String>,
        service_name: impl Into<String>,
        platform: Platform,
    ) -> Self {
        Config {
            service_key: service_key.into(),
            service_name: service_name.into(),
            service_version: None,
            service_namespace: None,
            deployment_environment: None,
            platform,
            endpoint: None,
        }
    }
}

#[derive(Debug)]
pub enum Error {
    EmptyServiceKey,
    Exporter(ExporterBuildError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::EmptyServiceKey => f.write_str("service_key is empty"),
            Error::Exporter(e) => write!(f, "failed to build OTLP exporter: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<ExporterBuildError> for Error {
    fn from(e: ExporterBuildError) -> Self {
        Error::Exporter(e)
    }
}

pub struct Sophonz {
    tracer_provider: SdkTracerProvider,
    logger_provider: SdkLoggerProvider,
    session_id: Option<&'static str>,
}

pub fn init(config: Config) -> Result<Sophonz, Error> {
    if config.service_key.is_empty() {
        return Err(Error::EmptyServiceKey);
    }
    let base = config
        .endpoint
        .as_deref()
        .unwrap_or(DEFAULT_ENDPOINT)
        .trim_end_matches('/');
    let headers = HashMap::from([("authorization".to_string(), config.service_key.clone())]);
    let span_exporter = SpanExporter::builder()
        .with_http()
        .with_protocol(Protocol::HttpBinary)
        .with_endpoint(format!("{base}/v1/traces"))
        .with_headers(headers.clone())
        .build()?;
    let log_exporter = LogExporter::builder()
        .with_http()
        .with_protocol(Protocol::HttpBinary)
        .with_endpoint(format!("{base}/v1/logs"))
        .with_headers(headers)
        .build()?;

    let resource = resource(&config);
    let session_id = (config.platform == Platform::Desktop).then(session_id);

    let mut tracer_builder = SdkTracerProvider::builder().with_resource(resource.clone());
    let mut logger_builder = SdkLoggerProvider::builder().with_resource(resource);
    if let Some(id) = session_id {
        tracer_builder = tracer_builder.with_span_processor(SessionProcessor(id));
        logger_builder = logger_builder.with_log_processor(SessionProcessor(id));
    }
    let tracer_provider = tracer_builder.with_batch_exporter(span_exporter).build();
    let logger_provider = logger_builder.with_batch_exporter(log_exporter).build();

    opentelemetry::global::set_tracer_provider(tracer_provider.clone());
    install_panic_hook(logger_provider.clone());

    Ok(Sophonz {
        tracer_provider,
        logger_provider,
        session_id,
    })
}

impl Sophonz {
    pub fn tracer(&self) -> SdkTracer {
        self.tracer_provider.tracer("sophonz")
    }

    /// A `log::Log` that forwards records to Sophonz. Not installed globally.
    pub fn log_bridge(&self) -> impl log::Log {
        opentelemetry_appender_log::OpenTelemetryLogBridge::new(&self.logger_provider)
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id
    }

    /// Flushes and shuts down both providers. Dropping the handle does the same.
    pub fn shutdown(self) {
        drop(self);
    }
}

impl Drop for Sophonz {
    fn drop(&mut self) {
        let _ = self.tracer_provider.shutdown();
        let _ = self.logger_provider.shutdown();
    }
}

fn resource(config: &Config) -> Resource {
    let opt = |v: &Option<String>| v.clone().unwrap_or_default();
    let env = config
        .deployment_environment
        .clone()
        .unwrap_or_else(|| "production".into());
    let platform = match config.platform {
        Platform::Desktop => "DESKTOP",
        Platform::Server => "",
    };
    let attrs = [
        ("service.name", config.service_name.clone()),
        ("service.version", opt(&config.service_version)),
        ("service.namespace", opt(&config.service_namespace)),
        ("deployment.environment.name", env),
        ("service.key", config.service_key.clone()),
        ("client.platform", platform.into()),
        ("telemetry.sdk.name", "sophonz-rust".into()),
        ("telemetry.sdk.version", env!("CARGO_PKG_VERSION").into()),
        ("telemetry.sdk.language", "rust".into()),
        ("os.name", std::env::consts::OS.into()),
        ("os.type", std::env::consts::OS.into()),
        ("host.arch", std::env::consts::ARCH.into()),
    ];
    Resource::builder_empty()
        .with_attributes(
            attrs
                .into_iter()
                .filter(|(_, v)| !v.is_empty())
                .map(|(k, v)| KeyValue::new(k, v)),
        )
        .build()
}

/// 32 lowercase hex chars, generated once per process. The backend column is FixedString(32).
fn session_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        use std::hash::{BuildHasher, Hasher};
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        // Each RandomState gets fresh random keys, so the two halves differ.
        let half = || {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u128(nanos);
            h.write_u32(std::process::id());
            h.finish()
        };
        format!("{:016x}{:016x}", half(), half())
    })
}

#[derive(Debug)]
struct SessionProcessor(&'static str);

impl SpanProcessor for SessionProcessor {
    fn on_start(&self, span: &mut Span, _cx: &Context) {
        use opentelemetry::trace::Span as _;
        span.set_attribute(KeyValue::new("session.id", self.0));
    }
    fn on_end(&self, _span: SpanData) {}
    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }
    fn shutdown_with_timeout(&self, _timeout: std::time::Duration) -> OTelSdkResult {
        Ok(())
    }
}

impl LogProcessor for SessionProcessor {
    fn emit(&self, data: &mut SdkLogRecord, _scope: &opentelemetry::InstrumentationScope) {
        data.add_attribute("session.id", self.0);
    }
    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }
    fn shutdown_with_timeout(&self, _timeout: std::time::Duration) -> OTelSdkResult {
        Ok(())
    }
}

fn install_panic_hook(provider: SdkLoggerProvider) {
    let previous = std::panic::take_hook();
    let logger = provider.logger("sophonz");
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| info.to_string());
        let mut stack = std::backtrace::Backtrace::force_capture().to_string();
        if stack.len() > MAX_STACKTRACE {
            let mut end = MAX_STACKTRACE;
            while !stack.is_char_boundary(end) {
                end -= 1;
            }
            stack.truncate(end);
        }
        let mut record = logger.create_log_record();
        record.set_severity_number(Severity::Error);
        record.set_severity_text("ERROR");
        record.set_body(AnyValue::from(format!("panic: {info}")));
        record.add_attribute("exception.type", "panic");
        record.add_attribute("exception.message", message);
        record.add_attribute("exception.stacktrace", stack);
        logger.emit(record);
        let _ = provider.force_flush();
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentelemetry::Key;

    #[test]
    fn session_id_is_32_lowercase_hex() {
        let id = session_id();
        assert_eq!(id.len(), 32);
        assert!(id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
    }

    #[test]
    fn client_platform_only_for_desktop() {
        let platform = |p| resource(&Config::new("k", "svc", p)).get(&Key::new("client.platform"));
        assert_eq!(platform(Platform::Desktop), Some("DESKTOP".into()));
        assert_eq!(platform(Platform::Server), None);
        let r = resource(&Config::new("k", "svc", Platform::Server));
        assert_eq!(r.get(&Key::new("service.version")), None);
        assert_eq!(
            r.get(&Key::new("deployment.environment.name")),
            Some("production".into())
        );
    }
}
