# Host treasury settlements — Issue #212

Status: draft; initial test-first domain contract. Parent #203 and #11; base #211. No operational data, no merge or release.

## Scope

One immutable, allocated cash/bank receipt from a customer or payment to a supplier, with one contact and one role. Each allocation refers to an existing original party-ledger entry (sales invoice, purchase invoice, legacy purchase receipt), never to an arbitrary current balance. Reject advances/unallocated money, over-allocation, duplicate source IDs, invalid/zero amounts, mixed parties/companies, closed periods and backdated allocations before the original document. No cheque, credit note, bank overdraft or refund policy is implied.

## Domain math

Integer IRR, positive allocations, 1..250 source entries, maximum safe JSON integer. Each source carries original face amount and previously settled total, read from the database under lock, not trusted from the client. Outstanding = original - prior settled. Reject corrupt balances, duplicate sources, any allocation above outstanding, and total overflow. Return total and remaining amounts in input order. The settlement request's monetary amount must equal the allocation sum; there is no silent overpayment or residual.

## Journal and accounts

- Customer receipt: debit configured cash/bank GL; credit historical receivable control account(s) per source.
- Supplier payment: debit historical payable control account(s) per source; credit configured cash/bank GL.
- Aggregate identical historical control accounts deterministically; do not infer them from current mappings. Use purchase receipt/account snapshots and purchase/sale invoice account snapshots. Reject liquidity/control collision and inactive/non-postable accounts.
- One party-ledger event per settlement journal, direction opposite original AR/AP event. All rows and the financial audit are committed atomically. No stock or tax recalculation.

## Concurrency and persistence

- Authenticate actor and revalidate session/company/permission in transaction; treasury.receive or treasury.pay. Reserve dedicated command ID with canonical request hash, replay exact original result, reject payload conflict.
- Lock company journal context and source ledger rows in stable UUID order (consistent with existing Host locking); serialize allocations on original source row. Compute previous allocations after acquiring source locks. Database constraints independently enforce same company, role, source, party, date, journal linkage, actor, sum and cap, including direct insert races. Do not edit historical migrations.
- Seal settlement header after allocation rows and ledger entry. Immutability and deferred reconciliation must prevent missing/mismatched ledger, allocation, audit or journal effects. Extend existing party-ledger source-type and actor validation additively. No new public routes.
- Audit original actor and request ID on first execution, not on replay. Rollback includes sequence, idempotency, ledger, journal and audit.

## Required tests and gate

1. Pure arithmetic: partial/full multi-source allocations, duplicate source, overpayment by one rial, corrupted prior settled amount, zero/negative and overflow, exact sum and stable order.
2. PostgreSQL: customer/supplier, historical account changed after source, cross-company/party/date errors, concurrent over-allocation and replay, actor revocation, late audit failure, zero orphan writes, backup/restore.
3. PG16/18 full suite and Clippy on exact SHA; no release or UI claims until independent acceptance.

The first commit contains a deliberately incomplete implementation scaffold so the arithmetic tests must fail for the intended missing behavior. Only implement after observing RED.
