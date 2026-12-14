//! Per-user API keys: generation, hashing, lookup and lifecycle. Only the
//! SHA-256 hash of a key is stored; the plaintext is returned once, on create
//! or reissue.

use crate::api_error::ApiError;
use actix_web::body::BoxBody;
use actix_web::dev::{ServiceRequest, ServiceResponse};
use actix_web::http::Method;
use actix_web::middleware::Next;
use actix_web::{FromRequest, HttpMessage, HttpRequest, ResponseError};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt::Write;
use utoipa::ToSchema;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Admin,
}

impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Admin => "admin",
        }
    }

    fn from_db(s: &str) -> Role {
        if s == "admin" { Role::Admin } else { Role::User }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AuthUser {
    pub id: i64,
    pub name: String,
    pub role: Role,
    /// Set for an event-scoped key: it may only enter scores for this event.
    pub event_id: Option<i64>,
}

impl AuthUser {
    pub fn is_admin(&self) -> bool {
        self.role == Role::Admin
    }

    pub fn require_admin(&self) -> Result<(), ApiError> {
        if self.is_admin() {
            Ok(())
        } else {
            Err(ApiError::Forbidden("Admin key required.".into()))
        }
    }

    /// Admins may modify anything; users only rows they own.
    pub fn can_modify(&self, owner: Option<i64>) -> bool {
        self.is_admin() || owner == Some(self.id)
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ApiKeyRow {
    pub id: i64,
    pub name: String,
    pub role: Role,
    pub player_id: Option<i64>,
    pub player_name: Option<String>,
    pub created_at: String,
    pub revoked_at: Option<String>,
    /// The event an event-scoped key belongs to.
    pub event_id: Option<i64>,
}

#[derive(Debug)]
pub enum KeyError {
    InvalidName(String),
    DuplicateName,
    UnknownPlayer,
    NotFound,
    LastAdmin,
    Db(rusqlite::Error),
}

impl From<rusqlite::Error> for KeyError {
    fn from(e: rusqlite::Error) -> Self {
        KeyError::Db(e)
    }
}

impl std::fmt::Display for KeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeyError::InvalidName(m) => f.write_str(m),
            KeyError::DuplicateName => f.write_str(
                "A key with that name already exists. Use a different name (e.g. add a suffix), or revoke the old key first.",
            ),
            KeyError::UnknownPlayer => f.write_str("Unknown player."),
            KeyError::NotFound => f.write_str("Key not found."),
            KeyError::LastAdmin => f.write_str("Cannot revoke the last active admin key."),
            KeyError::Db(e) => write!(f, "Database error: {e}"),
        }
    }
}

impl From<KeyError> for ApiError {
    fn from(e: KeyError) -> Self {
        let msg = e.to_string();
        match e {
            KeyError::NotFound => ApiError::NotFound(msg),
            KeyError::Db(_) => ApiError::Internal(msg),
            _ => ApiError::BadRequest(msg),
        }
    }
}

fn now() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// `tft_` + 64 lowercase hex chars (32 CSPRNG bytes).
pub fn generate_key() -> String {
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).expect("OS random source unavailable");
    format!("tft_{}", hex(&buf))
}

/// SHA-256 lowercase hex of the trimmed key.
pub fn hash_key(key: &str) -> String {
    hex(&Sha256::digest(key.trim().as_bytes()))
}

/// The player an API key is linked to, if any.
pub fn key_player_id(conn: &Connection, key_id: i64) -> rusqlite::Result<Option<i64>> {
    Ok(conn
        .query_row("SELECT player_id FROM api_keys WHERE id = ?1", [key_id], |r| r.get(0))
        .optional()?
        .flatten())
}

pub fn create_key(
    conn: &Connection,
    name: &str,
    role: Role,
    player_id: Option<i64>,
) -> Result<(ApiKeyRow, String), KeyError> {
    create_key_scoped(conn, name, role, player_id, None)
}

