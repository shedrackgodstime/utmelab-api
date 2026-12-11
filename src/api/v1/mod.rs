//! Versioned public API surface. Each domain module owns its routes;
//! shared logic lives in `core`, never duplicated across versions.
//!
//! The rules a new endpoint follows, since the code shows examples but
//! not the rule:
//! - Identity: `auth::api_key::verify_key` is a layer over the whole keyed
//!   router, so every route on it is gated whether or not it asks. A handler
//!   takes `AuthedKey` to read that identity and calls `auth.require(SCOPE_*)`
//!   before touching the store. The one exception is an endpoint about the
//!   caller's own key (`GET /v1/keys/me`), which needs no scope. The `KEYED`
//!   sweep in `routes` proves the gate on every route end to end.
//! - Response: return a typed `core::models` struct, never an ad-hoc
//!   `serde_json::json!` value.
//! - Paging: a page is `core::models::Page`, built with `Page::new`, never
//!   a hand-rolled envelope. Clamp inputs with `core::catalog::page_bounds`.
//! - Budget: reads run on the read timeout, writes on the write timeout.
//!   `api` layers the read budget over this router, so a *write* module is
//!   merged outside it (see `reports` in `api::router`).
pub mod blueprints;
pub mod catalog;
pub mod exams;
pub mod keys;
pub mod lessons;
pub mod meta;
pub mod novels;
pub mod papers;
pub mod passages;
pub mod public;
pub mod questions;
pub mod reports;
pub mod subjects;
pub mod theory;
pub mod tokens;
pub mod topics;

use axum::Router;

use crate::state::AppState;

/// Read endpoints. `reports` is deliberately absent: it writes, so
/// `api::router` merges it under the write budget instead. `catalog` is absent
/// too: its body owns a prebuilt ETag and is mounted outside the generic ETag
/// layer in `api::router`.
pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .merge(meta::router(state.clone()))
        .merge(keys::router(state.clone()))
        .merge(lessons::router(state.clone()))
        .merge(novels::router(state.clone()))
        .merge(exams::router(state.clone()))
        .merge(papers::router(state.clone()))
        .merge(subjects::router(state.clone()))
        .merge(topics::router(state.clone()))
        .merge(questions::router(state.clone()))
        .merge(passages::router(state.clone()))
        .merge(blueprints::router(state.clone()))
        .merge(theory::router(state))
}
