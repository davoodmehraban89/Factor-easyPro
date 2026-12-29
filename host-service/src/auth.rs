//! Host-local identity, short-lived sessions and company-scoped authorization.
//!
//! This module is deliberately not wired to HTTP routes yet. Routes must not be
//! exposed until financial actor attribution and the API security review are complete.

use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{postgres::PgPool, Postgres, Row, Transaction};
use thiserror::Error;
use uuid::Uuid;

const MIN_PASSWORD_CHARS: usize = 15;
const MAX_PASSWORD_CHARS: usize = 128;
const MAX_PASSWORD_BYTES: usize = 1024;
const LOCK_AFTER_FAILURES: i32 = 5;

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("invalid credentials")]
    InvalidCredentials,
    #[error("session is invalid, expired or revoked")]
    Unauthenticated,
    #[error("permission denied")]
    Forbidden,
    #[error("username must be 3-64 ASCII letters, digits, dot, underscore or hyphen")]
    InvalidUsername,
    #[error("password must be between 15 and 128 Unicode characters and at most 1024 UTF-8 bytes")]
    WeakPassword,
    #[error("the last active company owner cannot be removed or demoted")]
    LastActiveOwner,
    #[error("password hashing operation failed")]
    PasswordHash,
    #[error("database operation failed")]
    Database(#[from] sqlx::Error),
}

/// Returned only once after successful authentication. Do not log or persist
/// bearer_token; only its SHA-256 digest is stored by the Host.
pub struct SessionGrant {
    pub user_id: Uuid,
    pub bearer_token: String,
    pub expires_at: DateTime<Utc>,
}

/// Internal server-derived identity. Never deserialize this from a Client request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActorContext {
    session_id: Uuid,
    user_id: Uuid,
    company_id: Uuid,
    role_key: String,
    permission: String,
    request_id: Uuid,
}

impl ActorContext {
    pub fn user_id(&self) -> Uuid { self.user_id }
    pub fn company_id(&self) -> Uuid { self.company_id }
    pub fn role_key(&self) -> &str { &self.role_key }
    pub fn permission(&self) -> &str { &self.permission }
    pub fn request_id(&self) -> Uuid { self.request_id }
}

pub fn hash_password(password: &str) -> Result<String, AuthError> {
    let character_count = password.chars().count();
    if !(MIN_PASSWORD_CHARS..=MAX_PASSWORD_CHARS).contains(&character_count)
        || password.len() > MAX_PASSWORD_BYTES
    {
        return Err(AuthError::WeakPassword);
    }

    // UUID v4 is generated from the operating system CSPRNG. A 128-bit random
    // salt is encoded into the PHC string; no salt or password is reused.
    let salt_bytes = *Uuid::new_v4().as_bytes();
    let salt = SaltString::encode_b64(&salt_bytes).map_err(|_| AuthError::PasswordHash)?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|_| AuthError::PasswordHash)
}

fn verify_password(encoded_hash: &str, password: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(encoded_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

fn normalize_username(username: &str) -> Result<String, AuthError> {
    let normalized = username.trim().to_ascii_lowercase();
    let bytes = normalized.as_bytes();
    if !(3..=64).contains(&bytes.len())
        || !bytes[0].is_ascii_alphanumeric()
        || !bytes.iter().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(*byte, b'.' | b'_' | b'-')
        })
    {
        return Err(AuthError::InvalidUsername);
    }
    Ok(normalized)
}

fn username_fingerprint(username: &str) -> String {
    format!("{:x}", Sha256::digest(username.as_bytes()))
}

fn session_token_digest(token: &str) -> Option<Vec<u8>> {
    if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some(Sha256::digest(token.as_bytes()).to_vec())
}

