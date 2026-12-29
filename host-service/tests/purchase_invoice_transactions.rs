mod common;
use factor_easypro_host::{invoice_math::InvoiceLineInput,purchase_invoice::{post_purchase_invoice,post_purchase_invoice_with_tax_policy,PurchaseInvoice,PurchaseLine,InvoiceError},tax::TaxPolicyError};
use chrono::NaiveDate;
use sqlx::PgPool;
use uuid::Uuid;

async fn fixture(pool:&PgPool)->PurchaseInvoice {
    let c=Uuid::new_v4();let s=Uuid::new_v4();let w=Uuid::new_v4();let good=Uuid::new_v4();let service=Uuid::new_v4();
    sqlx::query("INSERT INTO companies(id,name) VALUES ($1,'Test')").bind(c).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO fiscal_periods(company_id,id,name,starts_on,ends_on) VALUES ($1,$2,'FY','2026-01-01','2026-12-31')").bind(c).bind(Uuid::new_v4()).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO contacts(company_id,id,name,role) VALUES ($1,$2,'Supplier','supplier')").bind(c).bind(s).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO warehouses(company_id,id,name) VALUES ($1,$2,'Main')").bind(c).bind(w).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO products(company_id,id,name,track_inventory) VALUES ($1,$2,'Good',true),($1,$3,'Service',false)").bind(c).bind(good).bind(service).execute(pool).await.unwrap();
    for role in ["inventory","expense","input_vat","payable"] {
        let a=Uuid::new_v4();
        sqlx::query("INSERT INTO accounts(company_id,id,code,name) VALUES ($1,$2,$3,$3)").bind(c).bind(a).bind(role).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO purchase_account_mappings(company_id,role,account_id) VALUES ($1,$2,$3)").bind(c).bind(role).bind(a).execute(pool).await.unwrap();
    }
    PurchaseInvoice{company:c,id:Uuid::new_v4(),supplier:s,warehouse:w,date:NaiveDate::from_ymd_opt(2026,12,26).unwrap(),discount_rial:10000,vat_bps:1000,
        lines:vec![PurchaseLine{product_id:good,amounts:InvoiceLineInput{quantity_milli:2000,unit_price_rial:40000,discount_rial:0}},
                   PurchaseLine{product_id:service,amounts:InvoiceLineInput{quantity_milli:1000,unit_price_rial:20000,discount_rial:0}}]}
}


async fn post_invoice(
    pool: &PgPool,
    invoice: &PurchaseInvoice,
) -> Result<factor_easypro_host::purchase_invoice::PurchaseResult, InvoiceError> {
    let (actor, _) = common::actor_for_company(
        pool, invoice.company, "owner", "purchases.post",
    ).await;
    post_purchase_invoice(pool, &actor, invoice).await
}

async fn post_invoice_with_policy(
    pool: &PgPool,
    invoice: &PurchaseInvoice,
    tax_codes: &[String],
) -> Result<factor_easypro_host::purchase_invoice::PurchaseResult, InvoiceError> {
    let (actor, _) = common::actor_for_company(
        pool, invoice.company, "owner", "purchases.post",
    ).await;
    post_purchase_invoice_with_tax_policy(pool, &actor, invoice, tax_codes).await
}

#[sqlx::test(migrations="./migrations")]
async fn goods_services_discount_vat_and_replay_reconcile(pool:PgPool){
    let p=fixture(&pool).await;
    let (a,b)=tokio::join!(post_invoice(&pool,&p),post_invoice(&pool,&p));
    let r=a.unwrap();assert_eq!(r,b.unwrap());assert_eq!(r.total_rial,99000);assert_eq!(r.number,1);
    let balances:(i64,i64)=sqlx::query_as("SELECT quantity_milli,value_rial FROM inventory_balances WHERE company_id=$1").bind(p.company).fetch_one(&pool).await.unwrap();
    assert_eq!(balances,(2000,72000));
    let rows:Vec<(String,i64,i64)>=sqlx::query_as("SELECT m.role,l.debit_rial,l.credit_rial FROM journal_lines l JOIN purchase_account_mappings m ON m.company_id=l.company_id AND m.account_id=l.account_id WHERE l.company_id=$1 ORDER BY m.role").bind(p.company).fetch_all(&pool).await.unwrap();
    assert_eq!(rows,vec![("expense".into(),18000,0),("input_vat".into(),9000,0),("inventory".into(),72000,0),("payable".into(),0,99000)]);
    let n:i64=sqlx::query_scalar("SELECT count(*) FROM purchase_invoice_lines WHERE company_id=$1").bind(p.company).fetch_one(&pool).await.unwrap();assert_eq!(n,2);
    let mut changed=p.clone();changed.discount_rial=0;
    assert!(matches!(post_invoice(&pool,&changed).await,Err(InvoiceError::Conflict)));
    assert!(sqlx::query("UPDATE purchase_invoice_lines SET net_rial=0 WHERE company_id=$1").bind(p.company).execute(&pool).await.is_err());
}

