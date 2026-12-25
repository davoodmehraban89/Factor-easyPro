use axum::{body::Body, http::{header::AUTHORIZATION, Request, StatusCode}};
use factor_easypro_host::{router, AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const TOKEN: &str = "integration-test-token-with-at-least-32-bytes";

async fn seeded_app(pool: PgPool) -> (axum::Router, Uuid, Uuid, Uuid) {
    let company_id = Uuid::new_v4();
    let debit_account_id = Uuid::new_v4();
    let credit_account_id = Uuid::new_v4();
    sqlx::query("INSERT INTO companies (id, name) VALUES ($1, 'Synthetic Co')")
        .bind(company_id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO accounts (id, company_id, code, name) VALUES ($1, $2, '1000', 'Cash'), ($3, $2, '3000', 'Capital')")
        .bind(debit_account_id).bind(company_id).bind(credit_account_id).execute(&pool).await.unwrap();
    (router(AppState { pool, api_token: TOKEN.to_string() }), company_id, debit_account_id, credit_account_id)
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

async fn send(app: &axum::Router, company: Uuid, key: &str, body: Value, authorized: bool) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/companies/{company}/journal-entries"))
        .header("content-type", "application/json")
        .header("idempotency-key", key);
    if authorized { builder = builder.header(AUTHORIZATION, format!("Bearer {TOKEN}")); }
    let response = app.clone().oneshot(builder.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[sqlx::test(migrations = "./migrations")]
async fn journal_post_is_atomic_and_idempotent(pool: PgPool) {
    let (app, company, debit, credit) = seeded_app(pool.clone()).await;
    let body = payload(debit, credit, 250_000);
    let (first_status, first) = send(&app, company, "same-command-key", body.clone(), true).await;
    assert_eq!(first_status, StatusCode::CREATED);
    assert_eq!(first["total_debit_rial"], 250_000);
    assert_eq!(first["total_credit_rial"], 250_000);
    assert_eq!(first["replayed"], false);

    let (replay_status, replay) = send(&app, company, "same-command-key", body, true).await;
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
    let (app, company, debit, credit) = seeded_app(pool).await;
    let (status, _) = send(&app, company, "one-key", payload(debit, credit, 10_000), true).await;
    assert_eq!(status, StatusCode::CREATED);
    let (conflict, body) = send(&app, company, "one-key", payload(debit, credit, 11_000), true).await;
    assert_eq!(conflict, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "IDEMPOTENCY_CONFLICT");
}

#[sqlx::test(migrations = "./migrations")]
async fn rejects_unauthorized_requests(pool: PgPool) {
    let (app, company, debit, credit) = seeded_app(pool).await;
    let (status, body) = send(&app, company, "auth-key", payload(debit, credit, 5_000), false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"]["code"], "UNAUTHENTICATED");
}

#[sqlx::test(migrations = "./migrations")]
async fn company_scope_is_enforced_by_composite_foreign_key(pool: PgPool) {
    let (app, company_a, debit_a, credit_a) = seeded_app(pool.clone()).await;
    let (_, company_b, _, _) = seeded_app(pool.clone()).await;
    let (status, body) = send(&app, company_b, "cross-company-account", payload(debit_a, credit_a, 9_000), true).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "ACCOUNT_SCOPE_MISMATCH");
    let entries: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries WHERE company_id = $1")
        .bind(company_b).fetch_one(&pool).await.unwrap();
    assert_eq!(entries, 0);
    let _ = company_a;
}
