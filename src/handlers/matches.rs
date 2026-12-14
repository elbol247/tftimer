use super::*;

#[utoipa::path(
    post,
    path = "/sessions/{id}/matches",
    security(("api_key" = [])),
    params(("id" = i64, Path, description = "Session id")),
    request_body = CreateMatch,
    responses(
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 201, description = "Created", body = CreateMatchResponse),
        (status = 404, description = "Session not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn create_match(
    user: AuthUser,
    path: web::Path<i64>,
    data: web::Json<CreateMatch>,
) -> Result<HttpResponse, ApiError> {
    let session_id = path.into_inner();
    let body = data.into_inner();
    let (team1, team2, positions) = split_teams(&body.team1, &body.team2)?;

    // Teams are optional - if not specified, the session defaults are used.
    validate_match_input(&team1, &team2, &body.score, body.winner)?;

    let (score, winner) = (body.score.clone(), body.winner);
    let (id, team1, team2) = blocking(move || {
        let mut conn = connect()?;

        if !crate::db::session_exists(&conn, session_id).ctx("Failed to look up session")? {
            return Err(ApiError::NotFound(format!("Session #{session_id} does not exist.")));
        }

        super::events::guard_event_session(&conn, session_id)?;

        // A side left out comes from the current lineup; refuse if that would
        // leave a team with nobody on it.
        let lineup = crate::lineup::get_lineup(&conn, session_id).ctx("Failed to load lineup")?;
        if crate::lineup::resolve_teams(&lineup, &team1, &team2).is_none() {
            return Err(ApiError::BadRequest(
                "A team would have no players. Send both teams, or fix the session's lineup.".into(),
            ));
        }

        let (t1s, t2s) = match &body.score {
            Some(s) => (s.team1, s.team2),
            None => (None, None),
        };

        let id = write_and_rerate(&mut conn, |tx| {
            let id = crate::models::insert_match_with_positions(
                tx, session_id, &team1, &team2, t1s, t2s, body.winner, &positions,
            )?;
            crate::models::set_match_entry(tx, id, user.id, user.is_admin())?;
            Ok::<_, rusqlite::Error>(id)
        })
        .ctx("Failed to create match")?;
        Ok((id, team1, team2))
    })
    .await?;
    Ok(HttpResponse::Created().json(CreateMatchResponse {
        id,
        session_id,
        team1,
        team2,
        score,
        winner,
    }))
}

// ---------------------------------------------------------------------------
// Match write helpers
// ---------------------------------------------------------------------------

/// Run a match write and the full Elo recalculation in ONE transaction, so a
/// match is never saved without its ratings (or vice versa), and a failure
/// leaves the database exactly as it was.
///
/// The transaction takes the write lock before `write` runs, so checks made
/// inside `write` (e.g. "is the event still open?") cannot be overtaken by
/// another writer. `write` may fail with any error a database error converts
/// into; a failure rolls everything back.
pub(crate) fn write_and_rerate<T, E: From<rusqlite::Error>>(
    conn: &mut Connection,
    write: impl FnOnce(&Connection) -> Result<T, E>,
) -> Result<T, E> {
    // Immediate: take the write lock up front so concurrent writers wait on
    // busy_timeout instead of failing with SQLITE_BUSY mid-transaction.
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let out = write(&tx)?;
    crate::elo::recalculate_in(&tx)?;
    tx.commit()?;
    Ok(out)
}

/// 404 unless `match_id` exists AND belongs to `session_id`.
fn check_match_in_session(conn: &Connection, session_id: i64, match_id: i64) -> Result<(), ApiError> {
    match crate::models::match_session_id(conn, match_id).ctx("Failed to look up match")? {
        Some(s) if s == session_id => Ok(()),
        _ => Err(ApiError::NotFound(format!(
            "Match #{match_id} does not exist in session #{session_id}."
        ))),
    }
}

/// 403 unless the user is an admin or entered the match themselves.
fn require_can_modify(conn: &Connection, user: &AuthUser, match_id: i64) -> Result<(), ApiError> {
    let owner = crate::models::match_entered_by(conn, match_id).ctx("Failed to look up match")?;
    if user.can_modify(owner) {
        Ok(())
    } else {
        Err(ApiError::Forbidden("You can only change matches you entered.".into()))
    }
}

