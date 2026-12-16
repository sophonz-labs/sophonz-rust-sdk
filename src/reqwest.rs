//! Outgoing requests with plain `reqwest::Client`: a CLIENT span and a `traceparent` header.

use opentelemetry::context::FutureExt as _;
use opentelemetry::trace::{SpanKind, Status, TraceContextExt, Tracer};
use opentelemetry::{global, Context, KeyValue};
use opentelemetry_http::HeaderInjector;

/// Sends `request` inside a CLIENT span that is a child of the current context, and injects the
/// span's context into the request headers. Use in place of `RequestBuilder::send`:
/// `sophonz::reqwest::send(client.get(url)).await`.
pub async fn send(request: ::reqwest::RequestBuilder) -> ::reqwest::Result<::reqwest::Response> {
    let (client, request) = request.build_split();
    let mut request = request?;
    let url = request.url();
    let method = request.method().as_str().to_string();
    let mut attrs = vec![
        KeyValue::new("http.request.method", method.clone()),
        KeyValue::new("url.full", url.to_string()),
    ];
    if let Some(host) = url.host_str() {
        attrs.push(KeyValue::new("server.address", host.to_string()));
    }
    if let Some(port) = url.port_or_known_default() {
        attrs.push(KeyValue::new("server.port", i64::from(port)));
    }
    let tracer = global::tracer("sophonz");
    let span = tracer
        .span_builder(method)
        .with_kind(SpanKind::Client)
        .with_attributes(attrs)
        .start(&tracer);
    let cx = Context::current_with_span(span);
    global::get_text_map_propagator(|p| {
        p.inject_context(&cx, &mut HeaderInjector(request.headers_mut()))
    });

    let result = client.execute(request).with_context(cx.clone()).await;
    let span = cx.span();
    match &result {
        Ok(res) => {
            let code = res.status().as_u16();
            span.set_attribute(KeyValue::new("http.response.status_code", i64::from(code)));
            if code >= 400 {
                span.set_attribute(KeyValue::new("error.type", code.to_string()));
                span.set_status(Status::error(""));
            }
        }
        Err(e) => {
            span.set_attribute(KeyValue::new("error.type", "_OTHER"));
            span.set_status(Status::error(e.to_string()));
        }
    }
    span.end();
    result
}
