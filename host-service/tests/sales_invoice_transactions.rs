mod common;
use factor_easypro_host::{
    domain::DomainError,
    inventory::{apply_stock_movement,InventoryError,StockDirection,StockMovementCommand},
    invoice_math::InvoiceLineInput,
    sales_invoice::{post_sales_invoice_with_tax_policy,SalesError,SalesInvoice,SalesLine},
};
use chrono::NaiveDate;
use sqlx::PgPool;
use uuid::Uuid;

struct Fixture {
    invoice: SalesInvoice,
    goods: Uuid,
    customer: Uuid,
}


async fn post_sales_with_actor(
    pool: &PgPool,
    invoice: &SalesInvoice,
    tax_codes: &[String],
) -> Result<factor_easypro_host::sales_invoice::SalesResult, SalesError> {
    let (actor, _) = common::actor_for_company(
        pool, invoice.company, "owner", "sales.post",
    ).await;
    post_sales_invoice_with_tax_policy(pool, &actor, invoice, tax_codes).await
}

async fn fixture(pool:&PgPool, opening_quantity:i64)->Fixture {
    let company=Uuid::new_v4();
    let customer=Uuid::new_v4();
    let warehouse=Uuid::new_v4();
    let goods=Uuid::new_v4();
    let service=Uuid::new_v4();
    let date=NaiveDate::from_ymd_opt(2026,12,26).unwrap();

    sqlx::query("INSERT INTO companies(id,name) VALUES($1,'Sales test')")
        .bind(company).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO fiscal_periods(company_id,id,name,starts_on,ends_on)
         VALUES($1,$2,'FY 2026','2026-01-01','2026-12-31')"
    ).bind(company).bind(Uuid::new_v4()).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO contacts(company_id,id,name,role)
         VALUES($1,$2,'Customer A','customer')"
    ).bind(company).bind(customer).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO warehouses(company_id,id,name)
         VALUES($1,$2,'Main')"
    ).bind(company).bind(warehouse).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO products(company_id,id,name,track_inventory,active_for_sale)
         VALUES($1,$2,'Goods A',true,true),($1,$3,'Service A',false,true)"
    ).bind(company).bind(goods).bind(service).execute(pool).await.unwrap();

    for role in ["receivable","goods_revenue","service_revenue","output_vat","cogs","inventory"] {
        let account=Uuid::new_v4();
        sqlx::query("INSERT INTO accounts(company_id,id,code,name) VALUES($1,$2,$3,$3)")
            .bind(company).bind(account).bind(role).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO sales_account_mappings(company_id,role,account_id) VALUES($1,$2,$3)")
            .bind(company).bind(role).bind(account).execute(pool).await.unwrap();
    }

    sqlx::query(
        "INSERT INTO tax_rules(company_id,id,code,version,effective_from,effective_to,rate_bps,classification,legal_reference)
         VALUES
         ($1,$2,'STANDARD',1,'2026-01-01','2027-01-01',1000,'taxable','Synthetic test policy; not a legal rate'),
         ($1,$3,'EXEMPT',1,'2026-01-01','2027-01-01',0,'exempt','Synthetic test exemption; not legal advice')"
    ).bind(company).bind(Uuid::new_v4()).bind(Uuid::new_v4()).execute(pool).await.unwrap();

    let (stock_actor, _) = common::actor_for_company(pool,company,"owner","inventory.move").await;
    apply_stock_movement(pool,&stock_actor,StockMovementCommand {
        company_id:company,
        warehouse_id:warehouse,
        product_id:goods,
        direction:StockDirection::In,
        quantity_milli:opening_quantity,
        receipt_cost_rial:60_000,
        reference_type:"test_opening".into(),
        reference_id:Uuid::new_v4().to_string(),
        business_date:date,
        note:"synthetic opening stock".into(),
    }).await.unwrap();

    Fixture {
        invoice:SalesInvoice {
            company,
            id:Uuid::new_v4(),
            customer,
            warehouse,
            date,
            lines:vec![
                SalesLine {
                    product_id:goods,
                    amounts:InvoiceLineInput { quantity_milli:2_000,unit_price_rial:50_000,discount_rial:0 },
                },
                SalesLine {
                    product_id:service,
                    amounts:InvoiceLineInput { quantity_milli:1_000,unit_price_rial:30_000,discount_rial:0 },
                },
            ],
            discount_rial:13_000,
        },
        goods,
        customer,
    }
}

