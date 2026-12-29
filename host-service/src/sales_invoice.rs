//! Atomic credit-sale posting with effective-dated tax, stock issue and COGS.
use crate::{
    auth::{record_financial_audit_event, validate_actor_in_transaction, ActorContext},
    inventory::{apply_in_transaction, StockDirection, StockMovementCommand},
    invoice_math::{add_amount, calculate_invoice_by_tax_rates, InvoiceLineInput},
    lock_journal_context, post_journal_in_transaction,
    JournalEntryRequest, JournalLineRequest,
};
use chrono::NaiveDate;
use sha2::{Digest,Sha256};
use sqlx::{PgPool,Row};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Debug,Clone,serde::Serialize)]
pub struct SalesLine {
    pub product_id: Uuid,
    pub amounts: InvoiceLineInput,
}

#[derive(Debug,Clone,serde::Serialize)]
pub struct SalesInvoice {
    pub company: Uuid,
    pub id: Uuid,
    pub customer: Uuid,
    pub warehouse: Uuid,
    pub date: NaiveDate,
    pub lines: Vec<SalesLine>,
    pub discount_rial: i64,
}

#[derive(Debug,PartialEq,Eq)]
pub struct SalesResult {
    pub journal_id: Uuid,
    pub number: i64,
    pub total_rial: i64,
    pub cogs_rial: i64,
}