#[sqlx::test(migrations="./migrations")]
async fn late_line_failure_rolls_back_invoice_stock_journal_and_sequences(pool:PgPool){
    let p=fixture(&pool).await;
    sqlx::query("CREATE FUNCTION fail_multi_line() RETURNS trigger AS $$ BEGIN RAISE EXCEPTION 'synthetic failure'; END; $$ LANGUAGE plpgsql").execute(&pool).await.unwrap();
    sqlx::query("CREATE TRIGGER fail_multi_line BEFORE INSERT ON purchase_invoice_lines FOR EACH ROW EXECUTE FUNCTION fail_multi_line()").execute(&pool).await.unwrap();
    assert!(post_invoice(&pool,&p).await.is_err());
    for table in ["purchase_invoices","purchase_invoice_lines","purchase_invoice_commands","purchase_invoice_sequences","journal_entries","journal_lines","stock_movements","inventory_balances","party_ledger_entries"] {
        let n:i64=sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE company_id=$1")).bind(p.company).fetch_one(&pool).await.unwrap();assert_eq!(n,0,"{table}");
    }
    sqlx::query("DROP TRIGGER fail_multi_line ON purchase_invoice_lines").execute(&pool).await.unwrap();
    assert_eq!(post_invoice(&pool,&p).await.unwrap().number,1);
}

#[sqlx::test(migrations="./migrations")]
async fn balanced_but_wrong_journal_amount_rejects_purchase(pool:PgPool){
    let p=fixture(&pool).await;
    // Fault injection: both sides remain balanced, but no longer match the purchase.
    sqlx::query("CREATE FUNCTION double_purchase_journal_amount() RETURNS trigger AS $$ BEGIN NEW.debit_rial := NEW.debit_rial * 2; NEW.credit_rial := NEW.credit_rial * 2; RETURN NEW; END; $$ LANGUAGE plpgsql").execute(&pool).await.unwrap();
    sqlx::query("CREATE TRIGGER double_purchase_journal_amount BEFORE INSERT ON journal_lines FOR EACH ROW EXECUTE FUNCTION double_purchase_journal_amount()").execute(&pool).await.unwrap();
    let result=post_invoice(&pool,&p).await;
    assert!(matches!(&result,Err(InvoiceError::Database(e)) if e.as_database_error().and_then(|d| d.code()).as_deref()==Some("23514")), "expected invoice reconciliation rejection, got {result:?}");
    for table in ["purchase_invoices","purchase_invoice_lines","purchase_invoice_commands","purchase_invoice_sequences","journal_entries","journal_lines","stock_movements","inventory_balances"] {
        let n:i64=sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE company_id=$1")).bind(p.company).fetch_one(&pool).await.unwrap();
        assert_eq!(n,0,"{table}");
    }
    sqlx::query("DROP TRIGGER double_purchase_journal_amount ON journal_lines").execute(&pool).await.unwrap();
    let posted=post_invoice(&pool,&p).await.unwrap();
    assert_eq!(posted.number,1);
    assert_eq!(posted.total_rial,99000);
}

