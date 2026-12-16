//! Sophonz SDK for Rust: OpenTelemetry traces, metrics and logs sent to the Sophonz collector over
//! OTLP http/protobuf.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, OnceLock, RwLock};

use opentelemetry::logs::{AnyValue, LogRecord, Logger, LoggerProvider, Severity};
use opentelemetry::trace::TracerProvider;
use opentelemetry::{Context, KeyValue};
use opentelemetry_otlp::{
    ExporterBuildError, LogExporter, MetricExporter, Protocol, SpanExporter, WithExportConfig,
    WithHttpConfig,
};
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::logs::{LogProcessor, SdkLogRecord, SdkLoggerProvider};
use opentelemetry_sdk::metrics::SdkMeterProvider;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{SdkTracer, SdkTracerProvider, Span, SpanData, SpanProcessor};
use opentelemetry_sdk::Resource;

pub use opentelemetry;

mod redact;
#[cfg(any(feature = "tower", feature = "actix-web"))]
mod server;
#[cfg(feature = "tracing")]
mod tracing_bridge;

#[cfg(feature = "actix-web")]
pub mod actix;
#[cfg(feature = "axum")]
pub mod axum;
#[cfg(feature = "reqwest")]
pub mod reqwest;
#[cfg(feature = "tower")]
pub mod tower;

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
    /// Request paths that get no server span or metric. A trailing `*` matches a prefix.
    pub excluded_paths: Vec<String>,
    /// Redact `user:password@` and sensitive query parameter values in `url.full`, `http.url`,
    /// `url.query` and `http.target`. Default `true`.
    pub sanitize_urls: bool,
    /// Query parameter names redacted in addition to the 19 defaults.
    pub redact_query_params: Vec<String>,
    /// Span and log attribute keys whose values become `REDACTED`. A trailing `*` matches a prefix.
    pub redact_attributes: Vec<String>,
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
            excluded_paths: Vec::new(),
            sanitize_urls: true,
            redact_query_params: Vec::new(),
            redact_attributes: Vec::new(),
        }
    }

    /// Reads the same variables as the Python SDK. `platform` is `Server`; `service_key` is empty
    /// when `SOPHONZ_API_KEY` is unset.
    pub fn from_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let get = |k: &str| {
            lookup(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let list = |k: &str| -> Vec<String> {
            get(k)
                .map(|v| {
                    v.split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut config = Config::new(
            get("SOPHONZ_API_KEY").unwrap_or_default(),
            get("OTEL_SERVICE_NAME").unwrap_or_else(|| "unknown_service".into()),
            Platform::Server,
        );
        config.service_version = get("OTEL_SERVICE_VERSION");
        config.service_namespace = get("SOPHONZ_SERVICE_NAMESPACE");
        config.deployment_environment = get("SOPHONZ_DEPLOYMENT_ENVIRONMENT");
        config.endpoint = get("OTEL_EXPORTER_OTLP_ENDPOINT");
        config.excluded_paths = list("SOPHONZ_EXCLUDED_PATHS");
        config.redact_query_params = list("SOPHONZ_REDACT_QUERY_PARAMS");
        config.redact_attributes = list("SOPHONZ_REDACT_ATTRIBUTES");
        config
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
    meter_provider: SdkMeterProvider,
    logger_provider: SdkLoggerProvider,
    session_id: Option<&'static str>,
}

/// `init(Config::from_env())`, except that a missing `SOPHONZ_API_KEY` gives a handle that sends
/// nothing instead of an error, so the app runs unchanged without a key.
pub fn init_from_env() -> Result<Sophonz, Error> {
    let config = Config::from_env();
    if !config.service_key.is_empty() {
        return init(config);
    }
    set_shared(&config);
    Ok(Sophonz {
        tracer_provider: SdkTracerProvider::builder().build(),
        meter_provider: SdkMeterProvider::builder().build(),
        logger_provider: SdkLoggerProvider::builder().build(),
        session_id: None,
    })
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
    let metric_exporter = MetricExporter::builder()
        .with_http()
        .with_protocol(Protocol::HttpBinary)
        .with_endpoint(format!("{base}/v1/metrics"))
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
    let stamp = Stamp { session_id };
    let redactor = redact::Redactor::new(&config);

    // The sampler comes from OTEL_TRACES_SAMPLER / OTEL_TRACES_SAMPLER_ARG: the SDK's default
    // config reads them.
    let tracer_provider = SdkTracerProvider::builder()
        .with_resource(resource.clone())
        .with_span_processor(stamp)
        .with_batch_exporter(redact::Spans {
            inner: span_exporter,
            redactor: redactor.clone(),
        })
        .build();
    let meter_provider = SdkMeterProvider::builder()
        .with_resource(resource.clone())
        .with_periodic_exporter(metric_exporter)
        .build();
    let logger_provider = SdkLoggerProvider::builder()
        .with_resource(resource)
        .with_log_processor(stamp)
        .with_log_processor(redact::Logs::new(redactor))
        .with_batch_exporter(log_exporter)
        .build();

    opentelemetry::global::set_tracer_provider(tracer_provider.clone());
    opentelemetry::global::set_meter_provider(meter_provider.clone());
    set_shared(&config);
    install_panic_hook(logger_provider.clone());

    Ok(Sophonz {
        tracer_provider,
        meter_provider,
        logger_provider,
        session_id,
    })
}

static EXCLUDED_PATHS: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// State the integrations read when they are built: W3C trace context propagation and excluded paths.
fn set_shared(config: &Config) {
    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
    if let Ok(mut paths) = EXCLUDED_PATHS.write() {
        paths.clone_from(&config.excluded_paths);
    }
}

#[cfg_attr(not(any(feature = "tower", feature = "actix-web")), allow(dead_code))]
fn excluded_paths() -> Arc<[String]> {
    EXCLUDED_PATHS
        .read()
        .map(|p| p.as_slice().into())
        .unwrap_or_default()
}

/// Exact match, or a prefix match when `pattern` ends with `*`.
fn matches(pattern: &str, s: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => s.starts_with(prefix),
        None => pattern == s,
    }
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

    /// Flushes and shuts down the providers. Dropping the handle does the same.
    pub fn shutdown(self) {
        drop(self);
    }
}

impl Drop for Sophonz {
    fn drop(&mut self) {
        let _ = self.tracer_provider.shutdown();
        let _ = self.meter_provider.shutdown();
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

/// Runs before the batch exporters: adds `session.id` (desktop) and gives every log record a
/// `timestamp`. The `log` bridge only sets `observed_timestamp`, and the collector's ClickHouse
/// exporter writes `Timestamp` alone, so a record without one lands in 1970 and the table's TTL
/// drops it at once.
#[derive(Debug, Clone, Copy)]
struct Stamp {
    session_id: Option<&'static str>,
}

impl SpanProcessor for Stamp {
    fn on_start(&self, span: &mut Span, _cx: &Context) {
        use opentelemetry::trace::Span as _;
        if let Some(id) = self.session_id {
            span.set_attribute(KeyValue::new("session.id", id));
        }
    }
    fn on_end(&self, _span: SpanData) {}
    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }
    fn shutdown_with_timeout(&self, _timeout: std::time::Duration) -> OTelSdkResult {
        Ok(())
    }
}

impl LogProcessor for Stamp {
    fn emit(&self, data: &mut SdkLogRecord, _scope: &opentelemetry::InstrumentationScope) {
        if data.timestamp().is_none() {
            data.set_timestamp(std::time::SystemTime::now());
        }
        if let Some(id) = self.session_id {
            data.add_attribute("session.id", id);
        }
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
    fn stamp_fills_missing_log_timestamp() {
        let provider = SdkLoggerProvider::builder().build();
        let logger = provider.logger("t");
        let mut record = logger.create_log_record();
        assert!(record.timestamp().is_none());
        let scope = opentelemetry::InstrumentationScope::builder("t").build();
        Stamp { session_id: None }.emit(&mut record, &scope);
        assert!(record.timestamp().is_some());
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

    #[test]
    fn config_from_env() {
        let vars = HashMap::from([
            ("SOPHONZ_API_KEY", " key "),
            ("OTEL_SERVICE_NAME", "api"),
            ("OTEL_SERVICE_VERSION", "1.2.3"),
            ("SOPHONZ_SERVICE_NAMESPACE", ""),
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://localhost:4318"),
            ("SOPHONZ_EXCLUDED_PATHS", "/health, ,/metrics,/static/*"),
            ("SOPHONZ_REDACT_QUERY_PARAMS", "sig"),
            (
                "SOPHONZ_REDACT_ATTRIBUTES",
                "app.email,http.request.header.*",
            ),
        ]);
        let c = Config::from_lookup(|k| vars.get(k).map(|v| v.to_string()));
        assert_eq!(c.service_key, "key");
        assert_eq!(c.service_name, "api");
        assert_eq!(c.service_version.as_deref(), Some("1.2.3"));
        assert_eq!(c.service_namespace, None);
        assert_eq!(c.deployment_environment, None);
        assert_eq!(c.platform, Platform::Server);
        assert_eq!(c.endpoint.as_deref(), Some("http://localhost:4318"));
        assert_eq!(c.excluded_paths, ["/health", "/metrics", "/static/*"]);
        assert_eq!(c.redact_query_params, ["sig"]);
        assert_eq!(c.redact_attributes, ["app.email", "http.request.header.*"]);
        assert!(c.sanitize_urls);

        let empty = Config::from_lookup(|_| None);
        assert_eq!(empty.service_key, "");
        assert_eq!(empty.service_name, "unknown_service");
        assert!(empty.excluded_paths.is_empty());
    }

    #[test]
    fn pattern_matching() {
        assert!(matches("/health", "/health"));
        assert!(!matches("/health", "/healthz"));
        assert!(matches("/static/*", "/static/app.js"));
        assert!(!matches("/static/*", "/api"));
    }
}
