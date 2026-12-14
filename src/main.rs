// Tests that go through `handlers::connect()` hold `db::test_env_db`'s lock
// across awaits on purpose: it serializes them on the shared TFTIMER_DB.
#![cfg_attr(test, allow(clippy::await_holding_lock))]

mod api_error;
mod auth;
mod balance;
mod changelog;
mod db;
mod competitions;
mod competition_handlers;
mod daily_summary;
mod elo;
mod events;
mod handlers;
mod lineup;
mod models;
mod play_position;
mod position;
mod review;

use actix_web::{middleware, web, App, HttpResponse, HttpServer};
use std::fs;

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    let host = std::env::var("TFTIMER_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let port: u16 = std::env::var("TFTIMER_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8082);

    if std::env::args().nth(1).as_deref() == Some("create-admin-key") {
        let name = std::env::args().skip(2).collect::<Vec<_>>().join(" ");
        if name.trim().is_empty() || name.trim_start().starts_with('-') {
            eprintln!("usage: tftimer create-admin-key \"<name>\"");
            std::process::exit(2);
        }
        if let Err(e) = db::migrate(&db::db_path()) {
            eprintln!("tftimer: database setup failed: {e}");
            std::process::exit(1);
        }
        let result = db::open(&db::db_path())
            .map_err(auth::KeyError::from)
            .and_then(|conn| auth::create_key(&conn, &name, auth::Role::Admin, None));
        match result {
            Ok((row, key)) => {
                println!("Admin key for {} (shown once):\n{key}", row.name);
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("tftimer: {e}");
                std::process::exit(1);
            }
        }
    }

    if let Err(e) = db::migrate(&db::db_path()) {
        eprintln!("tftimer: database setup failed: {e}");
        std::process::exit(1);
    }

    println!("tftimer API listening on http://{host}:{port}");

    HttpServer::new(|| {
        App::new()
            // Every write needs a valid API key; see `auth::gate`.
            .wrap(middleware::from_fn(auth::gate))
            // Malformed bodies, query strings and path ids: JSON 400, not plain text.
            .configure(api_error::extractor_errors)
            .configure(routes)
    })
    .bind((host, port))?
    .run()
    .await
}

/// Directory holding the frontend (`index.html`, `app.css`, `js/`):
/// `TFTIMER_FRONTEND_DIR`, else `frontend` relative to the working directory.
fn frontend_dir() -> String {
    std::env::var("TFTIMER_FRONTEND_DIR").unwrap_or_else(|_| "frontend".to_string())
}

