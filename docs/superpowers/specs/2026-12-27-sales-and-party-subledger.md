# Credit Sales, COGS and Party Subledger — Design

## Status and scope

Draft Host-domain implementation for issue #203. This work extends the PostgreSQL PoC on a feature branch only. It does not expose a sales endpoint, add a Client workflow, deploy migrations to Aram, merge to `main`, or release a product.

The command is an internal transactional primitive, analogous to the existing purchase posting command. It uses synthetic integration fixtures only.

## Goals

1. Record both legacy single-line credit purchases and multi-line purchase invoices as supplier-side subledger credits, and backfill existing source documents.
2. Record each posted credit sale as a customer-side subledger debit.
3. Post a multi-line credit sale atomically with its journal, inventory issues, weighted-average COGS, tax snapshots, party ledger event, number and idempotency record.
4. Reuse the effective-dated immutable tax-rule catalogue and deterministic per-rate-group integer tax arithmetic introduced in PR #206.
5. Preserve source evidence so account mapping, invoice lines, stock movements, tax rules and party ledger cannot drift after sealing.

## Accounting contract

For a legacy single-line purchase receipt:
- supplier subledger: credit = receipt cost, debit = 0.

For a multi-line purchase invoice:
- supplier subledger: credit = invoice total, debit = 0;
- purchase journal and source reconciliation remain unchanged;
- the party ledger entry references the exact supplier, journal and business date.

For a credit sales invoice:
- customer subledger: debit = invoice total, credit = 0;
- revenue is credited by product class: goods revenue and service revenue;
- output VAT is credited separately;
- tracked goods issue inventory at the existing weighted-average cost;
- COGS is debited and inventory credited by the exact stock issue costs returned from the inventory command;
- receivable is debited by the full invoice total.

The normalized party balance view reports a positive amount owed to the company: customer debit less credit, supplier credit less debit. Settlements and returns are intentionally outside this phase.

## Transaction boundary

One PostgreSQL transaction owns:
- command reservation and payload hash;
- tax-rule resolution by company, code and invoice business date;
- customer/product/warehouse validation;
- sales account mapping snapshot;
- journal creation and sealing;
- invoice sequence allocation;
- sales header and immutable line snapshots;
- stock issues and weighted-average cost snapshots;
- party subledger entry;
- invoice sealing and deferred database reconciliation.

Any failure must roll back every write, including the command reservation, sequence, journal, stock projection, stock movement, invoice, and party ledger entry.

## Database invariants

- Tenant isolation is enforced by composite company-scoped foreign keys.
- Every legacy purchase receipt, purchase invoice and sales invoice has exactly one party ledger event with the correct party role, amount, journal and date.
- Existing purchase receipts and invoices are backfilled during migration before insert guards are installed; ambiguous journal reuse fails migration rather than silently dropping a balance.
- Party ledger events are append-only and unique by company/source/role.
- Sales account mappings are snapshotted at posting; later mapping changes do not rewrite history.
- Sales invoice and line snapshots are immutable after sealing.
- Sales stock movements match each tracked invoice line exactly by product, warehouse, direction, quantity, business date and weighted-average cost.
- The sales journal must reconcile by account role, not merely by balanced debit/credit totals.
- Per-line tax snapshots must match the immutable tax rule effective on the invoice business date; header VAT must equal the sum of line tax; database deferred checks independently recompute group rounding.
- Duplicate commands replay only when the full commercial payload and ordered tax-code vector match. Changed payloads conflict.
- Stock locks are acquired in deterministic product-ID order.

## Explicit non-goals

- No sales-return/credit-note workflow, refunds, settlement, cheque, cash receipt or treasury transfer.
- No tax-rule administration endpoint, statutory rates, exemption mapping or legal compliance claim.
- No public Axum sales route or desktop Client integration.
- No customer/supplier authentication, authorization or LAN exposure.
- No production data, real Aram data, merge to `main`, release or deployment.

## Acceptance vectors

Synthetic values only; not statutory tax rates.

1. Mixed sale: goods 100,000 IRR at 1,000 bps; service 30,000 IRR exempt; document discount 13,000 allocated 10,000/3,000; net bases 90,000/27,000; output VAT 9,000; receivable 126,000.
2. Inventory: opening 5 units with value 60,000 IRR; sale 2 units; weighted-average COGS 24,000 IRR; closing stock 3 units / 36,000 IRR.
3. Journal: Dr receivable 126,000; Dr COGS 24,000; Cr goods revenue 90,000; Cr service revenue 27,000; Cr output VAT 9,000; Cr inventory 24,000.
4. Customer subledger debit = 126,000; supplier purchase subledger credit = exact purchase total; normalized balances reconcile.
5. Concurrent identical command retries create one invoice, one journal, one party event and one set of stock movements.
6. Changed tax codes or commercial fields with the same command ID conflict.
7. Insufficient stock, missing tax rule, invalid customer, wrong account mapping, injected late-line failure or injected journal/stock corruption leaves no partial writes.
8. Direct SQL attempts to alter sealed sales lines, tax snapshots, account snapshots, party ledger or stock movements are rejected.
