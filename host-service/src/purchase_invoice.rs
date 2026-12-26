//! Internal multi-line credit purchase, goods and services, with recoverable VAT.
//! No public endpoint or tax-law rate selection in this experimental module.
use crate::{post_journal_in_transaction, JournalEntryRequest, JournalLineRequest};
use crate::invoice_math::{add_amount, calculate_invoice, InvoiceLineInput};
use crate::inventory::{apply_in_transaction, StockDirection, StockMovementCommand};
use chrono::NaiveDate;
use sha2::{Digest,Sha256};
use sqlx::{PgPool,Row};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Debug, Clone, serde::Serialize)]
pub struct PurchaseLine {
    pub product_id: Uuid,
    pub amounts: InvoiceLineInput,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PurchaseInvoice {
    pub company: Uuid,
    pub id: Uuid,
    pub supplier: Uuid,
    pub warehouse: Uuid,
    pub date: NaiveDate,
    pub lines: Vec<PurchaseLine>,
    pub discount_rial: i64,
    pub vat_bps: i32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PurchaseResult {
    pub journal_id: Uuid,
    pub number: i64,
    pub total_rial: i64,
}

#[derive(Debug, thiserror::Error)]
pub enum InvoiceError {
    #[error("invalid invoice amount")]
    Amount(#[from] crate::domain::DomainError),
    #[error("purchase command conflict")]
    Conflict,
    #[error("supplier, warehouse or product unavailable")]
    MasterData,
    #[error("required account mapping missing")]
    Mapping,
    #[error("journal rejected")]
    Journal,
    #[error("inventory rejected")]
    Inventory(#[from] crate::inventory::InventoryError),
    #[error("storage failed")]
    Database(#[from] sqlx::Error),
}

pub async fn post_purchase_invoice(pool: &PgPool, p: &PurchaseInvoice) -> Result<PurchaseResult, InvoiceError> {
    let amounts = calculate_invoice(&p.lines.iter().map(|l|l.amounts.clone()).collect::<Vec<_>>(),p.discount_rial,p.vat_bps)?;
    crate::domain::positive_amount_rial(amounts.total_rial)?;
    let hash = format!("{:x}",Sha256::digest(serde_json::to_vec(p).map_err(|_|InvoiceError::Conflict)?));
    let mut tx = pool.begin().await?;
    let reservation = sqlx::query("INSERT INTO purchase_invoice_commands(company_id,id,request_hash) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING RETURNING id")
        .bind(p.company).bind(p.id).bind(&hash).fetch_optional(&mut *tx).await?;
    if reservation.is_none() {
        let row = sqlx::query("SELECT c.request_hash,i.journal_entry_id,i.number,i.total_rial FROM purchase_invoice_commands c JOIN purchase_invoices i USING(company_id,id) WHERE c.company_id=$1 AND c.id=$2")
            .bind(p.company).bind(p.id).fetch_one(&mut *tx).await?;
        if row.try_get::<String,_>("request_hash")? != hash { return Err(InvoiceError::Conflict); }
        let result=PurchaseResult{journal_id:row.try_get("journal_entry_id")?,number:row.try_get("number")?,total_rial:row.try_get("total_rial")?};
        tx.commit().await?;
        return Ok(result);
    }
    let supplier: String = sqlx::query_scalar("SELECT name FROM contacts WHERE company_id=$1 AND id=$2 AND is_active AND role IN ('supplier','both') FOR SHARE")
        .bind(p.company).bind(p.supplier).fetch_optional(&mut *tx).await?.ok_or(InvoiceError::MasterData)?;
    let warehouse: Option<Uuid> = sqlx::query_scalar("SELECT id FROM warehouses WHERE company_id=$1 AND id=$2 AND active FOR SHARE")
        .bind(p.company).bind(p.warehouse).fetch_optional(&mut *tx).await?;
    if warehouse.is_none() { return Err(InvoiceError::MasterData); }
    let ids = p.lines.iter().map(|l|l.product_id).collect::<Vec<_>>();
    let rows = sqlx::query("SELECT id,name,unit_label,track_inventory FROM products WHERE company_id=$1 AND id=ANY($2) AND active_for_purchase ORDER BY id FOR SHARE")
        .bind(p.company).bind(ids).fetch_all(&mut *tx).await?;
    let mut products = BTreeMap::new();
    for row in rows {
        products.insert(row.try_get::<Uuid,_>("id")?,(row.try_get::<String,_>("name")?,row.try_get::<String,_>("unit_label")?,row.try_get::<bool,_>("track_inventory")?));
    }
    let mut inventory = 0;
    let mut expense = 0;
    for (line, calc) in p.lines.iter().zip(&amounts.lines) {
        let product = products.get(&line.product_id).ok_or(InvoiceError::MasterData)?;
        if product.2 { inventory = add_amount(inventory,calc.net_rial)?; }
        else { expense = add_amount(expense,calc.net_rial)?; }
    }
    let rows=sqlx::query("SELECT role,account_id FROM purchase_account_mappings WHERE company_id=$1 ORDER BY role FOR SHARE")
        .bind(p.company).fetch_all(&mut *tx).await?;
    let mut mappings = BTreeMap::new();
    for row in rows { mappings.insert(row.try_get::<String,_>("role")?,row.try_get::<Uuid,_>("account_id")?); }
    let mut journal_lines=Vec::new();
    for (role,debit,credit) in [("inventory",inventory,0),("expense",expense,0),("input_vat",amounts.vat_rial,0),("payable",0,amounts.total_rial)] {
        if debit==0 && credit==0 { continue; }
        journal_lines.push(JournalLineRequest{account_id:*mappings.get(role).ok_or(InvoiceError::Mapping)?,debit_rial:debit,credit_rial:credit});
    }
    let journal=post_journal_in_transaction(&mut tx,p.company,&JournalEntryRequest{
        business_date:p.date,description:format!("Purchase invoice {}",p.id),lines:journal_lines
    }).await.map_err(|_|InvoiceError::Journal)?;
    let number: i64=sqlx::query_scalar("INSERT INTO purchase_invoice_sequences(company_id,next_number) VALUES ($1,2) ON CONFLICT(company_id) DO UPDATE SET next_number=purchase_invoice_sequences.next_number+1 RETURNING next_number-1")
        .bind(p.company).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO purchase_invoices(company_id,id,number,supplier_id,supplier_name,warehouse_id,business_date,journal_entry_id,subtotal_rial,discount_rial,net_rial,vat_bps,vat_rial,total_rial) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)")
        .bind(p.company).bind(p.id).bind(number).bind(p.supplier).bind(supplier).bind(p.warehouse).bind(p.date)
        .bind(journal.journal_entry_id).bind(amounts.subtotal_rial).bind(p.discount_rial).bind(amounts.net_rial).bind(p.vat_bps).bind(amounts.vat_rial).bind(amounts.total_rial).execute(&mut *tx).await?;
    // Deterministic stock lock ordering while preserving original line positions.
    let mut order=(0..p.lines.len()).collect::<Vec<_>>();
    order.sort_by_key(|&i|p.lines[i].product_id);
    for i in order {
        let line=&p.lines[i]; let calc=&amounts.lines[i];
        let (name,unit,tracked)=products.get(&line.product_id).ok_or(InvoiceError::MasterData)?;
        if *tracked {
            apply_in_transaction(&mut tx,&StockMovementCommand{
                company_id:p.company,warehouse_id:p.warehouse,product_id:line.product_id,direction:StockDirection::In,
                quantity_milli:line.amounts.quantity_milli,receipt_cost_rial:calc.net_rial,
                reference_type:"purchase_invoice".into(),reference_id:p.id.to_string(),business_date:p.date,note:format!("line {}",i+1),
            }).await?;
        }
        sqlx::query("INSERT INTO purchase_invoice_lines(company_id,invoice_id,position,product_id,product_name,unit_label,track_inventory,quantity_milli,unit_price_rial,gross_rial,line_discount_rial,net_rial) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)")
            .bind(p.company).bind(p.id).bind((i+1) as i32).bind(line.product_id).bind(name).bind(unit).bind(*tracked)
            .bind(line.amounts.quantity_milli).bind(line.amounts.unit_price_rial).bind(calc.gross_rial).bind(line.amounts.discount_rial).bind(calc.net_rial).execute(&mut *tx).await?;
    }
    sqlx::query("UPDATE purchase_invoices SET sealed=true WHERE company_id=$1 AND id=$2").bind(p.company).bind(p.id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(PurchaseResult{journal_id:journal.journal_entry_id,number,total_rial:amounts.total_rial})
}