fn tax_codes()->Vec<String>{
    vec!["STANDARD".to_string(),"EXEMPT".to_string()]
}

#[sqlx::test(migrations="./migrations")]
async fn mixed_credit_sale_reconciles_tax_cogs_journal_and_customer_ledger(pool:PgPool){
    let f=fixture(&pool,5_000).await;
    let posted=post_sales_with_actor(&pool,&f.invoice,&tax_codes()).await.unwrap();
    assert_eq!(posted.total_rial,126_000);
    assert_eq!(posted.cogs_rial,24_000);
    assert_eq!(posted.number,1);
    assert_eq!(post_sales_with_actor(&pool,&f.invoice,&tax_codes()).await.unwrap(),posted);

    let (total,cogs,sealed):(i64,i64,bool)=sqlx::query_as(
        "SELECT total_rial,cogs_total_rial,sealed FROM sales_invoices WHERE company_id=$1 AND id=$2"
    ).bind(f.invoice.company).bind(f.invoice.id).fetch_one(&pool).await.unwrap();
    assert_eq!((total,cogs,sealed),(126_000,24_000,true));

    let lines:Vec<(i32,i64,i64,i64)>=sqlx::query_as(
        "SELECT position,net_rial,tax_rial,inventory_cost_rial
         FROM sales_invoice_lines WHERE company_id=$1 AND invoice_id=$2 ORDER BY position"
    ).bind(f.invoice.company).bind(f.invoice.id).fetch_all(&pool).await.unwrap();
    assert_eq!(lines,vec![(1,90_000,9_000,24_000),(2,27_000,0,0)]);

    let journal:Vec<(String,i64,i64)>=sqlx::query_as(
        "SELECT s.role,l.debit_rial,l.credit_rial
         FROM journal_lines l
         JOIN sales_invoice_account_snapshots s
           ON s.company_id=l.company_id AND s.invoice_id=$1 AND s.account_id=l.account_id
         WHERE l.company_id=$2 AND l.journal_entry_id=$3
         ORDER BY s.role"
    ).bind(f.invoice.id).bind(f.invoice.company).bind(posted.journal_id)
     .fetch_all(&pool).await.unwrap();
    assert_eq!(journal,vec![
        ("cogs".into(),24_000,0),
        ("goods_revenue".into(),0,90_000),
        ("inventory".into(),0,24_000),
        ("output_vat".into(),0,9_000),
        ("receivable".into(),126_000,0),
        ("service_revenue".into(),0,27_000),
    ]);

    let balance:i64=sqlx::query_scalar(
        "SELECT balance_rial::bigint FROM party_ledger_balances
         WHERE company_id=$1 AND contact_id=$2 AND party_role='customer'"
    ).bind(f.invoice.company).bind(f.customer).fetch_one(&pool).await.unwrap();
    assert_eq!(balance,126_000);

    let stock:(i64,i64)=sqlx::query_as(
        "SELECT quantity_milli,value_rial FROM inventory_balances
         WHERE company_id=$1 AND warehouse_id=$2 AND product_id=$3"
    ).bind(f.invoice.company).bind(f.invoice.warehouse).bind(f.goods)
     .fetch_one(&pool).await.unwrap();
    assert_eq!(stock,(3_000,36_000));

    let movements:i64=sqlx::query_scalar(
        "SELECT count(*) FROM stock_movements
         WHERE company_id=$1 AND reference_type='sales_invoice' AND reference_id=$2
           AND direction='out' AND quantity_milli=2000 AND cost_rial=24000"
    ).bind(f.invoice.company).bind(f.invoice.id.to_string()).fetch_one(&pool).await.unwrap();
    assert_eq!(movements,1);

    let changed_codes=vec!["EXEMPT".to_string(),"STANDARD".to_string()];
    assert!(matches!(
        post_sales_with_actor(&pool,&f.invoice,&changed_codes).await,
        Err(SalesError::Conflict)
    ));
    assert!(sqlx::query(
        "UPDATE sales_invoice_lines SET inventory_cost_rial=0 WHERE company_id=$1 AND invoice_id=$2"
    ).bind(f.invoice.company).bind(f.invoice.id).execute(&pool).await.is_err());
    assert!(sqlx::query(
        "UPDATE party_ledger_entries SET debit_rial=0 WHERE company_id=$1 AND source_type='sales_invoice' AND source_id=$2"
    ).bind(f.invoice.company).bind(f.invoice.id).execute(&pool).await.is_err());
    assert!(sqlx::query(
        "UPDATE sales_invoice_account_snapshots SET account_id=$3 WHERE company_id=$1 AND invoice_id=$2 AND role='receivable'"
    ).bind(f.invoice.company).bind(f.invoice.id).bind(Uuid::new_v4()).execute(&pool).await.is_err());
    assert!(sqlx::query(
        "UPDATE sales_invoice_sequences SET next_number=1 WHERE company_id=$1"
    ).bind(f.invoice.company).execute(&pool).await.is_err());
    assert!(sqlx::query(
        "UPDATE contacts SET role='supplier' WHERE company_id=$1 AND id=$2"
    ).bind(f.invoice.company).bind(f.customer).execute(&pool).await.is_err());
}