#[sqlx::test(migrations="./migrations")]
async fn balanced_purchase_with_swapped_inventory_and_expense_accounts_is_rejected(pool: PgPool) {
    let p = fixture(&pool).await;
    // Keep every monetary total balanced; corrupt only the account destination.
    sqlx::query("CREATE FUNCTION swap_purchase_debit_accounts() RETURNS trigger AS $$ DECLARE inv UUID; exp UUID; BEGIN SELECT account_id INTO inv FROM purchase_account_mappings WHERE company_id=NEW.company_id AND role='inventory'; SELECT account_id INTO exp FROM purchase_account_mappings WHERE company_id=NEW.company_id AND role='expense'; IF NEW.account_id=inv THEN NEW.account_id:=exp; ELSIF NEW.account_id=exp THEN NEW.account_id:=inv; END IF; RETURN NEW; END; $$ LANGUAGE plpgsql").execute(&pool).await.unwrap();
    sqlx::query("CREATE TRIGGER swap_purchase_debit_accounts BEFORE INSERT ON journal_lines FOR EACH ROW EXECUTE FUNCTION swap_purchase_debit_accounts()").execute(&pool).await.unwrap();
    let result=post_invoice(&pool,&p).await;
    assert!(matches!(&result,Err(InvoiceError::Database(e)) if e.as_database_error().and_then(|d| d.code()).as_deref()==Some("23514")), "expected account role reconciliation rejection, got {result:?}");
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM journal_entries WHERE company_id=$1").bind(p.company).fetch_one(&pool).await.unwrap();
    assert_eq!(count,0);
    sqlx::query("DROP TRIGGER swap_purchase_debit_accounts ON journal_lines").execute(&pool).await.unwrap();
    assert_eq!(post_invoice(&pool,&p).await.unwrap().number,1);
}

#[sqlx::test(migrations="./migrations")]
async fn purchase_with_reconciled_stock_but_wrong_invoice_quantity_is_rejected(pool: PgPool) {
    let p=fixture(&pool).await;
    // Corrupt BOTH the movement and its projection: the generic inventory
    // reconciliation still passes, but the physical quantity differs from the invoice.
    sqlx::query("CREATE FUNCTION double_receipt_quantity() RETURNS trigger AS $$ BEGIN NEW.quantity_milli:=NEW.quantity_milli*2; RETURN NEW; END; $$ LANGUAGE plpgsql").execute(&pool).await.unwrap();
    sqlx::query("CREATE TRIGGER double_receipt_quantity BEFORE INSERT ON stock_movements FOR EACH ROW EXECUTE FUNCTION double_receipt_quantity()").execute(&pool).await.unwrap();
    sqlx::query("CREATE TRIGGER double_balance_quantity BEFORE UPDATE ON inventory_balances FOR EACH ROW EXECUTE FUNCTION double_receipt_quantity()").execute(&pool).await.unwrap();
    let result=post_invoice(&pool,&p).await;
    assert!(matches!(&result,Err(InvoiceError::Database(e)) if e.as_database_error().and_then(|d| d.code()).as_deref()==Some("23514")), "expected invoice stock reconciliation rejection, got {result:?}");
    for table in ["purchase_invoices","purchase_invoice_lines","purchase_invoice_commands","purchase_invoice_sequences","journal_entries","journal_lines","stock_movements","inventory_balances"] {
        let n:i64=sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE company_id=$1")).bind(p.company).fetch_one(&pool).await.unwrap();
        assert_eq!(n,0,"{table}");
    }
    sqlx::query("DROP TRIGGER double_receipt_quantity ON stock_movements").execute(&pool).await.unwrap();
    sqlx::query("DROP TRIGGER double_balance_quantity ON inventory_balances").execute(&pool).await.unwrap();
    assert_eq!(post_invoice(&pool,&p).await.unwrap().number,1);
}

#[sqlx::test(migrations="./migrations")]
async fn cannot_append_movement_to_sealed_purchase(pool: PgPool) {
    let p=fixture(&pool).await;
    post_invoice(&pool,&p).await.unwrap();
    let mut tx=pool.begin().await.unwrap();
    sqlx::query("UPDATE inventory_balances SET quantity_milli=quantity_milli+1000, value_rial=value_rial+100, version=version+1 WHERE company_id=$1 AND warehouse_id=$2 AND product_id=$3").bind(p.company).bind(p.warehouse).bind(p.lines[0].product_id).execute(&mut *tx).await.unwrap();
    let insert=sqlx::query("INSERT INTO stock_movements(company_id,id,warehouse_id,product_id,direction,quantity_milli,cost_rial,reference_type,reference_id,business_date,note,actor_user_id) VALUES($1,$2,$3,$4,'in',1000,100,'purchase_invoice',$5,$6,'line 1',(SELECT actor_user_id FROM purchase_invoices WHERE company_id=$1 AND id=$5::text::uuid))").bind(p.company).bind(Uuid::new_v4()).bind(p.warehouse).bind(p.lines[0].product_id).bind(p.id.to_string()).bind(p.date).execute(&mut *tx).await;
    let err=match insert {
        Err(err)=>{tx.rollback().await.unwrap();err},
        Ok(_)=>tx.commit().await.expect_err("sealed purchase accepted extra movement"),
    };
    assert!(matches!(err.as_database_error().and_then(|d|d.code()).as_deref(),Some("23514")|Some("55000")));
    let qty:i64=sqlx::query_scalar("SELECT quantity_milli FROM inventory_balances WHERE company_id=$1 AND warehouse_id=$2 AND product_id=$3").bind(p.company).bind(p.warehouse).bind(p.lines[0].product_id).fetch_one(&pool).await.unwrap();
    assert_eq!(qty,2000);
}

