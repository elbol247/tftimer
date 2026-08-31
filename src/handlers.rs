use crate::models::*;
use actix_web::{web, HttpResponse, Responder};
use chrono::{Local, NaiveDateTime, TimeZone};
use rusqlite::Connection;
use serde::Deserialize;

const DB_PATH: &str = "tftimer.db";

fn connect() -> Connection {
    crate::db::open(DB_PATH).expect("open database")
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

fn fmt_duration(secs: i64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}h{m:02}m")
    } else if m > 0 {
        format!("{m}m{s:02}s")
    } else {
        format!("{s}s")
    }
}

fn fmt_duration_opt(secs: Option<i64>) -> String {
    match secs {
        Some(s) => fmt_duration(s),
        None => "Ongoing".to_string(),
    }
}

fn session_view(s: &Session) -> serde_json::Value {
    serde_json::json!({
        "id": s.id,
        "started_at": s.started_at,
        "duration_s": s.duration_s,
        "duration": fmt_duration_opt(s.duration_s),
        "team1": s.team1.iter().map(player_view).collect::<Vec<_>>(),
        "team2": s.team2.iter().map(player_view).collect::<Vec<_>>(),
    })
}

// ---------------------------------------------------------------------------
// Request / response DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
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

#[derive(Debug, Deserialize)]
pub struct UpdateSession {
    /// Optional duration string to set, e.g. "70m", "1h30m", or "90" (minutes).
    /// If omitted or empty, the duration is auto-computed as `now - started_at`,
    /// floored to whole minutes.
    #[serde(default)]
    pub duration: Option<String>,
}

#[derive(Debug, Deserialize)]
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

#[derive(Debug, Default, Deserialize, serde::Serialize)]
#[serde(default)]
pub struct MatchScore {
    pub team1: Option<i64>,
    pub team2: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct StatsQuery {
    #[serde(default)]
    pub player: Option<String>,
    #[serde(default)]
    pub range: Option<String>,
    #[serde(default)]
    pub by: Option<String>,
}

// ---------------------------------------------------------------------------
// JSON view helpers
// ---------------------------------------------------------------------------

fn player_view(p: &Player) -> serde_json::Value {
    serde_json::json!({ "id": p.id, "name": p.name })
}

fn match_view(m: &Match) -> serde_json::Value {
    let score = match (m.team1_score, m.team2_score) {
        (Some(a), Some(b)) => serde_json::json!({ "team1": a, "team2": b }),
        _ => serde_json::Value::Null,
    };
    serde_json::json!({
        "id": m.id,
        "session_id": m.session_id,
        "team1": m.team1.iter().map(player_view).collect::<Vec<_>>(),
        "team2": m.team2.iter().map(player_view).collect::<Vec<_>>(),
        "score": score,
        "winner": m.winner,
    })
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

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
    eprintln!("DEBUG: dur = {:?}", dur);
    let mut conn = connect();
    let started = body
        .started_at
        .unwrap_or_else(|| Local::now().format("%Y-%m-%d %H:%M:%S").to_string());
    match insert_session(&mut conn, &started, dur, &body.team1, &body.team2) {
        Ok(id) => {
            eprintln!("DEBUG: create_session returning id={}, dur={:?}", id, dur);
            HttpResponse::Created().json(serde_json::json!({
                "id": id,
                "started_at": started,
                "duration_s": dur,
                "duration": fmt_duration_opt(dur),
                "team1": body.team1,
                "team2": body.team2,
            }))
        }
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to insert session: {e}")
        })),
    }
}

pub async fn update_session(
    path: web::Path<i64>,
    data: web::Json<UpdateSession>,
) -> impl Responder {
    let session_id = path.into_inner();
    let mut conn = connect();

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
        Ok(_) => HttpResponse::Ok().json(serde_json::json!({
            "id": session_id,
            "duration_s": Some(dur),
            "duration": fmt_duration_opt(Some(dur)),
        })),
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to update session: {e}")
        })),
    }
}

pub async fn list_sessions() -> impl Responder {
    let conn = connect();
    match models_list_sessions(&conn) {
        Ok(sessions) => HttpResponse::Ok().json(
            sessions
                .iter()
                .map(session_view)
                .collect::<Vec<_>>(),
        ),
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to list sessions: {e}")
        })),
    }
}

