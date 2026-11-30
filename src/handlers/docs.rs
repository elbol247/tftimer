use super::*;

/// OpenAPI 3.0 document, generated from the handler/path annotations below.
#[derive(OpenApi)]
#[openapi(
    paths(
        create_session, update_session, list_sessions, get_session,
        create_match, list_players, player_stats, global_stats, team_stats_handler,
        get_session_ratings, get_player,
        elo_ratings_handler, elo_match_ratings_handler, elo_predict_handler,
        recalculate_ratings, delete_match, update_match,
        crate::competition_handlers::list_competitions,
        crate::competition_handlers::create_competition,
        crate::competition_handlers::update_competition,
        crate::competition_handlers::delete_competition,
        crate::competition_handlers::set_session_tournament,
        set_session_lineup, version,
    ),
    components(schemas(
        CreateSession, UpdateSession, CreateMatch, UpdateMatch, MatchScore, Player,
        SessionView, MatchView, SessionDetail, CreateSessionResponse,
        UpdateSessionResponse, CreateMatchResponse, PlayerStatRow,
        PlayerStatsResponse, GlobalStatsResponse, ErrorResponse,
        TeamStat, TeamStatRow, TeamStatsResponse,
        EloRating, EloStats, EloPrediction, EloPredictRequest,
        MatchRating, MatchRatingsResponse, PlayerDetailView, PlayerMatchView,
        crate::competitions::Competition, crate::competitions::Kind,
        crate::competition_handlers::CreateCompetition,
        crate::competition_handlers::UpdateCompetition,
        crate::competition_handlers::SetSessionTournament,
        LineupView, SetLineup, VersionInfo,
    )),
    info(
        title = "tftimer API",
        description = "Track time spent playing table football: sessions, matches, players and stats.",
    ),
    servers((url = "/"))
)]
pub struct ApiDoc;

#[derive(Debug, Serialize, ToSchema)]
pub struct VersionInfo {
    /// The running server's version, from Cargo.toml.
    pub version: String,
}

#[utoipa::path(
    get,
    path = "/version",
    responses((status = 200, description = "Server version", body = VersionInfo))
)]
pub async fn version() -> HttpResponse {
    HttpResponse::Ok().json(VersionInfo { version: env!("CARGO_PKG_VERSION").to_string() })
}

pub async fn openapi_json() -> impl Responder {
    HttpResponse::Ok()
        .content_type("application/json")
        .body(ApiDoc::openapi().to_json().unwrap())
}



/// Serve a Swagger UI page (assets loaded from CDN) pointed at /openapi.json.
pub async fn swagger_ui() -> impl Responder {
    let html = r#"<!DOCTYPE html>
<html lang="en">
  <head>
    <meta charset="UTF-8" />
    <title>tftimer API - Swagger UI</title>
    <link rel="stylesheet" href="https://cdn.jsdelivr.net/npm/swagger-ui-dist@5/swagger-ui.css" />
  </head>
  <body>
    <div id="swagger-ui"></div>
    <script src="https://cdn.jsdelivr.net/npm/swagger-ui-dist@5/swagger-ui-bundle.js"></script>
    <script>
      window.onload = () => {
        window.ui = SwaggerUIBundle({
          url: '/openapi.json',
          dom_id: '#swagger-ui',
          deepLinking: true,
          presets: [SwaggerUIBundle.presets.apis],
          layout: 'BaseLayout'
        });
      };
    </script>
  </body>
</html>
"#;
    HttpResponse::Ok().content_type("text/html; charset=utf-8").body(html)
}


#[cfg(test)]
mod test_version {
    use super::*;

    #[actix_web::test]
    async fn version_reports_the_crate_version() {
        let req = actix_web::test::TestRequest::default().to_http_request();
        let resp = version().await.respond_to(&req);
        assert_eq!(resp.status(), actix_web::http::StatusCode::OK);
        let body = actix_web::body::to_bytes(resp.into_body()).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn openapi_version_is_the_crate_version() {
        assert_eq!(ApiDoc::openapi().info.version, env!("CARGO_PKG_VERSION"));
    }
}
