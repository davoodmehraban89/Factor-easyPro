# برنامه پیاده‌سازی State Machine چک دریافتی

> **Execution:** branch `feat/issue-214-cheque-lifecycle-state-machine`; keep follow-on PR Draft and stacked on #217.

**Goal:** Add a pure, deterministic domain state machine for the narrow incoming-cheque lifecycle in Issue #214. No persistence or financial side effects.

**Spec:** `docs/superpowers/specs/2026-12-31-cheque-lifecycle-state-machine.md`.

## Constraints

- No Migration, SQL, database mutation, journal posting, HTTP route, UI or secret integration.
- No changes to reservation capacity, customer receivable balances or treasury projections.
- `Received -> Deposited -> Cleared|Bounced` only; terminal states cannot transition.
- No endorsement, outgoing cheque, replacement, cancellation after clearance or legal enforcement.
- Keep PR #218 Draft; no merge or release.

## Review Focus

- Pure function only; no side effects.
- Event replay is deterministic.
- Invalid skip/repeat/terminal transitions return a typed error.
- Existing cheque reservation and keyring behavior remains unchanged.

### Task 1: Implement the domain state machine

**Files:**
- Add: `host-service/src/cheque_lifecycle.rs`
- Modify: `host-service/src/lib.rs`
- Modify: `.github/workflows/host-tax-quality.yml`

- [x] **Step 1: Add failing domain tests first.** Cover the three valid transitions, skipped stages, duplicate events, terminal states and deterministic replay.
- [x] **Step 2: Enable push CI for this branch** in the PostgreSQL 16/18 workflow.
- [x] **Step 3: Implement typed states/events and a pure transition/replay function.**
- [x] **Step 4: Run Host tests, PostgreSQL 16/18 and Clippy; confirm no SQL or migration changes.**
- [x] **Step 5: Open Draft PR #218 stacked on #217 and record exact SHA/Actions run.**
- [x] **Step 6: Update `PROJECT_STATUS.md` and Issue #214 with the state-machine boundary and remaining financial gates.**

## Final Review

- [x] All valid transitions pass and invalid transitions fail.
- [x] No persistence, journal, HTTP, migration or treasury projection changes.
- [x] Reservation/keyring CI remains green.
- [x] Independent finance/security review remains an explicit gate before lifecycle persistence/posting.


## Verified Evidence

- Draft PR: [#218](https://github.com/davoodmehraban89/Factor-easyPro/pull/218), stacked on [PR #217](https://github.com/davoodmehraban89/Factor-easyPro/pull/217).
- Exact verified code SHA: `c500278a2d543e4f84c464d78889b558e57b758d`.
- Exact GitHub Actions evidence: [run 52957734336](https://github.com/davoodmehraban89/Factor-easyPro/actions/runs/52957734336) — success on `tax-math` (43 tests), PostgreSQL 16, PostgreSQL 18, full Host tests, cheque Backup/Restore and Clippy.
- Expected RED: [run 52957550613](https://github.com/davoodmehraban89/Factor-easyPro/actions/runs/52957550613) failed the valid transition/replay tests against the intentional stub; invalid-transition tests passed.
- The implementation is a pure domain function; no SQL, migration, journal, treasury projection, reservation release, HTTP or UI was added.
- Remaining gates: append-only event persistence and atomic financial posting/reversal; release of the original receivable reservation on bounce; independent financial/security review; protected production keyring loader/provider and external secret-store recovery; retention policy.
