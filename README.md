# Sophonz Rust SDK

OpenTelemetry-based SDK that sends traces and logs from Rust apps to Sophonz. It exports over OTLP http/protobuf to `https://in.sophonz.ai` and needs no async runtime.

## Install

The crate is not on crates.io. Add it as a git dependency pinned to a tag:

```toml
[dependencies]
sophonz = { git = "https://github.com/sophonz-labs/sophonz-rust-sdk", tag = "v0.1.0" }
```

The repository is private, so cargo needs read access. Set `CARGO_NET_GIT_FETCH_WITH_CLI=true` and use a git that is authenticated to GitHub.

## Usage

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

`init` also sets the global tracer provider, so `opentelemetry::global::tracer(..)` works too.

Logs go through `log_bridge()`, which returns a `log::Log`. It is not installed for you:

- An app that already has a logger keeps it and forwards each record to `log_bridge()` as well.
- An app without one can install it directly: `log::set_boxed_logger(Box::new(sophonz.log_bridge()))` followed by `log::set_max_level(..)`.

`Config` fields: `service_key`, `service_name`, `service_version`, `service_namespace`, `deployment_environment` (default `production`), `platform` (`Desktop` or `Server`), `endpoint` (default `https://in.sophonz.ai`).

## What is sent

Traces go to `<endpoint>/v1/traces` and logs to `<endpoint>/v1/logs`, each with the header `authorization: <service key>`.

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

## Not in 0.1

- Metrics
- Native crash reports and minidumps
- `os.version`
- Automatic HTTP instrumentation

## Runtime

No tokio runtime is needed. Each signal uses a batch processor with its own background thread, and export uses the blocking reqwest client.