fn new_session_token() -> String {
    // Two independent UUID-v4 values provide 244 random bits after UUID version
    // and variant bits are reserved. The raw value is returned only once.
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

async fn insert_security_event(
    tx: &mut Transaction<'_, Postgres>,
    company_id: Option<Uuid>,
    actor_user_id: Option<Uuid>,
    subject_user_id: Option<Uuid>,
    event_type: &str,
    request_id: Uuid,
    metadata: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO host_security_audit_events(
            id,company_id,actor_user_id,subject_user_id,event_type,request_id,metadata
         ) VALUES($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(Uuid::new_v4())
    .bind(company_id)
    .bind(actor_user_id)
    .bind(subject_user_id)
    .bind(event_type)
    .bind(request_id)
    .bind(metadata)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn authenticate(
    pool: &PgPool,
    username: &str,
    password: &str,
    request_id: Uuid,
) -> Result<SessionGrant, AuthError> {
    let normalized = match normalize_username(username) {
        Ok(value) => value,
        Err(_) => {
            // Keep malformed/nonexistent usernames from becoming a cheap timing oracle.
            let _ = hash_password("dummy authentication workload")?;
            return Err(AuthError::InvalidCredentials);
        }
    };

    if password.chars().count() > MAX_PASSWORD_CHARS || password.len() > MAX_PASSWORD_BYTES {
        let _ = hash_password("dummy authentication workload")?;
        return Err(AuthError::InvalidCredentials);
    }

    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT id,password_hash,is_active,credential_version,
                COALESCE(locked_until > now(),FALSE) AS is_locked
         FROM host_users
         WHERE username_normalized=$1
         FOR UPDATE",
    )
    .bind(&normalized)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(row) = row else {
        let _ = hash_password("dummy authentication workload")?;
        insert_security_event(
            &mut tx,
            None,
            None,
            None,
            "auth.login_failed",
            request_id,
            json!({"username_fingerprint": username_fingerprint(&normalized)}),
        )
        .await?;
        tx.commit().await?;
        return Err(AuthError::InvalidCredentials);
    };

    let user_id: Uuid = row.try_get("id")?;
    let encoded_hash: String = row.try_get("password_hash")?;
    let is_active: bool = row.try_get("is_active")?;
    let credential_version: i64 = row.try_get("credential_version")?;
    let is_locked: bool = row.try_get("is_locked")?;
    // Verify even inactive and currently locked users so the common failure
    // response does not reveal account state through a trivial timing difference.
    let password_matches = verify_password(&encoded_hash, password);

    if !is_active || is_locked || !password_matches {
        if is_active && !is_locked && !password_matches {
            sqlx::query(
                "UPDATE host_users
                 SET failed_login_count =
                     CASE WHEN locked_until IS NOT NULL AND locked_until <= now()
                          THEN 1 ELSE LEAST(failed_login_count + 1,$2) END,
                     locked_until =
                     CASE WHEN
                         (CASE WHEN locked_until IS NOT NULL AND locked_until <= now()
                               THEN 1 ELSE failed_login_count + 1 END) >= $2
                         THEN now() + interval '15 minutes' ELSE NULL END,
                     updated_at=now()
                 WHERE id=$1",
            )
            .bind(user_id)
            .bind(LOCK_AFTER_FAILURES)
            .execute(&mut *tx)
            .await?;
        }

        insert_security_event(
            &mut tx,
            None,
            None,
            Some(user_id),
            "auth.login_failed",
            request_id,
            json!({"username_fingerprint": username_fingerprint(&normalized)}),
        )
        .await?;
        tx.commit().await?;
        return Err(AuthError::InvalidCredentials);
    }

    sqlx::query(
        "UPDATE host_users
         SET failed_login_count=0,locked_until=NULL,last_login_at=now(),updated_at=now()
         WHERE id=$1",
    )
    .bind(user_id)
    .execute(&mut *tx)
    .await?;

    let bearer_token = new_session_token();
    let token_hash = Sha256::digest(bearer_token.as_bytes()).to_vec();
    let session_id = Uuid::new_v4();
    let expires_at: DateTime<Utc> =
        sqlx::query_scalar("SELECT now() + interval '15 minutes'")
            .fetch_one(&mut *tx)
            .await?;

    sqlx::query(
        "INSERT INTO host_sessions(id,user_id,token_hash,credential_version,expires_at)
         VALUES($1,$2,$3,$4,$5)",
    )
    .bind(session_id)
    .bind(user_id)
    .bind(token_hash)
    .bind(credential_version)
    .bind(expires_at)
    .execute(&mut *tx)
    .await?;

    insert_security_event(
        &mut tx,
        None,
        Some(user_id),
        Some(user_id),
        "auth.login_succeeded",
        request_id,
        json!({"session_id": session_id}),
    )
    .await?;

    tx.commit().await?;
    Ok(SessionGrant {
        user_id,
        bearer_token,
        expires_at,
    })
}

pub async fn authorize_session(
    pool: &PgPool,
    bearer_token: &str,
    company_id: Uuid,
    permission: &str,
    request_id: Uuid,
) -> Result<ActorContext, AuthError> {
    if permission.is_empty() || permission.len() > 64 {
        return Err(AuthError::Forbidden);
    }
    let Some(token_hash) = session_token_digest(bearer_token) else {
        return Err(AuthError::Unauthenticated);
    };

    let mut tx = pool.begin().await?;
    let identity: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT u.id,s.id
         FROM host_sessions s
         JOIN host_users u ON u.id=s.user_id
         WHERE s.token_hash=$1
           AND s.revoked_at IS NULL
           AND s.expires_at > now()
           AND u.is_active
           AND s.credential_version=u.credential_version
         FOR SHARE OF s,u",
    )
    .bind(token_hash)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((user_id, session_id)) = identity else {
        tx.rollback().await?;
        return Err(AuthError::Unauthenticated);
    };

    let role_key: Option<String> = sqlx::query_scalar(
        "SELECT m.role_key
         FROM company_memberships m
         JOIN host_role_permissions rp ON rp.role_key=m.role_key
         WHERE m.company_id=$1 AND m.user_id=$2
           AND m.is_active AND rp.permission_key=$3
         FOR SHARE OF m",
    )
    .bind(company_id)
    .bind(user_id)
    .bind(permission)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(role_key) = role_key else {
        let company_exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM companies WHERE id=$1)")
                .bind(company_id)
                .fetch_one(&mut *tx)
                .await?;
        insert_security_event(
            &mut tx,
            company_exists.then_some(company_id),
            Some(user_id),
            None,
            "authorization.denied",
            request_id,
            json!({"permission": permission}),
        )
        .await?;
        tx.commit().await?;
        return Err(AuthError::Forbidden);
    };

    tx.commit().await?;
    Ok(ActorContext {
        session_id,
        user_id,
        company_id,
        role_key,
        permission: permission.to_string(),
        request_id,
    })
}

