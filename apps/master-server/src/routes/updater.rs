//! Signed Tauri v2 updater check (`200` + `.sig` or `204` up-to-date) and artifact download.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::Path;

use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::header::{CONTENT_TYPE, HOST};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::routes::AppState;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    pub pub_date: DateTime<Utc>,
    pub platforms: HashMap<String, PlatformRelease>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlatformRelease {
    pub filename: String,
    #[serde(default)]
    pub signature: Option<String>,
    #[serde(default)]
    pub signature_file: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TauriUpdateResponse {
    pub version: String,
    pub notes: String,
    pub pub_date: DateTime<Utc>,
    pub url: String,
    pub signature: String,
}

#[derive(Debug, Serialize)]
struct UpdaterError {
    error: String,
}

pub async fn check_update(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath((target, arch, current_version)): AxumPath<(String, String, String)>,
) -> Response {
    let Some(updater_dir) = &state.updater_dir else {
        return StatusCode::NO_CONTENT.into_response();
    };

    let manifest_path = updater_dir.join("releases.json");
    if !manifest_path.exists() {
        return StatusCode::NO_CONTENT.into_response();
    }

    let manifest_bytes = match tokio::fs::read(&manifest_path).await {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(UpdaterError {
                    error: format!("failed to read release manifest: {e}"),
                }),
            )
                .into_response();
        }
    };

    let release: ReleaseManifest = match serde_json::from_slice(&manifest_bytes) {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(UpdaterError {
                    error: format!("invalid release manifest JSON: {e}"),
                }),
            )
                .into_response();
        }
    };

    match compare_semver(&release.version, &current_version) {
        Some(Ordering::Greater) => {}
        Some(_) => return StatusCode::NO_CONTENT.into_response(),
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(UpdaterError {
                    error: format!("invalid semver version: {current_version}"),
                }),
            )
                .into_response();
        }
    }

    let platform_key = format!("{target}-{arch}");
    let Some(platform) = release
        .platforms
        .get(&platform_key)
        .or_else(|| release.platforms.get(&target))
    else {
        return StatusCode::NO_CONTENT.into_response();
    };

    if !is_safe_filename(&platform.filename) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(UpdaterError {
                error: "unsafe release artifact filename".to_string(),
            }),
        )
            .into_response();
    }

    let signature = match resolve_signature(updater_dir, platform).await {
        Ok(sig) => sig,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(UpdaterError { error: e }),
            )
                .into_response();
        }
    };

    let base_url = state.public_base_url.clone().or_else(|| {
        headers
            .get(HOST)
            .and_then(|v| v.to_str().ok())
            .map(|h| format!("http://{h}"))
    });

    let url = match base_url {
        Some(base) => format!(
            "{}/api/v1/updates/files/{}",
            base.trim_end_matches('/'),
            platform.filename
        ),
        None => format!("/api/v1/updates/files/{}", platform.filename),
    };

    (
        StatusCode::OK,
        Json(TauriUpdateResponse {
            version: release.version,
            notes: release.notes,
            pub_date: release.pub_date,
            url,
            signature,
        }),
    )
        .into_response()
}

pub async fn download_file(
    State(state): State<AppState>,
    AxumPath(filename): AxumPath<String>,
) -> Response {
    if !is_safe_filename(&filename) {
        return (
            StatusCode::BAD_REQUEST,
            Json(UpdaterError {
                error: "invalid filename".to_string(),
            }),
        )
            .into_response();
    }

    let Some(updater_dir) = &state.updater_dir else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let file_path = updater_dir.join(&filename);
    match tokio::fs::read(&file_path).await {
        Ok(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, "application/octet-stream")
            .body(Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn resolve_signature(updater_dir: &Path, platform: &PlatformRelease) -> Result<String, String> {
    if let Some(sig) = &platform.signature {
        let trimmed = sig.trim().to_string();
        if !trimmed.is_empty() {
            return Ok(trimmed);
        }
    }

    let sig_filename = platform
        .signature_file
        .clone()
        .unwrap_or_else(|| format!("{}.sig", platform.filename));
    if !is_safe_filename(&sig_filename) {
        return Err("unsafe signature filename".to_string());
    }
    let sig_path = updater_dir.join(&sig_filename);
    let raw = tokio::fs::read_to_string(&sig_path)
        .await
        .map_err(|e| format!("missing signature file {}: {e}", sig_path.display()))?;
    Ok(raw.trim().to_string())
}

fn is_safe_filename(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
}

fn parse_semver(v: &str) -> Option<(u64, u64, u64)> {
    let clean = v.trim().strip_prefix('v').unwrap_or(v.trim());
    let core = clean.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn compare_semver(a: &str, b: &str) -> Option<Ordering> {
    Some(parse_semver(a)?.cmp(&parse_semver(b)?))
}
