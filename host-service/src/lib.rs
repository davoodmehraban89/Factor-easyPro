use axum::{
    extract::{Path, State},
    http::{header::AUTHORIZATION, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{postgres::PgPool, Row};
use uuid::Uuid;

pub const API_VERSION: &str = "v1";

pub mod auth;
pub mod domain;
pub mod inventory;
pub mod purchase;
pub mod invoice_math;
pub mod purchase_invoice;
pub mod sales_invoice;
pub mod settlement_math;
pub mod treasury;
pub mod cheque_math;
pub mod cheque;
pub mod cheque_lifecycle;
pub mod tax;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health/live", get(health_live))
        .route("/health/ready", get(health_ready))
        .route("/api/v1/companies/{company_id}/journal-entries", post(post_journal_entry))
        .with_state(state)
}

pub async fn connect_and_migrate(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    sqlx::migrate!("./migrations").run(pool).await
}

async fn health_live() -> Json<Value> {
    Json(json!({ "status": "live", "apiVersion": API_VERSION }))
}

async fn health_ready(State(state): State<AppState>) -> Response {
    match sqlx::query("SELECT 1").execute(&state.pool).await {
        Ok(_) => (StatusCode::OK, Json(json!({ "status": "ready", "apiVersion": API_VERSION }))).into_response(),
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "status": "not_ready" }))).into_response(),
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JournalEntryRequest {
    pub business_date: NaiveDate,
    pub description: String,
    pub lines: Vec<JournalLineRequest>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JournalLineRequest {
    pub account_id: Uuid,
    pub debit_rial: i64,
    pub credit_rial: i64,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct JournalEntryResponse {
    pub journal_entry_id: Uuid,
    pub document_number: i64,
    pub company_id: Uuid,
    pub total_debit_rial: i64,
    pub total_credit_rial: i64,
    pub replayed: bool,
}

#[derive(Debug, Serialize)]
struct ApiErrorBody {
    error: ApiErrorDetail,
    request_id: Uuid,
}

#[derive(Debug, Serialize)]
struct ApiErrorDetail {
    code: &'static str,
    message: &'static str,
    retryable: bool,
}

fn api_error(status: StatusCode, code: &'static str, message: &'static str, retryable: bool) -> Response {
    (
        status,
        Json(ApiErrorBody {
            error: ApiErrorDetail { code, message, retryable },
            request_id: Uuid::new_v4(),
        }),
    ).into_response()
}

fn validate_request(request: &JournalEntryRequest) -> Result<(i64, i64), &'static str> {
    if request.description.trim().is_empty() || request.description.len() > 2000 {
        return Err("INVALID_DESCRIPTION");
    }
    if request.lines.len() < 2 || request.lines.len() > 500 {
        return Err("INVALID_LINE_COUNT");
    }
    let mut debit = 0_i64;
    let mut credit = 0_i64;
    for line in &request.lines {
        if line.debit_rial < 0 || line.credit_rial < 0
            || (line.debit_rial == 0 && line.credit_rial == 0)
            || (line.debit_rial > 0 && line.credit_rial > 0)
        {
            return Err("INVALID_JOURNAL_LINE");
        }
        debit = debit.checked_add(line.debit_rial).ok_or("AMOUNT_OVERFLOW")?;
        credit = credit.checked_add(line.credit_rial).ok_or("AMOUNT_OVERFLOW")?;
    }
    if debit > domain::MAX_SAFE_INTEGER || credit > domain::MAX_SAFE_INTEGER {
        return Err("AMOUNT_OVERFLOW");
    }
    if debit <= 0 || debit != credit {
        return Err("JOURNAL_NOT_BALANCED");
    }
    Ok((debit, credit))
}

async fn post_journal_entry(
    State(state): State<AppState>,
    Path(company_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<JournalEntryRequest>,
) -> Response {
    let request_id = Uuid::new_v4();
    let Some(bearer_token) = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
    else {
        return api_error(StatusCode::UNAUTHORIZED, "UNAUTHENTICATED", "اعتبار نشست معتبر نیست.", false);
    };
    let actor = match auth::authorize_session(
        &state.pool, bearer_token, company_id, "journals.post", request_id,
    ).await {
        Ok(actor) => actor,
        Err(auth::AuthError::Unauthenticated | auth::AuthError::InvalidCredentials) =>
            return api_error(StatusCode::UNAUTHORIZED, "UNAUTHENTICATED", "اعتبار نشست معتبر نیست.", false),
        Err(auth::AuthError::Forbidden) =>
            return api_error(StatusCode::FORBIDDEN, "FORBIDDEN", "مجوز ثبت سند برای این شرکت وجود ندارد.", false),
        Err(_) =>
            return api_error(StatusCode::INTERNAL_SERVER_ERROR, "AUTHORIZATION_FAILED", "اعتبارسنجی دسترسی انجام نشد.", true),
    };

    let Some(idempotency_key) = headers.get("idempotency-key").and_then(|v| v.to_str().ok()) else {
        return api_error(StatusCode::BAD_REQUEST, "IDEMPOTENCY_KEY_REQUIRED", "کلید جلوگیری از ثبت تکراری الزامی است.", false);
    };
    if idempotency_key.is_empty() || idempotency_key.len() > 128 {
        return api_error(StatusCode::BAD_REQUEST, "INVALID_IDEMPOTENCY_KEY", "قالب کلید جلوگیری از ثبت تکراری معتبر نیست.", false);
    }
    match validate_request(&request) {
        Ok(_) => (),
        Err("JOURNAL_NOT_BALANCED") => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "JOURNAL_NOT_BALANCED", "جمع بدهکار و بستانکار باید برابر و بیشتر از صفر باشد.", false),
        Err("AMOUNT_OVERFLOW") => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "AMOUNT_OVERFLOW", "مجموع مبالغ از محدوده مجاز خارج است.", false),
        Err("INVALID_LINE_COUNT") => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "INVALID_LINE_COUNT", "سند باید بین ۲ تا ۵۰۰ ردیف داشته باشد.", false),
        Err("INVALID_JOURNAL_LINE") => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "INVALID_JOURNAL_LINE", "هر ردیف باید فقط بدهکار یا فقط بستانکار باشد.", false),
        _ => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "INVALID_DESCRIPTION", "شرح سند الزامی و حداکثر ۲۰۰۰ بایت است.", false),
    };

    let serialized = match serde_json::to_vec(&request) {
        Ok(bytes) => bytes,
        Err(_) => return api_error(StatusCode::BAD_REQUEST, "INVALID_REQUEST", "درخواست قابل پردازش نیست.", false),
    };
    let request_hash = format!("{:x}", Sha256::digest(serialized));

    match create_journal_entry(
        &state.pool, &actor, company_id, idempotency_key, &request_hash, &request,
    ).await {
        Ok((result, replayed)) => {
            let status = if replayed { StatusCode::OK } else { StatusCode::CREATED };
            let mut result = result;
            result.replayed = replayed;
            (status, Json(result)).into_response()
        }
        Err(PersistError::Unauthorized) => api_error(StatusCode::FORBIDDEN, "FORBIDDEN", "مجوز ثبت سند برای این شرکت وجود ندارد.", false),
        Err(PersistError::CompanyMissing) => api_error(StatusCode::NOT_FOUND, "COMPANY_NOT_FOUND", "شرکت موردنظر وجود ندارد.", false),
        Err(PersistError::IdempotencyConflict) => api_error(StatusCode::CONFLICT, "IDEMPOTENCY_CONFLICT", "این کلید قبلاً با محتوای متفاوت استفاده شده است.", false),
        Err(PersistError::AccountScope) => api_error(StatusCode::UNPROCESSABLE_ENTITY, "ACCOUNT_SCOPE_MISMATCH", "یک یا چند حساب به شرکت انتخاب‌شده تعلق ندارد.", false),
        Err(PersistError::AccountNotPostable) => api_error(StatusCode::UNPROCESSABLE_ENTITY, "ACCOUNT_NOT_POSTABLE", "حساب غیرفعال یا غیرقابل ثبت است.", false),
        Err(PersistError::PeriodUnavailable) => api_error(StatusCode::UNPROCESSABLE_ENTITY, "FISCAL_PERIOD_UNAVAILABLE", "تاریخ سند در دوره مالی باز قرار ندارد.", false),
        Err(PersistError::Storage) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "PERSISTENCE_FAILED", "ثبت سند انجام نشد؛ نتیجه با همان کلید قابل پیگیری است.", true),
    }
}

