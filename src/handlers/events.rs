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
    let conn = connect()?;
    let view = store::load_event(&conn, id, &competitions::now_string())?.ok_or_else(|| event_missing(id))?;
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
    let view = store::load_event(conn, id, &competitions::now_string())?.ok_or_else(|| event_missing(id))?;
    Ok(HttpResponse::Ok().json(view))
}

/// `POST /events/{id}/fixtures/{fid}/start` (admin): create the fixture's
/// session if it has none; calling it again changes nothing.
pub async fn start_fixture(user: AuthUser, path: web::Path<(i64, i64)>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let (id, fid) = path.into_inner();
    let mut conn = connect()?;
    store::ensure_session(&mut conn, id, fid, user.id, &competitions::now_string())?;
    fresh_view(&conn, id)
}

/// `PUT /events/{id}/fixtures/{fid}/score` (admin): enter or change a score.
pub async fn put_fixture_score(
    user: AuthUser,
    path: web::Path<(i64, i64)>,
    body: web::Json<FixtureScore>,
) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let (id, fid) = path.into_inner();
    let body = body.into_inner();
    let mut conn = connect()?;
    store::score_fixture(&mut conn, id, fid, user.id, (body.a, body.b), body.game, &competitions::now_string())?;
    fresh_view(&conn, id)
}

/// `DELETE /events/{id}/fixtures/{fid}` (admin): delete the fixture's session
/// and matches; the fixture is unplayed again.
pub async fn delete_fixture(user: AuthUser, path: web::Path<(i64, i64)>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let (id, fid) = path.into_inner();
    let mut conn = connect()?;
    store::delete_fixture_result(&mut conn, id, fid)?;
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
        assert!(count(&conn, "SELECT duration_s FROM sessions") > 0);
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
}
