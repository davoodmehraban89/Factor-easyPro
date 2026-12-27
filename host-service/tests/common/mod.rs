use factor_easypro_host::auth::{authorize_session, hash_password, ActorContext};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

/// Create a synthetic Host identity/session for integration tests. Production
/// code must obtain ActorContext only from the authenticated Host session.
pub async fn actor_for_company(
    pool: &PgPool,
    company_id: Uuid,
    role_key: &str,
    permission: &str,
) -> (ActorContext, String) {
    let user_id = Uuid::new_v4();
    let username = format!("test_{}", Uuid::new_v4().simple());
    let password_hash = hash_password("integration test actor password").unwrap();
    sqlx::query("INSERT INTO host_users(id,username,password_hash) VALUES($1,$2,$3)")
        .bind(user_id)
        .bind(username)
        .bind(password_hash)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO company_memberships(company_id,user_id,role_key) VALUES($1,$2,$3)",
    )
    .bind(company_id)
    .bind(user_id)
    .bind(role_key)
    .execute(pool)
    .await
    .unwrap();

    let bearer_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let token_hash = Sha256::digest(bearer_token.as_bytes()).to_vec();
    sqlx::query(
        "INSERT INTO host_sessions(id,user_id,token_hash,credential_version,expires_at)
         VALUES($1,$2,$3,1,now()+interval '15 minutes')",
    )
    .bind(Uuid::new_v4())
    .bind(user_id)
    .bind(token_hash)
    .execute(pool)
    .await
    .unwrap();

    let actor = authorize_session(
        pool,
        &bearer_token,
        company_id,
        permission,
        Uuid::new_v4(),
    )
    .await
    .unwrap();
    (actor, bearer_token)
}
