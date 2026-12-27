//! HTTP router and shared application state.

use std::path::PathBuf;

use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Serialize;
use sqlx::PgPool;

use crate::backup::BackupConfig;

pub mod accounts;
pub mod admin;
pub mod reports;
pub mod sync;
pub mod updater;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub admin_token: Option<String>,
    pub updater_dir: Option<PathBuf>,
    pub public_base_url: Option<String>,
    pub backup_config: Option<BackupConfig>,
}

impl AppState {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            admin_token: None,
            updater_dir: None,
            public_base_url: None,
            backup_config: None,
        }
    }

    pub fn with_admin_token(mut self, token: impl Into<String>) -> Self {
        self.admin_token = Some(token.into());
        self
    }

    pub fn with_updater_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.updater_dir = Some(dir.into());
        self
    }

    pub fn with_public_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.public_base_url = Some(base_url.into());
        self
    }

    pub fn with_backup_config(mut self, config: BackupConfig) -> Self {
        self.backup_config = Some(config);
        self
    }
}

#[derive(Debug, Serialize)]
struct HealthResponse {
    status: &'static str,
}

async fn health(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Result<Json<HealthResponse>, StatusCode> {
    sqlx::query("SELECT 1")
        .execute(&state.pool)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(Json(HealthResponse { status: "ok" }))
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/api/v1/accounts", get(accounts::list).post(accounts::save))
        .route(
            "/api/v1/accounts/review",
            get(accounts::review_candidates).post(accounts::review),
        )
        .route("/api/v1/accounts/login", post(accounts::login))
        .route("/api/v1/accounts/logout", post(accounts::logout))
        .route("/api/v1/accounts/refresh", post(accounts::refresh))
        .route(
            "/api/v1/accounts/disputes",
            get(accounts::disputes).post(accounts::resolve),
        )
        .route("/health", get(health))
        .route("/api/v1/sync/push", post(sync::push_events))
        .route("/api/v1/sync/pull", get(sync::pull_events))
        .route(
            "/api/v1/sync/archive-catchup",
            get(sync::archive_catchup),
        )
        .route(
            "/api/v1/admin/stores",
            get(admin::list_stores).post(admin::upsert_store),
        )
        .route("/api/v1/admin/inventory", get(admin::get_inventory))
        .route("/api/v1/admin/reports/inventory", get(admin::get_inventory_summary))
        .route(
            "/api/v1/admin/inventory/adjust",
            post(admin::adjust_inventory),
        )
        .route(
            "/api/v1/admin/inventory/{store_id}",
            get(admin::get_store_inventory),
        )
        .route("/api/v1/admin/backup", post(admin::trigger_backup))
        .route("/api/v1/admin/backup/run", post(admin::trigger_backup))
        .route(
            "/api/v1/admin/reports/sales",
            get(reports::get_sales_report),
        )
        .route(
            "/api/v1/admin/reports/corte",
            get(reports::get_corte_report),
        )
        .route(
            "/api/v1/admin/reports/restock-queue",
            get(reports::get_restock_queue),
        )
        .route(
            "/api/v1/admin/reports/restock-queue/reset",
            post(reports::reset_restock_queue),
        )
        .route(
            "/api/v1/updates/status",
            get(updater::status),
        )
        .route(
            "/api/v1/updates/download/{filename}",
            get(updater::download_file),
        )
        .route(
            "/api/v1/updates/files/{filename}",
            get(updater::download_file),
        )
        .route(
            "/api/v1/updates/downloads/{filename}",
            get(updater::download_file),
        )
        .route(
            "/api/v1/updates/{target}/{arch}/{current_version}",
            get(updater::check_update),
        )
        .with_state(state)
}
