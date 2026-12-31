//! Internal allocated customer receipts and supplier payments. No HTTP route.
use crate::{
    auth::{record_financial_audit_event, validate_actor_in_transaction, ActorContext},
    post_journal_in_transaction, JournalEntryRequest, JournalLineRequest,
    settlement_math::{calculate_settlement, Allocation, SettlementMathError},
    domain::MAX_SAFE_INTEGER,
};
use chrono::NaiveDate;
use serde::Serialize;
use sha2::{Digest,Sha256};
use sqlx::{PgPool,Row};
use std::collections::{BTreeMap,BTreeSet};
use uuid::Uuid;

#[derive(Debug,Clone,Copy,Serialize)]
#[serde(rename_all="snake_case")]
pub enum PartyRole { Customer, Supplier }
impl PartyRole {
    fn as_str(self) -> &'static str { match self { Self::Customer=>"customer",Self::Supplier=>"supplier" } }
    fn permission(self) -> &'static str { match self { Self::Customer=>"treasury.receive",Self::Supplier=>"treasury.pay" } }
}

#[derive(Debug,Clone,Serialize)]
pub struct RequestedAllocation {
    pub source_ledger_id:Uuid,
    pub amount_rial:i64,
}

#[derive(Debug,Clone,Serialize)]
pub struct SettlementCommand {
    pub company:Uuid,
    pub id:Uuid,
    pub contact:Uuid,
    pub party_role:PartyRole,
    pub liquidity_account:Uuid,
    pub date:NaiveDate,
    pub total_rial:i64,
    pub allocations:Vec<RequestedAllocation>,
}

#[derive(Debug,Clone,PartialEq,Eq)]
pub struct SettlementResult {
    pub settlement_id:Uuid,
    pub journal_id:Uuid,
    pub total_rial:i64,
}

