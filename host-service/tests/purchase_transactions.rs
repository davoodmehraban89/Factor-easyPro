mod common;
use factor_easypro_host::purchase::{post_purchase, Purchase, PurchaseError};
use chrono::NaiveDate;
use sqlx::PgPool;
use uuid::Uuid;

async fn fixture(pool: &PgPool) -> Purchase {
    let p = Purchase {
        company: Uuid::new_v4(), id: Uuid::new_v4(), supplier: Uuid::new_v4(),
        warehouse: Uuid::new_v4(), product: Uuid::new_v4(),
        date: NaiveDate::from_ymd_opt(2026,12,26).unwrap(),
        quantity_milli: 2500, cost_rial: 100000,
        inventory_account: Uuid::new_v4(), payable_account: Uuid::new_v4(),
    };
    sqlx::query("INSERT INTO companies(id,name) VALUES ($1,'Purchase test')").bind(p.company).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO fiscal_periods(company_id,id,name,starts_on,ends_on) VALUES ($1,$2,'FY','2026-01-01','2026-12-31')")
        .bind(p.company).bind(Uuid::new_v4()).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO contacts(company_id,id,name,role) VALUES ($1,$2,'Supplier','supplier')")
        .bind(p.company).bind(p.supplier).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO warehouses(company_id,id,name) VALUES ($1,$2,'Main')")
        .bind(p.company).bind(p.warehouse).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO products(company_id,id,name) VALUES ($1,$2,'Item')")
        .bind(p.company).bind(p.product).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO accounts(company_id,id,code,name) VALUES ($1,$2,'103','Inventory'),($1,$3,'201','Payable')")
        .bind(p.company).bind(p.inventory_account).bind(p.payable_account).execute(pool).await.unwrap();
    p
}


async fn post_with_actor(
    pool: &PgPool,
    purchase: &Purchase,
) -> Result<Uuid, PurchaseError> {
    let (actor, _) = common::actor_for_company(
        pool, purchase.company, "owner", "purchases.post",
    ).await;
    post_purchase(pool, &actor, purchase).await
}

async fn count(pool: &PgPool, company: Uuid, table: &str) -> i64 {
    sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE company_id=$1"))
        .bind(company).fetch_one(pool).await.unwrap()
}

#[sqlx::test(migrations="./migrations")]
async fn purchase_posts_once_even_with_concurrent_retries(pool: PgPool) {
    let p = fixture(&pool).await;
    let (a,b) = tokio::join!(post_with_actor(&pool,&p),post_with_actor(&pool,&p));
    let id = a.unwrap();
    assert_eq!(id,b.unwrap());
    for table in ["purchase_receipts","journal_entries","stock_movements","inventory_balances","idempotency_records","party_ledger_entries"] {
        assert_eq!(count(&pool,p.company,table).await,1, "{table}");
    }
    let balance: (i64,i64) = sqlx::query_as("SELECT quantity_milli,value_rial FROM inventory_balances WHERE company_id=$1")
        .bind(p.company).fetch_one(&pool).await.unwrap();
    assert_eq!(balance,(2500,100000));
    let debit: i64 = sqlx::query_scalar("SELECT debit_rial FROM journal_lines WHERE company_id=$1 AND journal_entry_id=$2 AND account_id=$3")
        .bind(p.company).bind(id).bind(p.inventory_account).fetch_one(&pool).await.unwrap();
    let credit: i64 = sqlx::query_scalar("SELECT credit_rial FROM journal_lines WHERE company_id=$1 AND journal_entry_id=$2 AND account_id=$3")
        .bind(p.company).bind(id).bind(p.payable_account).fetch_one(&pool).await.unwrap();
    assert_eq!((debit,credit),(100000,100000));
    let snapshots:Vec<(String,Uuid)>=sqlx::query_as(
        "SELECT role,account_id FROM purchase_receipt_account_snapshots
         WHERE company_id=$1 AND receipt_id=$2 ORDER BY role"
    ).bind(p.company).bind(p.id).fetch_all(&pool).await.unwrap();
    assert_eq!(snapshots,vec![
        ("inventory".into(),p.inventory_account),
        ("payable".into(),p.payable_account),
    ]);
    assert!(sqlx::query(
        "UPDATE purchase_receipt_account_snapshots SET account_id=$3
         WHERE company_id=$1 AND receipt_id=$2 AND role='inventory'"
    ).bind(p.company).bind(p.id).bind(p.payable_account).execute(&pool).await.is_err());
    let (contact,role,source,ledger_credit):(Uuid,String,String,i64)=sqlx::query_as(
        "SELECT contact_id,party_role,source_type,credit_rial
         FROM party_ledger_entries WHERE company_id=$1 AND journal_entry_id=$2"
    ).bind(p.company).bind(id).fetch_one(&pool).await.unwrap();
    assert_eq!((contact,role,source,ledger_credit),(p.supplier,"supplier".into(),"purchase_receipt".into(),p.cost_rial));
    let balance:i64=sqlx::query_scalar(
        "SELECT balance_rial::bigint FROM party_ledger_balances
         WHERE company_id=$1 AND contact_id=$2 AND party_role='supplier'"
    ).bind(p.company).bind(p.supplier).fetch_one(&pool).await.unwrap();
    assert_eq!(balance,p.cost_rial);
    let mut altered = p.clone(); altered.cost_rial += 1;
    assert!(matches!(post_with_actor(&pool,&altered).await,Err(PurchaseError::Conflict)));
    sqlx::query("UPDATE fiscal_periods SET closed=true WHERE company_id=$1").bind(p.company).execute(&pool).await.unwrap();
    assert_eq!(post_with_actor(&pool,&p).await.unwrap(),id);
}

