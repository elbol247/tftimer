use rusqlite::{Connection, Result};
use crate::models::Player;
use std::fs;
use std::path::Path;
use std::sync::Once;

/// Guards the auto-backup so it runs at most once per process. `open()` is
/// called on every binary start (server, `cargo test`, CLI), so without this
/// guard a long-running server would snapshot the DB on *every* API call that
/// reconnects. One snapshot per process start is the right granularity.
static BACKUP_GUARD: Once = Once::new();

/// Before `open()` does anything that could mutate `tftimer.db` (schema init,
/// migrations, or the caller's subsequent writes), take a timestamped copy
/// of the existing file. This is a safety net: it guarantees a recoverable
/// prior state exists no matter how the database gets touched (tests, the
/// server, API writes, a schema rebuild). The copy is best-effort — if it
/// fails (e.g. the file is locked by another process), we warn and continue
/// rather than breaking the application.
///
/// Runs at most once per process. No-op when the database file does not yet
/// exist (a fresh `Connection::open` will create it).
fn backup_before_open(path: &str) {
    BACKUP_GUARD.call_once(|| {
        let src = Path::new(path);
        if !src.exists() {
            return;
        }
        let ts = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let dest = format!("{}.bak.{}", path, ts);
        match fs::copy(src, &dest) {
            Ok(_) => eprintln!("tftimer: backed up {} -> {}", path, dest),
            Err(e) => eprintln!(
                "tftimer: WARNING could not back up {} before open ({}). Proceeding without a snapshot.",
                path, e
            ),
        }
    });
}

/// Open (and create if needed) the SQLite database at the given path,
/// ensuring the schema exists.
pub fn open(path: &str) -> Result<Connection> {
    backup_before_open(path);
    let conn = Connection::open(path)?;
    init_schema(&conn)?;
    migrate_make_duration_nullable(&conn)?;
    migrate_add_session_players_team(&conn)?;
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
            team        INTEGER NOT NULL,  -- 1 or 2 (default team composition)
            PRIMARY KEY (session_id, player_id, team),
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

        CREATE TABLE IF NOT EXISTS match_ratings (
            match_id    INTEGER NOT NULL,
            player_id   INTEGER NOT NULL,
            rating      REAL NOT NULL,
            PRIMARY KEY (match_id, player_id),
            FOREIGN KEY (match_id)  REFERENCES matches(id) ON DELETE CASCADE,
            FOREIGN KEY (player_id) REFERENCES players(id)
        );
        
        CREATE INDEX IF NOT EXISTS idx_match_ratings_player ON match_ratings(player_id);
        
        CREATE INDEX IF NOT EXISTS idx_match_ratings_match ON match_ratings(match_id);
        "#,
    )
}

/// Migrate `session_players` to carry a `team` column (default team
/// composition for a session). Existing rows had no team info, so we backfill
/// each session's players from its FIRST match's match_players assignment
/// (team 1 / team 2). Sessions with no matches are left unassigned (team 0),
/// which `get_session_teams` treats as "no known composition yet".
fn migrate_add_session_players_team(conn: &Connection) -> Result<()> {
    let has_column: bool = conn
        .query_row(
            "SELECT 1 FROM pragma_table_info('session_players') WHERE name = 'team'",
            [],
            |_| Ok(true),
        )
        .unwrap_or(false);
    if has_column {
        return Ok(());
    }
    conn.execute_batch(
        r#"
        BEGIN;
        ALTER TABLE session_players ADD COLUMN team INTEGER NOT NULL DEFAULT 0;
        -- Rebuild so the primary key includes team (a player can't be on both teams).
        CREATE TABLE session_players_new (
            session_id INTEGER NOT NULL,
            player_id  INTEGER NOT NULL,
            team        INTEGER NOT NULL,
            PRIMARY KEY (session_id, player_id, team),
            FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE,
            FOREIGN KEY (player_id)  REFERENCES players(id)
        );
        INSERT INTO session_players_new (session_id, player_id, team)
            SELECT sp.session_id, sp.player_id,
                   COALESCE(
                       (SELECT mp.team FROM match_players mp
                        JOIN matches m ON m.id = mp.match_id
                        WHERE m.session_id = sp.session_id
                          AND mp.player_id = sp.player_id
                        ORDER BY m.id LIMIT 1), 0)
            FROM session_players sp;
        DROP TABLE session_players;
        ALTER TABLE session_players_new RENAME TO session_players;
        COMMIT;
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
    // The session's default team composition is stored in session_players,
    // tagged with the team (1 or 2) it was created with. This is the source
    // of truth for default teams when adding matches without explicit teams.
    let mut team1_stmt = conn.prepare(
        "SELECT p.id, p.name FROM session_players sp
         JOIN players p ON p.id = sp.player_id
         WHERE sp.session_id = ?1 AND sp.team = 1
         ORDER BY p.id",
    )?;
    let team1 = team1_stmt
        .query_map([session_id], |row| {
            Ok(Player { id: row.get(0)?, name: row.get(1)? })
        })?
        .collect::<Result<Vec<_>>>()?;

    let mut team2_stmt = conn.prepare(
        "SELECT p.id, p.name FROM session_players sp
         JOIN players p ON p.id = sp.player_id
         WHERE sp.session_id = ?1 AND sp.team = 2
         ORDER BY p.id",
    )?;
    let team2 = team2_stmt
        .query_map([session_id], |row| {
            Ok(Player { id: row.get(0)?, name: row.get(1)? })
        })?
        .collect::<Result<Vec<_>>>()?;

    Ok((team1, team2))
}

/// Get match ratings for a specific match (snapshot of player ratings as of that match)
pub fn get_match_ratings(conn: &Connection, match_id: i64) -> Result<Vec<(Player, f64)>> {
    let mut stmt = conn.prepare(
        "SELECT p.id, p.name, mr.rating 
         FROM match_ratings mr
         JOIN players p ON p.id = mr.player_id
         WHERE mr.match_id = ?1
         ORDER BY p.id"
    )?;
    
    let ratings = stmt
        .query_map([match_id], |row| {
            Ok((
                Player { id: row.get(0)?, name: row.get(1)? },
                row.get::<_, f64>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>>>()?;
    
    Ok(ratings)
}

/// Get all match IDs for a session
pub fn get_matches_for_session(conn: &Connection, session_id: i64) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM matches WHERE session_id = ?1 ORDER BY id"
    )?;
    
    let matches = stmt
        .query_map([session_id], |row| row.get::<_, i64>(0))?
        .collect::<Result<Vec<_>>>()?;
    
    Ok(matches)
}

/// Get all match ratings for a player (for their rating history)
pub fn get_player_rating_history(
    conn: &Connection,
    player_id: i64,
) -> Result<Vec<(i64, f64)>> {
    let mut stmt = conn.prepare(
        "SELECT match_id, rating 
         FROM match_ratings 
         WHERE player_id = ?1
         ORDER BY match_id"
    )?;
    
    let history = stmt
        .query_map([player_id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, f64>(1)?))
        })?
        .collect::<Result<Vec<_>>>()?;
    
    Ok(history)
}
