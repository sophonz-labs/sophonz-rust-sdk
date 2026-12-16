//! Redaction applied to what is exported, same contract as the Sophonz browser SDK
//! (`@sophonz/redaction`): URL sanitizing on by default, attribute scrubbing empty by default.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use opentelemetry::logs::{AnyValue, LogRecord as _, Logger as _, LoggerProvider as _};
use opentelemetry::{InstrumentationScope, Value};
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::logs::{LogProcessor, SdkLogRecord, SdkLogger, SdkLoggerProvider};
use opentelemetry_sdk::trace::{SpanData, SpanExporter};
use opentelemetry_sdk::Resource;

use crate::Config;

pub(crate) const REDACTED: &str = "REDACTED";

/// Ported from the OpenTelemetry browser navigation instrumentation's `defaultSanitizeUrl`.
const DEFAULT_QUERY_PARAMS: [&str; 19] = [
    "password",
    "passwd",
    "secret",
    "api_key",
    "apikey",
    "auth",
    "authorization",
    "token",
    "access_token",
    "refresh_token",
    "jwt",
    "session",
    "sessionid",
    "key",
    "private_key",
    "client_secret",
    "client_id",
    "signature",
    "hash",
];

#[derive(Debug, Default)]
pub(crate) struct Redactor {
    /// Normalized query parameter names; `None` turns URL sanitizing off.
    params: Option<HashSet<String>>,
    keys: Vec<String>,
}

impl Redactor {
    pub(crate) fn new(config: &Config) -> Arc<Self> {
        let params = config.sanitize_urls.then(|| {
            DEFAULT_QUERY_PARAMS
                .into_iter()
                .chain(config.redact_query_params.iter().map(String::as_str))
                .map(normalize_name)
                .filter(|n| !n.is_empty())
                .collect()
        });
        Arc::new(Redactor {
            params,
            keys: config.redact_attributes.clone(),
        })
    }

    /// The replacement for an attribute, or `None` to keep it as is.
    fn replace(&self, key: &str, value: Option<&str>) -> Option<String> {
        if self.keys.iter().any(|k| crate::matches(k, key)) {
            return Some(REDACTED.into());
        }
        let (params, value) = (self.params.as_ref()?, value?);
        let out = match key {
            "url.query" => scrub_params(value, params),
            "url.full" | "http.url" | "http.target" => sanitize(value, params),
            _ => return None,
        };
        (out != value).then_some(out)
    }
}

/// Redacts `user:password@` and the values of the given query parameters, leaving every other byte
/// alone. String-based, so nothing is parsed and nothing can fail.
fn sanitize(url: &str, params: &HashSet<String>) -> String {
    // The fragment runs to the end, so a `?` after the `#` belongs to it.
    let (before_hash, fragment) = match url.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (url, None),
    };
    let (head, query) = match before_hash.split_once('?') {
        Some((h, q)) => (h, Some(q)),
        None => (before_hash, None),
    };
    let mut out = redact_credentials(head);
    if let Some(q) = query {
        out.push('?');
        out.push_str(&scrub_params(q, params));
    }
    if let Some(f) = fragment {
        out.push('#');
        // `#access_token=...` (OAuth implicit grant) or a hash route `#/checkout?token=...`.
        match f.split_once('?') {
            Some((route, q)) => {
                out.push_str(route);
                out.push('?');
                out.push_str(&scrub_params(q, params));
            }
            None => out.push_str(&scrub_params(f, params)),
        }
    }
    out
}

