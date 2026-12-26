use chrono::NaiveDate;
use factor_easypro_host::tax::{resolve_tax_rule, TaxPolicyError};
use sqlx::{PgPool, postgres::PgQueryResult};
use uuid::Uuid;

fn date(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}
async fn company(pool: &PgPool) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO companies(id,name) VALUES($1,'Synthetic tax company')")
        .bind(id).execute(pool).await.unwrap();
    id
}
async fn rule(pool: &PgPool, c: Uuid, code: &str, version: i32, window: (&str,&str), rate: i32, kind: &str) -> Result<PgQueryResult, sqlx::Error> {
    sqlx::query("INSERT INTO tax_rules(company_id,id,code,version,effective_from,effective_to,rate_bps,classification,legal_reference)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,'Synthetic test policy; not a legal rate')")
        .bind(c).bind(Uuid::new_v4()).bind(code).bind(version).bind(date(window.0)).bind(date(window.1))
        .bind(rate).bind(kind).execute(pool).await
}

#[sqlx::test(migrations="./migrations")]
async fn resolve_by_business_date_and_company_without_fallback(pool: PgPool) {
    let a=company(&pool).await; let b=company(&pool).await;
    rule(&pool,a,"STANDARD",1,("2026-01-01","2026-07-01"),900,"taxable").await.unwrap();
    rule(&pool,a,"STANDARD",2,("2026-07-01","2027-01-01"),1000,"taxable").await.unwrap();
    rule(&pool,b,"STANDARD",1,("2026-01-01","2027-01-01"),500,"taxable").await.unwrap();
    rule(&pool,a,"EXEMPT",1,("2026-01-01","2027-01-01"),0,"exempt").await.unwrap();
    let mut tx=pool.begin().await.unwrap();
    let old=resolve_tax_rule(&mut tx,a,"STANDARD",date("2026-06-30")).await.unwrap();
    let new=resolve_tax_rule(&mut tx,a,"STANDARD",date("2026-07-01")).await.unwrap();
    assert_eq!((old.version,old.rate_bps),(1,900));
    assert_eq!((new.version,new.rate_bps),(2,1000));
    assert_eq!(resolve_tax_rule(&mut tx,b,"STANDARD",date("2026-07-01")).await.unwrap().rate_bps,500);
    assert_eq!(resolve_tax_rule(&mut tx,a,"EXEMPT",date("2026-07-01")).await.unwrap().classification,"exempt");
    assert!(matches!(resolve_tax_rule(&mut tx,a,"STANDARD",date("2027-01-01")).await,Err(TaxPolicyError::Missing)));
    assert!(matches!(resolve_tax_rule(&mut tx,b,"EXEMPT",date("2026-07-01")).await,Err(TaxPolicyError::Missing)));
    tx.commit().await.unwrap();
}

#[sqlx::test(migrations="./migrations")]
async fn overlapping_versions_rejected_even_when_concurrent(pool: PgPool) {
    let c=company(&pool).await;
    let (a,b)=tokio::join!(
        rule(&pool,c,"STANDARD",1,("2026-01-01","2026-08-01"),900,"taxable"),
        rule(&pool,c,"STANDARD",2,("2026-07-01","2027-01-01"),1000,"taxable")
    );
    assert_eq!(usize::from(a.is_ok())+usize::from(b.is_ok()),1,"only one overlapping rule may commit");
    let err=a.err().or_else(||b.err()).unwrap();
    assert!(matches!(err.as_database_error().and_then(|d|d.code()).as_deref(),Some("23514")|Some("23P01")));
    let n:i64=sqlx::query_scalar("SELECT count(*) FROM tax_rules WHERE company_id=$1").bind(c).fetch_one(&pool).await.unwrap();
    assert_eq!(n,1);
}

#[sqlx::test(migrations="./migrations")]
async fn historical_rules_cannot_be_rewritten_or_removed(pool: PgPool) {
    let c=company(&pool).await;
    rule(&pool,c,"STANDARD",1,("2026-01-01","2027-01-01"),900,"taxable").await.unwrap();
    for sql in ["UPDATE tax_rules SET rate_bps=1000 WHERE company_id=$1", "DELETE FROM tax_rules WHERE company_id=$1"] {
        let err=sqlx::query(sql).bind(c).execute(&pool).await.expect_err("historical tax policy mutation accepted");
        assert_eq!(err.as_database_error().and_then(|d|d.code()).as_deref(),Some("55000"));
    }
    let err=sqlx::query("TRUNCATE tax_rules").execute(&pool).await.expect_err("historical tax policy truncation accepted");
    assert!(matches!(err.as_database_error().and_then(|d|d.code()).as_deref(),Some("55000")|Some("0A000")));
    let retained:i64=sqlx::query_scalar("SELECT count(*) FROM tax_rules WHERE company_id=$1").bind(c).fetch_one(&pool).await.unwrap();
    assert_eq!(retained,1,"TRUNCATE rejection must leave historical tax rules intact");
    let mut tx=pool.begin().await.unwrap();
    assert_eq!(resolve_tax_rule(&mut tx,c,"STANDARD",date("2026-12-01")).await.unwrap().rate_bps,900);
    tx.commit().await.unwrap();
}

#[sqlx::test(migrations="./migrations")]
async fn invalid_windows_and_classifications_rejected(pool: PgPool) {
    let c=company(&pool).await;
    assert!(rule(&pool,c,"STANDARD",1,("2026-01-01","2026-01-01"),900,"taxable").await.is_err());
    assert!(rule(&pool,c,"STANDARD",1,("2026-01-01","2027-01-01"),0,"taxable").await.is_err());
    assert!(rule(&pool,c,"EXEMPT",1,("2026-01-01","2027-01-01"),1000,"exempt").await.is_err());
    assert!(rule(&pool,c,"STANDARD",1,("2026-01-01","2027-01-01"),10001,"taxable").await.is_err());
    rule(&pool,c,"ZERO",1,("2026-01-01","2027-01-01"),0,"zero_rated").await.unwrap();
}

#[sqlx::test(migrations="./migrations")]
async fn adjacent_effective_windows_are_allowed_but_overlap_is_not(pool: PgPool) {
    let c=company(&pool).await;
    rule(&pool,c,"VAT",1,("2026-01-01","2026-07-01"),900,"taxable").await.unwrap();
    rule(&pool,c,"VAT",2,("2026-07-01","2027-01-01"),1000,"taxable").await.unwrap();
    assert!(rule(&pool,c,"VAT",3,("2026-06-30","2027-02-01"),1200,"taxable").await.is_err());
    let n:i64=sqlx::query_scalar("SELECT count(*) FROM tax_rules WHERE company_id=$1 AND code='VAT'").bind(c).fetch_one(&pool).await.unwrap();
    assert_eq!(n,2);
}
