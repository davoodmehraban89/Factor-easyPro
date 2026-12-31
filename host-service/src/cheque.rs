//! Database-enforced incoming-cheque receivable reservations.
//! This is deliberately a reservation-only slice: it does not post a cheque journal
//! or expose an HTTP endpoint. Instrument identity is stored only as versioned HMACs.
use crate::{
    auth::{record_financial_audit_event, validate_actor_in_transaction, ActorContext},
    cheque_math::available_capacity,
    domain::MAX_SAFE_INTEGER,
};
use chrono::NaiveDate;
use hmac::{Hmac, Mac};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;
type InstrumentFingerprint = (i32, Vec<u8>);

struct FingerprintedInstrument {
    fingerprints: Vec<InstrumentFingerprint>,
    masked_serial: String,
}

#[derive(Clone)]
pub struct ChequeInstrumentIdentity {
    pub bank_code: String,
    pub branch_code: String,
    pub serial_number: String,
    pub drawer_account_number: String,
}

/// Secrets are injected by protected Host configuration; never log or Debug them.
/// Supply every key version still present in this company's fingerprint rows.
/// Raw instrument identity is not persisted, so old fingerprints cannot be re-keyed from a database backup alone.
pub struct InstrumentKey<'a> {
    pub version: i32,
    pub secret: &'a [u8],
}

#[derive(Debug, Clone, Serialize)]
pub struct ChequeReservationAllocation {
    pub source_ledger_id: Uuid,
    pub amount_rial: i64,
}

#[derive(Clone)]
pub struct ChequeReservationCommand {
    pub company: Uuid,
    pub cheque_id: Uuid,
    pub command_id: Uuid,
    pub contact: Uuid,
    pub date: NaiveDate,
    pub total_rial: i64,
    pub allocations: Vec<ChequeReservationAllocation>,
    pub instrument: ChequeInstrumentIdentity,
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
    #[error("cheque instrument identity is invalid")]
    InvalidInstrument,
    #[error("cheque instrument keyring is missing, duplicated or too weak")]
    InvalidKeyring,
    #[error("this cheque instrument has already been registered")]
    InstrumentDuplicate,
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

fn normalize_instrument_field(value: &str) -> Result<String, ChequeReservationError> {
    let normalized: String = value.trim().chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != '-' && *c != '/' && *c != '.')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if normalized.is_empty() || normalized.len() > 128
        || !normalized.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err(ChequeReservationError::InvalidInstrument);
    }
    Ok(normalized)
}

fn instrument_fingerprints(
    identity: &ChequeInstrumentIdentity,
    keyring: &[InstrumentKey<'_>],
) -> Result<FingerprintedInstrument, ChequeReservationError> {
    if keyring.is_empty() || keyring.len() > 32 {
        return Err(ChequeReservationError::InvalidKeyring);
    }
    let bank = normalize_instrument_field(&identity.bank_code)?;
    let branch = normalize_instrument_field(&identity.branch_code)?;
    let serial = normalize_instrument_field(&identity.serial_number)?;
    let drawer = normalize_instrument_field(&identity.drawer_account_number)?;
    let mut keys = keyring.iter().collect::<Vec<_>>();
    keys.sort_by_key(|key| key.version);
    let mut versions = BTreeSet::new();
    let mut fingerprints = Vec::with_capacity(keys.len());
    for key in keys {
        if key.version <= 0 || key.secret.len() < 32 || key.secret.len() > 4096
            || !versions.insert(key.version)
        {
            return Err(ChequeReservationError::InvalidKeyring);
        }
        let mut mac = HmacSha256::new_from_slice(key.secret)
            .map_err(|_| ChequeReservationError::InvalidKeyring)?;
        mac.update(b"FactorEasyPro/IncomingCheque/Instrument/v1\0");
        for field in [&bank, &branch, &serial, &drawer] {
            mac.update(&(field.len() as u32).to_be_bytes());
            mac.update(field.as_bytes());
        }
        fingerprints.push((key.version, mac.finalize().into_bytes().to_vec()));
    }
    let suffix: String = serial.chars().rev().take(4).collect::<Vec<_>>()
        .into_iter().rev().collect();
    Ok(FingerprintedInstrument { fingerprints, masked_serial: format!("****{suffix}") })
}

#[derive(Serialize)]
struct ReservationHashPayload<'a> {
    company: Uuid,
    cheque_id: Uuid,
    command_id: Uuid,
    contact: Uuid,
    date: NaiveDate,
    total_rial: i64,
    allocations: &'a [ChequeReservationAllocation],
}