#[sqlx::test(migrations="./migrations")]
async fn insufficient_stock_rolls_back_sales_command_and_every_posting_side_effect(pool:PgPool){
    let mut f=fixture(&pool,5_000).await;
    f.invoice.lines[0].amounts.quantity_milli=6_000;
    let result=post_sales_with_actor(&pool,&f.invoice,&tax_codes()).await;
    assert!(matches!(
        result,
        Err(SalesError::Inventory(InventoryError::Domain(DomainError::InsufficientStock)))
    ));

    for table in ["sales_invoices","sales_invoice_lines","sales_invoice_commands","sales_invoice_sequences","journal_entries","journal_lines","party_ledger_entries"] {
        let count:i64=sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE company_id=$1"))
            .bind(f.invoice.company).fetch_one(&pool).await.unwrap();
        assert_eq!(count,0,"{table} must roll back");
    }
    let sales_movements:i64=sqlx::query_scalar(
        "SELECT count(*) FROM stock_movements WHERE company_id=$1 AND reference_type='sales_invoice'"
    ).bind(f.invoice.company).fetch_one(&pool).await.unwrap();
    assert_eq!(sales_movements,0);
    let stock:(i64,i64)=sqlx::query_as(
        "SELECT quantity_milli,value_rial FROM inventory_balances
         WHERE company_id=$1 AND warehouse_id=$2 AND product_id=$3"
    ).bind(f.invoice.company).bind(f.invoice.warehouse).bind(f.goods)
     .fetch_one(&pool).await.unwrap();
    assert_eq!(stock,(5_000,60_000));
    let journal_number:i64=sqlx::query_scalar(
        "SELECT next_number FROM company_document_sequences WHERE company_id=$1"
    ).bind(f.invoice.company).fetch_one(&pool).await.unwrap();
    assert_eq!(journal_number,1);
}