#[derive(Debug,thiserror::Error)]
pub enum SalesError {
    #[error("invalid sales invoice amount")]
    Amount(#[from] crate::domain::DomainError),
    #[error("sales command conflicts with an existing invoice")]
    Conflict,
    #[error("customer, warehouse or product unavailable")]
    MasterData,
    #[error("required sales account mapping missing or incompatible")]
    Mapping,
    #[error("one tax code is required for every sales line")]
    TaxCodeCount,
    #[error("tax policy resolution failed")]
    TaxPolicy(#[from] crate::tax::TaxPolicyError),
    #[error("journal rejected")]
    Journal,
    #[error("financial actor is not authorized for sales posting")]
    Unauthorized,
    #[error("inventory rejected")]
    Inventory(#[from] crate::inventory::InventoryError),
    #[error("storage failed")]
    Database(#[from] sqlx::Error),
}

/// Post a credit sale with one ordered tax code per line.
///
/// The Host resolves immutable rules by company and invoice business date.
/// Clients do not supply rates, rule IDs, COGS or account destinations.
pub async fn post_sales_invoice_with_tax_policy(
    pool: &PgPool,
    actor: &ActorContext,
    p: &SalesInvoice,
    ordered_tax_codes: &[String],
) -> Result<SalesResult,SalesError> {
    if p.lines.is_empty() || p.lines.len()>250 {
        return Err(SalesError::Amount(crate::domain::DomainError::InvalidAmount));
    }
    if ordered_tax_codes.len()!=p.lines.len() {
        return Err(SalesError::TaxCodeCount);
    }

    let hash_payload=serde_json::to_vec(&(
        p.company,p.id,p.customer,p.warehouse,p.date,&p.lines,p.discount_rial,ordered_tax_codes
    )).map_err(|_|SalesError::Conflict)?;
    let request_hash=format!("{:x}",Sha256::digest(hash_payload));
    let mut tx=pool.begin().await?;
    validate_actor_in_transaction(&mut tx, actor, p.company, "sales.post")
        .await.map_err(|_| SalesError::Unauthorized)?;

    let reservation=sqlx::query(
        "INSERT INTO sales_invoice_commands(company_id,id,request_hash)
         VALUES($1,$2,$3) ON CONFLICT DO NOTHING RETURNING id"
    )
    .bind(p.company).bind(p.id).bind(&request_hash)
    .fetch_optional(&mut *tx).await?;

    if reservation.is_none() {
        let row=sqlx::query(
            "SELECT c.request_hash,i.journal_entry_id,i.number,i.total_rial,i.cogs_total_rial
             FROM sales_invoice_commands c
             JOIN sales_invoices i USING(company_id,id)
             WHERE c.company_id=$1 AND c.id=$2"
        )
        .bind(p.company).bind(p.id).fetch_one(&mut *tx).await?;
        if row.try_get::<String,_>("request_hash")?!=request_hash {
            return Err(SalesError::Conflict);
        }
        let result=SalesResult {
            journal_id:row.try_get("journal_entry_id")?,
            number:row.try_get("number")?,
            total_rial:row.try_get("total_rial")?,
            cogs_rial:row.try_get("cogs_total_rial")?,
        };
        tx.commit().await?;
        return Ok(result);
    }

    let mut rules=Vec::with_capacity(ordered_tax_codes.len());
    for code in ordered_tax_codes {
        rules.push(crate::tax::resolve_tax_rule(&mut tx,p.company,code,p.date).await?);
    }
    let rates=rules.iter().map(|rule|rule.rate_bps).collect::<Vec<_>>();
    let taxed=calculate_invoice_by_tax_rates(
        &p.lines.iter().map(|line|line.amounts.clone()).collect::<Vec<_>>(),
        p.discount_rial,
        &rates,
    )?;
    crate::domain::positive_amount_rial(taxed.amounts.total_rial)?;

    let customer_name:String=sqlx::query_scalar(
        "SELECT name FROM contacts
         WHERE company_id=$1 AND id=$2 AND is_active AND role IN ('customer','both')
         FOR SHARE"
    )
    .bind(p.company).bind(p.customer).fetch_optional(&mut *tx).await?
    .ok_or(SalesError::MasterData)?;

    let warehouse:Option<Uuid>=sqlx::query_scalar(
        "SELECT id FROM warehouses WHERE company_id=$1 AND id=$2 AND active FOR SHARE"
    )
    .bind(p.company).bind(p.warehouse).fetch_optional(&mut *tx).await?;
    if warehouse.is_none() {
        return Err(SalesError::MasterData);
    }

    let product_ids=p.lines.iter().map(|line|line.product_id).collect::<Vec<_>>();
    let product_rows=sqlx::query(
        "SELECT id,name,unit_label,track_inventory
         FROM products
         WHERE company_id=$1 AND id=ANY($2) AND active_for_sale
         ORDER BY id FOR SHARE"
    )
    .bind(p.company).bind(product_ids).fetch_all(&mut *tx).await?;
    let mut products=BTreeMap::new();
    for row in product_rows {
        products.insert(
            row.try_get::<Uuid,_>("id")?,
            (
                row.try_get::<String,_>("name")?,
                row.try_get::<String,_>("unit_label")?,
                row.try_get::<bool,_>("track_inventory")?,
            ),
        );
    }

    let mut goods_revenue=0_i64;
    let mut service_revenue=0_i64;
    let mut has_inventory_lines=false;
    for (line,calc) in p.lines.iter().zip(&taxed.amounts.lines) {
        let product=products.get(&line.product_id).ok_or(SalesError::MasterData)?;
        if product.2 {
            has_inventory_lines=true;
            goods_revenue=add_amount(goods_revenue,calc.net_rial)?;
        } else {
            service_revenue=add_amount(service_revenue,calc.net_rial)?;
        }
    }

    let mapping_rows=sqlx::query(
        "SELECT role,account_id FROM sales_account_mappings
         WHERE company_id=$1 ORDER BY role FOR SHARE"
    )
    .bind(p.company).fetch_all(&mut *tx).await?;
    let mut mappings=BTreeMap::<String,Uuid>::new();
    for row in mapping_rows {
        mappings.insert(row.try_get::<String,_>("role")?,row.try_get::<Uuid,_>("account_id")?);
    }

    let mut required_roles=vec!["receivable"];
    if goods_revenue>0 { required_roles.push("goods_revenue"); }
    if service_revenue>0 { required_roles.push("service_revenue"); }
    if taxed.amounts.vat_rial>0 { required_roles.push("output_vat"); }
    if has_inventory_lines {
        required_roles.push("cogs");
        required_roles.push("inventory");
    }
    for role in &required_roles {
        if !mappings.contains_key(*role) {
            return Err(SalesError::Mapping);
        }
    }

    // One account may intentionally serve both revenue classes. All other
    // posting roles must remain distinct to prevent accidental netting.
    let mut roles_by_account=BTreeMap::<Uuid,Vec<String>>::new();
    for (role,account) in &mappings {
        roles_by_account.entry(*account).or_default().push(role.clone());
    }
    for roles in roles_by_account.values() {
        if roles.len()>1 {
            let revenue_pair=roles.len()==2
                && roles.iter().any(|r|r=="goods_revenue")
                && roles.iter().any(|r|r=="service_revenue");
            if !revenue_pair {
                return Err(SalesError::Mapping);
            }
        }
    }

    let account_ids=required_roles.iter()
        .map(|role|*mappings.get(*role).expect("required role checked"))
        .collect::<Vec<_>>();
    lock_journal_context(&mut tx,p.company,p.date,&account_ids)
        .await.map_err(|_|SalesError::Journal)?;

    // Inventory issues are sorted by product ID to keep lock acquisition
    // deterministic. The helper has already locked the journal period,
    // accounts and company journal sequence, matching purchase lock order.
    let mut line_costs=vec![0_i64;p.lines.len()];
    let mut order=(0..p.lines.len()).collect::<Vec<_>>();
    order.sort_by_key(|&index|p.lines[index].product_id);
    let mut cogs_total=0_i64;
    for index in order {
        let line=&p.lines[index];
        let product=products.get(&line.product_id).ok_or(SalesError::MasterData)?;
        if product.2 {
            let change=apply_in_transaction(&mut tx,actor,&StockMovementCommand {
                company_id:p.company,
                warehouse_id:p.warehouse,
                product_id:line.product_id,
                direction:StockDirection::Out,
                quantity_milli:line.amounts.quantity_milli,
                receipt_cost_rial:0,
                reference_type:"sales_invoice".into(),
                reference_id:p.id.to_string(),
                business_date:p.date,
                note:format!("line {}",index+1),
            }).await?;
            line_costs[index]=change.cost_rial;
            cogs_total=add_amount(cogs_total,change.cost_rial)?;
        }
    }

    let mut journal_lines=vec![JournalLineRequest {
        account_id:*mappings.get("receivable").ok_or(SalesError::Mapping)?,
        debit_rial:taxed.amounts.total_rial,
        credit_rial:0,
    }];
    if goods_revenue>0 {
        journal_lines.push(JournalLineRequest {
            account_id:*mappings.get("goods_revenue").ok_or(SalesError::Mapping)?,
            debit_rial:0,credit_rial:goods_revenue,
        });
    }
    if service_revenue>0 {
        journal_lines.push(JournalLineRequest {
            account_id:*mappings.get("service_revenue").ok_or(SalesError::Mapping)?,
            debit_rial:0,credit_rial:service_revenue,
        });
    }
    if taxed.amounts.vat_rial>0 {
        journal_lines.push(JournalLineRequest {
            account_id:*mappings.get("output_vat").ok_or(SalesError::Mapping)?,
            debit_rial:0,credit_rial:taxed.amounts.vat_rial,
        });
    }
    if cogs_total>0 {
        journal_lines.push(JournalLineRequest {
            account_id:*mappings.get("cogs").ok_or(SalesError::Mapping)?,
            debit_rial:cogs_total,credit_rial:0,
        });
        journal_lines.push(JournalLineRequest {
            account_id:*mappings.get("inventory").ok_or(SalesError::Mapping)?,
            debit_rial:0,credit_rial:cogs_total,
        });
    }

    let journal=post_journal_in_transaction(&mut tx,actor,p.company,&JournalEntryRequest {
        business_date:p.date,
        description:format!("Sales invoice {}",p.id),
        lines:journal_lines,
    }).await.map_err(|_|SalesError::Journal)?;

    let number:i64=sqlx::query_scalar(
        "INSERT INTO sales_invoice_sequences(company_id,next_number)
         VALUES($1,2)
         ON CONFLICT(company_id)
         DO UPDATE SET next_number=sales_invoice_sequences.next_number+1
         RETURNING next_number-1"
    )
    .bind(p.company).fetch_one(&mut *tx).await?;

    sqlx::query(
        "INSERT INTO sales_invoices(
            company_id,id,number,customer_id,customer_name,warehouse_id,business_date,
            journal_entry_id,subtotal_rial,discount_rial,net_rial,vat_rial,total_rial,
            cogs_total_rial,tax_policy_mode,actor_user_id
         ) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,'effective_dated',$15)"
    )
    .bind(p.company).bind(p.id).bind(number).bind(p.customer).bind(customer_name)
    .bind(p.warehouse).bind(p.date).bind(journal.journal_entry_id)
    .bind(taxed.amounts.subtotal_rial).bind(p.discount_rial).bind(taxed.amounts.net_rial)
    .bind(taxed.amounts.vat_rial).bind(taxed.amounts.total_rial).bind(cogs_total).bind(actor.user_id())
    .execute(&mut *tx).await?;

    for (index,line) in p.lines.iter().enumerate() {
        let calc=&taxed.amounts.lines[index];
        let product=products.get(&line.product_id).ok_or(SalesError::MasterData)?;
        let rule=&rules[index];
        sqlx::query(
            "INSERT INTO sales_invoice_lines(
                company_id,invoice_id,position,product_id,product_name,unit_label,track_inventory,
                quantity_milli,unit_price_rial,gross_rial,line_discount_rial,net_rial,inventory_cost_rial,
                tax_rule_id,tax_code_snapshot,tax_rule_version_snapshot,tax_effective_from_snapshot,
                tax_effective_to_snapshot,tax_rate_bps_snapshot,tax_classification_snapshot,
                tax_legal_reference_snapshot,tax_base_rial,tax_rial
             ) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23)"
        )
        .bind(p.company).bind(p.id).bind((index+1) as i32)
        .bind(line.product_id).bind(&product.0).bind(&product.1).bind(product.2)
        .bind(line.amounts.quantity_milli).bind(line.amounts.unit_price_rial)
        .bind(calc.gross_rial).bind(line.amounts.discount_rial).bind(calc.net_rial)
        .bind(line_costs[index]).bind(rule.id).bind(&rule.code).bind(rule.version)
        .bind(rule.effective_from).bind(rule.effective_to).bind(rule.rate_bps)
        .bind(&rule.classification).bind(&rule.legal_reference)
        .bind(calc.net_rial).bind(taxed.line_tax_rial[index])
        .execute(&mut *tx).await?;
    }