pub async fn revoke_session(
    pool: &PgPool,
    bearer_token: &str,
    request_id: Uuid,
) -> Result<(), AuthError> {
    let Some(token_hash) = session_token_digest(bearer_token) else {
        return Err(AuthError::Unauthenticated);
    };
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT s.id,s.user_id
         FROM host_sessions s
         JOIN host_users u ON u.id=s.user_id
         WHERE s.token_hash=$1
           AND s.revoked_at IS NULL
           AND s.expires_at > now()
           AND s.credential_version=u.credential_version
           AND u.is_active
         FOR UPDATE OF s",
    )
    .bind(token_hash)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Err(AuthError::Unauthenticated);
    };
    let session_id: Uuid = row.try_get("id")?;
    let user_id: Uuid = row.try_get("user_id")?;

    sqlx::query("UPDATE host_sessions SET revoked_at=now() WHERE id=$1")
        .bind(session_id)
        .execute(&mut *tx)
        .await?;
    insert_security_event(
        &mut tx,
        None,
        Some(user_id),
        Some(user_id),
        "auth.session_revoked",
        request_id,
        json!({"session_id": session_id}),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}


/// Revalidate a previously authorized actor inside the financial transaction.
/// The actor's company and permission are server-derived; current membership is
/// checked again to close the authorization-to-posting race.
pub(crate) async fn validate_actor_in_transaction(
    tx: &mut Transaction<'_, Postgres>,
    actor: &ActorContext,
    company_id: Uuid,
    required_permission: &str,
) -> Result<(), AuthError> {
    if actor.company_id != company_id || actor.permission != required_permission {
        return Err(AuthError::Forbidden);
    }
    let authorized: Option<Uuid> = sqlx::query_scalar(
        "SELECT m.user_id
         FROM company_memberships m
         JOIN host_users u ON u.id=m.user_id
         JOIN host_sessions s ON s.user_id=u.id AND s.id=$4
         JOIN host_role_permissions rp ON rp.role_key=m.role_key
         WHERE m.company_id=$1 AND m.user_id=$2
           AND m.is_active AND u.is_active
           AND s.revoked_at IS NULL AND s.expires_at > clock_timestamp()
           AND s.credential_version=u.credential_version
           AND rp.permission_key=$3
         FOR SHARE OF m,u,s",
    )
    .bind(company_id)
    .bind(actor.user_id)
    .bind(required_permission)
    .bind(actor.session_id)
    .fetch_optional(&mut **tx)
    .await?;
    if authorized.is_none() {
        return Err(AuthError::Forbidden);
    }
    Ok(())
}

