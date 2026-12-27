//! Master-only admin routes: store registration, inventory adjustments, and backups.

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use pos_core::domain::inventory::StoreRole;
use pos_core::sync::protocol::{InventoryAdjustedPayload, SyncEnvelope, SyncEvent};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

use crate::auth::AdminPrincipal;
use crate::backup::{run_backup, BackupRunResult};
use crate::crypto::sha256_hex;
use crate::routes::sync::apply_event_projection;
use crate::routes::AppState;

#[derive(Debug, Serialize)]
struct AdminErrorBody {
    error: String,
}

#[derive(Debug)]
pub struct AdminError {
    pub status: StatusCode,
    pub message: String,
}

impl IntoResponse for AdminError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(AdminErrorBody {
                error: self.message,
            }),
        )
            .into_response()
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StoreInfo {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub role: String,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct UpsertStoreRequest {
    pub id: Option<Uuid>,
    pub code: String,
    pub name: String,
    pub role: StoreRole,
    pub api_token: String,
    #[serde(default = "default_true")]
    pub is_active: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct AdminInventoryAdjustRequest {
    pub target_store_id: Uuid,
    pub product_id: Uuid,
    pub delta: i64,
    pub reason: String,
    pub event_id: Option<Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AdminInventoryAdjustResponse {
    pub event_id: Uuid,
    pub server_seq: i64,
}

#[derive(Debug, Deserialize)]
pub struct InventoryQuery {
    pub store_id: Option<Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StoreInventoryRow {
    pub store_id: Uuid,
    pub product_id: Uuid,
    pub quantity: i64,
    pub apartados_qty: i64,
    pub reserved_un_deducted_qty: i64,
    pub available_qty: i64,
}

pub(super) fn restrict_stock(admin: &AdminPrincipal, target: Uuid) -> Result<(), AdminError> {
    if admin.store.as_ref().is_some_and(|s| s.store_id != target)
        && !admin
            .account
            .as_ref()
            .is_some_and(|a| a.allows("stock_other"))
    {
        return Err(AdminError {
            status: StatusCode::FORBIDDEN,
            message: "Sin acceso a otra tienda".into(),
        });
    }
    Ok(())
}

pub async fn list_stores(
    _admin: AdminPrincipal,
    State(state): State<AppState>,
) -> Result<Json<Vec<StoreInfo>>, AdminError> {
    let rows = sqlx::query(
        "SELECT id, code, name, role, is_active, created_at FROM stores WHERE ($1::uuid IS NULL OR id=$1) ORDER BY created_at ASC",
    )
    .bind(_admin.store.as_ref().filter(|_| !_admin.account.as_ref().is_some_and(|a| a.allows("stock_other") || a.allows("reports"))).map(|s|s.store_id))
    .fetch_all(&state.pool)
    .await
    .map_err(|e| AdminError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: format!("list stores failed: {e}"),
    })?;

    let mut stores = Vec::with_capacity(rows.len());
    for row in rows {
        stores.push(StoreInfo {
            id: row.try_get("id").map_err(|e| AdminError {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                message: e.to_string(),
            })?,
            code: row.try_get("code").map_err(|e| AdminError {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                message: e.to_string(),
            })?,
            name: row.try_get("name").map_err(|e| AdminError {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                message: e.to_string(),
            })?,
            role: row.try_get("role").map_err(|e| AdminError {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                message: e.to_string(),
            })?,
            is_active: row.try_get("is_active").map_err(|e| AdminError {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                message: e.to_string(),
            })?,
            created_at: row.try_get("created_at").map_err(|e| AdminError {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                message: e.to_string(),
            })?,
        });
    }

    Ok(Json(stores))
}

pub async fn upsert_store(
    _admin: AdminPrincipal,
    State(state): State<AppState>,
    Json(req): Json<UpsertStoreRequest>,
) -> Result<Json<StoreInfo>, AdminError> {
    let store_id = req.id.unwrap_or_else(Uuid::new_v4);
    let role_str = match req.role {
        StoreRole::Master => "master",
        StoreRole::Satellite => "satellite",
    };
    let token_hash = sha256_hex(req.api_token.as_bytes());

    let row = sqlx::query(
        "INSERT INTO stores (id, code, name, role, api_token_hash, is_active)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (id) DO UPDATE SET
            code = EXCLUDED.code,
            name = EXCLUDED.name,
            role = EXCLUDED.role,
            api_token_hash = EXCLUDED.api_token_hash,
            is_active = EXCLUDED.is_active
         RETURNING id, code, name, role, is_active, created_at",
    )
    .bind(store_id)
    .bind(&req.code)
    .bind(&req.name)
    .bind(role_str)
    .bind(token_hash)
    .bind(req.is_active)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| AdminError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: format!("upsert store failed: {e}"),
    })?;

    Ok(Json(StoreInfo {
        id: row.try_get("id").map_err(|e| AdminError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: e.to_string(),
        })?,
        code: row.try_get("code").map_err(|e| AdminError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: e.to_string(),
        })?,
        name: row.try_get("name").map_err(|e| AdminError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: e.to_string(),
        })?,
        role: row.try_get("role").map_err(|e| AdminError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: e.to_string(),
        })?,
        is_active: row.try_get("is_active").map_err(|e| AdminError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: e.to_string(),
        })?,
        created_at: row.try_get("created_at").map_err(|e| AdminError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: e.to_string(),
        })?,
    }))
}