#[sqlx::test(migrations="./migrations")]
async fn late_customer_ledger_failure_rolls_back_stock_journal_invoice_and_sequence(pool:PgPool){
    let f=fixture(&pool,5_000).await;
    sqlx::query(
        "CREATE FUNCTION fail_sales_party_ledger() RETURNS trigger AS $$
         BEGIN
           IF NEW.source_type='sales_invoice' THEN
             RAISE EXCEPTION 'synthetic party ledger failure';
           END IF;
           RETURN NEW;
         END; $$ LANGUAGE plpgsql"
    ).execute(&pool).await.unwrap();
    sqlx::query(
        "CREATE TRIGGER zz_fail_sales_party_ledger BEFORE INSERT ON party_ledger_entries
         FOR EACH ROW EXECUTE FUNCTION fail_sales_party_ledger()"
    ).execute(&pool).await.unwrap();

    assert!(matches!(
        post_sales_with_actor(&pool,&f.invoice,&tax_codes()).await,
        Err(SalesError::Database(_))
    ));

    sqlx::query("DROP TRIGGER zz_fail_sales_party_ledger ON party_ledger_entries")
        .execute(&pool).await.unwrap();
    sqlx::query("DROP FUNCTION fail_sales_party_ledger()")
        .execute(&pool).await.unwrap();

    for table in ["sales_invoices","sales_invoice_lines","sales_invoice_commands","sales_invoice_sequences","journal_entries","journal_lines"] {
        let count:i64=sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE company_id=$1"))
            .bind(f.invoice.company).fetch_one(&pool).await.unwrap();
        assert_eq!(count,0,"{table} must roll back");
    }
    let ledger:i64=sqlx::query_scalar(
        "SELECT count(*) FROM party_ledger_entries WHERE company_id=$1 AND source_type='sales_invoice'"
    ).bind(f.invoice.company).fetch_one(&pool).await.unwrap();
    assert_eq!(ledger,0);
    let sales_movements:i64=sqlx::query_scalar(
        "SELECT count(*) FROM stock_movements WHERE company_id=$1 AND reference_type='sales_invoice'"
    ).bind(f.invoice.company).fetch_one(&pool).await.unwrap();
    assert_eq!(sales_movements,0);
    let stock:(i64,i64)=sqlx::query_as(
        "SELECT quantity_milli,value_rial FROM inventory_balances
         WHERE company_id=$1 AND warehouse_id=$2 AND product_id=$3"
    ).bind(f.invoice.company).bind(f.invoice.warehouse).bind(f.goods)
     .fetch_one(&pool).await.unwrap();
    assert_eq!(stock,(5_000,60_000));
    let journal_number:i64=sqlx::query_scalar(
        "SELECT next_number FROM company_document_sequences WHERE company_id=$1"
    ).bind(f.invoice.company).fetch_one(&pool).await.unwrap();
    assert_eq!(journal_number,1);
}


#[sqlx::test(migrations="./migrations")]
async fn concurrent_same_sale_retries_create_one_invoice_journal_and_stock_issue(pool:PgPool){
    let f=fixture(&pool,5_000).await;
    let codes=tax_codes();
    let (a,b)=tokio::join!(
        post_sales_with_actor(&pool,&f.invoice,&codes),
        post_sales_with_actor(&pool,&f.invoice,&codes)
    );
    let posted=a.unwrap();
    assert_eq!(posted,b.unwrap());

    for (table,expected) in [
        ("sales_invoices",1_i64),
        ("sales_invoice_lines",2),
        ("sales_invoice_commands",1),
        ("sales_invoice_sequences",1),
        ("journal_entries",1),
        ("journal_lines",6),
        ("party_ledger_entries",1),
    ] {
        let count:i64=sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE company_id=$1"))
            .bind(f.invoice.company).fetch_one(&pool).await.unwrap();
        assert_eq!(count,expected,"{table}");
    }
    let stock_movements:i64=sqlx::query_scalar(
        "SELECT count(*) FROM stock_movements WHERE company_id=$1 AND reference_type='sales_invoice'"
    ).bind(f.invoice.company).fetch_one(&pool).await.unwrap();
    assert_eq!(stock_movements,1);
    let balance:(i64,i64)=sqlx::query_as(
        "SELECT quantity_milli,value_rial FROM inventory_balances
         WHERE company_id=$1 AND warehouse_id=$2 AND product_id=$3"
    ).bind(f.invoice.company).bind(f.invoice.warehouse).bind(f.goods)
     .fetch_one(&pool).await.unwrap();
    assert_eq!(balance,(3_000,36_000));
}