/// Like `create_key`, optionally scoped to one event (`event_id`).
pub fn create_key_scoped(
    conn: &Connection,
    name: &str,
    role: Role,
    player_id: Option<i64>,
    event_id: Option<i64>,
) -> Result<(ApiKeyRow, String), KeyError> {
    let name = name.trim();
    let len = name.chars().count();
    if len == 0 || len > 50 {
        return Err(KeyError::InvalidName("Name must be 1-50 characters.".into()));
    }
    // Fold case in Rust: SQLite's LOWER() only handles ASCII ("Šimon" vs "šimon").
    let wanted = name.to_lowercase();
    let mut stmt = conn.prepare("SELECT name FROM api_keys WHERE revoked_at IS NULL")?;
    let dup = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .iter()
        .any(|n| n.to_lowercase() == wanted);
    drop(stmt);
    if dup {
        return Err(KeyError::DuplicateName);
    }
    if let Some(pid) = player_id {
        let known: bool =
            conn.query_row("SELECT EXISTS(SELECT 1 FROM players WHERE id = ?1)", [pid], |r| r.get(0))?;
        if !known {
            return Err(KeyError::UnknownPlayer);
        }
    }
    let key = generate_key();
    conn.execute(
        "INSERT INTO api_keys (name, role, player_id, key_hash, created_at, event_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![name, role.as_str(), player_id, hash_key(&key), now(), event_id],
    )?;
    let id = conn.last_insert_rowid();
    let row = list_keys(conn)?.into_iter().find(|k| k.id == id).ok_or(KeyError::NotFound)?;
    Ok((row, key))
}

pub fn resolve_key(conn: &Connection, presented: &str) -> rusqlite::Result<Option<AuthUser>> {
    conn.query_row(
        "SELECT id, name, role, event_id FROM api_keys WHERE key_hash = ?1 AND revoked_at IS NULL",
        [hash_key(presented)],
        |r| {
            Ok(AuthUser {
                id: r.get(0)?,
                name: r.get(1)?,
                role: Role::from_db(&r.get::<_, String>(2)?),
                event_id: r.get(3)?,
            })
        },
    )
    .optional()
}

/// Active keys first, then revoked; by name within each group.
pub fn list_keys(conn: &Connection) -> rusqlite::Result<Vec<ApiKeyRow>> {
    let mut stmt = conn.prepare(
        "SELECT k.id, k.name, k.role, k.player_id, p.name, k.created_at, k.revoked_at, k.event_id
         FROM api_keys k LEFT JOIN players p ON p.id = k.player_id
         ORDER BY k.revoked_at IS NOT NULL, LOWER(k.name), k.id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ApiKeyRow {
            id: r.get(0)?,
            name: r.get(1)?,
            role: Role::from_db(&r.get::<_, String>(2)?),
            player_id: r.get(3)?,
            player_name: r.get(4)?,
            created_at: r.get(5)?,
            revoked_at: r.get(6)?,
            event_id: r.get(7)?,
        })
    })?;
    rows.collect()
}

pub fn reissue_key(conn: &Connection, id: i64) -> Result<String, KeyError> {
    let key = generate_key();
    let n = conn.execute(
        "UPDATE api_keys SET key_hash = ?1 WHERE id = ?2 AND revoked_at IS NULL",
        params![hash_key(&key), id],
    )?;
    if n == 0 {
        return Err(KeyError::NotFound);
    }
    Ok(key)
}

pub fn revoke_key(conn: &Connection, id: i64) -> Result<(), KeyError> {
    // One statement, so the last-admin check and the revoke are atomic even
    // with concurrent requests on separate connections.
    let n = conn.execute(
        "UPDATE api_keys SET revoked_at = ?1
         WHERE id = ?2 AND revoked_at IS NULL
           AND (role <> 'admin'
                OR (SELECT COUNT(*) FROM api_keys WHERE role = 'admin' AND revoked_at IS NULL) > 1)",
        params![now(), id],
    )?;
    if n > 0 {
        return Ok(());
    }
    let active: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM api_keys WHERE id = ?1 AND revoked_at IS NULL)",
        [id],
        |r| r.get(0),
    )?;
    Err(if active { KeyError::LastAdmin } else { KeyError::NotFound })
}

