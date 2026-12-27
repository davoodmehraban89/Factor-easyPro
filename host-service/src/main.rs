use factor_easypro_host::{connect_and_migrate, router, AppState};
use sqlx::postgres::PgPoolOptions;
use std::{env, error::Error, future::Future, net::SocketAddr, time::Duration};
use tracing_subscriber::EnvFilter;

const DEFAULT_BIND: &str = "127.0.0.1:8787";

fn initialize_logging() {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();
}

async fn run_host<F>(shutdown: F) -> Result<(), Box<dyn Error + Send + Sync>>
where
    F: Future<Output = ()> + Send + 'static,
{
    run_host_with_ready(shutdown, || {}).await
}

async fn run_host_with_ready<F, R>(shutdown: F, on_ready: R) -> Result<(), Box<dyn Error + Send + Sync>>
where
    F: Future<Output = ()> + Send + 'static,
    R: FnOnce() + Send + 'static,
{
    let database_url = env::var("FACTOR_HOST_DATABASE_URL")
        .map_err(|_| "FACTOR_HOST_DATABASE_URL is required")?;
    let api_token = env::var("FACTOR_HOST_API_TOKEN")
        .map_err(|_| "FACTOR_HOST_API_TOKEN is required; use a random secret of at least 32 bytes")?;
    if api_token.len() < 32 {
        return Err("FACTOR_HOST_API_TOKEN must contain at least 32 bytes".into());
    }

    let bind: SocketAddr = env::var("FACTOR_HOST_BIND")
        .unwrap_or_else(|_| DEFAULT_BIND.to_string())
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
    // The Windows SCM must not see RUNNING until configuration, database
    // migrations and the loopback listener are all ready.
    on_ready();
    axum::serve(listener, app).with_graceful_shutdown(shutdown).await?;
    Ok(())
}

#[cfg(not(windows))]
#[tokio::main]
async fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    initialize_logging();
    run_host(async {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("shutdown signal received");
    })
    .await
}

#[cfg(windows)]
fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    if env::args().any(|arg| arg == "--console") {
        initialize_logging();
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
        return runtime.block_on(run_host(async {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("console shutdown signal received");
        }));
    }

    windows_service::service_dispatcher::start(SERVICE_NAME, ffi_service_main)?;
    Ok(())
}

#[cfg(windows)]
const SERVICE_NAME: &str = "FactorEasyProHost";

#[cfg(windows)]
windows_service::define_windows_service!(ffi_service_main, service_main);

#[cfg(windows)]
fn service_main(_arguments: Vec<std::ffi::OsString>) {
    if let Err(error) = run_windows_service() {
        eprintln!("Factor-easyPro Host service stopped with error: {error}");
    }
}

#[cfg(windows)]
fn run_windows_service() -> Result<(), Box<dyn Error + Send + Sync>> {
    use windows_service::{
        service::{
            ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
            ServiceType,
        },
        service_control_handler::{self, ServiceControlHandlerResult},
    };

    initialize_logging();

    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    let handler = move |control| match control {
        ServiceControl::Stop => {
            let _ = shutdown_tx.send(true);
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let status_handle = service_control_handler::register(SERVICE_NAME, handler)?;

    let make_status = |state| ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: ServiceControlAccept::STOP,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::from_secs(10),
        process_id: None,
    };

    let mut start_pending = make_status(ServiceState::StartPending);
    start_pending.checkpoint = 1;
    start_pending.wait_hint = Duration::from_secs(30);
    status_handle.set_service_status(start_pending)?;
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;

    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let service_task = runtime.spawn(run_host_with_ready(
        async move {
            if !*shutdown_rx.borrow() {
                let _ = shutdown_rx.changed().await;
            }
            tracing::info!("Windows Service stop requested");
        },
        move || {
            let _ = ready_tx.send(());
        },
    ));

    // If startup fails, the readiness sender is dropped and the SCM receives a
    // non-zero STOPPED status. On success, report RUNNING only after /health/ready
    // can reach the migrated database and the listener has been bound.
    if runtime.block_on(ready_rx).is_err() {
        let result = runtime.block_on(service_task)?;
        let mut stopped_status = make_status(ServiceState::Stopped);
        stopped_status.exit_code = if result.is_ok() {
            ServiceExitCode::Win32(0)
        } else {
            ServiceExitCode::Win32(1)
        };
        status_handle.set_service_status(stopped_status)?;
        return result;
    }

    status_handle.set_service_status(make_status(ServiceState::Running))?;
    let result = runtime.block_on(service_task)?;
    let mut stopped_status = make_status(ServiceState::Stopped);
    stopped_status.exit_code = if result.is_ok() {
        ServiceExitCode::Win32(0)
    } else {
        // A non-zero service exit code allows the configured SCM recovery actions to run.
        ServiceExitCode::Win32(1)
    };
    status_handle.set_service_status(stopped_status)?;
    result
}
