
use sqlx::PgPool;
use uuid::Uuid;

async fn company(pool: &PgPool) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO companies(id,name) VALUES ($1,'Synthetic')")
        .bind(id).execute(pool).await.unwrap();
    id
}

#[sqlx::test(migrations = "./migrations")]
async fn periods_reject_overlap_and_reopening(pool: PgPool) {
    let c = company(&pool).await;
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO fiscal_periods(company_id,id,name,starts_on,ends_on) VALUES ($1,$2,'A','2025-03-21','2026-03-20')")
        .bind(c).bind(id).execute(&pool).await.unwrap();
    let overlap = sqlx::query("INSERT INTO fiscal_periods(company_id,id,name,starts_on,ends_on) VALUES ($1,$2,'B','2026-03-20','2027-03-20')")
        .bind(c).bind(Uuid::new_v4()).execute(&pool).await;
    assert!(overlap.is_err());
    sqlx::query("UPDATE fiscal_periods SET closed=true WHERE company_id=$1 AND id=$2")
        .bind(c).bind(id).execute(&pool).await.unwrap();
    assert!(sqlx::query("UPDATE fiscal_periods SET closed=false WHERE company_id=$1 AND id=$2")
        .bind(c).bind(id).execute(&pool).await.is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn hierarchy_requires_group_parent_and_company_scope(pool: PgPool) {
    let c = company(&pool).await;
    let other = company(&pool).await;
    let parent = Uuid::new_v4();
    sqlx::query("INSERT INTO accounts(company_id,id,code,name,postable) VALUES ($1,$2,'1','Group',false)")
        .bind(c).bind(parent).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO accounts(company_id,id,code,name,parent_id,account_level) VALUES ($1,$2,'11','Leaf',$3,2)")
        .bind(c).bind(Uuid::new_v4()).bind(parent).execute(&pool).await.unwrap();
    assert!(sqlx::query("INSERT INTO accounts(company_id,id,code,name,parent_id,account_level) VALUES ($1,$2,'11','Foreign',$3,2)")
        .bind(other).bind(Uuid::new_v4()).bind(parent).execute(&pool).await.is_err());
    assert!(sqlx::query("UPDATE accounts SET postable=true WHERE company_id=$1 AND id=$2")
        .bind(c).bind(parent).execute(&pool).await.is_err());
}
