//! actix-web, reqwest and tracing. One test: each `init` replaces the global providers.

mod common;

use actix_web::{test, web, App, HttpResponse};
use common::{bodies, capture, contains, otlp};
use opentelemetry_proto::tonic::trace::v1::span::SpanKind;
use sophonz::opentelemetry::trace::{TraceContextExt, Tracer};
use sophonz::opentelemetry::{global, Context};
use tracing_subscriber::prelude::*;

const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

#[test]
fn actix_reqwest_and_tracing() {
    let (endpoint, requests) = capture();
    let mut config = sophonz::Config::new("int-key", "int-test", sophonz::Platform::Server);
    config.endpoint = Some(endpoint.clone());
    let sophonz = sophonz::init(config).unwrap();

    // actix-web
    actix_web::rt::System::new().block_on(async {
        let app = test::init_service(App::new().wrap(sophonz::actix::Sophonz).route(
            "/items/{id}",
            web::get().to(|| async { HttpResponse::Ok().finish() }),
        ))
        .await;
        let req = test::TestRequest::get()
            .uri("/items/7?jwt=s3cr3t")
            .insert_header(("traceparent", format!("00-{TRACE_ID}-00f067aa0ba902b7-01")))
            .to_request();
        assert!(test::call_service(&app, req).await.status().is_success());
    });

    // reqwest: the capture server answers 200 and records the traceparent it got.
    let tracer = global::tracer("int");
    let parent = tracer.start("outer");
    let parent_cx = Context::current_with_span(parent);
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let client = reqwest::Client::new();
        let _guard = parent_cx.clone().attach();
        let res = sophonz::reqwest::send(client.get(format!("{endpoint}/downstream?key=s3cr3t")))
            .await
            .unwrap();
        assert!(res.status().is_success());
    });
    parent_cx.span().end();

    // tracing
    let subscriber = tracing_subscriber::registry().with(sophonz.tracing_layer());
    tracing::subscriber::with_default(subscriber, || {
        let span = tracing::info_span!("db-query", db.system = "postgresql");
        let _entered = span.enter();
        tracing::warn!(user = "ada", "tracing-event");
    });
    drop(sophonz);

    let spans = otlp::spans(&bodies(&requests, "/v1/traces"));
    let names: Vec<_> = spans.iter().map(|s| s.name.as_str()).collect();

    let server = spans
        .iter()
        .find(|s| s.name == "GET /items/{id}")
        .unwrap_or_else(|| panic!("{names:?}"));
    assert_eq!(server.kind, SpanKind::Server as i32);
    assert_eq!(otlp::hex(&server.trace_id), TRACE_ID);
    assert_eq!(
        otlp::attr(server, "http.route").as_deref(),
        Some("/items/{id}")
    );
    assert_eq!(
        otlp::attr(server, "url.query").as_deref(),
        Some("jwt=REDACTED")
    );
    assert_eq!(
        otlp::attr(server, "http.response.status_code").as_deref(),
        Some("200")
    );

    let client = spans
        .iter()
        .find(|s| s.kind == SpanKind::Client as i32)
        .unwrap_or_else(|| panic!("{names:?}"));
    let outer = spans.iter().find(|s| s.name == "outer").unwrap();
    assert_eq!(client.name, "GET");
    assert_eq!(client.parent_span_id, outer.span_id);
    assert!(otlp::attr(client, "url.full")
        .unwrap()
        .ends_with("/downstream?key=REDACTED"));
    assert_eq!(
        otlp::attr(client, "http.response.status_code").as_deref(),
        Some("200")
    );
    let sent = requests.lock().unwrap();
    let downstream = sent
        .iter()
        .find(|r| r.path.starts_with("/downstream"))
        .unwrap();
    assert_eq!(
        downstream.traceparent,
        format!(
            "00-{}-{}-01",
            otlp::hex(&client.trace_id),
            otlp::hex(&client.span_id)
        )
    );
    drop(sent);

    assert!(spans.iter().any(|s| s.name == "db-query"), "{names:?}");
    let logs = bodies(&requests, "/v1/logs").concat();
    assert!(contains(&logs, "tracing-event"));
    assert!(!contains(
        &bodies(&requests, "/v1/traces").concat(),
        "s3cr3t"
    ));
}