/// Persist a financial audit event in the same transaction as the posting.
pub(crate) async fn record_financial_audit_event(
    tx: &mut Transaction<'_, Postgres>,
    actor: &ActorContext,
    event_type: &str,
    target_type: &str,
    target_id: Uuid,
    journal_entry_id: Option<Uuid>,
    metadata: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO host_security_audit_events(
            id,company_id,actor_user_id,event_type,request_id,metadata,
            target_type,target_id,journal_entry_id
         ) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(Uuid::new_v4())
    .bind(actor.company_id)
    .bind(actor.user_id)
    .bind(event_type)
    .bind(actor.request_id)
    .bind(metadata)
    .bind(target_type)
    .bind(target_id)
    .bind(journal_entry_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn actor_management_role(
    tx: &mut Transaction<'_, Postgres>,
    actor: &ActorContext,
) -> Result<String, AuthError> {
    validate_actor_in_transaction(tx, actor, actor.company_id, "users.manage").await?;
    let role: Option<String> = sqlx::query_scalar(
        "SELECT m.role_key
         FROM company_memberships m
         JOIN host_users u ON u.id=m.user_id
         JOIN host_role_permissions rp ON rp.role_key=m.role_key
         WHERE m.company_id=$1 AND m.user_id=$2
           AND m.is_active AND u.is_active
           AND rp.permission_key='users.manage'
         FOR SHARE OF m,u",
    )
    .bind(actor.company_id)
    .bind(actor.user_id)
    .fetch_optional(&mut **tx)
    .await?;
    role.ok_or(AuthError::Forbidden)
}

pub async fn create_user(
    pool: &PgPool,
    actor: &ActorContext,
    username: &str,
    password: &str,
    role_key: &str,
) -> Result<Uuid, AuthError> {
    let normalized = normalize_username(username)?;
    let encoded_hash = hash_password(password)?;
    let mut tx = pool.begin().await?;
    let actor_role = actor_management_role(&mut tx, actor).await?;
    let role_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM host_roles WHERE role_key=$1)")
            .bind(role_key)
            .fetch_one(&mut *tx)
            .await?;
    if !role_exists || (role_key == "owner" && actor_role != "owner") {
        return Err(AuthError::Forbidden);
    }

    let user_id = Uuid::new_v4();
    sqlx::query("INSERT INTO host_users(id,username,password_hash) VALUES($1,$2,$3)")
        .bind(user_id)
        .bind(normalized)
        .bind(encoded_hash)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO company_memberships(company_id,user_id,role_key)
         VALUES($1,$2,$3)",
    )
    .bind(actor.company_id)
    .bind(user_id)
    .bind(role_key)
    .execute(&mut *tx)
    .await?;

    insert_security_event(
        &mut tx,
        Some(actor.company_id),
        Some(actor.user_id),
        Some(user_id),
        "user.created",
        actor.request_id,
        json!({"role_key": role_key}),
    )
    .await?;
    insert_security_event(
        &mut tx,
        Some(actor.company_id),
        Some(actor.user_id),
        Some(user_id),
        "membership.created",
        actor.request_id,
        json!({"role_key": role_key}),
    )
    .await?;
    tx.commit().await?;
    Ok(user_id)
}

