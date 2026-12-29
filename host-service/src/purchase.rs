//! Internal single-line credit purchase proof of concept; not a public API.
use super::{post_journal_in_transaction, JournalEntryRequest, JournalLineRequest};
use crate::auth::{record_financial_audit_event, validate_actor_in_transaction, ActorContext};
use crate::inventory::{apply_in_transaction, StockDirection, StockMovementCommand};
use chrono::NaiveDate;
use sqlx::{PgPool, Row};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Debug, Clone, serde::Serialize)]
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
    #[error("purchase identifier reused with different content")]
    Conflict,
    #[error("supplier unavailable")]
    Supplier,
    #[error("product unavailable for purchase")]
    Product,
    #[error("journal rejected")]
    Journal,
    #[error("financial actor is not authorized for purchase posting")]
    Unauthorized,
    #[error("inventory rejected")]
    Inventory(#[from] crate::inventory::InventoryError),
    #[error("database rejected purchase")]
    Database(#[from] sqlx::Error),
}

pub async fn post_purchase(pool: &PgPool, actor: &ActorContext, p: &Purchase) -> Result<Uuid, PurchaseError> {
    if p.inventory_account == p.payable_account || p.quantity_milli <= 0 ||
        crate::domain::positive_amount_rial(p.cost_rial).is_err() {
        return Err(PurchaseError::Invalid);
    }
    let mut tx = pool.begin().await?;
    validate_actor_in_transaction(&mut tx, actor, p.company, "purchases.post")
        .await.map_err(|_| PurchaseError::Unauthorized)?;
    // Use a dedicated namespace and a stable command ID. The reservation,
    // accounting entry, stock receipt and replay result commit together.
    let key = format!("purchase:{}", p.id);
    let bytes = serde_json::to_vec(p).map_err(|_| PurchaseError::Invalid)?;
    let hash = format!("{:x}", Sha256::digest(bytes));
    let inserted = sqlx::query("INSERT INTO idempotency_records(company_id,idempotency_key,request_hash) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING RETURNING company_id")
        .bind(p.company).bind(&key).bind(&hash).fetch_optional(&mut *tx).await?;
    if inserted.is_none() {
        let row = sqlx::query("SELECT request_hash,response_json FROM idempotency_records WHERE company_id=$1 AND idempotency_key=$2 FOR UPDATE")
            .bind(p.company).bind(&key).fetch_one(&mut *tx).await?;
        if row.try_get::<String,_>("request_hash")? != hash { return Err(PurchaseError::Conflict); }
        let response: serde_json::Value = row.try_get("response_json")?;
        let journal: Uuid = serde_json::from_value(response).map_err(|_| PurchaseError::Invalid)?;
        tx.commit().await?;
        return Ok(journal);
    }
    let supplier: Option<Uuid> = sqlx::query_scalar("SELECT id FROM contacts WHERE company_id=$1 AND id=$2 AND is_active AND role IN ('supplier','both') FOR SHARE")
        .bind(p.company).bind(p.supplier).fetch_optional(&mut *tx).await?;
    if supplier.is_none() { return Err(PurchaseError::Supplier); }
    let product: Option<Uuid> = sqlx::query_scalar("SELECT id FROM products WHERE company_id=$1 AND id=$2 AND active_for_purchase AND track_inventory FOR SHARE")
        .bind(p.company).bind(p.product).fetch_optional(&mut *tx).await?;
    if product.is_none() { return Err(PurchaseError::Product); }
    let journal = post_journal_in_transaction(&mut tx, actor, p.company, &JournalEntryRequest {
        business_date: p.date,
        description: format!("Purchase {}", p.id),
        lines: vec![
            JournalLineRequest { account_id:p.inventory_account, debit_rial:p.cost_rial, credit_rial:0 },
            JournalLineRequest { account_id:p.payable_account, debit_rial:0, credit_rial:p.cost_rial },
        ],
    }).await.map_err(|_| PurchaseError::Journal)?;
    apply_in_transaction(&mut tx, actor, &StockMovementCommand {
        company_id:p.company, warehouse_id:p.warehouse, product_id:p.product,
        direction:StockDirection::In, quantity_milli:p.quantity_milli, receipt_cost_rial:p.cost_rial,
        reference_type:"purchase_receipt".into(), reference_id:p.id.to_string(),
        business_date:p.date, note:String::new(),
    }).await?;
    sqlx::query("INSERT INTO purchase_receipts(company_id,id,supplier_id,warehouse_id,product_id,business_date,quantity_milli,cost_rial,journal_entry_id,actor_user_id) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
        .bind(p.company).bind(p.id).bind(p.supplier).bind(p.warehouse).bind(p.product).bind(p.date)
        .bind(p.quantity_milli).bind(p.cost_rial).bind(journal.journal_entry_id).bind(actor.user_id())
        .execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO purchase_receipt_account_snapshots(company_id,receipt_id,role,account_id)
         VALUES($1,$2,'inventory',$3),($1,$2,'payable',$4)"
    )
    .bind(p.company).bind(p.id).bind(p.inventory_account).bind(p.payable_account)
    .execute(&mut *tx).await?;
    let party_ledger_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO party_ledger_entries(
            company_id,id,contact_id,party_role,source_type,source_id,business_date,
            journal_entry_id,debit_rial,credit_rial,actor_user_id
         ) VALUES($1,$2,$3,'supplier','purchase_receipt',$4,$5,$6,0,$7,$8)"
    )
    .bind(p.company).bind(party_ledger_id).bind(p.supplier).bind(p.id)
    .bind(p.date).bind(journal.journal_entry_id).bind(p.cost_rial).bind(actor.user_id())
    .execute(&mut *tx).await?;
    record_financial_audit_event(
        &mut tx, actor, "financial.party_ledger_posted", "party_ledger_entry",
        party_ledger_id, Some(journal.journal_entry_id),
        serde_json::json!({"source_type":"purchase_receipt","source_id":p.id})
    ).await?;
    record_financial_audit_event(
        &mut tx, actor, "financial.purchase_receipt_posted", "purchase_receipt",
        p.id, Some(journal.journal_entry_id),
        serde_json::json!({"party_ledger_entry_id":party_ledger_id})
    ).await?;
    sqlx::query("UPDATE idempotency_records SET response_json=$3 WHERE company_id=$1 AND idempotency_key=$2")
        .bind(p.company).bind(&key).bind(serde_json::json!(journal.journal_entry_id)).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(journal.journal_entry_id)
}
