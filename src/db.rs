use rusqlite::{Connection, Result};
use crate::models::Player;
use std::fs;
use std::path::Path;

/// Before `migrate()` does anything that could mutate `tftimer.db` (schema init,
/// migrations, or the caller's subsequent writes), take a backup of the
/// existing file. This is a safety net: it guarantees a recoverable prior
/// state exists no matter how the database gets touched.
///
/// The snapshot is written with `VACUUM INTO`, which gives a consistent copy
/// even if a crash left a hot journal next to the file (a plain file copy
/// would not include it). A failed snapshot is an error: `migrate` then stops
/// and the server does not start, rather than migrating without a backup.
///
/// Runs at most once per process. Skipped when `TFTIMER_DISABLE_BACKUP` is
/// `1`, `true` or `yes` (see [`backup_disabled`]).
fn backup_before_open(path: &str) -> std::result::Result<(), String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    static BACKED_UP: AtomicBool = AtomicBool::new(false);

    if backup_disabled(std::env::var("TFTIMER_DISABLE_BACKUP").ok().as_deref()) {
        return Ok(());
    }
    if BACKED_UP.load(Ordering::SeqCst) || !Path::new(path).exists() {
        return Ok(());
    }
    let ts = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let dest = format!("{path}.bak.{ts}");
    snapshot(path, &dest).map_err(|e| format!("could not back up {path} to {dest}: {e}"))?;
    BACKED_UP.store(true, Ordering::SeqCst);
    eprintln!("tftimer: backed up {path} -> {dest}");
    Ok(())
}

/// Whether a `TFTIMER_DISABLE_BACKUP` value turns the snapshot off. Only an
/// explicit yes does: `0`, `false` or an empty value keep backups on.
fn backup_disabled(value: Option<&str>) -> bool {
    matches!(value.map(|v| v.trim().to_ascii_lowercase()).as_deref(), Some("1" | "true" | "yes"))
}

/// Write a consistent copy of the database at `src` to the new file `dest`.
fn snapshot(src: &str, dest: &str) -> Result<()> {
    let conn = Connection::open(src)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.execute("VACUUM INTO ?1", [dest])?;
    Ok(())
}

/// Resolve the SQLite database path.
///
/// `TFTIMER_DB` if set (the Docker image uses `/data/tftimer.db`), else
/// `data/tftimer.db` relative to the working directory (local dev).
pub fn db_path() -> String {
    std::env::var("TFTIMER_DB").unwrap_or_else(|_| "data/tftimer.db".to_string())
}

/// One-time startup setup: backup, schema, migrations and the first-time
/// lineup backfill. Called once from `main` before the server starts.
/// Foreign keys are explicitly turned OFF here (the bundled SQLite defaults
/// them to ON): the legacy migrations rebuild tables via
/// DROP TABLE, which with foreign keys enabled would cascade-delete rows.
pub fn migrate(path: &str) -> Result<()> {
    if let Some(dir) = Path::new(path).parent().filter(|d| !d.as_os_str().is_empty())
        && let Err(e) = fs::create_dir_all(dir) {
            eprintln!("tftimer: WARNING could not create {} ({})", dir.display(), e);
        }
    backup_before_open(path).map_err(|e| {
        rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN),
            Some(format!("{e}; not migrating without a backup")),
        )
    })?;
    let conn = open_for_migration(path)?;
    // Backfill lineups only when the table is first created.
    let had_lineup_table: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'session_lineup'",
            [],
            |_| Ok(true),
        )
        .unwrap_or(false);
    init_schema(&conn)?;
    migrate_make_duration_nullable(&conn)?;
    migrate_add_session_players_team(&conn)?;
    migrate_add_session_tournament(&conn)?;
    migrate_add_attribution(&conn)?;
    migrate_add_player_position(&conn)?;
    migrate_add_events(&conn)?;
    migrate_add_api_key_event(&conn)?;
    migrate_add_play_positions(&conn)?;
    ensure_indexes(&conn)?;
    if !had_lineup_table {
        crate::lineup::backfill(&conn)?;
    }
    Ok(())
}

