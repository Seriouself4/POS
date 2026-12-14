//! Bearer token authentication extractors for store sync and admin routes.

use axum::extract::FromRequestParts;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use pos_core::domain::inventory::StoreRole;
use serde::Serialize;
use sqlx::Row;
use uuid::Uuid;

use crate::crypto::{constant_time_eq, sha256_hex};
use crate::routes::AppState;

#[derive(Debug, Clone)]
pub struct AuthenticatedStore {
    pub store_id: Uuid,
    pub code: String,
    pub name: String,
    pub role: StoreRole,
}

#[derive(Debug, Clone)]
pub struct AdminPrincipal {
    pub store: Option<AuthenticatedStore>,
}

#[derive(Debug, Serialize)]
pub struct AuthErrorBody {
    pub error: String,
}

#[derive(Debug)]
pub struct AuthRejection {
    pub status: StatusCode,
    pub message: String,
}

impl IntoResponse for AuthRejection {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(AuthErrorBody {
                error: self.message,
            }),
        )
            .into_response()
    }
}

pub fn extract_bearer_token(parts: &Parts) -> Result<&str, AuthRejection> {
    let header = parts
        .headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| AuthRejection {
            status: StatusCode::UNAUTHORIZED,
            message: "missing Authorization header".to_string(),
        })?;

    let token = header
        .strip_prefix("Bearer ")
        .or_else(|| header.strip_prefix("bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| AuthRejection {
            status: StatusCode::UNAUTHORIZED,
            message: "invalid Bearer token".to_string(),
        })?;

    Ok(token)
}

pub fn parse_store_role(role: &str) -> Result<StoreRole, AuthRejection> {
    match role.to_ascii_lowercase().as_str() {
        "master" => Ok(StoreRole::Master),
        "satellite" => Ok(StoreRole::Satellite),
        other => Err(AuthRejection {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: format!("unknown store role in database: {other}"),
        }),
    }
}

async fn authenticate_store_token(
    state: &AppState,
    token: &str,
) -> Result<AuthenticatedStore, AuthRejection> {
    let token_hash = sha256_hex(token.as_bytes());
    let rows = sqlx::query(
        "SELECT id, code, name, role, api_token_hash FROM stores WHERE is_active = TRUE",
    )
    .fetch_all(&state.pool)
    .await
    .map_err(|e| AuthRejection {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: format!("auth database error: {e}"),
    })?;

    for row in rows {
        let stored_hash: Option<String> = row.try_get("api_token_hash").map_err(|e| AuthRejection {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: format!("auth column error: {e}"),
        })?;
        if let Some(stored_hash) = stored_hash {
            if constant_time_eq(stored_hash.as_bytes(), token_hash.as_bytes()) {
                let role_str: String = row.try_get("role").map_err(|e| AuthRejection {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    message: format!("auth role error: {e}"),
                })?;
                return Ok(AuthenticatedStore {
                    store_id: row.try_get("id").map_err(|e| AuthRejection {
                        status: StatusCode::INTERNAL_SERVER_ERROR,
                        message: format!("auth id error: {e}"),
                    })?,
                    code: row.try_get("code").map_err(|e| AuthRejection {
                        status: StatusCode::INTERNAL_SERVER_ERROR,
                        message: format!("auth code error: {e}"),
                    })?,
                    name: row.try_get("name").map_err(|e| AuthRejection {
                        status: StatusCode::INTERNAL_SERVER_ERROR,
                        message: format!("auth name error: {e}"),
                    })?,
                    role: parse_store_role(&role_str)?,
                });
            }
        }
    }

    Err(AuthRejection {
        status: StatusCode::UNAUTHORIZED,
        message: "invalid store token".to_string(),
    })
}

impl FromRequestParts<AppState> for AuthenticatedStore {
    type Rejection = AuthRejection;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let token = extract_bearer_token(parts)?;
        authenticate_store_token(state, token).await
    }
}

impl FromRequestParts<AppState> for AdminPrincipal {
    type Rejection = AuthRejection;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let token = extract_bearer_token(parts)?;
        if let Some(expected_admin) = &state.admin_token {
            if constant_time_eq(token.as_bytes(), expected_admin.as_bytes()) {
                return Ok(Self { store: None });
            }
        }

        let store = authenticate_store_token(state, token).await?;
        if store.role != StoreRole::Master {
            return Err(AuthRejection {
                status: StatusCode::FORBIDDEN,
                message: "admin endpoint requires Master store role or admin token".to_string(),
            });
        }
        Ok(Self { store: Some(store) })
    }
}
