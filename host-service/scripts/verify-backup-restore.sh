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
INSERT INTO journal_entries(id,company_id,document_number,business_date,description) VALUES
('00000000-0000-0000-0000-000000000004','00000000-0000-0000-0000-000000000001',1,'2026-12-26','Synthetic opening');
INSERT INTO journal_lines(id,company_id,journal_entry_id,account_id,debit_rial,credit_rial) VALUES
('00000000-0000-0000-0000-000000000005','00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000004','00000000-0000-0000-0000-000000000002',100000,0),
('00000000-0000-0000-0000-000000000006','00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000004','00000000-0000-0000-0000-000000000003',0,100000);
UPDATE journal_entries SET sealed=TRUE WHERE id='00000000-0000-0000-0000-000000000004';
UPDATE company_document_sequences SET next_number=2;
INSERT INTO idempotency_records(company_id,idempotency_key,request_hash,response_json)
VALUES ('00000000-0000-0000-0000-000000000001','synthetic-opening',repeat('a',64),'{"document_number":1}'::jsonb);
COMMIT;
SQL
pg_dump --format=custom --no-owner --no-acl "$src" > "$tmp/backup.dump"
pg_restore --exit-on-error --single-transaction --no-owner --no-acl --dbname="$dst" "$tmp/backup.dump"
for table in companies fiscal_periods accounts journal_entries journal_lines company_document_sequences idempotency_records; do
  for side in src dst; do
    psql "${!side}" -X -At -v ON_ERROR_STOP=1 -c "SELECT row_to_json(t)::text FROM $table t ORDER BY row_to_json(t)::text" > "$tmp/$side-$table"
  done
  diff -u "$tmp/src-$table" "$tmp/dst-$table"
done
[[ "$(psql "$dst" -X -At -c 'SELECT sum(debit_rial),sum(credit_rial),count(*) FROM journal_lines')" == '100000|100000|2' ]]
echo "Backup restore reconciliation passed"

# Verify restored constraints still reject unbalanced postings.
if psql "$dst" -X -v ON_ERROR_STOP=1 <<'SQL'
INSERT INTO journal_entries(id,company_id,document_number,business_date,description)
VALUES ('00000000-0000-0000-0000-000000000007','00000000-0000-0000-0000-000000000001',2,'2026-12-26','Invalid empty posting');
SQL
then
  echo "Restored database accepted an invalid posting" >&2
  exit 1
fi
[[ "$(psql "$dst" -X -At -c 'SELECT count(*) FROM journal_entries')" == '1' ]]
[[ "$(psql "$dst" -X -At -c 'SELECT next_number FROM company_document_sequences')" == '2' ]]
echo "Restored financial constraints and sequence verified"
