# 0.1.1

- Log records get a `timestamp` when the `log` bridge leaves it unset. Without it the collector stored them at 1970 and the table's TTL dropped them, so no log from 0.1.0 ever showed up.
- `examples/hello.rs` takes `SOPHONZ_ENDPOINT`.

# 0.1.0

- First release: traces and logs over OTLP http/protobuf to the Sophonz collector, authenticated with the service key.
- Resource attributes for service, deployment environment, SDK, OS and architecture; `client.platform = DESKTOP` for desktop apps.
- Per-process `session.id` on every span and log record for desktop apps.
- Panic hook that sends an error log record with the panic message and backtrace before the process exits.
- `log` bridge that can sit next to an existing logger.
