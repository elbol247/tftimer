use rusqlite::{Connection, Result};
use crate::models::Player;

/// Open (and create if needed) the SQLite database at the given path,
/// ensuring the schema exists.
pub fn open(path: &str) -> Result<Connection> {
    let conn = Connection::open(path)?;
    init_schema(&conn)?;
    migrate_make_duration_nullable(&conn)?;
    Ok(conn)
}

fn init_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS players (
            id   INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL UNIQUE
        );

        CREATE TABLE IF NOT EXISTS sessions (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            started_at  TEXT NOT NULL,
            duration_s  INTEGER
        );

        CREATE TABLE IF NOT EXISTS session_players (
            session_id INTEGER NOT NULL,
            player_id  INTEGER NOT NULL,
            PRIMARY KEY (session_id, player_id),
            FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE,
            FOREIGN KEY (player_id)  REFERENCES players(id)
        );

        CREATE TABLE IF NOT EXISTS matches (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id  INTEGER NOT NULL,
            team1_score INTEGER,
            team2_score INTEGER,
            winner      INTEGER,  -- 1 = team1, 2 = team2, NULL = unknown/draw
            FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS match_players (
            match_id    INTEGER NOT NULL,
            player_id   INTEGER NOT NULL,
            team        INTEGER NOT NULL,  -- 1 or 2
            PRIMARY KEY (match_id, player_id),
            FOREIGN KEY (match_id)  REFERENCES matches(id) ON DELETE CASCADE,
            FOREIGN KEY (player_id) REFERENCES players(id)
        );
        "#,
    )
}

/// Migrate a legacy schema where `sessions.duration_s` was NOT NULL.
/// SQLite cannot alter a column's nullability in place, so rebuild the
/// table when needed. No-op for already-migrated databases.
fn migrate_make_duration_nullable(conn: &Connection) -> Result<()> {
    let not_null: bool = conn
        .query_row(
            "SELECT 1 FROM pragma_table_info('sessions') WHERE name = 'duration_s' AND notnull = 1",
            [],
            |_| Ok(true),
        )
        .unwrap_or(false);
    if !not_null {
        return Ok(());
    }
    conn.execute_batch(
        r#"
        BEGIN;
        CREATE TABLE sessions_new (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            started_at  TEXT NOT NULL,
            duration_s  INTEGER
        );
        INSERT INTO sessions_new (id, started_at, duration_s)
            SELECT id, started_at, duration_s FROM sessions;
        DROP TABLE sessions;
        ALTER TABLE sessions_new RENAME TO sessions;
        COMMIT;
        "#,
    )
}

pub fn session_exists(conn: &Connection, session_id: i64) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sessions WHERE id = ?1",
        [session_id],
        |r| r.get(0),
    )?;
    Ok(count > 0)
}

pub fn get_session_teams(
    conn: &Connection,
    session_id: i64,
) -> Result<(Vec<Player>, Vec<Player>)> {
    // Team composition is stored per-match in match_players. The session's
    // teams are taken from the FIRST match of the session (the authoritative
    // source for who played on which side).
    let mut first_match_stmt = conn.prepare(
        "SELECT id FROM matches WHERE session_id = ?1 ORDER BY id LIMIT 1",
    )?;
    let first_match_id: Option<i64> = first_match_stmt
        .query_row([session_id], |r| r.get(0))
        .ok();

    if let Some(match_id) = first_match_id {
        let team1 = players_in_match(conn, match_id, 1)?;
        let team2 = players_in_match(conn, match_id, 2)?;
        if !team1.is_empty() || !team2.is_empty() {
            return Ok((team1, team2));
        }
    }

    // Fallback: no matches yet. Split session_players into two halves so the
    // session at least shows its participants. This is a last resort.
    let mut players_stmt = conn.prepare(
        "SELECT p.id, p.name FROM session_players sp
         JOIN players p ON p.id = sp.player_id
         WHERE sp.session_id = ?1 ORDER BY sp.player_id",
    )?;
    let all_players: Vec<Player> = players_stmt
        .query_map([session_id], |row| {
            Ok(Player { id: row.get(0)?, name: row.get(1)? })
        })?
        .collect::<Result<Vec<_>>>()?;

    let mid = all_players.len() / 2;
    let team1: Vec<Player> = all_players[..mid.min(all_players.len())].to_vec();
    let team2: Vec<Player> = all_players[mid.min(all_players.len())..].to_vec();
    Ok((team1, team2))
}

/// Players on a given team within a match, in insertion order.
fn players_in_match(
    conn: &Connection,
    match_id: i64,
    team: i64,
) -> Result<Vec<Player>> {
    let mut stmt = conn.prepare(
        "SELECT p.id, p.name FROM match_players mp
         JOIN players p ON p.id = mp.player_id
         WHERE mp.match_id = ?1 AND mp.team = ?2 ORDER BY mp.rowid",
    )?;
    let players = stmt
        .query_map((match_id, team), |row| {
            Ok(Player { id: row.get(0)?, name: row.get(1)? })
        })?
        .collect::<Result<Vec<_>>>()?;
    Ok(players)
}
