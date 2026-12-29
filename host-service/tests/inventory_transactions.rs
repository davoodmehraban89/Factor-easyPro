mod common;
use factor_easypro_host::domain::DomainError;
use factor_easypro_host::inventory::{apply_stock_movement,InventoryError,StockDirection,StockMovementCommand};
use sqlx::{PgPool,Row};
use uuid::Uuid;
use chrono::NaiveDate;

async fn inventory_fixture(pool:&PgPool,track_inventory:bool)->(Uuid,Uuid,Uuid){
    let company=Uuid::new_v4();let warehouse=Uuid::new_v4();let product=Uuid::new_v4();
    sqlx::query("INSERT INTO companies(id,name) VALUES ($1,'Inventory test')").bind(company).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO fiscal_periods(company_id,id,name,starts_on,ends_on) VALUES ($1,$2,'FY','2026-01-01','2026-12-31')")
        .bind(company).bind(Uuid::new_v4()).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO warehouses(company_id,id,name,is_default) VALUES ($1,$2,'Main',true)")
        .bind(company).bind(warehouse).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO products(company_id,id,name,track_inventory) VALUES ($1,$2,'Item',$3)")
        .bind(company).bind(product).bind(track_inventory).execute(pool).await.unwrap();
    (company,warehouse,product)
}


async fn apply_with_actor(
    pool: &PgPool,
    command: StockMovementCommand,
) -> Result<factor_easypro_host::domain::StockChange, InventoryError> {
    let (actor, _) = common::actor_for_company(
        pool, command.company_id, "owner", "inventory.move",
    ).await;
    apply_stock_movement(pool, &actor, command).await
}

fn command(company:Uuid,warehouse:Uuid,product:Uuid,direction:StockDirection,qty:i64,cost:i64,reference:&str)->StockMovementCommand{
    StockMovementCommand{company_id:company,warehouse_id:warehouse,product_id:product,direction,quantity_milli:qty,
        receipt_cost_rial:cost,reference_type:"test".into(),reference_id:reference.into(),
        business_date:NaiveDate::from_ymd_opt(2026,12,26).unwrap(),note:String::new()}
}

#[sqlx::test(migrations="./migrations")]
async fn receipts_and_issues_reconcile_weighted_average_projection_to_ledger(pool:PgPool){
    let (c,w,p)=inventory_fixture(&pool,true).await;
    apply_with_actor(&pool,command(c,w,p,StockDirection::In,3000,30000,"receipt-1")).await.unwrap();
    apply_with_actor(&pool,command(c,w,p,StockDirection::In,2000,30000,"receipt-2")).await.unwrap();
    let issue=apply_with_actor(&pool,command(c,w,p,StockDirection::Out,2000,0,"issue-1")).await.unwrap();
    assert_eq!(issue.cost_rial,24000);
    let balance=sqlx::query("SELECT quantity_milli,value_rial,version FROM inventory_balances WHERE company_id=$1 AND warehouse_id=$2 AND product_id=$3")
        .bind(c).bind(w).bind(p).fetch_one(&pool).await.unwrap();
    assert_eq!(balance.get::<i64,_>("quantity_milli"),3000);
    assert_eq!(balance.get::<i64,_>("value_rial"),36000);
    assert_eq!(balance.get::<i64,_>("version"),4);
}

#[sqlx::test(migrations="./migrations")]
async fn concurrent_issues_cannot_drive_inventory_below_zero(pool:PgPool){
    let (c,w,p)=inventory_fixture(&pool,true).await;
    apply_with_actor(&pool,command(c,w,p,StockDirection::In,1500,15000,"opening")).await.unwrap();
    let first=apply_with_actor(&pool,command(c,w,p,StockDirection::Out,1000,0,"issue-a"));
    let second=apply_with_actor(&pool,command(c,w,p,StockDirection::Out,1000,0,"issue-b"));
    let (a,b)=tokio::join!(first,second);
    assert_ne!(a.is_ok(),b.is_ok());
    let error=if let Err(e)=a{e}else{b.unwrap_err()};
    assert!(matches!(error,InventoryError::Domain(DomainError::InsufficientStock)));
    let qty:i64=sqlx::query_scalar("SELECT quantity_milli FROM inventory_balances WHERE company_id=$1 AND warehouse_id=$2 AND product_id=$3")
        .bind(c).bind(w).bind(p).fetch_one(&pool).await.unwrap();
    assert_eq!(qty,500);
}

#[sqlx::test(migrations="./migrations")]
async fn injected_movement_failure_rolls_back_balance_projection(pool:PgPool){
    let (c,w,p)=inventory_fixture(&pool,true).await;
    sqlx::query("CREATE FUNCTION fail_stock_movement() RETURNS trigger AS $$ BEGIN RAISE EXCEPTION 'synthetic movement failure'; END; $$ LANGUAGE plpgsql")
        .execute(&pool).await.unwrap();
    sqlx::query("CREATE TRIGGER synthetic_stock_failure BEFORE INSERT ON stock_movements FOR EACH ROW EXECUTE FUNCTION fail_stock_movement()")
        .execute(&pool).await.unwrap();
    assert!(apply_with_actor(&pool,command(c,w,p,StockDirection::In,1000,5000,"fault")).await.is_err());
    let balances:i64=sqlx::query_scalar("SELECT count(*) FROM inventory_balances WHERE company_id=$1").bind(c).fetch_one(&pool).await.unwrap();
    let movements:i64=sqlx::query_scalar("SELECT count(*) FROM stock_movements WHERE company_id=$1").bind(c).fetch_one(&pool).await.unwrap();
    assert_eq!(balances,0);assert_eq!(movements,0);
}

#[sqlx::test(migrations="./migrations")]
async fn service_product_and_closed_period_reject_inventory_movement(pool:PgPool){
    let (c,w,p)=inventory_fixture(&pool,false).await;
    assert!(matches!(apply_with_actor(&pool,command(c,w,p,StockDirection::In,1000,1000,"service")).await,
        Err(InventoryError::NotInventoryProduct)));
    sqlx::query("UPDATE fiscal_periods SET closed=true WHERE company_id=$1").bind(c).execute(&pool).await.unwrap();
    let tracked=Uuid::new_v4();
    sqlx::query("INSERT INTO products(company_id,id,name,track_inventory) VALUES ($1,$2,'Tracked',true)")
        .bind(c).bind(tracked).execute(&pool).await.unwrap();
    let result=apply_with_actor(&pool,command(c,w,tracked,StockDirection::In,1000,1000,"closed-period")).await;
    assert!(matches!(result,Err(InventoryError::Database(_))));
}
