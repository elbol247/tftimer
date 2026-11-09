use crate::models::{self, Player, Session, Match, TeamStat, GlobalStats, EloRating, EloStats};
use crate::models::{MatchRating, MatchRatings};
use crate::daily_summary::get_daily_summary;
use actix_web::{web, HttpResponse, Responder};
use chrono::{Local, NaiveDateTime, TimeZone};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, OpenApi, ToSchema};

// Import functions we need from models and db
use crate::models::{
    insert_session, session_exists,
    get_matches_for_session,
    player_full_stats, resolve_range,
};

/// Resolve the SQLite database path.
///
/// Honors `TFTIMER_DB` so a stable deployment and a dev instance can each use
/// their own database file instead of the shared `tftimer.db` in the cwd.
fn db_path() -> String {
    std::env::var("TFTIMER_DB").unwrap_or_else(|_| "data/dev/tftimer.db".to_string())
}

fn connect() -> Result<Connection, HttpResponse> {
    crate::db::open(&db_path())
        .map_err(|e| HttpResponse::ServiceUnavailable().json(serde_json::json!({
            "error": format!("Database unavailable: {e}")
        })))
}

/// Validate a player name: non-empty, <= 50 chars after trimming.
fn validate_player_name(name: &str) -> Result<(), HttpResponse> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(HttpResponse::BadRequest().json(serde_json::json!({
            "error": "Player name cannot be empty or whitespace-only"
        })));
    }
    if trimmed.len() > 50 {
        return Err(HttpResponse::BadRequest().json(serde_json::json!({
            "error": "Player name exceeds 50 characters"
        })));
    }
    Ok(())
}

/// Validate all player names in a team.
/// Returns Ok(()) if all names are valid, or Err with the first invalid name.
fn validate_team_names(team: &[String]) -> Result<(), HttpResponse> {
    for name in team {
        if let Err(_) = validate_player_name(name) {
            return Err(HttpResponse::BadRequest().json(serde_json::json!({
                "error": format!("Invalid team name '{name}'")
            })));
        }
    }
    Ok(())
}

/// Parse "1h30m" / "45m" / "90" (minutes) / "3600s" into seconds.
fn parse_duration(arg: &str) -> Option<i64> {
    let s = arg.trim();
    if s.is_empty() {
        return None;
    }
    let mut total: i64 = 0;
    let mut num = String::new();
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            num.push(ch);
        } else if ch == 'h' || ch == 'H' {
            let v: i64 = num.parse().ok()?;
            total += v * 3600;
            num.clear();
        } else if ch == 'm' || ch == 'M' {
            let v: i64 = num.parse().ok()?;
            total += v * 60;
            num.clear();
        } else if ch == 's' || ch == 'S' {
            let v: i64 = num.parse().ok()?;
            total += v;
            num.clear();
        } else {
            return None;
        }
    }
    // trailing number = minutes by default (common for football sessions)
    if !num.is_empty() {
        let v: i64 = num.parse().ok()?;
        total += v * 60;
    }
    if total <= 0 {
        None
    } else {
        Some(total)
    }
}

/// Compute a session's duration as `now - started_at`, floored to whole minutes.
///
/// Used when a `PATCH /sessions/{id}` request omits the duration: the server
/// (which owns the authoritative start timestamp and clock) derives the
/// elapsed time instead of trusting the client.
fn compute_elapsed_duration(conn: &Connection, session_id: i64) -> Result<i64, HttpResponse> {
    let session = match get_session_model(conn, session_id) {
        Ok(Some(s)) => s,
        Ok(None) => {
            return Err(HttpResponse::NotFound().json(serde_json::json!({
                "error": format!("Session #{session_id} does not exist.")
            })))
        }
        Err(e) => {
            return Err(HttpResponse::InternalServerError().json(serde_json::json!({
                "error": format!("Failed to load session: {e}")
            })))
        }
    };

    let naive = match NaiveDateTime::parse_from_str(&session.started_at, "%Y-%m-%d %H:%M:%S") {
        Ok(dt) => dt,
        Err(e) => {
            return Err(HttpResponse::InternalServerError().json(serde_json::json!({
                "error": format!("Could not parse started_at '{}': {e}", session.started_at)
            })))
        }
    };
    let started = match Local.from_local_datetime(&naive).single() {
        Some(dt) => dt,
        None => {
            return Err(HttpResponse::InternalServerError().json(serde_json::json!({
                "error": format!("Ambiguous local time for started_at '{}'.", session.started_at)
            })))
        }
    };

    let elapsed_secs = (Local::now() - started).num_seconds();
    if elapsed_secs <= 0 {
        return Err(HttpResponse::BadRequest().json(serde_json::json!({
            "error": "Session has not started yet (started_at is in the future), so its duration cannot be computed."
        })));
    }

    // Floor to whole minutes and return as seconds (a multiple of 60).
    Ok((elapsed_secs / 60) * 60)
}

fn fmt_duration(secs: Option<i64>) -> String {
    match secs {
        Some(s) => {
            let h = s / 3600;
            let m = (s % 3600) / 60;
            let s = s % 60;
            if h > 0 {
                format!("{h}h{m:02}m")
            } else if m > 0 {
                format!("{m}m{s:02}s")
            } else {
                format!("{s}s")
            }
        }
        None => "Ongoing".to_string(),
    }
}

fn session_view(s: &Session) -> SessionView {
    SessionView {
        id: s.id,
        started_at: s.started_at.clone(),
        duration_s: s.duration_s,
        duration: fmt_duration(s.duration_s),
        team1: s.team1.iter().map(player_view).collect(),
        team2: s.team2.iter().map(player_view).collect(),
    }
}