#[sqlx::test(migrations="./migrations")]
async fn legacy_purchase_tax_mode_is_explicit_and_does_not_infer_line_rules(pool:PgPool) {
    let p=fixture(&pool).await;
    post_invoice(&pool,&p).await.unwrap();
    let mode:String=sqlx::query_scalar("SELECT tax_policy_mode FROM purchase_invoices WHERE company_id=$1 AND id=$2")
        .bind(p.company).bind(p.id).fetch_one(&pool).await.unwrap();
    assert_eq!(mode,"legacy_uniform");
    let (header_rate, snapshots):(Option<i32>,i64)=sqlx::query_as(
        "SELECT i.vat_bps,(SELECT count(*) FROM purchase_invoice_lines l WHERE l.company_id=i.company_id AND l.invoice_id=i.id AND l.tax_rule_id IS NOT NULL) FROM purchase_invoices i WHERE i.company_id=$1 AND i.id=$2"
    ).bind(p.company).bind(p.id).fetch_one(&pool).await.unwrap();
    assert_eq!(header_rate,Some(1000));
    assert_eq!(snapshots,0);
}


struct TaxRuleSeed<'a> {
    code: &'a str,
    version: i32,
    effective_from: &'a str,
    effective_to: &'a str,
    rate_bps: i32,
    classification: &'a str,
}

async fn add_tax_rule(pool: &PgPool, company: Uuid, seed: TaxRuleSeed<'_>) -> Uuid {
    let id = Uuid::new_v4();
    let from = NaiveDate::parse_from_str(seed.effective_from, "%Y-%m-%d").unwrap();
    let to = NaiveDate::parse_from_str(seed.effective_to, "%Y-%m-%d").unwrap();
    sqlx::query(
        "INSERT INTO tax_rules(company_id,id,code,version,effective_from,effective_to,rate_bps,classification,legal_reference)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,'Synthetic integration-test policy; not a legal rate')"
    )
    .bind(company).bind(id).bind(seed.code).bind(seed.version).bind(from).bind(to).bind(seed.rate_bps).bind(seed.classification)
    .execute(pool).await.unwrap();
    id
}

