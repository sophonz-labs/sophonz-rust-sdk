mod common;

use common::{bodies, capture, contains, otlp};
use sophonz::opentelemetry::trace::{Span, Tracer};
use sophonz::opentelemetry::KeyValue;
use sophonz::{init, Config, Platform};

#[test]
fn sends_traces_metrics_and_logs_with_key_and_session() {
    let (endpoint, requests) = capture();
    let mut config = Config::new("test-key", "smoke", Platform::Desktop);
    config.endpoint = Some(endpoint);
    config.redact_attributes = vec!["app.email".into()];
    let sophonz = init(config).unwrap();
    let session = sophonz.session_id().unwrap().to_string();

    log::Log::log(
        &sophonz.log_bridge(),
        &log::Record::builder()
            .level(log::Level::Info)
            .target("smoke")
            .args(format_args!("hello from smoke"))
            .build(),
    );
    // The hook runs on the panicking thread; joining keeps the test process alive.
    let _ = std::thread::spawn(|| panic!("smoke-boom")).join();
    let mut span = sophonz.tracer().start("smoke-span");
    span.set_attribute(KeyValue::new(
        "url.full",
        "https://u:p@x.test/a?token=s3cr3t&page=2",
    ));
    span.set_attribute(KeyValue::new("app.email", "ada@example.com"));
    span.end();
    sophonz::opentelemetry::global::meter("smoke")
        .u64_counter("smoke.count")
        .build()
        .add(1, &[]);
    sophonz.shutdown();

    for path in ["/v1/logs", "/v1/traces", "/v1/metrics"] {
        let sent = requests.lock().unwrap();
        let sent: Vec<_> = sent.iter().filter(|r| r.path == path).collect();
        assert!(!sent.is_empty(), "no request to {path}");
        assert!(sent.iter().all(|r| r.auth == "test-key"));
        let body: Vec<u8> = sent.iter().flat_map(|r| r.body.clone()).collect();
        assert!(
            contains(&body, "service.key"),
            "{path} body lacks service.key"
        );
        if path != "/v1/metrics" {
            for needle in ["DESKTOP", "session.id", session.as_str()] {
                assert!(contains(&body, needle), "{path} body lacks {needle}");
            }
        }
    }
    assert!(contains(
        &bodies(&requests, "/v1/metrics").concat(),
        "smoke.count"
    ));
    let logs = bodies(&requests, "/v1/logs").concat();
    for needle in ["panic: ", "smoke-boom", "exception.stacktrace"] {
        assert!(contains(&logs, needle), "panic record lacks {needle}");
    }

    let spans = otlp::spans(&bodies(&requests, "/v1/traces"));
    let span = spans.iter().find(|s| s.name == "smoke-span").unwrap();
    assert_eq!(
        otlp::attr(span, "url.full").as_deref(),
        Some("https://REDACTED:REDACTED@x.test/a?token=REDACTED&page=2")
    );
    assert_eq!(otlp::attr(span, "app.email").as_deref(), Some("REDACTED"));
}
