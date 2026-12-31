# Incoming cheque reservations and settlement interaction — Issue #214

Status: reservation-only implementation added in migration 0023 and the internal Host command. This is not a complete cheque lifecycle or a production posting implementation. PR #215 remains draft.

## Accounting policy

An incoming cheque is not cash at receipt. The receivable is reclassified to a cheque-in-hand asset when accepted:

- Receive: Dr Cheques Held / Cr the historical receivable account(s).
- Deposit: Dr Cheques in Collection / Cr Cheques Held.
- Clear: Dr the selected bank account / Cr Cheques in Collection.
- Bounce before clearance: Dr the historical receivable account(s) / Cr Cheques Held or Cheques in Collection.

No transition after Cleared may be represented as a bounce. A cleared cheque is corrected only by a separately referenced bank reversal/return document in a later scope.

## One shared capacity invariant

For every original customer invoice source, the following must always hold:

cash_settled_rial + cheque_reserved_rial + cheque_cleared_rial <= original_receivable_rial

- cash_settled: direct cash/bank allocations already posted by treasury settlements.
- cheque_reserved: accepted cheques in Held or Deposited state.
- cheque_cleared: cheques cleared into bank.
- Bounced cheques contribute zero after the atomic release.

Cash and cheque writers must lock the same immutable party_ledger_entries source rows in ascending UUID order inside their single PostgreSQL transaction. The database triggers must repeat the cap check; application-only validation is insufficient. The source projection must reconcile to immutable allocation rows and cheque state on deferred constraints.

## Identity and instrument uniqueness

Store a normalized instrument fingerprint using HMAC-SHA-256 with a minimum 256-bit secret over a canonical bank/branch/serial/drawer-account tuple. A plain unsalted hash is insufficient because cheque identifiers and account numbers have limited search spaces. Never log the canonical tuple or full drawer account number; retain only a masked display value if required. Store the HMAC key version with the fingerprint. During key rotation, compute candidate fingerprints under every retained key version before accepting a new instrument; keep every old key version while any corresponding fingerprint rows remain. Because raw instrument identity is deliberately not persisted, existing fingerprints cannot be re-keyed from a database backup alone. Retire a key version only after all corresponding fingerprint rows are removed under an independently approved retention policy; do not silently drop old keys, or duplicate instruments could be registered after rotation. The protected key material and version catalogue must be backed up and recoverable separately from the database, without exposing secrets in database dumps. Instrument identity is canonicalized in the Host and stored only as versioned HMAC-SHA-256 fingerprints; raw serial and drawer-account values are not persisted. The Host computes fingerprints under every retained key version so older records remain discoverable during rotation. The database enforces per-company uniqueness for each key version. Only a masked serial suffix is retained. Customer, issue date, due date, face value, historical receivable account allocations and initial actor are immutable after receive.

## State transitions

New -> Held (Receive), Held -> Deposited (Deposit), Deposited -> Cleared (Clear), Held -> Bounced (Bounce), Deposited -> Bounced (Bounce). All other transitions reject. Each accepted transition has one append-only event, one idempotent command record, one journal and one financial audit event in the same transaction. Deposit, clear and bounce each require action-specific authorization and an open fiscal period.

## Reservation slice now implemented (migration 0023)

The Host now stores sealed incoming-cheque reservation headers, immutable invoice allocations and versioned HMAC instrument fingerprints. Both cash settlements and cheque reservations update the same `treasury_source_totals` row under the original party-ledger source lock. The shared cap is `settled_rial + cheque_reserved_rial + cheque_cleared_rial <= face_rial`; the cash writer now includes active cheque reservations in its own validation. A deferred reconciliation compares cash allocations and cheque reservation allocations to the projection. Reservation commands are company-scoped, idempotent, actor-authorized and audited in the same transaction. The internal API is not exposed over HTTP.

This slice intentionally cannot clear or bounce cheques yet. `cheque_cleared_rial` remains zero, reservations are append-only and cannot be released. Cheque posting journals and state transitions remain future gates. A synthetic PostgreSQL backup/restore check now verifies reservation, allocation, fingerprint, audit and reserved-capacity projection persistence; external secret-store/keyring backup and recovery remain unverified. Instrument fingerprinting is implemented for the reservation slice; protected production keyring loading and endpoint wiring remain deployment gates. Do not treat this reservation-only slice as a usable cheque workflow.

## Allocation and posting requirements

A cheque may allocate across multiple original sales invoices for one customer. Allocation sum must equal cheque face exactly. Each source must be a sealed sales invoice ledger entry for the same company/customer and on or before the cheque business date. Historical receivable account IDs come from the original sales invoice account snapshot; never resolve from today's chart mapping.

Issue date must not be after receipt date, and due date must not precede issue date. Transition business dates are monotonic. A cheque may be deposited before its due date only if the configured bank workflow permits it; it must not be marked Cleared before the due date. This date rule belongs in the Host domain contract and must also be enforced by the database transition guard.

On receive, cheque allocations reserve the source capacity. On clear, the reservation moves to cleared. On bounce, it is released. Cash receipt posting must include both active reservations and cleared cheques in its source capacity calculation. Direct SQL attempts must be protected by the same row lock and deferred reconciliation.

Customer subledger receives one credit entry on cheque receipt and one equal debit reversal on bounce; deposit/clear do not create a second customer receipt. Every journal line, party-ledger event, state event and audit event must reference the same company, actor, date and cheque. Journal balances and per-source allocation account totals must reconcile exactly.

## Security and operations

- Dedicated permissions: receive, deposit, clear, bounce. No client-supplied actor identity.
- Idempotency keys are scoped to company and operation; same key/same hash replays, same key/different hash conflicts.
- Unique company-scoped instrument fingerprint prevents duplicate registration.
- Append-only state events and audit; no update/delete/truncate of posted allocations or event history.
- No HTTP route or UI until transaction-level integration tests pass.
- Backup/restore must preserve cheque state, allocations, projections, idempotency and audit, then rerun the same reconciliations.

## Required test gates

1. Pure transition matrix, amount boundaries, multi-source allocation, duplicate-source and exact-face checks.
2. PostgreSQL receive/deposit/clear/bounce tests with account snapshots and journal assertions.
3. Cash-versus-cheque race on the same invoice: only one operation may consume the remaining capacity.
4. Two cheque commands racing for one invoice: no over-reservation.
5. Lost response replay after commit and payload-conflict behavior.
6. Fault injection after reservation, journal, party ledger, event and audit; all partial effects roll back.
7. Invalid actor/permission, inactive company membership, closed period, cross-company source and duplicate instrument.
8. Restore into an empty PostgreSQL database and reconcile cash, cheque reserved/cleared, customer subledger and GL.

Until all eight gates are green on PostgreSQL 16 and 18, the feature remains draft and disconnected from production posting.