// ---------------------------------------------------------------------------
// Request / response DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateSession {
    /// Team 1 player names (at least one).
    pub team1: Vec<String>,
    /// Team 2 player names (at least one).
    pub team2: Vec<String>,
    /// Optional duration string, e.g. "45m", "1h30m", or "90" (minutes).
    /// Omit when the session starts; set it later via PATCH /sessions/{id}.
    #[serde(default)]
    pub duration: Option<String>,
    /// Optional explicit start timestamp "YYYY-MM-DD HH:MM:SS".
    #[serde(default)]
    pub started_at: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateSession {
    /// Optional duration string to set, e.g. "70m", "1h30m", or "90" (minutes).
    /// If omitted or empty, the duration is auto-computed as `now - started_at`,
    /// floored to whole minutes.
    #[serde(default)]
    pub duration: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateMatch {
    /// Team 1 player names. If empty or not specified, uses session defaults.
    /// You must specify ALL players in a team if you specify that team.
    #[serde(default)]
    pub team1: Vec<String>,
    /// Team 2 player names. If empty or not specified, uses session defaults.
    /// You must specify ALL players in a team if you specify that team.
    #[serde(default)]
    pub team2: Vec<String>,
    /// Optional score, e.g. { "team1": 5, "team2": 3 }.
    #[serde(default)]
    pub score: Option<MatchScore>,
    /// Winning team: 1, 2, or omitted for a draw/unknown.
    #[serde(default)]
    pub winner: Option<i64>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateMatch {
    /// Team 1 player names. If empty, teams remain unchanged.
    #[serde(default)]
    pub team1: Vec<String>,
    /// Team 2 player names. If empty, teams remain unchanged.
    #[serde(default)]
    pub team2: Vec<String>,
    /// Optional score, e.g. { "team1": 5, "team2": 3 }.
    #[serde(default)]
    pub score: Option<MatchScore>,
    /// Winning team: 1, 2, or omitted to keep existing value.
    #[serde(default)]
    pub winner: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, ToSchema)]
#[serde(default)]
pub struct MatchScore {
    pub team1: Option<i64>,
    pub team2: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct StatsQuery {
    #[serde(default)]
    pub player: Option<String>,
    #[serde(default)]
    pub range: Option<String>,
    /// Sort order for the leaderboard: `wins` (default), `elo`, or `time`.
    #[serde(default)]
    pub by: Option<String>,
    #[serde(default)]
    pub min_matches: Option<i64>,
    /// Filter teams to only those containing this player
    #[serde(default)]
    pub team_player: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct DailySummaryQuery {
    /// Date in "YYYY-MM-DD" format. Defaults to today.
    #[serde(default)]
    pub date: Option<String>,
}

// ---------------------------------------------------------------------------
// Response view models (also drive the generated OpenAPI document)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SessionView {
    pub id: i64,
    pub started_at: String,
    pub duration_s: Option<i64>,
    pub duration: String,
    pub team1: Vec<Player>,
    pub team2: Vec<Player>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct MatchView {
    pub id: i64,
    pub session_id: i64,
    pub team1: Vec<Player>,
    pub team2: Vec<Player>,
    pub score: Option<MatchScore>,
    pub winner: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SessionDetail {
    pub session: SessionView,
    pub matches: Vec<MatchView>,
    pub match_count: i64,
    pub avg_match_s: i64,
    pub avg_match_time: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PlayerStatRow {
    pub player: Player,
    pub sessions: i64,
    pub total_s: i64,
    pub play_time: String,
    pub matches: i64,
    pub wins: i64,
    pub losses: i64,
    pub draws: i64,
    pub win_pct: String,
    pub elo_rating: Option<f64>,
    pub score_for: i64,
    pub score_against: i64,
    pub score_diff: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PlayerStatsResponse {
    pub range: String,
    pub count: usize,
    pub players: Vec<PlayerStatRow>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct GlobalStatsResponse {
    pub range: String,
    pub sessions: i64,
    pub matches: i64,
    pub players: i64,
    pub total_play_s: i64,
    pub total_play_time: String,
    pub avg_session_s: i64,
    pub avg_session_time: String,
    pub avg_match_s: i64,
    pub avg_match_time: String,
    pub longest_session_s: i64,
    pub longest_session_time: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TeamStatRow {
    pub team_id: i64,
    pub team_name: String,
    pub matches: i64,
    pub wins: i64,
    pub losses: i64,
    pub draws: i64,
    pub win_pct: String,
    pub total_score_for: i64,
    pub total_score_against: i64,
    pub score_diff: i64,
    pub elo_rating: f64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TeamStatsResponse {
    pub range: String,
    pub count: usize,
    pub teams: Vec<TeamStatRow>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CreateSessionResponse {
    pub id: i64,
    pub started_at: String,
    pub duration_s: Option<i64>,
    pub duration: String,
    pub team1: Vec<String>,
    pub team2: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct UpdateSessionResponse {
    pub id: i64,
    pub duration_s: i64,
    pub duration: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CreateMatchResponse {
    pub id: i64,
    pub session_id: i64,
    pub team1: Vec<String>,
    pub team2: Vec<String>,
    pub score: Option<MatchScore>,
    pub winner: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorResponse {
    pub error: String,
}

// ---------------------------------------------------------------------------
// JSON view helpers
// ---------------------------------------------------------------------------

fn player_view(p: &Player) -> Player {
    p.clone()
}

fn match_view(m: &Match) -> MatchView {
    let score = match (m.team1_score, m.team2_score) {
        (Some(a), Some(b)) => Some(MatchScore { team1: Some(a), team2: Some(b) }),
        _ => None,
    };
    MatchView {
        id: m.id,
        session_id: m.session_id,
        team1: m.team1.iter().map(player_view).collect(),
        team2: m.team2.iter().map(player_view).collect(),
        score,
        winner: m.winner,
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

#[utoipa::path(
    post,
    path = "/sessions",
    request_body = CreateSession,
    responses(
        (status = 201, description = "Created", body = CreateSessionResponse),
        (status = 400, description = "Bad request (invalid input)", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn create_session(data: web::Json<CreateSession>) -> impl Responder {
    let body = data.into_inner();
    if body.team1.is_empty() {
        return HttpResponse::BadRequest().json(serde_json::json!({
            "error": "Provide at least one player in team1."
        }));
    }
    if body.team2.is_empty() {
        return HttpResponse::BadRequest().json(serde_json::json!({
            "error": "Provide at least one player in team2."
        }));
    }
    // Validate all player names in team1
    for name in &body.team1 {
        if let Err(e) = validate_player_name(name) {
            return e;
        }
    }
    // Validate all player names in team2
    for name in &body.team2 {
        if let Err(e) = validate_player_name(name) {
            return e;
        }
    }
    let dur = match body.duration {
        Some(ref d) => match parse_duration(d) {
            Some(v) => Some(v),
            None => {
                return HttpResponse::BadRequest().json(serde_json::json!({
                    "error": "Invalid duration. Examples: '45m', '1h30m', '90' (minutes)."
                }))
            }
        },
        None => None,
    };
    let mut conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    let started = body
        .started_at
        .unwrap_or_else(|| Local::now().format("%Y-%m-%d %H:%M:%S").to_string());
    match insert_session(&mut conn, &started, dur, &body.team1, &body.team2) {
        Ok(id) => {
            HttpResponse::Created().json(CreateSessionResponse {
                id,
                started_at: started,
                duration_s: dur,
                duration: fmt_duration(dur),
                team1: body.team1,
                team2: body.team2,
            })
        }
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to insert session: {e}")
        })),
    }
}

#[utoipa::path(
    patch,
    path = "/sessions/{id}",
    params(("id" = i64, Path, description = "Session id")),
    request_body = UpdateSession,
    responses(
        (status = 200, description = "Updated", body = UpdateSessionResponse),
        (status = 400, description = "Bad request (invalid duration)", body = ErrorResponse),
        (status = 404, description = "Not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn update_session(
    path: web::Path<i64>,
    data: web::Json<UpdateSession>,
) -> impl Responder {
    let session_id = path.into_inner();
    let mut conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };

    if !session_exists(&conn, session_id).unwrap_or(false) {
        return HttpResponse::NotFound().json(serde_json::json!({
            "error": format!("Session #{session_id} does not exist.")
        }));
    }

    // Explicit duration wins; if omitted/empty, fall back to now - started_at.
    let dur = match data
        .duration
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(d) => match parse_duration(d) {
            Some(v) => v,
            None => {
                return HttpResponse::BadRequest().json(serde_json::json!({
                    "error": "Invalid duration. Examples: '45m', '1h30m', '90' (minutes)."
                }))
            }
        },
        None => match compute_elapsed_duration(&conn, session_id) {
            Ok(d) => d,
            Err(resp) => return resp,
        },
    };

    match crate::models::update_session_duration(&mut conn, session_id, dur) {
        Ok(_) => HttpResponse::Ok().json(UpdateSessionResponse {
            id: session_id,
            duration_s: dur,
            duration: fmt_duration(Some(dur)),
        }),
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to update session: {e}")
        })),
    }
}

#[utoipa::path(
    get,
    path = "/sessions",
    responses(
        (status = 200, description = "List of sessions", body = [SessionView]),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn list_sessions() -> impl Responder {
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    match models_list_sessions(&conn) {
        Ok(sessions) => HttpResponse::Ok().json(
            sessions
                .iter()
                .map(session_view)
                .collect::<Vec<SessionView>>(),
        ),
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to list sessions: {e}")
        })),
    }
}

#[utoipa::path(
    get,
    path = "/sessions/{id}",
    params(("id" = i64, Path, description = "Session id")),
    responses(
        (status = 200, description = "Session", body = SessionDetail),
        (status = 404, description = "Not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn get_session(path: web::Path<i64>) -> impl Responder {
    let id = path.into_inner();
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    match get_session_model(&conn, id) {
        Ok(Some(s)) => {
            let matches = get_matches_for_session(&conn, id).unwrap_or_default();
            let match_count = matches.len() as i64;
            // Average match length is derived from the session duration
            // divided by the number of matches (individual matches don't
            // store their own duration).
            let avg_match_s = match (s.duration_s, match_count) {
                (Some(dur), n) if n > 0 => dur as f64 / n as f64,
                _ => 0.0,
            };
            HttpResponse::Ok().json(SessionDetail {
                session: session_view(&s),
                matches: matches.iter().map(match_view).collect(),
                match_count,
                avg_match_s: avg_match_s.round() as i64,
                avg_match_time: fmt_duration(Some(avg_match_s.round() as i64)),
            })
        }
        Ok(None) => HttpResponse::NotFound().json(serde_json::json!({
            "error": format!("Session #{id} not found.")
        })),
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to get session: {e}")
        })),
    }
}

#[utoipa::path(
    get,
    path = "/sessions/{session_id}/ratings",
    params(
        ("session_id" = i64, Path, description = "Session id")
    ),
    responses(
        (status = 200, description = "Ratings for all matches in session", body = MatchRatings),
        (status = 404, description = "Session not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn get_session_ratings(path: web::Path<i64>) -> impl Responder {
    let session_id = path.into_inner();
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    
    // Verify session exists
    if !crate::db::session_exists(&conn, session_id).unwrap_or(false) {
        return HttpResponse::NotFound().json(serde_json::json!({
            "error": format!("Session #{session_id} not found.")
        }));
    }
    
    match crate::elo::get_match_ratings_for_session(&conn, session_id) {
        Ok(ratings) => HttpResponse::Ok().json(ratings),
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to get match ratings: {e}")
        })),
    }
}

#[utoipa::path(
    post,
    path = "/sessions/{id}/matches",
    params(("id" = i64, Path, description = "Session id")),
    request_body = CreateMatch,
    responses(
        (status = 201, description = "Created", body = CreateMatchResponse),
        (status = 404, description = "Session not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn create_match(path: web::Path<i64>, data: web::Json<CreateMatch>) -> impl Responder {
    let session_id = path.into_inner();
    let body = data.into_inner();

    // Validate player names in the request (before connecting to DB)
    if let Err(e) = validate_team_names(&body.team1) {
        return e;
    }
    if let Err(e) = validate_team_names(&body.team2) {
        return e;
    }

    // teams are optional - if not specified, use session defaults

    let mut conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };

    let (t1s, t2s) = match &body.score {
        Some(s) => (s.team1, s.team2),
        None => (None, None),
    };

    match crate::models::insert_match(&mut conn, session_id, &body.team1, &body.team2, t1s, t2s, body.winner) {
        Ok(id) => {
            // Recalculate and save ratings after match insertion
            if let Err(e) = crate::elo::recalculate_and_save_ratings(&mut conn) {
                return HttpResponse::InternalServerError().json(serde_json::json!({
                    "error": format!("Rating recalculation failed: {e}")
                }))
            }
            HttpResponse::Created().json(CreateMatchResponse {
                id,
                session_id,
                team1: body.team1,
                team2: body.team2,
                score: body.score,
                winner: body.winner,
            })
        },
        Err(_) => HttpResponse::NotFound().json(serde_json::json!({
            "error": format!("Session #{session_id} does not exist or match already exists")
        }))
    }
}

#[utoipa::path(
    delete,
    path = "/sessions/{session_id}/matches/{match_id}",
    params(
        ("session_id" = i64, Path, description = "Session id"),
        ("match_id" = i64, Path, description = "Match id"),
    ),
    responses(
        (status = 200, description = "Match deleted", body = serde_json::Value),
        (status = 404, description = "Session or match not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn delete_match(
    path: web::Path<(i64, i64)>,
) -> impl Responder {
    let (_session_id, match_id) = path.into_inner();
    let mut conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    
    match crate::models::delete_match(&mut conn, match_id) {
        Ok(deleted) => {
            // Recalculate and save ratings after match deletion
            if let Err(e) = crate::elo::recalculate_and_save_ratings(&mut conn) {
                return HttpResponse::InternalServerError().json(serde_json::json!({
                    "error": format!("Rating recalculation failed: {e}")
                }))
            }
            HttpResponse::Ok().json(serde_json::json!({
                "success": true,
                "deleted": deleted
            }))
        }
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to delete match: {e}")
        })),
    }
}

#[utoipa::path(
    put,
    path = "/sessions/{session_id}/matches/{match_id}",
    params(
        ("session_id" = i64, Path, description = "Session id"),
        ("match_id" = i64, Path, description = "Match id"),
    ),
    request_body = UpdateMatch,
    responses(
        (status = 200, description = "Match updated", body = MatchView),
        (status = 404, description = "Session or match not found", body = ErrorResponse),
        (status = 400, description = "Bad request (invalid input)", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn update_match(
    path: web::Path<(i64, i64)>,
    data: web::Json<UpdateMatch>,
) -> impl Responder {
    let (session_id, match_id) = path.into_inner();
    let body = data.into_inner();
    
    let mut conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    
    // Verify session exists BEFORE creating transaction
    if !crate::db::session_exists(&conn, session_id).unwrap_or(false) {
        return HttpResponse::NotFound().json(serde_json::json!({
            "error": format!("Session #{session_id} does not exist.")
        }));
    }
    
    // Verify match exists BEFORE creating transaction
    let match_exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM matches WHERE id = ?1",
        [match_id],
        |r| r.get(0),
    ).unwrap_or(0);
    
    if match_exists == 0 {
        return HttpResponse::NotFound().json(serde_json::json!({
            "error": format!("Match #{match_id} does not exist.")
        }));
    }
    
    // Validate player names in the request
    if let Err(e) = validate_team_names(&body.team1) {
        return e;
    }
    if let Err(e) = validate_team_names(&body.team2) {
        return e;
    }
    
    // Wrap all operations in a transaction for atomicity
    let mut tx = match conn.transaction() {
        Ok(t) => t,
        Err(e) => return HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to create transaction: {e}")
        }))
    };
    let (t1s, t2s) = match &body.score {
        Some(s) => (s.team1, s.team2),
        None => (None, None),
    };
    
    match crate::models::update_match(
        &mut tx,
        match_id,
        t1s,
        t2s,
        body.winner,
    ) {
        Ok(updated) => {
            if updated == 0 {
                return HttpResponse::InternalServerError().json(serde_json::json!({
                    "error": "Match was not updated"
                }));
            }
            
            // Update match_players if teams were provided
            if !body.team1.is_empty() || !body.team2.is_empty() {
                // Use defaults for empty teams
                let team1 = if body.team1.is_empty() {
                    Vec::new()
                } else {
                    body.team1.clone()
                };
                let team2 = if body.team2.is_empty() {
                    Vec::new()
                } else {
                    body.team2.clone()
                };
                
                // Replace players for each team (within transaction)
                if !team1.is_empty() {
                    if let Err(e) = crate::models::replace_match_players(
                        &tx, match_id, 1, &team1
                    ) {
                        return HttpResponse::InternalServerError().json(serde_json::json!({
                            "error": format!("Failed to update team 1: {e}")
                        }));
                    }
                }
                if !team2.is_empty() {
                    if let Err(e) = crate::models::replace_match_players(
                        &tx, match_id, 2, &team2
                    ) {
                        return HttpResponse::InternalServerError().json(serde_json::json!({
                            "error": format!("Failed to update team 2: {e}")
                        }));
                    }
                }
            }
            
            // Commit the transaction
            match tx.commit() {
                Ok(()) => {},
                Err(e) => return HttpResponse::InternalServerError().json(serde_json::json!({
                    "error": format!("Failed to commit transaction: {e}")
                }))
            }
            
            // Recalculate and save ratings after successful commit
            if let Err(e) = crate::elo::recalculate_and_save_ratings(&mut conn) {
                // Rating recalculation failure is critical - return error to prevent stale ratings
                return HttpResponse::InternalServerError().json(serde_json::json!({
                    "error": format!("Rating recalculation failed: {e}")
                }))
            }
            
            // Return the updated match
            let updated_match = crate::models::get_matches_for_session(&conn, session_id)
                .unwrap_or_default()
                .into_iter()
                .find(|m| m.id == match_id)
                .unwrap_or_else(|| {
                    // Fetch directly if not in session matches list
                    let team1 = crate::models::players_in_match(&conn, match_id, 1).unwrap_or_default();
                    let team2 = crate::models::players_in_match(&conn, match_id, 2).unwrap_or_default();
                    let (t1_score, t2_score, winner) = conn.query_row(
                        "SELECT team1_score, team2_score, winner FROM matches WHERE id = ?1",
                        [match_id],
                        |r| Ok((r.get(0).ok().flatten(), r.get(1).ok().flatten(), r.get(2).ok().flatten()))
                    ).unwrap_or_default();
                    crate::models::Match {
                        id: match_id,
                        session_id,
                        team1_score: t1_score,
                        team2_score: t2_score,
                        winner,
                        team1,
                        team2,
                    }
                });
            
            HttpResponse::Ok().json(match_view(&updated_match))
        }
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to update match: {e}")
        })),
    }
}

