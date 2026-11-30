//! HTTP handlers for seasons/tournaments and session tournament tagging.

use crate::competitions::{self, CompetitionError, CompetitionPatch, Kind};
use crate::handlers::{connect, not_found, server_error, session_view};
use actix_web::{web, HttpResponse, Responder};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};

fn bad_request(msg: impl std::fmt::Display) -> HttpResponse {
    HttpResponse::BadRequest().json(serde_json::json!({ "error": msg.to_string() }))
}

/// Map a model error to a response; `what`/`id` name the missing thing for 404s.
pub(crate) fn competition_error(e: CompetitionError, what: &str, id: i64) -> HttpResponse {
    match e {
        CompetitionError::Invalid(m) => bad_request(m),
        CompetitionError::NotFound => not_found(format!("{what} #{id} does not exist.")),
        CompetitionError::Db(e) => server_error("Database error", e),
    }
}

/// Parse an optional `kind` (case-insensitive); unknown values are a 400.
fn parse_kind(s: Option<&str>) -> Result<Option<Kind>, HttpResponse> {
    match s.map(|k| k.trim().to_lowercase()) {
        None => Ok(None),
        Some(k) if k == "season" => Ok(Some(Kind::Season)),
        Some(k) if k == "tournament" => Ok(Some(Kind::Tournament)),
        Some(k) => Err(bad_request(format!("Unknown kind '{k}': use 'season' or 'tournament'"))),
    }
}

fn respond_with_competition(conn: &rusqlite::Connection, id: i64, status: actix_web::http::StatusCode) -> HttpResponse {
    match competitions::get(conn, id, &competitions::now_string()) {
        Ok(Some(c)) => HttpResponse::build(status).json(c),
        Ok(None) => not_found(format!("Competition #{id} does not exist.")),
        Err(e) => server_error("Failed to load competition", e),
    }
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct CompetitionQuery {
    /// `season` or `tournament`; omit for both.
    #[serde(default)]
    pub kind: Option<String>,
}

#[utoipa::path(
    get,
    path = "/competitions",
    params(CompetitionQuery),
    responses(
        (status = 200, description = "Seasons and tournaments, newest first", body = [crate::competitions::Competition]),
        (status = 400, description = "Unknown kind", body = crate::handlers::ErrorResponse),
    )
)]
pub async fn list_competitions(query: web::Query<CompetitionQuery>) -> impl Responder {
    let kind = match parse_kind(query.kind.as_deref()) {
        Ok(k) => k,
        Err(e) => return e,
    };
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    match competitions::list(&conn, kind, &competitions::now_string()) {
        Ok(list) => HttpResponse::Ok().json(list),
        Err(e) => server_error("Failed to list competitions", e),
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateCompetition {
    /// `season` or `tournament`.
    pub kind: String,
    pub name: String,
    /// `YYYY-MM-DD` or `YYYY-MM-DD HH:MM:SS`; defaults to now.
    #[serde(default)]
    pub starts_at: Option<String>,
}

#[utoipa::path(
    post,
    path = "/competitions",
    request_body = CreateCompetition,
    responses(
        (status = 201, description = "Created", body = crate::competitions::Competition),
        (status = 400, description = "Invalid input", body = crate::handlers::ErrorResponse),
    )
)]
pub async fn create_competition(data: web::Json<CreateCompetition>) -> impl Responder {
    let body = data.into_inner();
    let kind = match parse_kind(Some(&body.kind)) {
        Ok(Some(k)) => k,
        Ok(None) => unreachable!("parse_kind(Some) never returns None"),
        Err(e) => return e,
    };
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    let starts_at = body.starts_at.unwrap_or_else(competitions::now_string);
    match competitions::create(&conn, kind, &body.name, &starts_at) {
        Ok(id) => respond_with_competition(&conn, id, actix_web::http::StatusCode::CREATED),
        Err(e) => competition_error(e, "Competition", 0),
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateCompetition {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub starts_at: Option<String>,
    /// Tournaments only. A timestamp finishes it, `null` reopens it, omitted leaves it.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>)]
    pub ended_at: Option<serde_json::Value>,
}

/// Wrap any present value (including JSON `null`) in `Some`; an absent field
/// stays `None` via `#[serde(default)]`. Plain `Option<Value>` maps `null` to
/// `None`, which would make "reopen" indistinguishable from "leave as is".
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<serde_json::Value>, D::Error> {
    serde_json::Value::deserialize(d).map(Some)
}

#[utoipa::path(
    patch,
    path = "/competitions/{id}",
    params(("id" = i64, Path, description = "Competition id")),
    request_body = UpdateCompetition,
    responses(
        (status = 200, description = "Updated", body = crate::competitions::Competition),
        (status = 400, description = "Invalid input", body = crate::handlers::ErrorResponse),
        (status = 404, description = "Not found", body = crate::handlers::ErrorResponse),
    )
)]
pub async fn update_competition(path: web::Path<i64>, data: web::Json<UpdateCompetition>) -> impl Responder {
    let id = path.into_inner();
    let body = data.into_inner();
    let ended_at = match body.ended_at {
        None => None,
        Some(serde_json::Value::Null) => Some(None),
        Some(serde_json::Value::String(ts)) => Some(Some(ts)),
        Some(other) => return bad_request(format!("ended_at must be a timestamp string or null, got {other}")),
    };
    let patch = CompetitionPatch { name: body.name, starts_at: body.starts_at, ended_at };
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    match competitions::update(&conn, id, &patch) {
        Ok(()) => respond_with_competition(&conn, id, actix_web::http::StatusCode::OK),
        Err(e) => competition_error(e, "Competition", id),
    }
}

