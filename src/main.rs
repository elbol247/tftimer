mod db;
mod daily_summary;
mod elo;
mod handlers;
mod models;

use actix_web::{web, App, HttpResponse, HttpServer};
use std::fs;

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    let host = std::env::var("TFTIMER_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let port: u16 = std::env::var("TFTIMER_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8081);

    println!("tftimer API listening on http://{host}:{port}");

    HttpServer::new(|| {
        App::new()
            // Serve the frontend HTML
            .route("/", web::get().to(|| async {
                let frontend = std::env::var("TFTIMER_FRONTEND")
                    .unwrap_or_else(|_| "frontend.html".to_string());
                match fs::read_to_string(&frontend) {
                    Ok(content) => HttpResponse::Ok()
                        .content_type("text/html; charset=utf-8")
                        .insert_header(("Cache-Control", "no-store"))
                        .body(content),
                    Err(e) => HttpResponse::InternalServerError()
                        .content_type("text/plain")
                        .body(format!("Failed to read frontend.html: {}", e)),
                }
            }))
            // API routes
            .route("/sessions", web::post().to(handlers::create_session))
            .route("/sessions", web::get().to(handlers::list_sessions))
            .route("/sessions/{id}", web::get().to(handlers::get_session))
            .route("/sessions/{id}", web::patch().to(handlers::update_session))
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
            .route("/elo/ratings", web::get().to(handlers::elo_ratings_handler))
            .route("/elo/ratings/{match_id}", web::get().to(handlers::elo_match_ratings_handler))
            .route("/elo/predict", web::post().to(handlers::elo_predict_handler))
            .route("/elo/recalculate", web::post().to(handlers::recalculate_ratings))
            .route("/openapi.json", web::get().to(handlers::openapi_json))
            .route("/swagger-ui", web::get().to(handlers::swagger_ui))
            .route("/daily", web::get().to(handlers::daily_summary))
    })
    .bind((host, port))?
    .run()
    .await
}

#[cfg(test)]
mod test_db {
    use crate::models;

    #[test]
    fn test_session_teams() {
        let conn = crate::db::open("tftimer.db").unwrap();
        let session = models::get_session(&conn, 1).unwrap();
        println!("Session 1: {:?}", session);
        if let Some(s) = session {
            println!("  team1: {} players", s.team1.len());
            println!("  team2: {} players", s.team2.len());
        }
    }

    #[test]
    fn test_team_stats() {
        let conn = crate::db::open("tftimer.db").unwrap();
        let stats = models::team_stats(&conn, None, None).unwrap();
        println!("\nTeam Stats:");
        for s in &stats {
            println!("  Team: {} - Wins: {}, Losses: {}, Draws: {}, Win%: {:.0}%", 
                     s.team_name, s.wins, s.losses, s.draws, s.win_pct * 100.0);
        }
        assert!(stats.len() > 0, "Should have at least one team");
    }


    #[test]
    fn test_session_team_stats() {
        let conn = crate::db::open("tftimer.db").unwrap();
        let stats = models::team_stats(&conn, Some(1), None).unwrap();
        println!("\nSession 1 Team Stats:");
        for s in &stats {
            println!("  Team: {} - Wins: {}, Losses: {}, Draws: {}", 
                     s.team_name, s.wins, s.losses, s.draws);
        }
    }


    #[test]
    fn test_min_matches_filter() {
        let conn = crate::db::open("tftimer.db").unwrap();
        let all_stats = models::team_stats(&conn, None, None).unwrap();
        let filtered_stats: Vec<_> = all_stats
            .clone()
            .into_iter()
            .filter(|s| s.matches >= 5)
            .collect();
        
        // Should have fewer teams when filtering
        assert!(filtered_stats.len() <= all_stats.len());
        
        // All filtered teams should have at least 5 matches
        for s in &filtered_stats {
            assert!(s.matches >= 5, "Team {} has {} matches, expected >= 5", s.team_name, s.matches);
        }
    }
}