pub async fn get_session(path: web::Path<i64>) -> impl Responder {
    let id = path.into_inner();
    let conn = connect();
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
            HttpResponse::Ok().json(serde_json::json!({
                "session": session_view(&s),
                "matches": matches.iter().map(match_view).collect::<Vec<_>>(),
                "match_count": match_count,
                "avg_match_s": avg_match_s.round() as i64,
                "avg_match_time": fmt_duration(avg_match_s.round() as i64),
            }))
        }
        Ok(None) => HttpResponse::NotFound().json(serde_json::json!({
            "error": format!("Session #{id} not found.")
        })),
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to get session: {e}")
        })),
    }
}

pub async fn create_match(path: web::Path<i64>, data: web::Json<CreateMatch>) -> impl Responder {
    let session_id = path.into_inner();
    let body = data.into_inner();

    // teams are optional - if not specified, use session defaults

    let mut conn = connect();
    if !session_exists(&conn, session_id).unwrap_or(false) {
        return HttpResponse::NotFound().json(serde_json::json!({
            "error": format!("Session #{session_id} does not exist.")
        }));
    }

    let (t1s, t2s) = match &body.score {
        Some(s) => (s.team1, s.team2),
        None => (None, None),
    };

    match insert_match(&mut conn, session_id, &body.team1, &body.team2, t1s, t2s, body.winner) {
        Ok(id) => HttpResponse::Created().json(serde_json::json!({
            "id": id,
            "session_id": session_id,
            "team1": body.team1,
            "team2": body.team2,
            "score": body.score,
            "winner": body.winner,
        })),
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to insert match: {e}")
        })),
    }
}

pub async fn list_players() -> impl Responder {
    let conn = connect();
    match models_list_players(&conn) {
        Ok(players) => HttpResponse::Ok().json(players.iter().map(player_view).collect::<Vec<_>>()),
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to list players: {e}")
        })),
    }
}

pub async fn player_stats(query: web::Query<StatsQuery>) -> impl Responder {
    let range = resolve_range(query.range.as_deref().unwrap_or(""));
    let conn = connect();
    let mut stats = match player_full_stats(&conn, range.clone(), query.player.as_deref()) {
        Ok(s) => s,
        Err(e) => {
            return HttpResponse::InternalServerError().json(serde_json::json!({
                "error": format!("Failed to compute stats: {e}")
            }))
        }
    };

    let by = query.by.as_deref().unwrap_or("wins");
    if by == "time" {
        stats.sort_by(|a, b| {
            b.total_s
                .cmp(&a.total_s)
                .then_with(|| a.player.name.cmp(&b.player.name))
        });
    }

    let rows: Vec<serde_json::Value> = stats
        .into_iter()
        .filter(|s| s.total_s > 0 || s.matches > 0)
        .map(|s| {
            let decided = s.wins + s.losses;
            let winrate = if decided > 0 {
                format!("{:.0}", (s.wins as f64 / decided as f64) * 100.0)
            } else {
                "-".to_string()
            };
            serde_json::json!({
                "player": player_view(&s.player),
                "sessions": s.sessions,
                "total_s": s.total_s,
                "play_time": fmt_duration(s.total_s),
                "matches": s.matches,
                "wins": s.wins,
                "losses": s.losses,
                "draws": s.draws,
                "win_pct": winrate,
            })
        })
        .collect();

    let label = range
        .as_ref()
        .map(|(f, t)| format!("{f} .. {t}"))
        .unwrap_or_default();

    HttpResponse::Ok().json(serde_json::json!({
        "range": label,
        "count": rows.len(),
        "players": rows,
    }))
}

pub async fn global_stats(query: web::Query<StatsQuery>) -> impl Responder {
    let range = resolve_range(query.range.as_deref().unwrap_or(""));
    let conn = connect();
    match models_global_stats(&conn, range.clone()) {
        Ok(g) => {
            let label = range
                .as_ref()
                .map(|(f, t)| format!("{f} .. {t}"))
                .unwrap_or_default();
            HttpResponse::Ok().json(serde_json::json!({
                "range": label,
                "sessions": g.sessions,
                "matches": g.matches,
                "players": g.players,
                "total_play_s": g.total_play_s,
                "total_play_time": fmt_duration(g.total_play_s),
                "avg_session_s": g.avg_session_s.round() as i64,
                "avg_session_time": fmt_duration(g.avg_session_s.round() as i64),
                "avg_match_s": g.avg_match_s.round() as i64,
                "avg_match_time": fmt_duration(g.avg_match_s.round() as i64),
                "longest_session_s": g.longest_session_s,
                "longest_session_time": fmt_duration(g.longest_session_s),
            }))
        }
        Err(e) => HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to compute global stats: {e}")
        })),
    }
}