#[derive(Debug,thiserror::Error)]
pub enum SettlementError {
    #[error("settlement amounts invalid: {0:?}")]
    Amount(SettlementMathError),
    #[error("settlement total does not equal allocated amount")]
    TotalMismatch,
    #[error("settlement command payload conflict")]
    Conflict,
    #[error("settlement actor not authorized")]
    Unauthorized,
    #[error("source, party or business date invalid")]
    Source,
    #[error("liquidity or control account unavailable")]
    Mapping,
    #[error("settlement journal rejected")]
    Journal,
    #[error("storage failed")]
    Database(#[from] sqlx::Error),
}

pub async fn post_settlement(
    pool:&PgPool, actor:&ActorContext, p:&SettlementCommand
)->Result<SettlementResult,SettlementError>{
    if !(1..=250).contains(&p.allocations.len()) {
        return Err(SettlementError::Amount(SettlementMathError::InvalidCount));
    }
    if !(1..=MAX_SAFE_INTEGER).contains(&p.total_rial) {
        return Err(SettlementError::Amount(SettlementMathError::InvalidAmount));
    }
    let ids:BTreeSet<_>=p.allocations.iter().map(|a|a.source_ledger_id).collect();
    if ids.len()!=p.allocations.len() {
        return Err(SettlementError::Amount(SettlementMathError::DuplicateSource));
    }
    let hash=format!("{:x}",Sha256::digest(serde_json::to_vec(p).map_err(|_|SettlementError::Source)?));
    let mut tx=pool.begin().await?;
    validate_actor_in_transaction(&mut tx,actor,p.company,p.party_role.permission())
        .await.map_err(|_|SettlementError::Unauthorized)?;

    let reserved=sqlx::query("INSERT INTO treasury_settlement_commands(company_id,id,request_hash)
        VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
        .bind(p.company).bind(p.id).bind(&hash).execute(&mut *tx).await?.rows_affected();
    if reserved==0 {
        let (stored,journal,total):(String,Uuid,i64)=sqlx::query_as(
            "SELECT c.request_hash,h.journal_entry_id,h.total_rial FROM treasury_settlement_commands c
             JOIN treasury_settlements h USING(company_id,id)
             WHERE c.company_id=$1 AND c.id=$2 AND h.sealed")
            .bind(p.company).bind(p.id).fetch_one(&mut *tx).await?;
        if stored!=hash {return Err(SettlementError::Conflict);}
        tx.commit().await?;
        return Ok(SettlementResult{settlement_id:p.id,journal_id:journal,total_rial:total});
    }

    let liquidity:Option<Uuid>=sqlx::query_scalar(
        "SELECT l.account_id FROM treasury_liquidity_accounts l JOIN accounts a
         ON a.company_id=l.company_id AND a.id=l.account_id
         WHERE l.company_id=$1 AND l.account_id=$2 AND l.is_active AND a.active AND a.postable
         FOR SHARE OF l,a")
        .bind(p.company).bind(p.liquidity_account).fetch_optional(&mut *tx).await?;
    if liquidity.is_none(){return Err(SettlementError::Mapping);}

    // All source rows are immutable financial history. Lock them in a stable order
    // before reading prior allocations; the insert guard also atomically caps the DB projection.
    let rows=sqlx::query(
        "SELECT id,contact_id,party_role,source_type,business_date,debit_rial,credit_rial
         FROM party_ledger_entries WHERE company_id=$1 AND id=ANY($2) ORDER BY id FOR UPDATE")
        .bind(p.company).bind(ids.iter().copied().collect::<Vec<_>>())
        .fetch_all(&mut *tx).await?;
    if rows.len()!=ids.len(){return Err(SettlementError::Source);}
    let mut sources=BTreeMap::new();
    for row in rows {
        let id:Uuid=row.try_get("id")?;
        let contact:Uuid=row.try_get("contact_id")?;
        let role:String=row.try_get("party_role")?;
        let source_type:String=row.try_get("source_type")?;
        let date:NaiveDate=row.try_get("business_date")?;
        if contact!=p.contact || role!=p.party_role.as_str() || date>p.date
            || !matches!(source_type.as_str(),"sales_invoice"|"purchase_invoice"|"purchase_receipt"){
            return Err(SettlementError::Source);
        }
        let face:i64=if matches!(p.party_role,PartyRole::Customer){row.try_get("debit_rial")?}else{row.try_get("credit_rial")?};
        let previous:Option<i64>=sqlx::query_scalar("SELECT settled_rial+cheque_reserved_rial+cheque_cleared_rial
            FROM treasury_source_totals WHERE company_id=$1 AND source_ledger_id=$2 FOR UPDATE")
            .bind(p.company).bind(id).fetch_optional(&mut *tx).await?;
        let control:Uuid=sqlx::query_scalar("SELECT treasury_source_control_account($1,$2)")
            .bind(p.company).bind(id).fetch_one(&mut *tx).await?;
        if control==p.liquidity_account{return Err(SettlementError::Mapping);}
        sources.insert(id,(face,previous.unwrap_or(0),control));
    }
    let allocations=p.allocations.iter().map(|a|{
        let (face,previous,_)=sources[&a.source_ledger_id];
        Allocation{source_id:a.source_ledger_id,original_rial:face,previously_settled_rial:previous,requested_rial:a.amount_rial}
    }).collect::<Vec<_>>();
    let calculated=calculate_settlement(&allocations).map_err(SettlementError::Amount)?;
    if calculated.total_rial!=p.total_rial{return Err(SettlementError::TotalMismatch);}

    let mut amounts:BTreeMap<Uuid,i64>=BTreeMap::new();
    for a in &p.allocations {
        let control=sources[&a.source_ledger_id].2;
        *amounts.entry(control).or_default()+=a.amount_rial;
    }
    let is_customer=matches!(p.party_role,PartyRole::Customer);
    let mut lines=vec![JournalLineRequest{
        account_id:p.liquidity_account,
        debit_rial:if is_customer{p.total_rial}else{0},
        credit_rial:if is_customer{0}else{p.total_rial},
    }];
    for (account_id,amount) in amounts {
        lines.push(JournalLineRequest{account_id,
            debit_rial:if is_customer{0}else{amount},
            credit_rial:if is_customer{amount}else{0}});
    }
    let journal=post_journal_in_transaction(&mut tx,actor,p.company,&JournalEntryRequest{
        business_date:p.date,description:if is_customer{"دریافت از مشتری".into()}else{"پرداخت به تأمین‌کننده".into()},lines,
    }).await.map_err(|_|SettlementError::Journal)?;
    let journal_id=journal.journal_entry_id;
    sqlx::query("INSERT INTO treasury_settlements(company_id,id,contact_id,party_role,liquidity_account_id,business_date,journal_entry_id,total_rial,actor_user_id)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)")
        .bind(p.company).bind(p.id).bind(p.contact).bind(p.party_role.as_str()).bind(p.liquidity_account)
        .bind(p.date).bind(journal_id).bind(p.total_rial).bind(actor.user_id()).execute(&mut *tx).await?;
    let mut ordered=p.allocations.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|a|a.source_ledger_id);
    for a in ordered{
        sqlx::query("INSERT INTO treasury_settlement_allocations(company_id,settlement_id,source_ledger_id,control_account_id,amount_rial)
            VALUES($1,$2,$3,$4,$5)")
            .bind(p.company).bind(p.id).bind(a.source_ledger_id).bind(sources[&a.source_ledger_id].2)
            .bind(a.amount_rial).execute(&mut *tx).await?;
    }
    let ledger_id=Uuid::new_v4();
    sqlx::query("INSERT INTO party_ledger_entries(company_id,id,contact_id,party_role,source_type,source_id,business_date,journal_entry_id,debit_rial,credit_rial,actor_user_id)
        VALUES($1,$2,$3,$4,'treasury_settlement',$5,$6,$7,$8,$9,$10)")
        .bind(p.company).bind(ledger_id).bind(p.contact).bind(p.party_role.as_str()).bind(p.id)
        .bind(p.date).bind(journal_id).bind(if is_customer{0}else{p.total_rial})
        .bind(if is_customer{p.total_rial}else{0}).bind(actor.user_id()).execute(&mut *tx).await?;
    record_financial_audit_event(&mut tx,actor,"financial.party_ledger_posted","party_ledger_entry",
        ledger_id,Some(journal_id),serde_json::json!({"source_type":"treasury_settlement","source_id":p.id})).await?;
    record_financial_audit_event(&mut tx,actor,"financial.settlement_posted","treasury_settlement",
        p.id,Some(journal_id),serde_json::json!({"party_ledger_id":ledger_id,"allocation_count":p.allocations.len()})).await?;
    sqlx::query("UPDATE treasury_settlements SET sealed=true WHERE company_id=$1 AND id=$2")
        .bind(p.company).bind(p.id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(SettlementResult{settlement_id:p.id,journal_id,total_rial:p.total_rial})
}