/// Validate a lineup: both teams non-empty, plus the match-team rules
/// (valid names, nobody on both sides or listed twice).
pub(super) fn validate_lineup(team1: &[String], team2: &[String]) -> Result<(), ApiError> {
    for (label, team) in [("team1", team1), ("team2", team2)] {
        if team.is_empty() {
            return Err(ApiError::BadRequest(format!("Provide at least one player in {label}.")));
        }
    }
    validate_match_input(team1, team2, &None, None)
}

/// Validate a create/update match request: player names, no player on both
/// teams (or listed twice), non-negative scores, and winner ∈ {1, 2}.
fn validate_match_input(
    team1: &[String],
    team2: &[String],
    score: &Option<MatchScore>,
    winner: Option<i64>,
) -> Result<(), ApiError> {
    validate_team_names(team1)?;
    validate_team_names(team2)?;

    // Player lookup is case-insensitive, so duplicates are too. Without this,
    // a duplicate would be silently dropped by INSERT OR IGNORE.
    let mut seen = std::collections::HashSet::new();
    for name in team1.iter().chain(team2) {
        if !seen.insert(name.trim().to_lowercase()) {
            return Err(ApiError::BadRequest(format!(
                "Player '{}' appears more than once in the match",
                name.trim()
            )));
        }
    }

    if let Some(s) = score
        && (s.team1.is_some_and(|v| v < 0) || s.team2.is_some_and(|v| v < 0))
    {
        return Err(ApiError::BadRequest("Scores cannot be negative".into()));
    }

    if let Some(w) = winner {
        if w != 1 && w != 2 {
            return Err(ApiError::BadRequest("winner must be 1, 2, or omitted for a draw".into()));
        }
        if let Some(MatchScore { team1: Some(a), team2: Some(b) }) = score {
            let consistent = if w == 1 { a > b } else { b > a };
            if !consistent {
                return Err(ApiError::BadRequest("winner contradicts the score".into()));
            }
        }
    }
    Ok(())
}

#[utoipa::path(
    delete,
    path = "/sessions/{session_id}/matches/{match_id}",
    security(("api_key" = [])),
    params(
        ("session_id" = i64, Path, description = "Session id"),
        ("match_id" = i64, Path, description = "Match id"),
    ),
    responses(
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 403, description = "Not your match (only the entering key or an admin may change it)", body = ErrorResponse),
        (status = 200, description = "Match deleted", body = serde_json::Value),
        (status = 404, description = "Session or match not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn delete_match(
    user: AuthUser,
    path: web::Path<(i64, i64)>,
) -> Result<HttpResponse, ApiError> {
    let (session_id, match_id) = path.into_inner();
    let deleted = blocking(move || {
        let mut conn = connect()?;
        check_match_in_session(&conn, session_id, match_id)?;
        super::events::guard_event_session(&conn, session_id)?;
        require_can_modify(&conn, &user, match_id)?;
        write_and_rerate(&mut conn, |tx| crate::models::delete_match(tx, match_id))
            .ctx("Failed to delete match")
    })
    .await?;
    Ok(HttpResponse::Ok().json(serde_json::json!({
        "success": true,
        "deleted": deleted
    })))
}

