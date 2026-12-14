use super::*;

/// OpenAPI 3.0 document, generated from the handler/path annotations below.
#[derive(OpenApi)]
#[openapi(
    paths(
        create_session, update_session, delete_session, list_sessions, get_session,
        create_match, list_players, player_stats, global_stats, team_stats_handler,
        get_session_ratings, get_player, rename_player, merge_player, set_player_position, head_to_head, export_matches,
        elo_ratings_handler, elo_match_ratings_handler, elo_predict_handler,
        recalculate_ratings, delete_match, update_match,
        crate::competition_handlers::list_competitions,
        crate::competition_handlers::create_competition,
        crate::competition_handlers::update_competition,
        crate::competition_handlers::delete_competition,
        crate::competition_handlers::set_session_tournament,
        set_session_lineup, set_session_started_at, version, changelog,
        balance_teams, get_balance_weights, put_balance_weights, delete_balance_weights,
        auth_me, list_keys, create_key, reissue_key, revoke_key, review_recent, review_mark,
    ),
    components(schemas(
        RenamePlayer, MergePlayer, SetPosition, PlayerListItem, crate::position::Position, AuthMe, crate::models::HeadToHead, crate::models::Record, ExportedMatch, CreateSession, UpdateSession, CreateMatch, UpdateMatch, MatchScore, Player,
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
        LineupView, SetLineup, TeamPlayer, crate::play_position::TeamEntry, crate::play_position::PlayPosition,
        SetStartedAt, VersionInfo, ChangelogResponse,
        crate::changelog::Release, crate::changelog::Section,
        crate::auth::AuthUser, crate::auth::ApiKeyRow, crate::auth::Role, EnteredBy,
        CreateKey, CreateKeyResponse, ReissueKeyResponse, RevokeKeyResponse,
        MarkReviewed, MarkReviewedResponse, crate::review::RecentEntry,
        BalanceRequest, BalancePlayer, BalanceGuest, BalanceCurrent, BalanceResponse, BalanceOption, BalanceTeam,
        BalanceMember, BalanceRecord, BalanceMatchup, BalanceScore, WeightsResponse,
        crate::balance::Weights, crate::balance::weights::WeightsPatch, crate::balance::PersonRef,
    )),
    modifiers(&BearerAuth),
    info(
        title = "tftimer API",
        description = "Track time spent playing table football: sessions, matches, players and stats.",
    ),
    servers((url = "/"))
)]
pub struct ApiDoc;

/// Registers the `api_key` bearer scheme referenced by protected paths.
struct BearerAuth;

impl utoipa::Modify for BearerAuth {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
        openapi.components.get_or_insert_with(Default::default).add_security_scheme(
            "api_key",
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .description(Some("API key, sent as `Authorization: Bearer tft_...`."))
                    .build(),
            ),
        );
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct VersionInfo {
    /// The running server's version, from Cargo.toml.
    pub version: String,
    /// Its release date (YYYY-MM-DD) from the changelog; null for a build
    /// that isn't a release yet.
    pub released: Option<String>,
}

#[utoipa::path(
    get,
    path = "/version",
    responses((status = 200, description = "Server version", body = VersionInfo))
)]
pub async fn version() -> HttpResponse {
    let version = env!("CARGO_PKG_VERSION");
    HttpResponse::Ok().json(VersionInfo {
        version: version.to_string(),
        released: crate::changelog::release_date(version).map(str::to_string),
    })
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ChangelogResponse {
    /// Released versions, newest first. Item text is Markdown (`code`, **bold**).
    pub releases: Vec<crate::changelog::Release>,
}

#[utoipa::path(
    get,
    path = "/changelog",
    responses((status = 200, description = "Release notes of this build, newest first", body = ChangelogResponse))
)]
pub async fn changelog() -> HttpResponse {
    HttpResponse::Ok().json(ChangelogResponse { releases: crate::changelog::releases().to_vec() })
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
    <link rel="stylesheet" href="https://cdn.jsdelivr.net/npm/swagger-ui-dist@5.36.0/swagger-ui.css"
      integrity="sha384-z/AtSaOHGn5MJ5auAHXUypohywlIWLBZo1jeGmhdpVIbCnFhxAH92cwdV41oyINc" crossorigin="anonymous" />
  </head>
  <body>
    <div id="swagger-ui"></div>
    <script src="https://cdn.jsdelivr.net/npm/swagger-ui-dist@5.36.0/swagger-ui-bundle.js"
      integrity="sha384-fUpRgC19yPykTqzdrUbdAg8NTiu16NEKf9U12J+IJWCg8/1mEI8f2+PEIz60Wyd+" crossorigin="anonymous"></script>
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
        assert_eq!(
            v["released"].as_str(),
            crate::changelog::release_date(env!("CARGO_PKG_VERSION"))
        );
    }

    #[actix_web::test]
    async fn changelog_is_public_and_lists_releases() {
        let app = crate::auth::test_app().await;
        let res = actix_web::test::call_service(
            &app,
            actix_web::test::TestRequest::get().uri("/changelog").to_request(),
        )
        .await;
        assert_eq!(res.status(), 200, "no API key needed");
        let v: serde_json::Value = actix_web::test::read_body_json(res).await;
        let releases = v["releases"].as_array().unwrap();
        assert!(!releases.is_empty());
        assert!(releases[0]["version"].is_string());
        assert!(releases[0]["sections"][0]["items"].as_array().is_some_and(|i| !i.is_empty()));
    }

    #[actix_web::test]
    async fn swagger_ui_pins_assets_with_sri() {
        let req = actix_web::test::TestRequest::default().to_http_request();
        let resp = swagger_ui().await.respond_to(&req);
        let body = actix_web::body::to_bytes(resp.into_body()).await.ok().unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(!html.contains("@5/"));
        assert_eq!(html.matches("integrity=\"sha384-").count(), 2);
        assert_eq!(html.matches("crossorigin=\"anonymous\"").count(), 2);
    }

    #[test]
    fn openapi_version_is_the_crate_version() {
        assert_eq!(ApiDoc::openapi().info.version, env!("CARGO_PKG_VERSION"));
    }
}
