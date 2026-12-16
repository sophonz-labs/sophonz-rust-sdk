//! `SOPHONZ_API_KEY=... OTEL_SERVICE_NAME=hello-axum cargo run --example axum --features axum`
//! then `curl localhost:3000/hello/ada`. Without `SOPHONZ_API_KEY` it runs and sends nothing.

use axum::extract::Path;
use axum::routing::get;
use axum::Router;

async fn hello(Path(name): Path<String>) -> String {
    format!("hello, {name}\n")
}

#[tokio::main]
async fn main() {
    let _sophonz = sophonz::init_from_env().expect("init sophonz");
    let app = Router::new()
        .route("/hello/{name}", get(hello))
        .layer(sophonz::axum::layer());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000")
        .await
        .unwrap();
    axum::serve(listener, app).await.unwrap();
}
