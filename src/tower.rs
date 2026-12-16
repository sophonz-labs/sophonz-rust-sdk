//! Tower layer for `http::Request` services (hyper, tonic, axum): a SERVER span per request and the
//! `http.server.request.duration` histogram.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context as TaskContext, Poll};

use http::header::{HOST, USER_AGENT};
use opentelemetry::context::FutureExt as _;
use opentelemetry::global;
use opentelemetry_http::HeaderExtractor;

use crate::server::{self, Server};

/// Built after `sophonz::init`; it reads the global providers and excluded paths at construction.
pub fn layer() -> Layer {
    Layer::new(|_| None)
}

#[derive(Clone)]
pub struct Layer {
    server: Server,
    route: fn(&http::Extensions) -> Option<&str>,
}

impl Layer {
    pub(crate) fn new(route: fn(&http::Extensions) -> Option<&str>) -> Self {
        Layer {
            server: Server::new(),
            route,
        }
    }
}

impl<S> tower_layer::Layer<S> for Layer {
    type Service = Service<S>;
    fn layer(&self, inner: S) -> Service<S> {
        Service {
            inner,
            layer: self.clone(),
        }
    }
}

#[derive(Clone)]
pub struct Service<S> {
    inner: S,
    layer: Layer,
}

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

impl<S, B, RB> tower_service::Service<http::Request<B>> for Service<S>
where
    S: tower_service::Service<http::Request<B>, Response = http::Response<RB>>,
    S::Future: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = BoxFuture<Result<S::Response, S::Error>>;

    fn poll_ready(&mut self, cx: &mut TaskContext<'_>) -> Poll<Result<(), S::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: http::Request<B>) -> Self::Future {
        let server = self.layer.server.clone();
        if server.excluded(req.uri().path()) {
            return Box::pin(self.inner.call(req));
        }
        let parent =
            global::get_text_map_propagator(|p| p.extract(&HeaderExtractor(req.headers())));
        let header = |name| req.headers().get(name).and_then(|v| v.to_str().ok());
        let active = server.start(
            &parent,
            server::Request {
                method: req.method().as_str(),
                route: (self.layer.route)(req.extensions()),
                path: req.uri().path(),
                query: req.uri().query(),
                scheme: req.uri().scheme_str().unwrap_or("http"),
                host: req
                    .uri()
                    .host()
                    .or_else(|| header(HOST.as_str()).map(server::strip_port)),
                user_agent: header(USER_AGENT.as_str()),
                client: header("x-forwarded-for").and_then(|v| v.split(',').next().map(str::trim)),
            },
        );
        let cx = active.cx.clone();
        // Attached during `call` too, so spans the service starts synchronously are children.
        let future = {
            let _guard = cx.clone().attach();
            self.inner.call(req)
        };
        Box::pin(
            async move {
                let result = future.await;
                let status = result.as_ref().ok().map(|r| r.status().as_u16());
                server.finish(active, status);
                result
            }
            .with_context(cx),
        )
    }
}
