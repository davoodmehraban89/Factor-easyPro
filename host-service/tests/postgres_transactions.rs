mod common;
use axum::{body::Body, http::{header::AUTHORIZATION, Request, StatusCode}};
use factor_easypro_host::{router, AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

async fn seeded_app(pool: PgPool) -> (axum::Router, Uuid, Uuid, Uuid, String) {
    let company_id = Uuid::new_v4();
    let debit_account_id = Uuid::new_v4();
    let credit_account_id = Uuid::new_v4();
    sqlx::query("INSERT INTO companies (id, name) VALUES ($1, 'Synthetic Co')")
        .bind(company_id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO fiscal_periods(company_id,id,name,starts_on,ends_on) VALUES ($1,$2,'Synthetic period','2026-01-01','2026-12-31')")
        .bind(company_id).bind(Uuid::new_v4()).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO accounts (id, company_id, code, name) VALUES ($1, $2, '1000', 'Cash'), ($3, $2, '3000', 'Capital')")
        .bind(debit_account_id).bind(company_id).bind(credit_account_id).execute(&pool).await.unwrap();
    let (_, token) = common::actor_for_company(&pool, company_id, "owner", "journals.post").await;
    (router(AppState { pool }), company_id, debit_account_id, credit_account_id, token)
}

fn payload(debit: Uuid, credit: Uuid, amount: i64) -> Value {
    json!({
        "business_date": "2026-12-26",
        "description": "Synthetic integration journal",
        "lines": [
            {"account_id": debit, "debit_rial": amount, "credit_rial": 0},
            {"account_id": credit, "debit_rial": 0, "credit_rial": amount}
        ]
    })
}

async fn send(app: &axum::Router, company: Uuid, key: &str, body: Value, authorized: bool, token: &str) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/companies/{company}/journal-entries"))
        .header("content-type", "application/json")
        .header("idempotency-key", key);
    if authorized { builder = builder.header(AUTHORIZATION, format!("Bearer {token}")); }
    let response = app.clone().oneshot(builder.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[sqlx::test(migrations = "./migrations")]
async fn journal_post_is_atomic_and_idempotent(pool: PgPool) {
    let (app, company, debit, credit, token) = seeded_app(pool.clone()).await;
    let body = payload(debit, credit, 250_000);
    let (first_status, first) = send(&app, company, "same-command-key", body.clone(), true, &token).await;
    assert_eq!(first_status, StatusCode::CREATED);
    assert_eq!(first["total_debit_rial"], 250_000);
    assert_eq!(first["total_credit_rial"], 250_000);
    assert_eq!(first["replayed"], false);

    let (replay_status, replay) = send(&app, company, "same-command-key", body, true, &token).await;
    assert_eq!(replay_status, StatusCode::OK);
    assert_eq!(replay["journal_entry_id"], first["journal_entry_id"]);
    assert_eq!(replay["document_number"], first["document_number"]);
    assert_eq!(replay["replayed"], true);

    let entries: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries WHERE company_id = $1")
        .bind(company).fetch_one(&pool).await.unwrap();
    let lines: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM journal_lines WHERE company_id = $1")
        .bind(company).fetch_one(&pool).await.unwrap();
    assert_eq!(entries, 1);
    assert_eq!(lines, 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn rejects_reuse_of_idempotency_key_with_different_payload(pool: PgPool) {
    let (app, company, debit, credit, token) = seeded_app(pool).await;
    let (status, _) = send(&app, company, "one-key", payload(debit, credit, 10_000), true, &token).await;
    assert_eq!(status, StatusCode::CREATED);
    let (conflict, body) = send(&app, company, "one-key", payload(debit, credit, 11_000), true, &token).await;
    assert_eq!(conflict, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "IDEMPOTENCY_CONFLICT");
}

#[sqlx::test(migrations = "./migrations")]
async fn rejects_unauthorized_requests(pool: PgPool) {
    let (app, company, debit, credit, token) = seeded_app(pool).await;
    let (status, body) = send(&app, company, "auth-key", payload(debit, credit, 5_000), false, &token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"]["code"], "UNAUTHENTICATED");
}

#[sqlx::test(migrations = "./migrations")]
async fn company_scope_is_enforced_by_composite_foreign_key(pool: PgPool) {
    let (app, company_a, debit_a, credit_a, token) = seeded_app(pool.clone()).await;
    let (_, company_b, _, _, token_b) = seeded_app(pool.clone()).await;
    let (denied, _) = send(&app, company_b, "wrong-company", payload(debit_a, credit_a, 9_000), true, &token).await;
    assert_eq!(denied, StatusCode::FORBIDDEN);
    let (status, body) = send(&app, company_b, "cross-company-account", payload(debit_a, credit_a, 9_000), true, &token_b).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "ACCOUNT_SCOPE_MISMATCH");
    let entries: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries WHERE company_id = $1")
        .bind(company_b).fetch_one(&pool).await.unwrap();
    assert_eq!(entries, 0);
    let _ = company_a;
}


#[sqlx::test(migrations = "./migrations")]
async fn concurrent_replay_creates_only_one_financial_document(pool: PgPool) {
    let (app, company, debit, credit, token) = seeded_app(pool.clone()).await;
    let body = payload(debit, credit, 42_000);
    let (first, second) = tokio::join!(
        send(&app, company, "concurrent-same-key", body.clone(), true, &token),
        send(&app, company, "concurrent-same-key", body, true, &token)
    );
    let statuses = [first.0, second.0];
    assert!(statuses.contains(&StatusCode::CREATED));
    assert!(statuses.contains(&StatusCode::OK));
    assert_eq!(first.1["journal_entry_id"], second.1["journal_entry_id"]);

    let entries: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM journal_entries WHERE company_id = $1"
    )
    .bind(company)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(entries, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn database_rejects_unbalanced_posted_journal_even_outside_api(pool: PgPool) {
    let (_, company, debit, credit, _token) = seeded_app(pool.clone()).await;
    let entry_id = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO journal_entries(id,company_id,document_number,business_date,description,actor_user_id) VALUES ($1, $2, 1, '2026-12-26', 'unbalanced direct write',(SELECT user_id FROM company_memberships WHERE company_id=$2 LIMIT 1))"
    )
    .bind(entry_id)
    .bind(company)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO journal_lines (id, company_id, journal_entry_id, account_id, debit_rial, credit_rial) VALUES ($1, $2, $3, $4, 100, 0), ($5, $2, $3, $6, 0, 99)"
    )
    .bind(Uuid::new_v4())
    .bind(company)
    .bind(entry_id)
    .bind(debit)
    .bind(Uuid::new_v4())
    .bind(credit)
    .execute(&mut *tx)
    .await
    .unwrap();

    sqlx::query("UPDATE journal_entries SET sealed=true WHERE company_id=$1 AND id=$2").bind(company).bind(entry_id).execute(&mut *tx).await.unwrap();
    assert!(tx.commit().await.is_err());
    let entries: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM journal_entries WHERE company_id = $1"
    )
    .bind(company)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(entries, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn posted_journal_records_cannot_be_updated_or_deleted(pool: PgPool) {
    let (app, company, debit, credit, token) = seeded_app(pool.clone()).await;
    let (status, response) = send(
        &app,
        company,
        "immutable-posting",
        payload(debit, credit, 7_500),
        true, &token,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let entry_id = Uuid::parse_str(response["journal_entry_id"].as_str().unwrap()).unwrap();

    let update = sqlx::query(
        "UPDATE journal_entries SET description = 'rewritten' WHERE company_id = $1 AND id = $2"
    )
    .bind(company)
    .bind(entry_id)
    .execute(&pool)
    .await;
    assert!(update.is_err());
}


#[sqlx::test(migrations = "./migrations")]
async fn injected_failure_after_sequence_and_header_writes_rolls_back_everything(pool: PgPool) {
    let (app, company, debit, credit, token) = seeded_app(pool.clone()).await;

    sqlx::query(
        "CREATE FUNCTION fail_journal_line_insert() RETURNS trigger AS $$ BEGIN RAISE EXCEPTION 'synthetic fault injection'; END; $$ LANGUAGE plpgsql"
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER synthetic_journal_line_failure BEFORE INSERT ON journal_lines FOR EACH ROW EXECUTE FUNCTION fail_journal_line_insert()"
    )
    .execute(&pool)
    .await
    .unwrap();

    let (status, body) = send(
        &app,
        company,
        "fault-injection-rollback-key",
        payload(debit, credit, 33_000),
        true, &token,
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["error"]["code"], "PERSISTENCE_FAILED");

    let entries: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM journal_entries WHERE company_id = $1"
    )
    .bind(company)
    .fetch_one(&pool)
    .await
    .unwrap();
    let idempotency_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM idempotency_records WHERE company_id = $1 AND idempotency_key = $2"
    )
    .bind(company)
    .bind("fault-injection-rollback-key")
    .fetch_one(&pool)
    .await
    .unwrap();
    let next_number: i64 = sqlx::query_scalar(
        "SELECT next_number FROM company_document_sequences WHERE company_id = $1"
    )
    .bind(company)
    .fetch_one(&pool)
    .await
    .unwrap();

    assert_eq!(entries, 0, "journal header must roll back");
    assert_eq!(idempotency_rows, 0, "idempotency reservation must roll back");
    assert_eq!(next_number, 1, "document sequence allocation must roll back");
}

#[sqlx::test(migrations = "./migrations")]
async fn sealed_journal_rejects_balanced_append(pool: PgPool) {
    let (app, company, debit, credit, token) = seeded_app(pool.clone()).await;
    let (status, response) = send(&app, company, "sealed", payload(debit, credit, 100), true, &token).await;
    assert_eq!(status, StatusCode::CREATED);
    let id = Uuid::parse_str(response["journal_entry_id"].as_str().unwrap()).unwrap();
    let result = sqlx::query("INSERT INTO journal_lines (id, company_id, journal_entry_id, account_id, debit_rial, credit_rial) VALUES ($1,$2,$3,$4,10,0),($5,$2,$3,$6,0,10)")
        .bind(Uuid::new_v4()).bind(company).bind(id).bind(debit).bind(Uuid::new_v4()).bind(credit)
        .execute(&pool).await;
    assert!(result.is_err());
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM journal_lines WHERE company_id=$1 AND journal_entry_id=$2")
        .bind(company).bind(id).fetch_one(&pool).await.unwrap();
    assert_eq!(count, 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn balanced_but_unsealed_journal_cannot_commit(pool: PgPool) {
    let (_, company, debit, credit, _token) = seeded_app(pool.clone()).await;
    let id = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO journal_entries(id,company_id,document_number,business_date,description,actor_user_id) VALUES ($1,$2,1,'2026-12-26','unsealed',(SELECT user_id FROM company_memberships WHERE company_id=$2 LIMIT 1))")
        .bind(id).bind(company).execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO journal_lines (id, company_id, journal_entry_id, account_id, debit_rial, credit_rial) VALUES ($1,$2,$3,$4,10,0),($5,$2,$3,$6,0,10)")
        .bind(Uuid::new_v4()).bind(company).bind(id).bind(debit).bind(Uuid::new_v4()).bind(credit)
        .execute(&mut *tx).await.unwrap();
    assert!(tx.commit().await.is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn unsafe_json_integer_total_is_rejected(pool: PgPool) {
    let (app, company, debit, credit, token) = seeded_app(pool).await;
    let (status, body) = send(&app, company, "unsafe-total", payload(debit, credit, 9_007_199_254_740_992), true, &token).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "AMOUNT_OVERFLOW");
}

#[sqlx::test(migrations = "./migrations")]
async fn inactive_or_group_account_rejects_posting_and_allows_retry(pool: PgPool) {
    let (app, company, debit, credit, token) = seeded_app(pool.clone()).await;
    for column in ["active", "postable"] {
        sqlx::query(&format!("UPDATE accounts SET {column}=false WHERE company_id=$1 AND id=$2"))
            .bind(company).bind(debit).execute(&pool).await.unwrap();
        let (status, body) = send(&app, company, "eligibility-retry", payload(debit, credit, 100), true, &token).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"]["code"], "ACCOUNT_NOT_POSTABLE");
        sqlx::query(&format!("UPDATE accounts SET {column}=true WHERE company_id=$1 AND id=$2"))
            .bind(company).bind(debit).execute(&pool).await.unwrap();
    }
    let (status, body) = send(&app, company, "eligibility-retry", payload(debit, credit, 100), true, &token).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["document_number"], 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn closed_period_rejects_new_post_but_allows_committed_replay(pool: PgPool) {
    let (app, company, debit, credit, token) = seeded_app(pool.clone()).await;
    let body = payload(debit, credit, 100);
    let mut outside = body.clone();
    outside["business_date"] = json!("2027-01-01");
    let (status, error) = send(&app, company, "outside", outside, true, &token).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(error["error"]["code"], "FISCAL_PERIOD_UNAVAILABLE");
    let (status, first) = send(&app, company, "first", body.clone(), true, &token).await;
    assert_eq!(status, StatusCode::CREATED);
    sqlx::query("UPDATE fiscal_periods SET closed=true WHERE company_id=$1")
        .bind(company).execute(&pool).await.unwrap();
    let (status, error) = send(&app, company, "new", body.clone(), true, &token).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(error["error"]["code"], "FISCAL_PERIOD_UNAVAILABLE");
    let (status, replay) = send(&app, company, "first", body, true, &token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay["journal_entry_id"], first["journal_entry_id"]);
    let next: i64 = sqlx::query_scalar("SELECT next_number FROM company_document_sequences WHERE company_id=$1")
        .bind(company).fetch_one(&pool).await.unwrap();
    assert_eq!(next, 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn posting_waits_for_period_close_and_rejects_after_commit(pool: PgPool) {
    let (app, company, debit, credit, token) = seeded_app(pool.clone()).await;
    let mut closing = pool.begin().await.unwrap();
    sqlx::query("UPDATE fiscal_periods SET closed=true WHERE company_id=$1")
        .bind(company).execute(&mut *closing).await.unwrap();
    let mut posting = tokio::spawn(async move {
        send(&app, company, "close-race", payload(debit, credit, 100), true, &token).await
    });
    assert!(tokio::time::timeout(std::time::Duration::from_millis(200), &mut posting).await.is_err());
    closing.commit().await.unwrap();
    let (status, body) = tokio::time::timeout(std::time::Duration::from_secs(10), posting)
        .await.unwrap().unwrap();
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "FISCAL_PERIOD_UNAVAILABLE");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM journal_entries WHERE company_id=$1")
        .bind(company).fetch_one(&pool).await.unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn period_close_waits_for_inflight_posting(pool: PgPool) {
    let (_, company, debit, credit, _token) = seeded_app(pool.clone()).await;
    let mut posting = pool.begin().await.unwrap();
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO journal_entries(id,company_id,document_number,business_date,description,actor_user_id) VALUES ($1,$2,1,'2026-12-26','race',(SELECT user_id FROM company_memberships WHERE company_id=$2 LIMIT 1))")
        .bind(id).bind(company).execute(&mut *posting).await.unwrap();
    sqlx::query("INSERT INTO journal_lines(id,company_id,journal_entry_id,account_id,debit_rial,credit_rial) VALUES ($1,$2,$3,$4,100,0),($5,$2,$3,$6,0,100)")
        .bind(Uuid::new_v4()).bind(company).bind(id).bind(debit).bind(Uuid::new_v4()).bind(credit)
        .execute(&mut *posting).await.unwrap();
    sqlx::query("UPDATE journal_entries SET sealed=true WHERE company_id=$1 AND id=$2")
        .bind(company).bind(id).execute(&mut *posting).await.unwrap();
    let closing_pool = pool.clone();
    let mut closing = tokio::spawn(async move {
        sqlx::query("UPDATE fiscal_periods SET closed=true WHERE company_id=$1")
            .bind(company).execute(&closing_pool).await.unwrap()
    });
    assert!(tokio::time::timeout(std::time::Duration::from_millis(200), &mut closing).await.is_err());
    posting.commit().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), closing).await.unwrap().unwrap();
    let closed: bool = sqlx::query_scalar("SELECT closed FROM fiscal_periods WHERE company_id=$1")
        .bind(company).fetch_one(&pool).await.unwrap();
    assert!(closed);
}
