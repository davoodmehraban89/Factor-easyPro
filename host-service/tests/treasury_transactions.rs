mod common;
use chrono::NaiveDate;
use factor_easypro_host::{
    cheque::{reserve_incoming_cheque_receivables,ChequeReservationCommand,ChequeReservationAllocation,ChequeReservationError,ChequeInstrumentIdentity,InstrumentKey},
    purchase::{post_purchase,Purchase},
    inventory::{apply_stock_movement,StockDirection,StockMovementCommand},
    invoice_math::InvoiceLineInput,
    sales_invoice::{post_sales_invoice_with_tax_policy,SalesInvoice,SalesLine},
    settlement_math::SettlementMathError,
    treasury::{post_settlement,PartyRole,RequestedAllocation,SettlementCommand,SettlementError},
};
use sqlx::PgPool;
use uuid::Uuid;

const TEST_CHEQUE_KEY_V1: [u8;32] = [0x31;32];
const TEST_CHEQUE_KEY_V2: [u8;32] = [0x52;32];
fn test_keyring_v1() -> [InstrumentKey<'static>;1] {
    [InstrumentKey{version:1,secret:&TEST_CHEQUE_KEY_V1}]
}
fn test_instrument(serial:&str) -> ChequeInstrumentIdentity {
    ChequeInstrumentIdentity{
        bank_code:" 01 ".into(),branch_code:" 002-01 ".into(),
        serial_number:serial.into(),drawer_account_number:" 0012-3456-7890 ".into(),
    }
}


