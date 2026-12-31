# Incoming Cheque Keyring Coverage and Recovery Implementation Plan

> **Execution:** Isolated GitHub branch `fix/issue-214-keyring-coverage`; keep the follow-on PR Draft and stacked on PR #216.

**Goal:** Fail closed whenever the supplied cheque fingerprint keyring omits a key version already used by persisted fingerprints for the company. Document the retention and disaster-recovery contract without choosing a paid provider or storing secrets in GitHub.

**Spec:** `docs/superpowers/specs/2026-12-30-incoming-cheque-reservations.md`; Issue #214; `docs/security/HOST_IDENTITY_THREAT_MODEL_FA.md`.

**Tech:** Rust/sqlx, PostgreSQL 16/18, GitHub Actions, Persian operational documentation.

## Constraints

- Synthetic keys only in tests; no production key, environment dump or secret-store credential in repository, CI logs or artifacts.
- No migration rewrite; no new schema is needed for the persisted-version coverage check.
- No raw cheque identity is persisted. Existing fingerprints cannot be re-keyed from database backups alone.
- Keep cheque posting, state transitions, HTTP and UI disconnected.
- Keep PR #217 Draft, stacked on PR #216; no merge or release.

## Review Focus

- A company with persisted version 1 fingerprints must reject a new reservation if the supplied keyring contains only version 2.
- The rejection occurs before inserting a reservation header or changing source capacity.
- A keyring containing every persisted version plus a new version continues to support duplicate detection and idempotent replay.
- Missing versions fail with the existing `InvalidKeyring` domain error; do not silently fall back to a partial keyring.
- Runbook clearly distinguishes database fingerprint backup from external key material backup/recovery.

---

### Task 1: Enforce persisted key-version coverage

**Files:**
- Modify: `host-service/src/cheque.rs`
- Modify: `host-service/tests/treasury_transactions.rs`
- Modify: `.github/workflows/host-tax-quality.yml`

- [ ] **Step 1: Add a failing regression test first.** Reserve a synthetic cheque under version 1, then attempt the same instrument with a version-2-only keyring. Expect `ChequeReservationError::InvalidKeyring` and assert that reservation count, allocation count and `treasury_source_totals` are unchanged.
- [ ] **Step 2: Enable push CI for this isolated branch.** Add `fix/issue-214-keyring-coverage` to the workflow branch filter and verify the exact RED failure on PostgreSQL 16/18.
- [ ] **Step 3: Implement fail-closed coverage.** After actor authorization and before inserting the reservation header, query distinct persisted `key_version` values for the company and ensure each exists in the candidate fingerprint versions. Return `InvalidKeyring` before any write if one is missing.
- [ ] **Step 4: Preserve rotation behavior.** Keep the existing retained-version duplicate and idempotent replay tests green; a keyring with versions 1 and 2 must still work when both are persisted.
- [ ] **Step 5: Correct the key-retention contract.** Update the `InstrumentKey` comment and Issue #214 spec: because raw identity is not stored, fingerprints cannot be re-keyed from the database alone. Retain every version while any corresponding fingerprint rows remain.
- [ ] **Step 6: Add the recovery runbook.** Document keyring version inventory, protected external storage, restore ordering, fail-closed behavior, rotation, loss/compromise handling and synthetic verification. Do not select or integrate a provider.
- [ ] **Step 7: Run exact-head CI.** PostgreSQL 16/18 full Host tests, backup/restore, Clippy and tax math must all pass.
- [ ] **Step 8: Open a Draft PR stacked on #216.** Record the exact SHA and actual Actions run URL in the PR and link it from #216.

## Final Review

- [ ] Confirm missing key versions are rejected before writes and no projection changes.
- [ ] Confirm existing retained-version duplicate/replay tests remain green.
- [ ] Confirm no secret values, migrations, production posting or HTTP routes were added.
- [ ] Keep keyring provider integration and independent security review as explicit remaining gates.