#[sqlx::test(migrations="./migrations")]
async fn goods_and_service_revenue_may_share_one_control_account(pool:PgPool){
    let f=fixture(&pool,5_000).await;
    let goods_revenue:Uuid=sqlx::query_scalar(
        "SELECT account_id FROM sales_account_mappings WHERE company_id=$1 AND role='goods_revenue'"
    ).bind(f.invoice.company).fetch_one(&pool).await.unwrap();
    sqlx::query(
        "UPDATE sales_account_mappings SET account_id=$2
         WHERE company_id=$1 AND role='service_revenue'"
    ).bind(f.invoice.company).bind(goods_revenue)
     .execute(&pool).await.unwrap();

    let posted=post_sales_with_actor(&pool,&f.invoice,&tax_codes()).await.unwrap();
    let revenue_credit:i64=sqlx::query_scalar(
        "SELECT sum(credit_rial)::bigint FROM journal_lines
         WHERE company_id=$1 AND journal_entry_id=$2 AND account_id=$3"
    ).bind(f.invoice.company).bind(posted.journal_id).bind(goods_revenue)
     .fetch_one(&pool).await.unwrap();
    assert_eq!(revenue_credit,117_000);
}


async fn assert_no_sale_effects(pool:&PgPool,f:&Fixture){
    for table in [
        "sales_invoices","sales_invoice_lines","sales_invoice_commands",
        "sales_invoice_sequences","sales_invoice_account_snapshots",
        "journal_entries","journal_lines",
    ] {
        let count:i64=sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE company_id=$1"))
            .bind(f.invoice.company).fetch_one(pool).await.unwrap();
        assert_eq!(count,0,"{table} must roll back");
    }
    let ledger:i64=sqlx::query_scalar(
        "SELECT count(*) FROM party_ledger_entries
         WHERE company_id=$1 AND source_type='sales_invoice' AND source_id=$2"
    ).bind(f.invoice.company).bind(f.invoice.id).fetch_one(pool).await.unwrap();
    assert_eq!(ledger,0);
    let movements:i64=sqlx::query_scalar(
        "SELECT count(*) FROM stock_movements
         WHERE company_id=$1 AND reference_type='sales_invoice' AND reference_id=$2"
    ).bind(f.invoice.company).bind(f.invoice.id.to_string()).fetch_one(pool).await.unwrap();
    assert_eq!(movements,0);
    let stock:(i64,i64)=sqlx::query_as(
        "SELECT quantity_milli,value_rial FROM inventory_balances
         WHERE company_id=$1 AND warehouse_id=$2 AND product_id=$3"
    ).bind(f.invoice.company).bind(f.invoice.warehouse).bind(f.goods)
     .fetch_one(pool).await.unwrap();
    assert_eq!(stock,(5_000,60_000));
    let journal_number:i64=sqlx::query_scalar(
        "SELECT next_number FROM company_document_sequences WHERE company_id=$1"
    ).bind(f.invoice.company).fetch_one(pool).await.unwrap();
    assert_eq!(journal_number,1);
    let audit_count:i64=sqlx::query_scalar(
        "SELECT count(*) FROM host_security_audit_events WHERE company_id=$1 AND event_type LIKE 'financial.%'"
    ).bind(f.invoice.company).fetch_one(pool).await.unwrap();
    // Only the opening stock's audit event may survive a failed sale.
    assert_eq!(audit_count,1);
}

#[sqlx::test(migrations="./migrations")]
async fn wrong_revenue_account_destination_is_rejected_by_deferred_reconciliation(pool:PgPool){
    let f=fixture(&pool,5_000).await;
    sqlx::query(
        "CREATE FUNCTION swap_sales_revenue_accounts() RETURNS trigger AS $$
         DECLARE goods UUID; service UUID;
         BEGIN
           SELECT account_id INTO goods FROM sales_account_mappings
             WHERE company_id=NEW.company_id AND role='goods_revenue';
           SELECT account_id INTO service FROM sales_account_mappings
             WHERE company_id=NEW.company_id AND role='service_revenue';
           IF NEW.account_id=goods THEN NEW.account_id:=service;
           ELSIF NEW.account_id=service THEN NEW.account_id:=goods;
           END IF;
           RETURN NEW;
         END; $$ LANGUAGE plpgsql"
    ).execute(&pool).await.unwrap();
    sqlx::query(
        "CREATE TRIGGER aa_swap_sales_revenue_accounts BEFORE INSERT ON journal_lines
         FOR EACH ROW EXECUTE FUNCTION swap_sales_revenue_accounts()"
    ).execute(&pool).await.unwrap();

    let result=post_sales_with_actor(&pool,&f.invoice,&tax_codes()).await;
    match result {
        Err(SalesError::Database(sqlx::Error::Database(error))) =>
            assert!(error.message().contains("Sales account roles do not reconcile"), "{error}"),
        other => panic!("expected sales account reconciliation failure, got {other:?}"),
    }
    sqlx::query("DROP TRIGGER aa_swap_sales_revenue_accounts ON journal_lines")
        .execute(&pool).await.unwrap();
    sqlx::query("DROP FUNCTION swap_sales_revenue_accounts()")
        .execute(&pool).await.unwrap();
    assert_no_sale_effects(&pool,&f).await;
}

