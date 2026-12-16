//! actix-web middleware with the same behaviour as the tower layer; the route comes from
//! `match_pattern()`.

use std::future::{ready, Future, Ready};
use std::pin::Pin;

use actix_web::body::MessageBody;
use actix_web::dev::{forward_ready, Service, ServiceRequest, ServiceResponse, Transform};
use actix_web::http::header::HeaderMap;
use opentelemetry::context::FutureExt as _;
use opentelemetry::global;
use opentelemetry::propagation::Extractor;

use crate::server::{self, Server};

/// `App::new().wrap(sophonz::actix::Sophonz)`, after `sophonz::init`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sophonz;

impl<S, B> Transform<S, ServiceRequest> for Sophonz
where
    S: Service<ServiceRequest, Response = ServiceResponse<B>, Error = actix_web::Error> + 'static,
    B: MessageBody + 'static,
{
    type Response = ServiceResponse<B>;
    type Error = actix_web::Error;
    type Transform = Middleware<S>;
    type InitError = ();
    type Future = Ready<Result<Middleware<S>, ()>>;

    fn new_transform(&self, inner: S) -> Self::Future {
        ready(Ok(Middleware {
            inner,
            server: Server::new(),
        }))
    }
}

pub struct Middleware<S> {
    inner: S,
    server: Server,
}

struct Headers<'a>(&'a HeaderMap);

impl Extractor for Headers<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(|v| v.to_str().ok())
    }
    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(|k| k.as_str()).collect()
    }
}

type Output<B> = Result<ServiceResponse<B>, actix_web::Error>;

impl<S, B> Service<ServiceRequest> for Middleware<S>
where
    S: Service<ServiceRequest, Response = ServiceResponse<B>, Error = actix_web::Error> + 'static,
    B: MessageBody + 'static,
{
    type Response = ServiceResponse<B>;
    type Error = actix_web::Error;
    type Future = Pin<Box<dyn Future<Output = Output<B>>>>;

    forward_ready!(inner);

    fn call(&self, req: ServiceRequest) -> Self::Future {
        if self.server.excluded(req.path()) {
            return Box::pin(self.inner.call(req));
        }
        let parent = global::get_text_map_propagator(|p| p.extract(&Headers(req.headers())));
        let info = req.connection_info().clone();
        let route = req.match_pattern();
        let user_agent = req
            .headers()
            .get("user-agent")
            .and_then(|v| v.to_str().ok());
        let active = self.server.start(
            &parent,
            server::Request {
                method: req.method().as_str(),
                route: route.as_deref(),
                path: req.path(),
                query: Some(req.query_string()).filter(|q| !q.is_empty()),
                scheme: info.scheme(),
                host: Some(server::strip_port(info.host())),
                user_agent,
                client: info.realip_remote_addr(),
            },
        );
        let cx = active.cx.clone();
        let future = {
            let _guard = cx.clone().attach();
            self.inner.call(req)
        };
        let server = self.server.clone();
        Box::pin(
            async move {
                let result = future.await;
                let status = match &result {
                    Ok(res) => res.status(),
                    Err(e) => e.as_response_error().status_code(),
                };
                server.finish(active, Some(status.as_u16()));
                result
            }
            .with_context(cx),
        )
    }
}
