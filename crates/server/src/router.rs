use axum::routing::{delete, get, patch, post};
use axum::{Router, extract::MatchedPath};
use tower_http::compression::CompressionLayer;
use tower_http::trace::{DefaultOnResponse, TraceLayer};
use tracing::Level;

use crate::auth;
use crate::health::health_handler;
use crate::images;
use crate::state::AppState;
use crate::static_files::{
    SkipBinaryCompression, serve_assets, serve_index_html, serve_root, spa_fallback,
};

pub fn build_app_router(state: AppState) -> Router {
    let trace_layer = TraceLayer::new_for_http()
        .make_span_with(|request: &http::Request<_>| {
            // Never log Authorization, Cookie, X-API-Key headers or credentials.
            tracing::info_span!(
                "http_request",
                method = %request.method(),
                uri = %if request.uri().path().starts_with("/kobo/") {
                    "/kobo/[redacted]"
                } else if request.extensions().get::<MatchedPath>()
                    .is_some_and(|path| path.as_str() == crate::m8_plugins::SERVICE_ROUTE) {
                    crate::m8_plugins::SERVICE_ROUTE
                } else {
                    request.uri().path()
                },
            )
        })
        .on_response(DefaultOnResponse::new().level(Level::DEBUG));

    let compression_layer = CompressionLayer::new().compress_when(SkipBinaryCompression);

    Router::new()
        .route("/api/health", get(health_handler))
        .route("/sse/v1/events", get(crate::sse::events))
        // Auth & session endpoints (M1)
        .route(
            "/api/rr/v1/login-captcha",
            post(auth::login_captcha_handler),
        )
        .route("/api/rr/v1/auth/login", post(auth::login_handler))
        .route("/api/rr/v1/auth/logout", post(auth::logout_handler))
        .route(
            "/api/rr/v1/auth/logout-others",
            post(auth::logout_others_handler),
        )
        .route("/api/rr/v1/auth/api-keys", get(auth::api_key_use_handler))
        .route(
            "/api/rr/v1/auth/password",
            post(auth::change_own_password_handler),
        )
        .route(
            "/api/logout",
            get(auth::logout_handler).post(auth::logout_handler),
        )
        .route(
            "/oauth2/authorization/{id}",
            get(auth::oauth2::authorization),
        )
        .route("/login/oauth2/code/{id}", get(auth::oauth2::callback))
        .route("/api/v2/users/me", get(auth::me_handler))
        .route("/api/v1/users/me", get(auth::me_handler))
        .route("/api/v1/login/set-cookie", get(auth::set_cookie_handler))
        .route(
            "/api/rr/v1/admin/users",
            get(auth::list_admin_users_handler),
        )
        .route(
            "/api/rr/v1/admin/users/{id}/disabled",
            patch(auth::set_user_disabled_handler),
        )
        .route(
            "/api/rr/v1/admin/users/{id}/email",
            patch(auth::change_user_email_handler),
        )
        .route(
            "/api/rr/v1/admin/startup-settings",
            get(auth::startup_settings_handler),
        )
        .route(
            "/api/rr/v1/admin/users/{id}",
            delete(auth::delete_user_handler),
        )
        .route("/api/rr/v1/books/{id}/pages/{page}", get(images::page))
        .route(
            "/api/rr/v1/books/{id}/pages/{page}/thumbnail",
            get(images::page_thumbnail),
        )
        .route(
            "/api/rr/v1/books/{id}/thumbnail",
            get(images::book_thumbnail),
        )
        .route(
            "/api/rr/v1/series/{id}/thumbnail",
            get(images::series_thumbnail),
        )
        .merge(crate::compat::routes(state.clone()))
        .merge(crate::m5_ext::routes(state.clone()))
        .merge(crate::m5_personal::routes(state.clone()))
        .merge(crate::m5_search::routes(state.clone()))
        .merge(crate::m7_creators::routes(state.clone()))
        .merge(crate::m7_profiles::routes(state.clone()))
        .merge(crate::m8_plugins::routes(state.clone()))
        .merge(crate::m9_themes::routes(state.clone()))
        .merge(crate::admin_checkup::routes(state.clone()))
        .merge(crate::novel::routes(state.clone()))
        .merge(crate::doujin::routes(state.clone()))
        .merge(crate::home::routes(state.clone()))
        // Static frontend & cache-control policy
        .route("/", get(serve_root))
        .route("/index.html", get(serve_index_html))
        .route("/assets/{*path}", get(serve_assets))
        .fallback(spa_fallback)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::remember_me::layer,
        ))
        .layer(compression_layer)
        .layer(trace_layer)
        .with_state(state)
}