#[utoipa::path(
    get,
    path = "/players",
    responses(
        (status = 200, description = "List of players", body = [Player]),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn list_players() -> impl Responder {
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    match models_list_players(&conn) {
        Ok(players) => HttpResponse::Ok().json(players.iter().map(player_view).collect::<Vec<Player>>()),
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to list players: {e}")
        })),
    }
}

#[utoipa::path(
    get,
    path = "/stats",
    params(StatsQuery),
    responses(
        (status = 200, description = "Leaderboard", body = PlayerStatsResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn player_stats(query: web::Query<StatsQuery>) -> impl Responder {
    let range = resolve_range(query.range.as_deref().unwrap_or(""));
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    let mut stats = match player_full_stats(&conn, range.clone(), query.player.as_deref()) {
        Ok(s) => s,
        Err(e) => {
            return HttpResponse::InternalServerError().json(serde_json::json!({
                "error": format!("Failed to compute stats: {e}")
            }))
        }
    };

    let by = query.by.as_deref().unwrap_or("wins");

    // Get current ratings for all players (needed for the "elo" sort order).
    let current_ratings = crate::elo::get_elo_ratings(&conn).unwrap_or_default();
    let rating_map: std::collections::HashMap<i64, f64> = current_ratings
        .iter()
        .map(|r| (r.player.id, r.rating))
        .collect();

    match by {
        "time" => stats.sort_by(|a, b| {
            b.total_s
                .cmp(&a.total_s)
                .then_with(|| a.player.name.cmp(&b.player.name))
        }),
        "elo" => stats.sort_by(|a, b| {
            let ra = rating_map.get(&a.player.id).copied();
            let rb = rating_map.get(&b.player.id).copied();
            // Descending by rating; players without a rating sort last.
            match (ra, rb) {
                (Some(x), Some(y)) => y
                    .partial_cmp(&x)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.player.name.cmp(&b.player.name)),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => a.player.name.cmp(&b.player.name),
            }
        }),
        _ => {} // "wins" (default): keep the SQL ordering
    }

    let rows: Vec<PlayerStatRow> = stats
        .into_iter()
        .filter(|s| s.total_s > 0 || s.matches > 0)
        .map(|s| {
            let decided = s.wins + s.losses;
            let win_pct = if decided > 0 {
                format!("{:.0}", (s.wins as f64 / decided as f64) * 100.0)
            } else {
                "-".to_string()
            };
            // Get current Elo rating for this player
            let elo_rating = rating_map.get(&s.player.id).copied();
            PlayerStatRow {
                player: player_view(&s.player),
                sessions: s.sessions,
                total_s: s.total_s,
                play_time: fmt_duration(Some(s.total_s)),
                matches: s.matches,
                wins: s.wins,
                losses: s.losses,
                draws: s.draws,
                win_pct,
                elo_rating,
                score_for: s.score_for,
                score_against: s.score_against,
                score_diff: s.score_diff,
            }
        })
        .collect();

    let label = range
        .as_ref()
        .map(|(f, t)| format!("{f} .. {t}"))
        .unwrap_or_default();

    HttpResponse::Ok().json(PlayerStatsResponse {
        range: label,
        count: rows.len(),
        players: rows,
    })
}

#[utoipa::path(
    get,
    path = "/stats/global",
    params(StatsQuery),
    responses(
        (status = 200, description = "Global stats", body = GlobalStatsResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn global_stats(query: web::Query<StatsQuery>) -> impl Responder {
    let range = resolve_range(query.range.as_deref().unwrap_or(""));
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    match models_global_stats(&conn, range.clone()) {
        Ok(g) => {
            let label = range
                .as_ref()
                .map(|(f, t)| format!("{f} .. {t}"))
                .unwrap_or_default();
            HttpResponse::Ok().json(GlobalStatsResponse {
                range: label,
                sessions: g.sessions,
                matches: g.matches,
                players: g.players,
                total_play_s: g.total_play_s,
                total_play_time: fmt_duration(Some(g.total_play_s)),
                avg_session_s: g.avg_session_s.round() as i64,
                avg_session_time: fmt_duration(Some(g.avg_session_s.round() as i64)),
                avg_match_s: g.avg_match_s.round() as i64,
                avg_match_time: fmt_duration(Some(g.avg_match_s.round() as i64)),
                longest_session_s: g.longest_session_s,
                longest_session_time: fmt_duration(Some(g.longest_session_s)),
            })
        }
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to compute global stats: {e}")
        })),
    }
}