fn reservation_request_hash(p: &ChequeReservationCommand) -> Result<String, ChequeReservationError> {
    // The raw instrument tuple is intentionally excluded. Its keyed fingerprint is
    // compared separately, avoiding a database-stored offline dictionary target.
    let payload = ReservationHashPayload {
        company: p.company,
        cheque_id: p.cheque_id,
        command_id: p.command_id,
        contact: p.contact,
        date: p.date,
        total_rial: p.total_rial,
        allocations: &p.allocations,
    };
    let serialized = serde_json::to_vec(&payload).map_err(|_| ChequeReservationError::Source)?;
    Ok(format!("{:x}", Sha256::digest(serialized)))
}

async fn replay_instrument_matches(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    company: Uuid,
    cheque_id: Uuid,
    candidates: &[InstrumentFingerprint],
) -> Result<bool, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT key_version,fingerprint FROM incoming_cheque_instrument_fingerprints
         WHERE company_id=$1 AND cheque_id=$2"
    )
    .bind(company)
    .bind(cheque_id)
    .fetch_all(&mut **tx)
    .await?;
    for row in rows {
        let version: i32 = row.try_get("key_version")?;
        let fingerprint: Vec<u8> = row.try_get("fingerprint")?;
        if candidates.iter().any(|(v, f)| *v == version && f.as_slice() == fingerprint.as_slice()) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub async fn reserve_incoming_cheque_receivables(
    pool: &PgPool,
    actor: &ActorContext,
    p: &ChequeReservationCommand,
    keyring: &[InstrumentKey<'_>],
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
        requested_total = requested_total.checked_add(allocation.amount_rial)
            .filter(|value| *value <= MAX_SAFE_INTEGER)
            .ok_or(ChequeReservationError::InvalidAmount)?;
    }
    if requested_total != p.total_rial {
        return Err(ChequeReservationError::TotalMismatch);
    }
    let instrument = instrument_fingerprints(&p.instrument, keyring)?;
    let request_hash = reservation_request_hash(p)?;
    let mut tx = pool.begin().await?;
    validate_actor_in_transaction(&mut tx, actor, p.company, "treasury.receive")
        .await.map_err(|_| ChequeReservationError::Unauthorized)?;

    // Fail closed if this runtime cannot fingerprint every version already persisted
    // for the company. Otherwise a partial keyring could accept a duplicate instrument.
    let stored_versions: Vec<i32> = sqlx::query_scalar(
        "SELECT DISTINCT key_version FROM incoming_cheque_instrument_fingerprints
         WHERE company_id=$1 ORDER BY key_version"
    )
    .bind(p.company)
    .fetch_all(&mut *tx)
    .await?;
    let supplied_versions = instrument.fingerprints.iter()
        .map(|(version, _)| *version)
        .collect::<BTreeSet<_>>();
    if stored_versions.iter().any(|version| !supplied_versions.contains(version)) {
        return Err(ChequeReservationError::InvalidKeyring);
    }

    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO incoming_cheque_reservations(
            company_id,cheque_id,command_id,contact_id,business_date,total_rial,
            actor_user_id,request_hash,instrument_masked
         ) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)
         ON CONFLICT DO NOTHING
         RETURNING cheque_id"
    )
    .bind(p.company).bind(p.cheque_id).bind(p.command_id).bind(p.contact)
    .bind(p.date).bind(p.total_rial).bind(actor.user_id()).bind(&request_hash)
    .bind(&instrument.masked_serial)
    .fetch_optional(&mut *tx).await?;

    if inserted.is_none() {
        let row = sqlx::query(
            "SELECT cheque_id,request_hash,actor_user_id,total_rial,
                    (SELECT count(*) FROM incoming_cheque_reservation_allocations a
                     WHERE a.company_id=h.company_id AND a.cheque_id=h.cheque_id) AS allocation_count
             FROM incoming_cheque_reservations h
             WHERE company_id=$1 AND command_id=$2 AND sealed"
        )
        .bind(p.company).bind(p.command_id).fetch_optional(&mut *tx).await?;
        let Some(row) = row else { return Err(ChequeReservationError::Conflict); };
        let stored_hash: String = row.try_get("request_hash")?;
        let stored_actor: Uuid = row.try_get("actor_user_id")?;
        let stored_cheque: Uuid = row.try_get("cheque_id")?;
        let stored_total: i64 = row.try_get("total_rial")?;
        let allocation_count: i64 = row.try_get("allocation_count")?;
        if stored_hash != request_hash || stored_actor != actor.user_id()
            || stored_cheque != p.cheque_id || stored_total != p.total_rial
            || !replay_instrument_matches(&mut tx, p.company, stored_cheque, &instrument.fingerprints).await?
        {
            return Err(ChequeReservationError::Conflict);
        }
        tx.commit().await?;
        return Ok(ChequeReservationResult {
            cheque_id: stored_cheque, total_rial: stored_total,
            allocation_count: allocation_count as usize, replayed: true,
        });
    }

    for (version, fingerprint) in &instrument.fingerprints {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM incoming_cheque_instrument_fingerprints
             WHERE company_id=$1 AND key_version=$2 AND fingerprint=$3)"
        )
        .bind(p.company).bind(version).bind(fingerprint).fetch_one(&mut *tx).await?;
        if exists {
            return Err(ChequeReservationError::InstrumentDuplicate);
        }
    }

    let rows = sqlx::query(
        "SELECT id,contact_id,party_role,source_type,business_date,debit_rial
         FROM party_ledger_entries
         WHERE company_id=$1 AND id=ANY($2)
         ORDER BY id FOR UPDATE"
    )
    .bind(p.company)
    .bind(ids.iter().copied().collect::<Vec<_>>())
    .fetch_all(&mut *tx).await?;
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
             FROM treasury_source_totals WHERE company_id=$1 AND source_ledger_id=$2 FOR UPDATE"
        )
        .bind(p.company).bind(source_id).fetch_optional(&mut *tx).await?;
        let (cash, reserved, cleared) = projection.unwrap_or((0, 0, 0));
        let capacity = available_capacity(face, cash, reserved, cleared)
            .map_err(|_| ChequeReservationError::OverAllocation)?;
        let requested = p.allocations.iter().find(|a| a.source_ledger_id == source_id)
            .map(|a| a.amount_rial).ok_or(ChequeReservationError::Source)?;
        if requested > capacity {
            return Err(ChequeReservationError::OverAllocation);
        }
        let control: Uuid = sqlx::query_scalar("SELECT treasury_source_control_account($1,$2)")
            .bind(p.company).bind(source_id).fetch_one(&mut *tx).await?;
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
        .bind(p.company).bind(p.cheque_id).bind(allocation.source_ledger_id)
        .bind(controls[&allocation.source_ledger_id]).bind(allocation.amount_rial)
        .execute(&mut *tx).await?;
    }

    for (version, fingerprint) in &instrument.fingerprints {
        let result = sqlx::query(
            "INSERT INTO incoming_cheque_instrument_fingerprints(company_id,cheque_id,key_version,fingerprint)
             VALUES($1,$2,$3,$4)"
        )
        .bind(p.company).bind(p.cheque_id).bind(version).bind(fingerprint)
        .execute(&mut *tx).await;
        if let Err(error) = result {
            if matches!(&error, sqlx::Error::Database(db)
                if db.constraint() == Some("incoming_cheque_instrument_fingerprint_unique"))
            {
                return Err(ChequeReservationError::InstrumentDuplicate);
            }
            return Err(ChequeReservationError::Database(error));
        }
    }

    record_financial_audit_event(
        &mut tx, actor, "treasury.cheque_reserved", "incoming_cheque_reservation",
        p.cheque_id, None,
        serde_json::json!({
            "command_id": p.command_id,
            "total_rial": p.total_rial,
            "allocation_count": p.allocations.len(),
            "fingerprint_key_versions": instrument.fingerprints.iter().map(|(v,_)| *v).collect::<Vec<_>>()
        }),
    ).await?;

    sqlx::query("UPDATE incoming_cheque_reservations SET sealed=true WHERE company_id=$1 AND cheque_id=$2")
        .bind(p.company).bind(p.cheque_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(ChequeReservationResult {
        cheque_id: p.cheque_id, total_rial: p.total_rial,
        allocation_count: p.allocations.len(), replayed: false,
    })
}