#[sqlx::test(migrations="./migrations")]
async fn failure_at_final_receipt_insert_rolls_back_everything_and_retry_succeeds(pool: PgPool) {
    let p = fixture(&pool).await;
    sqlx::query("CREATE FUNCTION fail_purchase() RETURNS trigger AS $$ BEGIN RAISE EXCEPTION 'synthetic receipt failure'; END; $$ LANGUAGE plpgsql").execute(&pool).await.unwrap();
    sqlx::query("CREATE TRIGGER fail_purchase_insert BEFORE INSERT ON purchase_receipts FOR EACH ROW EXECUTE FUNCTION fail_purchase()").execute(&pool).await.unwrap();
    assert!(post_with_actor(&pool,&p).await.is_err());
    for table in ["purchase_receipts","journal_entries","journal_lines","stock_movements","inventory_balances","idempotency_records","purchase_receipt_account_snapshots"] {
        assert_eq!(count(&pool,p.company,table).await,0, "{table}");
    }
    let next: i64 = sqlx::query_scalar("SELECT next_number FROM company_document_sequences WHERE company_id=$1").bind(p.company).fetch_one(&pool).await.unwrap();
    assert_eq!(next,1);
    sqlx::query("DROP TRIGGER fail_purchase_insert ON purchase_receipts").execute(&pool).await.unwrap();
    post_with_actor(&pool,&p).await.unwrap();
    assert_eq!(count(&pool,p.company,"purchase_receipts").await,1);
}

#[sqlx::test(migrations="./migrations")]
async fn rejects_inactive_supplier_and_foreign_accounts_without_stock_effect(pool: PgPool) {
    let mut p = fixture(&pool).await;
    sqlx::query("UPDATE contacts SET is_active=false WHERE company_id=$1 AND id=$2").bind(p.company).bind(p.supplier).execute(&pool).await.unwrap();
    assert!(matches!(post_with_actor(&pool,&p).await,Err(PurchaseError::Supplier)));
    sqlx::query("UPDATE contacts SET is_active=true WHERE company_id=$1 AND id=$2").bind(p.company).bind(p.supplier).execute(&pool).await.unwrap();
    let other = fixture(&pool).await;
    p.payable_account=other.payable_account;
    assert!(matches!(post_with_actor(&pool,&p).await,Err(PurchaseError::Journal)));
    assert_eq!(count(&pool,p.company,"stock_movements").await,0);
    assert_eq!(count(&pool,p.company,"idempotency_records").await,0);
}

#[sqlx::test(migrations="./migrations")]
async fn actor_is_consistent_across_purchase_and_audit_and_replay_is_not_duplicated(pool: PgPool) {
    let purchase=fixture(&pool).await;
    let (actor, _)=common::actor_for_company(&pool,purchase.company,"accountant","purchases.post").await;
    let journal=post_purchase(&pool,&actor,&purchase).await.unwrap();
    let (retry_actor, _)=common::actor_for_company(&pool,purchase.company,"owner","purchases.post").await;
    assert_eq!(post_purchase(&pool,&retry_actor,&purchase).await.unwrap(),journal);
    for table in ["purchase_receipts","journal_entries","stock_movements","party_ledger_entries"] {
        let stored: Vec<Uuid>=sqlx::query_scalar(&format!("SELECT actor_user_id FROM {table} WHERE company_id=$1"))
            .bind(purchase.company).fetch_all(&pool).await.unwrap();
        assert_eq!(stored,vec![actor.user_id()],"{table}");
    }
    let audit: Vec<Uuid>=sqlx::query_scalar("SELECT actor_user_id FROM host_security_audit_events WHERE company_id=$1 AND event_type LIKE 'financial.%'")
        .bind(purchase.company).fetch_all(&pool).await.unwrap();
    assert_eq!(audit.len(),4);
    assert!(audit.iter().all(|id|*id==actor.user_id()));
}

#[sqlx::test(migrations="./migrations")]
async fn revoked_or_wrong_company_actor_cannot_post_purchase(pool: PgPool) {
    let purchase=fixture(&pool).await;
    let other=fixture(&pool).await;
    let (foreign, _)=common::actor_for_company(&pool,other.company,"owner","purchases.post").await;
    assert!(matches!(post_purchase(&pool,&foreign,&purchase).await,Err(PurchaseError::Unauthorized)));
    let (actor,token)=common::actor_for_company(&pool,purchase.company,"accountant","purchases.post").await;
    factor_easypro_host::auth::revoke_session(&pool,&token,Uuid::new_v4()).await.unwrap();
    assert!(matches!(post_purchase(&pool,&actor,&purchase).await,Err(PurchaseError::Unauthorized)));
    assert_eq!(count(&pool,purchase.company,"journal_entries").await,0);
    assert_eq!(count(&pool,purchase.company,"purchase_receipts").await,0);
}