#[sqlx::test(migrations="./migrations")]
async fn wrong_sales_stock_cost_is_rejected_and_everything_rolls_back(pool:PgPool){
    let f=fixture(&pool,5_000).await;
    sqlx::query(
        "CREATE FUNCTION corrupt_sales_stock_cost() RETURNS trigger AS $$
         BEGIN
           IF NEW.reference_type='sales_invoice' THEN NEW.cost_rial:=NEW.cost_rial+1; END IF;
           RETURN NEW;
         END; $$ LANGUAGE plpgsql"
    ).execute(&pool).await.unwrap();
    sqlx::query(
        "CREATE TRIGGER aa_corrupt_sales_stock_cost BEFORE INSERT ON stock_movements
         FOR EACH ROW EXECUTE FUNCTION corrupt_sales_stock_cost()"
    ).execute(&pool).await.unwrap();

    let result=post_sales_with_actor(&pool,&f.invoice,&tax_codes()).await;
    assert!(result.is_err(),"a stock movement cost that differs from the line COGS snapshot must be rejected");
    sqlx::query("DROP TRIGGER aa_corrupt_sales_stock_cost ON stock_movements")
        .execute(&pool).await.unwrap();
    sqlx::query("DROP FUNCTION corrupt_sales_stock_cost()")
        .execute(&pool).await.unwrap();
    assert_no_sale_effects(&pool,&f).await;
}

#[sqlx::test(migrations="./migrations")]
async fn wrong_sales_stock_quantity_is_rejected_and_everything_rolls_back(pool:PgPool){
    let f=fixture(&pool,5_000).await;
    sqlx::query(
        "CREATE FUNCTION corrupt_sales_stock_quantity() RETURNS trigger AS $$
         BEGIN
           IF NEW.reference_type='sales_invoice' THEN NEW.quantity_milli:=NEW.quantity_milli+1; END IF;
           RETURN NEW;
         END; $$ LANGUAGE plpgsql"
    ).execute(&pool).await.unwrap();
    sqlx::query(
        "CREATE TRIGGER aa_corrupt_sales_stock_quantity BEFORE INSERT ON stock_movements
         FOR EACH ROW EXECUTE FUNCTION corrupt_sales_stock_quantity()"
    ).execute(&pool).await.unwrap();

    let result=post_sales_with_actor(&pool,&f.invoice,&tax_codes()).await;
    assert!(result.is_err(),"a stock movement quantity that differs from the invoice line must be rejected");
    sqlx::query("DROP TRIGGER aa_corrupt_sales_stock_quantity ON stock_movements")
        .execute(&pool).await.unwrap();
    sqlx::query("DROP FUNCTION corrupt_sales_stock_quantity()")
        .execute(&pool).await.unwrap();
    assert_no_sale_effects(&pool,&f).await;
}

#[sqlx::test(migrations="./migrations")]
async fn missing_customer_party_event_is_rejected_by_deferred_constraint(pool:PgPool){
    let f=fixture(&pool,5_000).await;
    sqlx::query(
        "CREATE FUNCTION suppress_sales_party_ledger() RETURNS trigger AS $$
         BEGIN
           IF NEW.source_type='sales_invoice' THEN RETURN NULL; END IF;
           RETURN NEW;
         END; $$ LANGUAGE plpgsql"
    ).execute(&pool).await.unwrap();
    sqlx::query(
        "CREATE TRIGGER zz_suppress_sales_party_ledger BEFORE INSERT ON party_ledger_entries
         FOR EACH ROW EXECUTE FUNCTION suppress_sales_party_ledger()"
    ).execute(&pool).await.unwrap();

    let result=post_sales_with_actor(&pool,&f.invoice,&tax_codes()).await;
    match result {
        Err(SalesError::Database(sqlx::Error::Database(error))) =>
            assert!(error.message().contains("Sales invoice must have exactly one customer ledger entry"), "{error}"),
        other => panic!("expected missing customer ledger failure, got {other:?}"),
    }
    sqlx::query("DROP TRIGGER zz_suppress_sales_party_ledger ON party_ledger_entries")
        .execute(&pool).await.unwrap();
    sqlx::query("DROP FUNCTION suppress_sales_party_ledger()")
        .execute(&pool).await.unwrap();
    assert_no_sale_effects(&pool,&f).await;
}