#[derive(Debug)]
enum PersistError {
    Unauthorized,
    CompanyMissing,
    IdempotencyConflict,
    AccountScope,
    AccountNotPostable,
    PeriodUnavailable,
    Storage,
}

impl From<sqlx::Error> for PersistError {
    fn from(_: sqlx::Error) -> Self { Self::Storage }
}

async fn create_journal_entry(
    pool: &PgPool,
    actor: &auth::ActorContext,
    company_id: Uuid,
    idempotency_key: &str,
    request_hash: &str,
    request: &JournalEntryRequest,
) -> Result<(JournalEntryResponse, bool), PersistError> {
    let mut tx = pool.begin().await.map_err(PersistError::from)?;
    auth::validate_actor_in_transaction(&mut tx, actor, company_id, "journals.post")
        .await.map_err(|_| PersistError::Unauthorized)?;
    let company = sqlx::query("SELECT id FROM companies WHERE id = $1")
        .bind(company_id).fetch_optional(&mut *tx).await.map_err(PersistError::from)?;
    if company.is_none() { return Err(PersistError::CompanyMissing); }

    let inserted = sqlx::query(
        "INSERT INTO idempotency_records (company_id, idempotency_key, request_hash) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING RETURNING company_id"
    )
    .bind(company_id).bind(idempotency_key).bind(request_hash)
    .fetch_optional(&mut *tx).await.map_err(PersistError::from)?;

    if inserted.is_none() {
        let row = sqlx::query(
            "SELECT request_hash, response_json FROM idempotency_records WHERE company_id = $1 AND idempotency_key = $2 FOR UPDATE"
        )
        .bind(company_id).bind(idempotency_key)
        .fetch_optional(&mut *tx).await.map_err(PersistError::from)?
        .ok_or(PersistError::Storage)?;
        let stored_hash: String = row.try_get("request_hash").map_err(PersistError::from)?;
        if stored_hash != request_hash {
            return Err(PersistError::IdempotencyConflict);
        }
        let stored: Option<Value> = row.try_get("response_json").map_err(PersistError::from)?;
        let value = stored.ok_or(PersistError::Storage)?;
        let mut response: JournalEntryResponse = serde_json::from_value(value).map_err(|_| PersistError::Storage)?;
        response.replayed = true;
        tx.commit().await.map_err(PersistError::from)?;
        return Ok((response, true));
    }

    let response = post_journal_in_transaction(&mut tx, actor, company_id, request).await?;
    let response_json = serde_json::to_value(&response).map_err(|_| PersistError::Storage)?;
    sqlx::query(
        "UPDATE idempotency_records SET response_json = $3 WHERE company_id = $1 AND idempotency_key = $2"
    )
    .bind(company_id).bind(idempotency_key).bind(response_json)
    .execute(&mut *tx).await.map_err(PersistError::from)?;

    tx.commit().await.map_err(PersistError::from)?;
    Ok((response, false))
}

