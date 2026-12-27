use chrono::{Duration, Utc};
use factor_easypro_host::auth::{
    authenticate, authorize_session, change_own_password, create_user, hash_password,
    revoke_session, set_company_membership, AuthError,
};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

async fn company(pool: &PgPool, name: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO companies(id,name) VALUES($1,$2)")
        .bind(id)
        .bind(name)
        .execute(pool)
        .await
        .unwrap();
    id
}

async fn user(
    pool: &PgPool,
    company_id: Uuid,
    username: &str,
    password: &str,
    role: &str,
) -> Uuid {
    let id = Uuid::new_v4();
    let encoded = hash_password(password).unwrap();
    sqlx::query("INSERT INTO host_users(id,username,password_hash) VALUES($1,$2,$3)")
        .bind(id)
        .bind(username)
        .bind(encoded)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO company_memberships(company_id,user_id,role_key) VALUES($1,$2,$3)",
    )
    .bind(company_id)
    .bind(id)
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    id
}

#[sqlx::test(migrations = "./migrations")]
async fn login_stores_only_token_digest_and_enforces_company_role_permissions(pool: PgPool) {
    let company_a = company(&pool, "Company A").await;
    let company_b = company(&pool, "Company B").await;
    let user_id = user(
        &pool,
        company_a,
        "cashier01",
        "correct horse battery staple",
        "cashier",
    )
    .await;

    let grant = authenticate(
        &pool,
        "CASHIER01",
        "correct horse battery staple",
        Uuid::new_v4(),
    )
    .await
    .unwrap();
    assert_eq!(grant.user_id, user_id);
    assert_eq!(grant.bearer_token.len(), 64);

    let stored_hash: Vec<u8> = sqlx::query_scalar(
        "SELECT token_hash FROM host_sessions WHERE user_id=$1",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored_hash, Sha256::digest(grant.bearer_token.as_bytes()).to_vec());
    assert_ne!(stored_hash.as_slice(), grant.bearer_token.as_bytes());

    let actor = authorize_session(
        &pool,
        &grant.bearer_token,
        company_a,
        "sales.post",
        Uuid::new_v4(),
    )
    .await
    .unwrap();
    assert_eq!(actor.user_id, user_id);
    assert_eq!(actor.company_id, company_a);
    assert_eq!(actor.role_key, "cashier");

    assert!(matches!(
        authorize_session(
            &pool,
            &grant.bearer_token,
            company_a,
            "purchases.post",
            Uuid::new_v4()
        )
        .await,
        Err(AuthError::Forbidden)
    ));
    assert!(matches!(
        authorize_session(
            &pool,
            &grant.bearer_token,
            company_b,
            "sales.read",
            Uuid::new_v4()
        )
        .await,
        Err(AuthError::Forbidden)
    ));

    let denied: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM host_security_audit_events
         WHERE actor_user_id=$1 AND event_type='authorization.denied'",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(denied, 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn concurrent_failed_logins_apply_account_lockout_and_do_not_accept_correct_password(pool: PgPool) {
    let company_id = company(&pool, "Lockout Company").await;
    let user_id = user(
        &pool,
        company_id,
        "lockout01",
        "correct horse battery staple",
        "owner",
    )
    .await;

    let request_ids = (0..5).map(|_| Uuid::new_v4()).collect::<Vec<_>>();
    let (a, b, c, d, e) = tokio::join!(
        authenticate(&pool, "lockout01", "wrong password 1", request_ids[0]),
        authenticate(&pool, "lockout01", "wrong password 2", request_ids[1]),
        authenticate(&pool, "lockout01", "wrong password 3", request_ids[2]),
        authenticate(&pool, "lockout01", "wrong password 4", request_ids[3]),
        authenticate(&pool, "lockout01", "wrong password 5", request_ids[4]),
    );
    for result in [a, b, c, d, e] {
        assert!(matches!(result, Err(AuthError::InvalidCredentials)));
    }

    let (failed_count, locked_until): (i16, Option<chrono::DateTime<Utc>>) =
        sqlx::query_as(
            "SELECT failed_login_count,locked_until FROM host_users WHERE id=$1",
        )
        .bind(user_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(failed_count, 5);
    assert!(locked_until.is_some());
    assert!(matches!(
        authenticate(
            &pool,
            "lockout01",
            "correct horse battery staple",
            Uuid::new_v4()
        )
        .await,
        Err(AuthError::InvalidCredentials)
    ));
}

#[sqlx::test(migrations = "./migrations")]
async fn session_revocation_expiry_and_password_change_invalidate_old_tokens(pool: PgPool) {
    let company_id = company(&pool, "Session Company").await;
    let user_id = user(
        &pool,
        company_id,
        "session01",
        "correct horse battery staple",
        "owner",
    )
    .await;

    let first = authenticate(
        &pool,
        "session01",
        "correct horse battery staple",
        Uuid::new_v4(),
    )
    .await
    .unwrap();
    revoke_session(&pool, &first.bearer_token, Uuid::new_v4())
        .await
        .unwrap();
    assert!(matches!(
        authorize_session(
            &pool,
            &first.bearer_token,
            company_id,
            "company.read",
            Uuid::new_v4()
        )
        .await,
        Err(AuthError::Unauthenticated)
    ));

    let expired_token = "a".repeat(64);
    let expired_hash = Sha256::digest(expired_token.as_bytes()).to_vec();
    sqlx::query(
        "INSERT INTO host_sessions(id,user_id,token_hash,credential_version,created_at,expires_at)
         VALUES($1,$2,$3,1,now()-interval '2 hours',now()-interval '1 hour')",
    )
    .bind(Uuid::new_v4())
    .bind(user_id)
    .bind(expired_hash)
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        authorize_session(
            &pool,
            &expired_token,
            company_id,
            "company.read",
            Uuid::new_v4()
        )
        .await,
        Err(AuthError::Unauthenticated)
    ));

    let second = authenticate(
        &pool,
        "session01",
        "correct horse battery staple",
        Uuid::new_v4(),
    )
    .await
    .unwrap();
    change_own_password(
        &pool,
        &second.bearer_token,
        "correct horse battery staple",
        "new correct horse battery staple",
        Uuid::new_v4(),
    )
    .await
    .unwrap();
    assert!(matches!(
        authorize_session(
            &pool,
            &second.bearer_token,
            company_id,
            "company.read",
            Uuid::new_v4()
        )
        .await,
        Err(AuthError::Unauthenticated)
    ));
    assert!(matches!(
        authenticate(
            &pool,
            "session01",
            "correct horse battery staple",
            Uuid::new_v4()
        )
        .await,
        Err(AuthError::InvalidCredentials)
    ));
    assert!(authenticate(
        &pool,
        "session01",
        "new correct horse battery staple",
        Uuid::new_v4()
    )
    .await
    .is_ok());
}

