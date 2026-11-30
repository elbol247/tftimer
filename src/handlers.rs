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

pub(crate) fn connect() -> Result<Connection, HttpResponse> {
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
        let unit = match ch {
            c if c.is_ascii_digit() => {
                num.push(c);
                continue;
            }
            'h' | 'H' => 3600,
            'm' | 'M' => 60,
            's' | 'S' => 1,
            _ => return None,
        };
        let v: i64 = num.parse().ok()?;
        total = total.checked_add(v.checked_mul(unit)?)?;
        num.clear();
    }
    // trailing number = minutes by default (common for football sessions)
    if !num.is_empty() {
        let v: i64 = num.parse().ok()?;
        total = total.checked_add(v.checked_mul(60)?)?;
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

pub(crate) fn session_view(s: &Session) -> SessionView {
    SessionView {
        id: s.id,
        started_at: s.started_at.clone(),
        duration_s: s.duration_s,
        duration: fmt_duration(s.duration_s),
        team1: s.team1.iter().map(player_view).collect(),
        team2: s.team2.iter().map(player_view).collect(),
        lineup: LineupView {
            team1: s.lineup_team1.iter().map(player_view).collect(),
            team2: s.lineup_team2.iter().map(player_view).collect(),
        },
        match_count: s.match_count,
        tournament_id: s.tournament_id,
        tournament_name: s.tournament_name.clone(),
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
    /// Optional active tournament to attach this session to.
    #[serde(default)]
    pub tournament_id: Option<i64>,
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
    /// Winning team: 1, 2, or omitted for a draw/unknown (overwrites the stored value).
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
    /// Sort order for the leaderboard: `elo` (default), `wins`, or `time`.
    #[serde(default)]
    pub by: Option<String>,
    #[serde(default)]
    pub min_matches: Option<i64>,
    /// Filter teams to only those containing this player
    #[serde(default)]
    pub team_player: Option<String>,
    /// Scope to a season or tournament id (records and Elo from it only).
    #[serde(default)]
    pub competition: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct EloRatingsQuery {
    /// Scope to a season or tournament id: Elo replayed from its matches only.
    #[serde(default)]
    pub competition: Option<i64>,
}

/// Resolve `?competition=<id>`; unknown ids are a 404.
fn resolve_scope(conn: &Connection, competition: Option<i64>) -> Result<Option<crate::competitions::Scope>, HttpResponse> {
    let Some(id) = competition else { return Ok(None) };
    match crate::competitions::load_scope(conn, id, &crate::competitions::now_string()) {
        Ok(Some(scope)) => Ok(Some(scope)),
        Ok(None) => Err(not_found(format!("Competition #{id} does not exist."))),
        Err(e) => Err(server_error("Failed to load competition", e)),
    }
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
    /// Starting teams (as the session was created).
    pub team1: Vec<Player>,
    pub team2: Vec<Player>,
    /// Current lineup: who is on which side right now. New matches with no
    /// teams use it.
    pub lineup: LineupView,
    /// Number of matches recorded in the session.
    pub match_count: i64,
    /// Tournament this session belongs to (omitted when untagged).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tournament_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tournament_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct LineupView {
    pub team1: Vec<Player>,
    pub team2: Vec<Player>,
}

/// Request body for `PUT /sessions/{id}/lineup`. Both teams are required.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetLineup {
    /// Team 1 player names (at least one).
    pub team1: Vec<String>,
    /// Team 2 player names (at least one).
    pub team2: Vec<String>,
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
    /// Goals for ÷ goals against; null when no goals were conceded.
    pub score_ratio: Option<f64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PlayerStatsResponse {
    pub range: String,
    pub count: usize,
    pub players: Vec<PlayerStatRow>,
    /// The competition these stats are scoped to (omitted when unscoped).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub competition: Option<crate::competitions::Competition>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct GlobalStatsResponse {
    /// The competition these stats are scoped to (omitted when unscoped).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub competition: Option<crate::competitions::Competition>,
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
    /// Goals for ÷ goals against; null when no goals were conceded.
    pub score_ratio: Option<f64>,
    pub elo_rating: f64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TeamStatsResponse {
    pub range: String,
    pub count: usize,
    pub teams: Vec<TeamStatRow>,
    /// The competition these stats are scoped to (omitted when unscoped).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub competition: Option<crate::competitions::Competition>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CreateSessionResponse {
    pub id: i64,
    pub started_at: String,
    pub duration_s: Option<i64>,
    pub duration: String,
    pub team1: Vec<String>,
    pub team2: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tournament_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tournament_name: Option<String>,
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
    // Same rules as a lineup: both teams non-empty, valid names, nobody twice.
    if let Err(e) = validate_lineup(&body.team1, &body.team2) {
        return e;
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
    let tournament_name = match body.tournament_id {
        None => None,
        Some(tid) => match crate::competitions::check_tournament(&conn, tid, true) {
            Ok(()) => crate::competitions::get(&conn, tid, &crate::competitions::now_string())
                .ok()
                .flatten()
                .map(|c| c.name),
            Err(e) => return crate::competition_handlers::competition_error(e, "tournament", tid),
        },
    };
    let started = match body.started_at {
        Some(ref raw) => match crate::competitions::normalize_timestamp(raw) {
            Some(n) => n,
            None => {
                return HttpResponse::BadRequest().json(serde_json::json!({
                    "error": format!("Invalid started_at '{raw}': use YYYY-MM-DD or YYYY-MM-DD HH:MM:SS")
                }))
            }
        },
        None => Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
    };
    match insert_session(&mut conn, &started, dur, &body.team1, &body.team2, body.tournament_id) {
        Ok(id) => {
            HttpResponse::Created().json(CreateSessionResponse {
                id,
                started_at: started,
                duration_s: dur,
                duration: fmt_duration(dur),
                team1: body.team1,
                team2: body.team2,
                tournament_id: body.tournament_id,
                tournament_name,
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

    // Teams are optional - if not specified, the session defaults are used.
    if let Err(e) = validate_match_input(&body.team1, &body.team2, &body.score, body.winner) {
        return e;
    }

    let mut conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };

    match crate::db::session_exists(&conn, session_id) {
        Ok(true) => {}
        Ok(false) => return not_found(format!("Session #{session_id} does not exist.")),
        Err(e) => return server_error("Failed to look up session", e),
    }

    // A side left out comes from the current lineup; refuse if that would
    // leave a team with nobody on it.
    match crate::lineup::get_lineup(&conn, session_id) {
        Ok(lineup) => {
            if crate::lineup::resolve_teams(&lineup, &body.team1, &body.team2).is_none() {
                return HttpResponse::BadRequest().json(serde_json::json!({
                    "error": "A team would have no players. Send both teams, or fix the session's lineup."
                }));
            }
        }
        Err(e) => return server_error("Failed to load lineup", e),
    }

    let (t1s, t2s) = match &body.score {
        Some(s) => (s.team1, s.team2),
        None => (None, None),
    };

    let result = write_and_rerate(&mut conn, |tx| {
        crate::models::insert_match(tx, session_id, &body.team1, &body.team2, t1s, t2s, body.winner)
    });
    match result {
        Ok(id) => HttpResponse::Created().json(CreateMatchResponse {
            id,
            session_id,
            team1: body.team1,
            team2: body.team2,
            score: body.score,
            winner: body.winner,
        }),
        Err(e) => server_error("Failed to create match", e),
    }
}

// ---------------------------------------------------------------------------
// Match write helpers
// ---------------------------------------------------------------------------

pub(crate) fn not_found(msg: String) -> HttpResponse {
    HttpResponse::NotFound().json(serde_json::json!({ "error": msg }))
}

pub(crate) fn server_error(context: &str, e: impl std::fmt::Display) -> HttpResponse {
    HttpResponse::InternalServerError().json(serde_json::json!({ "error": format!("{context}: {e}") }))
}

/// Run a match write and the full Elo recalculation in ONE transaction, so a
/// match is never saved without its ratings (or vice versa), and a failure
/// leaves the database exactly as it was.
fn write_and_rerate<T>(
    conn: &mut Connection,
    write: impl FnOnce(&Connection) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    let tx = conn.transaction()?;
    let out = write(&tx)?;
    crate::elo::recalculate_in(&tx)?;
    tx.commit()?;
    Ok(out)
}

/// 404 unless `match_id` exists AND belongs to `session_id`.
fn check_match_in_session(conn: &Connection, session_id: i64, match_id: i64) -> Result<(), HttpResponse> {
    match crate::models::match_session_id(conn, match_id) {
        Ok(Some(s)) if s == session_id => Ok(()),
        Ok(_) => Err(not_found(format!("Match #{match_id} does not exist in session #{session_id}."))),
        Err(e) => Err(server_error("Failed to look up match", e)),
    }
}

/// Validate a lineup: both teams non-empty, plus the match-team rules
/// (valid names, nobody on both sides or listed twice).
fn validate_lineup(team1: &[String], team2: &[String]) -> Result<(), HttpResponse> {
    for (label, team) in [("team1", team1), ("team2", team2)] {
        if team.is_empty() {
            return Err(HttpResponse::BadRequest().json(serde_json::json!({
                "error": format!("Provide at least one player in {label}.")
            })));
        }
    }
    validate_match_input(team1, team2, &None, None)
}

#[utoipa::path(
    put,
    path = "/sessions/{id}/lineup",
    params(("id" = i64, Path, description = "Session id")),
    request_body = SetLineup,
    responses(
        (status = 200, description = "Session with its new lineup", body = SessionView),
        (status = 400, description = "Bad request (invalid input)", body = ErrorResponse),
        (status = 404, description = "Session not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn set_session_lineup(path: web::Path<i64>, data: web::Json<SetLineup>) -> impl Responder {
    let session_id = path.into_inner();
    let body = data.into_inner();
    if let Err(e) = validate_lineup(&body.team1, &body.team2) {
        return e;
    }
    let mut conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    match crate::db::session_exists(&conn, session_id) {
        Ok(true) => {}
        Ok(false) => return not_found(format!("Session #{session_id} does not exist.")),
        Err(e) => return server_error("Failed to look up session", e),
    }
    // No Elo impact: the lineup is only the default for future matches.
    let result = conn.transaction().and_then(|tx| {
        crate::lineup::set_lineup(&tx, session_id, &body.team1, &body.team2)?;
        tx.commit()
    });
    if let Err(e) = result {
        return server_error("Failed to save lineup", e);
    }
    match crate::models::get_session(&conn, session_id) {
        Ok(Some(sess)) => HttpResponse::Ok().json(session_view(&sess)),
        Ok(None) => not_found(format!("Session #{session_id} does not exist.")),
        Err(e) => server_error("Lineup saved but session could not be reloaded", e),
    }
}

/// Validate a create/update match request: player names, no player on both
/// teams (or listed twice), non-negative scores, and winner ∈ {1, 2}.
fn validate_match_input(
    team1: &[String],
    team2: &[String],
    score: &Option<MatchScore>,
    winner: Option<i64>,
) -> Result<(), HttpResponse> {
    validate_team_names(team1)?;
    validate_team_names(team2)?;

    // Player lookup is case-insensitive, so duplicates are too. Without this,
    // a duplicate would be silently dropped by INSERT OR IGNORE.
    let mut seen = std::collections::HashSet::new();
    for name in team1.iter().chain(team2) {
        if !seen.insert(name.trim().to_lowercase()) {
            return Err(HttpResponse::BadRequest().json(serde_json::json!({
                "error": format!("Player '{}' appears more than once in the match", name.trim())
            })));
        }
    }

    if let Some(s) = score {
        if s.team1.is_some_and(|v| v < 0) || s.team2.is_some_and(|v| v < 0) {
            return Err(HttpResponse::BadRequest().json(serde_json::json!({
                "error": "Scores cannot be negative"
            })));
        }
    }

    if let Some(w) = winner {
        if w != 1 && w != 2 {
            return Err(HttpResponse::BadRequest().json(serde_json::json!({
                "error": "winner must be 1, 2, or omitted for a draw"
            })));
        }
        if let Some(MatchScore { team1: Some(a), team2: Some(b) }) = score {
            let consistent = if w == 1 { a > b } else { b > a };
            if !consistent {
                return Err(HttpResponse::BadRequest().json(serde_json::json!({
                    "error": "winner contradicts the score"
                })));
            }
        }
    }
    Ok(())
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
    let (session_id, match_id) = path.into_inner();
    let mut conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };

    if let Err(e) = check_match_in_session(&conn, session_id, match_id) {
        return e;
    }

    match write_and_rerate(&mut conn, |tx| crate::models::delete_match(tx, match_id)) {
        Ok(deleted) => HttpResponse::Ok().json(serde_json::json!({
            "success": true,
            "deleted": deleted
        })),
        Err(e) => server_error("Failed to delete match", e),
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

    if let Err(e) = validate_match_input(&body.team1, &body.team2, &body.score, body.winner) {
        return e;
    }

    let mut conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };

    if let Err(e) = check_match_in_session(&conn, session_id, match_id) {
        return e;
    }

    let (t1s, t2s) = match &body.score {
        Some(s) => (s.team1, s.team2),
        None => (None, None),
    };

    // Scores/winner are always overwritten (omitted = NULL = draw/unknown);
    // a team's roster is only replaced when that team is provided.
    let result = write_and_rerate(&mut conn, |tx| {
        crate::models::update_match(tx, match_id, t1s, t2s, body.winner)?;
        crate::models::replace_match_teams(tx, match_id, &body.team1, &body.team2)
    });
    if let Err(e) = result {
        return server_error("Failed to update match", e);
    }

    match crate::models::get_matches_for_session(&conn, session_id) {
        Ok(matches) => match matches.into_iter().find(|m| m.id == match_id) {
            Some(m) => HttpResponse::Ok().json(match_view(&m)),
            None => not_found(format!("Match #{match_id} does not exist in session #{session_id}.")),
        },
        Err(e) => server_error("Match updated but could not be reloaded", e),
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
    let scope = match resolve_scope(&conn, query.competition) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let mut stats = match player_full_stats(&conn, range.clone(), query.player.as_deref(), scope.as_ref()) {
        Ok(s) => s,
        Err(e) => {
            return HttpResponse::InternalServerError().json(serde_json::json!({
                "error": format!("Failed to compute stats: {e}")
            }))
        }
    };

    // Ratings for the Elo column and the "elo" sort: the competition's own Elo
    // when scoped, otherwise current global Elo.
    let rating_map: std::collections::HashMap<i64, f64> = match &scope {
        Some(sc) => sc.ratings.clone(),
        None => crate::elo::get_elo_ratings(&conn)
            .unwrap_or_default()
            .iter()
            .map(|r| (r.player.id, r.rating))
            .collect(),
    };

    sort_player_stats(&mut stats, query.by.as_deref(), &rating_map);

    let rows: Vec<PlayerStatRow> = stats
        .into_iter()
        // Scoped leaderboards list only players who played in the competition.
        .filter(|s| if scope.is_some() { s.matches > 0 } else { s.total_s > 0 || s.matches > 0 })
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
                score_ratio: goal_ratio(s.score_for, s.score_against),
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
        competition: scope.map(|sc| sc.competition),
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
    let scope = match resolve_scope(&conn, query.competition) {
        Ok(s) => s,
        Err(e) => return e,
    };
    match models_global_stats(&conn, range.clone(), scope.as_ref()) {
        Ok(g) => {
            let label = range
                .as_ref()
                .map(|(f, t)| format!("{f} .. {t}"))
                .unwrap_or_default();
            HttpResponse::Ok().json(GlobalStatsResponse {
                competition: scope.map(|sc| sc.competition),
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

/// Goals for divided by goals against; `None` when nothing was conceded
/// (the UI shows "∞" or "-" for those).
fn goal_ratio(score_for: i64, score_against: i64) -> Option<f64> {
    (score_against > 0).then(|| score_for as f64 / score_against as f64)
}

/// Order the player leaderboard. `by`: `elo` (default), `wins` (keeps the
/// SQL order: wins, win %, time) or `time`.
fn sort_player_stats(
    stats: &mut [crate::models::PlayerStat],
    by: Option<&str>,
    rating_map: &std::collections::HashMap<i64, f64>,
) {
    match by.unwrap_or("elo") {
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
        _ => {} // "wins": keep the SQL ordering (wins, win %, play time)
    }
}

/// Order the team leaderboard. `by`: `wins` (default; keeps the SQL order,
/// which is win % then goal difference), `elo` or `time` (matches played).
fn sort_team_stats(stats: &mut [TeamStat], by: Option<&str>) {
    match by.unwrap_or("wins") {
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
        _ => {} // "wins": keep the SQL ordering (win %, goal difference)
    }
}

#[utoipa::path(
    get,
    path = "/stats/teams",
    params(StatsQuery),
    responses(
        (status = 200, description = "Team leaderboard", body = TeamStatsResponse),
        (status = 404, description = "Unknown competition", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn team_stats_handler(query: web::Query<StatsQuery>) -> impl Responder {
    let range = resolve_range(query.range.as_deref().unwrap_or(""));
    let min_matches = query.min_matches.unwrap_or(0);
    let team_player = query.team_player.as_deref();
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    
    // If a range is specified, we need to get matches within that range
    // For now, we'll ignore the range for team stats (could be added later)
    let scope = match resolve_scope(&conn, query.competition) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let stats = match models_team_stats(&conn, None, team_player, scope.as_ref()) {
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
    
    sort_team_stats(&mut stats, query.by.as_deref());
    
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
                score_ratio: goal_ratio(s.total_score_for, s.total_score_against),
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
        competition: scope.map(|sc| sc.competition),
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
        crate::competition_handlers::list_competitions,
        crate::competition_handlers::create_competition,
        crate::competition_handlers::update_competition,
        crate::competition_handlers::delete_competition,
        crate::competition_handlers::set_session_tournament,
        set_session_lineup, version,
    ),
    components(schemas(
        CreateSession, UpdateSession, CreateMatch, UpdateMatch, MatchScore, Player,
        SessionView, MatchView, SessionDetail, CreateSessionResponse,
        UpdateSessionResponse, CreateMatchResponse, PlayerStatRow,
        PlayerStatsResponse, GlobalStatsResponse, ErrorResponse,
        TeamStat, TeamStatRow, TeamStatsResponse,
        EloRating, EloStats, EloPrediction, EloPredictRequest,
        MatchRating, MatchRatingsResponse, PlayerDetailView, PlayerMatchView,
        crate::competitions::Competition, crate::competitions::Kind,
        crate::competition_handlers::CreateCompetition,
        crate::competition_handlers::UpdateCompetition,
        crate::competition_handlers::SetSessionTournament,
        LineupView, SetLineup, VersionInfo,
    )),
    info(
        title = "tftimer API",
        description = "Track time spent playing table football: sessions, matches, players and stats.",
    ),
    servers((url = "/"))
)]
pub struct ApiDoc;

#[derive(Debug, Serialize, ToSchema)]
pub struct VersionInfo {
    /// The running server's version, from Cargo.toml.
    pub version: String,
}

#[utoipa::path(
    get,
    path = "/version",
    responses((status = 200, description = "Server version", body = VersionInfo))
)]
pub async fn version() -> HttpResponse {
    HttpResponse::Ok().json(VersionInfo { version: env!("CARGO_PKG_VERSION").to_string() })
}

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
fn models_global_stats(
    c: &Connection,
    r: Option<(String, String)>,
    scope: Option<&crate::competitions::Scope>,
) -> rusqlite::Result<GlobalStats> {
    crate::models::global_stats(c, r, scope)
}


fn models_team_stats(
    c: &Connection,
    s: Option<i64>,
    p: Option<&str>,
    scope: Option<&crate::competitions::Scope>,
) -> rusqlite::Result<Vec<TeamStat>> {
    crate::models::team_stats(c, s, p, scope)
}

// Elo ratings endpoints
#[utoipa::path(
    get,
    path = "/elo/ratings",
    params(EloRatingsQuery),
    responses(
        (status = 200, description = "Current Elo ratings (global, or a competition's own)", body = EloStats),
        (status = 404, description = "Unknown competition", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn elo_ratings_handler(query: web::Query<EloRatingsQuery>) -> impl Responder {
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    let scope = match resolve_scope(&conn, query.competition) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let result = crate::elo::get_elo_stats(&conn).and_then(|mut stats| {
        if let Some(sc) = &scope {
            stats.ratings = crate::elo::competition_ratings(&conn, &sc.session_ids)?;
        }
        Ok(stats)
    });
    match result {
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
        (status = 400, description = "Empty team or unknown player id", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn elo_predict_handler(
    web::Json(predict_req): web::Json<EloPredictRequest>,
) -> impl Responder {
    let conn = match connect() {
        Ok(c) => c,
        Err(e) => return e,
    };
    match crate::elo::predict_match(&conn, &predict_req.team1, &predict_req.team2) {
        Ok(crate::elo::Prediction::Probabilities(prob_t1, prob_t2)) => HttpResponse::Ok().json(EloPrediction {
            team1_win_prob: prob_t1,
            team2_win_prob: prob_t2,
        }),
        Ok(crate::elo::Prediction::Invalid(msg)) => {
            HttpResponse::BadRequest().json(serde_json::json!({ "error": msg }))
        }
        Err(e) => server_error("Prediction failed", e),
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
    let stats = match player_full_stats(&conn, None, Some(&player.name), None) {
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

    let matches_with_ratings = match player_match_history(&conn, player_id) {
        Ok(m) => m,
        Err(e) => return server_error("Failed to load match history", e),
    };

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

/// A player's match history, newest first, with Elo before/after and the
/// pre-match win probability. Uses three queries total regardless of how many
/// matches the player has played.
fn player_match_history(conn: &Connection, player_id: i64) -> rusqlite::Result<Vec<PlayerMatchView>> {
    use std::collections::HashMap;

    let matches: Vec<(i64, i64, Option<i64>, Option<i64>, Option<i64>, i64, String)> = conn
        .prepare(
            "SELECT m.id, m.session_id, m.team1_score, m.team2_score, m.winner, mp.team, s.started_at
             FROM matches m
             JOIN match_players mp ON m.id = mp.match_id
             JOIN sessions s ON s.id = m.session_id
             WHERE mp.player_id = ?1
             ORDER BY s.started_at DESC, m.id DESC",
        )?
        .query_map([player_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
        })?
        .collect::<rusqlite::Result<_>>()?;

    // Everyone who played in any of this player's matches: match_id -> [(player_id, team, name)]
    let mut rosters: HashMap<i64, Vec<(i64, i64, String)>> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT mp.match_id, mp.player_id, mp.team, p.name
             FROM match_players mp
             JOIN players p ON p.id = mp.player_id
             WHERE mp.match_id IN (SELECT match_id FROM match_players WHERE player_id = ?1)
             ORDER BY mp.match_id, mp.team, mp.player_id",
        )?;
        let rows = stmt.query_map([player_id], |r| {
            Ok((r.get::<_, i64>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
        })?;
        for row in rows {
            let (match_id, entry) = row?;
            rosters.entry(match_id).or_default().push(entry);
        }
    }

    // (match_id, player_id) -> (rating_before, rating_after). LAG runs over the
    // whole history before filtering so ratings carry across sessions.
    let mut snapshots: HashMap<(i64, i64), (f64, f64)> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "WITH rated AS (
                 SELECT player_id, match_id, rating,
                        LAG(rating) OVER (PARTITION BY player_id ORDER BY match_id) AS rating_before
                 FROM match_ratings
             )
             SELECT match_id, player_id, rating, rating_before FROM rated
             WHERE match_id IN (SELECT match_id FROM match_players WHERE player_id = ?1)",
        )?;
        let rows = stmt.query_map([player_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, f64>(2)?, r.get::<_, Option<f64>>(3)?))
        })?;
        for row in rows {
            let (match_id, pid, after, before) = row?;
            snapshots.insert((match_id, pid), (before.unwrap_or(crate::elo::INITIAL_RATING), after));
        }
    }

    let empty = Vec::new();
    let mut out = Vec::with_capacity(matches.len());
    for (match_id, session_id, t1_score, t2_score, winner, team, date_str) in matches {
        let (score_for, score_against) = if team == 1 { (t1_score, t2_score) } else { (t2_score, t1_score) };
        let date = NaiveDateTime::parse_from_str(&date_str, "%Y-%m-%d %H:%M:%S")
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|_| date_str.clone());

        let roster = rosters.get(&match_id).unwrap_or(&empty);

        // Current player first, then teammates.
        let mut own: Vec<&(i64, i64, String)> = roster.iter().filter(|p| p.1 == team).collect();
        if let Some(pos) = own.iter().position(|p| p.0 == player_id) {
            let me = own.remove(pos);
            own.insert(0, me);
        }
        let current_player_first = own.iter().map(|p| p.2.as_str()).collect::<Vec<_>>().join(", ");
        let opponent_team_name = roster
            .iter()
            .filter(|p| p.1 != team)
            .map(|p| p.2.as_str())
            .collect::<Vec<_>>()
            .join(", ");

        let (rating_before, rating_after) = snapshots
            .get(&(match_id, player_id))
            .map(|&(b, a)| (Some(b), Some(a)))
            .unwrap_or((None, None));

        // Win probability from the pre-match ratings of both teams.
        let avg_before = |same_team: bool| {
            let v: Vec<f64> = roster
                .iter()
                .filter(|p| (p.1 == team) == same_team)
                .filter_map(|p| snapshots.get(&(match_id, p.0)).map(|s| s.0))
                .collect();
            (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
        };
        let win_probability = match (avg_before(true), avg_before(false)) {
            (Some(us), Some(them)) => 100.0 / (1.0 + 10.0f64.powf((them - us) / 400.0)),
            _ => 50.0,
        };

        out.push(PlayerMatchView {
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
    Ok(out)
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

#[cfg(test)]
mod test_lineup {
    use super::*;
    use actix_web::http::StatusCode;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn p(id: i64, name: &str) -> Player {
        Player { id, name: name.into() }
    }

    #[test]
    fn validate_lineup_rejects_empty_team() {
        assert_eq!(validate_lineup(&[], &s(&["B"])).unwrap_err().status(), StatusCode::BAD_REQUEST);
        assert_eq!(validate_lineup(&s(&["A"]), &[]).unwrap_err().status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn validate_lineup_rejects_player_on_both_sides() {
        let err = validate_lineup(&s(&["Alice"]), &s(&["alice"])).unwrap_err();
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn validate_lineup_accepts_valid() {
        assert!(validate_lineup(&s(&["A", "B"]), &s(&["C"])).is_ok());
    }

    #[test]
    fn set_lineup_requires_both_fields() {
        assert!(serde_json::from_str::<SetLineup>(r#"{"team1":["A"]}"#).is_err());
        assert!(serde_json::from_str::<SetLineup>(r#"{"team1":["A"],"team2":["B"]}"#).is_ok());
    }

    fn ms(a: Option<i64>, b: Option<i64>) -> Option<MatchScore> {
        Some(MatchScore { team1: a, team2: b })
    }

    fn check_winner(score: Option<MatchScore>, winner: Option<i64>) -> bool {
        validate_match_input(&s(&["A"]), &s(&["B"]), &score, winner).is_ok()
    }

    #[test]
    fn winner_must_not_contradict_score() {
        assert!(!check_winner(ms(Some(3), Some(10)), Some(1)));
        assert!(!check_winner(ms(Some(10), Some(3)), Some(2)));
        assert!(!check_winner(ms(Some(5), Some(5)), Some(1)));
        assert!(check_winner(ms(Some(10), Some(3)), Some(1)));
        assert!(check_winner(ms(Some(3), Some(10)), Some(2)));
        assert!(check_winner(ms(Some(6), Some(3)), None));
        assert!(check_winner(ms(Some(3), None), Some(2)));
        assert!(check_winner(None, Some(1)));
    }

    #[test]
    fn parse_duration_overflow_is_none() {
        assert_eq!(parse_duration("99999999999999999h"), None);
        assert_eq!(parse_duration("9223372036854775807"), None);
        assert_eq!(parse_duration("1h30m"), Some(5400));
        assert_eq!(parse_duration("90"), Some(5400));
    }

    #[test]
    fn started_at_normalization_for_create() {
        use crate::competitions::normalize_timestamp;
        assert_eq!(normalize_timestamp("2026-12-01").as_deref(), Some("2026-12-01 00:00:00"));
        assert_eq!(normalize_timestamp("2026-12-01 18:30:00").as_deref(), Some("2026-12-01 18:30:00"));
        assert_eq!(normalize_timestamp("garbage"), None);
    }

    #[actix_web::test]
    async fn create_session_rejects_player_on_both_teams() {
        // Point connect() at a throwaway file in case validation is skipped.
        let tmp = std::env::temp_dir().join(format!("tftimer_test_create_dup_{}.db", std::process::id()));
        // SAFETY: no other test reads or writes TFTIMER_DB.
        unsafe { std::env::set_var("TFTIMER_DB", &tmp) };
        let body = CreateSession {
            team1: s(&["Alice"]),
            team2: s(&["alice"]),
            duration: None,
            started_at: None,
            tournament_id: None,
        };
        let req = actix_web::test::TestRequest::default().to_http_request();
        let resp = create_session(web::Json(body)).await.respond_to(&req);
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn session_view_includes_lineup() {
        let sess = Session {
            id: 1,
            started_at: "2026-11-30 10:00:00".into(),
            duration_s: None,
            team1: vec![p(1, "A"), p(2, "B")],
            team2: vec![p(3, "C"), p(4, "D")],
            lineup_team1: vec![p(1, "A"), p(3, "C")],
            lineup_team2: vec![p(2, "B"), p(4, "D")],
            match_count: 7,
            tournament_id: None,
            tournament_name: None,
        };
        let v = serde_json::to_value(session_view(&sess)).unwrap();
        assert_eq!(v["team1"][1]["name"], "B");
        assert_eq!(v["lineup"]["team1"][1]["name"], "C");
        assert_eq!(v["lineup"]["team2"][0]["name"], "B");
        assert_eq!(v["match_count"], 7);
    }
}

#[cfg(test)]
mod test_stats_sort {
    use super::*;
    use crate::models::PlayerStat;
    use std::collections::HashMap;

    fn player(id: i64, name: &str) -> PlayerStat {
        PlayerStat {
            player: Player { id, name: name.into() },
            sessions: 1,
            total_s: 60,
            matches: 1,
            wins: 0,
            losses: 0,
            draws: 0,
            score_for: 0,
            score_against: 0,
        }
    }

    fn team(id: i64, name: &str, elo: f64) -> TeamStat {
        TeamStat {
            team_id: id,
            team_name: name.into(),
            matches: 1,
            wins: 0,
            losses: 0,
            draws: 0,
            win_pct: 0.0,
            total_score_for: 0,
            total_score_against: 0,
            score_diff: 0,
            elo_rating: elo,
        }
    }

    #[test]
    fn goal_ratio_divides_for_by_against() {
        assert_eq!(goal_ratio(60, 48), Some(1.25));
        assert_eq!(goal_ratio(5, 0), None);
        assert_eq!(goal_ratio(0, 0), None);
        assert_eq!(goal_ratio(0, 7), Some(0.0));
    }

    fn player_input() -> (Vec<PlayerStat>, HashMap<i64, f64>) {
        let stats = vec![player(1, "A"), player(2, "B"), player(3, "C")];
        let ratings = HashMap::from([(1, 1100.0), (2, 1300.0)]);
        (stats, ratings)
    }

    fn names(stats: &[PlayerStat]) -> Vec<&str> {
        stats.iter().map(|s| s.player.name.as_str()).collect()
    }

    #[test]
    fn player_default_sort_is_elo() {
        let (mut stats, ratings) = player_input();
        sort_player_stats(&mut stats, None, &ratings);
        assert_eq!(names(&stats), ["B", "A", "C"]);
    }

    #[test]
    fn player_wins_sort_keeps_order() {
        let (mut stats, ratings) = player_input();
        sort_player_stats(&mut stats, Some("wins"), &ratings);
        assert_eq!(names(&stats), ["A", "B", "C"]);
    }

    #[test]
    fn team_default_sort_keeps_win_pct_order() {
        let tnames = |v: &[TeamStat]| v.iter().map(|t| t.team_name.clone()).collect::<Vec<_>>();
        // Default keeps the SQL order (win %); elo must be asked for.
        let mut stats = vec![team(1, "X", 1150.0), team(2, "Y", 1250.0)];
        sort_team_stats(&mut stats, None);
        assert_eq!(tnames(&stats), ["X", "Y"]);
        let mut stats = vec![team(1, "X", 1150.0), team(2, "Y", 1250.0)];
        sort_team_stats(&mut stats, Some("elo"));
        assert_eq!(tnames(&stats), ["Y", "X"]);
    }
}

#[cfg(test)]
mod test_version {
    use super::*;

    #[actix_web::test]
    async fn version_reports_the_crate_version() {
        let req = actix_web::test::TestRequest::default().to_http_request();
        let resp = version().await.respond_to(&req);
        assert_eq!(resp.status(), actix_web::http::StatusCode::OK);
        let body = actix_web::body::to_bytes(resp.into_body()).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn openapi_version_is_the_crate_version() {
        assert_eq!(ApiDoc::openapi().info.version, env!("CARGO_PKG_VERSION"));
    }
}