#[utoipa::path(
    put,
    path = "/sessions/{session_id}/matches/{match_id}",
    security(("api_key" = [])),
    params(
        ("session_id" = i64, Path, description = "Session id"),
        ("match_id" = i64, Path, description = "Match id"),
    ),
    request_body = UpdateMatch,
    responses(
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 403, description = "Not your match (only the entering key or an admin may change it)", body = ErrorResponse),
        (status = 200, description = "Match updated", body = MatchView),
        (status = 404, description = "Session or match not found", body = ErrorResponse),
        (status = 400, description = "Bad request (invalid input)", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn update_match(
    user: AuthUser,
    path: web::Path<(i64, i64)>,
    data: web::Json<UpdateMatch>,
) -> Result<HttpResponse, ApiError> {
    let (session_id, match_id) = path.into_inner();
    let body = data.into_inner();
    let (team1, team2, positions) = split_teams(&body.team1, &body.team2)?;

    validate_match_input(&team1, &team2, &body.score, body.winner)?;

    let view = blocking(move || {
        let mut conn = connect()?;

        check_match_in_session(&conn, session_id, match_id)?;
        super::events::guard_event_session(&conn, session_id)?;
        require_can_modify(&conn, &user, match_id)?;

        let (t1s, t2s) = match &body.score {
            Some(s) => (s.team1, s.team2),
            None => (None, None),
        };

        // Scores/winner are always overwritten (omitted = NULL = draw/unknown);
        // a team's roster is only replaced when that team is provided.
        write_and_rerate(&mut conn, |tx| {
            crate::models::update_match(tx, match_id, t1s, t2s, body.winner)?;
            if !user.is_admin() {
                crate::models::clear_match_review(tx, match_id)?;
            }
            crate::models::replace_match_teams_with_positions(tx, match_id, &team1, &team2, &positions)
        })
        .ctx("Failed to update match")?;

        let matches = crate::models::get_matches_for_session(&conn, session_id)
            .ctx("Match updated but could not be reloaded")?;
        let m = matches.into_iter().find(|m| m.id == match_id).ok_or_else(|| {
            ApiError::NotFound(format!("Match #{match_id} does not exist in session #{session_id}."))
        })?;
        let win_prob = crate::elo::session_win_probabilities(&conn, session_id)
            .ctx("Match updated but could not be reloaded")?
            .get(&match_id)
            .copied();
        Ok(match_view(&m, win_prob))
    })
    .await?;
    Ok(HttpResponse::Ok().json(view))
}


#[cfg(test)]
mod tests {
    use super::*;
    use actix_web::http::StatusCode;
    use actix_web::ResponseError;


    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn validate_lineup_rejects_empty_team() {
        assert_eq!(validate_lineup(&[], &s(&["B"])).unwrap_err().status_code(), StatusCode::BAD_REQUEST);
        assert_eq!(validate_lineup(&s(&["A"]), &[]).unwrap_err().status_code(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn validate_lineup_rejects_player_on_both_sides() {
        let err = validate_lineup(&s(&["Alice"]), &s(&["alice"])).unwrap_err();
        assert_eq!(err.status_code(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn validate_lineup_accepts_valid() {
        assert!(validate_lineup(&s(&["A", "B"]), &s(&["C"])).is_ok());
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
}

#[cfg(test)]
mod permission_tests {
    use crate::auth::{create_key, test_app, Role};
    use crate::db;
    use actix_web::http::Method;
    use actix_web::{body::BoxBody, dev::ServiceResponse, test as awtest};
    use serde_json::{json, Value};

    async fn send(
        app: &impl actix_web::dev::Service<
            actix_http::Request,
            Response = ServiceResponse<BoxBody>,
            Error = actix_web::Error,
        >,
        method: Method,
        path: &str,
        key: &str,
        body: Value,
    ) -> (u16, Value) {
        let req = awtest::TestRequest::default()
            .method(method)
            .uri(path)
            .insert_header(("content-type", "application/json"))
            .insert_header(("authorization", format!("Bearer {key}")))
            .set_payload(body.to_string())
            .to_request();
        let resp = awtest::call_service(app, req).await;
        let status = resp.status().as_u16();
        let bytes = actix_web::body::to_bytes(resp.into_body()).await.unwrap_or_default();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    struct Fx {
        path: std::path::PathBuf,
        a: (i64, String),
        u1: (i64, String),
        u2: (i64, String),
        sid: i64,
        m1: i64,
        m2: i64,
        legacy: i64,
    }

    fn match_body() -> Value {
        json!({"team1": ["Alice"], "team2": ["Bob"], "score": {"team1": 5, "team2": 3}, "winner": 1})
    }

    async fn setup(app: &impl actix_web::dev::Service<
        actix_http::Request,
        Response = ServiceResponse<BoxBody>,
        Error = actix_web::Error,
    >, path: std::path::PathBuf) -> Fx {
        let mut conn = db::open(path.to_str().unwrap()).unwrap();
        let (a, ak) = create_key(&conn, "A", Role::Admin, None).unwrap();
        let (u1, u1k) = create_key(&conn, "U1", Role::User, None).unwrap();
        let (u2, u2k) = create_key(&conn, "U2", Role::User, None).unwrap();
        let _ = &mut conn;
        let (s, v) = send(app, Method::POST, "/sessions", &u1k, json!({"team1": ["Alice"], "team2": ["Bob"]})).await;
        assert_eq!(s, 201);
        let sid = v["id"].as_i64().unwrap();
        let (s, v) = send(app, Method::POST, &format!("/sessions/{sid}/matches"), &u1k, match_body()).await;
        assert_eq!(s, 201);
        let m1 = v["id"].as_i64().unwrap();
        let (s, v) = send(app, Method::POST, &format!("/sessions/{sid}/matches"), &u2k, match_body()).await;
        assert_eq!(s, 201);
        let m2 = v["id"].as_i64().unwrap();
        let legacy = crate::models::insert_match(
            &conn, sid, &["Alice".to_string()], &["Bob".to_string()], Some(5), Some(3), Some(1),
        ).unwrap();
        Fx { path, a: (a.id, ak), u1: (u1.id, u1k), u2: (u2.id, u2k), sid, m1, m2, legacy }
    }

    fn mpath(f: &Fx, id: i64) -> String {
        format!("/sessions/{}/matches/{id}", f.sid)
    }

    fn cleanup(f: Fx) {
        let _ = std::fs::remove_file(f.path);
    }

    fn position_of(team: &Value, name: &str) -> Value {
        team.as_array().unwrap().iter().find(|p| p["name"] == name).unwrap()["position"].clone()
    }

    async fn positioned_session(app: &impl actix_web::dev::Service<
        actix_http::Request,
        Response = ServiceResponse<BoxBody>,
        Error = actix_web::Error,
    >, key: &str) -> i64 {
        let (s, v) = send(app, Method::POST, "/sessions", key, json!({
            "team1": [{"name": "Alice", "position": "attack"}, {"name": "Bob", "position": "defence"}],
            "team2": ["Carl", "Dan"]
        })).await;
        assert_eq!(s, 201, "{v}");
        v["id"].as_i64().unwrap()
    }

    #[actix_web::test]
    async fn create_session_with_positions_shows_them() {
        let (_g, path) = db::test_env_db("playpos_create");
        let app = test_app().await;
        let conn = db::open(path.to_str().unwrap()).unwrap();
        let (_, key) = create_key(&conn, "U", Role::User, None).unwrap();
        let sid = positioned_session(&app, &key).await;
        let (s, v) = send(&app, Method::GET, &format!("/sessions/{sid}"), &key, json!({})).await;
        assert_eq!(s, 200);
        let sess = &v["session"];
        for team in [&sess["team1"], &sess["lineup"]["team1"]] {
            assert_eq!(position_of(team, "Alice"), "attack");
            assert_eq!(position_of(team, "Bob"), "defence");
        }
        assert_eq!(position_of(&sess["team2"], "Carl"), Value::Null);
        assert!(sess["team2"][0].as_object().unwrap().contains_key("position"));
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn two_attackers_is_400() {
        let (_g, path) = db::test_env_db("playpos_400");
        let app = test_app().await;
        let conn = db::open(path.to_str().unwrap()).unwrap();
        let (_, key) = create_key(&conn, "U", Role::User, None).unwrap();
        let (s, v) = send(&app, Method::POST, "/sessions", &key, json!({
            "team1": [{"name": "Alice", "position": "attack"}, {"name": "Bob", "position": "attack"}],
            "team2": ["Carl", "Dan"]
        })).await;
        assert_eq!(s, 400);
        assert_eq!(v["error"], "Team 1 has two attackers.");
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn blank_match_via_api_carries_positions() {
        let (_g, path) = db::test_env_db("playpos_blank_api");
        let app = test_app().await;
        let conn = db::open(path.to_str().unwrap()).unwrap();
        let (_, key) = create_key(&conn, "U", Role::User, None).unwrap();
        let sid = positioned_session(&app, &key).await;
        let (s, _) = send(&app, Method::POST, &format!("/sessions/{sid}/matches"), &key,
            json!({"score": {"team1": 10, "team2": 5}})).await;
        assert_eq!(s, 201);
        let (_, v) = send(&app, Method::GET, &format!("/sessions/{sid}"), &key, json!({})).await;
        let m = &v["matches"][0];
        assert_eq!(position_of(&m["team1"], "Alice"), "attack");
        assert_eq!(position_of(&m["team1"], "Bob"), "defence");
        // Swapping in the lineup is what the next match uses.
        let (s, _) = send(&app, Method::PUT, &format!("/sessions/{sid}/lineup"), &key, json!({
            "team1": [{"name": "Alice", "position": "defence"}, {"name": "Bob", "position": "attack"}],
            "team2": ["Carl", "Dan"]
        })).await;
        assert_eq!(s, 200);
        let (_, v) = send(&app, Method::POST, &format!("/sessions/{sid}/matches"), &key, json!({})).await;
        let mid = v["id"].as_i64().unwrap();
        let (_, v) = send(&app, Method::GET, &format!("/sessions/{sid}"), &key, json!({})).await;
        let m = v["matches"].as_array().unwrap().iter().find(|m| m["id"] == mid).unwrap().clone();
        assert_eq!(position_of(&m["team1"], "Alice"), "defence");
        // Editing a match with positions stores them.
        let (s, v) = send(&app, Method::PUT, &format!("/sessions/{sid}/matches/{mid}"), &key, json!({
            "team1": ["Alice", "Bob"],
            "team2": [{"name": "Carl", "position": "defence"}, {"name": "Dan", "position": "attack"}]
        })).await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(position_of(&v["team2"], "Dan"), "attack");
        // Team 1 resent as plain names with the same players keeps its positions.
        assert_eq!(position_of(&v["team1"], "Alice"), "defence");
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn players_list_has_last_played() {
        let (_g, path) = db::test_env_db("playpos_last_played");
        let app = test_app().await;
        let conn = db::open(path.to_str().unwrap()).unwrap();
        let (_, key) = create_key(&conn, "U", Role::User, None).unwrap();
        let sid = positioned_session(&app, &key).await;
        let (_, sess) = send(&app, Method::GET, &format!("/sessions/{sid}"), &key, json!({})).await;
        let (s, v) = send(&app, Method::GET, "/players", &key, json!({})).await;
        assert_eq!(s, 200);
        let alice = v.as_array().unwrap().iter().find(|p| p["name"] == "Alice").unwrap();
        assert_eq!(alice["last_played"], sess["session"]["started_at"]);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn user_edits_own_match_only() {
        let (_g, path) = db::test_env_db("perm_own");
        let app = test_app().await;
        let f = setup(&app, path).await;
        assert_eq!(send(&app, Method::PUT, &mpath(&f, f.m1), &f.u1.1, match_body()).await.0, 200);
        let (s, v) = send(&app, Method::PUT, &mpath(&f, f.m2), &f.u1.1, match_body()).await;
        assert_eq!(s, 403);
        assert_eq!(v["error"], "You can only change matches you entered.");
        assert_eq!(send(&app, Method::DELETE, &mpath(&f, f.m2), &f.u1.1, json!({})).await.0, 403);
        assert_eq!(send(&app, Method::PUT, &mpath(&f, f.legacy), &f.u1.1, match_body()).await.0, 403);
        assert_eq!(send(&app, Method::DELETE, &mpath(&f, f.m2), &f.u2.1, json!({})).await.0, 200);
        cleanup(f);
    }

    #[actix_web::test]
    async fn admin_edits_anything() {
        let (_g, path) = db::test_env_db("perm_admin");
        let app = test_app().await;
        let f = setup(&app, path).await;
        assert_eq!(send(&app, Method::PUT, &mpath(&f, f.m1), &f.a.1, match_body()).await.0, 200);
        assert_eq!(send(&app, Method::PUT, &mpath(&f, f.legacy), &f.a.1, match_body()).await.0, 200);
        assert_eq!(send(&app, Method::DELETE, &mpath(&f, f.legacy), &f.a.1, json!({})).await.0, 200);
        cleanup(f);
    }

    #[actix_web::test]
    async fn any_user_runs_any_session() {
        let (_g, path) = db::test_env_db("perm_session");
        let app = test_app().await;
        let f = setup(&app, path).await;
        let (s, _) = send(&app, Method::PUT, &format!("/sessions/{}/lineup", f.sid), &f.u2.1,
            json!({"team1": ["Alice"], "team2": ["Bob"]})).await;
        assert_eq!(s, 200);
        let (s, _) = send(&app, Method::PATCH, &format!("/sessions/{}", f.sid), &f.u2.1, json!({"duration": "10m"})).await;
        assert_eq!(s, 200);
        cleanup(f);
    }

    #[actix_web::test]
    async fn admin_only_routes() {
        let (_g, path) = db::test_env_db("perm_admin_only");
        let app = test_app().await;
        let f = setup(&app, path).await;
        let comp = json!({"kind": "season", "name": "S1", "starts_at": "2026-01-01"});
        let tour = json!({"tournament_id": null});
        let tpath = format!("/sessions/{}/tournament", f.sid);
        for (m, p, b) in [
            (Method::POST, "/elo/recalculate".to_string(), json!({})),
            (Method::POST, "/competitions".to_string(), comp.clone()),
            (Method::PUT, tpath.clone(), tour.clone()),
        ] {
            let (s, v) = send(&app, m.clone(), &p, &f.u1.1, b.clone()).await;
            assert_eq!(s, 403, "{m} {p}");
            assert_eq!(v["error"], "Admin key required.");
            let (s, _) = send(&app, m.clone(), &p, &f.a.1, b).await;
            assert!((200..300).contains(&s), "{m} {p} -> {s}");
        }
        // update/delete of a competition: forbidden for users.
        assert_eq!(send(&app, Method::PATCH, "/competitions/1", &f.u1.1, json!({"name": "x"})).await.0, 403);
        assert_eq!(send(&app, Method::DELETE, "/competitions/1", &f.u1.1, json!({})).await.0, 403);
        cleanup(f);
    }

    #[actix_web::test]
    async fn attribution_recorded() {
        let (_g, path) = db::test_env_db("perm_attr");
        let app = test_app().await;
        let f = setup(&app, path).await;
        let (s, v) = send(&app, Method::POST, &format!("/sessions/{}/matches", f.sid), &f.a.1, match_body()).await;
        assert_eq!(s, 201);
        let ma = v["id"].as_i64().unwrap();

        let req = awtest::TestRequest::get().uri(&format!("/sessions/{}", f.sid)).to_request();
        let resp = awtest::call_service(&app, req).await;
        let v: Value = serde_json::from_slice(&actix_web::body::to_bytes(resp.into_body()).await.unwrap()).unwrap();
        let find = |id: i64| v["matches"].as_array().unwrap().iter().find(|m| m["id"] == id).unwrap().clone();
        assert_eq!(find(f.m1)["entered_by"], json!({"id": f.u1.0, "name": "U1"}));
        assert!(find(f.legacy)["entered_by"].is_null());

        let conn = db::open(f.path.to_str().unwrap()).unwrap();
        let row = |id: i64| -> (Option<String>, Option<String>) {
            conn.query_row("SELECT entered_at, reviewed_at FROM matches WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
        };
        let (e, r) = row(f.m1);
        assert!(e.is_some() && r.is_none());
        let (e, r) = row(ma);
        assert!(e.is_some() && r.is_some());
        let created_by: Option<i64> =
            conn.query_row("SELECT created_by FROM sessions WHERE id = ?1", [f.sid], |r| r.get(0)).unwrap();
        assert_eq!(created_by, Some(f.u1.0));
        drop(conn);
        cleanup(f);
    }

    #[actix_web::test]
    async fn user_edit_clears_review() {
        let (_g, path) = db::test_env_db("perm_review");
        let app = test_app().await;
        let f = setup(&app, path).await;
        let conn = db::open(f.path.to_str().unwrap()).unwrap();
        let reviewed = |id: i64| -> Option<String> {
            conn.query_row("SELECT reviewed_at FROM matches WHERE id = ?1", [id], |r| r.get(0)).unwrap()
        };
        let set = || conn.execute("UPDATE matches SET reviewed_at = '2026-01-01 00:00:00' WHERE id = ?1", [f.m1]).unwrap();
        set();
        assert!(reviewed(f.m1).is_some());
        assert_eq!(send(&app, Method::PUT, &mpath(&f, f.m1), &f.u1.1, match_body()).await.0, 200);
        assert!(reviewed(f.m1).is_none());
        set();
        assert_eq!(send(&app, Method::PUT, &mpath(&f, f.m1), &f.a.1, match_body()).await.0, 200);
        assert!(reviewed(f.m1).is_some());
        drop(conn);
        cleanup(f);
    }

    #[actix_web::test]
    async fn not_found_before_forbidden() {
        let (_g, path) = db::test_env_db("perm_404");
        let app = test_app().await;
        let f = setup(&app, path).await;
        assert_eq!(send(&app, Method::PUT, &mpath(&f, 99999), &f.u1.1, match_body()).await.0, 404);
        assert_eq!(send(&app, Method::DELETE, &mpath(&f, 99999), &f.u1.1, json!({})).await.0, 404);
        cleanup(f);
    }
}
