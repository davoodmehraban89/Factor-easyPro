# Effective-Dated Purchase Tax Integration Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox syntax for tracking.

**Goal:** Add a policy-driven purchase posting command that resolves effective-dated tax rules and stores immutable, auditable per-line tax snapshots.

**Architecture:** Keep the existing uniform-header-rate purchase command unchanged for legacy compatibility. Add a separate Host command using transaction-scoped rule resolution, integer line-tax calculations, and immutable snapshots in the same PostgreSQL transaction as the purchase, stock movements and journal. PostgreSQL deferred validation independently checks the snapshot and totals before commit.

**Tech Stack:** Rust 1.85, SQLx 0.8, PostgreSQL 16/18, Axum Host, integer IRR arithmetic.

**Spec:** `docs/superpowers/specs/2026-12-26-effective-dated-purchase-tax.md`

## Global Constraints
- Stored monetary amounts are integer IRR and must remain within the safe integer range.
- The backend is the source of truth for posted invoices, tax policy, stock and journal.
- Every financial command is atomic and idempotent.
- Company isolation is enforced by composite keys and foreign keys.
- Posted financial history is immutable; corrections use a new document/reversal.
- No statutory rate is hard-coded or seeded by this work.
- No production migration deployment, merge to `main`, release or write to the operational Aram system. SQL migrations in this work remain committed only to the draft feature branch.

## Review Focus
- Same command ID with reordered or changed tax codes must conflict rather than replay.
- A policy that expires on the invoice date is not effective on that date (half-open windows).
- Exempt and zero-rated classifications must remain distinct in the stored snapshot despite both having zero tax.
- A missing tax rule on any line must roll back all earlier reservations and writes.
- Equal fractional remainders must allocate deterministically by original invoice line position.

---

### Task 1: Persist tax snapshots on purchase lines

**Files:**
- Create: `host-service/migrations/0016_purchase_line_tax_snapshots.sql`
- Create: `host-service/migrations/0017_serialize_tax_rule_inserts.sql`
- Modify: `host-service/tests/purchase_invoice_transactions.rs`
- Modify: `host-service/migrations/0013_purchase_source_reconciliation.sql` (replace deferred verifier in a later migration only; do not rewrite an applied migration)

**Interfaces:**
- Consumes: `tax_rules(company_id,id,code,version,effective_from,effective_to,rate_bps,classification,legal_reference)`
- Produces: `purchase_invoices.tax_policy_mode`, nullable legacy `vat_bps` only for effective-dated mode, and nullable line snapshot columns.

- [x] Step 1: Add DB tests for required per-line snapshots, FK/company isolation, line base/net equality, header VAT sum and sealed immutability.
- [x] Step 2: Exercise the focused PostgreSQL test target. The first quality run exposed a malformed snapshot migration; the syntax/duplicate-block defect was corrected before the green run. A separate pre-migration RED run for every new schema assertion was not retained.
- [x] Step 3: Add migration 0016 with a mode check, company-scoped tax rule FK and immutable snapshot columns. Keep all existing invoices as legacy mode; no backfill of unknown tax classifications.
- [x] Step 4: Add a deferred verifier for effective-dated invoices that checks each line snapshot against the referenced immutable rule and checks line base/tax totals.
- [x] Step 5: Run full Host suite on PostgreSQL 16 and 18; verify legacy purchase fixtures are unchanged.

### Task 2: Add policy-driven purchase posting

**Files:**
- Modify: `host-service/src/purchase_invoice.rs`
- Modify: `host-service/tests/purchase_invoice_transactions.rs`

**Interfaces:**
- Consumes: `crate::tax::resolve_tax_rule(&mut Transaction, company, code, business_date)` and `invoice_math::calculate_invoice_by_tax_rates(lines, discount, rates_bps)`.
- Produces: `post_purchase_invoice_with_tax_policy(pool, invoice, ordered_tax_codes)`.

- [x] Step 1: Add end-to-end PostgreSQL tests for mixed taxable/exempt lines, historical snapshot persistence, idempotent replay, changed/reordered-code conflict and missing-rule rollback.
- [x] Step 2: Run focused purchase tests on PostgreSQL 16 and 18. Two final-review regression tests were observed failing before the compatibility/early-validation fix, then passing afterward.
- [x] Step 3: Refactor the purchase command into a shared transaction path while preserving legacy request hashing and validation-before-idempotency behavior.
- [x] Step 4: Resolve all line rules by company and invoice date inside the transaction; calculate group VAT; persist exact line snapshots; create journal, stock and invoice in the same transaction.
- [x] Step 5: Run full Host tests, backup/restore and Clippy on PostgreSQL 16 and 18.

### Task 3: Review and harden
**Files:**
- Modify: `docs/superpowers/specs/2026-12-26-effective-dated-purchase-tax.md`
- Modify: `docs/superpowers/plans/2026-12-26-effective-dated-purchase-tax.md`

- [x] Step 1: Verify every acceptance example with literal expected values.
- [x] Step 2: Review concurrency, rollback, duplicate replay, historical immutability, company isolation and database verifier behavior. Added per-company advisory serialization before the exclusion constraint to make concurrent overlap rejection deterministic.
- [x] Step 3: Record exact SHA, CI run IDs, remaining legal-review dependency and known limitations.


## Execution record

- Feature branch: `feat/issue-203-tax-policy`.
- Pull request: #206, remains **Draft/Open**, based on `feat/issue-203-postgres-host-poc-clean`; it is not merged.
- Verified code SHA before this documentation-only update: `fe7518624ab48743aa4cab6a325968deae8de430`.
- Green CI run for that SHA: `52016363650` — PostgreSQL 16, PostgreSQL 18, arithmetic tests, full Host tests, Backup/Restore and Clippy all succeeded.
- Legal dependency: no statutory rates are seeded. Iranian VAT rates, exemptions, input-VAT recoverability and effective-date mappings require a separate legal/accounting review before production data or release.
- Known limitations: this is a Host-domain command in a laboratory PoC, not yet an Axum purchase-invoice endpoint or desktop workflow; no tax-rule administration endpoint or product-level tax eligibility engine is included. The Host PoC remains loopback-only and is not approved for operational data or LAN use.
- Review note: a read-only review of the changed SQL, Rust command, arithmetic, migrations and integration tests was performed in-session. Independent human review remains required before merge. The initial RED run for every schema assertion was not separately retained; this deviation is recorded above.