#[utoipa::path(
    get,
    path = "/stats/teams",
    params(StatsQuery),
    responses(
        (status = 200, description = "Team leaderboard", body = TeamStatsResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn team_stats_handler(query: web::Query<StatsQuery>) -> impl Responder {
    let range = resolve_range(query.range.as_deref().unwrap_or(""));
    let min_matches = query.min_matches.unwrap_or(0);
    let by = query.by.as_deref().unwrap_or("wins");  // Sort order: wins (default), elo, or time
    let team_player = query.team_player.as_deref();
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    
    // If a range is specified, we need to get matches within that range
    // For now, we'll ignore the range for team stats (could be added later)
    let stats = match models_team_stats(&conn, None, team_player) {
        Ok(s) => s,
        Err(e) => {
            return HttpResponse::InternalServerError().json(serde_json::json!({
                "error": format!("Failed to compute team stats: {e}")
            }))
        }
    };
    
    // Filter teams by minimum matches
    let mut stats: Vec<TeamStat> = stats
        .into_iter()
        .filter(|s| s.matches >= min_matches)
        .collect();
    
    // Sort by requested field
    match by {
        "elo" => stats.sort_by(|a, b| {
            b.elo_rating
                .partial_cmp(&a.elo_rating)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.team_name.cmp(&b.team_name))
        }),
        "time" => stats.sort_by(|a, b| {
            b.matches
                .cmp(&a.matches)
                .then_with(|| a.team_name.cmp(&b.team_name))
        }),
        _ => {} // "wins" (default): keep the SQL ordering (by wins DESC)
    }
    
    let rows: Vec<TeamStatRow> = stats
        .into_iter()
        .map(|s| {
            let decided = s.wins + s.losses + s.draws;
            let win_pct = if decided > 0 {
                format!("{:.0}", s.win_pct * 100.0)
            } else {
                "-".to_string()
            };
            TeamStatRow {
                team_id: s.team_id,
                team_name: s.team_name,
                matches: s.matches,
                wins: s.wins,
                losses: s.losses,
                draws: s.draws,
                win_pct,
                total_score_for: s.total_score_for,
                total_score_against: s.total_score_against,
                score_diff: s.score_diff,
                elo_rating: s.elo_rating,
            }
        })
        .collect();

    let label = range
        .as_ref()
        .map(|(f, t)| format!("{f} .. {t}"))
        .unwrap_or_default();

    HttpResponse::Ok().json(TeamStatsResponse {
        range: label,
        count: rows.len(),
        teams: rows,
    })
}

/// OpenAPI 3.0 document, generated from the handler/path annotations below.
#[derive(OpenApi)]
#[openapi(
    paths(
        create_session, update_session, list_sessions, get_session,
        create_match, list_players, player_stats, global_stats, team_stats_handler,
        get_session_ratings, get_player,
        elo_ratings_handler, elo_match_ratings_handler, elo_predict_handler,
        recalculate_ratings, delete_match, update_match,
    ),
    components(schemas(
        CreateSession, UpdateSession, CreateMatch, UpdateMatch, MatchScore, Player,
        SessionView, MatchView, SessionDetail, CreateSessionResponse,
        UpdateSessionResponse, CreateMatchResponse, PlayerStatRow,
        PlayerStatsResponse, GlobalStatsResponse, ErrorResponse,
        TeamStat, TeamStatRow, TeamStatsResponse,
        EloRating, EloStats, EloPrediction, EloPredictRequest,
        MatchRating, MatchRatingsResponse, PlayerDetailView, PlayerMatchView,
    )),
    info(
        title = "tftimer API",
        description = "Track time spent playing table football: sessions, matches, players and stats.",
        version = "0.1.0"
    ),
    servers((url = "/"))
)]
pub struct ApiDoc;

