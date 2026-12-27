//! Transactional inventory posting over the immutable stock movement ledger.
use crate::domain::{self, DomainError, StockBalance, StockChange};
use chrono::NaiveDate;
use sqlx::{postgres::PgPool, Postgres, Row, Transaction};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StockDirection { In, Out }

impl StockDirection {
    fn as_str(self) -> &'static str {
        match self { Self::In => "in", Self::Out => "out" }
    }
}

#[derive(Debug, Clone)]
pub struct StockMovementCommand {
    pub company_id: Uuid,
    pub warehouse_id: Uuid,
    pub product_id: Uuid,
    pub direction: StockDirection,
    pub quantity_milli: i64,
    /// Used only for receipts. Issues are valued from the weighted-average balance.
    pub receipt_cost_rial: i64,
    pub reference_type: String,
    pub reference_id: String,
    pub business_date: NaiveDate,
    pub note: String,
}

#[derive(Debug, Error)]
pub enum InventoryError {
    #[error("database operation failed")]
    Database(#[from] sqlx::Error),
    #[error("inventory arithmetic failed")]
    Domain(#[from] DomainError),
    #[error("warehouse is missing or inactive")]
    WarehouseUnavailable,
    #[error("product does not track inventory")]
    NotInventoryProduct,
    #[error("outbound movement must not supply a receipt cost")]
    InvalidOutboundCost,
}

pub async fn apply_stock_movement(
    pool: &PgPool,
    command: StockMovementCommand,
) -> Result<StockChange, InventoryError> {
    let mut tx = pool.begin().await?;
    match apply_in_transaction(&mut tx, &command).await {
        Ok(change) => {
            tx.commit().await?;
            Ok(change)
        }
        Err(error) => {
            let _ = tx.rollback().await;
            Err(error)
        }
    }
}

pub(crate) async fn apply_in_transaction(
    tx: &mut Transaction<'_, Postgres>,
    command: &StockMovementCommand,
) -> Result<StockChange, InventoryError> {
    let warehouse = sqlx::query(
        "SELECT active FROM warehouses WHERE company_id=$1 AND id=$2 FOR SHARE"
    )
    .bind(command.company_id).bind(command.warehouse_id)
    .fetch_optional(&mut **tx).await?;
    let warehouse_active = match warehouse {
        Some(row) => row.try_get::<bool, _>("active")?,
        None => false,
    };
    if !warehouse_active { return Err(InventoryError::WarehouseUnavailable); }

    let product = sqlx::query(
        "SELECT track_inventory FROM products WHERE company_id=$1 AND id=$2 FOR SHARE"
    )
    .bind(command.company_id).bind(command.product_id)
    .fetch_optional(&mut **tx).await?;
    let tracks_inventory = match product {
        Some(row) => row.try_get::<bool, _>("track_inventory")?,
        None => false,
    };
    if !tracks_inventory { return Err(InventoryError::NotInventoryProduct); }

    sqlx::query(
        "INSERT INTO inventory_balances(company_id,warehouse_id,product_id,quantity_milli,value_rial) VALUES ($1,$2,$3,0,0) ON CONFLICT DO NOTHING"
    )
    .bind(command.company_id).bind(command.warehouse_id).bind(command.product_id)
    .execute(&mut **tx).await?;

    let row = sqlx::query(
        "SELECT quantity_milli,value_rial FROM inventory_balances WHERE company_id=$1 AND warehouse_id=$2 AND product_id=$3 FOR UPDATE"
    )
    .bind(command.company_id).bind(command.warehouse_id).bind(command.product_id)
    .fetch_one(&mut **tx).await?;
    let current = StockBalance {
        quantity_units: row.try_get("quantity_milli")?,
        value_rial: row.try_get("value_rial")?,
    };

    let change = match command.direction {
        StockDirection::In => domain::receive_stock(Some(current), command.quantity_milli, command.receipt_cost_rial)?,
        StockDirection::Out => {
            if command.receipt_cost_rial != 0 { return Err(InventoryError::InvalidOutboundCost); }
            domain::issue_stock(current, command.quantity_milli)?
        }
    };

    sqlx::query(
        "UPDATE inventory_balances SET quantity_milli=$4,value_rial=$5,version=version+1 WHERE company_id=$1 AND warehouse_id=$2 AND product_id=$3"
    )
    .bind(command.company_id).bind(command.warehouse_id).bind(command.product_id)
    .bind(change.balance.quantity_units).bind(change.balance.value_rial)
    .execute(&mut **tx).await?;

    sqlx::query(
        "INSERT INTO stock_movements(company_id,id,warehouse_id,product_id,direction,quantity_milli,cost_rial,reference_type,reference_id,business_date,note) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)"
    )
    .bind(command.company_id).bind(Uuid::new_v4()).bind(command.warehouse_id).bind(command.product_id)
    .bind(command.direction.as_str()).bind(command.quantity_milli).bind(change.cost_rial)
    .bind(&command.reference_type).bind(&command.reference_id).bind(command.business_date).bind(&command.note)
    .execute(&mut **tx).await?;

    Ok(change)
}