/// Secondary indexes for the lookups the app does on every page (sessions by
/// date or tournament, a session's matches, a player's matches and ratings,
/// an event's fixtures). Runs after every migration: the legacy table
/// rebuilds drop a table's indexes, and some indexed columns are added by
/// migrations. Idempotent; on an existing DB the first start builds them.
fn ensure_indexes(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
        -- Superseded: the primary key (match_id, player_id) already serves
        -- match lookups, and the composite index below serves player ones.
        DROP INDEX IF EXISTS idx_match_ratings_match;
        DROP INDEX IF EXISTS idx_match_ratings_player;
        CREATE INDEX IF NOT EXISTS idx_match_ratings_player_match ON match_ratings(player_id, match_id);

        CREATE INDEX IF NOT EXISTS idx_matches_session ON matches(session_id);
        CREATE INDEX IF NOT EXISTS idx_match_players_player ON match_players(player_id);
        CREATE INDEX IF NOT EXISTS idx_session_players_player ON session_players(player_id);
        CREATE INDEX IF NOT EXISTS idx_sessions_started_at ON sessions(started_at);
        CREATE INDEX IF NOT EXISTS idx_sessions_tournament ON sessions(tournament_id);
        CREATE INDEX IF NOT EXISTS idx_event_fixtures_event ON event_fixtures(competition_id);
        CREATE INDEX IF NOT EXISTS idx_event_fixtures_session ON event_fixtures(session_id);
        "#,
    )
}

/// Open the connection used by `migrate`, with foreign keys explicitly OFF.
/// The bundled SQLite is compiled with SQLITE_DEFAULT_FOREIGN_KEYS=1, so
/// without this pragma every new connection starts with them ON.
fn open_for_migration(path: &str) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "foreign_keys", false)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(conn)
}

/// Open a per-request connection to an already-migrated database.
pub fn open(path: &str) -> Result<Connection> {
    let conn = Connection::open(path)?;
    // Every request opens its own connection and Actix runs several workers,
    // so concurrent writers are normal. Wait for a lock instead of failing
    // immediately with SQLITE_BUSY.
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    // Enforce FOREIGN KEY / ON DELETE CASCADE (off by default, per
    // connection). Only after `migrate` has run; see its doc comment.
    conn.pragma_update(None, "foreign_keys", true)?;
    Ok(conn)
}

/// Test helper: a fresh, empty database in the temp dir, unique per `name`.
#[cfg(test)]
pub fn open_temp(name: &str) -> (std::path::PathBuf, Connection) {
    let path = std::env::temp_dir().join(format!("tftimer_test_{name}_{}.db", std::process::id()));
    let _ = fs::remove_file(&path);
    migrate(path.to_str().unwrap()).unwrap();
    let conn = open(path.to_str().unwrap()).unwrap();
    (path, conn)
}

/// Test helper for tests that go through `handlers::connect()`: serializes
/// them on a process-wide lock, creates + migrates a temp DB and points
/// `TFTIMER_DB` at it. Hold the guard for the whole test.
#[cfg(test)]
pub fn test_env_db(name: &str) -> (std::sync::MutexGuard<'static, ()>, std::path::PathBuf) {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = std::env::temp_dir().join(format!("tftimer_test_env_{name}_{}.db", std::process::id()));
    let _ = fs::remove_file(&path);
    migrate(path.to_str().unwrap()).unwrap();
    // SAFETY: every test touching TFTIMER_DB holds LOCK.
    unsafe { std::env::set_var("TFTIMER_DB", &path) };
    (guard, path)
}

fn init_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS players (
            id   INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL UNIQUE
        );

        -- Team balancer: tunable weights (name -> value), seeded lazily.
        CREATE TABLE IF NOT EXISTS balancer_weights (
            name  TEXT PRIMARY KEY,
            value REAL NOT NULL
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


        -- Seasons and tournaments. Seasons are back-to-back periods: a season
        -- runs from its starts_at until the next season's starts_at. Tournaments
        -- are attached to sessions explicitly via sessions.tournament_id.
        CREATE TABLE IF NOT EXISTS competitions (
            id         INTEGER PRIMARY KEY AUTOINCREMENT,
            kind       TEXT NOT NULL CHECK (kind IN ('season','tournament')),
            name       TEXT NOT NULL,
            starts_at  TEXT NOT NULL,
            ended_at   TEXT
        );

        CREATE TABLE IF NOT EXISTS session_lineup (
            session_id INTEGER NOT NULL,
            player_id  INTEGER NOT NULL,
            team       INTEGER NOT NULL,  -- 1 or 2 (current lineup)
            PRIMARY KEY (session_id, player_id),
            FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE,
            FOREIGN KEY (player_id)  REFERENCES players(id)
        );

        -- Per-user API keys (only the hash is stored).
        CREATE TABLE IF NOT EXISTS api_keys (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            name        TEXT NOT NULL,
            role        TEXT NOT NULL CHECK (role IN ('user','admin')),
            player_id   INTEGER REFERENCES players(id),
            key_hash    TEXT NOT NULL UNIQUE,
            created_at  TEXT NOT NULL,
            revoked_at  TEXT
        );
        "#,
    )
}

