# Issue #210 — Independent financial and security acceptance matrix

Status: review aid only; not an approval, test result, or authorization to expose APIs.

Base implementation under review: PR #211, commit `27dddb21ccbd6bddf5bb50d7305af8a4c6937d2e`.
Scope: synthetic PostgreSQL/CI evidence only. No customer data, production database, Holoo, live secret provider, HTTP exposure, migration execution outside CI, merge, or release.

## 1. Financial integrity review

The finance reviewer should record **Pass / Fail / Not tested**, evidence URL, reviewer identity/role, and date for each item.

- [ ] Every Host-originated journal, purchase receipt, purchase invoice, sales invoice, stock movement, and party-ledger row carries the same authenticated actor as its source command.
- [ ] Historical rows remain readable with NULL/explicit legacy attribution; no human actor is backfilled or fabricated.
- [ ] A source document cannot be inserted with an actor different from its journal actor.
- [ ] A party-ledger row cannot be attributed to an actor different from its source document.
- [ ] A stock movement referencing a purchase/sales source cannot use a different actor; deferred constraint behavior is exercised before commit.
- [ ] Journal, document, stock projection, party ledger, idempotency record, and financial audit event commit or roll back as one unit.
- [ ] Duplicate concurrent requests return the original result and create exactly one document, journal, stock/ledger effect, and audit event.
- [ ] Retry after an injected late failure succeeds once and leaves no partial actor/audit/financial rows from the failed attempt.
- [ ] Period closure, mapping changes, and source-document replay do not mutate historical actor or accounting snapshots.
- [ ] Accounting semantics and the event-to-journal mapping are approved by the designated finance owner; CI alone is not approval.

## 2. Security review

The security reviewer should record **Pass / Fail / Not tested**, evidence URL, reviewer identity/role, and date for each item.

- [ ] Actor identity and permission are derived only from a validated Host session; client JSON cannot supply or override actor, role, company, or permission.
- [ ] Missing, malformed, expired, revoked, or credential-version-stale sessions fail closed.
- [ ] Inactive users and inactive memberships fail closed.
- [ ] Cross-company actor use is denied even when the caller supplies a valid identifier for another company.
- [ ] Viewer/cashier/accountant/admin/owner permission matrix is verified for each command; least privilege is demonstrated rather than inferred from role names.
- [ ] Membership, user, session, and permission are revalidated/locked inside the same financial transaction; revocation and role-change races are tested.
- [ ] A caller cannot escalate by changing the route company, replaying a request, or reusing another actor's idempotency key.
- [ ] Database constraints/triggers reject missing actors and cross-company or source-actor mismatches when application checks are bypassed.
- [ ] Runtime database role cannot bypass required triggers/constraints or mutate immutable financial/audit history beyond its documented privileges.
- [ ] Audit metadata is bounded, non-secret, company-scoped, and does not expose bearer tokens, password hashes, or credentials.
- [ ] The loopback-only bind and absence of new routes are confirmed from the exact reviewed SHA.
- [ ] Bootstrap, session-secret storage, rotation, backup/recovery, and incident response have a separately approved security design.

## 3. Required adversarial and rollback evidence

- [ ] Tamper actor fields in every client payload and prove the stored actor remains session-derived.
- [ ] Attempt valid token + foreign company, revoked session, deactivated user, deactivated membership, stale credential version, and insufficient permission.
- [ ] Race session revocation or membership deactivation against posting and establish the documented serialization outcome.
- [ ] Inject failure after each write boundary: idempotency reservation, journal header/lines, source document/lines, inventory projection/movement, party ledger, and audit event.
- [ ] For every injected failure, compare before/after row counts and financial projections; prove full rollback.
- [ ] Replay the same idempotency key with same and different request hashes, including concurrent requests.
- [ ] Restore a synthetic backup and reconcile actor IDs, membership references, audit references, idempotency records, and financial totals.

## 4. Evidence and decision record

| Gate | Reviewer | Decision | Evidence | Date |
|---|---|---|---|---|
| Financial semantics and reconciliation | Designated finance owner | Pending | — | — |
| Application authorization and race behavior | Independent security reviewer | Pending | — | — |
| Database least privilege and trigger bypass resistance | Independent security reviewer / DBA | Pending | — | — |
| Bootstrap and secret lifecycle | Security owner | Pending | — | — |

A reviewer must not mark a gate Pass solely because CI is green. Record the exact commit SHA reviewed and rerun required checks if the reviewed SHA changes.

## 5. Stop conditions

Keep PR #211 and this review aid Draft. Do not add a new financial route, deploy, merge to `main`, alter an accepted migration, access production/customer data, or implement cheque clearing/bounce journal posting until the relevant independent finance/security gates are explicitly accepted. This document does not close Issue #210 or Issue #203.
