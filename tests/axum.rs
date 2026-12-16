mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::get;
use axum::Router;
use common::{bodies, capture, contains, otlp};
use opentelemetry_proto::tonic::trace::v1::span::SpanKind;
use opentelemetry_proto::tonic::trace::v1::status::StatusCode as OtlpStatus;
use sophonz::opentelemetry::global;
use sophonz::opentelemetry::trace::{Span, Tracer};
use tower::ServiceExt;

const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const PARENT_ID: &str = "00f067aa0ba902b7";

async fn user() -> &'static str {
    global::tracer("handler").start("load-user").end();
    "ok"
}

async fn boom() -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

#[tokio::test(flavor = "multi_thread")]
async fn server_spans_and_metrics() {
    let (endpoint, requests) = capture();
    let mut config = sophonz::Config::new("axum-key", "axum-test", sophonz::Platform::Server);
    config.endpoint = Some(endpoint);
    config.excluded_paths = vec!["/health".into()];
    let sophonz = sophonz::init(config).unwrap();

    let app = Router::new()
        .route("/users/{id}", get(user))
        .route("/boom", get(boom))
        .route("/health", get(|| async { "up" }))
        .layer(sophonz::axum::layer());

    let send = |uri: &str, traceparent: bool| {
        let mut req = Request::get(uri)
            .header("host", "api.test:8080")
            .header("user-agent", "test-agent/1")
            .header("x-forwarded-for", "203.0.113.7, 10.0.0.1");
        if traceparent {
            req = req.header("traceparent", format!("00-{TRACE_ID}-{PARENT_ID}-01"));
        }
        app.clone().oneshot(req.body(Body::empty()).unwrap())
    };
    let res = send("/users/42?token=s3cr3t&page=2", true).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        send("/boom", false).await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        send("/health", false).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        send("/nope", false).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    drop(sophonz);

    let spans = otlp::spans(&bodies(&requests, "/v1/traces"));
    let names: Vec<_> = spans.iter().map(|s| s.name.as_str()).collect();
    let server = spans
        .iter()
        .find(|s| s.name == "GET /users/{id}")
        .unwrap_or_else(|| panic!("no server span in {names:?}"));
    assert_eq!(server.kind, SpanKind::Server as i32);
    assert_eq!(otlp::hex(&server.trace_id), TRACE_ID);
    assert_eq!(otlp::hex(&server.parent_span_id), PARENT_ID);
    let attr = |k| otlp::attr(server, k);
    assert_eq!(attr("http.request.method").as_deref(), Some("GET"));
    assert_eq!(attr("http.route").as_deref(), Some("/users/{id}"));
    assert_eq!(attr("url.path").as_deref(), Some("/users/42"));
    assert_eq!(attr("url.query").as_deref(), Some("token=REDACTED&page=2"));
    assert_eq!(attr("url.scheme").as_deref(), Some("http"));
    assert_eq!(attr("server.address").as_deref(), Some("api.test"));
    assert_eq!(attr("user_agent.original").as_deref(), Some("test-agent/1"));
    assert_eq!(attr("client.address").as_deref(), Some("203.0.113.7"));
    assert_eq!(attr("http.response.status_code").as_deref(), Some("200"));

    // The handler's span is a child of the server span.
    let child = spans.iter().find(|s| s.name == "load-user").unwrap();
    assert_eq!(child.trace_id, server.trace_id);
    assert_eq!(child.parent_span_id, server.span_id);

    let boom = spans.iter().find(|s| s.name == "GET /boom").unwrap();
    assert_eq!(boom.status.as_ref().unwrap().code, OtlpStatus::Error as i32);
    assert_eq!(otlp::attr(boom, "error.type").as_deref(), Some("503"));
    assert!(
        spans.iter().any(|s| s.name == "GET"),
        "unmatched request: {names:?}"
    );
    assert!(!names.iter().any(|n| n.contains("/health")), "{names:?}");

    let traces = bodies(&requests, "/v1/traces").concat();
    assert!(!contains(&traces, "s3cr3t"));
    let metrics = bodies(&requests, "/v1/metrics").concat();
    assert!(contains(&metrics, "http.server.request.duration"));
}