/// Add the nullable attribution columns (`matches.entered_by/entered_at/
/// reviewed_at`, `sessions.created_by`). Each is added independently and only
/// if missing. Additive `ALTER TABLE ... ADD COLUMN`, safe with foreign keys off.
fn migrate_add_attribution(conn: &Connection) -> Result<()> {
    let columns = [
        ("matches", "entered_by", "INTEGER REFERENCES api_keys(id)"),
        ("matches", "entered_at", "TEXT"),
        ("matches", "reviewed_at", "TEXT"),
        ("sessions", "created_by", "INTEGER REFERENCES api_keys(id)"),
    ];
    for (table, column, ty) in columns {
        let has_column: bool = conn
            .query_row(
                "SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2",
                [table, column],
                |_| Ok(true),
            )
            .unwrap_or(false);
        if !has_column {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {ty};"))?;
        }
    }
    Ok(())
}

/// Add the nullable `position` ('attack' | 'defence') played to starting
/// teams, lineups and match players. Additive and only if missing, safe with
/// foreign keys off; existing rows stay NULL (unknown).
fn migrate_add_play_positions(conn: &Connection) -> Result<()> {
    for table in ["session_players", "session_lineup", "match_players"] {
        let has_column: bool = conn
            .query_row("SELECT 1 FROM pragma_table_info(?1) WHERE name = 'position'", [table], |_| Ok(true))
            .unwrap_or(false);
        if !has_column {
            conn.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN position TEXT CHECK (position IN ('attack','defence'));"
            ))?;
        }
    }
    Ok(())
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

/// Add `sessions.tournament_id` (nullable; untagged sessions are NULL).
/// Additive `ALTER TABLE ... ADD COLUMN`, no table rebuild, so it is safe to
/// run before foreign keys are switched on.
fn migrate_add_session_tournament(conn: &Connection) -> Result<()> {
    let has_column: bool = conn
        .query_row(
            "SELECT 1 FROM pragma_table_info('sessions') WHERE name = 'tournament_id'",
            [],
            |_| Ok(true),
        )
        .unwrap_or(false);
    if has_column {
        return Ok(());
    }
    conn.execute_batch(
        "ALTER TABLE sessions ADD COLUMN tournament_id INTEGER          REFERENCES competitions(id) ON DELETE SET NULL;",
    )
}

/// Add `players.position` (nullable; unset players are NULL). Additive
/// `ALTER TABLE ... ADD COLUMN`, safe to run before foreign keys are on.
fn migrate_add_player_position(conn: &Connection) -> Result<()> {
    let has_column: bool = conn
        .query_row(
            "SELECT 1 FROM pragma_table_info('players') WHERE name = 'position'",
            [],
            |_| Ok(true),
        )
        .unwrap_or(false);
    if has_column {
        return Ok(());
    }
    conn.execute_batch(
        "ALTER TABLE players ADD COLUMN position TEXT
             CHECK (position IN ('attack','defence','both','both_attack','both_defence'));",
    )
}

/// Add `api_keys.event_id` (nullable; NULL for ordinary keys): the event an
/// event-scoped key belongs to. Additive `ALTER TABLE ... ADD COLUMN`.
fn migrate_add_api_key_event(conn: &Connection) -> Result<()> {
    let has_column: bool = conn
        .query_row(
            "SELECT 1 FROM pragma_table_info('api_keys') WHERE name = 'event_id'",
            [],
            |_| Ok(true),
        )
        .unwrap_or(false);
    if has_column {
        return Ok(());
    }
    conn.execute_batch(
        "ALTER TABLE api_keys ADD COLUMN event_id INTEGER;",
    )
}

