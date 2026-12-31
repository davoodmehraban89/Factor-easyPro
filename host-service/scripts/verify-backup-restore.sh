#!/usr/bin/env bash
set -euo pipefail
: "${DATABASE_URL:?DATABASE_URL required}"
# CI-only disposable databases; never operate on the configured source database.
[[ "$DATABASE_URL" == postgres://postgres:postgres@localhost:5432/factor_host_test ]] || { echo "Refusing non-CI database"; exit 1; }
suffix="$(date +%s)_$$"
source_db="factor_backup_src_$suffix"
restore_db="factor_backup_dst_$suffix"
export PGPASSWORD=postgres
tmp="$(mktemp -d)"
cleanup() {
  dropdb -h localhost -U postgres --if-exists "$source_db" || true
  dropdb -h localhost -U postgres --if-exists "$restore_db" || true
  rm -rf "$tmp"
}
trap cleanup EXIT
createdb -h localhost -U postgres "$source_db"
createdb -h localhost -U postgres "$restore_db"
src="postgres://postgres:postgres@localhost:5432/$source_db"
dst="postgres://postgres:postgres@localhost:5432/$restore_db"
for migration in host-service/migrations/*.sql; do
  # Match SQLx transactional migrations, including transaction-scoped DDL locks.
  psql "$src" -X --single-transaction -v ON_ERROR_STOP=1 -f "$migration"
done
psql "$src" -X -v ON_ERROR_STOP=1 <<'SQL'
BEGIN;
INSERT INTO companies(id,name) VALUES ('00000000-0000-0000-0000-000000000001','Synthetic company');
INSERT INTO fiscal_periods(company_id,id,name,starts_on,ends_on) VALUES ('00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000008','Synthetic period','2026-01-01','2026-12-31');
INSERT INTO accounts(id,company_id,code,name) VALUES
('00000000-0000-0000-0000-000000000002','00000000-0000-0000-0000-000000000001','101','Cash'),
('00000000-0000-0000-0000-000000000003','00000000-0000-0000-0000-000000000001','301','Capital');
-- Non-login synthetic fixture; never a production credential.
INSERT INTO host_users(id,username,password_hash) VALUES ('00000000-0000-0000-0000-000000000009','backup_fixture','$argon2id$synthetic-non-login-fixture');
INSERT INTO company_memberships(company_id,user_id,role_key) VALUES ('00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000009','owner');
INSERT INTO journal_entries(id,company_id,document_number,business_date,description,actor_user_id) VALUES
('00000000-0000-0000-0000-000000000004','00000000-0000-0000-0000-000000000001',1,'2026-12-26','Synthetic opening','00000000-0000-0000-0000-000000000009');
INSERT INTO journal_lines(id,company_id,journal_entry_id,account_id,debit_rial,credit_rial) VALUES
('00000000-0000-0000-0000-000000000005','00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000004','00000000-0000-0000-0000-000000000002',100000,0),
('00000000-0000-0000-0000-000000000006','00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000004','00000000-0000-0000-0000-000000000003',0,100000);
UPDATE journal_entries SET sealed=TRUE WHERE id='00000000-0000-0000-0000-000000000004';
INSERT INTO host_security_audit_events(id,company_id,actor_user_id,event_type,request_id,target_type,target_id,journal_entry_id) VALUES ('00000000-0000-0000-0000-000000000010','00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000009','financial.journal_posted','00000000-0000-0000-0000-000000000011','journal_entry','00000000-0000-0000-0000-000000000004','00000000-0000-0000-0000-000000000004');
UPDATE company_document_sequences SET next_number=2;
INSERT INTO idempotency_records(company_id,idempotency_key,request_hash,response_json)
VALUES ('00000000-0000-0000-0000-000000000001','synthetic-opening',repeat('a',64),'{"document_number":1}'::jsonb);
-- Populate an actual allocated supplier payment and its original purchase.
DO $fixture$
DECLARE
    c UUID:='00000000-0000-0000-0000-000000000001';
    actor UUID:='00000000-0000-0000-0000-000000000009';
    cash UUID:='00000000-0000-0000-0000-000000000002';
    stock_account UUID:=gen_random_uuid();
    payable UUID:=gen_random_uuid();
    supplier UUID:=gen_random_uuid();
    warehouse UUID:=gen_random_uuid();
    product UUID:=gen_random_uuid();
    purchase_id UUID:=gen_random_uuid();
    purchase_journal UUID:=gen_random_uuid();
    source_ledger UUID:=gen_random_uuid();
    payment_id UUID:=gen_random_uuid();
    payment_journal UUID:=gen_random_uuid();
    payment_ledger UUID:=gen_random_uuid();
BEGIN
    INSERT INTO accounts(company_id,id,code,name) VALUES
        (c,stock_account,'103','Inventory'),(c,payable,'201','Payable');
    INSERT INTO contacts(company_id,id,name,role) VALUES(c,supplier,'Synthetic supplier','supplier');
    INSERT INTO warehouses(company_id,id,name) VALUES(c,warehouse,'Synthetic warehouse');
    INSERT INTO products(company_id,id,name) VALUES(c,product,'Synthetic product');
    INSERT INTO treasury_liquidity_accounts(company_id,account_id,kind) VALUES(c,cash,'cash');
    INSERT INTO journal_entries(company_id,id,document_number,business_date,description,actor_user_id)
        VALUES(c,purchase_journal,2,'2026-12-26','Synthetic purchase',actor);
    INSERT INTO journal_lines(id,company_id,journal_entry_id,account_id,debit_rial,credit_rial) VALUES
        (gen_random_uuid(),c,purchase_journal,stock_account,100000,0),
        (gen_random_uuid(),c,purchase_journal,payable,0,100000);
    UPDATE journal_entries SET sealed=true WHERE company_id=c AND id=purchase_journal;
    INSERT INTO inventory_balances(company_id,warehouse_id,product_id,quantity_milli,value_rial)
        VALUES(c,warehouse,product,2500,100000);
    INSERT INTO stock_movements(company_id,id,warehouse_id,product_id,direction,quantity_milli,cost_rial,reference_type,reference_id,business_date,actor_user_id)
        VALUES(c,gen_random_uuid(),warehouse,product,'in',2500,100000,'purchase_receipt',purchase_id::text,'2026-12-26',actor);
    INSERT INTO purchase_receipts(company_id,id,supplier_id,warehouse_id,product_id,business_date,quantity_milli,cost_rial,journal_entry_id,actor_user_id)
        VALUES(c,purchase_id,supplier,warehouse,product,'2026-12-26',2500,100000,purchase_journal,actor);
    INSERT INTO purchase_receipt_account_snapshots(company_id,receipt_id,role,account_id)
        VALUES(c,purchase_id,'inventory',stock_account),(c,purchase_id,'payable',payable);
    INSERT INTO party_ledger_entries(company_id,id,contact_id,party_role,source_type,source_id,business_date,journal_entry_id,debit_rial,credit_rial,actor_user_id)
        VALUES(c,source_ledger,supplier,'supplier','purchase_receipt',purchase_id,'2026-12-26',purchase_journal,0,100000,actor);
    INSERT INTO journal_entries(company_id,id,document_number,business_date,description,actor_user_id)
        VALUES(c,payment_journal,3,'2026-12-26','Synthetic supplier payment',actor);
    INSERT INTO journal_lines(id,company_id,journal_entry_id,account_id,debit_rial,credit_rial) VALUES
        (gen_random_uuid(),c,payment_journal,payable,40000,0),
        (gen_random_uuid(),c,payment_journal,cash,0,40000);
    UPDATE journal_entries SET sealed=true WHERE company_id=c AND id=payment_journal;
    INSERT INTO treasury_settlement_commands(company_id,id,request_hash)
        VALUES(c,payment_id,repeat('b',64));
    INSERT INTO treasury_settlements(company_id,id,contact_id,party_role,liquidity_account_id,business_date,journal_entry_id,total_rial,actor_user_id)
        VALUES(c,payment_id,supplier,'supplier',cash,'2026-12-26',payment_journal,40000,actor);
    INSERT INTO treasury_settlement_allocations(company_id,settlement_id,source_ledger_id,control_account_id,amount_rial)
        VALUES(c,payment_id,source_ledger,payable,40000);
    INSERT INTO party_ledger_entries(company_id,id,contact_id,party_role,source_type,source_id,business_date,journal_entry_id,debit_rial,credit_rial,actor_user_id)
        VALUES(c,payment_ledger,supplier,'supplier','treasury_settlement',payment_id,'2026-12-26',payment_journal,40000,0,actor);
    INSERT INTO host_security_audit_events(id,company_id,actor_user_id,event_type,request_id,target_type,target_id,journal_entry_id)
        VALUES(gen_random_uuid(),c,actor,'financial.settlement_posted',gen_random_uuid(),'treasury_settlement',payment_id,payment_journal);
    UPDATE treasury_settlements SET sealed=true WHERE company_id=c AND id=payment_id;
    UPDATE company_document_sequences SET next_number=4 WHERE company_id=c;
END;
$fixture$;

-- Add a complete synthetic customer sale and a reservation-only incoming cheque.
-- This exercises the same immutable invoice, actor, audit and allocation guards
-- used by the Host service without posting a cheque journal entry.
DO $cheque_fixture$
DECLARE
    c UUID:='00000000-0000-0000-0000-000000000001';
    actor UUID:='00000000-0000-0000-0000-000000000009';
    customer UUID:='00000000-0000-0000-0000-000000000012';
    warehouse UUID:='00000000-0000-0000-0000-000000000013';
    service_product UUID:='00000000-0000-0000-0000-000000000014';
    sales_journal UUID:='00000000-0000-0000-0000-000000000015';
    invoice UUID:='00000000-0000-0000-0000-000000000016';
    source_ledger UUID:='00000000-0000-0000-0000-000000000017';
    cheque UUID:='00000000-0000-0000-0000-000000000018';
    command_uuid UUID:='00000000-0000-0000-0000-000000000019';
    receivable UUID:='00000000-0000-0000-0000-000000000020';
    goods_revenue UUID:='00000000-0000-0000-0000-000000000021';
    service_revenue UUID:='00000000-0000-0000-0000-000000000022';
    output_vat UUID:='00000000-0000-0000-0000-000000000023';
    cogs UUID:='00000000-0000-0000-0000-000000000024';
    inventory UUID:='00000000-0000-0000-0000-000000000025';
    tax_rule UUID:='00000000-0000-0000-0000-000000000026';
BEGIN
    INSERT INTO contacts(company_id,id,name,role)
        VALUES(c,customer,'Synthetic customer','customer');
    INSERT INTO warehouses(company_id,id,name)
        VALUES(c,warehouse,'Synthetic sales warehouse');
    INSERT INTO products(company_id,id,code,name,unit_label,track_inventory,active_for_sale,active_for_purchase)
        VALUES(c,service_product,'CHEQUE-SVC','Synthetic service','unit',FALSE,TRUE,FALSE);
    INSERT INTO accounts(company_id,id,code,name) VALUES
        (c,receivable,'110','Synthetic receivable'),
        (c,goods_revenue,'401','Synthetic goods revenue'),
        (c,service_revenue,'402','Synthetic service revenue'),
        (c,output_vat,'203','Synthetic output VAT'),
        (c,cogs,'501','Synthetic COGS'),
        (c,inventory,'111','Synthetic sales inventory');
    INSERT INTO sales_account_mappings(company_id,role,account_id) VALUES
        (c,'receivable',receivable),
        (c,'goods_revenue',goods_revenue),
        (c,'service_revenue',service_revenue),
        (c,'output_vat',output_vat),
        (c,'cogs',cogs),
        (c,'inventory',inventory);
    INSERT INTO tax_rules(company_id,id,code,version,effective_from,effective_to,rate_bps,classification,legal_reference)
        VALUES(c,tax_rule,'EXEMPT',1,'2026-01-01','2027-01-01',0,'exempt','Synthetic test exemption; not legal advice');
    INSERT INTO sales_invoice_sequences(company_id,next_number) VALUES(c,2);

    INSERT INTO journal_entries(company_id,id,document_number,business_date,description,actor_user_id)
        VALUES(c,sales_journal,4,'2026-12-26','Synthetic customer sale',actor);
    INSERT INTO journal_lines(id,company_id,journal_entry_id,account_id,debit_rial,credit_rial) VALUES
        (gen_random_uuid(),c,sales_journal,receivable,100000,0),
        (gen_random_uuid(),c,sales_journal,service_revenue,0,100000);
    UPDATE journal_entries SET sealed=true WHERE company_id=c AND id=sales_journal;

    INSERT INTO sales_invoice_commands(company_id,id,request_hash)
        VALUES(c,invoice,repeat('c',64));
    INSERT INTO sales_invoices(
        company_id,id,number,customer_id,customer_name,warehouse_id,business_date,journal_entry_id,
        subtotal_rial,discount_rial,net_rial,vat_rial,total_rial,cogs_total_rial,tax_policy_mode,actor_user_id
    ) VALUES(
        c,invoice,1,customer,'Synthetic customer',warehouse,'2026-12-26',sales_journal,
        100000,0,100000,0,100000,0,'effective_dated',actor
    );
    INSERT INTO sales_invoice_lines(
        company_id,invoice_id,position,product_id,product_name,unit_label,track_inventory,
        quantity_milli,unit_price_rial,gross_rial,line_discount_rial,net_rial,inventory_cost_rial,
        tax_rule_id,tax_code_snapshot,tax_rule_version_snapshot,tax_effective_from_snapshot,
        tax_effective_to_snapshot,tax_rate_bps_snapshot,tax_classification_snapshot,
        tax_legal_reference_snapshot,tax_base_rial,tax_rial
    ) VALUES(
        c,invoice,1,service_product,'Synthetic service','unit',FALSE,
        1000,100000,100000,0,100000,0,
        tax_rule,'EXEMPT',1,'2026-01-01','2027-01-01',0,'exempt',
        'Synthetic test exemption; not legal advice',100000,0
    );
    INSERT INTO party_ledger_entries(
        company_id,id,contact_id,party_role,source_type,source_id,business_date,
        journal_entry_id,debit_rial,credit_rial,actor_user_id
    ) VALUES(c,source_ledger,customer,'customer','sales_invoice',invoice,'2026-12-26',sales_journal,100000,0,actor);
    UPDATE sales_invoices SET sealed=true WHERE company_id=c AND id=invoice;
    INSERT INTO host_security_audit_events(
        id,company_id,actor_user_id,event_type,request_id,target_type,target_id,journal_entry_id
    ) VALUES
        (gen_random_uuid(),c,actor,'financial.journal_posted',gen_random_uuid(),'journal_entry',sales_journal,sales_journal),
        (gen_random_uuid(),c,actor,'financial.party_ledger_posted',gen_random_uuid(),'party_ledger_entry',source_ledger,sales_journal),
        (gen_random_uuid(),c,actor,'financial.sales_invoice_posted',gen_random_uuid(),'sales_invoice',invoice,sales_journal);

    INSERT INTO incoming_cheque_reservations(
        company_id,cheque_id,command_id,contact_id,business_date,total_rial,
        actor_user_id,request_hash,instrument_masked,sealed
    ) VALUES(c,cheque,command_uuid,customer,'2026-12-26',40000,actor,repeat('d',64),'****0001',FALSE);
    INSERT INTO incoming_cheque_reservation_allocations(
        company_id,cheque_id,source_ledger_id,control_account_id,amount_rial
    ) VALUES(c,cheque,source_ledger,receivable,40000);
    INSERT INTO incoming_cheque_instrument_fingerprints(company_id,cheque_id,key_version,fingerprint)
        VALUES(c,cheque,1,decode(repeat('ab',32),'hex'));
    INSERT INTO host_security_audit_events(
        id,company_id,actor_user_id,event_type,request_id,target_type,target_id,journal_entry_id
    ) VALUES(
        gen_random_uuid(),c,actor,'treasury.cheque_reserved',gen_random_uuid(),
        'incoming_cheque_reservation',cheque,NULL
    );
    UPDATE incoming_cheque_reservations SET sealed=true WHERE company_id=c AND cheque_id=cheque;
    UPDATE company_document_sequences SET next_number=5 WHERE company_id=c;
END;
$cheque_fixture$;
COMMIT;
SQL
pg_dump --format=custom --no-owner --no-acl "$src" > "$tmp/backup.dump"
pg_restore --exit-on-error --single-transaction --no-owner --no-acl --dbname="$dst" "$tmp/backup.dump"
if [[ "$(psql "$dst" -X -At -v ON_ERROR_STOP=1 -c 'SELECT count(*) FROM incoming_cheque_reservations')" != "1" ]]; then
  echo "cheque reservation missing after restore" >&2
  exit 1
fi
for table in companies fiscal_periods accounts journal_entries journal_lines company_document_sequences idempotency_records host_users host_roles host_permissions host_role_permissions company_memberships host_sessions host_security_audit_events contacts warehouses products inventory_balances stock_movements purchase_receipts purchase_receipt_account_snapshots party_ledger_entries party_ledger_balances sales_account_mappings sales_invoice_sequences sales_invoice_commands sales_invoices sales_invoice_lines sales_invoice_account_snapshots tax_rules treasury_liquidity_accounts treasury_settlements treasury_settlement_commands treasury_settlement_allocations treasury_source_totals incoming_cheque_reservations incoming_cheque_reservation_allocations incoming_cheque_instrument_fingerprints; do
  for side in src dst; do
    psql "${!side}" -X -At -v ON_ERROR_STOP=1 -c "SELECT row_to_json(t)::text FROM $table t ORDER BY row_to_json(t)::text" > "$tmp/$side-$table"
  done
  diff -u "$tmp/src-$table" "$tmp/dst-$table"
done
[[ "$(psql "$dst" -X -At -c 'SELECT sum(debit_rial),sum(credit_rial),count(*) FROM journal_lines')" == '340000|340000|8' ]]
[[ "$(psql "$dst" -X -At -c "SELECT balance_rial FROM party_ledger_balances WHERE party_role='supplier'")" == '60000' ]]
[[ "$(psql "$dst" -X -At -c "SELECT t.face_rial,t.settled_rial FROM treasury_source_totals t JOIN party_ledger_entries e ON e.company_id=t.company_id AND e.id=t.source_ledger_id WHERE e.source_type='purchase_receipt'")" == '100000|40000' ]]
[[ "$(psql "$dst" -X -At -c 'SELECT sum(amount_rial) FROM treasury_settlement_allocations')" == '40000' ]]
[[ "$(psql "$dst" -X -At -c 'SELECT count(*) FROM treasury_settlements WHERE sealed')" == '1' ]]
[[ "$(psql "$dst" -X -At -c 'SELECT quantity_milli,value_rial FROM inventory_balances')" == '2500|100000' ]]
[[ "$(psql "$dst" -X -At -c 'SELECT count(*) FROM incoming_cheque_reservations WHERE sealed')" == '1' ]]
[[ "$(psql "$dst" -X -At -c 'SELECT count(*) FROM incoming_cheque_reservation_allocations')" == '1' ]]
[[ "$(psql "$dst" -X -At -c 'SELECT count(*) FROM incoming_cheque_instrument_fingerprints')" == '1' ]]
[[ "$(psql "$dst" -X -At -c 'SELECT total_rial || chr(124) || command_id || chr(124) || request_hash || chr(124) || instrument_masked FROM incoming_cheque_reservations')" == "40000|00000000-0000-0000-0000-000000000019|$(printf 'd%.0s' {1..64})|****0001" ]]
[[ "$(psql "$dst" -X -At -c "SELECT amount_rial FROM incoming_cheque_reservation_allocations WHERE cheque_id='00000000-0000-0000-0000-000000000018'")" == '40000' ]]
[[ "$(psql "$dst" -X -At -c 'SELECT key_version || chr(124) || octet_length(fingerprint) FROM incoming_cheque_instrument_fingerprints')" == '1|32' ]]
[[ "$(psql "$dst" -X -At -c "SELECT t.face_rial || chr(124) || t.settled_rial || chr(124) || t.cheque_reserved_rial || chr(124) || t.cheque_cleared_rial FROM treasury_source_totals t JOIN party_ledger_entries e ON e.company_id=t.company_id AND e.id=t.source_ledger_id WHERE e.source_type='sales_invoice'")" == '100000|0|40000|0' ]]
[[ "$(psql "$dst" -X -At -c "SELECT count(*) FROM host_security_audit_events WHERE event_type='treasury.cheque_reserved' AND target_type='incoming_cheque_reservation' AND target_id='00000000-0000-0000-0000-000000000018' AND actor_user_id='00000000-0000-0000-0000-000000000009'")" == '1' ]]
[[ "$(psql "$dst" -X -At -c "SELECT count(*) FROM information_schema.columns WHERE table_schema='public' AND table_name='incoming_cheque_reservations' AND column_name IN ('bank_code','branch_code','serial_number','cheque_serial','drawer_account_number','account_number')")" == '0' ]]
[[ "$(psql "$dst" -X -At -c 'SELECT next_number FROM sales_invoice_sequences')" == '2' ]]
echo "Restored incoming-cheque reservation, allocations, fingerprint, audit and privacy invariants verified"
echo "Backup restore reconciliation passed, including treasury allocations and supplier balance"

# Verify restored constraints still reject unbalanced postings.
if psql "$dst" -X -v ON_ERROR_STOP=1 <<'SQL'
INSERT INTO journal_entries(id,company_id,document_number,business_date,description,actor_user_id)
VALUES ('00000000-0000-0000-0000-000000000007','00000000-0000-0000-0000-000000000001',5,'2026-12-26','Invalid empty posting','00000000-0000-0000-0000-000000000009');
SQL
then
  echo "Restored database accepted an invalid posting" >&2
  exit 1
fi
[[ "$(psql "$dst" -X -At -c 'SELECT count(*) FROM journal_entries')" == '4' ]]
[[ "$(psql "$dst" -X -At -c 'SELECT next_number FROM company_document_sequences')" == '5' ]]
echo "Restored financial constraints and sequence verified"

# Verify deferred reconciliation still works after restore, not just row equality.
if psql "$dst" -X -v ON_ERROR_STOP=1 -c 'UPDATE treasury_source_totals SET settled_rial=settled_rial+1'; then
  echo "Restored database accepted corrupted settlement projection" >&2
  exit 1
fi
[[ "$(psql "$dst" -X -At -c "SELECT t.settled_rial FROM treasury_source_totals t JOIN party_ledger_entries e ON e.company_id=t.company_id AND e.id=t.source_ledger_id WHERE e.source_type='purchase_receipt'")" == '40000' ]]
echo "Restored cash settlement reconciliation verified"

# The restored cheque reservation projection must also remain tied to its allocation.
if psql "$dst" -X -v ON_ERROR_STOP=1 -c 'UPDATE treasury_source_totals SET cheque_reserved_rial=cheque_reserved_rial+1 WHERE cheque_reserved_rial>0'; then
  echo "Restored database accepted corrupted cheque reservation projection" >&2
  exit 1
fi
[[ "$(psql "$dst" -X -At -c "SELECT t.cheque_reserved_rial FROM treasury_source_totals t JOIN party_ledger_entries e ON e.company_id=t.company_id AND e.id=t.source_ledger_id WHERE e.source_type='sales_invoice'")" == '40000' ]]
echo "Restored cheque reservation reconciliation verified"
