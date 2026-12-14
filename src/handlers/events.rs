//! HTTP handlers for events (one-evening tournaments with fixed teams).

use super::*;
use crate::competitions;
use crate::events::store;

#[derive(Debug, Deserialize)]
pub struct EventSetup {
    pub name: String,
    pub teams: Vec<[String; 2]>,
}

#[derive(Debug, Deserialize)]
pub struct EventTeamsBody {
    pub teams: Vec<[String; 2]>,
}

fn event_missing(id: i64) -> ApiError {
    ApiError::NotFound(format!("Event #{id} does not exist."))
}

/// `GET /events`: newest first, open events before closed ones.
pub async fn list_events() -> Result<HttpResponse, ApiError> {
    let conn = connect()?;
    let list = store::list_events(&conn, &competitions::now_string())?;
    Ok(HttpResponse::Ok().json(list))
}

/// `GET /events/{id}`
pub async fn get_event(path: web::Path<i64>) -> Result<HttpResponse, ApiError> {
    let id = path.into_inner();
    let view = blocking(move || load_view(&connect()?, id)).await?;
    Ok(HttpResponse::Ok().json(view))
}

/// `POST /events` (admin): create an event with its teams and match order.
pub async fn create_event(user: AuthUser, body: web::Json<EventSetup>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let body = body.into_inner();
    let mut conn = connect()?;
    let now = competitions::now_string();
    let id = store::create_event(&mut conn, &body.name, &body.teams, &now)?;
    let view = store::load_event(&conn, id, &now)?.ok_or_else(|| event_missing(id))?;
    Ok(HttpResponse::Created().json(view))
}

/// `PUT /events/{id}/teams` (admin): replace all teams and fixtures.
pub async fn put_event_teams(
    user: AuthUser,
    path: web::Path<i64>,
    body: web::Json<EventTeamsBody>,
) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let id = path.into_inner();
    let mut conn = connect()?;
    store::replace_teams(&mut conn, id, &body.into_inner().teams)?;
    let view = store::load_event(&conn, id, &competitions::now_string())?.ok_or_else(|| event_missing(id))?;
    Ok(HttpResponse::Ok().json(view))
}

#[derive(Debug, Deserialize)]
pub struct FixtureScore {
    pub a: i64,
    pub b: i64,
    /// 1-based game of a play-off tie; absent (or 1) for a round-robin fixture.
    #[serde(default)]
    pub game: Option<u8>,
}

fn fresh_view(conn: &Connection, id: i64) -> Result<HttpResponse, ApiError> {
    Ok(HttpResponse::Ok().json(load_view(conn, id)?))
}

/// The event as the page shows it; 404 if it doesn't exist.
fn load_view(conn: &Connection, id: i64) -> Result<store::EventView, ApiError> {
    store::load_event(conn, id, &competitions::now_string())?.ok_or_else(|| event_missing(id))
}

/// Fixture writes: an admin, or a key scoped to exactly this event.
fn require_admin_or_event_key(user: &AuthUser, event: i64) -> Result<(), ApiError> {
    if user.is_admin() || user.event_id == Some(event) {
        Ok(())
    } else {
        Err(ApiError::Forbidden("Admin key required.".into()))
    }
}

/// `POST /events/{id}/fixtures/{fid}/start` (admin or this event's key): create the fixture's
/// session if it has none; calling it again changes nothing.
pub async fn start_fixture(user: AuthUser, path: web::Path<(i64, i64)>) -> Result<HttpResponse, ApiError> {
    let (id, fid) = path.into_inner();
    require_admin_or_event_key(&user, id)?;
    let view = blocking(move || {
        let mut conn = connect()?;
        store::ensure_session(&mut conn, id, fid, user.id, &competitions::now_string())?;
        load_view(&conn, id)
    })
    .await?;
    Ok(HttpResponse::Ok().json(view))
}

/// `PUT /events/{id}/fixtures/{fid}/score` (admin or this event's key): enter or change a score.
pub async fn put_fixture_score(
    user: AuthUser,
    path: web::Path<(i64, i64)>,
    body: web::Json<FixtureScore>,
) -> Result<HttpResponse, ApiError> {
    let (id, fid) = path.into_inner();
    require_admin_or_event_key(&user, id)?;
    let body = body.into_inner();
    let view = blocking(move || {
        let mut conn = connect()?;
        store::score_fixture(&mut conn, id, fid, user.id, (body.a, body.b), body.game, &competitions::now_string())?;
        load_view(&conn, id)
    })
    .await?;
    Ok(HttpResponse::Ok().json(view))
}

/// `DELETE /events/{id}/fixtures/{fid}` (admin or this event's key): delete the fixture's session
/// and matches; the fixture is unplayed again.
pub async fn delete_fixture(user: AuthUser, path: web::Path<(i64, i64)>) -> Result<HttpResponse, ApiError> {
    let (id, fid) = path.into_inner();
    require_admin_or_event_key(&user, id)?;
    let view = blocking(move || {
        let mut conn = connect()?;
        store::delete_fixture_result(&mut conn, id, fid)?;
        load_view(&conn, id)
    })
    .await?;
    Ok(HttpResponse::Ok().json(view))
}

/// `POST /events/{id}/key` (admin): an event-scoped key for a shared scoring
/// device. Shown once; revoked when the event closes.
pub async fn create_event_key(user: AuthUser, path: web::Path<i64>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let id = path.into_inner();
    let mut conn = connect()?;
    let (row, key) = store::create_event_key(&mut conn, id)?;
    Ok(HttpResponse::Created().json(serde_json::json!({ "key": key, "name": row.name })))
}

#[derive(Debug, Deserialize)]
pub struct TeamPlayers {
    pub players: [String; 2],
}

/// `PUT /events/{id}/teams/{tid}/members` (admin): swap a team's players;
/// played fixtures keep the players they were played with.
pub async fn put_team_members(
    user: AuthUser,
    path: web::Path<(i64, i64)>,
    body: web::Json<TeamPlayers>,
) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let (id, tid) = path.into_inner();
    let mut conn = connect()?;
    store::swap_members(&mut conn, id, tid, &body.into_inner().players)?;
    fresh_view(&conn, id)
}

/// `POST /events/{id}/teams` (admin): add a late team and re-plan.
pub async fn add_team(user: AuthUser, path: web::Path<i64>, body: web::Json<TeamPlayers>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let id = path.into_inner();
    let mut conn = connect()?;
    store::add_team(&mut conn, id, &body.into_inner().players)?;
    fresh_view(&conn, id)
}

/// `POST /events/{id}/teams/{tid}/later` (admin): push the team's unplayed
/// matches towards the end.
pub async fn team_later(user: AuthUser, path: web::Path<(i64, i64)>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let (id, tid) = path.into_inner();
    let mut conn = connect()?;
    store::team_later(&mut conn, id, tid)?;
    fresh_view(&conn, id)
}

/// `POST /events/{id}/teams/{tid}/leave` (admin): the team leaves; its
/// unplayed round-robin matches are dropped.
pub async fn team_leave(user: AuthUser, path: web::Path<(i64, i64)>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let (id, tid) = path.into_inner();
    let mut conn = connect()?;
    store::team_leave(&mut conn, id, tid)?;
    fresh_view(&conn, id)
}

#[derive(Debug, Deserialize)]
pub struct PlayoffBody {
    pub size: i64,
    pub best_of: i64,
    /// Defaults to `best_of`.
    #[serde(default)]
    pub final_best_of: Option<i64>,
    /// Ignored for a top-2 play-off.
    #[serde(default)]
    pub third_place: bool,
}

/// `POST /events/{id}/playoff` (admin): create the top-2 or top-4 play-off.
pub async fn create_playoff(user: AuthUser, path: web::Path<i64>, body: web::Json<PlayoffBody>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let id = path.into_inner();
    let body = body.into_inner();
    let mut conn = connect()?;
    store::create_playoff(&mut conn, id, body.size, body.best_of, body.final_best_of, body.third_place)?;
    let view = store::load_event(&conn, id, &competitions::now_string())?.ok_or_else(|| event_missing(id))?;
    Ok(HttpResponse::Created().json(view))
}

/// `DELETE /events/{id}/playoff` (admin): remove a play-off nobody has started.
pub async fn cancel_playoff(user: AuthUser, path: web::Path<i64>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let id = path.into_inner();
    let mut conn = connect()?;
    store::cancel_playoff(&mut conn, id)?;
    fresh_view(&conn, id)
}

/// Refuse (409) an ordinary change to a session that belongs to an event.
pub(crate) fn guard_event_session(conn: &Connection, session_id: i64) -> Result<(), ApiError> {
    match store::event_of_session(conn, session_id).ctx("Failed to look up event")? {
        Some((_, name)) => Err(ApiError::Conflict(format!(
            "This session belongs to event '{name}'. Change it on the event page."
        ))),
        None => Ok(()),
    }
}

/// Refuse (409) putting a session into an event's tournament by hand.
pub(crate) fn guard_event_tournament(conn: &Connection, tournament_id: i64) -> Result<(), ApiError> {
    if store::is_event(conn, tournament_id).ctx("Failed to look up event")? {
        let name = competitions::get(conn, tournament_id, &competitions::now_string())
            .ctx("Failed to load tournament")?
            .map(|c| c.name)
            .unwrap_or_default();
        return Err(ApiError::Conflict(format!(
            "Tournament '{name}' belongs to an event. Add matches on the event page."
        )));
    }
    Ok(())
}

/// `POST /events/{id}/close` (admin): lock the event and finish its tournament.
pub async fn close_event(user: AuthUser, path: web::Path<i64>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let id = path.into_inner();
    let mut conn = connect()?;
    store::close_event(&mut conn, id, &competitions::now_string())?;
    fresh_view(&conn, id)
}

/// `POST /events/{id}/reopen` (admin): unlock a closed event.
pub async fn reopen_event(user: AuthUser, path: web::Path<i64>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let id = path.into_inner();
    let mut conn = connect()?;
    store::reopen_event(&mut conn, id, &user.name, &competitions::now_string())?;
    fresh_view(&conn, id)
}