#[utoipa::path(
    delete,
    path = "/competitions/{id}",
    params(("id" = i64, Path, description = "Competition id")),
    responses(
        (status = 200, description = "Deleted; a tournament's sessions are untagged", body = serde_json::Value),
        (status = 404, description = "Not found", body = crate::handlers::ErrorResponse),
    )
)]
pub async fn delete_competition(path: web::Path<i64>) -> impl Responder {
    let id = path.into_inner();
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    match competitions::delete(&conn, id) {
        Ok(true) => HttpResponse::Ok().json(serde_json::json!({ "success": true })),
        Ok(false) => not_found(format!("Competition #{id} does not exist.")),
        Err(e) => server_error("Failed to delete competition", e),
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetSessionTournament {
    /// Tournament id, or `null` to detach the session. Required: a missing
    /// field is a 400, so a typo can't silently detach the session.
    #[serde(deserialize_with = "Option::deserialize")]
    pub tournament_id: Option<i64>,
}

#[utoipa::path(
    put,
    path = "/sessions/{id}/tournament",
    params(("id" = i64, Path, description = "Session id")),
    request_body = SetSessionTournament,
    responses(
        (status = 200, description = "Session with its new tournament", body = crate::handlers::SessionView),
        (status = 400, description = "Not a tournament", body = crate::handlers::ErrorResponse),
        (status = 404, description = "Session or tournament not found", body = crate::handlers::ErrorResponse),
    )
)]
pub async fn set_session_tournament(path: web::Path<i64>, data: web::Json<SetSessionTournament>) -> impl Responder {
    let session_id = path.into_inner();
    let tournament_id = data.into_inner().tournament_id;
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    // Finished tournaments are allowed: fixing tags after the event is the main use.
    if let Err(e) = competitions::set_session_tournament(&conn, session_id, tournament_id, false) {
        return match (&e, tournament_id) {
            (CompetitionError::NotFound, Some(tid)) if crate::db::session_exists(&conn, session_id).unwrap_or(false) => {
                not_found(format!("Tournament #{tid} does not exist."))
            }
            _ => competition_error(e, "Session", session_id),
        };
    }
    match crate::models::get_session(&conn, session_id) {
        Ok(Some(s)) => HttpResponse::Ok().json(session_view(&s)),
        Ok(None) => not_found(format!("Session #{session_id} does not exist.")),
        Err(e) => server_error("Failed to load session", e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::competitions::Kind;

    #[test]
    fn parse_kind_accepts_known_kinds() {
        assert_eq!(parse_kind(None).ok(), Some(None));
        assert_eq!(parse_kind(Some("season")).ok(), Some(Some(Kind::Season)));
        assert_eq!(parse_kind(Some("Tournament")).ok(), Some(Some(Kind::Tournament)));
    }

    #[test]
    fn update_competition_distinguishes_null_from_absent() {
        let absent: UpdateCompetition = serde_json::from_str(r#"{"name":"X"}"#).unwrap();
        assert_eq!(absent.ended_at, None);
        let null: UpdateCompetition = serde_json::from_str(r#"{"ended_at":null}"#).unwrap();
        assert_eq!(null.ended_at, Some(serde_json::Value::Null));
        let ts: UpdateCompetition = serde_json::from_str(r#"{"ended_at":"2026-12-02"}"#).unwrap();
        assert_eq!(ts.ended_at, Some(serde_json::Value::String("2026-12-02".into())));
    }

    #[test]
    fn set_session_tournament_requires_the_field() {
        assert!(serde_json::from_str::<SetSessionTournament>("{}").is_err());
        assert!(serde_json::from_str::<SetSessionTournament>(r#"{"tournamentId":3}"#).is_err());
        let untag: SetSessionTournament = serde_json::from_str(r#"{"tournament_id":null}"#).unwrap();
        assert_eq!(untag.tournament_id, None);
        let tag: SetSessionTournament = serde_json::from_str(r#"{"tournament_id":3}"#).unwrap();
        assert_eq!(tag.tournament_id, Some(3));
    }

    #[test]
    fn parse_kind_rejects_unknown() {
        let err = parse_kind(Some("league")).unwrap_err();
        assert_eq!(err.status(), actix_web::http::StatusCode::BAD_REQUEST);
    }
}