pub async fn openapi_json() -> impl Responder {
    HttpResponse::Ok()
        .content_type("application/json")
        .body(ApiDoc::openapi().to_json().unwrap())
}



/// Serve a Swagger UI page (assets loaded from CDN) pointed at /openapi.json.
pub async fn swagger_ui() -> impl Responder {
    let html = r#"<!DOCTYPE html>
<html lang="en">
  <head>
    <meta charset="UTF-8" />
    <title>tftimer API - Swagger UI</title>
    <link rel="stylesheet" href="https://cdn.jsdelivr.net/npm/swagger-ui-dist@5/swagger-ui.css" />
  </head>
  <body>
    <div id="swagger-ui"></div>
    <script src="https://cdn.jsdelivr.net/npm/swagger-ui-dist@5/swagger-ui-bundle.js"></script>
    <script>
      window.onload = () => {
        window.ui = SwaggerUIBundle({
          url: '/openapi.json',
          dom_id: '#swagger-ui',
          deepLinking: true,
          presets: [SwaggerUIBundle.presets.apis],
          layout: 'BaseLayout'
        });
      };
    </script>
  </body>
</html>
"#;
    HttpResponse::Ok().content_type("text/html; charset=utf-8").body(html)
}

/// Serve the simple UI.
// Serve the frontend HTML file as a static asset
// The frontend is now served from frontend.html in the root directory
// via Actix Files (see main.rs)