#[sqlx::test(migrations="./migrations")]
async fn effective_dated_purchase_resolves_per_line_snapshots_and_replays(pool: PgPool) {
    let mut p = fixture(&pool).await;
    // The legacy header rate is deliberately irrelevant in effective-dated mode.
    p.vat_bps = 0;
    let old_standard = add_tax_rule(&pool, p.company, TaxRuleSeed { code: "STANDARD", version: 1, effective_from: "2026-01-01", effective_to: "2026-07-01", rate_bps: 900, classification: "taxable" }).await;
    let current_standard = add_tax_rule(&pool, p.company, TaxRuleSeed { code: "STANDARD", version: 2, effective_from: "2026-07-01", effective_to: "2027-01-01", rate_bps: 1000, classification: "taxable" }).await;
    let exempt = add_tax_rule(&pool, p.company, TaxRuleSeed { code: "EXEMPT", version: 1, effective_from: "2026-01-01", effective_to: "2027-01-01", rate_bps: 0, classification: "exempt" }).await;
    assert_ne!(old_standard, current_standard);

    let policy_codes = vec!["STANDARD".to_string(), "EXEMPT".to_string()];
    let posted = post_invoice_with_policy(&pool,&p, &policy_codes).await.unwrap();
    assert_eq!(posted.total_rial, 97_200);
    assert_eq!(posted.number, 1);
    assert_eq!(post_invoice_with_policy(&pool,&p, &policy_codes).await.unwrap(), posted);

    let (header_rate, mode, vat_rial): (Option<i32>, String, i64) = sqlx::query_as(
        "SELECT vat_bps,tax_policy_mode,vat_rial FROM purchase_invoices WHERE company_id=$1 AND id=$2"
    ).bind(p.company).bind(p.id).fetch_one(&pool).await.unwrap();
    assert_eq!(header_rate, None);
    assert_eq!(mode, "effective_dated");
    assert_eq!(vat_rial, 7_200);

    let snapshots: Vec<(i32, String, i32, i32, i64, i64, Uuid)> = sqlx::query_as(
        "SELECT position,tax_code_snapshot,tax_rule_version_snapshot,tax_rate_bps_snapshot,tax_base_rial,tax_rial,tax_rule_id
         FROM purchase_invoice_lines WHERE company_id=$1 AND invoice_id=$2 ORDER BY position"
    ).bind(p.company).bind(p.id).fetch_all(&pool).await.unwrap();
    assert_eq!(snapshots, vec![
        (1, "STANDARD".into(), 2, 1000, 72_000, 7_200, current_standard),
        (2, "EXEMPT".into(), 1, 0, 18_000, 0, exempt),
    ]);

    let journal: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT m.role,l.debit_rial,l.credit_rial
         FROM journal_lines l
         JOIN purchase_account_mappings m ON m.company_id=l.company_id AND m.account_id=l.account_id
         WHERE l.company_id=$1 ORDER BY m.role"
    ).bind(p.company).fetch_all(&pool).await.unwrap();
    assert_eq!(journal, vec![
        ("expense".into(), 18_000, 0),
        ("input_vat".into(), 7_200, 0),
        ("inventory".into(), 72_000, 0),
        ("payable".into(), 0, 97_200),
    ]);

    // A changed tax-code vector cannot replay the same invoice identity.
    let reordered_codes = vec!["EXEMPT".to_string(), "STANDARD".to_string()];
    assert!(matches!(
        post_invoice_with_policy(&pool,&p, &reordered_codes).await,
        Err(InvoiceError::Conflict)
    ));
    let changed_codes = vec!["EXEMPT".to_string(), "EXEMPT".to_string()];
    assert!(matches!(
        post_invoice_with_policy(&pool,&p, &changed_codes).await,
        Err(InvoiceError::Conflict)
    ));

    // Posted source snapshots and their source rules remain immutable.
    assert!(sqlx::query("UPDATE purchase_invoice_lines SET tax_rial=0 WHERE company_id=$1 AND invoice_id=$2")
        .bind(p.company).bind(p.id).execute(&pool).await.is_err());
    let rule_mutation = sqlx::query("UPDATE tax_rules SET rate_bps=900 WHERE company_id=$1 AND id=$2")
        .bind(p.company).bind(current_standard).execute(&pool).await;
    assert!(rule_mutation.is_err());
}

#[sqlx::test(migrations="./migrations")]
async fn effective_dated_purchase_fails_closed_without_complete_tax_codes(pool: PgPool) {
    let p = fixture(&pool).await;
    // The first line resolves successfully; a missing rule on the later line
    // must still roll back the command reservation and every posting side effect.
    add_tax_rule(&pool, p.company, TaxRuleSeed {
        code: "STANDARD",
        version: 1,
        effective_from: "2026-01-01",
        effective_to: "2027-01-01",
        rate_bps: 1000,
        classification: "taxable",
    }).await;
    let missing = vec!["STANDARD".to_string(), "UNCONFIGURED".to_string()];
    assert!(matches!(
        post_invoice_with_policy(&pool,&p, &missing).await,
        Err(InvoiceError::TaxPolicy(TaxPolicyError::Missing))
    ));

    let incomplete = vec!["STANDARD".to_string()];
    assert!(matches!(
        post_invoice_with_policy(&pool,&p, &incomplete).await,
        Err(InvoiceError::TaxCodeCount)
    ));

    for table in [
        "purchase_invoices",
        "purchase_invoice_lines",
        "purchase_invoice_commands",
        "purchase_invoice_sequences",
        "journal_entries",
        "journal_lines",
        "stock_movements",
        "inventory_balances",
    ] {
        let count: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE company_id=$1"))
            .bind(p.company).fetch_one(&pool).await.unwrap();
        assert_eq!(count, 0, "{table} must remain untouched after tax-policy rejection");
    }
}