// Shared posting primitive: the caller owns commit and rollback.
async fn post_journal_in_transaction(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    actor: &auth::ActorContext,
    company_id: Uuid,
    request: &JournalEntryRequest,
) -> Result<JournalEntryResponse, PersistError> {
    if !matches!(actor.permission(), "journals.post" | "purchases.post" | "sales.post" | "treasury.receive" | "treasury.pay") {
        return Err(PersistError::Unauthorized);
    }
    auth::validate_actor_in_transaction(tx, actor, company_id, actor.permission())
        .await.map_err(|_| PersistError::Unauthorized)?;
    let (total_debit, total_credit) = validate_request(request).map_err(|_| PersistError::Storage)?;
    let period: Option<Uuid> = sqlx::query_scalar("SELECT id FROM fiscal_periods WHERE company_id=$1 AND $2 BETWEEN starts_on AND ends_on AND NOT closed FOR SHARE")
        .bind(company_id).bind(request.business_date).fetch_optional(&mut **tx).await.map_err(PersistError::from)?;
    if period.is_none() { return Err(PersistError::PeriodUnavailable); }

    let accounts = sqlx::query(
        "SELECT active, postable FROM accounts WHERE company_id = $1 AND id = ANY($2) ORDER BY id FOR SHARE"
    )
    .bind(company_id)
    .bind(request.lines.iter().map(|line| line.account_id).collect::<Vec<_>>())
    .fetch_all(&mut **tx).await.map_err(PersistError::from)?;
    let unique_account_count = request.lines.iter().map(|line| line.account_id).collect::<std::collections::HashSet<_>>().len() as i64;
    if accounts.len() as i64 != unique_account_count { return Err(PersistError::AccountScope); }
    for account in accounts {
        if !account.try_get::<bool, _>("active").map_err(PersistError::from)? || !account.try_get::<bool, _>("postable").map_err(PersistError::from)? {
            return Err(PersistError::AccountNotPostable);
        }
    }

    let number: i64 = sqlx::query_scalar(
        "UPDATE company_document_sequences SET next_number = next_number + 1 WHERE company_id = $1 RETURNING next_number - 1"
    )
    .bind(company_id).fetch_optional(&mut **tx).await.map_err(PersistError::from)?
    .ok_or(PersistError::CompanyMissing)?;

    let entry_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO journal_entries (id, company_id, document_number, business_date, description,actor_user_id) VALUES ($1, $2, $3, $4, $5,$6)"
    )
    .bind(entry_id).bind(company_id).bind(number).bind(request.business_date).bind(request.description.trim()).bind(actor.user_id())
    .execute(&mut **tx).await.map_err(PersistError::from)?;

    for line in &request.lines {
        sqlx::query(
            "INSERT INTO journal_lines (id, company_id, journal_entry_id, account_id, debit_rial, credit_rial) VALUES ($1, $2, $3, $4, $5, $6)"
        )
        .bind(Uuid::new_v4()).bind(company_id).bind(entry_id).bind(line.account_id)
        .bind(line.debit_rial).bind(line.credit_rial)
        .execute(&mut **tx).await.map_err(PersistError::from)?;
    }

    sqlx::query("UPDATE journal_entries SET sealed = TRUE WHERE company_id = $1 AND id = $2")
        .bind(company_id).bind(entry_id)
        .execute(&mut **tx).await.map_err(PersistError::from)?;
    auth::record_financial_audit_event(
        tx, actor, "financial.journal_posted", "journal_entry",
        entry_id, Some(entry_id),
        json!({"document_number":number,"business_date":request.business_date})
    ).await.map_err(PersistError::from)?;

    Ok(JournalEntryResponse {
        journal_entry_id: entry_id,
        document_number: number,
        company_id,
        total_debit_rial: total_debit,
        total_credit_rial: total_credit,
        replayed: false,
    })

}

