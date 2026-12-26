//! Internal single-line credit purchase proof of concept; not a public API.
use super::{post_journal_in_transaction, JournalEntryRequest, JournalLineRequest};
use crate::inventory::{apply_in_transaction, StockDirection, StockMovementCommand};
use chrono::NaiveDate;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct Purchase {
    pub company: Uuid,
    pub id: Uuid,
    pub supplier: Uuid,
    pub warehouse: Uuid,
    pub product: Uuid,
    pub date: NaiveDate,
    pub quantity_milli: i64,
    pub cost_rial: i64,
    pub inventory_account: Uuid,
    pub payable_account: Uuid,
}

#[derive(Debug, thiserror::Error)]
pub enum PurchaseError {
    #[error("invalid purchase")]
    Invalid,
    #[error("supplier unavailable")]
    Supplier,
    #[error("product unavailable for purchase")]
    Product,
    #[error("journal rejected")]
    Journal,
    #[error("inventory rejected")]
    Inventory(#[from] crate::inventory::InventoryError),
    #[error("database rejected purchase")]
    Database(#[from] sqlx::Error),
}

pub async fn post_purchase(pool: &PgPool, p: &Purchase) -> Result<Uuid, PurchaseError> {
    if p.inventory_account == p.payable_account || p.quantity_milli <= 0 ||
        crate::domain::positive_amount_rial(p.cost_rial).is_err() {
        return Err(PurchaseError::Invalid);
    }
    let mut tx = pool.begin().await?;
    let supplier: Option<Uuid> = sqlx::query_scalar("SELECT id FROM contacts WHERE company_id=$1 AND id=$2 AND is_active AND role IN ('supplier','both') FOR SHARE")
        .bind(p.company).bind(p.supplier).fetch_optional(&mut *tx).await?;
    if supplier.is_none() { return Err(PurchaseError::Supplier); }
    let product: Option<Uuid> = sqlx::query_scalar("SELECT id FROM products WHERE company_id=$1 AND id=$2 AND active_for_purchase AND track_inventory FOR SHARE")
        .bind(p.company).bind(p.product).fetch_optional(&mut *tx).await?;
    if product.is_none() { return Err(PurchaseError::Product); }
    let journal = post_journal_in_transaction(&mut tx, p.company, &JournalEntryRequest {
        business_date: p.date,
        description: format!("Purchase {}", p.id),
        lines: vec![
            JournalLineRequest { account_id:p.inventory_account, debit_rial:p.cost_rial, credit_rial:0 },
            JournalLineRequest { account_id:p.payable_account, debit_rial:0, credit_rial:p.cost_rial },
        ],
    }).await.map_err(|_| PurchaseError::Journal)?;
    apply_in_transaction(&mut tx, &StockMovementCommand {
        company_id:p.company, warehouse_id:p.warehouse, product_id:p.product,
        direction:StockDirection::In, quantity_milli:p.quantity_milli, receipt_cost_rial:p.cost_rial,
        reference_type:"purchase_receipt".into(), reference_id:p.id.to_string(),
        business_date:p.date, note:String::new(),
    }).await?;
    sqlx::query("INSERT INTO purchase_receipts(company_id,id,supplier_id,warehouse_id,product_id,business_date,quantity_milli,cost_rial,journal_entry_id) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)")
        .bind(p.company).bind(p.id).bind(p.supplier).bind(p.warehouse).bind(p.product).bind(p.date)
        .bind(p.quantity_milli).bind(p.cost_rial).bind(journal.journal_entry_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(journal.journal_entry_id)
}
