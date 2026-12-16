//! Changes process environment variables, so it keeps everything in one test.

mod common;

use sophonz::opentelemetry::trace::{
    Span, SpanContext, SpanId, TraceContextExt, TraceFlags, TraceId, TraceState, Tracer,
};
use sophonz::opentelemetry::Context;

#[test]
fn init_from_env() {
    let (endpoint, requests) = common::capture();
    std::env::set_var("OTEL_EXPORTER_OTLP_ENDPOINT", &endpoint);

    // No key: a handle that sends nothing.
    std::env::remove_var("SOPHONZ_API_KEY");
    let sophonz = sophonz::init_from_env().unwrap();
    sophonz.tracer().start("dropped").end();
    sophonz.shutdown();
    assert!(requests.lock().unwrap().is_empty());

    // With a key: the endpoint and the sampler come from the environment.
    std::env::set_var("SOPHONZ_API_KEY", "env-key");
    std::env::set_var("OTEL_SERVICE_NAME", "env-svc");
    std::env::set_var("OTEL_TRACES_SAMPLER", "always_off");
    let sophonz = sophonz::init_from_env().unwrap();
    let span = sophonz.tracer().start("unsampled-root");
    assert!(!span.span_context().is_sampled());
    drop(span);
    sophonz.shutdown();

    std::env::set_var("OTEL_TRACES_SAMPLER", "traceidratio");
    std::env::set_var("OTEL_TRACES_SAMPLER_ARG", "1.0");
    let sophonz = sophonz::init_from_env().unwrap();
    let mut span = sophonz.tracer().start("ratio-root");
    assert!(span.span_context().is_sampled());
    span.end();
    sophonz.shutdown();

    // parentbased_always_off drops roots but follows a sampled remote parent.
    std::env::set_var("OTEL_TRACES_SAMPLER", "parentbased_always_off");
    let sophonz = sophonz::init_from_env().unwrap();
    assert!(!sophonz.tracer().start("root").span_context().is_sampled());
    let remote = SpanContext::new(
        TraceId::from(1),
        SpanId::from(2),
        TraceFlags::SAMPLED,
        true,
        TraceState::default(),
    );
    let cx = Context::new().with_remote_span_context(remote);
    let mut child = sophonz.tracer().start_with_context("child", &cx);
    assert!(child.span_context().is_sampled());
    child.end();
    sophonz.shutdown();

    assert!(requests.lock().unwrap().iter().all(|r| r.auth == "env-key"));
    let traces = common::bodies(&requests, "/v1/traces").concat();
    for needle in ["env-svc", "ratio-root", "child"] {
        assert!(common::contains(&traces, needle), "traces lack {needle}");
    }
    assert!(!common::contains(&traces, "unsampled-root"));
}