/// Public without a key: every read, plus the stateless Elo prediction.
pub fn requires_key(method: &Method, path: &str) -> bool {
    !(matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
        || (*method == Method::POST && matches!(path, "/elo/predict" | "/teams/balance")))
}

/// The only writes an event-scoped key may make: start, score or delete a
/// fixture of its own event. Exact segment match on the path (no query
/// string): `events/{event_id}/fixtures/{digits}/start|score` or
/// `events/{event_id}/fixtures/{digits}`.
pub fn event_key_allows(event_id: i64, method: &Method, path: &str) -> bool {
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let segs: Vec<&str> = rest.split('/').collect();
    let (events, id, fixtures, fixture, action) = match segs.as_slice() {
        [a, b, c, d] => (*a, *b, *c, *d, None),
        [a, b, c, d, e] => (*a, *b, *c, *d, Some(*e)),
        _ => return false,
    };
    if events != "events" || fixtures != "fixtures" || !digits(id) || !digits(fixture) {
        return false;
    }
    if id.parse::<i64>().ok() != Some(event_id) {
        return false;
    }
    match action {
        Some("start") => *method == Method::POST,
        Some("score") => *method == Method::PUT,
        None => *method == Method::DELETE,
        Some(_) => false,
    }
}

/// Request extension: a key was presented but did not resolve.
struct InvalidKey;

enum Presented<'a> {
    Missing,
    Key(&'a str),
    Malformed,
}

/// `Authorization: Bearer <key>`; the scheme is case-insensitive.
fn parse_authorization(req: &ServiceRequest) -> Presented<'_> {
    let Some(value) = req.headers().get("authorization") else {
        return Presented::Missing;
    };
    let Ok(value) = value.to_str() else {
        return Presented::Malformed;
    };
    match value.trim().split_once(char::is_whitespace) {
        Some((scheme, key)) if scheme.eq_ignore_ascii_case("bearer") && !key.trim().is_empty() => {
            Presented::Key(key.trim())
        }
        _ => Presented::Malformed,
    }
}

