//! Shared consumer-facing error. Every handler in every surface returns
//! this; the mapping to status codes is the consumer contract and is
//! covered by unit tests below.

use axum::{http::StatusCode, response::IntoResponse, Json};

#[derive(Debug)]
pub enum AppError {
    BadRequest(String),
    Unauthorized,
    Forbidden,
    RequestTimeout,
    NotFound,
    Conflict(String),
    RateLimited,
    DbSaturated,
    /// The engine refused for transient contention (busy/locked/conflict).
    /// Classified from the typed engine error, never from wording alone.
    DbContended,
    DbUnavailable(&'static str),
    /// The replica's schema does not match this build's contract. Serving it
    /// would mean reading rows we cannot interpret, so the request is refused
    /// rather than answered.
    SchemaMismatch,
    /// The engine reported local storage corruption (bad pages, invalid
    /// record encodings, a file that is not a database). A replica rebuild
    /// has been requested; the request still fails because the data it
    /// needed may be exactly what is corrupt.
    DbCorrupt(String),
    Upstream(String),
    Internal(String),
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AppError::BadRequest(e) | AppError::Upstream(e) | AppError::Internal(e) => {
                write!(f, "{e}")
            }
            AppError::Conflict(e) => write!(f, "{e}"),
            AppError::Unauthorized => write!(f, "unauthorized"),
            AppError::Forbidden => write!(f, "scope denied"),
            AppError::RequestTimeout => write!(f, "request timed out"),
            AppError::RateLimited => write!(f, "slow down"),
            AppError::NotFound => write!(f, "not found"),
            AppError::DbSaturated => write!(f, "db saturated, retry"),
            AppError::DbContended => write!(f, "database busy, retry"),
            AppError::DbCorrupt(_) => write!(f, "local replica corrupt, rebuilding"),
            AppError::DbUnavailable(w) => write!(f, "no {w} db configured"),
            AppError::SchemaMismatch => write!(f, "replica schema does not match this build"),
        }
    }
}

impl std::error::Error for AppError {}

