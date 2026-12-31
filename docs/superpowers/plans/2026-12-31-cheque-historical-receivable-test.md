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

- [x] **Step 1:** Add a test that posts a synthetic customer invoice, captures its receivable snapshot, changes the current receivable mapping, then reserves a cheque against the original invoice.
- [x] **Step 2:** Assert the reservation allocation's `control_account_id` equals the historical snapshot and not the replacement mapping; assert the shared reserved-capacity projection is correct.
- [x] **Step 3:** Enable push CI for this branch and run PostgreSQL 16/18, Backup/Restore and Clippy.
- [x] **Step 4:** Open Draft PR #219 stacked on #218; record exact SHA and actual Actions run.

## Final Review

- [x] Historical receivable snapshot is used despite current mapping change.
- [x] No journal, migration, ledger balance, HTTP or production behavior changes.
- [ ] Existing reservation, keyring and lifecycle tests remain green.


## Verified Evidence

- Draft PR: [#219](https://github.com/davoodmehraban89/Factor-easyPro/pull/219), stacked on [PR #218](https://github.com/davoodmehraban89/Factor-easyPro/pull/218).
- Exact tested SHA: `21b9824f488c930bf9884af813cb60e4028b5cbe`.
- Exact GitHub Actions evidence: [run 52958953291](https://github.com/davoodmehraban89/Factor-easyPro/actions/runs/52958953291) — success on `tax-math`, PostgreSQL 16/18, full Host tests, cheque Backup/Restore and Clippy.
- The test proves the allocation uses the invoice's historical `receivable` snapshot after current mapping changes; the reservation leaves the journal count unchanged.
- No production code, SQL, migration, journal, HTTP or UI changed.
- Remaining gates: append-only lifecycle event persistence, atomic bounce release/reversal contract, independent financial/security review, protected keyring loader/provider and external secret-store recovery.