/// Middleware: resolve the presented key into an `AuthUser` extension, and
/// reject protected requests that have no valid key. An invalid key on a
/// public request is ignored (the request proceeds anonymously).
pub async fn gate(
    req: ServiceRequest,
    next: Next<impl actix_web::body::MessageBody + 'static>,
) -> Result<ServiceResponse<BoxBody>, actix_web::Error> {
    let protected = requires_key(req.method(), req.path());
    let (user, missing) = match parse_authorization(&req) {
        Presented::Key(key) => {
            // Off the async worker: the lookup may wait on the SQLite lock.
            let key = key.to_string();
            let looked_up = actix_web::web::block(move || {
                crate::handlers::connect()
                    .map_err(|e| e.to_string())
                    .and_then(|conn| resolve_key(&conn, &key).map_err(|e| e.to_string()))
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
            match looked_up {
                Ok(user) => (user, false),
                Err(_) if !protected => (None, false),
                Err(e) => {
                    return Ok(req.into_response(
                        ApiError::Unavailable(format!("Could not check API key: {e}")).error_response(),
                    ));
                }
            }
        }
        Presented::Missing => (None, true),
        Presented::Malformed => (None, false),
    };
    match user {
        Some(user) => {
            if protected
                && let Some(event) = user.event_id
                && !event_key_allows(event, req.method(), req.path())
            {
                return Ok(req.into_response(
                    ApiError::Forbidden("This key can only enter scores for its event.".into()).error_response(),
                ));
            }
            req.extensions_mut().insert(user);
        }
        None if protected => {
            let msg = if missing {
                "API key required. Sign in with your key."
            } else {
                "Invalid or revoked API key."
            };
            return Ok(req.into_response(ApiError::Unauthorized(msg.into()).error_response()));
        }
        None => {
            if !missing {
                req.extensions_mut().insert(InvalidKey);
            }
        }
    }
    Ok(next.call(req).await?.map_into_boxed_body())
}

impl FromRequest for AuthUser {
    type Error = ApiError;
    type Future = std::future::Ready<Result<Self, ApiError>>;

    fn from_request(req: &HttpRequest, _: &mut actix_web::dev::Payload) -> Self::Future {
        let ext = req.extensions();
        std::future::ready(ext.get::<AuthUser>().cloned().ok_or_else(|| {
            let msg = if ext.get::<InvalidKey>().is_some() {
                "Invalid or revoked API key."
            } else {
                "API key required. Sign in with your key."
            };
            ApiError::Unauthorized(msg.into())
        }))
    }
}

/// Test app: the real routes behind the real gate.
#[cfg(test)]
pub async fn test_app() -> impl actix_web::dev::Service<
    actix_http::Request,
    Response = ServiceResponse<BoxBody>,
    Error = actix_web::Error,
> {
    use actix_web::{middleware, test, App};
    test::init_service(
        App::new()
            .wrap(middleware::from_fn(gate))
            .configure(crate::api_error::extractor_errors)
            .configure(crate::routes),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn done(path: std::path::PathBuf, conn: Connection) {
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn generated_key_format() {
        let k = generate_key();
        assert!(k.starts_with("tft_"));
        assert_eq!(k.len(), 68);
        assert!(k[4..].chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
        assert_ne!(k, generate_key());
    }

    #[test]
    fn create_then_resolve() {
        let (path, conn) = db::open_temp("auth_create");
        let (row, plain) = create_key(&conn, "Alice", Role::User, None).unwrap();
        assert_eq!(row.name, "Alice");
        let u = resolve_key(&conn, &plain).unwrap().unwrap();
        assert_eq!(u.name, "Alice");
        assert_eq!(u.role, Role::User);
        assert!(resolve_key(&conn, &format!("  {plain}\n")).unwrap().is_some());
        assert!(resolve_key(&conn, &format!("tft_{}", "0".repeat(64))).unwrap().is_none());
        let stored: String = conn
            .query_row("SELECT key_hash FROM api_keys WHERE id = ?1", [row.id], |r| r.get(0))
            .unwrap();
        assert_ne!(stored, plain);
        assert_eq!(stored, hash_key(&plain));
        done(path, conn);
    }

    #[test]
    fn create_rejects_bad_names() {
        let (path, conn) = db::open_temp("auth_names");
        for bad in ["", "   ", &"x".repeat(51)] {
            assert!(matches!(create_key(&conn, bad, Role::User, None), Err(KeyError::InvalidName(_))));
        }
        let (alice, _) = create_key(&conn, "Alice", Role::User, None).unwrap();
        assert!(matches!(create_key(&conn, "alice", Role::User, None), Err(KeyError::DuplicateName)));
        revoke_key(&conn, alice.id).unwrap();
        assert!(create_key(&conn, "alice", Role::User, None).is_ok());
        assert!(matches!(create_key(&conn, "Zed", Role::User, Some(999)), Err(KeyError::UnknownPlayer)));
        done(path, conn);
    }

    #[test]
    fn reissue_keeps_identity() {
        let (path, conn) = db::open_temp("auth_reissue");
        let (bob, old) = create_key(&conn, "Bob", Role::User, None).unwrap();
        let new = reissue_key(&conn, bob.id).unwrap();
        assert!(resolve_key(&conn, &old).unwrap().is_none());
        assert_eq!(resolve_key(&conn, &new).unwrap().unwrap().id, bob.id);
        assert!(matches!(reissue_key(&conn, 999), Err(KeyError::NotFound)));
        done(path, conn);
    }

    #[test]
    fn revoke_and_last_admin() {
        let (path, conn) = db::open_temp("auth_revoke");
        let (a, a_key) = create_key(&conn, "A", Role::Admin, None).unwrap();
        assert!(matches!(revoke_key(&conn, a.id), Err(KeyError::LastAdmin)));
        create_key(&conn, "B", Role::Admin, None).unwrap();
        revoke_key(&conn, a.id).unwrap();
        assert!(resolve_key(&conn, &a_key).unwrap().is_none());
        let listed = list_keys(&conn).unwrap();
        assert!(listed.iter().find(|k| k.id == a.id).unwrap().revoked_at.is_some());
        assert_eq!(listed.last().unwrap().id, a.id, "revoked keys sort last");
        assert!(matches!(revoke_key(&conn, a.id), Err(KeyError::NotFound)));
        assert!(matches!(reissue_key(&conn, a.id), Err(KeyError::NotFound)));
        done(path, conn);
    }

    use actix_web::test as awtest;

    #[test]
    fn requires_key_table() {
        assert!(!requires_key(&Method::GET, "/sessions"));
        assert!(!requires_key(&Method::HEAD, "/sessions"));
        assert!(!requires_key(&Method::OPTIONS, "/sessions"));
        assert!(!requires_key(&Method::POST, "/elo/predict"));
        assert!(!requires_key(&Method::POST, "/teams/balance"));
        for (m, p) in PROTECTED {
            assert!(requires_key(&m, p), "{m} {p}");
        }
    }

    const PROTECTED: [(Method, &str); 14] = [
        (Method::POST, "/sessions"),
        (Method::PATCH, "/sessions/1"),
        (Method::PUT, "/sessions/1/lineup"),
        (Method::PUT, "/sessions/1/tournament"),
        (Method::POST, "/sessions/1/matches"),
        (Method::PUT, "/sessions/1/matches/2"),
        (Method::DELETE, "/sessions/1/matches/2"),
        (Method::POST, "/elo/recalculate"),
        (Method::PUT, "/players/1/position"),
        (Method::PUT, "/teams/weights"),
        (Method::DELETE, "/teams/weights"),
        (Method::POST, "/competitions"),
        (Method::PATCH, "/competitions/1"),
        (Method::DELETE, "/competitions/1"),
    ];

    const SESSION_BODY: &str = r#"{"team1":["Alice"],"team2":["Bob"]}"#;

    async fn send(
        app: &impl actix_web::dev::Service<
            actix_http::Request,
            Response = ServiceResponse<BoxBody>,
            Error = actix_web::Error,
        >,
        method: Method,
        path: &str,
        auth: Option<&str>,
        body: &str,
    ) -> (u16, serde_json::Value) {
        let mut req = awtest::TestRequest::default()
            .method(method)
            .uri(path)
            .insert_header(("content-type", "application/json"))
            .set_payload(body.to_string());
        if let Some(a) = auth {
            req = req.insert_header(("authorization", a));
        }
        let resp = awtest::call_service(app, req.to_request()).await;
        let status = resp.status().as_u16();
        let bytes = actix_web::body::to_bytes(resp.into_body()).await.unwrap_or_default();
        (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
    }

    #[actix_web::test]
    async fn writes_without_key_are_401() {
        let (_g, path) = db::test_env_db("auth_401");
        let app = test_app().await;
        for (m, p) in PROTECTED {
            for body in ["{}", SESSION_BODY] {
                let (status, v) = send(&app, m.clone(), p, None, body).await;
                assert_eq!(status, 401, "{m} {p}");
                assert_eq!(v["error"], "API key required. Sign in with your key.");
            }
        }
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn garbage_and_revoked_keys_are_401() {
        let (_g, path) = db::test_env_db("auth_garbage");
        let conn = db::open(path.to_str().unwrap()).unwrap();
        let (row, key) = create_key(&conn, "Alice", Role::User, None).unwrap();
        let app = test_app().await;

        let (s, v) = send(&app, Method::POST, "/sessions", Some("Bearer nope"), SESSION_BODY).await;
        assert_eq!(s, 401);
        assert_eq!(v["error"], "Invalid or revoked API key.");
        let (s, _) = send(&app, Method::POST, "/sessions", Some(&key), SESSION_BODY).await;
        assert_eq!(s, 401, "scheme required");

        let (s, _) = send(&app, Method::POST, "/sessions", Some(&format!("bearer {key}")), SESSION_BODY).await;
        assert_eq!(s, 201, "lowercase scheme accepted");

        revoke_key(&conn, row.id).unwrap();
        let (s, _) = send(&app, Method::POST, "/sessions", Some(&format!("Bearer {key}")), SESSION_BODY).await;
        assert_eq!(s, 401);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn get_with_invalid_key_says_invalid_not_required() {
        let (_g, path) = db::test_env_db("auth_me_invalid");
        let app = test_app().await;
        let (s, v) = send(&app, Method::GET, "/auth/me", Some("Bearer tft_wrong"), "").await;
        assert_eq!(s, 401);
        assert_eq!(v["error"], "Invalid or revoked API key.");
        let (s, v) = send(&app, Method::GET, "/auth/me", None, "").await;
        assert_eq!(s, 401);
        assert_eq!(v["error"], "API key required. Sign in with your key.");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn duplicate_names_fold_unicode_case_and_hint() {
        let (path, conn) = db::open_temp("auth_unicode_dup");
        create_key(&conn, "Šimon", Role::User, None).unwrap();
        let err = create_key(&conn, "šimon", Role::User, None).unwrap_err();
        assert!(matches!(err, KeyError::DuplicateName));
        let msg = err.to_string();
        assert_eq!(
            msg,
            "A key with that name already exists. Use a different name (e.g. add a suffix), or revoke the old key first."
        );
        done(path, conn);
    }

    #[actix_web::test]
    async fn reads_stay_public() {
        let (_g, path) = db::test_env_db("auth_reads");
        let conn = db::open(path.to_str().unwrap()).unwrap();
        let (row, key) = create_key(&conn, "Alice", Role::User, None).unwrap();
        revoke_key(&conn, row.id).unwrap();
        let app = test_app().await;

        let (s, _) = send(&app, Method::GET, "/sessions", None, "").await;
        assert_eq!(s, 200);
        let (s, _) = send(&app, Method::GET, "/sessions", Some(&format!("Bearer {key}")), "").await;
        assert_eq!(s, 200);
        let (s, _) = send(&app, Method::POST, "/elo/predict", None, r#"{"team1":[1],"team2":[2]}"#).await;
        assert_ne!(s, 401);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn event_key_allows_unit() {
        let (post, put, del, get) = (Method::POST, Method::PUT, Method::DELETE, Method::GET);
        assert!(event_key_allows(1, &post, "/events/1/fixtures/3/start"));
        assert!(event_key_allows(1, &put, "/events/1/fixtures/3/score"));
        assert!(event_key_allows(1, &del, "/events/1/fixtures/3"));
        assert!(event_key_allows(1, &put, "/events/01/fixtures/3/score"));
        assert!(!event_key_allows(1, &put, "/events/12/fixtures/3/score"));
        assert!(!event_key_allows(12, &put, "/events/1/fixtures/3/score"));
        assert!(!event_key_allows(1, &put, "/events/01x/fixtures/3/score"));
        assert!(!event_key_allows(1, &put, "/events/1/fixtures/3/score/"));
        assert!(!event_key_allows(1, &put, "/events/1/fixtures/3/score/x"));
        assert!(!event_key_allows(1, &put, "//events/1/fixtures/3/score"));
        assert!(!event_key_allows(1, &put, "/events/1/fixtures//score"));
        assert!(!event_key_allows(1, &put, "/events/1/fixtures/x/score"));
        assert!(!event_key_allows(1, &put, "/events/1/fixtures/-3/score"));
        assert!(!event_key_allows(1, &put, "/events/1/fixtures/3/start"), "method mismatch");
        assert!(!event_key_allows(1, &post, "/events/1/fixtures/3/score"));
        assert!(!event_key_allows(1, &get, "/events/1/fixtures/3"));
        assert!(!event_key_allows(1, &del, "/events/1/fixtures/3/"));
        assert!(!event_key_allows(1, &post, "/events/1/close"));
        assert!(!event_key_allows(1, &post, "/events"));
        assert!(!event_key_allows(1, &post, "/sessions"));
    }

    #[test]
    fn can_modify_rules() {
        let user = AuthUser { id: 5, name: "u".into(), role: Role::User, event_id: None };
        assert!(user.can_modify(Some(5)));
        assert!(!user.can_modify(Some(6)));
        assert!(!user.can_modify(None));
        assert!(user.require_admin().is_err());
        let admin = AuthUser { id: 1, name: "a".into(), role: Role::Admin, event_id: None };
        assert!(admin.can_modify(Some(5)) && admin.can_modify(Some(6)) && admin.can_modify(None));
        assert!(admin.require_admin().is_ok());
    }
}
