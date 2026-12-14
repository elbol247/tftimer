//! The error type every handler returns. It renders as `{"error": "<message>"}`
//! with the status code of its variant.

use actix_web::http::StatusCode;
use actix_web::{HttpResponse, ResponseError};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    /// 400
    BadRequest(String),
    /// 401
    Unauthorized(String),
    /// 403
    Forbidden(String),
    /// 404
    NotFound(String),
    /// 409
    Conflict(String),
    /// 500
    Internal(String),
    /// 503
    Unavailable(String),
}

impl ApiError {
    pub fn message(&self) -> &str {
        match self {
            ApiError::BadRequest(m)
            | ApiError::Unauthorized(m)
            | ApiError::Forbidden(m)
            | ApiError::NotFound(m)
            | ApiError::Conflict(m)
            | ApiError::Internal(m)
            | ApiError::Unavailable(m) => m,
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl ResponseError for ApiError {
    fn status_code(&self) -> StatusCode {
        match self {
            ApiError::BadRequest(_) => StatusCode::BAD_REQUEST,
            ApiError::Unauthorized(_) => StatusCode::UNAUTHORIZED,
            ApiError::Forbidden(_) => StatusCode::FORBIDDEN,
            ApiError::NotFound(_) => StatusCode::NOT_FOUND,
            ApiError::Conflict(_) => StatusCode::CONFLICT,
            ApiError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
            ApiError::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).json(serde_json::json!({ "error": self.public_message() }))
    }
}

impl ApiError {
    /// The message sent to the client. Server-side failures (500, 503) are
    /// written `"<what failed>: <underlying error>"`; the underlying error
    /// (SQLite text, paths) goes to the log only, the client gets the first
    /// part. Every other status returns its message unchanged.
    pub fn public_message(&self) -> &str {
        match self {
            ApiError::Internal(m) | ApiError::Unavailable(m) => {
                eprintln!("tftimer: {} {m}", self.status_code().as_u16());
                m.split_once(": ").map_or(m.as_str(), |(head, _)| head)
            }
            _ => self.message(),
        }
    }
}

/// Answer a request-parsing failure with the standard `{"error": "<actix text>"}`
/// JSON body, keeping the status actix would have used.
fn json_extractor_error<E: ResponseError + 'static>(err: E, status: StatusCode) -> actix_web::Error {
    let resp = HttpResponse::build(status).json(serde_json::json!({ "error": err.to_string() }));
    actix_web::error::InternalError::from_response(err, resp).into()
}

/// Register JSON/query/path extractor error handlers (used by `main` and tests).
pub fn extractor_errors(cfg: &mut actix_web::web::ServiceConfig) {
    use actix_web::web::{JsonConfig, PathConfig, QueryConfig};
    cfg.app_data(JsonConfig::default().error_handler(|e, _| {
        let status = e.status_code();
        json_extractor_error(e, status)
    }))
    .app_data(QueryConfig::default().error_handler(|e, _| {
        let status = e.status_code();
        json_extractor_error(e, status)
    }))
    // actix's default path handler answers 404, not the PathError's own 400.
    .app_data(PathConfig::default().error_handler(|e, _| json_extractor_error(e, StatusCode::NOT_FOUND)));
}

/// `result.ctx("Failed to load session")?` turns any displayable error into a
/// 500 whose message is `"<context>: <error>"`.
pub trait Context<T> {
    fn ctx(self, context: &str) -> Result<T, ApiError>;
}

impl<T, E: fmt::Display> Context<T> for Result<T, E> {
    fn ctx(self, context: &str) -> Result<T, ApiError> {
        self.map_err(|e| ApiError::Internal(format!("{context}: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_errors_hide_the_underlying_detail() {
        let e = ApiError::Internal("Failed to load session: no such table: sessions".into());
        assert_eq!(e.public_message(), "Failed to load session");
        let e = ApiError::Unavailable("Database unavailable: unable to open database file".into());
        assert_eq!(e.public_message(), "Database unavailable");
        let e = ApiError::Internal("Ambiguous local time for started_at '2026-10-25 02:30:00'.".into());
        assert_eq!(e.public_message(), e.message());
        // Client errors keep their full, user-facing text.
        let e = ApiError::BadRequest("Invalid range 'x': use all, ...".into());
        assert_eq!(e.public_message(), "Invalid range 'x': use all, ...");
    }

    #[test]
    fn variants_map_to_statuses() {
        assert_eq!(ApiError::BadRequest("x".into()).status_code(), StatusCode::BAD_REQUEST);
        assert_eq!(ApiError::Unauthorized("x".into()).status_code(), StatusCode::UNAUTHORIZED);
        assert_eq!(ApiError::Forbidden("x".into()).status_code(), StatusCode::FORBIDDEN);
        assert_eq!(ApiError::NotFound("x".into()).status_code(), StatusCode::NOT_FOUND);
        assert_eq!(ApiError::Conflict("x".into()).status_code(), StatusCode::CONFLICT);
        assert_eq!(ApiError::Internal("x".into()).status_code(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(ApiError::Unavailable("x".into()).status_code(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[actix_web::test]
    async fn renders_json_error_body() {
        let resp = ApiError::NotFound("gone".into()).error_response();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        let body = actix_web::body::to_bytes(resp.into_body()).await.unwrap();
        assert_eq!(&body[..], br#"{"error":"gone"}"#);
    }

    #[actix_web::test]
    async fn extractor_errors_are_json_and_keep_actix_status() {
        use actix_web::{test, web, App};
        let app = test::init_service(
            App::new()
                .configure(extractor_errors)
                .route("/j", web::post().to(|b: web::Json<serde_json::Value>| async move { HttpResponse::Ok().json(b.into_inner()) }))
                .route("/p/{id}", web::get().to(|p: web::Path<i64>| async move { HttpResponse::Ok().json(p.into_inner()) })),
        )
        .await;
        let req = test::TestRequest::post()
            .uri("/j")
            .insert_header(("content-type", "application/json"))
            .set_payload("{bad json")
            .to_request();
        let resp = test::call_service(&app, req).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(resp.headers().get("content-type").unwrap(), "application/json");
        let v: serde_json::Value = test::read_body_json(resp).await;
        assert!(v["error"].as_str().unwrap().starts_with("Json deserialize error"));

        let resp = test::call_service(&app, test::TestRequest::get().uri("/p/abc").to_request()).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        let v: serde_json::Value = test::read_body_json(resp).await;
        assert!(v["error"].is_string());
    }

    #[test]
    fn ctx_prefixes_context_and_is_a_500() {
        let e = Err::<(), _>("boom").ctx("Failed to do thing").unwrap_err();
        assert_eq!(e, ApiError::Internal("Failed to do thing: boom".into()));
    }
}