/// Event page tables (one-evening tournaments with fixed teams). Additive
/// `CREATE TABLE IF NOT EXISTS`, safe to run before foreign keys are on.
fn migrate_add_events(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS events (
            competition_id INTEGER PRIMARY KEY REFERENCES competitions(id) ON DELETE CASCADE,
            playoff_size   INTEGER,
            best_of        INTEGER,
            final_best_of  INTEGER,
            third_place    INTEGER,
            closed_at      TEXT,
            reopened_by    TEXT,
            reopened_at    TEXT
        );

        CREATE TABLE IF NOT EXISTS event_teams (
            id             INTEGER PRIMARY KEY AUTOINCREMENT,
            competition_id INTEGER NOT NULL REFERENCES events(competition_id) ON DELETE CASCADE,
            number         INTEGER NOT NULL,
            status         TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active','left')),
            late           INTEGER NOT NULL DEFAULT 0,
            UNIQUE (competition_id, number)
        );

        CREATE TABLE IF NOT EXISTS event_team_members (
            team_id   INTEGER NOT NULL REFERENCES event_teams(id) ON DELETE CASCADE,
            slot      INTEGER NOT NULL CHECK (slot IN (1,2)),
            player_id INTEGER NOT NULL REFERENCES players(id),
            PRIMARY KEY (team_id, slot)
        );

        CREATE TABLE IF NOT EXISTS event_fixtures (
            id             INTEGER PRIMARY KEY AUTOINCREMENT,
            competition_id INTEGER NOT NULL REFERENCES events(competition_id) ON DELETE CASCADE,
            stage          TEXT NOT NULL CHECK (stage IN ('rr','semi','third','final')),
            seq            INTEGER NOT NULL,
            team_a         INTEGER REFERENCES event_teams(id),
            team_b         INTEGER REFERENCES event_teams(id),
            best_of        INTEGER NOT NULL DEFAULT 1,
            session_id     INTEGER REFERENCES sessions(id) ON DELETE SET NULL,
            status         TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open','dropped'))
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

/// Check if a session exists
/// 
/// Returns Ok(true) if session exists, Ok(false) if not, Err on DB error.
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

#[cfg(test)]
mod fk_tests {
    use super::*;

    #[test]
    fn migration_connection_has_foreign_keys_off() {
        let path = std::env::temp_dir().join(format!("tftimer_test_fk_{}.db", std::process::id()));
        let _ = fs::remove_file(&path);
        let conn = open_for_migration(path.to_str().unwrap()).unwrap();
        let fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0)).unwrap();
        assert_eq!(fk, 0);
        drop(conn);
        let _ = fs::remove_file(&path);
    }
}

#[cfg(test)]
mod position_tests {
    use super::*;

