# Host Identity and Authorization — Implementation Plan

> Branch: feat/issue-208-host-identity-auth. Keep the PR Draft. Synthetic PostgreSQL fixtures only. No routes, LAN binding, main merge or release.

## Task 1 — Identity and RBAC schema

- [x] Add Host users with canonical username, Argon2id PHC hash, lockout and credential version.
- [x] Add immutable role and permission catalogue with owner/admin/accountant/cashier/inventory/viewer roles.
- [x] Add company-scoped active memberships.
- [x] Add short-lived session table with 32-byte token digest and one-way revocation.
- [x] Add append-only security audit event table and mutation guards.

## Task 2 — Internal authentication and authorization

- [x] Add Argon2id password hash/verify with bounded password policy.
- [x] Add generic login failure and concurrency-safe five-attempt/15-minute lockout.
- [x] Add random short-lived sessions; store only SHA-256 digest.
- [x] Add session expiry/revocation and credential-version invalidation.
- [x] Add server-side company membership and permission resolution.
- [x] Add internal user creation, membership change, last-owner protection and own-password change.

## Task 3 — Adversarial integration coverage

- [x] Test token digest-only storage and role permissions.
- [x] Test cross-company denial and authorization audit.
- [x] Test concurrent failed login lockout.
- [x] Test session expiry, revocation and password-change invalidation.
- [x] Test membership change audit, last-owner protection and append-only audit.
- [x] Test invalid username/password policy.

## Task 4 — Threat model and verification

- [x] Document trust boundaries, attacker scenarios, controls and residual risks.
- [ ] Run PostgreSQL 16/18, full Host tests and Clippy on the final code SHA.
- [ ] Fix all failures without weakening assertions.
- [ ] Record exact SHA/run evidence and keep the API exposure stop condition explicit.

## Explicit next blocker

Financial commands still lack authenticated actor attribution. The next PR must propagate ActorContext through journal, purchase, sales, stock and party-ledger writes, persist actor references and audit events in the same transaction. Only after that work and independent security review may any new API route be exposed.