#[sqlx::test(migrations = "./migrations")]
async fn user_management_is_audited_and_last_active_owner_is_protected(pool: PgPool) {
    let company_id = company(&pool, "Membership Company").await;
    let owner_id = user(
        &pool,
        company_id,
        "owner01",
        "owner secure password",
        "owner",
    )
    .await;

    let owner_session = authenticate(
        &pool,
        "owner01",
        "owner secure password",
        Uuid::new_v4(),
    )
    .await
    .unwrap();
    let actor = authorize_session(
        &pool,
        &owner_session.bearer_token,
        company_id,
        "users.manage",
        Uuid::new_v4(),
    )
    .await
    .unwrap();

    let new_user_id = create_user(
        &pool,
        &actor,
        "accountant01",
        "accountant secure password",
        "accountant",
    )
    .await
    .unwrap();

    let actor_for_change = authorize_session(
        &pool,
        &owner_session.bearer_token,
        company_id,
        "users.manage",
        Uuid::new_v4(),
    )
    .await
    .unwrap();
    set_company_membership(
        &pool,
        &actor_for_change,
        new_user_id,
        "viewer",
        true,
    )
    .await
    .unwrap();

    let role: String = sqlx::query_scalar(
        "SELECT role_key FROM company_memberships WHERE company_id=$1 AND user_id=$2",
    )
    .bind(company_id)
    .bind(new_user_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(role, "viewer");

    let owner_actor = authorize_session(
        &pool,
        &owner_session.bearer_token,
        company_id,
        "users.manage",
        Uuid::new_v4(),
    )
    .await
    .unwrap();
    assert!(matches!(
        set_company_membership(&pool, &owner_actor, owner_id, "admin", true).await,
        Err(AuthError::LastActiveOwner)
    ));

    let events: Vec<(String, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        "SELECT event_type,actor_user_id,subject_user_id
         FROM host_security_audit_events
         WHERE company_id=$1 AND subject_user_id=$2
         ORDER BY occurred_at,id",
    )
    .bind(company_id)
    .bind(new_user_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].0, "user.created");
    assert_eq!(events[1].0, "membership.created");
    assert!(events.iter().all(|event| event.1 == Some(owner_id)));
    assert!(events.iter().all(|event| event.2 == Some(new_user_id)));

    let changed = sqlx::query(
        "UPDATE host_security_audit_events SET metadata='{}'::jsonb WHERE company_id=$1",
    )
    .bind(company_id)
    .execute(&pool)
    .await;
    assert!(changed.is_err());
    let deleted = sqlx::query(
        "DELETE FROM host_security_audit_events WHERE company_id=$1",
    )
    .bind(company_id)
    .execute(&pool)
    .await;
    assert!(deleted.is_err());
    assert!(sqlx::query("TRUNCATE host_security_audit_events")
        .execute(&pool)
        .await
        .is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn invalid_usernames_and_passwords_are_rejected_without_creating_identities(pool: PgPool) {
    let company_id = company(&pool, "Validation Company").await;
    let owner_id = user(
        &pool,
        company_id,
        "owner02",
        "owner secure password",
        "owner",
    )
    .await;
    let grant = authenticate(
        &pool,
        "owner02",
        "owner secure password",
        Uuid::new_v4(),
    )
    .await
    .unwrap();
    let actor = authorize_session(
        &pool,
        &grant.bearer_token,
        company_id,
        "users.manage",
        Uuid::new_v4(),
    )
    .await
    .unwrap();

    assert!(matches!(
        create_user(&pool, &actor, "bad username", "a sufficiently long password", "viewer").await,
        Err(AuthError::InvalidUsername)
    ));
    assert!(matches!(
        create_user(&pool, &actor, "newuser01", "short", "viewer").await,
        Err(AuthError::WeakPassword)
    ));

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM host_users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    assert_eq!(
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM host_users WHERE id=$1")
            .bind(owner_id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        owner_id
    );
}