impl AppError {
    /// Stable machine handle; does not change when a message is reworded.
    pub(crate) fn code(&self) -> &'static str {
        match self {
            AppError::BadRequest(_) => "bad_request",
            AppError::Unauthorized => "unauthorized",
            AppError::Forbidden => "forbidden",
            AppError::RequestTimeout => "request_timeout",
            AppError::NotFound => "not_found",
            AppError::Conflict(_) => "conflict",
            AppError::RateLimited => "rate_limited",
            AppError::DbSaturated => "db_saturated",
            AppError::DbContended => "contended",
            AppError::DbUnavailable(_) => "db_unavailable",
            AppError::SchemaMismatch => "schema_mismatch",
            AppError::DbCorrupt(_) => "db_corrupt",
            AppError::Upstream(_) => "upstream_error",
            AppError::Internal(_) => "internal_error",
        }
    }

    /// What the client may read. A client mistake keeps its detail; engine,
    /// database, and internal text is never surfaced (it is logged instead),
    /// so a SQL string or connection error cannot leak through a 5xx.
    pub(crate) fn public_detail(&self) -> String {
        match self {
            AppError::BadRequest(e) => e.clone(),
            AppError::Conflict(e) => e.clone(),
            AppError::Unauthorized => "missing or invalid credentials".to_string(),
            AppError::Forbidden => "scope denied".to_string(),
            AppError::RequestTimeout => "request timed out".to_string(),
            AppError::NotFound => "not found".to_string(),
            AppError::RateLimited => "slow down".to_string(),
            AppError::DbSaturated => "database busy, retry shortly".to_string(),
            AppError::DbContended => "database busy, retry shortly".to_string(),
            AppError::DbUnavailable(_) => "database unavailable".to_string(),
            AppError::SchemaMismatch => "service temporarily unavailable".to_string(),
            AppError::DbCorrupt(_) => "service temporarily unavailable".to_string(),
            AppError::Upstream(_) | AppError::Internal(_) => {
                "the server could not complete the request".to_string()
            }
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> axum::response::Response {
        let status = match &self {
            AppError::BadRequest(_) => StatusCode::BAD_REQUEST,
            AppError::Unauthorized => StatusCode::UNAUTHORIZED,
            AppError::Forbidden => StatusCode::FORBIDDEN,
            AppError::RequestTimeout => StatusCode::REQUEST_TIMEOUT,
            AppError::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            AppError::NotFound => StatusCode::NOT_FOUND,
            AppError::Conflict(_) => StatusCode::CONFLICT,
            AppError::DbSaturated
            | AppError::DbContended
            | AppError::DbUnavailable(_)
            | AppError::SchemaMismatch
            | AppError::DbCorrupt(_) => StatusCode::SERVICE_UNAVAILABLE,
            AppError::Upstream(_) => StatusCode::BAD_GATEWAY,
            AppError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        // Operators get the real cause; clients get the safe sentence below.
        match &self {
            AppError::Internal(e) | AppError::Upstream(e) | AppError::DbCorrupt(e) => {
                tracing::error!(code = self.code(), error = %e, "request failed");
            }
            AppError::DbUnavailable(what) => {
                tracing::warn!(code = self.code(), db = what, "request failed");
            }
            _ => {}
        }
        let detail = self.public_detail();
        let mut res = (
            status,
            Json(crate::core::models::ErrorResponse {
                error: detail,
                code: self.code().to_string(),
            }),
        )
            .into_response();
        match self {
            AppError::RateLimited => {
                res.headers_mut().insert(
                    axum::http::header::RETRY_AFTER,
                    axum::http::HeaderValue::from_static("60"),
                );
            }
            AppError::DbSaturated | AppError::DbContended => {
                res.headers_mut().insert(
                    axum::http::header::RETRY_AFTER,
                    axum::http::HeaderValue::from_static("1"),
                );
            }
            AppError::RequestTimeout => {
                res.headers_mut().insert(
                    axum::http::header::RETRY_AFTER,
                    axum::http::HeaderValue::from_static("2"),
                );
            }
            _ => {}
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status_of(e: AppError) -> StatusCode {
        e.into_response().status()
    }

    #[test]
    fn error_status_contract() {
        assert_eq!(
            status_of(AppError::BadRequest("x".into())),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(status_of(AppError::Unauthorized), StatusCode::UNAUTHORIZED);
        assert_eq!(status_of(AppError::Forbidden), StatusCode::FORBIDDEN);
        assert_eq!(
            status_of(AppError::RateLimited),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(status_of(AppError::NotFound), StatusCode::NOT_FOUND);
        assert_eq!(
            status_of(AppError::Conflict("short on x".into())),
            StatusCode::CONFLICT
        );
        assert_eq!(
            status_of(AppError::DbSaturated),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            status_of(AppError::DbContended),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            status_of(AppError::DbUnavailable("sync")),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            status_of(AppError::SchemaMismatch),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            status_of(AppError::Upstream("x".into())),
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(
            status_of(AppError::Internal("x".into())),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    async fn body_of(e: AppError) -> String {
        let res = e.into_response();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .expect("body");
        String::from_utf8(bytes.to_vec()).expect("utf8")
    }

    #[tokio::test]
    async fn internal_causes_are_logged_not_leaked() {
        let body = body_of(AppError::Upstream("no such table: secrets".into())).await;
        assert!(!body.contains("secrets"), "engine text leaked: {body}");
        assert!(body.contains("upstream_error"), "{body}");
    }

    #[tokio::test]
    async fn client_mistakes_keep_their_detail() {
        let body = body_of(AppError::BadRequest("bad target_type".into())).await;
        assert!(body.contains("bad target_type"), "{body}");
        assert!(body.contains("bad_request"), "{body}");
    }

    #[tokio::test]
    async fn a_conflict_names_the_gap_and_is_not_hidden() {
        let body = body_of(AppError::Conflict(
            "Only 1/3 topics ready; short on: sets (need 2, have 1)".into(),
        ))
        .await;
        assert!(body.contains("need 2, have 1"), "{body}");
        assert!(body.contains("conflict"), "{body}");
    }

    #[test]
    fn retry_after_headers_are_attached_to_transient_failures() {
        use axum::http::header::RETRY_AFTER;

        let res = AppError::RateLimited.into_response();
        assert_eq!(res.headers().get(RETRY_AFTER).unwrap(), "60");

        let res = AppError::DbSaturated.into_response();
        assert_eq!(res.headers().get(RETRY_AFTER).unwrap(), "1");

        let res = AppError::DbContended.into_response();
        assert_eq!(res.headers().get(RETRY_AFTER).unwrap(), "1");

        let res = AppError::RequestTimeout.into_response();
        assert_eq!(res.headers().get(RETRY_AFTER).unwrap(), "2");

        let res = AppError::Unauthorized.into_response();
        assert!(res.headers().get(RETRY_AFTER).is_none());
    }
}