/// Every occurrence is redacted on its own; the key is kept so the telemetry still shows a secret was there.
fn scrub_params(query: &str, params: &HashSet<String>) -> String {
    query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((name, _)) if params.contains(&normalize_name(name)) => {
                format!("{name}={REDACTED}")
            }
            _ => pair.to_string(),
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// `+` to space, percent escapes decoded (raw on a malformed escape), trimmed, lower-cased.
fn normalize_name(raw: &str) -> String {
    let plus = raw.replace('+', " ");
    percent_decode(&plus).unwrap_or(plus).trim().to_lowercase()
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            out.push(u8::from_str_radix(s.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `user:pass@host` becomes `REDACTED:REDACTED@host`, `token@host` becomes `REDACTED@host`.
/// Only inside an authority, so `mailto:a@b` and `/users/@ada` are left alone.
fn redact_credentials(head: &str) -> String {
    let is_slash = |c: &u8| *c == b'/' || *c == b'\\';
    let b = head.as_bytes();
    let start = if b.len() >= 2 && is_slash(&b[0]) && is_slash(&b[1]) {
        Some(2)
    } else {
        scheme_end(b).and_then(|i| {
            let slashes = b[i..].iter().take_while(|c| is_slash(c)).count();
            (slashes >= 2).then_some(i + slashes)
        })
    };
    let Some(start) = start else {
        return head.to_string();
    };
    let end = b[start..]
        .iter()
        .position(is_slash)
        .map_or(b.len(), |p| start + p);
    // The last `@` delimits userinfo; an earlier one may be part of the password.
    let Some(at) = head[start..end].rfind('@') else {
        return head.to_string();
    };
    let replacement = if head[start..start + at].contains(':') {
        "REDACTED:REDACTED"
    } else {
        REDACTED
    };
    format!("{}{replacement}{}", &head[..start], &head[start + at..])
}

/// Length of a leading `scheme:`, if there is one.
fn scheme_end(b: &[u8]) -> Option<usize> {
    if !b.first()?.is_ascii_alphabetic() {
        return None;
    }
    let n = b[1..]
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'.' | b'-'))
        .count();
    (b.get(1 + n) == Some(&b':')).then_some(n + 2)
}

/// Wraps the span exporter: the batch processor keeps its own copy of each span, so this is the
/// last point where attributes can still be changed.
#[derive(Debug)]
pub(crate) struct Spans<E> {
    pub(crate) inner: E,
    pub(crate) redactor: Arc<Redactor>,
}

impl<E: SpanExporter> SpanExporter for Spans<E> {
    fn export(
        &self,
        mut batch: Vec<SpanData>,
    ) -> impl std::future::Future<Output = OTelSdkResult> + Send {
        for kv in batch.iter_mut().flat_map(|s| s.attributes.iter_mut()) {
            let text = match &kv.value {
                Value::String(s) => Some(s.as_str()),
                _ => None,
            };
            if let Some(v) = self.redactor.replace(kv.key.as_str(), text) {
                kv.value = v.into();
            }
        }
        self.inner.export(batch)
    }
    fn shutdown_with_timeout(&self, timeout: Duration) -> OTelSdkResult {
        self.inner.shutdown_with_timeout(timeout)
    }
    fn force_flush(&self) -> OTelSdkResult {
        self.inner.force_flush()
    }
    fn set_resource(&mut self, resource: &Resource) {
        self.inner.set_resource(resource)
    }
}

/// Runs before the batch log processor. `SdkLogRecord` has no way to change an attribute in place,
/// so a record that needs redaction is rebuilt from a blank one.
#[derive(Debug)]
pub(crate) struct Logs {
    redactor: Arc<Redactor>,
    blank: SdkLogger,
}

impl Logs {
    pub(crate) fn new(redactor: Arc<Redactor>) -> Self {
        let blank = SdkLoggerProvider::builder().build().logger("sophonz");
        Logs { redactor, blank }
    }

    fn replace(&self, key: &str, value: &AnyValue) -> Option<String> {
        let text = match value {
            AnyValue::String(s) => Some(s.as_str()),
            _ => None,
        };
        self.redactor.replace(key, text)
    }
}

impl LogProcessor for Logs {
    fn emit(&self, record: &mut SdkLogRecord, _scope: &InstrumentationScope) {
        if !record
            .attributes_iter()
            .any(|(k, v)| self.replace(k.as_str(), v).is_some())
        {
            return;
        }
        let mut out = self.blank.create_log_record();
        if let Some(v) = record.event_name() {
            out.set_event_name(v);
        }
        if let Some(v) = record.target() {
            out.set_target(v.clone());
        }
        if let Some(v) = record.timestamp() {
            out.set_timestamp(v);
        }
        if let Some(v) = record.observed_timestamp() {
            out.set_observed_timestamp(v);
        }
        if let Some(v) = record.severity_text() {
            out.set_severity_text(v);
        }
        if let Some(v) = record.severity_number() {
            out.set_severity_number(v);
        }
        if let Some(v) = record.body() {
            out.set_body(v.clone());
        }
        if let Some(t) = record.trace_context() {
            out.set_trace_context(t.trace_id, t.span_id, t.trace_flags);
        }
        for (k, v) in record.attributes_iter() {
            match self.replace(k.as_str(), v) {
                Some(new) => out.add_attribute(k.clone(), new),
                None => out.add_attribute(k.clone(), v.clone()),
            }
        }
        *record = out;
    }
    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }
    fn shutdown_with_timeout(&self, _timeout: Duration) -> OTelSdkResult {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Platform;

    fn redactor(extra: &[&str]) -> Arc<Redactor> {
        let mut c = Config::new("k", "svc", Platform::Server);
        c.redact_query_params = extra.iter().map(|s| s.to_string()).collect();
        Redactor::new(&c)
    }

    fn sanitize_with(extra: &[&str], url: &str) -> String {
        sanitize(url, redactor(extra).params.as_ref().unwrap())
    }

    fn s(url: &str) -> String {
        sanitize_with(&[], url)
    }

    #[test]
    fn redacts_every_default_param_anywhere_in_the_query() {
        for p in DEFAULT_QUERY_PARAMS {
            assert_eq!(
                s(&format!("https://x.test/v1?{p}=s3cr3t")),
                format!("https://x.test/v1?{p}=REDACTED")
            );
            assert_eq!(
                s(&format!("https://x.test/p?page=2&{p}=s3cr3t&sort=asc")),
                format!("https://x.test/p?page=2&{p}=REDACTED&sort=asc")
            );
        }
    }

    #[test]
    fn matches_names_exactly_and_case_insensitively() {
        for p in ["Token", "TOKEN", "Access_Token", "APIKEY", "Client_Secret"] {
            assert_eq!(
                s(&format!("https://x.test/p?{p}=abc")),
                format!("https://x.test/p?{p}=REDACTED")
            );
        }
        for p in [
            "tokenizer",
            "keyword",
            "monkey",
            "author",
            "hashtag",
            "sessions",
            "client_identity",
            "api-key",
        ] {
            let url = format!("https://x.test/p?{p}=v");
            assert_eq!(s(&url), url);
        }
        assert_eq!(
            s("https://x.test/p?tokenizer=bpe&token=abc"),
            "https://x.test/p?tokenizer=bpe&token=REDACTED"
        );
    }

    #[test]
    fn decodes_and_trims_names() {
        assert_eq!(
            s("https://x.test/p?%74oken=abc"),
            "https://x.test/p?%74oken=REDACTED"
        );
        assert_eq!(
            s("https://x.test/p?%20token=abc"),
            "https://x.test/p?%20token=REDACTED"
        );
        assert_eq!(
            s("https://x.test/p?token+=abc"),
            "https://x.test/p?token+=REDACTED"
        );
        assert_eq!(
            s("https://x.test/p?to+ken=abc"),
            "https://x.test/p?to+ken=abc"
        );
        assert_eq!(
            s("https://x.test/p?token=%zz"),
            "https://x.test/p?token=REDACTED"
        );
        assert_eq!(s("?%zz=abc"), "?%zz=abc");
    }

    #[test]
    fn redacts_each_occurrence_and_keeps_shape() {
        assert_eq!(
            s("https://x.test/p?token=a&token=b&token=c"),
            "https://x.test/p?token=REDACTED&token=REDACTED&token=REDACTED"
        );
        assert_eq!(
            s("https://x.test/p?token="),
            "https://x.test/p?token=REDACTED"
        );
        assert_eq!(
            s("https://x.test/p?token&debug"),
            "https://x.test/p?token&debug"
        );
        assert_eq!(s("https://x.test/p?=value"), "https://x.test/p?=value");
        assert_eq!(s("https://x.test/p?"), "https://x.test/p?");
    }

    #[test]
    fn redacts_credentials_only_in_the_authority() {
        assert_eq!(
            s("https://alice:hunter2@x.test/p"),
            "https://REDACTED:REDACTED@x.test/p"
        );
        assert_eq!(
            s("https://s3cr3t-token@x.test/p"),
            "https://REDACTED@x.test/p"
        );
        assert_eq!(
            s("//alice:hunter2@cdn.test/lib.js"),
            "//REDACTED:REDACTED@cdn.test/lib.js"
        );
        assert_eq!(
            s("https://alice:p%40ss@x.test/p"),
            "https://REDACTED:REDACTED@x.test/p"
        );
        assert_eq!(
            s("https://alice:hunter2@x.test:8443/p"),
            "https://REDACTED:REDACTED@x.test:8443/p"
        );
        assert_eq!(
            s("https://alice:hunter2@x.test"),
            "https://REDACTED:REDACTED@x.test"
        );
        assert_eq!(
            s("https:\\\\alice:hunter2@x.test\\p"),
            "https:\\\\REDACTED:REDACTED@x.test\\p"
        );
        for url in [
            "mailto:ada@example.com",
            "https://x.test/users/@ada/posts",
            "/users/@ada/posts",
            "https://x.test/s?q=ada@example.com",
        ] {
            assert_eq!(s(url), url);
        }
    }

    #[test]
    fn scans_the_fragment() {
        assert_eq!(
            s("https://app.test/cb#access_token=ya29.abc&token_type=Bearer"),
            "https://app.test/cb#access_token=REDACTED&token_type=Bearer"
        );
        assert_eq!(
            s("https://app.test/#/checkout?token=abc&step=2"),
            "https://app.test/#/checkout?token=REDACTED&step=2"
        );
        assert_eq!(
            s("https://x.test/p#frag?token=abc"),
            "https://x.test/p#frag?token=REDACTED"
        );
        assert_eq!(
            s("https://x.test/p?token=q#jwt=f"),
            "https://x.test/p?token=REDACTED#jwt=REDACTED"
        );
        for url in [
            "https://x.test/docs#installation",
            "https://app.test/#/orders/42",
            "https://x.test/p#",
        ] {
            assert_eq!(s(url), url);
        }
    }

    #[test]
    fn changes_nothing_else() {
        assert_eq!(s("/api/v1/me?token=abc"), "/api/v1/me?token=REDACTED");
        assert_eq!(
            s("not a url?password=hunter2"),
            "not a url?password=REDACTED"
        );
        assert_eq!(
            s("HTTPS://X.TEST/p?token=a"),
            "HTTPS://X.TEST/p?token=REDACTED"
        );
        assert_eq!(
            s("https://x.test/s?q=a%20b&tags=x,y&token=t"),
            "https://x.test/s?q=a%20b&tags=x,y&token=REDACTED"
        );
        for url in [
            "http://x.test",
            "http://x.test:80/p",
            "https://x.test/a/b?page=2#section-3",
            "data:text/plain;base64,SGVsbG8=",
            "blob:https://x.test/9c1f",
        ] {
            assert_eq!(s(url), url);
        }
    }

    #[test]
    fn never_panics_and_is_idempotent() {
        for url in [
            "",
            "   ",
            "?",
            "#",
            "??",
            "&&&",
            "://",
            "http://",
            "https://[",
            "%",
            "%zz",
            "\\\\",
            "@@@",
            "https://@@@x.test/",
            "é?ü=ß#ñ",
            "a%e9=1",
        ] {
            let once = s(url);
            assert_eq!(s(&once), once, "{url}");
        }
        let once = s("https://alice:hunter2@x.test/p?token=a&token=b#jwt=c");
        assert_eq!(s(&once), once);
        let long = format!("https://x.test/p?{}&token=abc", "a=".repeat(20000));
        assert!(s(&long).ends_with("token=REDACTED"));
    }

    #[test]
    fn extra_names_add_to_the_defaults() {
        assert_eq!(
            sanitize_with(
                &["X-Api-Key", "sig", ""],
                "https://x.test/p?x-API-key=a&sig=b&password=c&=d"
            ),
            "https://x.test/p?x-API-key=REDACTED&sig=REDACTED&password=REDACTED&=d"
        );
    }

    #[test]
    fn replace_picks_keys_and_respects_the_off_switch() {
        let mut c = Config::new("k", "svc", Platform::Server);
        c.redact_attributes = vec!["app.email".into(), "http.request.header.*".into()];
        let r = Redactor::new(&c);
        assert_eq!(
            r.replace("url.query", Some("a=1&token=x")).as_deref(),
            Some("a=1&token=REDACTED")
        );
        assert_eq!(
            r.replace("http.target", Some("/p?jwt=x")).as_deref(),
            Some("/p?jwt=REDACTED")
        );
        assert_eq!(r.replace("url.full", Some("https://x.test/?page=1")), None);
        assert_eq!(r.replace("app.note", Some("?token=x")), None);
        assert_eq!(r.replace("app.email", None).as_deref(), Some(REDACTED));
        assert_eq!(
            r.replace("http.request.header.cookie", Some("c"))
                .as_deref(),
            Some(REDACTED)
        );
        assert_eq!(r.replace("app.emails", Some("c")), None);
        c.sanitize_urls = false;
        assert_eq!(
            Redactor::new(&c).replace("url.full", Some("https://a:b@x.test/?token=x")),
            None
        );
    }

    #[test]
    fn log_records_are_rebuilt_with_redacted_attributes() {
        let logs = Logs::new(redactor(&[]));
        let mut record = logs.blank.create_log_record();
        record.set_body("hello".into());
        record.set_severity_number(opentelemetry::logs::Severity::Warn);
        record.add_attribute("url.full", "https://x.test/?token=abc");
        record.add_attribute("n", 1);
        let scope = InstrumentationScope::builder("t").build();
        logs.emit(&mut record, &scope);
        let attrs: Vec<_> = record.attributes_iter().cloned().collect();
        assert_eq!(attrs[0].1, AnyValue::from("https://x.test/?token=REDACTED"));
        assert_eq!(attrs[1].1, AnyValue::from(1));
        assert_eq!(record.body(), Some(&AnyValue::from("hello")));
        assert_eq!(
            record.severity_number(),
            Some(opentelemetry::logs::Severity::Warn)
        );
    }
}