pub async fn adjust_inventory(
    admin: AdminPrincipal,
    State(state): State<AppState>,
    Json(req): Json<AdminInventoryAdjustRequest>,
) -> Result<Json<AdminInventoryAdjustResponse>, AdminError> {
    restrict_stock(&admin, req.target_store_id)?;
    let store = admin.store.ok_or_else(|| AdminError {
        status: StatusCode::FORBIDDEN,
        message: "Falta la tienda".into(),
    })?;
    let origin_store_id = store.store_id;
    let event_id = req.event_id.unwrap_or_else(Uuid::new_v4);
    let envelope = SyncEnvelope {
        event_id,
        origin_store_id,
        auth: None,
        origin_role: store.role,
        occurred_at: Utc::now(),
        event: SyncEvent::InventoryAdjusted(InventoryAdjustedPayload {
            store_id: req.target_store_id,
            product_id: req.product_id,
            delta: req.delta,
            reason: req.reason,
            cashier_id: admin.actor,
        }),
    };

    let payload_json = serde_json::to_value(&envelope.event).map_err(|e| AdminError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: e.to_string(),
    })?;

    let mut tx = state.pool.begin().await.map_err(|e| AdminError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: e.to_string(),
    })?;

    let server_seq: i64 = sqlx::query_scalar(
        "INSERT INTO sync_events (event_id, origin_store_id, origin_role, event_type, payload_json, occurred_at, actor_id, grant_version)
         VALUES ($1, $2, $5, 'inventory_adjusted', $3, $4, $6, $7)
         RETURNING server_seq",
    )
    .bind(envelope.event_id)
    .bind(envelope.origin_store_id)
    .bind(payload_json)
    .bind(envelope.occurred_at)
    .bind(if store.role==StoreRole::Master {"master"}else{"satellite"})
    .bind(admin.actor)
    .bind(admin.grant_version)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| AdminError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: format!("insert sync_events failed: {e}"),
    })?;

    apply_event_projection(&mut tx, &envelope)
        .await
        .map_err(|e| AdminError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: format!("apply inventory adjustment failed: {e}"),
        })?;

    crate::routes::accounts::audit(
        &mut tx,
        admin.actor,
        Some(origin_store_id),
        "adjust_inventory",
        Some(event_id),
    )
    .await
    .map_err(|e| AdminError {
        status: e.status,
        message: e.message,
    })?;

    tx.commit().await.map_err(|e| AdminError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: e.to_string(),
    })?;

    Ok(Json(AdminInventoryAdjustResponse {
        event_id,
        server_seq,
    }))
}

const INVENTORY_AVAILABILITY_SELECT: &str = "SELECT
    si.store_id,
    si.product_id,
    si.quantity,
    COALESCE(holds.apartados_qty, 0)::bigint AS apartados_qty,
    COALESCE(holds.reserved_un_deducted_qty, 0)::bigint AS reserved_un_deducted_qty,
    GREATEST(0, si.quantity - COALESCE(holds.reserved_un_deducted_qty, 0))::bigint AS available_qty
FROM store_inventory si
LEFT JOIN (
    SELECT
        l.store_id,
        li.product_id,
        SUM(li.quantity)::bigint AS apartados_qty,
        SUM(CASE WHEN NOT l.stock_already_deducted THEN li.quantity ELSE 0 END)::bigint AS reserved_un_deducted_qty
    FROM layaway_items li
    JOIN layaways l ON l.id = li.layaway_id
    WHERE l.status = 'open'
    GROUP BY l.store_id, li.product_id
) holds ON holds.store_id = si.store_id AND holds.product_id = si.product_id";

