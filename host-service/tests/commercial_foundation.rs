mod common;
use sqlx::PgPool;
use uuid::Uuid;

async fn company(pool: &PgPool) -> Uuid {
    let id=Uuid::new_v4();
    sqlx::query("INSERT INTO companies(id,name) VALUES ($1,'Commercial test')")
        .bind(id).execute(pool).await.unwrap();
    id
}

#[sqlx::test(migrations = "./migrations")]
async fn commercial_master_data_enforces_company_scoped_references(pool: PgPool) {
    let a=company(&pool).await;
    let b=company(&pool).await;
    let unit=Uuid::new_v4();
    let category=Uuid::new_v4();
    sqlx::query("INSERT INTO units(company_id,id,name,symbol) VALUES ($1,$2,'عدد','عدد')")
        .bind(a).bind(unit).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO product_categories(company_id,id,name) VALUES ($1,$2,'کالای اصلی')")
        .bind(a).bind(category).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO products(company_id,id,code,name,category_id,unit_id) VALUES ($1,$2,'P-01','کالای آزمایشی',$3,$4)")
        .bind(a).bind(Uuid::new_v4()).bind(category).bind(unit).execute(&pool).await.unwrap();
    assert!(sqlx::query("INSERT INTO products(company_id,id,code,name,unit_id) VALUES ($1,$2,'P-02','کالای خارج از شرکت',$3)")
        .bind(b).bind(Uuid::new_v4()).bind(unit).execute(&pool).await.is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn one_default_warehouse_and_unique_nonempty_product_identifiers(pool: PgPool) {
    let c=company(&pool).await;
    sqlx::query("INSERT INTO warehouses(company_id,id,name,is_default) VALUES ($1,$2,'انبار اصلی',true)")
        .bind(c).bind(Uuid::new_v4()).execute(&pool).await.unwrap();
    assert!(sqlx::query("INSERT INTO warehouses(company_id,id,name,is_default) VALUES ($1,$2,'انبار دوم',true)")
        .bind(c).bind(Uuid::new_v4()).execute(&pool).await.is_err());
    let p=Uuid::new_v4();
    sqlx::query("INSERT INTO products(company_id,id,code,barcode,name) VALUES ($1,$2,'SKU-1','BC-1','کالا')")
        .bind(c).bind(p).execute(&pool).await.unwrap();
    assert!(sqlx::query("INSERT INTO products(company_id,id,code,barcode,name) VALUES ($1,$2,'SKU-1','BC-2','کالای تکراری')")
        .bind(c).bind(Uuid::new_v4()).execute(&pool).await.is_err());
    assert!(sqlx::query("INSERT INTO products(company_id,id,code,barcode,name) VALUES ($1,$2,'SKU-2','BC-1','بارکد تکراری')")
        .bind(c).bind(Uuid::new_v4()).execute(&pool).await.is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn stock_movements_are_append_only_and_services_cannot_move_stock(pool: PgPool) {
    let c=company(&pool).await;
    let (actor, _) = common::actor_for_company(&pool,c,"owner","inventory.move").await;
    sqlx::query("INSERT INTO fiscal_periods(company_id,id,name,starts_on,ends_on) VALUES ($1,$2,'FY','2026-01-01','2026-12-31')")
        .bind(c).bind(Uuid::new_v4()).execute(&pool).await.unwrap();
    let warehouse=Uuid::new_v4();
    let good=Uuid::new_v4();
    let service=Uuid::new_v4();
    sqlx::query("INSERT INTO warehouses(company_id,id,name,is_default) VALUES ($1,$2,'انبار',true)")
        .bind(c).bind(warehouse).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO products(company_id,id,name,track_inventory) VALUES ($1,$2,'کالای انباری',true),($1,$3,'خدمت',false)")
        .bind(c).bind(good).bind(service).execute(&pool).await.unwrap();
    let movement=Uuid::new_v4();
    let mut tx=pool.begin().await.unwrap();
    sqlx::query("INSERT INTO inventory_balances(company_id,warehouse_id,product_id,quantity_milli,value_rial) VALUES ($1,$2,$3,1500,30000)")
        .bind(c).bind(warehouse).bind(good).execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO stock_movements(company_id,id,warehouse_id,product_id,direction,quantity_milli,cost_rial,reference_type,reference_id,business_date,actor_user_id) VALUES ($1,$2,$3,$4,'in',1500,30000,'opening_balance','legacy-1','2026-12-26',$5)")
        .bind(c).bind(movement).bind(warehouse).bind(good).bind(actor.user_id()).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    assert!(sqlx::query("UPDATE stock_movements SET cost_rial=1 WHERE company_id=$1 AND id=$2")
        .bind(c).bind(movement).execute(&pool).await.is_err());
    assert!(sqlx::query("DELETE FROM stock_movements WHERE company_id=$1 AND id=$2")
        .bind(c).bind(movement).execute(&pool).await.is_err());
    assert!(sqlx::query("INSERT INTO stock_movements(company_id,id,warehouse_id,product_id,direction,quantity_milli,cost_rial,reference_type,reference_id,business_date,actor_user_id) VALUES ($1,$2,$3,$4,'out',1000,1,'manual','service-stock','2026-12-26',$5)")
        .bind(c).bind(Uuid::new_v4()).bind(warehouse).bind(service).bind(actor.user_id()).execute(&pool).await.is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn product_inventory_classification_is_immutable_after_first_movement(pool: PgPool) {
    let c=company(&pool).await;
    let (actor, _) = common::actor_for_company(&pool,c,"owner","inventory.move").await;
    sqlx::query("INSERT INTO fiscal_periods(company_id,id,name,starts_on,ends_on) VALUES ($1,$2,'FY','2026-01-01','2026-12-31')")
        .bind(c).bind(Uuid::new_v4()).execute(&pool).await.unwrap();
    let warehouse=Uuid::new_v4();
    let product=Uuid::new_v4();
    sqlx::query("INSERT INTO warehouses(company_id,id,name,is_default) VALUES ($1,$2,'انبار',true)")
        .bind(c).bind(warehouse).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO products(company_id,id,name,track_inventory) VALUES ($1,$2,'کالا',true)")
        .bind(c).bind(product).execute(&pool).await.unwrap();
    let mut tx=pool.begin().await.unwrap();
    sqlx::query("INSERT INTO inventory_balances(company_id,warehouse_id,product_id,quantity_milli,value_rial) VALUES ($1,$2,$3,1000,10000)")
        .bind(c).bind(warehouse).bind(product).execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO stock_movements(company_id,id,warehouse_id,product_id,direction,quantity_milli,cost_rial,reference_type,reference_id,business_date,actor_user_id) VALUES ($1,$2,$3,$4,'in',1000,10000,'opening_balance','legacy-2','2026-12-26',$5)")
        .bind(c).bind(Uuid::new_v4()).bind(warehouse).bind(product).bind(actor.user_id()).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    assert!(sqlx::query("UPDATE products SET track_inventory=false WHERE company_id=$1 AND id=$2")
        .bind(c).bind(product).execute(&pool).await.is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn product_category_cycles_are_rejected(pool: PgPool) {
    let c=company(&pool).await;
    let first=Uuid::new_v4();
    let second=Uuid::new_v4();
    sqlx::query("INSERT INTO product_categories(company_id,id,name) VALUES ($1,$2,'اول')")
        .bind(c).bind(first).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO product_categories(company_id,id,parent_id,name) VALUES ($1,$2,$3,'دوم')")
        .bind(c).bind(second).bind(first).execute(&pool).await.unwrap();
    assert!(sqlx::query("UPDATE product_categories SET parent_id=$3 WHERE company_id=$1 AND id=$2")
        .bind(c).bind(first).bind(second).execute(&pool).await.is_err());
}