pub async fn set_company_membership(
    pool: &PgPool,
    actor: &ActorContext,
    target_user_id: Uuid,
    role_key: &str,
    is_active: bool,
) -> Result<(), AuthError> {
    let mut tx = pool.begin().await?;
    // Serialize ownership changes before taking membership locks.
    sqlx::query("SELECT id FROM companies WHERE id=$1 FOR UPDATE")
        .bind(actor.company_id).fetch_one(&mut *tx).await?;
    let actor_role = actor_management_role(&mut tx, actor).await?;
    let role_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM host_roles WHERE role_key=$1)")
            .bind(role_key)
            .fetch_one(&mut *tx)
            .await?;
    if !role_exists || (role_key == "owner" && actor_role != "owner") {
        return Err(AuthError::Forbidden);
    }

    let target_active: bool = sqlx::query_scalar(
        "SELECT is_active FROM host_users WHERE id=$1 FOR SHARE",
    )
    .bind(target_user_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AuthError::Forbidden)?;
    if !target_active {
        return Err(AuthError::Forbidden);
    }

    let existing = sqlx::query(
        "SELECT role_key,is_active FROM company_memberships
         WHERE company_id=$1 AND user_id=$2 FOR UPDATE",
    )
    .bind(actor.company_id)
    .bind(target_user_id)
    .fetch_optional(&mut *tx)
    .await?;

    if let Some(row) = existing {
        let old_role: String = row.try_get("role_key")?;
        let old_active: bool = row.try_get("is_active")?;
        if old_role == "owner" && actor_role != "owner" {
            return Err(AuthError::Forbidden);
        }
        if old_role == "owner" && old_active && (role_key != "owner" || !is_active) {
            let active_owners: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM company_memberships m JOIN host_users u ON u.id=m.user_id
                 WHERE m.company_id=$1 AND m.role_key='owner' AND m.is_active AND u.is_active",
            )
            .bind(actor.company_id)
            .fetch_one(&mut *tx)
            .await?;
            if active_owners <= 1 {
                return Err(AuthError::LastActiveOwner);
            }
        }

        if old_role == role_key && old_active == is_active {
            tx.commit().await?;
            return Ok(());
        }

        sqlx::query(
            "UPDATE company_memberships
             SET role_key=$3,is_active=$4,updated_at=now()
             WHERE company_id=$1 AND user_id=$2",
        )
        .bind(actor.company_id)
        .bind(target_user_id)
        .bind(role_key)
        .bind(is_active)
        .execute(&mut *tx)
        .await?;

        let event_type = if old_active && !is_active {
            "membership.deactivated"
        } else if !old_active && is_active {
            "membership.reactivated"
        } else {
            "membership.role_changed"
        };
        insert_security_event(
            &mut tx,
            Some(actor.company_id),
            Some(actor.user_id),
            Some(target_user_id),
            event_type,
            actor.request_id,
            json!({"old_role": old_role, "new_role": role_key, "is_active": is_active}),
        )
        .await?;
    } else {
        sqlx::query(
            "INSERT INTO company_memberships(company_id,user_id,role_key,is_active)
             VALUES($1,$2,$3,$4)",
        )
        .bind(actor.company_id)
        .bind(target_user_id)
        .bind(role_key)
        .bind(is_active)
        .execute(&mut *tx)
        .await?;
        insert_security_event(
            &mut tx,
            Some(actor.company_id),
            Some(actor.user_id),
            Some(target_user_id),
            "membership.created",
            actor.request_id,
            json!({"role_key": role_key, "is_active": is_active}),
        )
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

pub async fn change_own_password(
    pool: &PgPool,
    bearer_token: &str,
    current_password: &str,
    new_password: &str,
    request_id: Uuid,
) -> Result<(), AuthError> {
    let Some(token_hash) = session_token_digest(bearer_token) else {
        return Err(AuthError::Unauthenticated);
    };
    let new_hash = hash_password(new_password)?;
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT u.id,u.password_hash
         FROM host_sessions s
         JOIN host_users u ON u.id=s.user_id
         WHERE s.token_hash=$1 AND s.revoked_at IS NULL
           AND s.expires_at > now() AND u.is_active
           AND s.credential_version=u.credential_version
         FOR UPDATE OF s,u",
    )
    .bind(token_hash)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Err(AuthError::Unauthenticated);
    };
    let user_id: Uuid = row.try_get("id")?;
    let current_hash: String = row.try_get("password_hash")?;
    if !verify_password(&current_hash, current_password) {
        insert_security_event(
            &mut tx,
            None,
            Some(user_id),
            Some(user_id),
            "auth.password_change_failed",
            request_id,
            json!({}),
        )
        .await?;
        tx.commit().await?;
        return Err(AuthError::InvalidCredentials);
    }

    sqlx::query(
        "UPDATE host_users
         SET password_hash=$2,credential_version=credential_version+1,
             failed_login_count=0,locked_until=NULL,updated_at=now()
         WHERE id=$1",
    )
    .bind(user_id)
    .bind(new_hash)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE host_sessions SET revoked_at=now()
         WHERE user_id=$1 AND revoked_at IS NULL",
    )
    .bind(user_id)
    .execute(&mut *tx)
    .await?;
    insert_security_event(
        &mut tx,
        None,
        Some(user_id),
        Some(user_id),
        "user.password_changed",
        request_id,
        json!({}),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_hash_is_argon2id_and_policy_is_bounded() {
        let encoded = hash_password("correct horse battery staple").unwrap();
        assert!(encoded.starts_with("$argon2id$"));
        assert!(verify_password(&encoded, "correct horse battery staple"));
        assert!(!verify_password(&encoded, "incorrect password"));
        assert!(matches!(hash_password("short"), Err(AuthError::WeakPassword)));
        assert!(matches!(
            hash_password(&"x".repeat(MAX_PASSWORD_CHARS + 1)),
            Err(AuthError::WeakPassword)
        ));
        assert!(matches!(
            hash_password(&"x".repeat(MAX_PASSWORD_BYTES + 1)),
            Err(AuthError::WeakPassword)
        ));
    }

    #[test]
    fn usernames_are_canonical_and_restricted() {
        assert_eq!(normalize_username("  DAVOOD.Admin  ").unwrap(), "davood.admin");
        assert!(normalize_username("ab").is_err());
        assert!(normalize_username("name with spaces").is_err());
        assert!(normalize_username("نام‌کاربری").is_err());
    }

    #[test]
    fn session_token_is_opaque_and_digest_is_fixed_length() {
        let token = new_session_token();
        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(session_token_digest(&token).unwrap().len(), 32);
        assert!(session_token_digest("not-a-token").is_none());
    }
}
