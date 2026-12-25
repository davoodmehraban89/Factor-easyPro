use factor_easypro_host::{connect_and_migrate, router, AppState};
use sqlx::postgres::PgPoolOptions;
use std::{env, net::SocketAddr, time::Duration};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();

    let database_url = env::var("FACTOR_HOST_DATABASE_URL")
        .map_err(|_| "FACTOR_HOST_DATABASE_URL is required")?;
    let api_token = env::var("FACTOR_HOST_API_TOKEN")
        .map_err(|_| "FACTOR_HOST_API_TOKEN is required; use a random secret of at least 32 bytes")?;
    if api_token.as_bytes().len() < 32 {
        return Err("FACTOR_HOST_API_TOKEN must contain at least 32 bytes".into());
    }

    let bind: SocketAddr = env::var("FACTOR_HOST_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8787".to_string())
        .parse()?;
    if !bind.ip().is_loopback() {
        return Err("This proof-of-concept refuses non-loopback binding. LAN exposure requires TLS, client enrollment and security review.".into());
    }

    let pool = PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(5))
        .connect(&database_url)
        .await?;
    connect_and_migrate(&pool).await?;

    let app = router(AppState { pool, api_token });
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!(address = %bind, "Factor-easyPro Host PoC listening on loopback only");
    axum::serve(listener, app).with_graceful_shutdown(shutdown_signal()).await?;
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("shutdown signal received");
}