    fn temp_path(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("tftimer_test_pos_{name}_{}.db", std::process::id()));
        let _ = fs::remove_file(&p);
        p
    }

    fn has_position(conn: &Connection) -> bool {
        conn.query_row(
            "SELECT 1 FROM pragma_table_info('players') WHERE name = 'position'",
            [],
            |_| Ok(true),
        )
        .unwrap_or(false)
    }

    #[test]
    fn migrate_adds_player_position_and_weights_table() {
        let path = temp_path("add");
        {
            // pre-1.2.0 players table: (id, name) only
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE players (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE);
                 INSERT INTO players (name) VALUES ('Old');",
            )
            .unwrap();
        }
        migrate(path.to_str().unwrap()).unwrap();
        let conn = open(path.to_str().unwrap()).unwrap();
        assert!(has_position(&conn));
        let pos: Option<String> = conn
            .query_row("SELECT position FROM players WHERE name = 'Old'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(pos, None);
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM balancer_weights", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
        drop(conn);
        let _ = fs::remove_file(&path);
        for e in fs::read_dir(std::env::temp_dir()).unwrap().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with(&format!("tftimer_test_pos_add_{}.db.bak", std::process::id())) {
                let _ = fs::remove_file(e.path());
            }
        }
    }

    #[test]
    fn migrate_twice_is_a_no_op() {
        let (path, conn) = open_temp("pos_twice");
        conn.execute("INSERT INTO players (name, position) VALUES ('A', 'attack')", []).unwrap();
        drop(conn);
        migrate(path.to_str().unwrap()).unwrap();
        let conn = open(path.to_str().unwrap()).unwrap();
        let pos: String = conn
            .query_row("SELECT position FROM players WHERE name = 'A'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(pos, "attack");
        drop(conn);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn position_check_rejects_unknown_value() {
        let (path, conn) = open_temp("pos_check");
        conn.execute("INSERT INTO players (name) VALUES ('A')", []).unwrap();
        assert!(conn.execute("UPDATE players SET position = 'goalie'", []).is_err());
        for ok in ["attack", "defence", "both", "both_attack", "both_defence"] {
            conn.execute("UPDATE players SET position = ?1", [ok]).unwrap();
        }
        drop(conn);
        let _ = fs::remove_file(&path);
    }
}

#[cfg(test)]
mod events_tests {
    use super::*;

    #[test]
    fn events_migration_is_idempotent() {
        let path = std::env::temp_dir().join(format!("tftimer_test_events_mig_{}.db", std::process::id()));
        let _ = fs::remove_file(&path);
        migrate(path.to_str().unwrap()).unwrap();
        migrate(path.to_str().unwrap()).unwrap();
        let conn = open(path.to_str().unwrap()).unwrap();
        for t in ["events", "event_teams", "event_team_members", "event_fixtures"] {
            let n: i64 = conn
                .query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1", [t], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 1, "{t}");
        }
        drop(conn);
        let _ = fs::remove_file(&path);
    }
}

#[cfg(test)]
mod backup_tests {
    use super::*;

    #[test]
    fn migrate_creates_the_secondary_indexes_and_drops_superseded_ones() {
        let (path, conn) = open_temp("indexes");
        // An older DB still has the superseded index: migrate removes it.
        conn.execute_batch("CREATE INDEX idx_match_ratings_match ON match_ratings(match_id)").unwrap();
        drop(conn);
        migrate(path.to_str().unwrap()).unwrap();
        let conn = open(path.to_str().unwrap()).unwrap();
        let has = |name: &str| -> bool {
            conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1", [name], |r| r.get::<_, i64>(0))
                .unwrap() == 1
        };
        for name in ["idx_match_ratings_player_match", "idx_matches_session", "idx_match_players_player",
                     "idx_session_players_player", "idx_sessions_started_at", "idx_sessions_tournament",
                     "idx_event_fixtures_event", "idx_event_fixtures_session"] {
            assert!(has(name), "missing {name}");
        }
        assert!(!has("idx_match_ratings_match"));
        assert!(!has("idx_match_ratings_player"));
        drop(conn);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn only_an_explicit_yes_disables_backups() {
        for v in ["1", "true", "TRUE", "yes", " 1 "] {
            assert!(backup_disabled(Some(v)), "{v}");
        }
        for v in ["0", "false", "no", ""] {
            assert!(!backup_disabled(Some(v)), "{v}");
        }
        assert!(!backup_disabled(None));
    }

    #[test]
    fn snapshot_is_a_readable_copy_and_refuses_to_overwrite() {
        let (path, conn) = open_temp("snapshot");
        conn.execute("INSERT INTO players (name) VALUES ('Keep')", []).unwrap();
        drop(conn);
        let src = path.to_str().unwrap();
        let dest = format!("{src}.bak.test");
        let _ = fs::remove_file(&dest);
        snapshot(src, &dest).unwrap();
        let copy = Connection::open(&dest).unwrap();
        let n: i64 = copy.query_row("SELECT COUNT(*) FROM players WHERE name = 'Keep'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        drop(copy);
        // VACUUM INTO never overwrites: a second snapshot to the same name fails.
        assert!(snapshot(src, &dest).is_err());
        let _ = fs::remove_file(&dest);
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod play_position_tests {
    use super::*;

    #[test]
    fn migrate_adds_position_columns_idempotently() {
        let path = std::env::temp_dir().join(format!("tftimer_test_playpos_{}.db", std::process::id()));
        let _ = fs::remove_file(&path);
        migrate(path.to_str().unwrap()).unwrap();
        migrate(path.to_str().unwrap()).unwrap();
        let conn = open(path.to_str().unwrap()).unwrap();
        for table in ["match_players", "session_lineup", "session_players"] {
            let has: bool = conn
                .query_row("SELECT 1 FROM pragma_table_info(?1) WHERE name = 'position'", [table], |_| Ok(true))
                .unwrap_or(false);
            assert!(has, "{table} has no position column");
        }
        drop(conn);
        let _ = fs::remove_file(&path);
    }
}
