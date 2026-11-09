# 0.1.0

- First release: traces and logs over OTLP http/protobuf to the Sophonz collector, authenticated with the service key.
- Resource attributes for service, deployment environment, SDK, OS and architecture; `client.platform = DESKTOP` for desktop apps.
- Per-process `session.id` on every span and log record for desktop apps.
- Panic hook that sends an error log record with the panic message and backtrace before the process exits.
- `log` bridge that can sit next to an existing logger.