// Thin re-exports so we don't clash with the `models` module paths above.
fn models_list_sessions(c: &Connection) -> rusqlite::Result<Vec<Session>> {
    crate::models::list_sessions(c)
}
fn get_session_model(c: &Connection, id: i64) -> rusqlite::Result<Option<Session>> {
    crate::models::get_session(c, id)
}
fn models_list_players(c: &Connection) -> rusqlite::Result<Vec<Player>> {
    crate::models::list_players(c)
}
fn models_global_stats(c: &Connection, r: Option<(String, String)>) -> rusqlite::Result<GlobalStats> {
    crate::models::global_stats(c, r)
}


fn models_team_stats(c: &Connection, s: Option<i64>, p: Option<&str>) -> rusqlite::Result<Vec<TeamStat>> {
    crate::models::team_stats(c, s, p)
}

// Elo ratings endpoints
#[utoipa::path(
    get,
    path = "/elo/ratings",
    responses(
        (status = 200, description = "Current Elo ratings", body = EloStats),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn elo_ratings_handler() -> impl Responder {
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    match crate::elo::get_elo_stats(&conn) {
        Ok(stats) => HttpResponse::Ok().json(stats),
        Err(e) => HttpResponse::InternalServerError().json(format!("Error: {}", e)),
    }
}

#[utoipa::path(
    post,
    path = "/elo/recalculate",
    responses(
        (status = 200, description = "Ratings recomputed from match history", body = EloStats),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn recalculate_ratings() -> impl Responder {
    let mut conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    match crate::elo::recalculate_and_save_ratings(&mut conn) {
        Ok(_) => match crate::elo::get_elo_stats(&conn) {
            Ok(stats) => HttpResponse::Ok().json(stats),
            Err(e) => HttpResponse::InternalServerError()
                .json(serde_json::json!({"error": format!("Failed to read ratings: {e}")})),
        },
        Err(e) => HttpResponse::InternalServerError()
            .json(serde_json::json!({"error": format!("Failed to recalculate ratings: {e}")})),
    }
}

#[utoipa::path(
    get,
    path = "/elo/ratings/{match_id}",
    params(
        ("match_id" = i64, Path, description = "Match ID")
    ),
    responses(
        (status = 200, description = "Rating snapshots for a match", body = MatchRatingsResponse),
        (status = 404, description = "Match not found"),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn elo_match_ratings_handler(
    path: web::Path<i64>,
) -> impl Responder {
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    let match_id = path.into_inner();
    
    // Verify match exists
    let match_exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM matches WHERE id = ?1",
        [match_id],
        |r| r.get(0),
    ).unwrap_or(0);
    
    if match_exists == 0 {
        return HttpResponse::NotFound().json(format!("Match {} not found", match_id));
    }
    
    match crate::elo::get_match_rating_snapshots(&conn, match_id) {
        Ok(ratings) => HttpResponse::Ok().json(MatchRatingsResponse {
            match_id,
            ratings: ratings.into_iter().map(|r| models::MatchRating {
                match_id: r.match_id,
                player: r.player,
                rating: r.rating,
                rating_before: r.rating_before,
            }).collect(),
        }),
        Err(e) => HttpResponse::InternalServerError().json(format!("Error: {}", e)),
    }
}

#[utoipa::path(
    post,
    path = "/elo/predict",
    request_body = EloPredictRequest,
    responses(
        (status = 200, description = "Match prediction", body = EloPrediction),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn elo_predict_handler(
    web::Json(predict_req): web::Json<EloPredictRequest>,
) -> impl Responder {
    // Validate inputs
    if predict_req.team1.is_empty() || predict_req.team2.is_empty() {
        return HttpResponse::BadRequest().json(serde_json::json!({
            "error": "Both teams must have at least one player"
        }));
    }
    
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    match crate::elo::predict_match(&conn, &predict_req.team1, &predict_req.team2) {
        Ok((prob_t1, prob_t2)) => HttpResponse::Ok().json(EloPrediction {
            team1_win_prob: prob_t1,
            team2_win_prob: prob_t2,
        }),
        Err(_) => HttpResponse::BadRequest().json(serde_json::json!({
            "error": "Invalid player IDs or teams"
        })),
    }
}

/// Request body for Elo prediction
#[derive(Debug, Deserialize, ToSchema)]
pub struct EloPredictRequest {
    team1: Vec<i64>,  // player IDs
    team2: Vec<i64>,  // player IDs
}

/// Response for Elo prediction
#[derive(Debug, Serialize, ToSchema)]
pub struct EloPrediction {
    team1_win_prob: f64,
    team2_win_prob: f64,
}

/// Response for historical match ratings
#[derive(Debug, Serialize, ToSchema)]
pub struct MatchRatingsResponse {
    match_id: i64,
    ratings: Vec<crate::models::MatchRating>,
}

// ---------------------------------------------------------------------------
// Player details endpoint
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, ToSchema)]
pub struct PlayerDetailView {
    pub player: Player,
    pub total_sessions: i64,
    pub total_play_time: String,
    pub total_matches: i64,
    pub wins: i64,
    pub losses: i64,
    pub draws: i64,
    pub win_pct: String,
    pub current_elo: Option<f64>,
    pub matches: Vec<PlayerMatchView>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PlayerMatchView {
    pub match_id: i64,
    pub session_id: i64,
    pub date: String,
    pub team: i64,
    pub current_player_first: String,  // Current player + teammates, with current player first
    pub opponent_team_name: String,
    pub score_for: Option<i64>,
    pub score_against: Option<i64>,
    pub winner: Option<i64>,
    pub rating_before: Option<f64>,
    pub rating_after: Option<f64>,
    pub win_probability: f64,  // Win probability for current player's team (0-100)
}

#[utoipa::path(
    get,
    path = "/players/{id}",
    params(("id" = i64, Path, description = "Player id")),
    responses(
        (status = 200, description = "Player details", body = PlayerDetailView),
        (status = 404, description = "Player not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn get_player(path: web::Path<i64>) -> impl Responder {
    let player_id = path.into_inner();
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    
    // Get player info
    let player: Option<Player> = conn.query_row(
        "SELECT id, name FROM players WHERE id = ?1",
        [player_id],
        |row| Ok(Player {
            id: row.get(0).unwrap_or(0),
            name: row.get(1).unwrap_or_default(),
        }),
    ).ok();
    
    let Some(player) = player else {
        return HttpResponse::NotFound().json(serde_json::json!({
            "error": format!("Player #{player_id} not found.")
        }));
    };
    
    // Calculate player stats
    let stats = match player_full_stats(&conn, None, Some(&player.name)) {
        Ok(s) => s.get(0).cloned(),
        Err(_) => None,
    };
    
    let (total_sessions, total_play_time, total_matches, wins, losses, draws, win_pct) = if let Some(s) = &stats {
        (s.sessions, fmt_duration(Some(s.total_s)), s.matches, s.wins, s.losses, s.draws,
         if s.wins + s.losses > 0 {
             format!("{:.0}", (s.wins as f64 / (s.wins + s.losses) as f64) * 100.0)
         } else {
             "-".to_string()
         })
    } else {
        (0, "0s".to_string(), 0, 0, 0, 0, "-".to_string())
    };
    
    // Get current Elo rating
    let current_elo = crate::elo::get_elo_ratings(&conn).unwrap_or_default()
        .iter()
        .find(|r| r.player.id == player_id)
        .map(|r| r.rating);
    
    // Get match history with ratings
    let mut matches_stmt = conn.prepare(
        "SELECT m.id, m.session_id, m.team1_score, m.team2_score, m.winner,
               mp.team,
               s.started_at
         FROM matches m
         JOIN match_players mp ON m.id = mp.match_id
         JOIN sessions s ON s.id = m.session_id
         WHERE mp.player_id = ?1
         ORDER BY s.started_at DESC, m.id DESC"
    ).unwrap();
    
    let mut matches: Vec<(i64, i64, Option<i64>, Option<i64>, Option<i64>, i64, String)> = Vec::new();
    let mut rows = matches_stmt.query(rusqlite::params![player_id]).unwrap();
    
    while let Ok(Some(row)) = rows.next() {
        matches.push((
            row.get(0).unwrap(),
            row.get(1).unwrap(),
            row.get(2).ok().flatten(),
            row.get(3).ok().flatten(),
            row.get(4).ok().flatten(),
            row.get(5).unwrap(),
            row.get(6).unwrap(),
        ));
    }
    
    // Get all match players for each match to build team compositions
    let mut matches_with_ratings = Vec::new();
    for m in matches {
        let match_id = m.0;
        let session_id = m.1;
        let score_for = if m.5 == 1 { m.2 } else { m.3 };
        let score_against = if m.5 == 1 { m.3 } else { m.2 };
        let winner = m.4;
        let team = m.5;
        let date_str = m.6;
        let date = chrono::NaiveDateTime::parse_from_str(&date_str, "%Y-%m-%d %H:%M:%S")
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|_| date_str.clone());
        
        // Get all players in this match
        let mut match_players_stmt = conn.prepare(
            "SELECT mp.player_id, mp.team, p.name
             FROM match_players mp
             JOIN players p ON p.id = mp.player_id
             WHERE mp.match_id = ?1
             ORDER BY mp.team, mp.player_id"
        ).unwrap();
        
        let mut match_players: Vec<(i64, i64, String)> = Vec::new();
        let mut players_rows = match_players_stmt.query(rusqlite::params![match_id]).unwrap();
        while let Ok(Some(row)) = players_rows.next() {
            match_players.push((
                row.get(0).unwrap(),
                row.get(1).unwrap(),
                row.get(2).unwrap(),
            ));
        }
        
        // Separate current player's team and opponent team
        let current_team_players: Vec<&(i64, i64, String)> = match_players.iter()
            .filter(|p| p.1 == team)
            .collect();
        let opponent_team_players: Vec<&(i64, i64, String)> = match_players.iter()
            .filter(|p| p.1 != team)
            .collect();
        
        // Put current player first, then teammates
        let current_player_first: String = {
            let mut players: Vec<&(i64, i64, String)> = current_team_players.clone();
            // Find and move current player to front
            let current_pos = players.iter().position(|p| p.0 == player_id);
            if let Some(pos) = current_pos {
                let current = players.remove(pos);
                players.insert(0, current);
            }
            players.iter().map(|p| p.2.clone()).collect::<Vec<_>>().join(", ")
        };
        
        let opponent_team_name: String = opponent_team_players.iter()
            .map(|p| p.2.clone())
            .collect::<Vec<_>>()
            .join(", ");
        
        let (rating_before, rating_after) = crate::elo::get_match_rating_snapshots(&conn, match_id)
            .unwrap_or_default()
            .iter()
            .find(|r| r.player.id == player_id)
            .map(|r| (Some(r.rating_before), Some(r.rating)))
            .unwrap_or((None, None));
        
        // Calculate win probability based on Elo ratings
        let win_probability = {
            // Get all players' ratings before this match
            let match_ratings = crate::elo::get_match_rating_snapshots(&conn, match_id)
                .unwrap_or_default();
            
            let team_ratings: Vec<f64> = match_players.iter()
                .filter(|p| p.1 == team)
                .filter_map(|p| {
                    match_ratings.iter()
                        .find(|r| r.player.id == p.0)
                        .map(|r| r.rating_before)
                })
                .collect();
            
            let opponent_ratings: Vec<f64> = match_players.iter()
                .filter(|p| p.1 != team)
                .filter_map(|p| {
                    match_ratings.iter()
                        .find(|r| r.player.id == p.0)
                        .map(|r| r.rating_before)
                })
                .collect();
            
            if team_ratings.is_empty() || opponent_ratings.is_empty() {
                50.0  // Default to 50% if no ratings available
            } else {
                let team_avg = team_ratings.iter().sum::<f64>() / team_ratings.len() as f64;
                let opp_avg = opponent_ratings.iter().sum::<f64>() / opponent_ratings.len() as f64;
                
                // Calculate win probability using Elo formula
                let diff = team_avg - opp_avg;
                100.0 / (1.0 + 10.0f64.powf(-diff / 400.0))
            }
        };
        
        matches_with_ratings.push(PlayerMatchView {
            match_id,
            session_id,
            date,
            team,
            current_player_first,
            opponent_team_name,
            score_for,
            score_against,
            winner,
            rating_before,
            rating_after,
            win_probability,
        });
    }
    
    HttpResponse::Ok().json(PlayerDetailView {
        player,
        total_sessions,
        total_play_time,
        total_matches,
        wins,
        losses,
        draws,
        win_pct,
        current_elo,
        matches: matches_with_ratings,
    })
}

/// Get daily summary for a specific date.
/// Query param `date` in "YYYY-MM-DD" format. Defaults to today.
pub async fn daily_summary(path: web::Query<DailySummaryQuery>) -> impl Responder {
    let date = path.date.clone().unwrap_or_else(|| Local::now().format("%Y-%m-%d").to_string());
    
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    
    match get_daily_summary(&conn, &date) {
        Ok(summary) => HttpResponse::Ok().json(summary),
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to get daily summary: {e}")
        })),
    }
}

#[cfg(test)]
mod test_validate_player_name {
    use crate::handlers::validate_player_name;

    #[test]
    fn test_empty_name_fails() {
        let result = validate_player_name("");
        assert!(result.is_err());
    }

    #[test]
    fn test_whitespace_only_fails() {
        let result = validate_player_name("   ");
        assert!(result.is_err());
    }

    #[test]
    fn test_long_name_fails() {
        let long_name = "a".repeat(51);
        let result = validate_player_name(&long_name);
        assert!(result.is_err());
    }

    #[test]
    fn test_valid_name_passes() {
        let result = validate_player_name("Alice");
        assert!(result.is_ok());
    }

    #[test]
    fn test_name_at_50_chars_passes() {
        let name_50 = "a".repeat(50);
        let result = validate_player_name(&name_50);
        assert!(result.is_ok());
    }
}
