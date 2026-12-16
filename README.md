# Sophonz Rust SDK

OpenTelemetry-based SDK that sends traces, metrics and logs from Rust apps to Sophonz. It exports over OTLP http/protobuf to `https://in.sophonz.ai` and needs no async runtime.

## Install

The crate is not on crates.io. Add it as a git dependency pinned to a tag:

```toml
[dependencies]
sophonz = { git = "https://github.com/sophonz-labs/sophonz-rust-sdk", tag = "v0.2.0", features = ["axum"] }
```

The repository is private, so cargo needs read access. Set `CARGO_NET_GIT_FETCH_WITH_CLI=true` and use a git that is authenticated to GitHub.

| Feature | Adds |
|---|---|
| (default) | Traces, metrics, logs, panic capture, `Config::from_env()`, redaction |
| `tower` | `sophonz::tower::layer()` for any `http::Request` tower service (hyper, tonic) |
| `axum` | `sophonz::axum::layer()`: the tower layer plus the matched route |
| `actix-web` | `sophonz::actix::Sophonz` middleware |
| `reqwest` | `sophonz::reqwest::send()` for outgoing requests |
| `tracing` | `Sophonz::tracing_layer()` for crates instrumented with `tracing` |

## Usage

Server apps configure through the environment:

```rust
let _sophonz = sophonz::init_from_env()?; // keep the handle alive until exit
```

Desktop apps, or code that sets values itself:

```rust
use sophonz::opentelemetry::trace::{Span, Tracer};
use sophonz::{Config, Platform};

let mut config = Config::new("<service key>", "my-app", Platform::Desktop);
config.service_version = Some(env!("CARGO_PKG_VERSION").into());
let sophonz = sophonz::init(config)?;

let mut span = sophonz.tracer().start("load-project");
// ...
span.end();

sophonz.shutdown(); // flushes; dropping the handle does the same
```

`init` sets the global tracer and meter providers and the W3C trace context propagator, so `opentelemetry::global::tracer(..)` and `global::meter(..)` work too.

Logs go through `log_bridge()`, which returns a `log::Log`. It is not installed for you:

- An app that already has a logger keeps it and forwards each record to `log_bridge()` as well.
- An app without one can install it directly: `log::set_boxed_logger(Box::new(sophonz.log_bridge()))` followed by `log::set_max_level(..)`.

`Config` fields: `service_key`, `service_name`, `service_version`, `service_namespace`, `deployment_environment` (default `production`), `platform` (`Desktop` or `Server`), `endpoint` (default `https://in.sophonz.ai`), `excluded_paths`, `sanitize_urls` (default `true`), `redact_query_params`, `redact_attributes`.

## Environment

`Config::from_env()` and `init_from_env()` read the same variables as the Python SDK. `platform` is `Server`.

| Variable | Meaning |
|---|---|
| `SOPHONZ_API_KEY` | Service key. When unset, `init_from_env` returns a handle that sends nothing |
| `OTEL_SERVICE_NAME`, `OTEL_SERVICE_VERSION` | Service name (default `unknown_service`) and version |
| `SOPHONZ_SERVICE_NAMESPACE` | Namespace |
| `SOPHONZ_DEPLOYMENT_ENVIRONMENT` | Environment, default `production` |
| `SOPHONZ_EXCLUDED_PATHS` | Comma list of request paths that get no server span. A trailing `*` matches a prefix |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Collector base URL |
| `OTEL_TRACES_SAMPLER`, `OTEL_TRACES_SAMPLER_ARG` | `always_on`, `always_off`, `traceidratio`, `parentbased_always_on` (default), `parentbased_always_off`, `parentbased_traceidratio` |
| `SOPHONZ_REDACT_QUERY_PARAMS` | Comma list of query parameter names redacted in addition to the defaults |
| `SOPHONZ_REDACT_ATTRIBUTES` | Comma list of attribute keys whose values become `REDACTED`. A trailing `*` matches a prefix |

The sampler variables are read by the OpenTelemetry SDK, so they apply to `init` as well.

## Redaction

Applied to spans and log records as they are exported. Same contract as the browser SDK (`@sophonz/redaction`).

URL sanitizing is on by default for the attributes `url.full`, `http.url`, `url.query` and `http.target`:

- The values of `password`, `passwd`, `secret`, `api_key`, `apikey`, `auth`, `authorization`, `token`, `access_token`, `refresh_token`, `jwt`, `session`, `sessionid`, `key`, `private_key`, `client_secret`, `client_id`, `signature`, `hash` become `REDACTED`. The name is kept: `?token=abc` becomes `?token=REDACTED`.
- Names match exactly and case-insensitively after `+` and percent decoding and trimming. `?tokenizer=` is left alone.
- Every occurrence is redacted, and the fragment is scanned too (`#access_token=...`, `#/route?token=...`).
- `user:password@` becomes `REDACTED:REDACTED@`.
- Nothing else in the string changes.

