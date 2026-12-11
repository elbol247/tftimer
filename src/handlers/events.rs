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
