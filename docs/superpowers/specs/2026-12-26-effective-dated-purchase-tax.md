# Effective-Dated Tax Policy for Purchase Posting — Design

## Goal
Post a purchase invoice using the tax rule effective on its business date, preserve an immutable tax snapshot per invoice line, and keep historical invoices unchanged when future tax rules are added.

## Current boundary
The Host is Rust/Axum with PostgreSQL. `tax_rules` is company-scoped, immutable, versioned and non-overlapping by code/date. `resolve_tax_rule(tx, company, code, business_date)` returns one rule or fails closed. `calculate_invoice_by_tax_rates(lines, discount, rates_bps)` performs integer IRR calculations and deterministic per-rate-group rounding. The legacy `post_purchase_invoice` command retains its single header `vat_bps` behavior. The separate `post_purchase_invoice_with_tax_policy(pool, invoice, ordered_tax_codes)` Host command resolves one rule per line inside the same transaction, calculates per-rate-group VAT, and stores immutable snapshots. This staged PR does not expose that command through an Axum route or desktop UI.

## Design decisions
- Preserve the existing `post_purchase_invoice` behavior and stored history as `legacy_uniform`; do not infer line tax classifications for existing rows.
- Add a distinct `post_purchase_invoice_with_tax_policy` command that receives one tax code per line. The Host resolves all rules using the invoice business date inside the same transaction.
- Hash both invoice payload and ordered tax-code list for idempotency. Same command ID with a changed tax code conflicts.
- Store company-scoped rule FK plus immutable snapshots of code, version, effective window, rate, classification, legal reference, tax base and allocated line tax.
- For effective-dated invoices, header `vat_bps` is NULL and `tax_policy_mode='effective_dated'`; legacy rows retain their header rate and `legacy_uniform`.
- Header VAT equals the sum of line tax snapshots; line tax base equals the line net amount. The deferred invoice gate also validates snapshots against immutable rule rows and recomputes deterministic group rounding.
- Tax policy rules have no seeded statutory rates. Synthetic tests only; legal rates and exemption mapping require a separate release-time legal review.
- Keep all financial mutations inside the Host transaction. Never expose a client-controlled rate or rule ID as authoritative.

## Acceptance examples
Synthetic rates only:
- Goods 100,000 IRR at 1,000 bps; exempt service 30,000 IRR at 0 bps; invoice discount 13,000 allocated 10,000/3,000 -> bases 90,000/27,000; VAT 9,000; total 126,000.
- Two taxable lines with bases 5 IRR each at 1,000 bps: group tax rounds once to 1 IRR; line allocation [1,0] by position on equal remainders.
- Changing or adding a later tax rule never changes an already sealed invoice snapshot.
- Missing policy, company mismatch, overlapping rules, or invalid code rejects the entire command with no invoice, journal, stock, sequence or idempotency residue.
- Retrying the same command with the same tax codes replays the original result; changing the ordered tax codes conflicts.


## Implementation status

The Host-domain implementation and PostgreSQL verifier are present in draft PR #206. The command accepts ordered tax codes only; rates and rule IDs are resolved by the Host. No statutory rates are seeded. The next integration boundary is a separately reviewed API/UI workflow, after legal review of rate and exemption mappings.