/// Every route of the app (shared by `main` and the tests).
pub fn routes(cfg: &mut web::ServiceConfig) {
    cfg
            // The frontend: index.html at `/`, its CSS and JS under `/static/`.
            // Both are read from disk on every request, so dev edits show up
            // on reload. `no-cache` makes browsers and Cloudflare revalidate
            // the assets (ETag), so a release never mixes old and new files.
            .route("/", web::get().to(|| async {
                let index = std::path::Path::new(&frontend_dir()).join("index.html");
                match fs::read_to_string(&index) {
                    Ok(content) => HttpResponse::Ok()
                        .content_type("text/html; charset=utf-8")
                        .insert_header(("Cache-Control", "no-store"))
                        .body(content),
                    Err(e) => HttpResponse::InternalServerError()
                        .content_type("text/plain")
                        .body(format!("Failed to read {}: {}", index.display(), e)),
                }
            }))
            .service(
                web::scope("/static")
                    .wrap(middleware::DefaultHeaders::new().add(("Cache-Control", "no-cache")))
                    .service(actix_files::Files::new("", frontend_dir())),
            )
            // API routes
            .route("/sessions", web::post().to(handlers::create_session))
            .route("/sessions", web::get().to(handlers::list_sessions))
            .route("/sessions/{id}", web::get().to(handlers::get_session))
            .route("/sessions/{id}", web::patch().to(handlers::update_session))
            .route("/sessions/{id}", web::delete().to(handlers::delete_session))
            .route(
                "/sessions/{id}/matches",
                web::post().to(handlers::create_match),
            )
            .route(
                "/sessions/{session_id}/matches/{match_id}",
                web::delete().to(handlers::delete_match),
            )
            .route(
                "/sessions/{session_id}/matches/{match_id}",
                web::put().to(handlers::update_match),
            )
            .route("/sessions/{session_id}/ratings", web::get().to(handlers::get_session_ratings))
            .route("/players", web::get().to(handlers::list_players))
            .route("/stats", web::get().to(handlers::player_stats))
            .route("/stats/global", web::get().to(handlers::global_stats))
            .route("/stats/teams", web::get().to(handlers::team_stats_handler))
            .route("/players/{id}", web::get().to(handlers::get_player))
            .route("/players/{id}", web::patch().to(handlers::rename_player))
            .route("/players/{id}/position", web::put().to(handlers::set_player_position))
            .route("/players/{id}/merge", web::post().to(handlers::merge_player))
            .route("/players/{id}/head-to-head", web::get().to(handlers::head_to_head))
            .route("/teams/balance", web::post().to(handlers::balance_teams))
            .route("/teams/weights", web::get().to(handlers::get_balance_weights))
            .route("/teams/weights", web::put().to(handlers::put_balance_weights))
            .route("/teams/weights", web::delete().to(handlers::delete_balance_weights))
            .route("/elo/ratings", web::get().to(handlers::elo_ratings_handler))
            .route("/elo/ratings/{match_id}", web::get().to(handlers::elo_match_ratings_handler))
            .route("/elo/predict", web::post().to(handlers::elo_predict_handler))
            .route("/elo/recalculate", web::post().to(handlers::recalculate_ratings))
            .route("/auth/me", web::get().to(handlers::auth_me))
            .route("/keys", web::get().to(handlers::list_keys))
            .route("/keys", web::post().to(handlers::create_key))
            .route("/keys/{id}/reissue", web::post().to(handlers::reissue_key))
            .route("/keys/{id}", web::delete().to(handlers::revoke_key))
            .route("/review/recent", web::get().to(handlers::review_recent))
            .route("/review/matches", web::post().to(handlers::review_mark))
            .route("/version", web::get().to(handlers::version))
            .route("/changelog", web::get().to(handlers::changelog))
            .route("/openapi.json", web::get().to(handlers::openapi_json))
            .route("/swagger-ui", web::get().to(handlers::swagger_ui))
            .route("/daily", web::get().to(handlers::daily_summary))
            .route("/export/matches", web::get().to(handlers::export_matches))
            .route("/competitions", web::get().to(competition_handlers::list_competitions))
            .route("/competitions", web::post().to(competition_handlers::create_competition))
            .route("/competitions/{id}", web::patch().to(competition_handlers::update_competition))
            .route("/competitions/{id}", web::delete().to(competition_handlers::delete_competition))
            .route("/events", web::get().to(handlers::list_events))
            .route("/events", web::post().to(handlers::create_event))
            .route("/events/{id}", web::get().to(handlers::get_event))
            .route("/events/{id}/teams", web::put().to(handlers::put_event_teams))
            .route("/events/{id}/teams", web::post().to(handlers::add_team))
            .route("/events/{id}/teams/{tid}/members", web::put().to(handlers::put_team_members))
            .route("/events/{id}/teams/{tid}/later", web::post().to(handlers::team_later))
            .route("/events/{id}/teams/{tid}/leave", web::post().to(handlers::team_leave))
            .route("/events/{id}/fixtures/{fid}/start", web::post().to(handlers::start_fixture))
            .route("/events/{id}/fixtures/{fid}/score", web::put().to(handlers::put_fixture_score))
            .route("/events/{id}/fixtures/{fid}", web::delete().to(handlers::delete_fixture))
            .route("/events/{id}/close", web::post().to(handlers::close_event))
            .route("/events/{id}/reopen", web::post().to(handlers::reopen_event))
            .route("/events/{id}/key", web::post().to(handlers::create_event_key))
            .route("/events/{id}/playoff", web::post().to(handlers::create_playoff))
            .route("/events/{id}/playoff", web::delete().to(handlers::cancel_playoff))
            .route("/sessions/{id}/tournament", web::put().to(competition_handlers::set_session_tournament))
            .route("/sessions/{id}/lineup", web::put().to(handlers::set_session_lineup))
            .route("/sessions/{id}/started_at", web::put().to(handlers::set_session_started_at));
}

