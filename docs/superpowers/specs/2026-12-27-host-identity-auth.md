# Host Identity, Sessions and Company Authorization — Design

## Status and scope

Draft security foundation for issue #208 under issue #203. The work is restricted to this feature branch and synthetic PostgreSQL fixtures. It adds internal identity services and schema only; no HTTP route or Client workflow is introduced.

## Goals

1. Store Host users with Argon2id PHC password hashes and bounded password policy.
2. Authenticate with generic failures and concurrency-safe account lockout.
3. Issue short-lived opaque bearer sessions; persist only SHA-256 token digests.
4. Resolve company membership and role permissions on the Host, never from client-supplied role fields.
5. Return an internal ActorContext only after session, active-user, membership and permission checks.
6. Support authorized user creation, membership changes and own-password change with security audit events in the same transaction.
7. Make security audit and role/permission catalogues append-only.
8. Document the threat model and explicit prerequisites before any route is exposed.

## Non-goals

- No login/session or financial HTTP routes.
- No LAN binding, TLS enrollment, Client UI or credential storage in IndexedDB.
- No default admin, default password or unattended production bootstrap.
- No financial actor attribution in this PR; that is the next required security task.
- No production data migration, Holoo access, merge to main or release.

## Data model

- host_users: canonical username, Argon2id hash, active state, lockout counter, credential version.
- host_roles, host_permissions, host_role_permissions: migration-owned RBAC catalogue.
- company_memberships: company-scoped role assignment and active flag.
- host_sessions: random bearer token digest, credential version, expiry and one-way revocation.
- host_security_audit_events: actor/subject, company, event type, request ID and bounded metadata.

## Security contracts

- Password hash uses Argon2id v=19 and library default parameters; 16-byte per-password salt (UUID-v4 entropy).
- New passwords are 15–128 Unicode characters and at most 1024 UTF-8 bytes. Existing passwords are verified exactly as supplied.
- Five consecutive failed attempts lock an active account for 15 minutes.
- Login failures return one generic error for unknown, inactive, locked and incorrect-password cases.
- Access sessions last 15 minutes. Two UUID-v4 values form the bearer token; only its SHA-256 digest is stored.
- Password change increments credential_version and revokes all current sessions.
- Authorization requires active user + unexpired/unrevoked session + active membership + matching server-side permission.
- User creation and membership changes require users.manage; only an owner may grant the owner role; the last active owner cannot be demoted.
- Audit events are immutable and are inserted in the same transaction as the security operation.

## Required tests

Password policy/PHC format, login success/failure, generic failures, concurrent lockout, token digest-only persistence, expiry, revocation, password-change invalidation, cross-company denial, role permission denial, membership audit, last-owner protection and audit immutability.

## Exit criteria

CI on PostgreSQL 16 and 18, Clippy with warnings denied, exact SHA evidence, threat-model review, and a separate follow-up task for financial ActorContext propagation. No endpoint can be added until that follow-up and independent security review are complete.
