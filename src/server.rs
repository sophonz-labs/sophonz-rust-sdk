//! Server span and `http.server.request.duration`, shared by the tower and actix-web integrations.

use std::sync::Arc;
use std::time::Instant;

use opentelemetry::global::{self, BoxedTracer};
use opentelemetry::metrics::Histogram;
use opentelemetry::trace::{SpanKind, Status, TraceContextExt, Tracer};
use opentelemetry::{Context, KeyValue};

/// Semantic-convention buckets for `http.server.request.duration`.
const BOUNDARIES: [f64; 14] = [
    0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1.0, 2.5, 5.0, 7.5, 10.0,
];

#[derive(Clone)]
pub(crate) struct Server {
    tracer: Arc<BoxedTracer>,
    duration: Histogram<f64>,
    excluded: Arc<[String]>,
}

pub(crate) struct Request<'a> {
    pub method: &'a str,
    pub route: Option<&'a str>,
    pub path: &'a str,
    pub query: Option<&'a str>,
    pub scheme: &'a str,
    pub host: Option<&'a str>,
    pub user_agent: Option<&'a str>,
    pub client: Option<&'a str>,
}

pub(crate) struct Active {
    pub cx: Context,
    start: Instant,
    attrs: Vec<KeyValue>,
}

impl Server {
    /// Reads the global providers, so build it after `sophonz::init`.
    pub fn new() -> Self {
        Server {
            tracer: Arc::new(global::tracer("sophonz")),
            duration: global::meter("sophonz")
                .f64_histogram("http.server.request.duration")
                .with_unit("s")
                .with_description("Duration of HTTP server requests.")
                .with_boundaries(BOUNDARIES.to_vec())
                .build(),
            excluded: crate::excluded_paths(),
        }
    }

    pub fn excluded(&self, path: &str) -> bool {
        self.excluded.iter().any(|p| crate::matches(p, path))
    }

    pub fn start(&self, parent: &Context, r: Request) -> Active {
        let name = match r.route {
            Some(route) => format!("{} {route}", r.method),
            None => r.method.to_string(),
        };
        let mut attrs = vec![
            KeyValue::new("http.request.method", r.method.to_string()),
            KeyValue::new("url.scheme", r.scheme.to_string()),
        ];
        if let Some(route) = r.route {
            attrs.push(KeyValue::new("http.route", route.to_string()));
        }
        let metric_attrs = attrs.clone();
        attrs.push(KeyValue::new("url.path", r.path.to_string()));
        let optional = [
            ("url.query", r.query),
            ("server.address", r.host),
            ("user_agent.original", r.user_agent),
            ("client.address", r.client),
        ];
        for (k, v) in optional {
            if let Some(v) = v {
                attrs.push(KeyValue::new(k, v.to_string()));
            }
        }
        let builder = self
            .tracer
            .span_builder(name)
            .with_kind(SpanKind::Server)
            .with_attributes(attrs);
        let span = self.tracer.build_with_context(builder, parent);
        Active {
            cx: parent.with_span(span),
            start: Instant::now(),
            attrs: metric_attrs,
        }
    }

    /// `status` is `None` when the inner service failed without a response.
    pub fn finish(&self, active: Active, status: Option<u16>) {
        let span = active.cx.span();
        let mut attrs = active.attrs;
        if let Some(code) = status {
            let code = KeyValue::new("http.response.status_code", i64::from(code));
            span.set_attribute(code.clone());
            attrs.push(code);
        }
        if status.is_none_or(|c| c >= 500) {
            let error = status.map_or("_OTHER".into(), |c| c.to_string());
            let error = KeyValue::new("error.type", error);
            span.set_attribute(error.clone());
            span.set_status(Status::error(""));
            attrs.push(error);
        }
        span.end();
        self.duration
            .record(active.start.elapsed().as_secs_f64(), &attrs);
    }
}

/// `host[:port]` without the port; IPv6 brackets are kept.
pub(crate) fn strip_port(host: &str) -> &str {
    match host.rfind(':') {
        Some(i) if !host[i..].contains(']') => &host[..i],
        _ => host,
    }
}