#[cfg(test)]
mod test_frontend {
    use actix_web::test;

    fn header(res: &actix_web::dev::ServiceResponse, name: &str) -> String {
        res.headers().get(name).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default()
    }

    #[actix_web::test]
    async fn index_is_served_uncached() {
        let app = crate::auth::test_app().await;
        let res = test::call_service(&app, test::TestRequest::get().uri("/").to_request()).await;
        assert_eq!(res.status(), 200);
        assert_eq!(header(&res, "cache-control"), "no-store");
        assert!(header(&res, "content-type").starts_with("text/html"));
    }

    #[actix_web::test]
    async fn every_asset_in_index_is_served_with_revalidation() {
        let index = std::fs::read_to_string("frontend/index.html").unwrap();
        let assets: Vec<&str> = index
            .split('"')
            .filter(|s| s.starts_with("/static/"))
            .collect();
        assert!(assets.contains(&"/static/app.css"));
        assert!(assets.contains(&"/static/js/core.js"));
        let app = crate::auth::test_app().await;
        for uri in assets {
            let res = test::call_service(&app, test::TestRequest::get().uri(uri).to_request()).await;
            assert_eq!(res.status(), 200, "{uri}");
            assert_eq!(header(&res, "cache-control"), "no-cache", "{uri}");
            let ct = header(&res, "content-type");
            let expected = if uri.ends_with(".css") { "text/css" } else { "text/javascript" };
            // No charset needed: scripts and styles fall back to the page's UTF-8.
            assert!(ct.starts_with(expected), "{uri}: {ct}");
        }
    }

    #[actix_web::test]
    async fn static_stays_inside_the_frontend_dir() {
        let app = crate::auth::test_app().await;
        for uri in ["/static/../Cargo.toml", "/static/%2e%2e/Cargo.toml", "/static/js/nope.js", "/static/"] {
            let res = test::call_service(&app, test::TestRequest::get().uri(uri).to_request()).await;
            assert!(res.status().is_client_error(), "{uri}: {}", res.status());
        }
    }
}

#[cfg(test)]
mod test_db {
    use crate::{db, elo, models};
    use rusqlite::Connection;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// Session 1: Alice+Bob vs Carol+Dave, three matches.
    fn seed(conn: &mut Connection) {
        let sid = models::insert_session(conn, "2026-01-01 18:00:00", Some(3600),
            &names(&["Alice", "Bob"]), &names(&["Carol", "Dave"]), None).unwrap();
        let tx = conn.transaction().unwrap();
        models::insert_match(&tx, sid, &[], &[], Some(10), Some(5), Some(1)).unwrap();
        models::insert_match(&tx, sid, &[], &[], Some(8), Some(10), Some(2)).unwrap();
        models::insert_match(&tx, sid, &names(&["Alice", "Carol"]), &names(&["Bob", "Dave"]),
            Some(10), Some(9), Some(1)).unwrap();
        elo::recalculate_in(&tx).unwrap();
        tx.commit().unwrap();
    }

