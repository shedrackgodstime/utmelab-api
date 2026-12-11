//! Public HTTP router. Merges versioned routers; surface-wide HTTP layers
//! attach here, global limits stay in `routes`.
//!
//! CORS is permissive on purpose: browser and app clients call us directly,
//! and they do it with a short-lived bearer token minted for that purpose, so
//! a wildcard origin adds no exposure the credential model did not already
//! accept. Credentials travel in a header, never in a cookie, so a wildcard
//! origin cannot turn a browser into an ambient authority.

pub mod middleware;
pub mod openapi;
pub mod v1;

use axum::{middleware::from_fn, middleware::from_fn_with_state, Router};
use tower_http::cors::{AllowHeaders, AllowMethods, AllowOrigin, CorsLayer, ExposeHeaders};

use crate::{auth::api_key::verify_key, config::Config, state::AppState};

pub fn router(state: AppState, cfg: &Config) -> Router<AppState> {
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::any())
        .allow_methods(AllowMethods::list([
            axum::http::Method::GET,
            axum::http::Method::POST,
        ]))
        .allow_headers(AllowHeaders::list([
            axum::http::HeaderName::from_static("x-api-key"),
            // Browsers must be allowed to send the validator back. Without
            // this the preflight rejects it and a cached browser client can
            // never get a 304, no matter what the response carries.
            axum::http::HeaderName::from_static("if-none-match"),
            axum::http::header::CONTENT_TYPE,
            axum::http::header::ACCEPT,
            axum::http::header::AUTHORIZATION,
        ]))
        .expose_headers(ExposeHeaders::list([
            axum::http::header::RETRY_AFTER,
            // The question/catalog reads are ETag-validated; a browser client
            // cannot read the validator it is meant to echo otherwise.
            axum::http::header::ETAG,
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderName::from_static("x-bank-version"),
        ]));
    // Reads run on the read budget and carry ETag; reports and token minting
    // write (a report pushes to the cloud, a mint inserts a token row), so they
    // sit outside both and take the global write budget from `routes`. Same
    // split as `internal` and `mcp`, where the verb, not the path, picks the
    // budget.
    //
    // `verify_key` rides inside each budget, so key verification is bounded by
    // the same timeout as the work it guards, and outside CORS (applied last
    // below, so a preflight is answered before the gate and never needs a key).
    let reads = v1::router(state.clone())
        .layer(from_fn_with_state(state.clone(), verify_key))
        .layer(from_fn(middleware::etag))
        .layer(cfg.fast_timeout());
    // The catalog snapshot is the one read larger than the generic ETag
    // layer's collect cap, and its handler already holds prebuilt bytes and a
    // strong ETag. Mount it outside that layer: the handler answers
    // If-None-Match from the cache, so a cold revalidation never touches the
    // store, serialises the tree, or hashes a body.
    let catalog = v1::catalog::router(state.clone())
        .layer(from_fn_with_state(state.clone(), verify_key))
        .layer(cfg.fast_timeout());
    // The discovery surface is the one place with no key to verify, so it is
    // mounted without `verify_key`; an IP ceiling stands in for the quota a key
    // would otherwise carry. Keeping it a separate router is what makes the
    // divide structural rather than a property of each handler.
    let public = v1::public::router(state.clone())
        .layer(from_fn_with_state(state.clone(), middleware::public_limit))
        .layer(from_fn(middleware::etag))
        .layer(from_fn(middleware::public_cache))
        .layer(cfg.fast_timeout());
    let writes = v1::reports::router(state.clone())
        .merge(v1::tokens::router(state.clone()))
        .layer(from_fn_with_state(state.clone(), verify_key));
    Router::new()
        .merge(reads)
        .merge(catalog)
        .merge(public)
        .merge(writes)
        .layer(from_fn_with_state(state.clone(), middleware::bank_version))
        .layer(cors)
}

#[cfg(test)]
mod tests {
    use axum::http::{header, Request, StatusCode};
    use tower::ServiceExt;

    /// Browser caching is a CORS contract too: the preflight has to allow
    /// the validator the client echoes, and the actual response has to expose
    /// the ETag it stores. Both were absent while the API itself supported
    /// 304s, which made every browser read a full body.
    #[tokio::test]
    async fn cors_lets_a_browser_revalidate_with_etags() {
        let app = crate::routes::router(
            crate::testing::state_without_db(true),
            &crate::config::Config::default(),
        );
        let preflight = Request::builder()
            .method("OPTIONS")
            .uri("/api/v1/questions")
            .header(header::ORIGIN, "https://app.example")
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
            .header(
                header::ACCESS_CONTROL_REQUEST_HEADERS,
                "x-api-key,if-none-match",
            )
            .body(axum::body::Body::empty())
            .expect("request");
        let res = app.clone().oneshot(preflight).await.expect("preflight");
        let allowed = res
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(
            allowed
                .split(',')
                .any(|h| h.trim().eq_ignore_ascii_case("if-none-match")),
            "the validator must survive the preflight: {allowed}"
        );

        let read = Request::builder()
            .method("GET")
            .uri("/api/v1/topics/JAMB/physics/mechanics")
            .header(header::ORIGIN, "https://app.example")
            .body(axum::body::Body::empty())
            .expect("request");
        let res = app.oneshot(read).await.expect("read");
        let exposed = res
            .headers()
            .get(header::ACCESS_CONTROL_EXPOSE_HEADERS)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(
            exposed
                .split(',')
                .any(|h| h.trim().eq_ignore_ascii_case("etag")),
            "the response ETag must be readable: {exposed}"
        );
        assert!(
            exposed
                .split(',')
                .any(|h| h.trim().eq_ignore_ascii_case("x-bank-version")),
            "the response x-bank-version must be readable: {exposed}"
        );
        assert!(
            res.headers().contains_key("x-bank-version"),
            "x-bank-version must be present on responses"
        );
    }

    /// A CORS preflight carries no key. CORS is the outermost layer, so the
    /// `verify_key` gate never sees it: a browser's OPTIONS must be answered,
    /// not refused. The stateless app proves the layer stack alone decides it,
    /// since a gate that ran would fail on the absent replica.
    #[tokio::test]
    async fn cors_preflight_is_answered_before_the_key_gate() {
        let app = crate::routes::router(
            crate::testing::state_without_db(true),
            &crate::config::Config::default(),
        );
        let req = Request::builder()
            .method("OPTIONS")
            .uri("/api/v1/questions")
            .header(header::ORIGIN, "https://app.example")
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
            .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "x-api-key")
            .body(axum::body::Body::empty())
            .expect("request");
        let res = app.oneshot(req).await.expect("preflight");
        assert_eq!(res.status(), StatusCode::OK);
        assert!(
            res.headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            "the preflight must be answered, not gated"
        );
    }
}
