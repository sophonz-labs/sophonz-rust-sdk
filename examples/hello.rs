use sophonz::opentelemetry::trace::{Span, Tracer};

fn main() {
    let key = std::env::var("SOPHONZ_API_KEY").expect("set SOPHONZ_API_KEY");
    let mut config = sophonz::Config::new(key, "sophonz-rust-hello", sophonz::Platform::Desktop);
    config.endpoint = std::env::var("SOPHONZ_ENDPOINT").ok();
    let sophonz = sophonz::init(config).expect("init sophonz");

    let mut span = sophonz.tracer().start("hello");
    log::Log::log(
        &sophonz.log_bridge(),
        &log::Record::builder()
            .level(log::Level::Info)
            .target("hello")
            .args(format_args!("hello from sophonz-rust"))
            .build(),
    );
    span.end();

    println!("session.id = {}", sophonz.session_id().unwrap_or("-"));
    sophonz.shutdown();
}
