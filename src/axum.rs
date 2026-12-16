//! axum integration: the tower layer plus the matched route (`MatchedPath`) as `http.route`.

/// Use with `Router::layer`, after `sophonz::init`. Requests that match no route are named by
/// method alone.
pub fn layer() -> crate::tower::Layer {
    crate::tower::Layer::new(|ext| {
        ext.get::<::axum::extract::MatchedPath>()
            .map(|m| m.as_str())
    })
}
