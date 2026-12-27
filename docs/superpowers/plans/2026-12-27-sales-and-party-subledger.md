# Sales, COGS and Party Subledger — Implementation Plan

> Execution is restricted to this feature branch and synthetic PostgreSQL fixtures. Keep PR draft; no merge or release.

## Task 1 — Shared immutable party ledger

**Files:** create migration `0018_party_ledger_entries.sql`; modify `purchase_invoice.rs`; extend `purchase_invoice_transactions.rs`.

- [x] Add company-scoped append-only party ledger entries with normalized customer/supplier balances.
- [x] Backfill existing purchase receipts and invoices before installing insert guards; fail on ambiguous source/journal reuse.
- [x] Enforce contact role, active state, journal scope/date and source invoice identity.
- [x] Add deferred purchase verification: exactly one supplier credit equal to purchase total.
- [x] Write supplier credit inside both the legacy single-line purchase and multi-line invoice transactions.
- [x] Add exact amount, replay, immutability and rollback tests.

## Task 2 — Sales relational schema and source reconciliation

**Files:** create migration `0019_sales_invoices.sql`.

- [x] Add sales account mappings and immutable posting-time account snapshots.
- [x] Add sales invoice, lines, command/idempotency and sequence tables.
- [x] Add immutable per-line effective-dated tax snapshots.
- [x] Add invoice/line/command immutability and source-stock guards.
- [x] Add deferred sales verifier for tax group rounding, account-role journal reconciliation, stock line reconciliation and customer party ledger.
- [x] Add fault-injection tests for wrong account destination, wrong stock cost/quantity and missing party event.

## Task 3 — Atomic sales posting domain command

**Files:** create `src/sales_invoice.rs`; modify `src/lib.rs`.

- [x] Resolve one company-scoped tax rule per line by invoice business date.
- [x] Hash all commercial fields and ordered tax codes for idempotent replay.
- [x] Validate customer, warehouse, products and sales account mappings.
- [x] Issue tracked stock in deterministic product order and snapshot weighted-average COGS per line.
- [x] Post receivable, goods/service revenue, output VAT, COGS and inventory journal lines.
- [x] Persist sales invoice lines, tax snapshots, party ledger debit, command and sequence in the same transaction.
- [x] Ensure every late failure rolls back every write.

## Task 4 — End-to-end evidence and documentation

**Files:** create `tests/sales_invoice_transactions.rs`; modify `host-tax-quality.yml` to run on this branch; update parity map and plan.

- [x] Test mixed goods/services and tax, exact journal and party balances.
- [x] Test same-key concurrent retries, changed-payload conflict and cross-company rejection.
- [x] Test insufficient stock and injected late-write failure rollback.
- [x] Test sealed source immutability and database reconciliation.
- [x] Run full Host suite, backup/restore and Clippy on PostgreSQL 16 and 18 for the fault-injection-test SHA.
- [x] Record exact SHA/run evidence and remaining limits.

**Final verification:** code/test SHA `e8637c54ebd6ac1e594dfbfd60e3ffed663a4adc` passed full Host, PostgreSQL 16/18, backup/restore and Clippy in run `52066644175`. Final branch head `386587b71701333a17a0a31106ca7f4b49ecc86d` contains documentation-only follow-ups and passed the same workflow in run `52067015881`. Remaining limitations are listed in the parity map and PR #207.

## Stop conditions

Do not expose an API route or Client workflow until user identity, company membership, role-based authorization, audit actor attribution, safe secret storage and API threat model are implemented and reviewed. No settlement/return/refund behavior is implied by this plan.