async fn purchase_fixture(pool: &PgPool) -> Purchase {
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

struct Fixture { invoice: SalesInvoice, goods: Uuid, customer: Uuid }
async fn sale_fixture(pool:&PgPool, opening_quantity:i64)->Fixture {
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

async fn liquidity(pool:&PgPool,company:Uuid)->Uuid{
    let id=Uuid::new_v4();
    sqlx::query("INSERT INTO accounts(company_id,id,code,name) VALUES($1,$2,'cash','Cash')")
        .bind(company).bind(id).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO treasury_liquidity_accounts(company_id,account_id,kind) VALUES($1,$2,'cash')")
        .bind(company).bind(id).execute(pool).await.unwrap();
    id
}
async fn original_ledger(pool:&PgPool,company:Uuid,source:Uuid)->Uuid{
    sqlx::query_scalar("SELECT id FROM party_ledger_entries WHERE company_id=$1 AND source_id=$2")
        .bind(company).bind(source).fetch_one(pool).await.unwrap()
}
async fn supplier_command(pool:&PgPool,amount:i64)->(SettlementCommand,Uuid){
    let p=purchase_fixture(pool).await;
    let (actor,_)=common::actor_for_company(pool,p.company,"accountant","purchases.post").await;
    post_purchase(pool,&actor,&p).await.unwrap();
    let source=original_ledger(pool,p.company,p.id).await;
    let cash=liquidity(pool,p.company).await;
    (SettlementCommand{company:p.company,id:Uuid::new_v4(),contact:p.supplier,party_role:PartyRole::Supplier,
        liquidity_account:cash,date:p.date,total_rial:amount,
        allocations:vec![RequestedAllocation{source_ledger_id:source,amount_rial:amount}]},p.payable_account)
}
async fn balance(pool:&PgPool,p:&SettlementCommand)->i64{
    sqlx::query_scalar("SELECT balance_rial::bigint FROM party_ledger_balances WHERE company_id=$1 AND contact_id=$2 AND party_role=$3")
        .bind(p.company).bind(p.contact).bind(match p.party_role{PartyRole::Customer=>"customer",PartyRole::Supplier=>"supplier"})
        .fetch_one(pool).await.unwrap()
}
async fn count(pool:&PgPool,company:Uuid,table:&str)->i64{
    sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE company_id=$1"))
        .bind(company).fetch_one(pool).await.unwrap()
}

#[sqlx::test(migrations="./migrations")]
async fn supplier_partial_payment_replay_and_full_payment_reconcile(pool:PgPool){
    let (mut p,payable)=supplier_command(&pool,40_000).await;
    let (actor,_)=common::actor_for_company(&pool,p.company,"accountant","treasury.pay").await;
    let first=post_settlement(&pool,&actor,&p).await.unwrap();
    assert_eq!(balance(&pool,&p).await,60_000);
    assert_eq!(post_settlement(&pool,&actor,&p).await.unwrap(),first);
    let lines:Vec<(Uuid,i64,i64)>=sqlx::query_as("SELECT account_id,debit_rial,credit_rial FROM journal_lines WHERE company_id=$1 AND journal_entry_id=$2")
        .bind(p.company).bind(first.journal_id).fetch_all(&pool).await.unwrap();
    assert_eq!(lines.len(),2);
    assert!(lines.contains(&(payable,40_000,0)));
    assert!(lines.contains(&(p.liquidity_account,0,40_000)));
    let mut changed=p.clone(); changed.total_rial=40_001;
    assert!(matches!(post_settlement(&pool,&actor,&changed).await,Err(SettlementError::Conflict)));
    p.id=Uuid::new_v4(); p.total_rial=60_001;p.allocations[0].amount_rial=60_001;
    assert!(matches!(post_settlement(&pool,&actor,&p).await,Err(SettlementError::Amount(SettlementMathError::OverAllocation))));
    p.total_rial=60_000;p.allocations[0].amount_rial=60_000;
    post_settlement(&pool,&actor,&p).await.unwrap();
    assert_eq!(balance(&pool,&p).await,0);
    assert_eq!(count(&pool,p.company,"treasury_settlements").await,2);
    assert_eq!(count(&pool,p.company,"treasury_settlement_commands").await,2);
    assert_eq!(count(&pool,p.company,"treasury_settlement_allocations").await,2);
    let settled:i64=sqlx::query_scalar("SELECT settled_rial FROM treasury_source_totals WHERE company_id=$1 AND source_ledger_id=$2")
        .bind(p.company).bind(p.allocations[0].source_ledger_id).fetch_one(&pool).await.unwrap();
    assert_eq!(settled,100_000);
    let audit:i64=sqlx::query_scalar("SELECT count(*) FROM host_security_audit_events WHERE company_id=$1 AND event_type='financial.settlement_posted'")
        .bind(p.company).fetch_one(&pool).await.unwrap();
    assert_eq!(audit,2);
}

#[sqlx::test(migrations="./migrations")]
async fn customer_receipt_uses_historical_receivable_after_mapping_change(pool:PgPool){
    let f=sale_fixture(&pool,5_000).await;
    let company=f.invoice.company;
    let (sale_actor,_)=common::actor_for_company(&pool,company,"accountant","sales.post").await;
    let posted=post_sales_invoice_with_tax_policy(&pool,&sale_actor,&f.invoice,&tax_codes()).await.unwrap();
    assert_eq!(posted.total_rial,126_000);
    let historic:Uuid=sqlx::query_scalar("SELECT account_id FROM sales_invoice_account_snapshots WHERE company_id=$1 AND invoice_id=$2 AND role='receivable'")
        .bind(company).bind(f.invoice.id).fetch_one(&pool).await.unwrap();
    let replacement=Uuid::new_v4();
    sqlx::query("INSERT INTO accounts(company_id,id,code,name) VALUES($1,$2,'new_ar','New AR')")
        .bind(company).bind(replacement).execute(&pool).await.unwrap();
    sqlx::query("UPDATE sales_account_mappings SET account_id=$2 WHERE company_id=$1 AND role='receivable'")
        .bind(company).bind(replacement).execute(&pool).await.unwrap();
    let source=original_ledger(&pool,company,f.invoice.id).await;
    let cash=liquidity(&pool,company).await;
    let p=SettlementCommand{company,id:Uuid::new_v4(),contact:f.customer,party_role:PartyRole::Customer,
        liquidity_account:cash,date:f.invoice.date,total_rial:26_000,
        allocations:vec![RequestedAllocation{source_ledger_id:source,amount_rial:26_000}]};
    let (actor,_)=common::actor_for_company(&pool,company,"cashier","treasury.receive").await;
    let result=post_settlement(&pool,&actor,&p).await.unwrap();
    assert_eq!(balance(&pool,&p).await,100_000);
    let journal:Vec<(Uuid,i64,i64)>=sqlx::query_as("SELECT account_id,debit_rial,credit_rial FROM journal_lines WHERE company_id=$1 AND journal_entry_id=$2")
        .bind(company).bind(result.journal_id).fetch_all(&pool).await.unwrap();
    assert_eq!(journal.len(),2);
    assert!(journal.contains(&(cash,26_000,0)));
    assert!(journal.contains(&(historic,0,26_000)));
    assert!(!journal.iter().any(|r|r.0==replacement));
    let stock:i64=sqlx::query_scalar("SELECT quantity_milli FROM inventory_balances WHERE company_id=$1 AND product_id=$2")
        .bind(company).bind(f.goods).fetch_one(&pool).await.unwrap();
    assert_eq!(stock,3_000);
}

#[sqlx::test(migrations="./migrations")]
async fn concurrent_payments_cannot_overallocate_source(pool:PgPool){
    let (p,_)=supplier_command(&pool,70_000).await;
    let mut q=p.clone();q.id=Uuid::new_v4();
    let (a,_)=common::actor_for_company(&pool,p.company,"accountant","treasury.pay").await;
    let (b,_)=common::actor_for_company(&pool,p.company,"owner","treasury.pay").await;
    let (x,y)=tokio::join!(post_settlement(&pool,&a,&p),post_settlement(&pool,&b,&q));
    assert!(matches!((&x,&y),(Ok(_),Err(SettlementError::Amount(SettlementMathError::OverAllocation)))|
        (Err(SettlementError::Amount(SettlementMathError::OverAllocation)),Ok(_))),"{x:?} {y:?}");
    assert_eq!(balance(&pool,&p).await,30_000);
    assert_eq!(count(&pool,p.company,"treasury_settlements").await,1);
    assert_eq!(count(&pool,p.company,"journal_entries").await,2);
}

#[sqlx::test(migrations="./migrations")]
async fn late_audit_failure_rolls_back_settlement_and_projection(pool:PgPool){
    let (p,_)=supplier_command(&pool,40_000).await;
    let (actor,_)=common::actor_for_company(&pool,p.company,"accountant","treasury.pay").await;
    sqlx::query("CREATE FUNCTION fail_settlement_audit() RETURNS trigger AS $$
        BEGIN IF NEW.event_type='financial.settlement_posted' THEN RAISE EXCEPTION 'synthetic treasury audit failure'; END IF;
        RETURN NEW; END; $$ LANGUAGE plpgsql").execute(&pool).await.unwrap();
    sqlx::query("CREATE TRIGGER zz_fail_settlement_audit BEFORE INSERT ON host_security_audit_events FOR EACH ROW EXECUTE FUNCTION fail_settlement_audit()")
        .execute(&pool).await.unwrap();
    match post_settlement(&pool,&actor,&p).await {
        Err(SettlementError::Database(sqlx::Error::Database(e)))=>assert!(e.message().contains("synthetic treasury audit failure"),"{e}"),
        other=>panic!("expected late audit failure: {other:?}"),
    }
    for table in ["treasury_settlements","treasury_settlement_commands","treasury_settlement_allocations","treasury_source_totals"] {
        assert_eq!(count(&pool,p.company,table).await,0,"{table}");
    }
    assert_eq!(count(&pool,p.company,"journal_entries").await,1);
    assert_eq!(count(&pool,p.company,"party_ledger_entries").await,1);
    assert_eq!(balance(&pool,&p).await,100_000);
    sqlx::query("DROP TRIGGER zz_fail_settlement_audit ON host_security_audit_events").execute(&pool).await.unwrap();
    post_settlement(&pool,&actor,&p).await.unwrap();
    assert_eq!(balance(&pool,&p).await,60_000);
}

#[sqlx::test(migrations="./migrations")]
async fn missing_or_revoked_permission_and_bad_source_do_not_post(pool:PgPool){
    let (p,_)=supplier_command(&pool,40_000).await;
    let (wrong,_)=common::actor_for_company(&pool,p.company,"cashier","treasury.receive").await;
    assert!(matches!(post_settlement(&pool,&wrong,&p).await,Err(SettlementError::Unauthorized)));
    let (actor,token)=common::actor_for_company(&pool,p.company,"accountant","treasury.pay").await;
    let mut bad=p.clone();bad.allocations[0].source_ledger_id=Uuid::new_v4();
    assert!(matches!(post_settlement(&pool,&actor,&bad).await,Err(SettlementError::Source)));
    factor_easypro_host::auth::revoke_session(&pool,&token,Uuid::new_v4()).await.unwrap();
    assert!(matches!(post_settlement(&pool,&actor,&p).await,Err(SettlementError::Unauthorized)));
    assert_eq!(count(&pool,p.company,"treasury_settlements").await,0);
    assert_eq!(balance(&pool,&p).await,100_000);
}

#[sqlx::test(migrations="./migrations")]
async fn direct_projection_corruption_and_allocation_mutation_are_rejected(pool:PgPool){
    let (p,_)=supplier_command(&pool,40_000).await;
    let (actor,_)=common::actor_for_company(&pool,p.company,"accountant","treasury.pay").await;
    post_settlement(&pool,&actor,&p).await.unwrap();
    let mut tx=pool.begin().await.unwrap();
    sqlx::query("UPDATE treasury_source_totals SET settled_rial=settled_rial+1 WHERE company_id=$1")
        .bind(p.company).execute(&mut *tx).await.unwrap();
    assert!(tx.commit().await.is_err());
    assert!(sqlx::query("UPDATE treasury_settlement_allocations SET amount_rial=amount_rial+1 WHERE company_id=$1")
        .bind(p.company).execute(&pool).await.is_err());
    assert_eq!(balance(&pool,&p).await,60_000);
}

#[sqlx::test(migrations="./migrations")]
async fn multi_source_payment_uses_each_historical_payable_and_replays_once(pool:PgPool){
    let (mut p,first_payable)=supplier_command(&pool,40_000).await;
    let second_payable=Uuid::new_v4();
    sqlx::query("INSERT INTO accounts(company_id,id,code,name) VALUES($1,$2,'202','Other payable')")
        .bind(p.company).bind(second_payable).execute(&pool).await.unwrap();
    let (warehouse,product,inventory):(Uuid,Uuid,Uuid)=sqlx::query_as(
        "SELECT r.warehouse_id,r.product_id,s.account_id FROM purchase_receipts r
         JOIN purchase_receipt_account_snapshots s ON s.company_id=r.company_id AND s.receipt_id=r.id AND s.role='inventory'
         WHERE r.company_id=$1")
        .bind(p.company).fetch_one(&pool).await.unwrap();
    let second=Purchase{company:p.company,id:Uuid::new_v4(),supplier:p.contact,warehouse,product,date:p.date,
        quantity_milli:1000,cost_rial:50_000,inventory_account:inventory,payable_account:second_payable};
    let (buyer,_)=common::actor_for_company(&pool,p.company,"accountant","purchases.post").await;
    post_purchase(&pool,&buyer,&second).await.unwrap();
    p.allocations.push(RequestedAllocation{source_ledger_id:original_ledger(&pool,p.company,second.id).await,amount_rial:30_000});
    p.total_rial=70_000;
    let (actor,_)=common::actor_for_company(&pool,p.company,"accountant","treasury.pay").await;
    let (a,b)=tokio::join!(post_settlement(&pool,&actor,&p),post_settlement(&pool,&actor,&p));
    let posted=a.unwrap();
    assert_eq!(posted,b.unwrap());
    let lines:Vec<(Uuid,i64,i64)>=sqlx::query_as("SELECT account_id,debit_rial,credit_rial FROM journal_lines WHERE company_id=$1 AND journal_entry_id=$2")
        .bind(p.company).bind(posted.journal_id).fetch_all(&pool).await.unwrap();
    assert_eq!(lines.len(),3);
    assert!(lines.contains(&(first_payable,40_000,0)));
    assert!(lines.contains(&(second_payable,30_000,0)));
    assert!(lines.contains(&(p.liquidity_account,0,70_000)));
    assert_eq!(balance(&pool,&p).await,80_000);
    assert_eq!(count(&pool,p.company,"treasury_settlements").await,1);
    assert_eq!(count(&pool,p.company,"treasury_settlement_allocations").await,2);
}

#[sqlx::test(migrations="./migrations")]
async fn invalid_settlement_context_leaves_original_balance_intact(pool:PgPool){
    let (p,_)=supplier_command(&pool,40_000).await;
    let (foreign,_)=supplier_command(&pool,30_000).await;
    let (actor,_)=common::actor_for_company(&pool,p.company,"accountant","treasury.pay").await;
    let mut invalid=p.clone();
    invalid.allocations[0].source_ledger_id=foreign.allocations[0].source_ledger_id;
    assert!(matches!(post_settlement(&pool,&actor,&invalid).await,Err(SettlementError::Source)));

    invalid=p.clone();
    invalid.date=NaiveDate::from_ymd_opt(2026,12,25).unwrap();
    assert!(matches!(post_settlement(&pool,&actor,&invalid).await,Err(SettlementError::Source)));

    invalid=p.clone();
    invalid.total_rial=39_999;
    assert!(matches!(post_settlement(&pool,&actor,&invalid).await,Err(SettlementError::TotalMismatch)));

    sqlx::query("UPDATE treasury_liquidity_accounts SET is_active=false WHERE company_id=$1 AND account_id=$2")
        .bind(p.company).bind(p.liquidity_account).execute(&pool).await.unwrap();
    assert!(matches!(post_settlement(&pool,&actor,&p).await,Err(SettlementError::Mapping)));
    sqlx::query("UPDATE treasury_liquidity_accounts SET is_active=true WHERE company_id=$1 AND account_id=$2")
        .bind(p.company).bind(p.liquidity_account).execute(&pool).await.unwrap();

    sqlx::query("UPDATE fiscal_periods SET closed=true WHERE company_id=$1")
        .bind(p.company).execute(&pool).await.unwrap();
    assert!(matches!(post_settlement(&pool,&actor,&p).await,Err(SettlementError::Journal)));

    for table in ["treasury_settlements","treasury_settlement_commands","treasury_settlement_allocations","treasury_source_totals"] {
        assert_eq!(count(&pool,p.company,table).await,0,"{table}");
    }
    assert_eq!(count(&pool,p.company,"journal_entries").await,1);
    assert_eq!(count(&pool,p.company,"party_ledger_entries").await,1);
    assert_eq!(balance(&pool,&p).await,100_000);
    assert_eq!(balance(&pool,&foreign).await,100_000);
}


#[sqlx::test(migrations="./migrations")]
async fn cash_settlement_respects_active_incoming_cheque_reservation(pool:PgPool){
    let f=sale_fixture(&pool,5_000).await;
    let (sales_actor,_)=common::actor_for_company(&pool,f.invoice.company,"accountant","sales.post").await;
    let posted=post_sales_invoice_with_tax_policy(&pool,&sales_actor,&f.invoice,&tax_codes()).await.unwrap();
    let source=original_ledger(&pool,f.invoice.company,f.invoice.id).await;
    let (cashier,_)=common::actor_for_company(&pool,f.invoice.company,"cashier","treasury.receive").await;
    let cheque=ChequeReservationCommand{
        company:f.invoice.company,cheque_id:Uuid::new_v4(),command_id:Uuid::new_v4(),
        contact:f.customer,date:f.invoice.date,total_rial:60_000,instrument:test_instrument("CHQ-600001"),
        allocations:vec![ChequeReservationAllocation{source_ledger_id:source,amount_rial:60_000}],
    };
    let reserved=reserve_incoming_cheque_receivables(&pool,&cashier,&cheque,&test_keyring_v1()).await.unwrap();
    assert!(!reserved.replayed);
    assert_eq!(reserved.total_rial,60_000);

    let cash=liquidity(&pool,f.invoice.company).await;
    let payment=SettlementCommand{
        company:f.invoice.company,id:Uuid::new_v4(),contact:f.customer,party_role:PartyRole::Customer,
        liquidity_account:cash,date:f.invoice.date,total_rial:posted.total_rial-60_000,
        allocations:vec![RequestedAllocation{source_ledger_id:source,amount_rial:posted.total_rial-60_000}],
    };
    post_settlement(&pool,&cashier,&payment).await.unwrap();
    let mut excess=payment.clone();
    excess.id=Uuid::new_v4();
    excess.total_rial=1;
    excess.allocations[0].amount_rial=1;
    assert!(matches!(
        post_settlement(&pool,&cashier,&excess).await,
        Err(SettlementError::Amount(SettlementMathError::OverAllocation))
    ));
    let totals:(i64,i64,i64)=sqlx::query_as(
        "SELECT settled_rial,cheque_reserved_rial,cheque_cleared_rial
         FROM treasury_source_totals WHERE company_id=$1 AND source_ledger_id=$2"
    ).bind(f.invoice.company).bind(source).fetch_one(&pool).await.unwrap();
    assert_eq!(totals,(posted.total_rial-60_000,60_000,0));
    assert_eq!(count(&pool,f.invoice.company,"incoming_cheque_reservations").await,1);
    assert_eq!(count(&pool,f.invoice.company,"incoming_cheque_reservation_allocations").await,1);
}

#[sqlx::test(migrations="./migrations")]
async fn concurrent_cash_and_cheque_writers_share_one_locked_capacity_row(pool:PgPool){
    let f=sale_fixture(&pool,5_000).await;
    let (sales_actor,_)=common::actor_for_company(&pool,f.invoice.company,"accountant","sales.post").await;
    let posted=post_sales_invoice_with_tax_policy(&pool,&sales_actor,&f.invoice,&tax_codes()).await.unwrap();
    let source=original_ledger(&pool,f.invoice.company,f.invoice.id).await;
    let (cash_actor,_)=common::actor_for_company(&pool,f.invoice.company,"cashier","treasury.receive").await;
    let (cheque_actor,_)=common::actor_for_company(&pool,f.invoice.company,"accountant","treasury.receive").await;
    let cash=liquidity(&pool,f.invoice.company).await;
    let cash_command=SettlementCommand{
        company:f.invoice.company,id:Uuid::new_v4(),contact:f.customer,party_role:PartyRole::Customer,
        liquidity_account:cash,date:f.invoice.date,total_rial:70_000,
        allocations:vec![RequestedAllocation{source_ledger_id:source,amount_rial:70_000}],
    };
    let cheque_command=ChequeReservationCommand{
        company:f.invoice.company,cheque_id:Uuid::new_v4(),command_id:Uuid::new_v4(),
        contact:f.customer,date:f.invoice.date,total_rial:70_000,instrument:test_instrument("CHQ-700001"),
        allocations:vec![ChequeReservationAllocation{source_ledger_id:source,amount_rial:70_000}],
    };
    let keys=test_keyring_v1();
    let (cash_result,cheque_result)=tokio::join!(
        post_settlement(&pool,&cash_actor,&cash_command),
        reserve_incoming_cheque_receivables(&pool,&cheque_actor,&cheque_command,&keys)
    );
    assert_ne!(cash_result.is_ok(),cheque_result.is_ok(),"{cash_result:?} {cheque_result:?}");
    if let Err(error)=cash_result {
        assert!(matches!(error,SettlementError::Amount(SettlementMathError::OverAllocation)),"{error:?}");
    }
    if let Err(error)=cheque_result {
        assert!(matches!(error,ChequeReservationError::OverAllocation),"{error:?}");
    }
    let totals:(i64,i64,i64)=sqlx::query_as(
        "SELECT settled_rial,cheque_reserved_rial,cheque_cleared_rial
         FROM treasury_source_totals WHERE company_id=$1 AND source_ledger_id=$2"
    ).bind(f.invoice.company).bind(source).fetch_one(&pool).await.unwrap();
    assert_eq!(totals.0+totals.1+totals.2,70_000);
    assert!(totals.0==70_000 && totals.1==0 || totals.0==0 && totals.1==70_000);
    assert_eq!(posted.total_rial,126_000);
}

#[sqlx::test(migrations="./migrations")]
async fn cheque_reservation_replay_is_idempotent_and_payload_conflict_is_rejected(pool:PgPool){
    let f=sale_fixture(&pool,5_000).await;
    let (sales_actor,_)=common::actor_for_company(&pool,f.invoice.company,"accountant","sales.post").await;
    post_sales_invoice_with_tax_policy(&pool,&sales_actor,&f.invoice,&tax_codes()).await.unwrap();
    let source=original_ledger(&pool,f.invoice.company,f.invoice.id).await;
    let (actor,_)=common::actor_for_company(&pool,f.invoice.company,"cashier","treasury.receive").await;
    let command=ChequeReservationCommand{
        company:f.invoice.company,cheque_id:Uuid::new_v4(),command_id:Uuid::new_v4(),
        contact:f.customer,date:f.invoice.date,total_rial:50_000,instrument:test_instrument("CHQ-500001"),
        allocations:vec![ChequeReservationAllocation{source_ledger_id:source,amount_rial:50_000}],
    };
    let first=reserve_incoming_cheque_receivables(&pool,&actor,&command,&test_keyring_v1()).await.unwrap();
    let replay=reserve_incoming_cheque_receivables(&pool,&actor,&command,&test_keyring_v1()).await.unwrap();
    assert!(!first.replayed && replay.replayed);
    assert_eq!(first.cheque_id,replay.cheque_id);
    assert_eq!(first.total_rial,replay.total_rial);
    let mut changed=command.clone();
    changed.total_rial=50_001;
    changed.allocations[0].amount_rial=50_001;
    assert!(matches!(
        reserve_incoming_cheque_receivables(&pool,&actor,&changed,&test_keyring_v1()).await,
        Err(ChequeReservationError::Conflict)
    ));
    assert_eq!(count(&pool,f.invoice.company,"incoming_cheque_reservations").await,1);
    assert_eq!(count(&pool,f.invoice.company,"incoming_cheque_reservation_allocations").await,1);
}

#[sqlx::test(migrations="./migrations")]
async fn cheque_reservation_audit_failure_rolls_back_header_allocations_and_capacity(pool:PgPool){
    let f=sale_fixture(&pool,5_000).await;
    let (sales_actor,_)=common::actor_for_company(&pool,f.invoice.company,"accountant","sales.post").await;
    post_sales_invoice_with_tax_policy(&pool,&sales_actor,&f.invoice,&tax_codes()).await.unwrap();
    let source=original_ledger(&pool,f.invoice.company,f.invoice.id).await;
    let (actor,_)=common::actor_for_company(&pool,f.invoice.company,"cashier","treasury.receive").await;
    sqlx::query("CREATE FUNCTION fail_cheque_reservation_audit() RETURNS trigger AS $$
        BEGIN IF NEW.event_type='treasury.cheque_reserved' THEN RAISE EXCEPTION 'synthetic cheque audit failure'; END IF;
        RETURN NEW; END; $$ LANGUAGE plpgsql").execute(&pool).await.unwrap();
    sqlx::query("CREATE TRIGGER zz_fail_cheque_reservation_audit BEFORE INSERT ON host_security_audit_events
        FOR EACH ROW EXECUTE FUNCTION fail_cheque_reservation_audit()").execute(&pool).await.unwrap();
    let command=ChequeReservationCommand{
        company:f.invoice.company,cheque_id:Uuid::new_v4(),command_id:Uuid::new_v4(),
        contact:f.customer,date:f.invoice.date,total_rial:50_000,instrument:test_instrument("CHQ-500001"),
        allocations:vec![ChequeReservationAllocation{source_ledger_id:source,amount_rial:50_000}],
    };
    match reserve_incoming_cheque_receivables(&pool,&actor,&command,&test_keyring_v1()).await {
        Err(ChequeReservationError::Database(sqlx::Error::Database(error))) =>
            assert!(error.message().contains("synthetic cheque audit failure"),"{error}"),
        other => panic!("expected audit failure rollback: {other:?}"),
    }
    assert_eq!(count(&pool,f.invoice.company,"incoming_cheque_reservations").await,0);
    assert_eq!(count(&pool,f.invoice.company,"incoming_cheque_reservation_allocations").await,0);
    assert_eq!(count(&pool,f.invoice.company,"treasury_source_totals").await,0);
    sqlx::query("DROP TRIGGER zz_fail_cheque_reservation_audit ON host_security_audit_events").execute(&pool).await.unwrap();
    sqlx::query("DROP FUNCTION fail_cheque_reservation_audit()").execute(&pool).await.unwrap();
    reserve_incoming_cheque_receivables(&pool,&actor,&command,&test_keyring_v1()).await.unwrap();
    let totals:(i64,i64,i64)=sqlx::query_as(
        "SELECT settled_rial,cheque_reserved_rial,cheque_cleared_rial
         FROM treasury_source_totals WHERE company_id=$1 AND source_ledger_id=$2"
    ).bind(f.invoice.company).bind(source).fetch_one(&pool).await.unwrap();
    assert_eq!(totals,(0,50_000,0));
}


#[sqlx::test(migrations="./migrations")]
async fn instrument_hmac_normalization_and_retained_key_versions_prevent_duplicates(pool:PgPool){
    let f=sale_fixture(&pool,5_000).await;
    let (sales_actor,_)=common::actor_for_company(&pool,f.invoice.company,"accountant","sales.post").await;
    post_sales_invoice_with_tax_policy(&pool,&sales_actor,&f.invoice,&tax_codes()).await.unwrap();
    let source=original_ledger(&pool,f.invoice.company,f.invoice.id).await;
    let (actor,_)=common::actor_for_company(&pool,f.invoice.company,"cashier","treasury.receive").await;
    let first=ChequeReservationCommand{
        company:f.invoice.company,cheque_id:Uuid::new_v4(),command_id:Uuid::new_v4(),
        contact:f.customer,date:f.invoice.date,total_rial:40_000,
        allocations:vec![ChequeReservationAllocation{source_ledger_id:source,amount_rial:40_000}],
        instrument:test_instrument("chq-40-0001"),
    };
    let keys_v1=test_keyring_v1();
    reserve_incoming_cheque_receivables(&pool,&actor,&first,&keys_v1).await.unwrap();

    let rotated_keys=[
        InstrumentKey{version:1,secret:&TEST_CHEQUE_KEY_V1},
        InstrumentKey{version:2,secret:&TEST_CHEQUE_KEY_V2},
    ];
    let duplicate=ChequeReservationCommand{
        company:f.invoice.company,cheque_id:Uuid::new_v4(),command_id:Uuid::new_v4(),
        contact:f.customer,date:f.invoice.date,total_rial:30_000,
        allocations:vec![ChequeReservationAllocation{source_ledger_id:source,amount_rial:30_000}],
        instrument:ChequeInstrumentIdentity{
            bank_code:"01".into(),branch_code:"00201".into(),
            serial_number:"CHQ400001".into(),drawer_account_number:"001234567890".into(),
        },
    };
    assert!(matches!(
        reserve_incoming_cheque_receivables(&pool,&actor,&duplicate,&rotated_keys).await,
        Err(ChequeReservationError::InstrumentDuplicate)
    ));
    let versions:Vec<i32>=sqlx::query_scalar(
        "SELECT key_version FROM incoming_cheque_instrument_fingerprints
         WHERE company_id=$1 AND cheque_id=$2 ORDER BY key_version"
    ).bind(f.invoice.company).bind(first.cheque_id).fetch_all(&pool).await.unwrap();
    assert_eq!(versions,vec![1]);
}

#[sqlx::test(migrations="./migrations")]
async fn idempotent_replay_survives_keyring_rotation_when_old_key_is_retained(pool:PgPool){
    let f=sale_fixture(&pool,5_000).await;
    let (sales_actor,_)=common::actor_for_company(&pool,f.invoice.company,"accountant","sales.post").await;
    post_sales_invoice_with_tax_policy(&pool,&sales_actor,&f.invoice,&tax_codes()).await.unwrap();
    let source=original_ledger(&pool,f.invoice.company,f.invoice.id).await;
    let (actor,_)=common::actor_for_company(&pool,f.invoice.company,"cashier","treasury.receive").await;
    let command=ChequeReservationCommand{
        company:f.invoice.company,cheque_id:Uuid::new_v4(),command_id:Uuid::new_v4(),
        contact:f.customer,date:f.invoice.date,total_rial:20_000,
        allocations:vec![ChequeReservationAllocation{source_ledger_id:source,amount_rial:20_000}],
        instrument:test_instrument("CHQ-200001"),
    };
    let keys_v1=test_keyring_v1();
    reserve_incoming_cheque_receivables(&pool,&actor,&command,&keys_v1).await.unwrap();
    let rotated=[InstrumentKey{version:1,secret:&TEST_CHEQUE_KEY_V1},InstrumentKey{version:2,secret:&TEST_CHEQUE_KEY_V2}];
    let replay=reserve_incoming_cheque_receivables(&pool,&actor,&command,&rotated).await.unwrap();
    assert!(replay.replayed);
}


#[sqlx::test(migrations="./migrations")]
async fn missing_persisted_key_version_fails_closed_before_reserving_duplicate_instrument(pool:PgPool){
    let f=sale_fixture(&pool,5_000).await;
    let (sales_actor,_)=common::actor_for_company(&pool,f.invoice.company,"accountant","sales.post").await;
    post_sales_invoice_with_tax_policy(&pool,&sales_actor,&f.invoice,&tax_codes()).await.unwrap();
    let source=original_ledger(&pool,f.invoice.company,f.invoice.id).await;
    let (actor,_)=common::actor_for_company(&pool,f.invoice.company,"cashier","treasury.receive").await;

    let first=ChequeReservationCommand{
        company:f.invoice.company,cheque_id:Uuid::new_v4(),command_id:Uuid::new_v4(),
        contact:f.customer,date:f.invoice.date,total_rial:20_000,
        allocations:vec![ChequeReservationAllocation{source_ledger_id:source,amount_rial:20_000}],
        instrument:test_instrument("CHQ-200001"),
    };
    reserve_incoming_cheque_receivables(&pool,&actor,&first,&test_keyring_v1()).await.unwrap();

    // Simulate a rotated/incomplete runtime that has only v2 while v1 fingerprints remain stored.
    let keyring_v2=[InstrumentKey{version:2,secret:&TEST_CHEQUE_KEY_V2}];
    let duplicate=ChequeReservationCommand{
        company:f.invoice.company,cheque_id:Uuid::new_v4(),command_id:Uuid::new_v4(),
        contact:f.customer,date:f.invoice.date,total_rial:20_000,
        allocations:vec![ChequeReservationAllocation{source_ledger_id:source,amount_rial:20_000}],
        instrument:test_instrument("CHQ-200001"),
    };
    assert!(matches!(
        reserve_incoming_cheque_receivables(&pool,&actor,&duplicate,&keyring_v2).await,
        Err(ChequeReservationError::InvalidKeyring)
    ));
    assert_eq!(count(&pool,f.invoice.company,"incoming_cheque_reservations").await,1);
    assert_eq!(count(&pool,f.invoice.company,"incoming_cheque_reservation_allocations").await,1);
    let totals:(i64,i64,i64)=sqlx::query_as(
        "SELECT settled_rial,cheque_reserved_rial,cheque_cleared_rial
         FROM treasury_source_totals WHERE company_id=$1 AND source_ledger_id=$2"
    ).bind(f.invoice.company).bind(source).fetch_one(&pool).await.unwrap();
    assert_eq!(totals,(0,20_000,0));
    let versions:Vec<i32>=sqlx::query_scalar(
        "SELECT key_version FROM incoming_cheque_instrument_fingerprints
         WHERE company_id=$1 ORDER BY key_version"
    ).bind(f.invoice.company).fetch_all(&pool).await.unwrap();
    assert_eq!(versions,vec![1]);
}


#[sqlx::test(migrations="./migrations")]
async fn cheque_reservation_uses_historical_receivable_after_mapping_change(pool:PgPool){
    let f=sale_fixture(&pool,5_000).await;
    let company=f.invoice.company;
    let (sales_actor,_)=common::actor_for_company(&pool,company,"accountant","sales.post").await;
    let posted=post_sales_invoice_with_tax_policy(&pool,&sales_actor,&f.invoice,&tax_codes()).await.unwrap();
    assert_eq!(posted.total_rial,126_000);
    let historic:Uuid=sqlx::query_scalar(
        "SELECT account_id FROM sales_invoice_account_snapshots
         WHERE company_id=$1 AND invoice_id=$2 AND role='receivable'"
    ).bind(company).bind(f.invoice.id).fetch_one(&pool).await.unwrap();

    let replacement=Uuid::new_v4();
    let replacement_code=format!("new_ar_cheque_{}",replacement.simple());
    sqlx::query("INSERT INTO accounts(company_id,id,code,name) VALUES($1,$2,$3,'New AR for cheque')")
        .bind(company).bind(replacement).bind(replacement_code).execute(&pool).await.unwrap();
    sqlx::query("UPDATE sales_account_mappings SET account_id=$2 WHERE company_id=$1 AND role='receivable'")
        .bind(company).bind(replacement).execute(&pool).await.unwrap();

    let source=original_ledger(&pool,company,f.invoice.id).await;
    let (actor,_)=common::actor_for_company(&pool,company,"cashier","treasury.receive").await;
    let command=ChequeReservationCommand{
        company,cheque_id:Uuid::new_v4(),command_id:Uuid::new_v4(),contact:f.customer,
        date:f.invoice.date,total_rial:26_000,
        allocations:vec![ChequeReservationAllocation{source_ledger_id:source,amount_rial:26_000}],
        instrument:test_instrument("CHQ-HIST-001"),
    };
    reserve_incoming_cheque_receivables(&pool,&actor,&command,&test_keyring_v1()).await.unwrap();

    let actual:Uuid=sqlx::query_scalar(
        "SELECT control_account_id FROM incoming_cheque_reservation_allocations
         WHERE company_id=$1 AND cheque_id=$2"
    ).bind(company).bind(command.cheque_id).fetch_one(&pool).await.unwrap();
    assert_eq!(actual,historic);
    assert_ne!(actual,replacement);
    let current_mapping:Uuid=sqlx::query_scalar(
        "SELECT account_id FROM sales_account_mappings WHERE company_id=$1 AND role='receivable'"
    ).bind(company).fetch_one(&pool).await.unwrap();
    assert_eq!(current_mapping,replacement);

    let totals:(i64,i64,i64,i64)=sqlx::query_as(
        "SELECT face_rial,settled_rial,cheque_reserved_rial,cheque_cleared_rial
         FROM treasury_source_totals WHERE company_id=$1 AND source_ledger_id=$2"
    ).bind(company).bind(source).fetch_one(&pool).await.unwrap();
    assert_eq!(totals,(126_000,0,26_000,0));
    let journals:i64=sqlx::query_scalar("SELECT count(*) FROM journal_entries WHERE company_id=$1")
        .bind(company).fetch_one(&pool).await.unwrap();
    assert_eq!(journals,1,"reservation must not create a cheque journal");
}
