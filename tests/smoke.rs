use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sophonz::opentelemetry::trace::{Span, Tracer};
use sophonz::{init, Config, Platform};

type Requests = Arc<Mutex<Vec<(String, String, Vec<u8>)>>>;

fn serve(stream: TcpStream, requests: Requests) {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut stream = stream;
    loop {
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
            return;
        }
        let path = request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or("")
            .to_string();
        let (mut auth, mut len) = (String::new(), 0usize);
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            match name.to_ascii_lowercase().as_str() {
                "authorization" => auth = value.trim().to_string(),
                "content-length" => len = value.trim().parse().unwrap(),
                _ => {}
            }
        }
        let mut body = vec![0; len];
        reader.read_exact(&mut body).unwrap();
        requests.lock().unwrap().push((path, auth, body));
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
    }
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

#[test]
fn sends_traces_and_logs_with_key_and_session() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let requests: Requests = Arc::default();
    let server_requests = requests.clone();
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    let r = server_requests.clone();
                    std::thread::spawn(move || serve(stream, r));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    });

    let mut config = Config::new("test-key", "smoke", Platform::Desktop);
    config.endpoint = Some(format!("http://127.0.0.1:{port}"));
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
    span.end();
    sophonz.shutdown();

    let requests = requests.lock().unwrap();
    for path in ["/v1/logs", "/v1/traces"] {
        let sent: Vec<_> = requests.iter().filter(|(p, _, _)| p == path).collect();
        assert!(!sent.is_empty(), "no request to {path}");
        assert!(sent.iter().all(|(_, auth, _)| auth == "test-key"));
        let body: Vec<u8> = sent.iter().flat_map(|(_, _, b)| b.clone()).collect();
        for needle in ["service.key", "DESKTOP", "session.id", session.as_str()] {
            assert!(contains(&body, needle), "{path} body lacks {needle}");
        }
    }
    let logs: Vec<u8> = requests
        .iter()
        .filter(|(p, _, _)| p == "/v1/logs")
        .flat_map(|(_, _, b)| b.clone())
        .collect();
    for needle in ["panic: ", "smoke-boom", "exception.stacktrace"] {
        assert!(contains(&logs, needle), "panic record lacks {needle}");
    }
}
