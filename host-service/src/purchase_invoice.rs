//! Internal multi-line credit purchase, goods and services, with recoverable VAT.
//! Effective-dated tax rules are selected explicitly by company, code and invoice date.
use crate::{post_journal_in_transaction, JournalEntryRequest, JournalLineRequest};
use crate::auth::{record_financial_audit_event, validate_actor_in_transaction, ActorContext};
use crate::invoice_math::{add_amount, calculate_invoice, calculate_invoice_by_tax_rates, InvoiceLineInput};
use crate::tax::{resolve_tax_rule, TaxPolicyError};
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

#[derive(Debug, Clone, Copy)]
enum PurchaseTaxPolicy<'a> {
    /// Backward-compatible single-rate mode from the invoice header.
    LegacyUniform,
    /// Resolve exactly one immutable tax rule for each invoice line.
    EffectiveDated { tax_codes: &'a [String] },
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
    #[error("one tax code is required for every purchase line")]
    TaxCodeCount,
    #[error("tax policy resolution failed")]
    TaxPolicy(#[from] TaxPolicyError),
    #[error("journal rejected")]
    Journal,
    #[error("financial actor is not authorized for purchase posting")]
    Unauthorized,
    #[error("inventory rejected")]
    Inventory(#[from] crate::inventory::InventoryError),
    #[error("storage failed")]
    Database(#[from] sqlx::Error),
}

pub async fn post_purchase_invoice(pool: &PgPool, actor: &ActorContext, p: &PurchaseInvoice) -> Result<PurchaseResult, InvoiceError> {
    post_purchase_invoice_internal(pool, actor, p, PurchaseTaxPolicy::LegacyUniform).await
}

/// Post with one ordered tax code per line. The Host resolves all rules using
/// the invoice date; clients never supply authoritative rates or rule IDs.
pub async fn post_purchase_invoice_with_tax_policy(
    pool: &PgPool,
    actor: &ActorContext,
    p: &PurchaseInvoice,
    ordered_tax_codes: &[String],
) -> Result<PurchaseResult, InvoiceError> {
    post_purchase_invoice_internal(
        pool,
        actor,
        p,
        PurchaseTaxPolicy::EffectiveDated { tax_codes: ordered_tax_codes },
    ).await
}

async fn post_purchase_invoice_internal(
    pool: &PgPool,
    actor: &ActorContext,
    p: &PurchaseInvoice,
    policy: PurchaseTaxPolicy<'_>,
) -> Result<PurchaseResult, InvoiceError> {
    // Preserve legacy validation order as well as its exact request hash: invalid
    // legacy amounts must fail before an existing command can produce a replay conflict.
    let legacy_amounts = match policy {
        PurchaseTaxPolicy::LegacyUniform => {
            let amounts = calculate_invoice(
                &p.lines.iter().map(|line| line.amounts.clone()).collect::<Vec<_>>(),
                p.discount_rial,
                p.vat_bps,
            )?;
            crate::domain::positive_amount_rial(amounts.total_rial)?;
            Some(amounts)
        }
        PurchaseTaxPolicy::EffectiveDated { tax_codes } => {
            // Reject oversized or structurally incomplete commands before opening a
            // transaction or issuing one rule lookup per line.
            if p.lines.is_empty() || p.lines.len() > 250 {
                return Err(InvoiceError::Amount(crate::domain::DomainError::InvalidAmount));
            }
            if tax_codes.len() != p.lines.len() {
                return Err(InvoiceError::TaxCodeCount);
            }
            None
        }
    };

    // Effective-dated requests hash the tax codes and all commercial fields, but not the
    // legacy header VAT field because it is intentionally NULL/unused in this mode.
    let hash_payload = match policy {
        PurchaseTaxPolicy::LegacyUniform => serde_json::to_vec(p),
        PurchaseTaxPolicy::EffectiveDated { tax_codes } => serde_json::to_vec(&(
            p.company, p.id, p.supplier, p.warehouse, p.date, &p.lines, p.discount_rial, tax_codes,
        )),
    };
    let hash = format!("{:x}", Sha256::digest(hash_payload.map_err(|_| InvoiceError::Conflict)?));
    let mut tx = pool.begin().await?;
    validate_actor_in_transaction(&mut tx, actor, p.company, "purchases.post")
        .await.map_err(|_| InvoiceError::Unauthorized)?;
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

    let (amounts, tax_rules, line_tax_rial, header_vat_bps, tax_policy_mode) = match policy {
        PurchaseTaxPolicy::LegacyUniform => {
            let amounts = legacy_amounts.ok_or(InvoiceError::Amount(crate::domain::DomainError::InvalidAmount))?;
            (amounts, None, None, Some(p.vat_bps), "legacy_uniform")
        }
        PurchaseTaxPolicy::EffectiveDated { tax_codes } => {
            let mut rules = Vec::with_capacity(tax_codes.len());
            for code in tax_codes {
                rules.push(resolve_tax_rule(&mut tx, p.company, code, p.date).await?);
            }
            let rates = rules.iter().map(|rule| rule.rate_bps).collect::<Vec<_>>();
            let taxed = calculate_invoice_by_tax_rates(
                &p.lines.iter().map(|line| line.amounts.clone()).collect::<Vec<_>>(),
                p.discount_rial,
                &rates,
            )?;
            crate::domain::positive_amount_rial(taxed.amounts.total_rial)?;
            (taxed.amounts, Some(rules), Some(taxed.line_tax_rial), None, "effective_dated")
        }
    };
    crate::domain::positive_amount_rial(amounts.total_rial)?;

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
    let journal=post_journal_in_transaction(&mut tx,actor,p.company,&JournalEntryRequest{
        business_date:p.date,description:format!("Purchase invoice {}",p.id),lines:journal_lines
    }).await.map_err(|_|InvoiceError::Journal)?;
    let number: i64=sqlx::query_scalar("INSERT INTO purchase_invoice_sequences(company_id,next_number) VALUES ($1,2) ON CONFLICT(company_id) DO UPDATE SET next_number=purchase_invoice_sequences.next_number+1 RETURNING next_number-1")
        .bind(p.company).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO purchase_invoices(company_id,id,number,supplier_id,supplier_name,warehouse_id,business_date,journal_entry_id,subtotal_rial,discount_rial,net_rial,vat_bps,vat_rial,total_rial,tax_policy_mode,actor_user_id) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)")
        .bind(p.company).bind(p.id).bind(number).bind(p.supplier).bind(supplier).bind(p.warehouse).bind(p.date)
        .bind(journal.journal_entry_id).bind(amounts.subtotal_rial).bind(p.discount_rial).bind(amounts.net_rial)
        .bind(header_vat_bps).bind(amounts.vat_rial).bind(amounts.total_rial).bind(tax_policy_mode)
        .bind(actor.user_id()).execute(&mut *tx).await?;
    // Deterministic stock lock ordering while preserving original line positions.
    let mut order=(0..p.lines.len()).collect::<Vec<_>>();
    order.sort_by_key(|&i|p.lines[i].product_id);
    for i in order {
        let line=&p.lines[i]; let calc=&amounts.lines[i];
        let (name,unit,tracked)=products.get(&line.product_id).ok_or(InvoiceError::MasterData)?;
        if *tracked {
            apply_in_transaction(&mut tx,actor,&StockMovementCommand{
                company_id:p.company,warehouse_id:p.warehouse,product_id:line.product_id,direction:StockDirection::In,
                quantity_milli:line.amounts.quantity_milli,receipt_cost_rial:calc.net_rial,
                reference_type:"purchase_invoice".into(),reference_id:p.id.to_string(),business_date:p.date,note:format!("line {}",i+1),
            }).await?;
        }
        let tax_rule = tax_rules.as_ref().map(|rules| &rules[i]);
        let line_tax = line_tax_rial.as_ref().map(|values| values[i]);
        sqlx::query("INSERT INTO purchase_invoice_lines(company_id,invoice_id,position,product_id,product_name,unit_label,track_inventory,quantity_milli,unit_price_rial,gross_rial,line_discount_rial,net_rial,tax_rule_id,tax_code_snapshot,tax_rule_version_snapshot,tax_effective_from_snapshot,tax_effective_to_snapshot,tax_rate_bps_snapshot,tax_classification_snapshot,tax_legal_reference_snapshot,tax_base_rial,tax_rial) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22)")
            .bind(p.company).bind(p.id).bind((i+1) as i32).bind(line.product_id).bind(name).bind(unit).bind(*tracked)
            .bind(line.amounts.quantity_milli).bind(line.amounts.unit_price_rial).bind(calc.gross_rial).bind(line.amounts.discount_rial).bind(calc.net_rial)
            .bind(tax_rule.map(|rule| rule.id))
            .bind(tax_rule.map(|rule| rule.code.as_str()))
            .bind(tax_rule.map(|rule| rule.version))
            .bind(tax_rule.map(|rule| rule.effective_from))
            .bind(tax_rule.map(|rule| rule.effective_to))
            .bind(tax_rule.map(|rule| rule.rate_bps))
            .bind(tax_rule.map(|rule| rule.classification.as_str()))
            .bind(tax_rule.map(|rule| rule.legal_reference.as_str()))
            .bind(tax_rule.map(|_| calc.net_rial))
            .bind(line_tax)
            .execute(&mut *tx).await?;
    }
    let party_ledger_id = Uuid::new_v4();
    sqlx::query("INSERT INTO party_ledger_entries(company_id,id,contact_id,party_role,source_type,source_id,business_date,journal_entry_id,debit_rial,credit_rial,actor_user_id) VALUES ($1,$2,$3,'supplier','purchase_invoice',$4,$5,$6,0,$7,$8)")
        .bind(p.company).bind(party_ledger_id).bind(p.supplier).bind(p.id).bind(p.date)
        .bind(journal.journal_entry_id).bind(amounts.total_rial).bind(actor.user_id())
        .execute(&mut *tx).await?;
    record_financial_audit_event(
        &mut tx, actor, "financial.party_ledger_posted", "party_ledger_entry",
        party_ledger_id, Some(journal.journal_entry_id),
        serde_json::json!({"source_type":"purchase_invoice","source_id":p.id})
    ).await?;
    record_financial_audit_event(
        &mut tx, actor, "financial.purchase_invoice_posted", "purchase_invoice",
        p.id, Some(journal.journal_entry_id),
        serde_json::json!({"number":number,"party_ledger_entry_id":party_ledger_id})
    ).await?;
    sqlx::query("UPDATE purchase_invoices SET sealed=true WHERE company_id=$1 AND id=$2").bind(p.company).bind(p.id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(PurchaseResult{journal_id:journal.journal_entry_id,number,total_rial:amounts.total_rial})
}
