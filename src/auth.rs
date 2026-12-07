//! Per-user API keys: generation, hashing, lookup and lifecycle. Only the
//! SHA-256 hash of a key is stored; the plaintext is returned once, on create
//! or reissue.

use crate::api_error::ApiError;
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
            KeyError::DuplicateName => f.write_str("A key with that name already exists."),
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

pub fn create_key(
    conn: &Connection,
    name: &str,
    role: Role,
    player_id: Option<i64>,
) -> Result<(ApiKeyRow, String), KeyError> {
    let name = name.trim();
    let len = name.chars().count();
    if len == 0 || len > 50 {
        return Err(KeyError::InvalidName("Name must be 1-50 characters.".into()));
    }
    let dup: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM api_keys WHERE revoked_at IS NULL AND LOWER(name) = LOWER(?1))",
        [name],
        |r| r.get(0),
    )?;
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
        "INSERT INTO api_keys (name, role, player_id, key_hash, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![name, role.as_str(), player_id, hash_key(&key), now()],
    )?;
    let id = conn.last_insert_rowid();
    let row = list_keys(conn)?.into_iter().find(|k| k.id == id).ok_or(KeyError::NotFound)?;
    Ok((row, key))
}

pub fn resolve_key(conn: &Connection, presented: &str) -> rusqlite::Result<Option<AuthUser>> {
    conn.query_row(
        "SELECT id, name, role FROM api_keys WHERE key_hash = ?1 AND revoked_at IS NULL",
        [hash_key(presented)],
        |r| {
            Ok(AuthUser {
                id: r.get(0)?,
                name: r.get(1)?,
                role: Role::from_db(&r.get::<_, String>(2)?),
            })
        },
    )
    .optional()
}

/// Active keys first, then revoked; by name within each group.
pub fn list_keys(conn: &Connection) -> rusqlite::Result<Vec<ApiKeyRow>> {
    let mut stmt = conn.prepare(
        "SELECT k.id, k.name, k.role, k.player_id, p.name, k.created_at, k.revoked_at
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

    #[test]
    fn can_modify_rules() {
        let user = AuthUser { id: 5, name: "u".into(), role: Role::User };
        assert!(user.can_modify(Some(5)));
        assert!(!user.can_modify(Some(6)));
        assert!(!user.can_modify(None));
        assert!(user.require_admin().is_err());
        let admin = AuthUser { id: 1, name: "a".into(), role: Role::Admin };
        assert!(admin.can_modify(Some(5)) && admin.can_modify(Some(6)) && admin.can_modify(None));
        assert!(admin.require_admin().is_ok());
    }
}