    #[test]
    fn test_session_teams() {
        let (path, mut conn) = db::open_temp("session_teams");
        seed(&mut conn);
        let s = models::get_session(&conn, 1).unwrap().unwrap();
        let t1: Vec<_> = s.team1.iter().map(|p| p.name.as_str()).collect();
        let t2: Vec<_> = s.team2.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(t1, ["Alice", "Bob"]);
        assert_eq!(t2, ["Carol", "Dave"]);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_team_stats() {
        let (path, mut conn) = db::open_temp("team_stats");
        seed(&mut conn);
        let stats = models::team_stats(&conn, None, None, None, None).unwrap();
        // Pairs: Alice+Bob, Carol+Dave (2 matches each), Alice+Carol, Bob+Dave (1 each).
        assert_eq!(stats.len(), 4);
        assert_eq!(stats.iter().map(|s| s.matches).sum::<i64>(), 6);

        let session_stats = models::team_stats(&conn, Some(1), None, None, None).unwrap();
        assert_eq!(session_stats.len(), 4);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_insert_match_uses_session_defaults() {
        let (path, mut conn) = db::open_temp("defaults");
        seed(&mut conn);
        let m = &models::get_matches_for_session(&conn, 1).unwrap()[0];
        assert_eq!(m.team1.len(), 2);
        assert_eq!(m.team2.len(), 2);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_migrate_then_open_enables_fk_and_has_tables() {
        let path = std::env::temp_dir()
            .join(format!("tftimer_test_migrate_open_{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let p = path.to_str().unwrap();
        db::migrate(p).unwrap();
        let conn = db::open(p).unwrap();
        let fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0)).unwrap();
        assert_eq!(fk, 1);
        for t in ["players", "sessions", "session_players", "matches", "match_players",
                  "match_ratings", "competitions", "session_lineup", "api_keys"] {
            let n: i64 = conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [t], |r| r.get(0)).unwrap();
            assert_eq!(n, 1, "missing table {t}");
        }
        conn.execute("INSERT INTO players (name) VALUES ('Keep')", []).unwrap();
        drop(conn);
        // Restart path: migrating an already-migrated DB succeeds and keeps data.
        db::migrate(p).unwrap();
        let conn = db::open(p).unwrap();
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM players WHERE name = 'Keep'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_attribution_columns_added_to_legacy_db() {
        let path = std::env::temp_dir()
            .join(format!("tftimer_test_attribution_{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let p = path.to_str().unwrap();
        {
            let legacy = Connection::open(p).unwrap();
            legacy.execute_batch(
                r#"
                CREATE TABLE sessions (
                    id          INTEGER PRIMARY KEY AUTOINCREMENT,
                    started_at  TEXT NOT NULL,
                    duration_s  INTEGER
                );
                CREATE TABLE matches (
                    id          INTEGER PRIMARY KEY AUTOINCREMENT,
                    session_id  INTEGER NOT NULL,
                    team1_score INTEGER,
                    team2_score INTEGER,
                    winner      INTEGER,
                    FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
                );
                INSERT INTO sessions (started_at) VALUES ('2026-01-01 18:00:00');
                INSERT INTO matches (session_id, team1_score, team2_score, winner)
                    VALUES (1, 10, 5, 1);
                "#,
            ).unwrap();
        }
        db::migrate(p).unwrap();
        let conn = db::open(p).unwrap();
        let has = |table: &str, col: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                [table, col], |r| r.get::<_, i64>(0)).unwrap() == 1
        };
        for c in ["entered_by", "entered_at", "reviewed_at"] {
            assert!(has("matches", c), "missing matches.{c}");
        }
        assert!(has("sessions", "created_by"));
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM matches WHERE id = 1 AND entered_by IS NULL",
            [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        drop(conn);
        db::migrate(p).unwrap();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_foreign_keys_enforced_and_cascade() {
        let (path, mut conn) = db::open_temp("fk");
        seed(&mut conn);
        let fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0)).unwrap();
        assert_eq!(fk, 1);

        // A match in a non-existent session is rejected.
        assert!(conn.execute("INSERT INTO matches (session_id) VALUES (999)", []).is_err());

        // Deleting a match cascades to its players and ratings.
        conn.execute("DELETE FROM matches WHERE id = 1", []).unwrap();
        let left: i64 = conn.query_row(
            "SELECT (SELECT COUNT(*) FROM match_players WHERE match_id = 1)
                  + (SELECT COUNT(*) FROM match_ratings WHERE match_id = 1)", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_match_session_id() {
        let (path, mut conn) = db::open_temp("match_session");
        seed(&mut conn);
        assert_eq!(models::match_session_id(&conn, 1).unwrap(), Some(1));
        assert_eq!(models::match_session_id(&conn, 999).unwrap(), None);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}
