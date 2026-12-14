use super::*;
use crate::auth::{ApiKeyRow, Role};

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateKey {
    /// Unique key name (1-50 characters).
    pub name: String,
    pub role: Role,
    /// Optional player this key belongs to.
    #[serde(default)]
    pub player_id: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CreateKeyResponse {
    pub key: ApiKeyRow,
    /// The plaintext key; shown only once.
    pub api_key: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ReissueKeyResponse {
    /// The new plaintext key; shown only once. The old one stops working.
    pub api_key: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct RevokeKeyResponse {
    pub revoked: i64,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct RecentQuery {
    /// Maximum entries (default 100, clamped to 1..=500).
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct MarkReviewed {
    pub ids: Vec<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MarkReviewedResponse {
    pub marked: usize,
}

#[utoipa::path(
    get,
    path = "/auth/me",
    security(("api_key" = [])),
    responses(
        (status = 200, description = "The key's identity, with the player it is linked to (if any)", body = AuthMe),
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
    )
)]
pub async fn auth_me(user: AuthUser) -> Result<HttpResponse, ApiError> {
    let conn = connect()?;
    let player_id = crate::auth::key_player_id(&conn, user.id).ctx("Failed to look up key")?;
    Ok(HttpResponse::Ok().json(AuthMe { user, player_id }))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AuthMe {
    #[serde(flatten)]
    pub user: AuthUser,
    /// The player this key is linked to, if any.
    pub player_id: Option<i64>,
}

#[utoipa::path(
    get,
    path = "/keys",
    security(("api_key" = [])),
    responses(
        (status = 200, description = "All API keys (never the key material)", body = [ApiKeyRow]),
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 403, description = "Admin key required", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn list_keys(user: AuthUser) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let conn = connect()?;
    let keys = crate::auth::list_keys(&conn).ctx("Failed to list keys")?;
    Ok(HttpResponse::Ok().json(keys))
}

#[utoipa::path(
    post,
    path = "/keys",
    security(("api_key" = [])),
    request_body = CreateKey,
    responses(
        (status = 201, description = "Created; the plaintext key is shown once", body = CreateKeyResponse),
        (status = 400, description = "Invalid name, duplicate name or unknown player", body = ErrorResponse),
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 403, description = "Admin key required", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn create_key(user: AuthUser, data: web::Json<CreateKey>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let mut conn = connect()?;
    // Write lock first, so two concurrent creates can't both pass the
    // duplicate-name check.
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .ctx("Failed to start transaction")?;
    let (key, api_key) = crate::auth::create_key(&tx, &data.name, data.role, data.player_id)?;
    tx.commit().ctx("Failed to save key")?;
    Ok(HttpResponse::Created().json(CreateKeyResponse { key, api_key }))
}

#[utoipa::path(
    post,
    path = "/keys/{id}/reissue",
    security(("api_key" = [])),
    params(("id" = i64, Path, description = "Key id")),
    responses(
        (status = 200, description = "New plaintext key; the old one stops working", body = ReissueKeyResponse),
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 403, description = "Admin key required", body = ErrorResponse),
        (status = 404, description = "Key not found or revoked", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn reissue_key(user: AuthUser, path: web::Path<i64>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let conn = connect()?;
    let api_key = crate::auth::reissue_key(&conn, path.into_inner())?;
    Ok(HttpResponse::Ok().json(ReissueKeyResponse { api_key }))
}

#[utoipa::path(
    delete,
    path = "/keys/{id}",
    security(("api_key" = [])),
    params(("id" = i64, Path, description = "Key id")),
    responses(
        (status = 200, description = "Key revoked", body = RevokeKeyResponse),
        (status = 400, description = "Cannot revoke the last active admin key", body = ErrorResponse),
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 403, description = "Admin key required", body = ErrorResponse),
        (status = 404, description = "Key not found or already revoked", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn revoke_key(user: AuthUser, path: web::Path<i64>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let conn = connect()?;
    let id = path.into_inner();
    crate::auth::revoke_key(&conn, id)?;
    Ok(HttpResponse::Ok().json(RevokeKeyResponse { revoked: id }))
}

#[utoipa::path(
    get,
    path = "/review/recent",
    security(("api_key" = [])),
    params(RecentQuery),
    responses(
        (status = 200, description = "Matches entered with user keys, newest first", body = [crate::review::RecentEntry]),
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 403, description = "Admin key required", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn review_recent(user: AuthUser, query: web::Query<RecentQuery>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let conn = connect()?;
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let entries = crate::review::recent(&conn, limit).ctx("Failed to load recent entries")?;
    Ok(HttpResponse::Ok().json(entries))
}

#[utoipa::path(
    post,
    path = "/review/matches",
    security(("api_key" = [])),
    request_body = MarkReviewed,
    responses(
        (status = 200, description = "Number of matches newly marked reviewed", body = MarkReviewedResponse),
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 403, description = "Admin key required", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn review_mark(user: AuthUser, data: web::Json<MarkReviewed>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let conn = connect()?;
    let marked = crate::review::mark_reviewed(&conn, &data.ids).ctx("Failed to mark matches reviewed")?;
    Ok(HttpResponse::Ok().json(MarkReviewedResponse { marked }))
}

#[cfg(test)]
mod tests {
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
        key: Option<&str>,
        body: Value,
    ) -> (u16, String) {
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
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    fn json_of(s: &str) -> Value {
        serde_json::from_str(s).unwrap_or(Value::Null)
    }

    #[actix_web::test]
    async fn me_returns_identity() {
        let (_g, path) = db::test_env_db("admin_me");
        let conn = db::open(path.to_str().unwrap()).unwrap();
        let (_, u1k) = create_key(&conn, "U1", Role::User, None).unwrap();
        let app = test_app().await;
        let (s, b) = send(&app, Method::GET, "/auth/me", Some(&u1k), json!({})).await;
        assert_eq!(s, 200);
        let v = json_of(&b);
        assert_eq!(v["name"], "U1");
        assert_eq!(v["role"], "user");
        assert_eq!(send(&app, Method::GET, "/auth/me", None, json!({})).await.0, 401);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn keys_admin_only_and_never_leak() {
        let (_g, path) = db::test_env_db("admin_keys");
        let conn = db::open(path.to_str().unwrap()).unwrap();
        let (_, ak) = create_key(&conn, "A", Role::Admin, None).unwrap();
        let (_, u1k) = create_key(&conn, "U1", Role::User, None).unwrap();
        let app = test_app().await;
        assert_eq!(send(&app, Method::GET, "/keys", Some(&u1k), json!({})).await.0, 403);
        assert_eq!(send(&app, Method::GET, "/keys", None, json!({})).await.0, 401);
        let (s, b) = send(&app, Method::POST, "/keys", Some(&ak), json!({"name": "N", "role": "user"})).await;
        assert_eq!(s, 201);
        let new_key = json_of(&b)["api_key"].as_str().unwrap().to_string();
        assert!(new_key.starts_with("tft_"));
        assert_eq!(send(&app, Method::GET, "/auth/me", Some(&new_key), json!({})).await.0, 200);
        let (s, body) = send(&app, Method::GET, "/keys", Some(&ak), json!({})).await;
        assert_eq!(s, 200);
        assert!(!body.contains(&new_key) && !body.contains(&ak));
        let has_hash = body.as_bytes().windows(64).any(|w| w.iter().all(|c| c.is_ascii_hexdigit()));
        assert!(!has_hash, "key hash leaked: {body}");
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn reissue_and_revoke_via_api() {
        let (_g, path) = db::test_env_db("admin_reissue");
        let conn = db::open(path.to_str().unwrap()).unwrap();
        let (a, ak) = create_key(&conn, "A", Role::Admin, None).unwrap();
        let (u1, u1k) = create_key(&conn, "U1", Role::User, None).unwrap();
        let app = test_app().await;
        let (s, b) = send(&app, Method::POST, &format!("/keys/{}/reissue", u1.id), Some(&ak), json!({})).await;
        assert_eq!(s, 200);
        let new_key = json_of(&b)["api_key"].as_str().unwrap().to_string();
        assert_eq!(send(&app, Method::GET, "/auth/me", Some(&u1k), json!({})).await.0, 401);
        assert_eq!(send(&app, Method::GET, "/auth/me", Some(&new_key), json!({})).await.0, 200);
        let (s, b) = send(&app, Method::DELETE, &format!("/keys/{}", u1.id), Some(&ak), json!({})).await;
        assert_eq!(s, 200);
        assert_eq!(json_of(&b)["revoked"], u1.id);
        assert_eq!(send(&app, Method::GET, "/auth/me", Some(&new_key), json!({})).await.0, 401);
        assert_eq!(send(&app, Method::DELETE, &format!("/keys/{}", a.id), Some(&ak), json!({})).await.0, 400);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn review_endpoints() {
        let (_g, path) = db::test_env_db("admin_review");
        let conn = db::open(path.to_str().unwrap()).unwrap();
        let (_, ak) = create_key(&conn, "A", Role::Admin, None).unwrap();
        let (_, u1k) = create_key(&conn, "U1", Role::User, None).unwrap();
        let app = test_app().await;
        let (s, b) = send(&app, Method::POST, "/sessions", Some(&u1k), json!({"team1": ["Alice"], "team2": ["Bob"]})).await;
        assert_eq!(s, 201);
        let sid = json_of(&b)["id"].as_i64().unwrap();
        let (s, b) = send(&app, Method::POST, &format!("/sessions/{sid}/matches"), Some(&u1k),
            json!({"team1": ["Alice"], "team2": ["Bob"], "score": {"team1": 5, "team2": 3}, "winner": 1})).await;
        assert_eq!(s, 201);
        let m = json_of(&b)["id"].as_i64().unwrap();

        assert_eq!(send(&app, Method::GET, "/review/recent", Some(&u1k), json!({})).await.0, 403);
        assert_eq!(send(&app, Method::POST, "/review/matches", Some(&u1k), json!({"ids": [m]})).await.0, 403);
        let (s, b) = send(&app, Method::GET, "/review/recent?limit=9999", Some(&ak), json!({})).await;
        assert_eq!(s, 200);
        let v = json_of(&b);
        assert_eq!(v[0]["match_id"], m);
        assert_eq!(v[0]["reviewed"], false);
        let (s, b) = send(&app, Method::POST, "/review/matches", Some(&ak), json!({"ids": [m]})).await;
        assert_eq!(s, 200);
        assert_eq!(json_of(&b), json!({"marked": 1}));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn openapi_declares_security() {
        let app = test_app().await;
        let (s, b) = send(&app, Method::GET, "/openapi.json", None, json!({})).await;
        assert_eq!(s, 200);
        let v = json_of(&b);
        assert_eq!(v["components"]["securitySchemes"]["api_key"]["scheme"], "bearer");
        assert!(v["paths"]["/sessions"]["post"]["security"].is_array());
        assert!(v["paths"]["/sessions"]["get"]["security"].is_null());
        assert!(v["paths"]["/elo/predict"]["post"]["security"].is_null());
        assert!(v["paths"]["/keys/{id}"]["delete"]["security"].is_array());
    }
}
