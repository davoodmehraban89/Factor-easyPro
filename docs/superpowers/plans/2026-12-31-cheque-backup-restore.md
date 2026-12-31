# Incoming Cheque Backup/Restore Verification Implementation Plan

> **For agentic workers:** Execute this plan on the isolated GitHub branch `test/issue-214-cheque-backup-restore`. Keep the work Draft; do not merge or publish.

**Goal:** Prove that a synthetic incoming-cheque reservation, its immutable allocations, HMAC fingerprints, audit event and shared receivable projection survive PostgreSQL backup/restore and reconcile on the restored database.

**Architecture:** Extend the existing disposable-database verification script rather than add a second backup path. Create one fully valid synthetic customer sales invoice and one reservation using the same schema invariants as the Host integration tests; dump and restore the whole database; compare the source and restored rows and assert the cheque-specific financial and privacy invariants. Add this branch to the existing push-triggered quality workflow.

**Tech Stack:** PostgreSQL 16/18, Bash, psql, pg_dump/pg_restore, existing SQL migrations.

**Spec:** `docs/superpowers/specs/2026-12-30-incoming-cheque-reservations.md` and Issue #214.

## Global Constraints

- Use only disposable CI databases and synthetic fixtures.
- Do not edit or rewrite migrations 0023/0024.
- Keep the cheque slice reservation-only; do not add journal posting, lifecycle transitions, HTTP routes or UI.
- Preserve the existing supplier-payment backup/restore checks.
- No raw bank, branch, cheque serial or drawer-account values may be stored; persist only the masked suffix and versioned 32-byte HMAC fingerprint.
- Keep the follow-on PR Draft and stacked on PR #215; no merge or release.

## Review Focus

- Missing reservation row after restore must fail the script.
- Allocation total and shared source projection must reconcile exactly after restore.
- HMAC key version and 32-byte fingerprint must survive unchanged.
- Masked instrument display must survive; raw identity columns must not exist.
- Existing supplier settlement balances, journal totals and document sequences must remain correct after adding the customer fixture.

---

### Task 1: Add a synthetic cheque restore fixture and exact reconciliation

**Files:**
- Modify: `host-service/scripts/verify-backup-restore.sh`
- Modify: `.github/workflows/host-tax-quality.yml`

**Interfaces:**
- Consumes: migrations 0019–0024; the existing synthetic company, actor and PostgreSQL backup/restore flow.
- Produces: a CI assertion that one 40,000-rial cheque reservation against a 100,000-rial original customer invoice survives restore with one allocation, one version-1 HMAC fingerprint, one matching audit event and projection values `100000|0|40000|0`.

- [ ] **Step 1: Write the failing restore assertion first.** After `pg_restore`, assert that the restored database contains exactly one row in `incoming_cheque_reservations`; emit `cheque reservation missing after restore` on failure.
- [ ] **Step 2: Enable the isolated branch's push CI.** Add `test/issue-214-cheque-backup-restore` to the workflow's branch filter and push the assertion-only commit.
- [ ] **Step 3: Verify RED on the exact branch SHA.** The PostgreSQL 16/18 backup/restore job must fail specifically with `cheque reservation missing after restore`, not because of a SQL or workflow setup error.
- [ ] **Step 4: Add the synthetic customer invoice and reservation fixture.** Use a single exempt service line, a balanced receivable/revenue journal, immutable invoice snapshots and party-ledger entry; then create a sealed 40,000-rial reservation, one 32-byte version-1 fingerprint, masked value `****0001`, and the matching `treasury.cheque_reserved` audit event in the same transaction.
- [ ] **Step 5: Compare all cheque and supporting rows.** Add `sales_invoices`, `sales_invoice_lines`, `sales_invoice_commands`, `sales_invoice_account_snapshots`, `sales_invoice_sequences`, `sales_account_mappings`, `tax_rules`, `party_ledger_balances`, `incoming_cheque_reservations`, `incoming_cheque_reservation_allocations` and `incoming_cheque_instrument_fingerprints` to the source/destination row comparison.
- [ ] **Step 6: Assert restored invariants.** Check one header, one allocation, one fingerprint, the masked value, key version 1, 32-byte fingerprint, the original receivable face, reserved amount 40,000, cleared amount 0, and one matching audit event. Assert that raw instrument identity columns are absent from the reservation table.
- [ ] **Step 7: Preserve existing fixture expectations.** Filter the existing supplier-balance and supplier-source assertions by supplier role/source type; update the balanced journal total, journal count and document sequence for the additional synthetic sales invoice.
- [ ] **Step 8: Run the complete workflow on PostgreSQL 16 and 18.** Expected: Host integration suite, backup/restore reconciliation, Clippy and tax math all succeed on the exact final SHA.
- [ ] **Step 9: Commit the verified change and open the follow-on Draft PR based on `feat/issue-214-incoming-cheques`.** Record the exact SHA and actual Actions run URL in the PR and link it from PR #215.

## Final Review

- Review the full branch diff against the plan and Issue #214.
- Confirm only the workflow and backup/restore verification script changed (plus this plan).
- Confirm no migration, application posting path, HTTP route, main branch or production system changed.
- Record any unverified operational keyring-recovery requirement as a remaining gate, not as completed.
