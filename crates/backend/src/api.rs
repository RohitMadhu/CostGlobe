use std::env;
use std::path::Path as FsPath;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use tower_http::services::{ServeDir, ServeFile};

use costco_globe_shared::{
    HistoryResponse, RankedStoresResponse, RegionsResponse, StoreDossier, StoresResponse,
    SummaryResponse,
};

use crate::state::{
    anomalies_response, history_response, quiet_response, regions_response,
    runtime_memory_response, store_dossier, stores_response, summary_response, AppState,
};

#[derive(Debug, Deserialize)]
struct LimitQuery {
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct HistoryQuery {
    range: Option<String>,
}

pub fn router(state: AppState) -> Router {
    let router = Router::new()
        .route("/healthz", get(healthz))
        .route("/api/stores", get(stores))
        .route("/api/stores/:id", get(store))
        .route("/api/stores/:id/history", get(store_history))
        .route("/api/anomalies", get(anomalies))
        .route("/api/quiet", get(quiet))
        .route("/api/summary", get(summary))
        .route("/api/regions", get(regions))
        .with_state(state);

    if let Ok(static_dir) = env::var("COSTCO_GLOBE_STATIC_DIR") {
        let index_path = FsPath::new(&static_dir).join("index.html");
        router.fallback_service(
            ServeDir::new(static_dir).not_found_service(ServeFile::new(index_path)),
        )
    } else {
        router.route("/", get(root))
    }
}

async fn root() -> Json<serde_json::Value> {
    Json(json!({
        "service": "costco-globe-backend",
        "status": "ok",
        "routes": [
            "/api/stores",
            "/api/stores/:id",
            "/api/stores/:id/history?range=24h",
            "/api/anomalies?limit=50",
            "/api/quiet?limit=50",
            "/api/summary",
            "/api/regions",
        ]
    }))
}

async fn healthz() -> Json<serde_json::Value> {
    Json(json!({ "ok": true }))
}

async fn stores(State(state): State<AppState>) -> Json<StoresResponse> {
    let dataset = state.dataset.read().await;
    Json(stores_response(&dataset))
}

async fn store(
    Path(id): Path<String>,
    State(state): State<AppState>,
) -> Result<Json<StoreDossier>, (StatusCode, String)> {
    let dataset = state.dataset.read().await;
    store_dossier(&dataset, &id)
        .map(Json)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("unknown store id: {id}")))
}

async fn store_history(
    Path(id): Path<String>,
    Query(query): Query<HistoryQuery>,
    State(state): State<AppState>,
) -> Result<Json<HistoryResponse>, (StatusCode, String)> {
    let dataset = state.dataset.read().await;
    let range = query.range.unwrap_or_else(|| "24h".to_string());

    history_response(&dataset, &id, &range)
        .map(Json)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("unknown store id: {id}")))
}

async fn anomalies(
    Query(query): Query<LimitQuery>,
    State(state): State<AppState>,
) -> Json<RankedStoresResponse> {
    let dataset = state.dataset.read().await;
    Json(anomalies_response(&dataset, query.limit.unwrap_or(50)))
}

async fn quiet(
    Query(query): Query<LimitQuery>,
    State(state): State<AppState>,
) -> Json<RankedStoresResponse> {
    let dataset = state.dataset.read().await;
    Json(quiet_response(&dataset, query.limit.unwrap_or(50)))
}

async fn summary(State(state): State<AppState>) -> Json<SummaryResponse> {
    let dataset = state.dataset.read().await;
    let runtime = state.runtime.read().await;
    Json(summary_response(
        &dataset,
        runtime_memory_response(&dataset, &runtime),
    ))
}

async fn regions(State(state): State<AppState>) -> Json<RegionsResponse> {
    let dataset = state.dataset.read().await;
    Json(regions_response(&dataset))
}
