//! Database-enforced incoming-cheque receivable reservations.
//! This is deliberately a reservation-only slice: it does not post a cheque journal,
//! store bank instrument identity, or expose an HTTP endpoint.
use crate::{
    auth::{record_financial_audit_event, validate_actor_in_transaction, ActorContext},
    cheque_math::available_capacity,
    domain::MAX_SAFE_INTEGER,
};
use chrono::NaiveDate;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
pub struct ChequeReservationAllocation {
    pub source_ledger_id: Uuid,
    pub amount_rial: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChequeReservationCommand {
    pub company: Uuid,
    pub cheque_id: Uuid,
    pub command_id: Uuid,
    pub contact: Uuid,
    pub date: NaiveDate,
    pub total_rial: i64,
    pub allocations: Vec<ChequeReservationAllocation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChequeReservationResult {
    pub cheque_id: Uuid,
    pub total_rial: i64,
    pub allocation_count: usize,
    pub replayed: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ChequeReservationError {
    #[error("cheque reservation allocation count is invalid")]
    InvalidCount,
    #[error("cheque reservation amount is invalid")]
    InvalidAmount,
    #[error("cheque reservation contains duplicate invoice sources")]
    DuplicateSource,
    #[error("cheque reservation total does not equal allocated amount")]
    TotalMismatch,
    #[error("cheque reservation command conflicts with an earlier request")]
    Conflict,
    #[error("cheque reservation actor is not authorized")]
    Unauthorized,
    #[error("cheque reservation source is invalid")]
    Source,
    #[error("cheque reservation exceeds outstanding receivable capacity")]
    OverAllocation,
    #[error("cheque reservation storage failed")]
    Database(#[from] sqlx::Error),
}

pub async fn reserve_incoming_cheque_receivables(
    pool: &PgPool,
    actor: &ActorContext,
    p: &ChequeReservationCommand,
) -> Result<ChequeReservationResult, ChequeReservationError> {
    if !(1..=250).contains(&p.allocations.len()) {
        return Err(ChequeReservationError::InvalidCount);
    }
    if !(1..=MAX_SAFE_INTEGER).contains(&p.total_rial) {
        return Err(ChequeReservationError::InvalidAmount);
    }
    let ids: BTreeSet<_> = p.allocations.iter().map(|a| a.source_ledger_id).collect();
    if ids.len() != p.allocations.len() {
        return Err(ChequeReservationError::DuplicateSource);
    }
    let mut requested_total = 0_i64;
    for allocation in &p.allocations {
        if !(1..=MAX_SAFE_INTEGER).contains(&allocation.amount_rial) {
            return Err(ChequeReservationError::InvalidAmount);
        }
        requested_total = requested_total
            .checked_add(allocation.amount_rial)
            .filter(|value| *value <= MAX_SAFE_INTEGER)
            .ok_or(ChequeReservationError::InvalidAmount)?;
    }
    if requested_total != p.total_rial {
        return Err(ChequeReservationError::TotalMismatch);
    }

    let serialized = serde_json::to_vec(p).map_err(|_| ChequeReservationError::Source)?;
    let request_hash = format!("{:x}", Sha256::digest(serialized));
    let mut tx = pool.begin().await?;
    validate_actor_in_transaction(&mut tx, actor, p.company, "treasury.receive")
        .await.map_err(|_| ChequeReservationError::Unauthorized)?;

    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO incoming_cheque_reservations(
            company_id,cheque_id,command_id,contact_id,business_date,total_rial,actor_user_id,request_hash
         ) VALUES($1,$2,$3,$4,$5,$6,$7,$8)
         ON CONFLICT DO NOTHING
         RETURNING cheque_id"
    )
    .bind(p.company)
    .bind(p.cheque_id)
    .bind(p.command_id)
    .bind(p.contact)
    .bind(p.date)
    .bind(p.total_rial)
    .bind(actor.user_id())
    .bind(&request_hash)
    .fetch_optional(&mut *tx)
    .await?;

    if inserted.is_none() {
        let row = sqlx::query(
            "SELECT cheque_id,request_hash,actor_user_id,total_rial,
                    (SELECT count(*) FROM incoming_cheque_reservation_allocations a
                     WHERE a.company_id=h.company_id AND a.cheque_id=h.cheque_id) AS allocation_count
             FROM incoming_cheque_reservations h
             WHERE company_id=$1 AND command_id=$2 AND sealed"
        )
        .bind(p.company)
        .bind(p.command_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else { return Err(ChequeReservationError::Conflict); };
        let stored_hash: String = row.try_get("request_hash")?;
        let stored_actor: Uuid = row.try_get("actor_user_id")?;
        let stored_cheque: Uuid = row.try_get("cheque_id")?;
        let stored_total: i64 = row.try_get("total_rial")?;
        let allocation_count: i64 = row.try_get("allocation_count")?;
        if stored_hash != request_hash || stored_actor != actor.user_id()
            || stored_cheque != p.cheque_id || stored_total != p.total_rial
        {
            return Err(ChequeReservationError::Conflict);
        }
        tx.commit().await?;
        return Ok(ChequeReservationResult {
            cheque_id: stored_cheque,
            total_rial: stored_total,
            allocation_count: allocation_count as usize,
            replayed: true,
        });
    }

    let rows = sqlx::query(
        "SELECT id,contact_id,party_role,source_type,business_date,debit_rial
         FROM party_ledger_entries
         WHERE company_id=$1 AND id=ANY($2)
         ORDER BY id
         FOR UPDATE"
    )
    .bind(p.company)
    .bind(ids.iter().copied().collect::<Vec<_>>())
    .fetch_all(&mut *tx)
    .await?;
    if rows.len() != ids.len() {
        return Err(ChequeReservationError::Source);
    }

    let mut controls = BTreeMap::new();
    for row in rows {
        let source_id: Uuid = row.try_get("id")?;
        let contact: Uuid = row.try_get("contact_id")?;
        let role: String = row.try_get("party_role")?;
        let source_type: String = row.try_get("source_type")?;
        let source_date: NaiveDate = row.try_get("business_date")?;
        let face: i64 = row.try_get("debit_rial")?;
        if contact != p.contact || role != "customer" || source_type != "sales_invoice"
            || source_date > p.date || !(1..=MAX_SAFE_INTEGER).contains(&face)
        {
            return Err(ChequeReservationError::Source);
        }

        let projection: Option<(i64, i64, i64)> = sqlx::query_as(
            "SELECT settled_rial,cheque_reserved_rial,cheque_cleared_rial
             FROM treasury_source_totals
             WHERE company_id=$1 AND source_ledger_id=$2
             FOR UPDATE"
        )
        .bind(p.company)
        .bind(source_id)
        .fetch_optional(&mut *tx)
        .await?;
        let (cash, reserved, cleared) = projection.unwrap_or((0, 0, 0));
        let capacity = available_capacity(face, cash, reserved, cleared)
            .map_err(|_| ChequeReservationError::OverAllocation)?;
        let requested = p.allocations.iter()
            .find(|a| a.source_ledger_id == source_id)
            .map(|a| a.amount_rial)
            .ok_or(ChequeReservationError::Source)?;
        if requested > capacity {
            return Err(ChequeReservationError::OverAllocation);
        }

        let control: Uuid = sqlx::query_scalar(
            "SELECT treasury_source_control_account($1,$2)"
        )
        .bind(p.company)
        .bind(source_id)
        .fetch_one(&mut *tx)
        .await?;
        controls.insert(source_id, control);
    }

    let mut ordered = p.allocations.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|a| a.source_ledger_id);
    for allocation in ordered {
        sqlx::query(
            "INSERT INTO incoming_cheque_reservation_allocations(
                company_id,cheque_id,source_ledger_id,control_account_id,amount_rial
             ) VALUES($1,$2,$3,$4,$5)"
        )
        .bind(p.company)
        .bind(p.cheque_id)
        .bind(allocation.source_ledger_id)
        .bind(controls[&allocation.source_ledger_id])
        .bind(allocation.amount_rial)
        .execute(&mut *tx)
        .await?;
    }

    record_financial_audit_event(
        &mut tx,
        actor,
        "treasury.cheque_reserved",
        "incoming_cheque_reservation",
        p.cheque_id,
        None,
        serde_json::json!({
            "command_id": p.command_id,
            "total_rial": p.total_rial,
            "allocation_count": p.allocations.len()
        }),
    ).await?;

    sqlx::query(
        "UPDATE incoming_cheque_reservations SET sealed=true
         WHERE company_id=$1 AND cheque_id=$2"
    )
    .bind(p.company)
    .bind(p.cheque_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(ChequeReservationResult {
        cheque_id: p.cheque_id,
        total_rial: p.total_rial,
        allocation_count: p.allocations.len(),
        replayed: false,
    })
}
