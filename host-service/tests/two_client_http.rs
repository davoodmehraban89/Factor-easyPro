mod common;
use axum::{middleware, Router};
use factor_easypro_host::{router, AppState};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle};
use uuid::Uuid;

async fn seeded_app(pool: PgPool) -> (Router, Uuid, Uuid, Uuid, String, String) {
    let company_id = Uuid::new_v4();
    let debit_account_id = Uuid::new_v4();
    let credit_account_id = Uuid::new_v4();
    sqlx::query("INSERT INTO companies (id, name) VALUES ($1, 'HTTP Synthetic Co')")
        .bind(company_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO fiscal_periods(company_id,id,name,starts_on,ends_on) VALUES ($1,$2,'Synthetic period','2026-01-01','2026-12-31')")
        .bind(company_id).bind(Uuid::new_v4()).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO accounts (id, company_id, code, name) VALUES ($1, $2, '1000', 'Cash'), ($3, $2, '3000', 'Capital')",
    )
    .bind(debit_account_id)
    .bind(company_id)
    .bind(credit_account_id)
    .execute(&pool)
    .await
    .unwrap();

    let (_, token_a) = common::actor_for_company(&pool, company_id, "owner", "journals.post").await;
    let (_, token_b) = common::actor_for_company(&pool, company_id, "accountant", "journals.post").await;
    (
        router(AppState { pool }),
        company_id,
        debit_account_id,
        credit_account_id,
        token_a,
        token_b,
    )
}

fn payload(debit: Uuid, credit: Uuid, amount: i64) -> Value {
    json!({
        "business_date": "2026-12-26",
        "description": "Synthetic two-client HTTP posting",
        "lines": [
            {"account_id": debit, "debit_rial": amount, "credit_rial": 0},
            {"account_id": credit, "debit_rial": 0, "credit_rial": amount}
        ]
    })
}

async fn start_server(app: Router) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{address}"), server)
}

#[sqlx::test(migrations = "./migrations")]
async fn two_independent_http_clients_post_concurrently_without_duplicate_document(pool: PgPool) {
    let (app, company, debit, credit, token_a, token_b) = seeded_app(pool.clone()).await;
    let (base_url, server) = start_server(app).await;
    let url = format!("{base_url}/api/v1/companies/{company}/journal-entries");
    let body = payload(debit, credit, 125_000);
    let client_a = reqwest::Client::new();
    let client_b = reqwest::Client::new();

    let (response_a, response_b) = tokio::join!(
        client_a
            .post(&url)
            .bearer_auth(&token_a)
            .header("idempotency-key", "two-http-clients-same-command")
            .json(&body)
            .send(),
        client_b
            .post(&url)
            .bearer_auth(&token_b)
            .header("idempotency-key", "two-http-clients-same-command")
            .json(&body)
            .send()
    );
    let response_a = response_a.unwrap();
    let response_b = response_b.unwrap();
    let status_a = response_a.status();
    let status_b = response_b.status();
    assert!(status_a.is_success());
    assert!(status_b.is_success());
    let json_a: Value = response_a.json().await.unwrap();
    let json_b: Value = response_b.json().await.unwrap();
    assert_eq!(json_a["journal_entry_id"], json_b["journal_entry_id"]);
    assert_eq!(
        [status_a.as_u16(), status_b.as_u16()]
            .into_iter()
            .filter(|status| *status == 201)
            .count(),
        1
    );

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM journal_entries WHERE company_id = $1",
    )
    .bind(company)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 1);
    server.abort();
}

#[sqlx::test(migrations = "./migrations")]
async fn two_http_clients_with_distinct_commands_receive_unique_document_numbers(pool: PgPool) {
    let (app, company, debit, credit, token_a, token_b) = seeded_app(pool.clone()).await;
    let (base_url, server) = start_server(app).await;
    let url = format!("{base_url}/api/v1/companies/{company}/journal-entries");
    let client_a = reqwest::Client::new();
    let client_b = reqwest::Client::new();

    let (response_a, response_b) = tokio::join!(
        client_a
            .post(&url)
            .bearer_auth(&token_a)
            .header("idempotency-key", "client-a-command")
            .json(&payload(debit, credit, 50_000))
            .send(),
        client_b
            .post(&url)
            .bearer_auth(&token_b)
            .header("idempotency-key", "client-b-command")
            .json(&payload(debit, credit, 75_000))
            .send()
    );
    let json_a: Value = response_a.unwrap().error_for_status().unwrap().json().await.unwrap();
    let json_b: Value = response_b.unwrap().error_for_status().unwrap().json().await.unwrap();
    let mut numbers = vec![
        json_a["document_number"].as_i64().unwrap(),
        json_b["document_number"].as_i64().unwrap(),
    ];
    numbers.sort_unstable();
    assert_eq!(numbers, vec![1, 2]);

    let (debit_total, credit_total, entry_count): (i64, i64, i64) = sqlx::query_as(
        "SELECT COALESCE(SUM(l.debit_rial),0)::BIGINT, COALESCE(SUM(l.credit_rial),0)::BIGINT, COUNT(DISTINCT e.id)::BIGINT FROM journal_entries e JOIN journal_lines l ON l.company_id=e.company_id AND l.journal_entry_id=e.id WHERE e.company_id=$1",
    )
    .bind(company)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(debit_total, 125_000);
    assert_eq!(credit_total, 125_000);
    assert_eq!(entry_count, 2);
    server.abort();
}

#[sqlx::test(migrations = "./migrations")]
async fn retry_after_client_disconnect_replays_committed_document(pool: PgPool) {
    let (app, company, debit, credit, token_a, token_b) = seeded_app(pool.clone()).await;
    let (committed_tx, committed_rx) = oneshot::channel::<()>();
    let committed_tx = Arc::new(Mutex::new(Some(committed_tx)));
    let delay_first_response = Arc::new(AtomicBool::new(true));

    let app = app.layer(middleware::from_fn({
        let committed_tx = Arc::clone(&committed_tx);
        let delay_first_response = Arc::clone(&delay_first_response);
        move |request, next: middleware::Next| {
            let committed_tx = Arc::clone(&committed_tx);
            let delay_first_response = Arc::clone(&delay_first_response);
            async move {
                let response = next.run(request).await;
                if delay_first_response.swap(false, Ordering::SeqCst) {
                    let signal = committed_tx.lock().unwrap().take();
                    if let Some(signal) = signal {
                        let _ = signal.send(());
                    }
                    tokio::time::sleep(Duration::from_secs(3)).await;
                }
                response
            }
        }
    }));

    let (base_url, server) = start_server(app).await;
    let url = format!("{base_url}/api/v1/companies/{company}/journal-entries");
    let body = payload(debit, credit, 91_000);
    let first_client = reqwest::Client::new();
    let first_url = url.clone();
    let first_body = body.clone();
    let first_request = tokio::spawn(async move {
        first_client
            .post(first_url)
            .bearer_auth(&token_a)
            .header("idempotency-key", "lost-response-retry-key")
            .json(&first_body)
            .send()
            .await
    });

    tokio::time::timeout(Duration::from_secs(5), committed_rx)
        .await
        .expect("server did not commit first request in time")
        .expect("commit signal sender dropped");
    first_request.abort();
    let _ = first_request.await;

    let retry_response = reqwest::Client::new()
        .post(&url)
        .bearer_auth(&token_b)
        .header("idempotency-key", "lost-response-retry-key")
        .json(&body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let retry: Value = retry_response.json().await.unwrap();
    assert_eq!(retry["replayed"], true);

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM journal_entries WHERE company_id = $1",
    )
    .bind(company)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 1);
    server.abort();
}
