use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde_json::json;

use crate::state::AppState;

pub async fn health_handler(State(state): State<AppState>) -> impl IntoResponse {
    match state.pools.health_check().await {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({
                "status": "ok",
                "db": "ok",
                "version": env!("CARGO_PKG_VERSION"),
                "modules": {
                    "archive": komga_archive::SUPPORTED_EXTENSIONS,
                    "scannerDefaultExclusions": komga_scanner::DEFAULT_DIRECTORY_EXCLUSIONS,
                    "komgaApi": komga_api_komga::COMPAT_API_PREFIX,
                    "rrApi": komga_api_rr::RR_API_PREFIX,
                    "extApi": komga_ext::EXT_API_PREFIX,
                    "importerDefaultTz": komga_importer::DEFAULT_SOURCE_TZ
                }
            })),
        )
            .into_response(),
        Err(e) => {
            tracing::error!(error = %e, "health check failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "status": "error",
                    "db": "unavailable",
                    "version": env!("CARGO_PKG_VERSION")
                })),
            )
                .into_response()
        }
    }
}
