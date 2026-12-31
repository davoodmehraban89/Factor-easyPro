# برنامه آزمون Historical Receivable برای رزرو چک

> **Execution:** branch `test/issue-214-cheque-historical-receivable`; follow-on PR Draft stacked on #218.

**Goal:** Add cheque-specific integration coverage proving that a reservation uses the original sales-invoice receivable account snapshot even after the current company mapping changes.

## Constraints

- Synthetic PostgreSQL fixtures only.
- No migration, production code change, journal posting, HTTP or UI.
- Reservation remains non-posting; do not change source ledger balance or capacity semantics.
- Keep PR #219 Draft; no merge or release.

### Task 1: Verify historical account preservation

**Files:**
- Modify: `host-service/tests/treasury_transactions.rs`
- Modify: `.github/workflows/host-tax-quality.yml`

- [ ] **Step 1:** Add a test that posts a synthetic customer invoice, captures its receivable snapshot, changes the current receivable mapping, then reserves a cheque against the original invoice.
- [ ] **Step 2:** Assert the reservation allocation's `control_account_id` equals the historical snapshot and not the replacement mapping; assert the shared reserved-capacity projection is correct.
- [ ] **Step 3:** Enable push CI for this branch and run PostgreSQL 16/18, Backup/Restore and Clippy.
- [ ] **Step 4:** Open Draft PR #219 stacked on #218; record exact SHA and actual Actions run.

## Final Review

- [ ] Historical receivable snapshot is used despite current mapping change.
- [ ] No journal, migration, ledger balance, HTTP or production behavior changes.
- [ ] Existing reservation, keyring and lifecycle tests remain green.
