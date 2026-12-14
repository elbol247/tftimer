use super::*;
use super::matches::validate_lineup;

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
pub(crate) fn compute_elapsed_duration(conn: &Connection, session_id: i64) -> Result<i64, ApiError> {
    let session = get_session_model(conn, session_id)
        .ctx("Failed to load session")?
        .ok_or_else(|| ApiError::NotFound(format!("Session #{session_id} does not exist.")))?;

    let naive = NaiveDateTime::parse_from_str(&session.started_at, "%Y-%m-%d %H:%M:%S").map_err(|e| {
        ApiError::Internal(format!("Could not parse started_at '{}': {e}", session.started_at))
    })?;
    let started = Local.from_local_datetime(&naive).single().ok_or_else(|| {
        ApiError::Internal(format!("Ambiguous local time for started_at '{}'.", session.started_at))
    })?;

    let elapsed_secs = (Local::now() - started).num_seconds();
    if elapsed_secs <= 0 {
        return Err(ApiError::BadRequest(
            "Session has not started yet (started_at is in the future), so its duration cannot be computed.".into(),
        ));
    }

    // Floor to whole minutes and return as seconds (a multiple of 60).
    Ok((elapsed_secs / 60) * 60)
}


#[utoipa::path(
    post,
    path = "/sessions",
    security(("api_key" = [])),
    request_body = CreateSession,
    responses(
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 201, description = "Created", body = CreateSessionResponse),
        (status = 400, description = "Bad request (invalid input)", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn create_session(user: AuthUser, data: web::Json<CreateSession>) -> Result<HttpResponse, ApiError> {
    let body = data.into_inner();
    let (team1, team2, positions) = split_teams(&body.team1, &body.team2)?;
    // Same rules as a lineup: both teams non-empty, valid names, nobody twice.
    validate_lineup(&team1, &team2)?;
    let dur = match body.duration {
        Some(ref d) => Some(parse_duration(d).ok_or_else(invalid_duration)?),
        None => None,
    };
    let mut conn = connect()?;
    let tournament_name = match body.tournament_id {
        None => None,
        Some(tid) => {
            crate::competitions::check_tournament(&conn, tid, true)
                .map_err(|e| crate::competition_handlers::competition_error(e, "tournament", tid))?;
            super::events::guard_event_tournament(&conn, tid)?;
            crate::competitions::get(&conn, tid, &crate::competitions::now_string())
                .ok()
                .flatten()
                .map(|c| c.name)
        }
    };
    let started = match body.started_at {
        Some(ref raw) => crate::competitions::normalize_timestamp(raw).ok_or_else(|| {
            ApiError::BadRequest(format!(
                "Invalid started_at '{raw}': use YYYY-MM-DD or YYYY-MM-DD HH:MM:SS"
            ))
        })?,
        None => Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
    };
    let id = crate::models::insert_session_with_positions(&mut conn, &started, dur, &team1, &team2, body.tournament_id, &positions)
        .ctx("Failed to insert session")?;
    crate::models::set_session_creator(&conn, id, user.id).ctx("Failed to record session creator")?;
    Ok(HttpResponse::Created().json(CreateSessionResponse {
        id,
        started_at: started,
        duration_s: dur,
        duration: fmt_duration(dur),
        team1: team1.iter().map(|n| n.trim().to_string()).collect(),
        team2: team2.iter().map(|n| n.trim().to_string()).collect(),
        tournament_id: body.tournament_id,
        tournament_name,
    }))
}

fn invalid_duration() -> ApiError {
    ApiError::BadRequest("Invalid duration. Examples: '45m', '1h30m', '90' (minutes).".into())
}

#[utoipa::path(
    patch,
    path = "/sessions/{id}",
    security(("api_key" = [])),
    params(("id" = i64, Path, description = "Session id")),
    request_body = UpdateSession,
    responses(
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 200, description = "Updated", body = UpdateSessionResponse),
        (status = 400, description = "Bad request (invalid duration)", body = ErrorResponse),
        (status = 404, description = "Not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn update_session(
    _user: AuthUser,
    path: web::Path<i64>,
    data: web::Json<UpdateSession>,
) -> Result<HttpResponse, ApiError> {
    let session_id = path.into_inner();
    let mut conn = connect()?;

    if !crate::db::session_exists(&conn, session_id).ctx("Failed to look up session")? {
        return Err(ApiError::NotFound(format!("Session #{session_id} does not exist.")));
    }
    super::events::guard_event_session(&conn, session_id)?;

    // Explicit duration wins; if omitted/empty, fall back to now - started_at.
    let dur = match data
        .duration
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(d) => parse_duration(d).ok_or_else(invalid_duration)?,
        None => compute_elapsed_duration(&conn, session_id)?,
    };

    crate::models::update_session_duration(&mut conn, session_id, dur).ctx("Failed to update session")?;
    Ok(HttpResponse::Ok().json(UpdateSessionResponse {
        id: session_id,
        duration_s: dur,
        duration: fmt_duration(Some(dur)),
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetStartedAt {
    /// New start time: `YYYY-MM-DD HH:MM:SS` or `YYYY-MM-DD` (local time).
    pub started_at: String,
}

#[utoipa::path(
    put,
    path = "/sessions/{id}/started_at",
    security(("api_key" = [])),
    params(("id" = i64, Path, description = "Session id")),
    request_body = SetStartedAt,
    responses(
        (status = 200, description = "Session with its new start time", body = SessionView),
        (status = 400, description = "Invalid or future timestamp", body = ErrorResponse),
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 403, description = "Admin key required", body = ErrorResponse),
        (status = 404, description = "Not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
/// Admin only. Change when a session started. The start decides which
/// season the session counts towards (seasons are admin-controlled, like
/// tournament tagging); global Elo follows match order, so it doesn't change.
pub async fn set_session_started_at(
    user: AuthUser,
    path: web::Path<i64>,
    data: web::Json<SetStartedAt>,
) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let id = path.into_inner();
    let raw = data.into_inner().started_at;
    let started = crate::competitions::normalize_timestamp(&raw).ok_or_else(|| {
        ApiError::BadRequest(format!("Invalid started_at '{raw}': use YYYY-MM-DD or YYYY-MM-DD HH:MM:SS"))
    })?;
    if started > Local::now().format("%Y-%m-%d %H:%M:%S").to_string() {
        return Err(ApiError::BadRequest("A session can't start in the future.".into()));
    }
    let conn = connect()?;
    if !crate::db::session_exists(&conn, id).ctx("Failed to look up session")? {
        return Err(ApiError::NotFound(format!("Session #{id} does not exist.")));
    }
    super::events::guard_event_session(&conn, id)?;
    crate::models::set_session_started_at(&conn, id, &started).ctx("Failed to update session")?;
    let sess = crate::models::get_session(&conn, id)
        .ctx("Start time saved but session could not be reloaded")?
        .ok_or_else(|| ApiError::NotFound(format!("Session #{id} does not exist.")))?;
    Ok(HttpResponse::Ok().json(session_view(&sess)))
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct DeleteSessionQuery {
    /// Also delete the session's matches (Elo is recalculated). Without it, a
    /// session with matches is refused.
    #[serde(default)]
    pub with_matches: bool,
}

#[utoipa::path(
    delete,
    path = "/sessions/{id}",
    security(("api_key" = [])),
    params(("id" = i64, Path, description = "Session id"), DeleteSessionQuery),
    responses(
        (status = 200, description = "Deleted; `deleted_matches` says how many matches went with it", body = serde_json::Value),
        (status = 400, description = "Session has matches and with_matches was not set", body = ErrorResponse),
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 403, description = "Admin key required", body = ErrorResponse),
        (status = 404, description = "Not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
/// Admin only. Deletes a session with its roster and lineup. A session with
/// matches needs `?with_matches=true`; its matches are then deleted too and
/// Elo is recalculated, all in one transaction.
pub async fn delete_session(
    user: AuthUser,
    path: web::Path<i64>,
    query: web::Query<DeleteSessionQuery>,
) -> Result<HttpResponse, ApiError> {
    use crate::models::DeleteSession;
    user.require_admin()?;
    let id = path.into_inner();
    let mut conn = connect()?;
    super::events::guard_event_session(&conn, id)?;
    let outcome = super::matches::write_and_rerate(&mut conn, |tx| {
        crate::models::delete_session(tx, id, query.with_matches)
    })
    .ctx("Failed to delete session")?;
    match outcome {
        DeleteSession::Deleted(n) => {
            Ok(HttpResponse::Ok().json(serde_json::json!({ "success": true, "deleted_matches": n })))
        }
        DeleteSession::NotFound => Err(ApiError::NotFound(format!("Session #{id} does not exist."))),
        DeleteSession::HasMatches(n) => Err(ApiError::BadRequest(format!(
            "Session #{id} has {n} match{} recorded. Confirm deleting them too (with_matches=true).",
            if n == 1 { "" } else { "es" }
        ))),
    }
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ListSessionsQuery {
    /// Page size (1-500). Omit for all sessions.
    pub limit: Option<i64>,
    /// Sessions to skip (newest first). Default 0.
    pub offset: Option<i64>,
    /// Only sessions this player took part in.
    pub player_id: Option<i64>,
}

#[utoipa::path(
    get,
    path = "/sessions",
    params(ListSessionsQuery),
    responses(
        (status = 200, description = "Sessions, newest first. The `X-Total-Count` header holds the number matching the filter, ignoring limit/offset.", body = [SessionView]),
        (status = 400, description = "Bad limit or offset", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn list_sessions(query: web::Query<ListSessionsQuery>) -> Result<HttpResponse, ApiError> {
    let q = query.into_inner();
    if q.limit.is_some_and(|l| !(1..=500).contains(&l)) {
        return Err(ApiError::BadRequest("limit must be between 1 and 500.".into()));
    }
    if q.offset.is_some_and(|o| o < 0) {
        return Err(ApiError::BadRequest("offset cannot be negative.".into()));
    }
    let filter = crate::models::SessionFilter { player_id: q.player_id, limit: q.limit, offset: q.offset.unwrap_or(0) };
    let (sessions, total) = blocking(move || {
        let conn = connect()?;
        let (sessions, total) = crate::models::list_sessions_page(&conn, &filter).ctx("Failed to list sessions")?;
        Ok((sessions.iter().map(session_view).collect::<Vec<SessionView>>(), total))
    })
    .await?;
    Ok(HttpResponse::Ok().insert_header(("X-Total-Count", total.to_string())).json(sessions))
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
pub async fn get_session(path: web::Path<i64>) -> Result<HttpResponse, ApiError> {
    let id = path.into_inner();
    let detail = blocking(move || session_detail(id)).await?;
    Ok(HttpResponse::Ok().json(detail))
}

fn session_detail(id: i64) -> Result<SessionDetail, ApiError> {
    let conn = connect()?;
    let s = get_session_model(&conn, id)
        .ctx("Failed to get session")?
        .ok_or_else(|| ApiError::NotFound(format!("Session #{id} not found.")))?;
    let matches = get_matches_for_session(&conn, id).ctx("Failed to load matches")?;
    let match_count = matches.len() as i64;
    let win_probs = crate::elo::session_win_probabilities(&conn, id).ctx("Failed to compute win probabilities")?;
    // Average match length is derived from the session duration
    // divided by the number of matches (individual matches don't
    // store their own duration).
    let avg_match_s = match (s.duration_s, match_count) {
        (Some(dur), n) if n > 0 => dur as f64 / n as f64,
        _ => 0.0,
    };
    Ok(SessionDetail {
        session: session_view(&s),
        matches: matches.iter().map(|m| match_view(m, win_probs.get(&m.id).copied())).collect(),
        match_count,
        avg_match_s: avg_match_s.round() as i64,
        avg_match_time: fmt_duration(Some(avg_match_s.round() as i64)),
        elo_season: crate::elo::session_elo_season(&conn, id)
            .ctx("Failed to look up the session's season")?
            .map(|c| c.name),
    })
}


#[utoipa::path(
    put,
    path = "/sessions/{id}/lineup",
    security(("api_key" = [])),
    params(("id" = i64, Path, description = "Session id")),
    request_body = SetLineup,
    responses(
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 200, description = "Session with its new lineup", body = SessionView),
        (status = 400, description = "Bad request (invalid input)", body = ErrorResponse),
        (status = 404, description = "Session not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn set_session_lineup(_user: AuthUser, path: web::Path<i64>, data: web::Json<SetLineup>) -> Result<HttpResponse, ApiError> {
    let session_id = path.into_inner();
    let body = data.into_inner();
    let (team1, team2, mut positions) = split_teams(&body.team1, &body.team2)?;
    validate_lineup(&team1, &team2)?;
    let mut conn = connect()?;
    if !crate::db::session_exists(&conn, session_id).ctx("Failed to look up session")? {
        return Err(ApiError::NotFound(format!("Session #{session_id} does not exist.")));
    }
    super::events::guard_event_session(&conn, session_id)?;
    // Plain names for an unchanged side keep that side's positions.
    let lineup = crate::lineup::get_lineup(&conn, session_id).ctx("Failed to load lineup")?;
    let lineup_positions = crate::lineup::lineup_positions(&conn, session_id).ctx("Failed to load lineup")?;
    crate::play_position::keep_unchanged_side(&team1, &mut positions, &lineup.0, &lineup_positions);
    crate::play_position::keep_unchanged_side(&team2, &mut positions, &lineup.1, &lineup_positions);
    // No Elo impact: the lineup is only the default for future matches.
    conn.transaction()
        .and_then(|tx| {
            crate::lineup::set_lineup_with_positions(&tx, session_id, &team1, &team2, &positions)?;
            tx.commit()
        })
        .ctx("Failed to save lineup")?;
    let sess = crate::models::get_session(&conn, session_id)
        .ctx("Lineup saved but session could not be reloaded")?
        .ok_or_else(|| ApiError::NotFound(format!("Session #{session_id} does not exist.")))?;
    Ok(HttpResponse::Ok().json(session_view(&sess)))
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::insert_session;
    use actix_web::http::StatusCode;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn p(id: i64, name: &str) -> Player {
        Player { id, name: name.into() }
    }

    #[test]
    fn set_lineup_requires_both_fields() {
        assert!(serde_json::from_str::<SetLineup>(r#"{"team1":["A"]}"#).is_err());
        assert!(serde_json::from_str::<SetLineup>(r#"{"team1":["A"],"team2":["B"]}"#).is_ok());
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
        let (_guard, tmp) = crate::db::test_env_db("create_dup");
        let body = CreateSession {
            team1: vec!["Alice".into()],
            team2: vec!["alice".into()],
            duration: None,
            started_at: None,
            tournament_id: None,
        };
        let req = actix_web::test::TestRequest::default().to_http_request();
        let user = AuthUser { id: 1, name: "t".into(), role: crate::auth::Role::User, event_id: None };
        let resp = create_session(user, web::Json(body)).await.respond_to(&req);
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn delete_empty_session_removes_session_roster_and_lineup() {
        use crate::models::{delete_session, DeleteSession};
        let (path, mut conn) = crate::db::open_temp("delete_empty_session");
        let sid = insert_session(&mut conn, "2026-12-01 18:00:00", None, &s(&["A", "B"]), &s(&["C", "D"]), None).unwrap();
        assert_eq!(delete_session(&conn, sid, false).unwrap(), DeleteSession::Deleted(0));
        assert!(!crate::db::session_exists(&conn, sid).unwrap());
        for table in ["session_players", "session_lineup"] {
            let n: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM {table} WHERE session_id = ?1"), [sid], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 0, "{table} rows left behind");
        }
        // Players themselves are kept.
        let players: i64 = conn.query_row("SELECT COUNT(*) FROM players", [], |r| r.get(0)).unwrap();
        assert_eq!(players, 4);
        assert_eq!(delete_session(&conn, sid, false).unwrap(), DeleteSession::NotFound);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn delete_session_with_matches_needs_opt_in_and_rerates() {
        use crate::models::{delete_session, insert_match, DeleteSession};
        let (path, mut conn) = crate::db::open_temp("delete_session_with_matches");
        let sid = insert_session(&mut conn, "2026-12-01 18:00:00", None, &s(&["A"]), &s(&["B"]), None).unwrap();
        let tx = conn.transaction().unwrap();
        insert_match(&tx, sid, &[], &[], Some(10), Some(3), Some(1)).unwrap();
        crate::elo::recalculate_in(&tx).unwrap();
        tx.commit().unwrap();
        assert_eq!(delete_session(&conn, sid, false).unwrap(), DeleteSession::HasMatches(1));
        assert!(crate::db::session_exists(&conn, sid).unwrap());

        // A second session whose ratings must change once the first is gone.
        let sid2 = insert_session(&mut conn, "2026-12-02 18:00:00", None, &s(&["A"]), &s(&["B"]), None).unwrap();
        let tx = conn.transaction().unwrap();
        let m2 = insert_match(&tx, sid2, &[], &[], Some(10), Some(3), Some(1)).unwrap();
        crate::elo::recalculate_in(&tx).unwrap();
        tx.commit().unwrap();
        let rating_a = |conn: &Connection| -> f64 {
            conn.query_row(
                "SELECT r.rating FROM match_ratings r JOIN players p ON p.id = r.player_id WHERE r.match_id = ?1 AND p.name = 'A'",
                [m2], |r| r.get(0)).unwrap()
        };
        let before = rating_a(&conn);

        let tx = conn.transaction().unwrap();
        assert_eq!(delete_session(&tx, sid, true).unwrap(), DeleteSession::Deleted(1));
        crate::elo::recalculate_in(&tx).unwrap();
        tx.commit().unwrap();
        assert!(!crate::db::session_exists(&conn, sid).unwrap());
        let left: i64 = conn.query_row("SELECT COUNT(*) FROM matches WHERE session_id = ?1", [sid], |r| r.get(0)).unwrap();
        assert_eq!(left, 0);
        assert!(rating_a(&conn) < before, "A's second win now starts from 1000, so it ends lower");
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn delete_session_requires_admin() {
        let (_guard, tmp) = crate::db::test_env_db("delete_session_admin");
        let sid = {
            let mut conn = crate::db::open(tmp.to_str().unwrap()).unwrap();
            insert_session(&mut conn, "2026-12-01 18:00:00", None, &s(&["A"]), &s(&["B"]), None).unwrap()
        };
        let req = actix_web::test::TestRequest::default().to_http_request();
        let user = AuthUser { id: 1, name: "u".into(), role: crate::auth::Role::User, event_id: None };
        let q = || web::Query(DeleteSessionQuery { with_matches: false });
        let resp = delete_session(user, web::Path::from(sid), q()).await.respond_to(&req);
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        let admin = AuthUser { id: 2, name: "a".into(), role: crate::auth::Role::Admin, event_id: None };
        let resp = delete_session(admin.clone(), web::Path::from(sid), q()).await.respond_to(&req);
        assert_eq!(resp.status(), StatusCode::OK);
        let resp = delete_session(admin, web::Path::from(sid), q()).await.respond_to(&req);
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        let _ = std::fs::remove_file(&tmp);
    }

    #[actix_web::test]
    async fn set_started_at_is_admin_only_and_checks_format_and_future() {
        let (_guard, tmp) = crate::db::test_env_db("set_started_at");
        let sid = {
            let mut conn = crate::db::open(tmp.to_str().unwrap()).unwrap();
            let sid = insert_session(&mut conn, "2026-12-01 18:00:00", None, &s(&["A"]), &s(&["B"]), None).unwrap();
            conn.execute("INSERT INTO api_keys (id, name, role, key_hash, created_at) VALUES (7, 'k', 'user', 'h', '2026-01-01')", []).unwrap();
            crate::models::set_session_creator(&conn, sid, 7).unwrap();
            sid
        };
        let req = actix_web::test::TestRequest::default().to_http_request();
        let call = |id: i64, role, ts: &str| {
            let user = AuthUser { id, name: "u".into(), role, event_id: None };
            set_session_started_at(user, web::Path::from(sid), web::Json(SetStartedAt { started_at: ts.into() }))
        };
        use crate::auth::Role;
        // Not even the session's creator (key 7) may move it between seasons.
        assert_eq!(call(7, Role::User, "2026-11-30 17:00:00").await.respond_to(&req).status(), StatusCode::FORBIDDEN);
        assert_eq!(call(1, Role::Admin, "yesterday").await.respond_to(&req).status(), StatusCode::BAD_REQUEST);
        assert_eq!(call(1, Role::Admin, "2999-01-01").await.respond_to(&req).status(), StatusCode::BAD_REQUEST);
        assert_eq!(call(1, Role::Admin, "2026-11-29").await.respond_to(&req).status(), StatusCode::OK);
        let conn = crate::db::open(tmp.to_str().unwrap()).unwrap();
        assert_eq!(crate::models::get_session(&conn, sid).unwrap().unwrap().started_at, "2026-11-29 00:00:00");
        drop(conn);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn list_sessions_page_filters_and_pages() {
        use crate::models::{list_sessions_page, SessionFilter};
        let (path, mut conn) = crate::db::open_temp("list_sessions_page");
        for (i, (t1, t2)) in [(["A"], ["B"]), (["C"], ["D"]), (["A"], ["C"]), (["B"], ["D"])].iter().enumerate() {
            insert_session(&mut conn, &format!("2026-12-0{} 18:00:00", i + 1), None, &s(t1), &s(t2), None).unwrap();
        }
        let ids = |f: SessionFilter| {
            let (v, total) = list_sessions_page(&conn, &f).unwrap();
            (v.iter().map(|x| x.id).collect::<Vec<_>>(), total)
        };
        assert_eq!(ids(SessionFilter::default()), (vec![4, 3, 2, 1], 4));
        assert_eq!(ids(SessionFilter { limit: Some(2), offset: 1, ..Default::default() }), (vec![3, 2], 4));
        let a = crate::models::find_player_by_name(&conn, "A").unwrap().unwrap().id;
        assert_eq!(ids(SessionFilter { player_id: Some(a), ..Default::default() }), (vec![3, 1], 2));
        assert_eq!(ids(SessionFilter { player_id: Some(a), limit: Some(1), offset: 0 }), (vec![3], 2));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn session_view_includes_lineup() {
        let sess = Session {
            id: 1,
            started_at: "2026-11-30 10:00:00".into(),
            duration_s: None,
            team1: vec![p(1, "A"), p(2, "B")],
            team2: vec![p(3, "C"), p(4, "D")],
            positions: Default::default(),
            lineup_team1: vec![p(1, "A"), p(3, "C")],
            lineup_team2: vec![p(2, "B"), p(4, "D")],
            lineup_positions: Default::default(),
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
