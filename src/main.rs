mod db;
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
                match fs::read_to_string("frontend.html") {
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
            .route("/players", web::get().to(handlers::list_players))
            .route("/stats", web::get().to(handlers::player_stats))
            .route("/stats/global", web::get().to(handlers::global_stats))
            .route("/openapi.json", web::get().to(handlers::openapi_json))
            .route("/swagger-ui", web::get().to(handlers::swagger_ui))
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
}