#[sqlx::test(migrations="./migrations")]
async fn cross_company_customer_cannot_be_used_in_sales_invoice(pool:PgPool){
    let f=fixture(&pool,5_000).await;
    let other_company=Uuid::new_v4();
    let other_customer=Uuid::new_v4();
    sqlx::query("INSERT INTO companies(id,name) VALUES($1,'Other company')")
        .bind(other_company).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO contacts(company_id,id,name,role) VALUES($1,$2,'Foreign customer','customer')"
    ).bind(other_company).bind(other_customer).execute(&pool).await.unwrap();

    let mut invalid=f.invoice.clone();
    invalid.customer=other_customer;
    assert!(matches!(
        post_sales_with_actor(&pool,&invalid,&tax_codes()).await,
        Err(SalesError::MasterData)
    ));
    assert_no_sale_effects(&pool,&f).await;
}

#[sqlx::test(migrations="./migrations")]
async fn sale_actor_is_consistent_across_all_financial_records_and_replay(pool:PgPool){
    let f=fixture(&pool,5_000).await;
    let (actor,_)=common::actor_for_company(&pool,f.invoice.company,"cashier","sales.post").await;
    let posted=post_sales_invoice_with_tax_policy(&pool,&actor,&f.invoice,&tax_codes()).await.unwrap();
    let (retry,_)=common::actor_for_company(&pool,f.invoice.company,"accountant","sales.post").await;
    assert_eq!(post_sales_invoice_with_tax_policy(&pool,&retry,&f.invoice,&tax_codes()).await.unwrap(),posted);
    for table in ["sales_invoices","journal_entries","party_ledger_entries"] {
        let ids:Vec<Uuid>=sqlx::query_scalar(&format!("SELECT actor_user_id FROM {table} WHERE company_id=$1"))
            .bind(f.invoice.company).fetch_all(&pool).await.unwrap();
        assert_eq!(ids,vec![actor.user_id()],"{table}");
    }
    let stock_actor:Uuid=sqlx::query_scalar("SELECT actor_user_id FROM stock_movements WHERE company_id=$1 AND reference_type='sales_invoice'")
        .bind(f.invoice.company).fetch_one(&pool).await.unwrap();
    assert_eq!(stock_actor,actor.user_id());
    let events:Vec<Uuid>=sqlx::query_scalar("SELECT actor_user_id FROM host_security_audit_events WHERE company_id=$1 AND event_type LIKE 'financial.%' AND actor_user_id=$2")
        .bind(f.invoice.company).bind(actor.user_id()).fetch_all(&pool).await.unwrap();
    assert_eq!(events.len(),4);
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM host_security_audit_events WHERE company_id=$1 AND event_type LIKE 'financial.%'")
        .bind(f.invoice.company).fetch_one(&pool).await.unwrap();
    assert_eq!(count,5);
}

#[sqlx::test(migrations="./migrations")]
async fn stale_sales_session_cannot_create_financial_effects(pool:PgPool){
    let f=fixture(&pool,5_000).await;
    let (actor,token)=common::actor_for_company(&pool,f.invoice.company,"cashier","sales.post").await;
    factor_easypro_host::auth::revoke_session(&pool,&token,Uuid::new_v4()).await.unwrap();
    assert!(matches!(post_sales_invoice_with_tax_policy(&pool,&actor,&f.invoice,&tax_codes()).await,Err(SalesError::Unauthorized)));
    assert_no_sale_effects(&pool,&f).await;
}