#[cfg(test)]
mod tests {
    use crate::auth::{create_key, test_app, Role};
    use crate::{db, models};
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
        key: Option<&str>,
        body: Value,
    ) -> (u16, Value) {
        let mut req = awtest::TestRequest::default()
            .method(method)
            .uri(path)
            .insert_header(("content-type", "application/json"))
            .set_payload(body.to_string());
        if let Some(k) = key {
            req = req.insert_header(("authorization", format!("Bearer {k}")));
        }
        let resp = awtest::call_service(app, req.to_request()).await;
        let status = resp.status().as_u16();
        let bytes = actix_web::body::to_bytes(resp.into_body()).await.unwrap_or_default();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    fn setup() -> Value {
        json!({ "name": "Kapustnica", "teams": [["Ann", "Bob"], ["Cy", "Dan"], ["Eve", "Fay"]] })
    }

    #[actix_web::test]
    async fn post_events_requires_admin() {
        let (_guard, tmp) = db::test_env_db("events_post_admin");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, user) = create_key(&conn, "Usr", Role::User, None).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;

        let (status, _) = send(&app, Method::POST, "/events", Some(&user), setup()).await;
        assert_eq!(status, 403);
        let (status, body) = send(&app, Method::POST, "/events", Some(&admin), setup()).await;
        assert_eq!(status, 201);
        assert_eq!(body["fixtures"].as_array().unwrap().len(), 3);
        let id = body["id"].as_i64().unwrap();

        let (status, body) = send(&app, Method::GET, &format!("/events/{id}"), None, Value::Null).await;
        assert_eq!(status, 200);
        assert_eq!(body["teams"].as_array().unwrap().len(), 3);
        let (status, body) = send(&app, Method::GET, "/events", None, Value::Null).await;
        assert_eq!(status, 200);
        assert_eq!(body[0]["total"], 3);
        let (status, _) = send(&app, Method::GET, "/events/9999", None, Value::Null).await;
        assert_eq!(status, 404);
        let (status, _) = send(&app, Method::POST, "/events", Some(&admin), json!({ "name": "X", "teams": [["A", "B"]] })).await;
        assert_eq!(status, 400);
    }

    /// Create the 3-team event; returns its id and fixture ids in match order.
    async fn make_event(app: &impl actix_web::dev::Service<actix_http::Request, Response = ServiceResponse<BoxBody>, Error = actix_web::Error>, admin: &str) -> (i64, Vec<i64>) {
        let (status, body) = send(app, Method::POST, "/events", Some(admin), setup()).await;
        assert_eq!(status, 201);
        let fx = body["fixtures"].as_array().unwrap().iter().map(|f| f["id"].as_i64().unwrap()).collect();
        (body["id"].as_i64().unwrap(), fx)
    }

    fn count(conn: &rusqlite::Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[actix_web::test]
    async fn score_creates_session_and_match_and_rates() {
        let (_guard, tmp) = db::test_env_db("ev_score_create");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;

        let (status, body) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[0]), Some(&admin), json!({"a": 10, "b": 8})).await;
        assert_eq!(status, 200);
        assert_eq!(body["fixtures"][0]["result"], json!([10, 8]));
        assert_eq!(count(&conn, &format!("SELECT COUNT(*) FROM sessions WHERE tournament_id = {id}")), 1);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM matches"), 1);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM match_ratings"), 4);
        assert!(count(&conn, "SELECT duration_s FROM sessions") >= 60);
    }

    fn ts(offset_secs: i64) -> String {
        (chrono::Local::now() + chrono::Duration::seconds(offset_secs)).format("%Y-%m-%d %H:%M:%S").to_string()
    }

    fn parse_ts(s: &str) -> chrono::NaiveDateTime {
        chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap()
    }

    #[actix_web::test]
    async fn score_after_start_measures_elapsed_time() {
        let (_guard, tmp) = db::test_env_db("ev_dur_started");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;
        send(&app, Method::POST, &format!("/events/{id}/fixtures/{}/start", fx[0]), Some(&admin), Value::Null).await;
        conn.execute("UPDATE sessions SET started_at = ?1", [ts(-480)]).unwrap();
        let (status, _) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[0]), Some(&admin), json!({"a": 10, "b": 1})).await;
        assert_eq!(status, 200);
        let d = count(&conn, "SELECT duration_s FROM sessions");
        assert!((420..=540).contains(&d), "duration {d}");
    }

    #[actix_web::test]
    async fn score_only_fixture_starts_where_the_previous_one_ended() {
        let (_guard, tmp) = db::test_env_db("ev_dur_chain");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;
        send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[0]), Some(&admin), json!({"a": 10, "b": 8})).await;
        let started = ts(-1200);
        conn.execute("UPDATE sessions SET started_at = ?1, duration_s = 300", [&started]).unwrap();
        let end = (parse_ts(&started) + chrono::Duration::seconds(300)).format("%Y-%m-%d %H:%M:%S").to_string();
        send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[1]), Some(&admin), json!({"a": 10, "b": 2})).await;
        let second: String = conn.query_row("SELECT started_at FROM sessions ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap();
        assert_eq!(second, end);
        let d = count(&conn, "SELECT duration_s FROM sessions ORDER BY id DESC LIMIT 1");
        assert!((840..=960).contains(&d), "duration {d}");
    }

    #[actix_web::test]
    async fn score_only_fixture_after_a_stale_one_uses_average_game_length() {
        let (_guard, tmp) = db::test_env_db("ev_dur_stale");
        let mut conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        // A 60 s non-event game must not drag the average down (ignored under 120 s).
        let names = |a: &str, b: &str| vec![a.to_string(), b.to_string()];
        let s = models::insert_session(&mut conn, &ts(-7200), Some(60), &names("P", "Q"), &names("R", "S"), None).unwrap();
        models::insert_match(&conn, s, &[], &[], Some(10), Some(1), Some(1)).unwrap();
        let (id, fx) = make_event(&app, &admin).await;
        send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[0]), Some(&admin), json!({"a": 10, "b": 8})).await;
        let d = count(&conn, &format!("SELECT duration_s FROM sessions WHERE tournament_id = {id}"));
        assert!((540..=660).contains(&d), "duration {d}");
    }

    #[actix_web::test]
    async fn rescore_keeps_duration() {
        let (_guard, tmp) = db::test_env_db("ev_dur_rescore");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;
        let url = format!("/events/{id}/fixtures/{}/score", fx[0]);
        send(&app, Method::PUT, &url, Some(&admin), json!({"a": 10, "b": 8})).await;
        conn.execute("UPDATE sessions SET duration_s = 777", []).unwrap();
        send(&app, Method::PUT, &url, Some(&admin), json!({"a": 3, "b": 10})).await;
        assert_eq!(count(&conn, "SELECT duration_s FROM sessions"), 777);
    }

    #[actix_web::test]
    async fn rescore_updates_same_match() {
        let (_guard, tmp) = db::test_env_db("ev_rescore");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;
        let url = format!("/events/{id}/fixtures/{}/score", fx[0]);

        send(&app, Method::PUT, &url, Some(&admin), json!({"a": 10, "b": 8})).await;
        let first = count(&conn, "SELECT id FROM matches");
        let (status, body) = send(&app, Method::PUT, &url, Some(&admin), json!({"a": 3, "b": 10})).await;
        assert_eq!(status, 200);
        assert_eq!(body["fixtures"][0]["result"], json!([3, 10]));
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM matches"), 1);
        assert_eq!(count(&conn, "SELECT id FROM matches"), first);
        assert_eq!(count(&conn, "SELECT winner FROM matches"), 2);
    }

    #[actix_web::test]
    async fn start_twice_reuses_session() {
        let (_guard, tmp) = db::test_env_db("ev_start_twice");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;
        let url = format!("/events/{id}/fixtures/{}/start", fx[0]);

        let (s1, b1) = send(&app, Method::POST, &url, Some(&admin), Value::Null).await;
        let (s2, b2) = send(&app, Method::POST, &url, Some(&admin), Value::Null).await;
        assert_eq!((s1, s2), (200, 200));
        assert!(b1["fixtures"][0]["session_id"].is_i64());
        assert_eq!(b1["fixtures"][0]["session_id"], b2["fixtures"][0]["session_id"]);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sessions"), 1);
    }

    #[actix_web::test]
    async fn score_after_start_reuses_session() {
        let (_guard, tmp) = db::test_env_db("ev_score_after_start");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;

        send(&app, Method::POST, &format!("/events/{id}/fixtures/{}/start", fx[0]), Some(&admin), Value::Null).await;
        let (status, _) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[0]), Some(&admin), json!({"a": 10, "b": 1})).await;
        assert_eq!(status, 200);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sessions"), 1);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM matches"), 1);
    }

    #[actix_web::test]
    async fn score_out_of_order_allowed() {
        let (_guard, tmp) = db::test_env_db("ev_out_of_order");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;

        let (status, body) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[2]), Some(&admin), json!({"a": 10, "b": 4})).await;
        assert_eq!(status, 200);
        assert_eq!(body["fixtures"][2]["result"], json!([10, 4]));
        assert!(body["fixtures"][0]["result"].is_null());
    }

    #[actix_web::test]
    async fn rr_draw_allowed() {
        let (_guard, tmp) = db::test_env_db("ev_rr_draw");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;

        let (status, body) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[0]), Some(&admin), json!({"a": 5, "b": 5})).await;
        assert_eq!(status, 200);
        assert_eq!(body["fixtures"][0]["result"], json!([5, 5]));
        assert!(body["fixtures"][0]["winner"].is_null());
    }

    #[actix_web::test]
    async fn score_range_400() {
        let (_guard, tmp) = db::test_env_db("ev_range");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;
        let url = format!("/events/{id}/fixtures/{}/score", fx[0]);

        for body in [json!({"a": -1, "b": 5}), json!({"a": 5, "b": 100}), json!({"a": 5, "b": 3, "game": 2})] {
            let (status, _) = send(&app, Method::PUT, &url, Some(&admin), body).await;
            assert_eq!(status, 400);
        }
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sessions"), 0);
    }

    #[actix_web::test]
    async fn delete_returns_fixture_to_unplayed() {
        let (_guard, tmp) = db::test_env_db("ev_delete");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;

        send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[0]), Some(&admin), json!({"a": 10, "b": 8})).await;
        let url = format!("/events/{id}/fixtures/{}", fx[0]);
        let (status, body) = send(&app, Method::DELETE, &url, Some(&admin), Value::Null).await;
        assert_eq!(status, 200);
        assert!(body["fixtures"][0]["result"].is_null());
        assert!(body["fixtures"][0]["session_id"].is_null());
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sessions"), 0);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM matches"), 0);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM match_ratings"), 0);
        let (status, _) = send(&app, Method::DELETE, &url, Some(&admin), Value::Null).await;
        assert_eq!(status, 200);
    }

    #[actix_web::test]
    async fn dropped_fixture_score_409() {
        let (_guard, tmp) = db::test_env_db("ev_dropped");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;
        conn.execute("UPDATE event_fixtures SET status = 'dropped' WHERE id = ?1", [fx[0]]).unwrap();

        let base = format!("/events/{id}/fixtures/{}", fx[0]);
        let (status, _) = send(&app, Method::PUT, &format!("{base}/score"), Some(&admin), json!({"a": 10, "b": 8})).await;
        assert_eq!(status, 409);
        let (status, _) = send(&app, Method::POST, &format!("{base}/start"), Some(&admin), Value::Null).await;
        assert_eq!(status, 409);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sessions"), 0);
    }

    #[actix_web::test]
    async fn closed_event_409_and_unknown_404() {
        let (_guard, tmp) = db::test_env_db("ev_closed");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;

        let (status, _) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/99999/score"), Some(&admin), json!({"a": 1, "b": 0})).await;
        assert_eq!(status, 404);
        conn.execute("UPDATE events SET closed_at = '2026-12-11 22:00:00' WHERE competition_id = ?1", [id]).unwrap();
        let (status, _) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[0]), Some(&admin), json!({"a": 1, "b": 0})).await;
        assert_eq!(status, 409);
    }

    #[actix_web::test]
    async fn user_key_403() {
        let (_guard, tmp) = db::test_env_db("ev_user_403");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let (_, user) = create_key(&conn, "Usr", Role::User, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;
        let base = format!("/events/{id}/fixtures/{}", fx[0]);

        let (a, _) = send(&app, Method::POST, &format!("{base}/start"), Some(&user), Value::Null).await;
        let (b, _) = send(&app, Method::PUT, &format!("{base}/score"), Some(&user), json!({"a": 1, "b": 0})).await;
        let (c, _) = send(&app, Method::DELETE, &base, Some(&user), Value::Null).await;
        assert_eq!((a, b, c), (403, 403, 403));
    }

    #[actix_web::test]
    async fn elo_equals_manual_entry() {
        let (_guard, tmp) = db::test_env_db("ev_elo_equal");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;
        // Fixtures are (T1,T2), (T1,T3), (T2,T3) in some order; read the real sides.
        let (_, view) = send(&app, Method::GET, &format!("/events/{id}"), None, Value::Null).await;
        let team_players = |team: &Value| -> Vec<String> {
            view["teams"].as_array().unwrap().iter().find(|t| t["id"] == *team).unwrap()["members"]
                .as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap().to_string()).collect()
        };
        let scores = [(10, 8), (7, 10), (10, 10)];
        let mut sides = vec![];
        for (i, (a, b)) in scores.iter().enumerate() {
            let f = &view["fixtures"][i];
            sides.push((team_players(&f["team_a"]), team_players(&f["team_b"])));
            let (status, _) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[i]), Some(&admin), json!({"a": a, "b": b})).await;
            assert_eq!(status, 200);
        }
        let ratings = |c: &rusqlite::Connection| -> Vec<(i64, f64)> {
            let mut st = c.prepare("SELECT player_id, rating FROM match_ratings ORDER BY match_id, player_id").unwrap();
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect()
        };
        let via_event = ratings(&conn);
        assert_eq!(via_event.len(), 12);

        // Second DB: same players created in the same order, scores entered by hand.
        let second = std::env::temp_dir().join(format!("tftimer_test_env_ev_elo_equal_b_{}.db", std::process::id()));
        let _ = std::fs::remove_file(&second);
        db::migrate(second.to_str().unwrap()).unwrap();
        // SAFETY: the guard from test_env_db is still held.
        unsafe { std::env::set_var("TFTIMER_DB", &second) };
        let conn2 = db::open(second.to_str().unwrap()).unwrap();
        for name in ["Ann", "Bob", "Cy", "Dan", "Eve", "Fay"] {
            models::get_or_create_player(&conn2, name).unwrap();
        }
        let (_, admin2) = create_key(&conn2, "Adm", Role::Admin, None).unwrap();
        for ((t1, t2), (a, b)) in sides.iter().zip(scores) {
            let (status, s) = send(&app, Method::POST, "/sessions", Some(&admin2), json!({"team1": t1, "team2": t2})).await;
            assert_eq!(status, 201);
            let winner = if a > b { json!(1) } else if b > a { json!(2) } else { Value::Null };
            let (status, _) = send(&app, Method::POST, &format!("/sessions/{}/matches", s["id"]), Some(&admin2), json!({"score": {"team1": a, "team2": b}, "winner": winner})).await;
            assert_eq!(status, 201);
        }
        let manual = ratings(&conn2);
        drop(conn2);
        let _ = std::fs::remove_file(&second);
        assert_eq!(via_event, manual);
    }

    #[actix_web::test]
    async fn put_teams_after_first_session_is_409() {
        let (_guard, tmp) = db::test_env_db("events_put_teams");
        let mut conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;

        let (status, body) = send(&app, Method::POST, "/events", Some(&admin), setup()).await;
        assert_eq!(status, 201);
        let id = body["id"].as_i64().unwrap();

        let new_teams = json!({ "teams": [["Ann", "Bob"], ["Cy", "Gus"]] });
        let (status, body) = send(&app, Method::PUT, &format!("/events/{id}/teams"), Some(&admin), new_teams.clone()).await;
        assert_eq!(status, 200);
        assert_eq!(body["teams"].as_array().unwrap().len(), 2);
        assert_eq!(body["fixtures"].as_array().unwrap().len(), 1);

        let names = |a: &str, b: &str| vec![a.to_string(), b.to_string()];
        let session = models::insert_session(&mut conn, "2026-12-10 18:00:00", None, &names("Ann", "Bob"), &names("Cy", "Gus"), Some(id)).unwrap();
        conn.execute("UPDATE event_fixtures SET session_id = ?1 WHERE competition_id = ?2", rusqlite::params![session, id]).unwrap();

        let (status, _) = send(&app, Method::PUT, &format!("/events/{id}/teams"), Some(&admin), new_teams).await;
        assert_eq!(status, 409);
    }

    // ---- lineup changes ----

    const NAMES12: [&str; 12] = ["Ann", "Bob", "Cy", "Dan", "Eve", "Fay", "Gus", "Hal", "Ivy", "Jon", "Kim", "Lee"];

    /// Create an event with `n` two-player teams from NAMES12 (n <= 6).
    async fn make_teams(app: &impl actix_web::dev::Service<actix_http::Request, Response = ServiceResponse<BoxBody>, Error = actix_web::Error>, admin: &str, n: usize) -> Value {
        let teams: Vec<Value> = NAMES12.chunks(2).take(n).map(|c| json!([c[0], c[1]])).collect();
        let (status, body) = send(app, Method::POST, "/events", Some(admin), json!({ "name": "Evening", "teams": teams })).await;
        assert_eq!(status, 201);
        body
    }

    fn team_id(view: &Value, number: i64) -> i64 {
        view["teams"].as_array().unwrap().iter().find(|t| t["number"] == number).unwrap()["id"].as_i64().unwrap()
    }

    fn involves(f: &Value, team: i64) -> bool {
        f["team_a"] == team || f["team_b"] == team
    }

    fn rr_pairs(view: &Value) -> Vec<(i64, i64)> {
        view["fixtures"].as_array().unwrap().iter()
            .filter(|f| f["stage"] == "rr" && f["status"] == "open")
            .map(|f| (f["team_a"].as_i64().unwrap(), f["team_b"].as_i64().unwrap()))
            .collect()
    }

    fn side_players(f: &Value) -> Vec<String> {
        ["players_a", "players_b"].iter()
            .flat_map(|k| f[*k].as_array().unwrap().iter().map(|p| p.as_str().unwrap().to_string()))
            .collect()
    }

    #[actix_web::test]
    async fn swap_keeps_played_players() {
        let (_guard, tmp) = db::test_env_db("ev_swap_keeps");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 3).await;
        let id = view["id"].as_i64().unwrap();
        let t1 = team_id(&view, 1);
        let fixtures = view["fixtures"].as_array().unwrap();
        let mine: Vec<&Value> = fixtures.iter().filter(|f| involves(f, t1)).collect();
        let (first, later) = (mine[0]["id"].as_i64().unwrap(), mine[1]["id"].as_i64().unwrap());

        let (status, body) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{first}/score"), Some(&admin), json!({"a": 10, "b": 8})).await;
        assert_eq!(status, 200);
        let fx_first = body["fixtures"].as_array().unwrap().iter().find(|f| f["id"] == first).unwrap().clone();
        let match1 = fx_first["games"][0]["match_id"].as_i64().unwrap();
        let snapshot = |c: &rusqlite::Connection| -> (Vec<(i64, i64)>, Vec<(i64, f64)>) {
            let mut st = c.prepare("SELECT player_id, team FROM match_players WHERE match_id = ?1 ORDER BY player_id").unwrap();
            let players = st.query_map([match1], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect();
            let mut st = c.prepare("SELECT player_id, rating FROM match_ratings WHERE match_id = ?1 ORDER BY player_id").unwrap();
            let ratings = st.query_map([match1], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect();
            (players, ratings)
        };
        let before = snapshot(&conn);
        assert_eq!(before.1.len(), 4);

        let (status, body) = send(&app, Method::PUT, &format!("/events/{id}/teams/{t1}/members"), Some(&admin), json!({"players": ["Ann", " Lukas "]})).await;
        assert_eq!(status, 200);
        let team = body["teams"].as_array().unwrap().iter().find(|t| t["id"] == t1).unwrap();
        assert_eq!(team["members"][1]["name"], "Lukas");
        assert_eq!(snapshot(&conn), before);

        let (status, body) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{later}/score"), Some(&admin), json!({"a": 10, "b": 8})).await;
        assert_eq!(status, 200);
        let find = |id: i64| body["fixtures"].as_array().unwrap().iter().find(|f| f["id"] == id).unwrap().clone();
        let p_first = side_players(&find(first));
        assert!(p_first.contains(&"Bob".to_string()) && !p_first.contains(&"Lukas".to_string()));
        let p_later = side_players(&find(later));
        assert!(p_later.contains(&"Lukas".to_string()) && !p_later.contains(&"Bob".to_string()));
        assert_eq!(snapshot(&conn), before);
    }

    #[actix_web::test]
    async fn swap_rejects_player_in_other_team() {
        let (_guard, tmp) = db::test_env_db("ev_swap_other");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 3).await;
        let id = view["id"].as_i64().unwrap();
        let t1 = team_id(&view, 1);
        let url = format!("/events/{id}/teams/{t1}/members");

        let (status, body) = send(&app, Method::PUT, &url, Some(&admin), json!({"players": ["Ann", "cy"]})).await;
        assert_eq!(status, 400);
        assert!(body["error"].as_str().unwrap().contains("cy"));
        // Own current members are fine.
        let (status, _) = send(&app, Method::PUT, &url, Some(&admin), json!({"players": ["Bob", "Ann"]})).await;
        assert_eq!(status, 200);
    }

    #[actix_web::test]
    async fn swap_rejects_same_player_twice() {
        let (_guard, tmp) = db::test_env_db("ev_swap_same");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 3).await;
        let id = view["id"].as_i64().unwrap();
        let t1 = team_id(&view, 1);
        let url = format!("/events/{id}/teams/{t1}/members");

        for players in [json!(["Ann", "Ann"]), json!(["Ann", "ANN "]), json!(["Ann", ""])] {
            let (status, _) = send(&app, Method::PUT, &url, Some(&admin), json!({"players": players})).await;
            assert_eq!(status, 400);
        }
        let (_, body) = send(&app, Method::GET, &format!("/events/{id}"), None, Value::Null).await;
        assert_eq!(body["teams"][0]["members"][1]["name"], "Bob");
    }

    #[actix_web::test]
    async fn add_team_appends_fixtures_late() {
        let (_guard, tmp) = db::test_env_db("ev_add_team");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 6).await;
        let id = view["id"].as_i64().unwrap();
        let fixtures = view["fixtures"].as_array().unwrap().clone();
        assert_eq!(fixtures.len(), 15);
        for f in &fixtures[..3] {
            let (status, _) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", f["id"]), Some(&admin), json!({"a": 10, "b": 7})).await;
            assert_eq!(status, 200);
        }

        let (status, body) = send(&app, Method::POST, &format!("/events/{id}/teams"), Some(&admin), json!({"players": ["Mia", "Ned"]})).await;
        assert_eq!(status, 200);
        let t7 = body["teams"].as_array().unwrap().iter().find(|t| t["number"] == 7).unwrap().clone();
        assert_eq!(t7["late"], true);
        assert_eq!(t7["status"], "active");
        let after = body["fixtures"].as_array().unwrap().clone();
        assert_eq!(after.len(), 21);
        let t7 = t7["id"].as_i64().unwrap();
        // Played fixtures keep their seq.
        for (old, new) in fixtures[..3].iter().zip(&after[..3]) {
            assert_eq!(old["id"], new["id"]);
            assert_eq!(old["seq"], new["seq"]);
        }
        // Seqs are 1..=21, distinct; the new team plays all 6 others once.
        let mut seqs: Vec<i64> = after.iter().map(|f| f["seq"].as_i64().unwrap()).collect();
        seqs.sort();
        assert_eq!(seqs, (1..=21).collect::<Vec<_>>());
        assert_eq!(after.iter().filter(|f| involves(f, t7)).count(), 6);
        assert_eq!(crate::events::order::cost(&rr_pairs(&body)).0, 0, "no triples");
        // The late team's matches sit towards the end.
        let new_avg = after.iter().enumerate().filter(|(_, f)| involves(f, t7)).map(|(i, _)| i).sum::<usize>() as f64 / 6.0;
        assert!(new_avg > 12.0, "late team's average position {new_avg}");
    }

    #[actix_web::test]
    async fn later_moves_team_to_end() {
        let (_guard, tmp) = db::test_env_db("ev_later");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 6).await;
        let id = view["id"].as_i64().unwrap();
        let t1 = team_id(&view, 1);
        let avg = |v: &Value| -> f64 {
            let fx = v["fixtures"].as_array().unwrap();
            let idx: Vec<usize> = fx.iter().enumerate().filter(|(_, f)| involves(f, t1)).map(|(i, _)| i).collect();
            idx.iter().sum::<usize>() as f64 / idx.len() as f64
        };
        let before = avg(&view);

        let (status, body) = send(&app, Method::POST, &format!("/events/{id}/teams/{t1}/later"), Some(&admin), Value::Null).await;
        assert_eq!(status, 200);
        assert!(avg(&body) > before, "{} vs {before}", avg(&body));
        assert_eq!(body["teams"][0]["late"], true);
        assert_eq!(body["fixtures"].as_array().unwrap().len(), 15);
        assert_eq!(crate::events::order::cost(&rr_pairs(&body)).0, 0, "no triples");
        // Again, with nothing new to move, it still succeeds.
        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/teams/{t1}/later"), Some(&admin), Value::Null).await;
        assert_eq!(status, 200);
    }

    #[actix_web::test]
    async fn leave_drops_unplayed_keeps_results() {
        let (_guard, tmp) = db::test_env_db("ev_leave");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 6).await;
        let id = view["id"].as_i64().unwrap();
        let t2 = team_id(&view, 2);
        let mine: Vec<i64> = view["fixtures"].as_array().unwrap().iter().filter(|f| involves(f, t2)).map(|f| f["id"].as_i64().unwrap()).collect();
        assert_eq!(mine.len(), 5);
        for f in &mine[..2] {
            let (status, _) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{f}/score"), Some(&admin), json!({"a": 10, "b": 4})).await;
            assert_eq!(status, 200);
        }
        // A started but unscored fixture is undone (empty session removed) and dropped.
        send(&app, Method::POST, &format!("/events/{id}/fixtures/{}/start", mine[2]), Some(&admin), Value::Null).await;

        let (status, body) = send(&app, Method::POST, &format!("/events/{id}/teams/{t2}/leave"), Some(&admin), Value::Null).await;
        assert_eq!(status, 200);
        let fx = body["fixtures"].as_array().unwrap();
        let status_of = |fid: i64| fx.iter().find(|f| f["id"] == fid).unwrap()["status"].as_str().unwrap().to_string();
        assert_eq!(mine.iter().map(|f| status_of(*f)).collect::<Vec<_>>(), ["open", "open", "dropped", "dropped", "dropped"]);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sessions"), 2);
        assert_eq!(body["teams"].as_array().unwrap().iter().find(|t| t["id"] == t2).unwrap()["status"], "left");
        // Dropped fixtures sit after all open ones; seqs stay distinct.
        let mut seqs: Vec<i64> = fx.iter().map(|f| f["seq"].as_i64().unwrap()).collect();
        seqs.sort();
        seqs.dedup();
        assert_eq!(seqs.len(), 15);
        // Fixtures with a session keep their seq; the rest follow without a gap.
        let last_played = fx.iter().filter(|f| !f["session_id"].is_null()).map(|f| f["seq"].as_i64().unwrap()).max().unwrap();
        let mut unplayed: Vec<i64> = fx.iter().filter(|f| f["session_id"].is_null()).map(|f| f["seq"].as_i64().unwrap()).collect();
        unplayed.sort();
        assert_eq!(unplayed, (last_played + 1..=last_played + unplayed.len() as i64).collect::<Vec<_>>());
        let last_open = fx.iter().filter(|f| f["status"] == "open").map(|f| f["seq"].as_i64().unwrap()).max().unwrap();
        assert!(fx.iter().filter(|f| f["status"] == "dropped").all(|f| f["seq"].as_i64().unwrap() > last_open));
        // Standings count results only; dropped fixtures don't.
        for row in body["standings"].as_array().unwrap() {
            let team = row["team"].as_i64().unwrap();
            let played = fx.iter().filter(|f| involves(f, team) && !f["result"].is_null()).count();
            assert_eq!(row["played"].as_i64().unwrap() as usize, played, "team {team}");
        }
        let row2 = body["standings"].as_array().unwrap().iter().find(|r| r["team"] == t2).unwrap();
        assert_eq!(row2["played"], 2);

        let (status, body) = send(&app, Method::POST, &format!("/events/{id}/teams/{t2}/leave"), Some(&admin), Value::Null).await;
        assert_eq!(status, 409);
        assert!(body["error"].as_str().unwrap().contains("has left"));
        let (status, _) = send(&app, Method::PUT, &format!("/events/{id}/teams/{t2}/members"), Some(&admin), json!({"players": ["Cy", "Zed"]})).await;
        assert_eq!(status, 409);
        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/teams/{t2}/later"), Some(&admin), Value::Null).await;
        assert_eq!(status, 409);
        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/teams/999999/leave"), Some(&admin), Value::Null).await;
        assert_eq!(status, 404);
        // A leaver's players may join a new team.
        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/teams"), Some(&admin), json!({"players": ["Cy", "Zed"]})).await;
        assert_eq!(status, 200);
    }

    #[actix_web::test]
    async fn leave_removes_an_empty_started_session() {
        let (_guard, tmp) = db::test_env_db("ev_leave_started");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 4).await;
        let id = view["id"].as_i64().unwrap();
        let t1 = team_id(&view, 1);
        let mine: Vec<i64> = view["fixtures"].as_array().unwrap().iter().filter(|f| involves(f, t1)).map(|f| f["id"].as_i64().unwrap()).collect();
        let (status, _) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", mine[0]), Some(&admin), json!({"a": 10, "b": 4})).await;
        assert_eq!(status, 200);
        send(&app, Method::POST, &format!("/events/{id}/fixtures/{}/start", mine[1]), Some(&admin), Value::Null).await;
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sessions"), 2);

        let (status, body) = send(&app, Method::POST, &format!("/events/{id}/teams/{t1}/leave"), Some(&admin), Value::Null).await;
        assert_eq!(status, 200);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sessions"), 1, "the empty session is gone");
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM matches"), 1);
        let f = fixture(&body, mine[1]);
        assert_eq!(f["status"], "dropped");
        assert!(f["session_id"].is_null());
        assert!(!fixture(&body, mine[0])["session_id"].is_null());
        // Nothing blocks the play-off any more.
        play_rr(&app, &admin, id, low_wins).await;
        let (status, _) = playoff(&app, &admin, id, json!({"size": 2, "best_of": 1})).await;
        assert_eq!(status, 201);
    }

    #[actix_web::test]
    async fn add_team_after_playoff_409() {
        let (_guard, tmp) = db::test_env_db("ev_add_playoff");
        let mut conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 3).await;
        let id = view["id"].as_i64().unwrap();
        let (t1, t2) = (team_id(&view, 1), team_id(&view, 2));
        conn.execute(
            "INSERT INTO event_fixtures (competition_id, stage, seq, team_a, team_b, best_of) VALUES (?1, 'semi', 100, ?2, ?3, 1)",
            rusqlite::params![id, t1, t2],
        ).unwrap();

        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/teams"), Some(&admin), json!({"players": ["Mia", "Ned"]})).await;
        assert_eq!(status, 409);
        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/teams/{t1}/later"), Some(&admin), Value::Null).await;
        assert_eq!(status, 409);
        // Swapping is still allowed.
        let (status, _) = send(&app, Method::PUT, &format!("/events/{id}/teams/{t1}/members"), Some(&admin), json!({"players": ["Ann", "Lukas"]})).await;
        assert_eq!(status, 200);
        // Once the tie has a session, its teams cannot leave.
        let names = |a: &str, b: &str| vec![a.to_string(), b.to_string()];
        let session = models::insert_session(&mut conn, "2026-12-11 20:00:00", None, &names("Ann", "Lukas"), &names("Cy", "Dan"), Some(id)).unwrap();
        conn.execute("UPDATE event_fixtures SET session_id = ?1 WHERE stage = 'semi'", [session]).unwrap();
        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/teams/{t1}/leave"), Some(&admin), Value::Null).await;
        assert_eq!(status, 409);
        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/teams/{t2}/leave"), Some(&admin), Value::Null).await;
        assert_eq!(status, 409);
    }

    #[actix_web::test]
    async fn add_team_rejects_thirteenth_and_non_admin() {
        let (_guard, tmp) = db::test_env_db("ev_add_limit");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let (_, user) = create_key(&conn, "Usr", Role::User, None).unwrap();
        let app = test_app().await;
        let teams: Vec<Value> = (0..12).map(|i| json!([format!("P{i}a"), format!("P{i}b")])).collect();
        let (status, body) = send(&app, Method::POST, "/events", Some(&admin), json!({"name": "Big", "teams": teams})).await;
        assert_eq!(status, 201);
        let id = body["id"].as_i64().unwrap();
        let t1 = team_id(&body, 1);

        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/teams"), Some(&admin), json!({"players": ["X", "Y"]})).await;
        assert_eq!(status, 400);
        for (m, p, b) in [
            (Method::POST, format!("/events/{id}/teams"), json!({"players": ["X", "Y"]})),
            (Method::PUT, format!("/events/{id}/teams/{t1}/members"), json!({"players": ["X", "Y"]})),
            (Method::POST, format!("/events/{id}/teams/{t1}/later"), Value::Null),
            (Method::POST, format!("/events/{id}/teams/{t1}/leave"), Value::Null),
        ] {
            let (status, _) = send(&app, m, &p, Some(&user), b).await;
            assert_eq!(status, 403);
        }
        conn.execute("UPDATE events SET closed_at = '2026-12-11 22:00:00' WHERE competition_id = ?1", [id]).unwrap();
        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/teams/{t1}/leave"), Some(&admin), Value::Null).await;
        assert_eq!(status, 409);
    }

    // ---- play-off ----

    fn fixture(view: &Value, id: i64) -> &Value {
        view["fixtures"].as_array().unwrap().iter().find(|f| f["id"] == id).unwrap()
    }

    fn stage<'a>(view: &'a Value, stage: &str) -> Vec<&'a Value> {
        view["fixtures"].as_array().unwrap().iter().filter(|f| f["stage"] == stage).collect()
    }

    fn fid(f: &Value) -> i64 {
        f["id"].as_i64().unwrap()
    }

    fn team_number(view: &Value, team: &Value) -> i64 {
        view["teams"].as_array().unwrap().iter().find(|t| t["id"] == *team).unwrap()["number"].as_i64().unwrap()
    }

    /// Lower team number wins 10-4.
    fn low_wins(a: i64, b: i64) -> (i64, i64) {
        if a < b { (10, 4) } else { (4, 10) }
    }

    /// Score every open, unscored round-robin fixture of the event as `score(number_a, number_b)` says.
    async fn play_rr(
        app: &impl actix_web::dev::Service<actix_http::Request, Response = ServiceResponse<BoxBody>, Error = actix_web::Error>,
        admin: &str,
        id: i64,
        score: impl Fn(i64, i64) -> (i64, i64),
    ) {
        let (_, view) = send(app, Method::GET, &format!("/events/{id}"), None, Value::Null).await;
        for fx in view["fixtures"].as_array().unwrap().iter().filter(|x| x["stage"] == "rr" && x["status"] == "open" && x["result"].is_null()) {
            let (a, b) = score(team_number(&view, &fx["team_a"]), team_number(&view, &fx["team_b"]));
            let (status, _) = send(app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx["id"]), Some(admin), json!({"a": a, "b": b})).await;
            assert_eq!(status, 200);
        }
    }

    async fn playoff(
        app: &impl actix_web::dev::Service<actix_http::Request, Response = ServiceResponse<BoxBody>, Error = actix_web::Error>,
        admin: &str,
        id: i64,
        body: Value,
    ) -> (u16, Value) {
        send(app, Method::POST, &format!("/events/{id}/playoff"), Some(admin), body).await
    }

    async fn tie_game(
        app: &impl actix_web::dev::Service<actix_http::Request, Response = ServiceResponse<BoxBody>, Error = actix_web::Error>,
        admin: &str,
        id: i64,
        fixture_id: i64,
        game: u8,
        a: i64,
        b: i64,
    ) -> (u16, Value) {
        send(app, Method::PUT, &format!("/events/{id}/fixtures/{fixture_id}/score"), Some(admin), json!({"a": a, "b": b, "game": game})).await
    }

    #[actix_web::test]
    async fn playoff_needs_finished_round_robin() {
        let (_guard, tmp) = db::test_env_db("ev_po_unfinished");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let (_, user) = create_key(&conn, "Usr", Role::User, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 4).await;
        let id = view["id"].as_i64().unwrap();

        let (status, _) = playoff(&app, &admin, id, json!({"size": 2, "best_of": 1})).await;
        assert_eq!(status, 409);
        let (status, _) = playoff(&app, &user, id, json!({"size": 2, "best_of": 1})).await;
        assert_eq!(status, 403);
        let (status, _) = playoff(&app, &admin, id + 99, json!({"size": 2, "best_of": 1})).await;
        assert_eq!(status, 404);
        // A started but unscored fixture is not a result.
        let first = fid(&view["fixtures"][0]);
        for f in view["fixtures"].as_array().unwrap().iter().skip(1) {
            send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", f["id"]), Some(&admin), json!({"a": 10, "b": 1})).await;
        }
        send(&app, Method::POST, &format!("/events/{id}/fixtures/{first}/start"), Some(&admin), Value::Null).await;
        let (status, _) = playoff(&app, &admin, id, json!({"size": 2, "best_of": 1})).await;
        assert_eq!(status, 409);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM event_fixtures WHERE stage <> 'rr'"), 0);
        // Validation.
        for body in [json!({"size": 3, "best_of": 1}), json!({"size": 2, "best_of": 2}), json!({"size": 2, "best_of": 1, "final_best_of": 7})] {
            let (status, _) = playoff(&app, &admin, id, body).await;
            assert_eq!(status, 400);
        }
    }

    #[actix_web::test]
    async fn seeds_top4_from_standings() {
        let (_guard, tmp) = db::test_env_db("ev_po_seeds");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let teams: Vec<Value> = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n"]
            .chunks(2).map(|c| json!([c[0], c[1]])).collect();
        let (status, view) = send(&app, Method::POST, "/events", Some(&admin), json!({"name": "K", "teams": teams})).await;
        assert_eq!(status, 201);
        let id = view["id"].as_i64().unwrap();
        // (team_a, team_b, score a, score b) of the kapustnica_2026 standings test.
        let results: [(i64, i64, i64, i64); 21] = [
            (1, 2, 10, 8), (1, 4, 10, 4), (2, 3, 5, 10), (1, 6, 4, 10), (1, 3, 3, 10),
            (2, 4, 4, 10), (3, 6, 10, 3), (1, 5, 10, 2), (2, 6, 6, 10), (4, 5, 10, 4),
            (5, 6, 4, 10), (3, 4, 10, 4), (2, 5, 10, 4), (4, 6, 3, 10), (3, 5, 10, 0),
            (7, 1, 3, 10), (7, 4, 4, 10), (7, 3, 8, 10), (7, 6, 4, 10), (7, 2, 4, 10),
            (7, 5, 3, 10),
        ];
        play_rr(&app, &admin, id, |na, nb| {
            results.iter().find_map(|&(x, y, sa, sb)| {
                if (x, y) == (na, nb) { Some((sa, sb)) } else if (x, y) == (nb, na) { Some((sb, sa)) } else { None }
            }).unwrap()
        }).await;
        let (status, body) = playoff(&app, &admin, id, json!({"size": 4, "best_of": 3, "third_place": true})).await;
        assert_eq!(status, 201, "{body}");
        let semis = stage(&body, "semi");
        assert_eq!(semis.len(), 2);
        let pair = |f: &Value| (team_number(&body, &f["team_a"]), team_number(&body, &f["team_b"]));
        assert_eq!(pair(semis[0]), (3, 4));
        assert_eq!(pair(semis[1]), (6, 1));
        assert!(semis.iter().all(|f| f["best_of"] == 3));
        let third = stage(&body, "third");
        let fin = stage(&body, "final");
        assert_eq!((third.len(), fin.len()), (1, 1));
        assert!(third[0]["team_a"].is_null() && fin[0]["team_b"].is_null());
        assert_eq!(fin[0]["best_of"], 3);
        let seqs = [semis[0], semis[1], third[0], fin[0]].map(|f| f["seq"].as_i64().unwrap());
        assert_eq!(seqs, [22, 23, 24, 25]);
        assert_eq!(body["playoff"], json!({"size": 4, "best_of": 3, "final_best_of": 3, "third_place": true}));
        let (status, _) = playoff(&app, &admin, id, json!({"size": 4, "best_of": 1})).await;
        assert_eq!(status, 409);
    }

    #[actix_web::test]
    async fn top2_single_final() {
        let (_guard, tmp) = db::test_env_db("ev_po_top2");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 3).await;
        let id = view["id"].as_i64().unwrap();
        play_rr(&app, &admin, id, low_wins).await;

        let (status, body) = playoff(&app, &admin, id, json!({"size": 2, "best_of": 1, "third_place": true})).await;
        assert_eq!(status, 201);
        assert_eq!(stage(&body, "semi").len() + stage(&body, "third").len(), 0);
        let fin = stage(&body, "final");
        assert_eq!(fin.len(), 1);
        assert_eq!(fin[0]["team_a"], team_id(&body, 1));
        assert_eq!(fin[0]["team_b"], team_id(&body, 2));
        assert_eq!(body["playoff"]["third_place"], false);
        assert!(body["winner"].is_null());
        let final_id = fid(fin[0]);
        let (status, body) = tie_game(&app, &admin, id, final_id, 1, 3, 10).await;
        assert_eq!(status, 200);
        assert_eq!(body["winner"], team_id(&body, 2));
        assert_eq!(fixture(&body, final_id)["result"], json!([0, 1]));
    }

    #[actix_web::test]
    async fn best_of_3_series_in_one_session() {
        let (_guard, tmp) = db::test_env_db("ev_po_bo3");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 3).await;
        let id = view["id"].as_i64().unwrap();
        play_rr(&app, &admin, id, low_wins).await;
        let (_, body) = playoff(&app, &admin, id, json!({"size": 2, "best_of": 3})).await;
        let final_id = fid(stage(&body, "final")[0]);
        let sessions_before = count(&conn, "SELECT COUNT(*) FROM sessions");
        let matches_before = count(&conn, "SELECT COUNT(*) FROM matches");

        let (status, _) = tie_game(&app, &admin, id, final_id, 1, 10, 3).await;
        assert_eq!(status, 200);
        let (status, body) = tie_game(&app, &admin, id, final_id, 2, 2, 10).await;
        assert_eq!(status, 200);
        assert!(fixture(&body, final_id)["result"].is_null());
        let (status, body) = tie_game(&app, &admin, id, final_id, 3, 10, 9).await;
        assert_eq!(status, 200);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sessions"), sessions_before + 1);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM matches"), matches_before + 3);
        let f = fixture(&body, final_id);
        assert_eq!(f["games"].as_array().unwrap().len(), 3);
        assert_eq!(f["result"], json!([2, 1]));
        assert_eq!(body["winner"], team_id(&body, 1));
        let (status, body) = tie_game(&app, &admin, id, final_id, 4, 10, 9).await;
        assert_eq!(status, 409, "{body}");
    }

    #[actix_web::test]
    async fn final_waits_for_both_semis() {
        let (_guard, tmp) = db::test_env_db("ev_po_wait");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 4).await;
        let id = view["id"].as_i64().unwrap();
        play_rr(&app, &admin, id, low_wins).await;
        let (status, body) = playoff(&app, &admin, id, json!({"size": 4, "best_of": 1, "third_place": true})).await;
        assert_eq!(status, 201);
        let (s1, s2) = (fid(stage(&body, "semi")[0]), fid(stage(&body, "semi")[1]));
        let (fin, third) = (fid(stage(&body, "final")[0]), fid(stage(&body, "third")[0]));
        let sessions = count(&conn, "SELECT COUNT(*) FROM sessions");

        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/fixtures/{fin}/start"), Some(&admin), Value::Null).await;
        assert_eq!(status, 409);
        let (status, _) = tie_game(&app, &admin, id, fin, 1, 10, 3).await;
        assert_eq!(status, 409);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sessions"), sessions);

        // Semi 2 only: its winner is the final's team_b, its loser the third's.
        let (w2, l2) = (fixture(&body, s2)["team_a"].clone(), fixture(&body, s2)["team_b"].clone());
        let (status, body) = tie_game(&app, &admin, id, s2, 1, 10, 2).await;
        assert_eq!(status, 200);
        assert!(fixture(&body, fin)["team_a"].is_null());
        assert_eq!(fixture(&body, fin)["team_b"], w2);
        assert!(fixture(&body, third)["team_a"].is_null());
        assert_eq!(fixture(&body, third)["team_b"], l2);
        let (status, _) = tie_game(&app, &admin, id, fin, 1, 10, 3).await;
        assert_eq!(status, 409);

        let (w1, l1) = (fixture(&body, s1)["team_a"].clone(), fixture(&body, s1)["team_b"].clone());
        let (status, body) = tie_game(&app, &admin, id, s1, 1, 10, 2).await;
        assert_eq!(status, 200);
        assert_eq!((&fixture(&body, fin)["team_a"], &fixture(&body, fin)["team_b"]), (&w1, &w2));
        assert_eq!((&fixture(&body, third)["team_a"], &fixture(&body, third)["team_b"]), (&l1, &l2));
        // Starting the final writes its sides into the table.
        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/fixtures/{fin}/start"), Some(&admin), Value::Null).await;
        assert_eq!(status, 200);
        let stored: (Option<i64>, Option<i64>) = conn
            .query_row("SELECT team_a, team_b FROM event_fixtures WHERE id = ?1", [fin], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!((json!(stored.0), json!(stored.1)), (w1, w2));
    }

    #[actix_web::test]
    async fn semi_winner_flip_refused_after_final_started() {
        let (_guard, tmp) = db::test_env_db("ev_po_flip");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 4).await;
        let id = view["id"].as_i64().unwrap();
        play_rr(&app, &admin, id, low_wins).await;
        let (_, body) = playoff(&app, &admin, id, json!({"size": 4, "best_of": 1})).await;
        let (s1, s2) = (fid(stage(&body, "semi")[0]), fid(stage(&body, "semi")[1]));
        let fin = stage(&body, "final")[0];
        let (final_id, final_seq) = (fid(fin), fin["seq"].as_i64().unwrap());
        tie_game(&app, &admin, id, s1, 1, 10, 2).await;
        tie_game(&app, &admin, id, s2, 1, 10, 2).await;
        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/fixtures/{final_id}/start"), Some(&admin), Value::Null).await;
        assert_eq!(status, 200);

        let msg = format!("Match {final_seq} is already set up from this semi-final; delete it first.");
        let (status, body) = tie_game(&app, &admin, id, s1, 1, 2, 10).await;
        assert_eq!(status, 409);
        assert_eq!(body["error"], msg);
        let (status, body) = send(&app, Method::DELETE, &format!("/events/{id}/fixtures/{s1}"), Some(&admin), Value::Null).await;
        assert_eq!(status, 409);
        assert_eq!(body["error"], msg);
        // Nothing changed; once the final's session is gone the semi can change.
        let (_, view) = send(&app, Method::GET, &format!("/events/{id}"), None, Value::Null).await;
        assert_eq!(fixture(&view, s1)["result"], json!([1, 0]));
        let (status, _) = send(&app, Method::DELETE, &format!("/events/{id}/fixtures/{final_id}"), Some(&admin), Value::Null).await;
        assert_eq!(status, 200);
        let (status, body) = tie_game(&app, &admin, id, s1, 1, 2, 10).await;
        assert_eq!(status, 200);
        assert_eq!(fixture(&body, final_id)["team_a"], fixture(&body, s1)["team_b"]);
    }

    #[actix_web::test]
    async fn semi_same_winner_rescore_ok() {
        let (_guard, tmp) = db::test_env_db("ev_po_same");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 4).await;
        let id = view["id"].as_i64().unwrap();
        play_rr(&app, &admin, id, low_wins).await;
        let (_, body) = playoff(&app, &admin, id, json!({"size": 4, "best_of": 3})).await;
        let (s1, s2) = (fid(stage(&body, "semi")[0]), fid(stage(&body, "semi")[1]));
        let final_id = fid(stage(&body, "final")[0]);
        for s in [s1, s2] {
            tie_game(&app, &admin, id, s, 1, 10, 2).await;
            tie_game(&app, &admin, id, s, 2, 10, 2).await;
        }
        send(&app, Method::POST, &format!("/events/{id}/fixtures/{final_id}/start"), Some(&admin), Value::Null).await;
        let (status, body) = tie_game(&app, &admin, id, s1, 2, 10, 9).await;
        assert_eq!(status, 200);
        assert_eq!(fixture(&body, s1)["games"][1]["a"], 10);
        assert_eq!(fixture(&body, s1)["games"][1]["b"], 9);
        assert_eq!(fixture(&body, s1)["result"], json!([2, 0]));
    }

    #[actix_web::test]
    async fn final_best_of_5_differs() {
        let (_guard, tmp) = db::test_env_db("ev_po_bo5");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 4).await;
        let id = view["id"].as_i64().unwrap();
        play_rr(&app, &admin, id, low_wins).await;
        let (status, body) = playoff(&app, &admin, id, json!({"size": 4, "best_of": 1, "final_best_of": 5, "third_place": true})).await;
        assert_eq!(status, 201);
        assert_eq!(stage(&body, "semi").iter().map(|f| f["best_of"].clone()).collect::<Vec<_>>(), vec![json!(1), json!(1)]);
        assert_eq!(stage(&body, "third")[0]["best_of"], 1);
        assert_eq!(stage(&body, "final")[0]["best_of"], 5);
        assert_eq!(body["playoff"]["final_best_of"], 5);
        let (s1, s2) = (fid(stage(&body, "semi")[0]), fid(stage(&body, "semi")[1]));
        let fin = fid(stage(&body, "final")[0]);
        tie_game(&app, &admin, id, s1, 1, 10, 2).await;
        tie_game(&app, &admin, id, s2, 1, 10, 2).await;
        for g in 1..=2 {
            let (status, body) = tie_game(&app, &admin, id, fin, g, 10, 5).await;
            assert_eq!(status, 200);
            assert!(fixture(&body, fin)["result"].is_null());
        }
        let (status, body) = tie_game(&app, &admin, id, fin, 3, 10, 5).await;
        assert_eq!(status, 200);
        assert_eq!(fixture(&body, fin)["result"], json!([3, 0]));
        assert!(body["winner"].is_i64());
    }

    #[actix_web::test]
    async fn rr_change_after_playoff_409() {
        let (_guard, tmp) = db::test_env_db("ev_po_rr_locked");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 3).await;
        let id = view["id"].as_i64().unwrap();
        play_rr(&app, &admin, id, low_wins).await;
        let (status, _) = playoff(&app, &admin, id, json!({"size": 2, "best_of": 1})).await;
        assert_eq!(status, 201);
        let rr = fid(&view["fixtures"][0]);
        let url = format!("/events/{id}/fixtures/{rr}");
        let (status, _) = send(&app, Method::PUT, &format!("{url}/score"), Some(&admin), json!({"a": 1, "b": 10})).await;
        assert_eq!(status, 409);
        let (status, _) = send(&app, Method::DELETE, &url, Some(&admin), Value::Null).await;
        assert_eq!(status, 409);
        let (_, v) = send(&app, Method::GET, &format!("/events/{id}"), None, Value::Null).await;
        assert!(!fixture(&v, rr)["result"].is_null());
        // After cancelling, round-robin results can change again.
        let (status, _) = send(&app, Method::DELETE, &format!("/events/{id}/playoff"), Some(&admin), Value::Null).await;
        assert_eq!(status, 200);
        let (status, _) = send(&app, Method::PUT, &format!("{url}/score"), Some(&admin), json!({"a": 1, "b": 10})).await;
        assert_eq!(status, 200);
    }

    #[actix_web::test]
    async fn cancel_playoff_only_before_any_tie() {
        let (_guard, tmp) = db::test_env_db("ev_po_cancel");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let (_, user) = create_key(&conn, "Usr", Role::User, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 4).await;
        let id = view["id"].as_i64().unwrap();
        let del = format!("/events/{id}/playoff");
        let (status, _) = send(&app, Method::DELETE, &del, Some(&admin), Value::Null).await;
        assert_eq!(status, 409);
        play_rr(&app, &admin, id, low_wins).await;

        playoff(&app, &admin, id, json!({"size": 4, "best_of": 3, "third_place": true})).await;
        let (status, _) = send(&app, Method::DELETE, &del, Some(&user), Value::Null).await;
        assert_eq!(status, 403);
        let (status, body) = send(&app, Method::DELETE, &del, Some(&admin), Value::Null).await;
        assert_eq!(status, 200);
        assert!(body["playoff"].is_null());
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM event_fixtures WHERE stage <> 'rr'"), 0);
        assert_eq!(
            count(&conn, "SELECT COUNT(*) FROM events WHERE playoff_size IS NULL AND best_of IS NULL AND final_best_of IS NULL AND third_place IS NULL"),
            1
        );

        let (status, body) = playoff(&app, &admin, id, json!({"size": 4, "best_of": 1})).await;
        assert_eq!(status, 201);
        let s1 = fid(stage(&body, "semi")[0]);
        tie_game(&app, &admin, id, s1, 1, 10, 2).await;
        let (status, _) = send(&app, Method::DELETE, &del, Some(&admin), Value::Null).await;
        assert_eq!(status, 409);
        send(&app, Method::DELETE, &format!("/events/{id}/fixtures/{s1}"), Some(&admin), Value::Null).await;
        let (status, _) = send(&app, Method::DELETE, &del, Some(&admin), Value::Null).await;
        assert_eq!(status, 200);
    }

    #[actix_web::test]
    async fn left_team_not_seeded() {
        let (_guard, tmp) = db::test_env_db("ev_po_left");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 5).await;
        let id = view["id"].as_i64().unwrap();
        let t1 = team_id(&view, 1);
        // Team 1 wins three games 10-1, then leaves; its fourth match is dropped.
        let mine: Vec<&Value> = view["fixtures"].as_array().unwrap().iter().filter(|f| involves(f, t1)).collect();
        assert_eq!(mine.len(), 4);
        for fx in &mine[..3] {
            let (a, b) = if fx["team_a"] == t1 { (10, 1) } else { (1, 10) };
            let (status, _) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx["id"]), Some(&admin), json!({"a": a, "b": b})).await;
            assert_eq!(status, 200);
        }
        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/teams/{t1}/leave"), Some(&admin), Value::Null).await;
        assert_eq!(status, 200);
        play_rr(&app, &admin, id, low_wins).await;
        let (_, v) = send(&app, Method::GET, &format!("/events/{id}"), None, Value::Null).await;
        assert_eq!(v["standings"][0]["team"], t1, "the left team still tops the table");

        let (status, body) = playoff(&app, &admin, id, json!({"size": 4, "best_of": 1})).await;
        assert_eq!(status, 201);
        let seeded: Vec<i64> = stage(&body, "semi").iter().flat_map(|f| [f["team_a"].as_i64().unwrap(), f["team_b"].as_i64().unwrap()]).collect();
        assert_eq!(seeded.len(), 4);
        assert!(!seeded.contains(&t1));

        // Once a play-off exists, nobody can leave any more.
        let t5 = team_id(&view, 5);
        let (status, body) = send(&app, Method::POST, &format!("/events/{id}/teams/{t5}/leave"), Some(&admin), Value::Null).await;
        assert_eq!(status, 409);
        assert_eq!(body["error"], "The play-off has started; enter a walkover result or cancel the play-off.");
    }

    #[actix_web::test]
    async fn playoff_needs_enough_active_teams() {
        let (_guard, tmp) = db::test_env_db("ev_po_few");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let view = make_teams(&app, &admin, 3).await;
        let id = view["id"].as_i64().unwrap();
        play_rr(&app, &admin, id, low_wins).await;
        let (status, _) = playoff(&app, &admin, id, json!({"size": 4, "best_of": 1})).await;
        assert_eq!(status, 409);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM event_fixtures WHERE stage <> 'rr'"), 0);
    }

    /// Event with the first fixture scored; returns (event id, fixture ids, session id, match id).
    async fn scored_event(app: &impl actix_web::dev::Service<actix_http::Request, Response = ServiceResponse<BoxBody>, Error = actix_web::Error>, admin: &str, conn: &rusqlite::Connection) -> (i64, Vec<i64>, i64, i64) {
        let (id, fx) = make_event(app, admin).await;
        let (status, _) = send(app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[0]), Some(admin), json!({"a": 10, "b": 8})).await;
        assert_eq!(status, 200);
        let session = count(conn, "SELECT id FROM sessions");
        let m = count(conn, "SELECT id FROM matches");
        (id, fx, session, m)
    }

    #[actix_web::test]
    async fn ordinary_routes_refuse_event_sessions() {
        let (_guard, tmp) = db::test_env_db("ev_guard");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (_id, _fx, s, m) = scored_event(&app, &admin, &conn).await;
        let team = json!({"team1": ["Ann", "Bob"], "team2": ["Cy", "Dan"]});
        let cases: Vec<(Method, String, Value)> = vec![
            (Method::PATCH, format!("/sessions/{s}"), json!({"duration": "5m"})),
            (Method::PUT, format!("/sessions/{s}/started_at"), json!({"started_at": "2026-01-01"})),
            (Method::DELETE, format!("/sessions/{s}?with_matches=true"), Value::Null),
            (Method::PUT, format!("/sessions/{s}/lineup"), team.clone()),
            (Method::POST, format!("/sessions/{s}/matches"), team.clone()),
            (Method::PUT, format!("/sessions/{s}/matches/{m}"), json!({"score": {"team1": 1, "team2": 2}, "winner": 2})),
            (Method::DELETE, format!("/sessions/{s}/matches/{m}"), Value::Null),
            (Method::PUT, format!("/sessions/{s}/tournament"), json!({"tournament_id": null})),
        ];
        for (method, path, body) in cases {
            let (status, resp) = send(&app, method.clone(), &path, Some(&admin), body).await;
            assert_eq!(status, 409, "{method} {path}");
            assert_eq!(resp["error"], "This session belongs to event 'Kapustnica'. Change it on the event page.", "{method} {path}");
        }
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM matches"), 1);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sessions"), 1);
        // unknown match keeps its 404
        let (status, _) = send(&app, Method::DELETE, &format!("/sessions/{s}/matches/99999"), Some(&admin), Value::Null).await;
        assert_eq!(status, 404);
    }

    #[actix_web::test]
    async fn ordinary_sessions_unaffected() {
        let (_guard, tmp) = db::test_env_db("ev_guard_plain");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (status, body) = send(&app, Method::POST, "/sessions", Some(&admin), json!({"team1": ["P1", "P2"], "team2": ["P3", "P4"]})).await;
        assert_eq!(status, 201);
        let s = body["id"].as_i64().unwrap();
        let (status, _) = send(&app, Method::PATCH, &format!("/sessions/{s}"), Some(&admin), json!({"duration": "5m"})).await;
        assert_eq!(status, 200);
        let (status, _) = send(&app, Method::POST, &format!("/sessions/{s}/matches"), Some(&admin), json!({"score": {"team1": 5, "team2": 3}, "winner": 1})).await;
        assert_eq!(status, 201);
    }

    #[actix_web::test]
    async fn create_session_into_event_tournament_409() {
        let (_guard, tmp) = db::test_env_db("ev_guard_create");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, _) = make_event(&app, &admin).await;
        let (status, resp) = send(&app, Method::POST, "/sessions", Some(&admin), json!({"team1": ["P1", "P2"], "team2": ["P3", "P4"], "tournament_id": id})).await;
        assert_eq!(status, 409);
        assert_eq!(resp["error"], "Tournament 'Kapustnica' belongs to an event. Add matches on the event page.");
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sessions"), 0);
        // tagging an ordinary session into the event is refused as well
        let (_, body) = send(&app, Method::POST, "/sessions", Some(&admin), json!({"team1": ["P1", "P2"], "team2": ["P3", "P4"]})).await;
        let s = body["id"].as_i64().unwrap();
        let (status, _) = send(&app, Method::PUT, &format!("/sessions/{s}/tournament"), Some(&admin), json!({"tournament_id": id})).await;
        assert_eq!(status, 409);
    }

    #[actix_web::test]
    async fn close_locks_event_routes() {
        let (_guard, tmp) = db::test_env_db("ev_close_lock");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx, _s, _m) = scored_event(&app, &admin, &conn).await;
        let (status, view) = send(&app, Method::POST, &format!("/events/{id}/close"), Some(&admin), Value::Null).await;
        assert_eq!(status, 200);
        assert!(view["closed_at"].is_string());
        assert!(conn.query_row("SELECT ended_at FROM competitions WHERE id = ?1", [id], |r| r.get::<_, Option<String>>(0)).unwrap().is_some());
        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/close"), Some(&admin), Value::Null).await;
        assert_eq!(status, 409);

        let team = view["teams"][0]["id"].as_i64().unwrap();
        let reqs: Vec<(Method, String, Value)> = vec![
            (Method::PUT, format!("/events/{id}/fixtures/{}/score", fx[1]), json!({"a": 1, "b": 0})),
            (Method::POST, format!("/events/{id}/fixtures/{}/start", fx[1]), Value::Null),
            (Method::DELETE, format!("/events/{id}/fixtures/{}", fx[0]), Value::Null),
            (Method::PUT, format!("/events/{id}/teams/{team}/members"), json!({"players": ["X1", "X2"]})),
            (Method::POST, format!("/events/{id}/teams"), json!({"players": ["X1", "X2"]})),
            (Method::POST, format!("/events/{id}/teams/{team}/later"), Value::Null),
            (Method::POST, format!("/events/{id}/teams/{team}/leave"), Value::Null),
            (Method::POST, format!("/events/{id}/key"), Value::Null),
            (Method::POST, format!("/events/{id}/playoff"), json!({"size": 2, "best_of": 1})),
            (Method::DELETE, format!("/events/{id}/playoff"), Value::Null),
            (Method::PUT, format!("/events/{id}/teams"), json!({"teams": [["A1", "A2"], ["B1", "B2"]]})),
        ];
        for (method, path, body) in reqs {
            let (status, resp) = send(&app, method.clone(), &path, Some(&admin), body).await;
            assert_eq!(status, 409, "{method} {path}");
            assert_eq!(resp["error"], "This event is closed.", "{method} {path}");
        }
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM matches"), 1);
    }

    #[actix_web::test]
    async fn close_blocks_competition_patch_delete() {
        let (_guard, tmp) = db::test_env_db("ev_close_comp");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, _) = make_event(&app, &admin).await;
        send(&app, Method::POST, &format!("/events/{id}/close"), Some(&admin), Value::Null).await;
        let (status, _) = send(&app, Method::PATCH, &format!("/competitions/{id}"), Some(&admin), json!({"name": "New"})).await;
        assert_eq!(status, 409);
        let (status, _) = send(&app, Method::DELETE, &format!("/competitions/{id}"), Some(&admin), Value::Null).await;
        assert_eq!(status, 409);
        send(&app, Method::POST, &format!("/events/{id}/reopen"), Some(&admin), Value::Null).await;
        let (status, _) = send(&app, Method::PATCH, &format!("/competitions/{id}"), Some(&admin), json!({"name": "New"})).await;
        assert_eq!(status, 200);
    }

    #[actix_web::test]
    async fn open_event_tournament_cannot_be_ended_via_competitions() {
        let (_guard, tmp) = db::test_env_db("ev_comp_end");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, _) = make_event(&app, &admin).await;
        let url = format!("/competitions/{id}");
        for ended in [json!("2026-12-01 20:00:00"), Value::Null] {
            let (status, _) = send(&app, Method::PATCH, &url, Some(&admin), json!({"ended_at": ended})).await;
            assert_eq!(status, 409, "ended_at {ended}");
        }
        let ended: Option<String> = conn
            .query_row("SELECT ended_at FROM competitions WHERE id = ?1", [id], |r| r.get(0))
            .unwrap();
        assert_eq!(ended, None);
        // Renaming is still fine.
        let (status, _) = send(&app, Method::PATCH, &url, Some(&admin), json!({"name": "New"})).await;
        assert_eq!(status, 200);
    }

    #[actix_web::test]
    async fn reopen_records_who() {
        let (_guard, tmp) = db::test_env_db("ev_reopen");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let (_, other) = create_key(&conn, "Other", Role::Admin, None).unwrap();
        let (_, user) = create_key(&conn, "Usr", Role::User, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;
        let url = format!("/events/{id}");

        let (status, _) = send(&app, Method::POST, &format!("{url}/reopen"), Some(&admin), Value::Null).await;
        assert_eq!(status, 409, "not closed");
        let (status, _) = send(&app, Method::POST, &format!("{url}/close"), Some(&user), Value::Null).await;
        assert_eq!(status, 403);
        let (status, _) = send(&app, Method::POST, "/events/99999/close", Some(&admin), Value::Null).await;
        assert_eq!(status, 404);
        send(&app, Method::POST, &format!("{url}/close"), Some(&admin), Value::Null).await;
        let (status, _) = send(&app, Method::POST, &format!("{url}/reopen"), Some(&user), Value::Null).await;
        assert_eq!(status, 403);
        let (status, view) = send(&app, Method::POST, &format!("{url}/reopen"), Some(&other), Value::Null).await;
        assert_eq!(status, 200);
        assert_eq!(view["reopened_by"], "Other");
        assert!(view["reopened_at"].is_string());
        assert!(view["closed_at"].is_null());
        assert!(conn.query_row("SELECT ended_at FROM competitions WHERE id = ?1", [id], |r| r.get::<_, Option<String>>(0)).unwrap().is_none());
        let (status, _) = send(&app, Method::PUT, &format!("{url}/fixtures/{}/score", fx[0]), Some(&admin), json!({"a": 1, "b": 0})).await;
        assert_eq!(status, 200);
    }

    #[actix_web::test]
    async fn elo_recalculate_still_works_when_closed() {
        let (_guard, tmp) = db::test_env_db("ev_closed_elo");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, _fx, _s, _m) = scored_event(&app, &admin, &conn).await;
        send(&app, Method::POST, &format!("/events/{id}/close"), Some(&admin), Value::Null).await;
        let (status, _) = send(&app, Method::POST, "/elo/recalculate", Some(&admin), Value::Null).await;
        assert_eq!(status, 200);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM match_ratings"), 4);
    }

    /// Mint an event key for the event as admin; returns the plaintext key.
    async fn event_key(app: &impl actix_web::dev::Service<actix_http::Request, Response = ServiceResponse<BoxBody>, Error = actix_web::Error>, admin: &str, id: i64) -> String {
        let (status, body) = send(app, Method::POST, &format!("/events/{id}/key"), Some(admin), Value::Null).await;
        assert_eq!(status, 201);
        assert!(body["name"].as_str().unwrap().starts_with("Event: Kapustnica"), "{body}");
        let key = body["key"].as_str().unwrap().to_string();
        assert!(key.starts_with("tft_"));
        key
    }

    #[actix_web::test]
    async fn event_key_can_score_own_event() {
        let (_guard, tmp) = db::test_env_db("ev_key_score");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let (_, user) = create_key(&conn, "Usr", Role::User, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;
        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/key"), Some(&user), Value::Null).await;
        assert_eq!(status, 403, "key creation is admin-only");
        let key = event_key(&app, &admin, id).await;
        let second = event_key(&app, &admin, id).await;
        assert_ne!(key, second, "several keys per event");
        assert_eq!(count(&conn, &format!("SELECT COUNT(*) FROM api_keys WHERE event_id = {id} AND role = 'user'")), 2);

        let (status, _) = send(&app, Method::POST, &format!("/events/{id}/fixtures/{}/start", fx[0]), Some(&key), Value::Null).await;
        assert_eq!(status, 200);
        let (status, body) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[0]), Some(&key), json!({"a": 10, "b": 7})).await;
        assert_eq!(status, 200);
        assert_eq!(body["fixtures"][0]["result"], json!([10, 7]));
        let (status, _) = send(&app, Method::DELETE, &format!("/events/{id}/fixtures/{}", fx[0]), Some(&key), Value::Null).await;
        assert_eq!(status, 200);
        let (status, keys) = send(&app, Method::GET, "/keys", Some(&admin), Value::Null).await;
        assert_eq!(status, 200);
        assert!(keys.as_array().unwrap().iter().any(|k| k["event_id"] == id), "{keys}");
    }

    #[actix_web::test]
    async fn event_key_403_on_other_event() {
        let (_guard, tmp) = db::test_env_db("ev_key_other");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, _fx) = make_event(&app, &admin).await;
        let (other, other_fx) = make_event(&app, &admin).await;
        let key = event_key(&app, &admin, id).await;
        let (status, v) = send(&app, Method::PUT, &format!("/events/{other}/fixtures/{}/score", other_fx[0]), Some(&key), json!({"a": 1, "b": 0})).await;
        assert_eq!(status, 403);
        assert_eq!(v["error"], "This key can only enter scores for its event.");
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM matches"), 0);
    }

    #[actix_web::test]
    async fn event_key_403_on_other_write_routes() {
        let (_guard, tmp) = db::test_env_db("ev_key_routes");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, _fx) = make_event(&app, &admin).await;
        let key = event_key(&app, &admin, id).await;
        let (_, view) = send(&app, Method::GET, &format!("/events/{id}"), None, Value::Null).await;
        let team = view["teams"][0]["id"].as_i64().unwrap();
        let reqs: Vec<(Method, String, Value)> = vec![
            (Method::POST, "/sessions".into(), json!({"team1": ["Ann"], "team2": ["Bob"]})),
            (Method::POST, "/events".into(), setup()),
            (Method::POST, "/keys".into(), json!({"name": "Sneaky", "role": "admin"})),
            (Method::DELETE, format!("/competitions/{id}"), Value::Null),
            (Method::POST, "/players/1/merge".into(), json!({"into": 2})),
            (Method::POST, format!("/events/{id}/close"), Value::Null),
            (Method::POST, format!("/events/{id}/reopen"), Value::Null),
            (Method::POST, format!("/events/{id}/key"), Value::Null),
            (Method::PUT, format!("/events/{id}/teams/{team}/members"), json!({"players": ["X1", "X2"]})),
            (Method::PUT, format!("/events/{id}/teams"), json!({"teams": [["A1", "A2"], ["B1", "B2"]]})),
            (Method::POST, format!("/events/{id}/playoff"), json!({"size": 2, "best_of": 1})),
            (Method::POST, "/elo/recalculate".into(), Value::Null),
            (Method::POST, format!("/events/{id}/fixtures/1/score"), json!({"a": 1, "b": 0})),
            (Method::PUT, format!("/events/{id}/fixtures/1/start"), Value::Null),
            (Method::PUT, format!("/events/{id}/fixtures/1/score/"), json!({"a": 1, "b": 0})),
        ];
        for (method, path, body) in reqs {
            let (status, _) = send(&app, method.clone(), &path, Some(&key), body).await;
            assert_eq!(status, 403, "{method} {path}");
        }
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sessions"), 0);
    }

    #[actix_web::test]
    async fn deleting_event_revokes_its_key_and_keeps_the_row() {
        let (_guard, tmp) = db::test_env_db("ev_key_delete");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;
        let key = event_key(&app, &admin, id).await;
        let (status, _) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[0]), Some(&key), json!({"a": 10, "b": 8})).await;
        assert_eq!(status, 200);
        let (status, _) = send(&app, Method::DELETE, &format!("/competitions/{id}"), Some(&admin), Value::Null).await;
        assert_eq!(status, 200);
        assert_eq!(count(&conn, &format!("SELECT COUNT(*) FROM api_keys WHERE event_id = {id} AND revoked_at IS NOT NULL")), 1);
        let (status, v) = send(&app, Method::GET, "/sessions", Some(&key), Value::Null).await;
        assert_eq!(status, 200);
        let _ = v;
        let (status, v) = send(&app, Method::POST, "/sessions", Some(&key), json!({"team1": ["A"], "team2": ["B"]})).await;
        assert_eq!((status, v["error"].as_str().unwrap()), (401, "Invalid or revoked API key."));
    }

    #[actix_web::test]
    async fn event_key_reads_ok() {
        let (_guard, tmp) = db::test_env_db("ev_key_reads");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, _fx) = make_event(&app, &admin).await;
        let key = event_key(&app, &admin, id).await;
        for path in ["/events".to_string(), format!("/events/{id}"), "/sessions".to_string(), "/players".to_string()] {
            let (status, _) = send(&app, Method::GET, &path, Some(&key), Value::Null).await;
            assert_eq!(status, 200, "{path}");
        }
    }

    #[actix_web::test]
    async fn close_revokes_event_key() {
        let (_guard, tmp) = db::test_env_db("ev_key_close");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;
        let (other, _) = make_event(&app, &admin).await;
        let key = event_key(&app, &admin, id).await;
        let other_key = event_key(&app, &admin, other).await;
        send(&app, Method::POST, &format!("/events/{id}/close"), Some(&admin), Value::Null).await;
        let (status, v) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[0]), Some(&key), json!({"a": 1, "b": 0})).await;
        assert_eq!(status, 401);
        assert_eq!(v["error"], "Invalid or revoked API key.");
        let (status, v) = send(&app, Method::POST, &format!("/events/{id}/key"), Some(&admin), Value::Null).await;
        assert_eq!((status, v["error"].as_str().unwrap()), (409, "This event is closed."));
        let (status, v) = send(&app, Method::POST, "/events/99999/key", Some(&admin), Value::Null).await;
        assert_eq!((status, v["error"].as_str().unwrap()), (404, "Event #99999 does not exist."));
        let (status, _) = send(&app, Method::GET, "/sessions", Some(&other_key), Value::Null).await;
        assert_eq!(status, 200, "other event's key untouched");
        assert_eq!(count(&conn, &format!("SELECT COUNT(*) FROM api_keys WHERE event_id = {other} AND revoked_at IS NULL")), 1);
    }

    #[actix_web::test]
    async fn reopen_does_not_revive_key() {
        let (_guard, tmp) = db::test_env_db("ev_key_reopen");
        let conn = db::open(tmp.to_str().unwrap()).unwrap();
        let (_, admin) = create_key(&conn, "Adm", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (id, fx) = make_event(&app, &admin).await;
        let key = event_key(&app, &admin, id).await;
        send(&app, Method::POST, &format!("/events/{id}/close"), Some(&admin), Value::Null).await;
        send(&app, Method::POST, &format!("/events/{id}/reopen"), Some(&admin), Value::Null).await;
        let (status, _) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[0]), Some(&key), json!({"a": 1, "b": 0})).await;
        assert_eq!(status, 401);
        let fresh = event_key(&app, &admin, id).await;
        let (status, _) = send(&app, Method::PUT, &format!("/events/{id}/fixtures/{}/score", fx[0]), Some(&fresh), json!({"a": 1, "b": 0})).await;
        assert_eq!(status, 200);
    }
}