/// Acquire journal-side locks before a domain command locks inventory rows.
/// This keeps purchase and sales lock ordering consistent and avoids a
/// period/account/sequence ↔ inventory deadlock under concurrent posting.
pub(crate) async fn lock_journal_context(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    company_id: Uuid,
    business_date: NaiveDate,
    account_ids: &[Uuid],
) -> Result<(), ()> {
    let period: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM fiscal_periods
         WHERE company_id=$1 AND $2 BETWEEN starts_on AND ends_on AND NOT closed
         FOR SHARE"
    )
    .bind(company_id)
    .bind(business_date)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| ())?;
    if period.is_none() {
        return Err(());
    }

    let accounts = sqlx::query(
        "SELECT active,postable FROM accounts
         WHERE company_id=$1 AND id=ANY($2)
         ORDER BY id FOR SHARE"
    )
    .bind(company_id)
    .bind(account_ids.to_vec())
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| ())?;
    let unique_count = account_ids.iter().copied()
        .collect::<std::collections::HashSet<_>>()
        .len();
    if accounts.len() != unique_count {
        return Err(());
    }
    for account in accounts {
        if !account.try_get::<bool,_>("active").map_err(|_| ())?
            || !account.try_get::<bool,_>("postable").map_err(|_| ())?
        {
            return Err(());
        }
    }

    // post_journal_in_transaction updates this same row. Lock it now, before
    // stock balances, so concurrent purchase and sale commands use one order.
    let sequence: Option<i64> = sqlx::query_scalar(
        "SELECT next_number FROM company_document_sequences
         WHERE company_id=$1 FOR UPDATE"
    )
    .bind(company_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| ())?;
    if sequence.is_none() {
        return Err(());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_request() -> JournalEntryRequest {
        JournalEntryRequest {
            business_date: NaiveDate::from_ymd_opt(2026, 12, 26).unwrap(),
            description: "ثبت آزمایشی".to_string(),
            lines: vec![
                JournalLineRequest { account_id: Uuid::new_v4(), debit_rial: 125_000, credit_rial: 0 },
                JournalLineRequest { account_id: Uuid::new_v4(), debit_rial: 0, credit_rial: 125_000 },
            ],
        }
    }

    #[test]
    fn rejects_unbalanced_journal() {
        let mut request = valid_request();
        request.lines[1].credit_rial = 124_999;
        assert_eq!(validate_request(&request), Err("JOURNAL_NOT_BALANCED"));
    }

    #[test]
    fn rejects_line_with_both_sides() {
        let mut request = valid_request();
        request.lines[0].credit_rial = 1;
        assert_eq!(validate_request(&request), Err("INVALID_JOURNAL_LINE"));
    }

    #[test]
    fn rejects_empty_or_excessive_lines() {
        let mut request = valid_request();
        request.lines.clear();
        assert_eq!(validate_request(&request), Err("INVALID_LINE_COUNT"));
        request.lines = (0..501).map(|_| JournalLineRequest { account_id: Uuid::new_v4(), debit_rial: 1, credit_rial: 0 }).collect();
        assert_eq!(validate_request(&request), Err("INVALID_LINE_COUNT"));
    }

    #[test]
    fn accepts_balanced_integer_rial_amounts() {
        assert_eq!(validate_request(&valid_request()), Ok((125_000, 125_000)));
    }

}