/// Hand-written OpenAPI 3.0 document describing the REST API.
pub async fn openapi_json() -> impl Responder {
    use serde_json::json;
    let spec = json!({
        "openapi": "3.0.3",
        "info": {
            "title": "tftimer API",
            "description": "Track time spent playing table football: sessions, matches, players and stats.",
            "version": "0.1.0"
        },
        "servers": [{ "url": "/" }],
        "paths": {
            "/sessions": {
                "post": {
                    "summary": "Create a session",
                    "description": "Record that a session started. Duration is optional; set it later with PATCH.",
                    "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/CreateSession" } } } },
                    "responses": {
                        "201": {
                            "description": "Created",
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "properties": {
                                            "id": { "type": "integer" },
                                            "started_at": { "type": "string" },
                                            "duration_s": { "type": "integer" },
                                            "duration": { "type": "string" },
                                            "team1": { "type": "array", "items": { "type": "string" } },
                                            "team2": { "type": "array", "items": { "type": "string" } }
                                        }
                                    }
                                }
                            }
                        },
                        "400": { "description": "Bad request (invalid input)" },
                        "500": { "description": "Internal server error" }
                    }
                },
                "get": {
                    "summary": "List sessions",
                    "responses": {
                        "200": {
                            "description": "List of sessions",
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "array",
                                        "items": { "$ref": "#/components/schemas/Session" }
                                    }
                                }
                            }
                        },
                        "500": { "description": "Internal server error" }
                    }
                }
            },
            "/sessions/{id}": {
                "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "integer", "format": "int64" } }],
                "get": {
                    "summary": "Show a session (with its matches)",
                    "responses": {
                        "200": {
                            "description": "Session",
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "properties": {
                                            "session": { "$ref": "#/components/schemas/Session" },
                                            "matches": {
                                                "type": "array",
                                                "items": { "$ref": "#/components/schemas/Match" }
                                            },
                                            "match_count": { "type": "integer", "description": "Number of matches in the session" },
                                            "avg_match_s": { "type": "integer", "description": "Average match length in seconds (session duration / match count)" },
                                            "avg_match_time": { "type": "string", "description": "Average match length, human-readable" }
                                        }
                                    }
                                }
                            }
                        },
                        "404": { "description": "Not found" },
                        "500": { "description": "Internal server error" }
                    }
                },
                "patch": {
                    "summary": "Set the session duration (when the session is done); auto-computed from started_at if omitted",
                    "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/UpdateSession" } } } },
                    "responses": {
                        "200": {
                            "description": "Updated",
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "properties": {
                                            "id": { "type": "integer" },
                                            "duration_s": { "type": "integer" },
                                            "duration": { "type": "string" }
                                        }
                                    }
                                }
                            }
                        },
                        "404": { "description": "Not found" },
                        "400": { "description": "Bad request (invalid duration)" },
                        "500": { "description": "Internal server error" }
                    }
                }
            },
            "/sessions/{id}/matches": {
                "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "integer", "format": "int64" } }],
                "post": {
                    "summary": "Add a match result to a session",
                    "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/CreateMatch" } } } },
                    "responses": {
                        "201": {
                            "description": "Created",
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "properties": {
                                            "id": { "type": "integer" },
                                            "session_id": { "type": "integer" },
                                            "team1": { "type": "array", "items": { "type": "string" } },
                                            "team2": { "type": "array", "items": { "type": "string" } },
                                            "score": { "$ref": "#/components/schemas/MatchScore" },
                                            "winner": { "type": "integer" }
                                        }
                                    }
                                }
                            }
                        },
                        "404": { "description": "Session not found" },
                        "500": { "description": "Internal server error" }
                    }
                }
            },
            "/players": {
                "get": {
                    "summary": "List players",
                    "responses": {
                        "200": {
                            "description": "List of players",
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "array",
                                        "items": { "$ref": "#/components/schemas/Player" }
                                    }
                                }
                            }
                        },
                        "500": { "description": "Internal server error" }
                    }
                }
            },
            "/stats": {
                "get": {
                    "summary": "Per-player leaderboard",
                    "parameters": [
                        { "name": "player", "in": "query", "required": false, "schema": { "type": "string" }, "description": "Filter by player name" },
                        { "name": "range", "in": "query", "required": false, "schema": { "type": "string", "example": "this-month" }, "description": "Date range filter (e.g., 'this-month', 'this-year', 'past-30', '2026-01-01..2026-03-31')" },
                        { "name": "by", "in": "query", "required": false, "schema": { "type": "string", "enum": ["wins", "time"], "default": "wins" }, "description": "Sort by: 'wins' or 'time'" }
                    ],
                    "responses": {
                        "200": {
                            "description": "Leaderboard",
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "properties": {
                                            "range": { "type": "string" },
                                            "count": { "type": "integer" },
                                            "players": {
                                                "type": "array",
                                                "items": {
                                                    "type": "object",
                                                    "properties": {
                                                        "player": { "$ref": "#/components/schemas/Player" },
                                                        "sessions": { "type": "integer" },
                                                        "total_s": { "type": "integer" },
                                                        "play_time": { "type": "string" },
                                                        "matches": { "type": "integer" },
                                                        "wins": { "type": "integer" },
                                                        "losses": { "type": "integer" },
                                                        "draws": { "type": "integer" },
                                                        "win_pct": { "type": "string" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        },
                        "500": { "description": "Internal server error" }
                    }
                }
            },
            "/stats/global": {
                "get": {
                    "summary": "Overall aggregate stats",
                    "parameters": [
                        { "name": "range", "in": "query", "required": false, "schema": { "type": "string", "example": "this-month" }, "description": "Date range filter" }
                    ],
                    "responses": {
                        "200": {
                            "description": "Global stats",
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "properties": {
                                            "range": { "type": "string" },
                                            "sessions": { "type": "integer" },
                                            "matches": { "type": "integer" },
                                            "players": { "type": "integer" },
                                            "total_play_s": { "type": "integer" },
                                            "total_play_time": { "type": "string" },
                                            "avg_session_s": { "type": "integer" },
                                            "avg_session_time": { "type": "string" },
                                            "avg_match_s": { "type": "integer" },
                                            "avg_match_time": { "type": "string" },
                                            "longest_session_s": { "type": "integer" },
                                            "longest_session_time": { "type": "string" }
                                        }
                                    }
                                }
                            }
                        },
                        "500": { "description": "Internal server error" }
                    }
                }
            }
        },
        "components": {
            "schemas": {
                "CreateSession": {
                    "type": "object",
                    "required": ["team1", "team2"],
                    "properties": {
                        "team1": { "type": "array", "items": { "type": "string" }, "description": "Team 1 player names (at least one)" },
                        "team2": { "type": "array", "items": { "type": "string" }, "description": "Team 2 player names (at least one)" },
                        "duration": { "type": "string", "description": "e.g. '45m', '1h30m', '90' (minutes). Optional." },
                        "started_at": { "type": "string", "description": "'YYYY-MM-DD HH:MM:SS'. Optional, defaults to now." }
                    }
                },
                "UpdateSession": {
                    "type": "object",
                    "properties": { "duration": { "type": "string", "description": "Optional duration, e.g. '70m', '1h30m', '90' (minutes). If omitted or empty, the server computes now - started_at, floored to whole minutes." } }
                },
                "CreateMatch": {
                    "type": "object",
                    "required": [],
                    "properties": {
                        "team1": { "type": "array", "items": { "type": "string" }, "description": "Team 1 player names. If empty, uses session defaults." },
                        "team2": { "type": "array", "items": { "type": "string" }, "description": "Team 2 player names. If empty, uses session defaults." },
                        "score": { "$ref": "#/components/schemas/MatchScore", "description": "Optional score, e.g. { \"team1\": 5, \"team2\": 3 }." },
                        "winner": { "type": "integer", "enum": [1, 2], "description": "Winning team: 1, 2, or omitted for a draw/unknown." }
                    }
                },
                "MatchScore": {
                    "type": "object",
                    "properties": {
                        "team1": { "type": "integer" },
                        "team2": { "type": "integer" }
                    }
                },
                "Player": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "integer" },
                        "name": { "type": "string" }
                    }
                },
                "Session": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "integer" },
                        "started_at": { "type": "string" },
                        "duration_s": { "type": "integer" },
                        "duration": { "type": "string" },
                        "team1": { "type": "array", "items": { "$ref": "#/components/schemas/Player" } },
                        "team2": { "type": "array", "items": { "$ref": "#/components/schemas/Player" } }
                    }
                },
                "Match": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "integer" },
                        "session_id": { "type": "integer" },
                        "team1": { "type": "array", "items": { "$ref": "#/components/schemas/Player" } },
                        "team2": { "type": "array", "items": { "$ref": "#/components/schemas/Player" } },
                        "score": { "$ref": "#/components/schemas/MatchScore" },
                        "winner": { "type": "integer" }
                    }
                }
            }
        }
    });
    HttpResponse::Ok().content_type("application/json").body(spec.to_string())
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