Add names with `config.redact_query_params` or `SOPHONZ_REDACT_QUERY_PARAMS`; turn it off with `config.sanitize_urls = false`.

Attribute scrubbing is empty by default. Keys listed in `config.redact_attributes` or `SOPHONZ_REDACT_ATTRIBUTES` get the value `REDACTED`, whatever its type.

## axum

```rust
let _sophonz = sophonz::init_from_env()?;
let app = Router::new()
    .route("/users/{id}", get(user))
    .layer(sophonz::axum::layer());
```

Per request, the layer extracts W3C trace context from the headers and starts a SERVER span named `{METHOD} {route}` (`GET /users/{id}`), or `{METHOD}` when no route matched. The span is current while the handler runs, so spans and logs made there are its children. Attributes: `http.request.method`, `http.route`, `url.path`, `url.query`, `url.scheme`, `server.address`, `user_agent.original`, `client.address` (first `X-Forwarded-For` entry), `http.response.status_code`. A 5xx response sets `error.type` and an error status.

It also records the histogram `http.server.request.duration` (seconds) with `http.request.method`, `url.scheme`, `http.route`, `http.response.status_code` and `error.type`. Paths in `excluded_paths` get neither.

Build the layer after `init`: it reads the global providers and excluded paths when it is created.

`examples/axum.rs` runs a small server: `cargo run --example axum --features axum`.

## tower

`sophonz::tower::layer()` is the same layer without route lookup, for hyper, tonic or any tower service over `http::Request`:

```rust
let service = tower::ServiceBuilder::new()
    .layer(sophonz::tower::layer())
    .service(my_service);
```

## actix-web

```rust
App::new()
    .wrap(sophonz::actix::Sophonz)
    .route("/items/{id}", web::get().to(item))
```

Same span, attributes and metric as the axum layer. The route comes from `match_pattern()`, and `client.address` from `realip_remote_addr()`.

## reqwest

Works with a plain `reqwest::Client`:

```rust
let res = sophonz::reqwest::send(client.get(url)).await?;
```

It starts a CLIENT span named after the method, a child of the current context, and injects `traceparent` into the request. Attributes: `http.request.method`, `url.full`, `server.address`, `server.port`, `http.response.status_code`; a 4xx or 5xx response or a transport error sets `error.type` and an error status.

## tracing

```rust
use tracing_subscriber::prelude::*;

let sophonz = sophonz::init_from_env()?;
tracing_subscriber::registry()
    .with(sophonz.tracing_layer())
    .init();
```

`tracing` spans become OpenTelemetry spans (`tracing-opentelemetry`), so crates instrumented with `tracing` such as sqlx, tonic and tower-http show up. `tracing` events become Sophonz log records (`opentelemetry-appender-tracing`). Events from the `opentelemetry`, `hyper`, `h2` and `reqwest` targets are not sent as logs, because the exporter itself uses them.

## What is sent

Traces go to `<endpoint>/v1/traces`, metrics to `<endpoint>/v1/metrics` and logs to `<endpoint>/v1/logs`, each with the header `authorization: <service key>`.

Resource attributes (empty values are left out):

| Attribute | Value |
|---|---|
| `service.name` | `service_name` |
| `service.version` | `service_version` |
| `service.namespace` | `service_namespace` |
| `deployment.environment.name` | `deployment_environment`, default `production` |
| `service.key` | `service_key` |
| `client.platform` | `DESKTOP` for `Platform::Desktop`, absent for `Server` |
| `telemetry.sdk.name` | `sophonz-rust` |
| `telemetry.sdk.version` | crate version |
| `telemetry.sdk.language` | `rust` |
| `os.name`, `os.type` | `std::env::consts::OS` |
| `host.arch` | `std::env::consts::ARCH` |

For `Platform::Desktop`, every span and log record also carries `session.id`: 32 lowercase hex characters, generated once per process. `Sophonz::session_id()` returns it.

On panic, the SDK sends one log record at Error severity with body `panic: <info>` and attributes `exception.type = panic`, `exception.message`, and `exception.stacktrace` (backtrace, up to 16 KiB), flushes it, then runs the previous panic hook.

Metrics carry no exemplars: the OpenTelemetry metrics SDK 0.33 does not record them.

## Not in 0.2

- Native crash reports and minidumps
- `os.version`
- `SOPHONZ_DEBUG`

## Runtime

No tokio runtime is needed for the default features. Traces and logs use batch processors and metrics a periodic reader, each on its own background thread, and export uses the blocking reqwest client. `init` can be called inside a tokio runtime.