    let party_ledger_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO party_ledger_entries(
            company_id,id,contact_id,party_role,source_type,source_id,business_date,
            journal_entry_id,debit_rial,credit_rial,actor_user_id
         ) VALUES($1,$2,$3,'customer','sales_invoice',$4,$5,$6,$7,0,$8)"
    )
    .bind(p.company).bind(party_ledger_id).bind(p.customer).bind(p.id)
    .bind(p.date).bind(journal.journal_entry_id).bind(taxed.amounts.total_rial).bind(actor.user_id())
    .execute(&mut *tx).await?;
    record_financial_audit_event(
        &mut tx, actor, "financial.party_ledger_posted", "party_ledger_entry",
        party_ledger_id, Some(journal.journal_entry_id),
        serde_json::json!({"source_type":"sales_invoice","source_id":p.id})
    ).await?;
    record_financial_audit_event(
        &mut tx, actor, "financial.sales_invoice_posted", "sales_invoice",
        p.id, Some(journal.journal_entry_id),
        serde_json::json!({"number":number,"party_ledger_entry_id":party_ledger_id,"cogs_rial":cogs_total})
    ).await?;

    sqlx::query("UPDATE sales_invoices SET sealed=true WHERE company_id=$1 AND id=$2")
        .bind(p.company).bind(p.id).execute(&mut *tx).await?;
    tx.commit().await?;

    Ok(SalesResult {
        journal_id:journal.journal_entry_id,
        number,
        total_rial:taxed.amounts.total_rial,
        cogs_rial:cogs_total,
    })
}