#[sqlx::test(migrations="./migrations")]
async fn exempt_and_zero_rated_lines_keep_distinct_immutable_classifications(pool: PgPool) {
    let p = fixture(&pool).await;
    add_tax_rule(&pool, p.company, TaxRuleSeed {
        code: "EXEMPT",
        version: 1,
        effective_from: "2026-01-01",
        effective_to: "2027-01-01",
        rate_bps: 0,
        classification: "exempt",
    }).await;
    add_tax_rule(&pool, p.company, TaxRuleSeed {
        code: "ZERO",
        version: 1,
        effective_from: "2026-01-01",
        effective_to: "2027-01-01",
        rate_bps: 0,
        classification: "zero_rated",
    }).await;

    let codes = vec!["EXEMPT".to_string(), "ZERO".to_string()];
    let posted = post_invoice_with_policy(&pool,&p, &codes).await.unwrap();
    assert_eq!(posted.total_rial, 90_000);

    let snapshots: Vec<(String, i32, i64, i64)> = sqlx::query_as(
        "SELECT tax_classification_snapshot,tax_rate_bps_snapshot,tax_base_rial,tax_rial
         FROM purchase_invoice_lines WHERE company_id=$1 AND invoice_id=$2 ORDER BY position"
    ).bind(p.company).bind(p.id).fetch_all(&pool).await.unwrap();
    assert_eq!(snapshots, vec![
        ("exempt".into(), 0, 72_000, 0),
        ("zero_rated".into(), 0, 18_000, 0),
    ]);
}


#[sqlx::test(migrations="./migrations")]
async fn legacy_invalid_replay_keeps_validation_before_idempotency_conflict(pool: PgPool) {
    let p = fixture(&pool).await;
    post_invoice(&pool,&p).await.unwrap();

    let mut invalid_replay = p.clone();
    invalid_replay.discount_rial = 100_001; // Exceeds the 100,000 IRR pre-document-discount subtotal.
    assert!(matches!(
        post_invoice(&pool,&invalid_replay).await,
        Err(InvoiceError::Amount(_))
    ));

    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM purchase_invoices WHERE company_id=$1 AND id=$2"
    ).bind(p.company).bind(p.id).fetch_one(&pool).await.unwrap();
    assert_eq!(count, 1);
}

#[sqlx::test(migrations="./migrations")]
async fn effective_dated_purchase_rejects_more_than_250_lines_before_rule_queries(pool: PgPool) {
    let mut p = fixture(&pool).await;
    p.lines = vec![p.lines[0].clone(); 251];
    let codes = vec!["UNCONFIGURED".to_string(); 251];

    assert!(matches!(
        post_invoice_with_policy(&pool,&p, &codes).await,
        Err(InvoiceError::Amount(_))
    ));

    let reservations: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM purchase_invoice_commands WHERE company_id=$1 AND id=$2"
    ).bind(p.company).bind(p.id).fetch_one(&pool).await.unwrap();
    assert_eq!(reservations, 0, "oversized commands must be rejected before reservation");
}


#[sqlx::test(migrations="./migrations")]
async fn purchase_invoice_posts_exact_supplier_subledger_credit_and_immutable_balance(pool:PgPool){
    let p=fixture(&pool).await;
    let posted=post_invoice(&pool,&p).await.unwrap();

    let (contact,role,journal,debit,credit):(Uuid,String,Uuid,i64,i64)=sqlx::query_as(
        "SELECT contact_id,party_role,journal_entry_id,debit_rial,credit_rial
         FROM party_ledger_entries
         WHERE company_id=$1 AND source_type='purchase_invoice' AND source_id=$2"
    ).bind(p.company).bind(p.id).fetch_one(&pool).await.unwrap();
    assert_eq!(contact,p.supplier);
    assert_eq!(role,"supplier");
    assert_eq!(journal,posted.journal_id);
    assert_eq!((debit,credit),(0,posted.total_rial));

    let balance:i64=sqlx::query_scalar(
        "SELECT balance_rial::bigint FROM party_ledger_balances
         WHERE company_id=$1 AND contact_id=$2 AND party_role='supplier'"
    ).bind(p.company).bind(p.supplier).fetch_one(&pool).await.unwrap();
    assert_eq!(balance,posted.total_rial);

    let mutation=sqlx::query(
        "UPDATE party_ledger_entries SET credit_rial=credit_rial+1
         WHERE company_id=$1 AND source_type='purchase_invoice' AND source_id=$2"
    ).bind(p.company).bind(p.id).execute(&pool).await;
    assert!(mutation.is_err(),"posted supplier ledger must be append-only");
}