pub async fn get_inventory(
    _admin: AdminPrincipal,
    State(state): State<AppState>,
    Query(query): Query<InventoryQuery>,
) -> Result<Json<Vec<StoreInventoryRow>>, AdminError> {
    let scope = _admin
        .store
        .as_ref()
        .filter(|_| {
            !_admin
                .account
                .as_ref()
                .is_some_and(|a| a.allows("stock_other"))
        })
        .map(|s| s.store_id);
    let rows = match scope.or(query.store_id) {
        Some(store_id) => {
            sqlx::query(&format!(
                "{INVENTORY_AVAILABILITY_SELECT} WHERE si.store_id = $1 ORDER BY si.product_id ASC"
            ))
            .bind(store_id)
            .fetch_all(&state.pool)
            .await
        }
        None => {
            sqlx::query(&format!(
                "{INVENTORY_AVAILABILITY_SELECT} ORDER BY si.store_id ASC, si.product_id ASC"
            ))
            .fetch_all(&state.pool)
            .await
        }
    }
    .map_err(|e| AdminError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: format!("query inventory failed: {e}"),
    })?;

    rows_to_inventory(rows)
}

pub async fn get_store_inventory(
    _admin: AdminPrincipal,
    State(state): State<AppState>,
    AxumPath(store_id): AxumPath<Uuid>,
) -> Result<Json<Vec<StoreInventoryRow>>, AdminError> {
    restrict_stock(&_admin, store_id)?;
    let rows = sqlx::query(&format!(
        "{INVENTORY_AVAILABILITY_SELECT} WHERE si.store_id = $1 ORDER BY si.product_id ASC"
    ))
    .bind(store_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| AdminError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: format!("query inventory failed: {e}"),
    })?;

    rows_to_inventory(rows)
}

fn rows_to_inventory(
    rows: Vec<sqlx::postgres::PgRow>,
) -> Result<Json<Vec<StoreInventoryRow>>, AdminError> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(StoreInventoryRow {
            store_id: row.try_get("store_id").map_err(|e| AdminError {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                message: e.to_string(),
            })?,
            product_id: row.try_get("product_id").map_err(|e| AdminError {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                message: e.to_string(),
            })?,
            quantity: row.try_get("quantity").map_err(|e| AdminError {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                message: e.to_string(),
            })?,
            apartados_qty: row.try_get("apartados_qty").map_err(|e| AdminError {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                message: e.to_string(),
            })?,
            reserved_un_deducted_qty: row.try_get("reserved_un_deducted_qty").map_err(|e| {
                AdminError {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    message: e.to_string(),
                }
            })?,
            available_qty: row.try_get("available_qty").map_err(|e| AdminError {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                message: e.to_string(),
            })?,
        });
    }
    Ok(Json(out))
}

pub async fn trigger_backup(
    _admin: AdminPrincipal,
    State(state): State<AppState>,
) -> Result<Json<BackupRunResult>, AdminError> {
    let Some(config) = state.backup_config.clone() else {
        return Err(AdminError {
            status: StatusCode::BAD_REQUEST,
            message: "backup_config not configured".to_string(),
        });
    };

    let res = tokio::task::spawn_blocking(move || run_backup(&config))
        .await
        .map_err(|e| AdminError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: format!("backup task join error: {e}"),
        })?
        .map_err(|e| AdminError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: format!("backup failed: {e}"),
        })?;

    Ok(Json(res))
}

