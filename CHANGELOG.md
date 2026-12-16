# 0.2.0

- `Config::from_env()` and `sophonz::init_from_env()`, reading the same variables as the Python SDK. Without `SOPHONZ_API_KEY`, `init_from_env` returns a handle that sends nothing.
- Metrics: an OTLP http/protobuf meter provider to `<endpoint>/v1/metrics`, registered globally and flushed with the handle.
- Redaction on export, same contract as the browser SDK: URL sanitizing on by default for `url.full`, `http.url`, `url.query`, `http.target`; attribute scrubbing by key, empty by default.
- `init` sets the W3C trace context propagator globally.
- Features `tower`, `axum`, `actix-web`: server spans and `http.server.request.duration`.
- Feature `reqwest`: client spans and `traceparent` injection.
- Feature `tracing`: `Sophonz::tracing_layer()` bridges `tracing` spans and events.
- `Config` has new public fields. Code that builds it with `Config::new` keeps compiling; a struct literal needs the new fields.

# 0.1.1

- Log records get a `timestamp` when the `log` bridge leaves it unset. Without it the collector stored them at 1970 and the table's TTL dropped them, so no log from 0.1.0 ever showed up.
- `examples/hello.rs` takes `SOPHONZ_ENDPOINT`.

# 0.1.0

- First release: traces and logs over OTLP http/protobuf to the Sophonz collector, authenticated with the service key.
- Resource attributes for service, deployment environment, SDK, OS and architecture; `client.platform = DESKTOP` for desktop apps.
- Per-process `session.id` on every span and log record for desktop apps.
- Panic hook that sends an error log record with the panic message and backtrace before the process exits.
- `log` bridge that can sit next to an existing logger.