pub async fn get_inventory_summary(
    admin: AdminPrincipal,
    State(state): State<AppState>,
    Query(query): Query<pos_core::inventory_report::InventorySummaryQuery>,
) -> Result<Json<pos_core::inventory_report::InventorySummaryResponse>, AdminError> {
    use pos_core::catalog_normalize::OriginType;
    use pos_core::inventory_report::{aggregate_inventory, InventoryItem};
    let is_all_stores = query.all_stores || query.store_id.as_deref() == Some("__all__");
    let target_opt: Option<Uuid> = if is_all_stores {
        if !admin.account.as_ref().is_some_and(|a| a.allows("stock_other")) {
            return Err(AdminError {
                status: StatusCode::FORBIDDEN,
                message: "Sin acceso al inventario".into(),
            });
        }
        None
    } else {
        let own = admin
            .store
            .as_ref()
            .ok_or(AdminError {
                status: StatusCode::FORBIDDEN,
                message: "Sesión requerida".into(),
            })?
            .store_id;
        let target = query
            .store_id
            .as_deref()
            .map(str::parse::<Uuid>)
            .transpose()
            .map_err(|e| AdminError {
                status: StatusCode::BAD_REQUEST,
                message: e.to_string(),
            })?
            .unwrap_or(own);
        restrict_stock(&admin, target)?;
        let grant = if target == own {
            "stock_local"
        } else {
            "stock_other"
        };
        if !admin.account.as_ref().is_some_and(|a| a.allows(grant)) {
            return Err(AdminError {
                status: StatusCode::FORBIDDEN,
                message: "Sin acceso al inventario".into(),
            });
        }
        Some(target)
    };
    let db_error = |e: sqlx::Error| AdminError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: e.to_string(),
    };
    let store_name: String = match target_opt {
        None => "Todas las sucursales".into(),
        Some(target) => sqlx::query_scalar("SELECT name FROM stores WHERE id=$1")
            .bind(target)
            .fetch_optional(&state.pool)
            .await
            .map_err(db_error)?
            .ok_or(AdminError {
                status: StatusCode::NOT_FOUND,
                message: "Sucursal no encontrada".into(),
            })?,
    };
    let rows = sqlx::query(
        "SELECT p.id,p.sku,p.barcode,p.name,COALESCE(pg.name,'') estilo,COALESCE(d.name,'General') category,
                COALESCE(p.color,'') color,COALESCE(p.size,'') size,
                COALESCE(p.origin_type,d.origin_type,'manufactured') origin_type,
                s.id store_id,s.code store_code,s.name store_name,
                COALESCE(si.quantity,0) stock_qty, si.quantity IS NULL AS stock_missing,
                COALESCE(holds.apartados,0)::bigint apartados_qty,COALESCE(holds.reserved,0)::bigint reserved_qty,
                COALESCE(si.min_stock,p.min_stock)::bigint min_stock,
                last_sale.last_sold_at
         FROM products p
         CROSS JOIN stores s
         LEFT JOIN product_groups pg ON pg.id=p.group_id
         LEFT JOIN departments d ON d.id=p.department_id AND d.deleted_at IS NULL
         LEFT JOIN store_inventory si ON si.product_id=p.id AND si.store_id=s.id
         LEFT JOIN (
             SELECT li.product_id,l.store_id,SUM(li.quantity) apartados,
                    SUM(CASE WHEN NOT l.stock_already_deducted THEN li.quantity ELSE 0 END) reserved
             FROM layaway_items li JOIN layaways l ON l.id=li.layaway_id
             WHERE l.status='open' AND ($1::UUID IS NULL OR l.store_id=$1)
             GROUP BY li.product_id,l.store_id
         ) holds ON holds.product_id=p.id AND holds.store_id=s.id
         LEFT JOIN (
             SELECT sti.product_id,MAX(st.sold_at) last_sold_at
             FROM sales_ticket_items sti JOIN sales_tickets st ON st.id=sti.ticket_id
             WHERE st.status='completed' AND ($1::UUID IS NULL OR st.store_id=$1)
             GROUP BY sti.product_id
         ) last_sale ON last_sale.product_id=p.id
         WHERE p.is_active AND (($1::UUID IS NULL AND s.is_active) OR s.id=$1)",
    )
    .bind(target_opt)
    .fetch_all(&state.pool)
    .await
    .map_err(db_error)?;
    let now = chrono::Utc::now();
    let items = rows
        .iter()
        .map(|r| {
            let origin_raw: Option<String> = r.try_get("origin_type")?;
            let last_sold_dt: Option<chrono::DateTime<chrono::Utc>> = r.try_get("last_sold_at")?;
            Ok(InventoryItem {
                product_id: r.try_get::<Uuid, _>("id")?.to_string(),
                sku: r.try_get("sku")?,
                barcode: r.try_get("barcode")?,
                name: r.try_get("name")?,
                estilo: r.try_get("estilo")?,
                category: r.try_get("category")?,
                color: r.try_get("color")?,
                size: r.try_get("size")?,
                origin_type: origin_raw
                    .as_deref()
                    .and_then(OriginType::parse)
                    .unwrap_or_default(),
                stock_qty: r.try_get("stock_qty")?,
                stock_missing: r.try_get("stock_missing")?,
                apartados_qty: r.try_get("apartados_qty")?,
                reserved_un_deducted_qty: r.try_get("reserved_qty")?,
                min_stock: r.try_get("min_stock")?,
                store_id: r.try_get::<Uuid, _>("store_id")?.to_string(),
                store_code: r.try_get("store_code")?,
                store_name: r.try_get("store_name")?,
                last_sold_at: last_sold_dt.map(|t| t.to_rfc3339()),
                days_since_last_sale: last_sold_dt.map(|t| (now - t).num_days().max(0)),
                ..Default::default()
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(db_error)?;
    let response_store_id = match target_opt {
        None => "__all__".into(),
        Some(target) => target.to_string(),
    };
    Ok(Json(aggregate_inventory(
        items,
        &query,
        response_store_id,
        store_name,
        false,
    )))
}
