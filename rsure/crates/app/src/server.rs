//! Start-up and shutdown of the server.

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use kernel::AppState;
use kernel::backup;
use kernel::config::Config;
use kernel::jobs::{Registry, Runner, RunnerSettings};
use tokio::net::TcpListener;

/// Where the translation files are: `RSURE_LOCALES_DIR`, else `locales` next to the working
/// directory, else the workspace's `rsure/locales` this binary was built from.
pub fn locales_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("RSURE_LOCALES_DIR") {
        return PathBuf::from(dir);
    }
    let local = PathBuf::from("locales");
    if local.is_dir() {
        return local;
    }
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../locales"))
}

/// Everything the server and the command line need before they start: column encryption,
/// translations, and a database with the baseline schema and RSure's migrations.
pub async fn prepare_runtime(config: Config) -> anyhow::Result<AppState> {
    match config.encryption()? {
        Some(encryption) => kernel::encryption::install(Some(encryption)),
        None => tracing::warn!(
            "no encryption keys: names, emails and user agents are stored as plain text"
        ),
    }
    kernel::i18n::init(&locales_dir()).context("loading translations")?;
    let db = kernel::db::connect(&config.database_url)
        .await
        .context("connecting to the database")?;
    if kernel::db::migrations_pending(&db).await? {
        let file = backup::create(
            &config,
            backup::Reason::BeforeMigration,
            chrono::Utc::now().naive_utc(),
        )
        .await
        .context("backing up the database before migrating it")?;
        tracing::info!(file = %file.display(), "backed up the database before migrating");
    }
    kernel::db::prepare(&db)
        .await
        .context("preparing the database")?;
    let (_, hooks) = crate::registries();
    Ok(AppState {
        db,
        config: Arc::new(config),
        hooks: Arc::new(hooks),
        events: kernel::events::Events::default(),
    })
}

/// Serves the app on `listener` and runs the job workers until `shutdown` completes, then stops
/// accepting connections, lets requests in flight finish, and waits for running jobs.
pub async fn run(
    state: AppState,
    jobs: Registry,
    listener: TcpListener,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    let runner = Runner::start(state.clone(), Arc::new(jobs), RunnerSettings::default());
    let served = axum::serve(listener, crate::app(state))
        .with_graceful_shutdown(shutdown)
        .await;
    runner.shutdown().await;
    served.context("serving")
}

/// `rsure serve`.
pub async fn serve(config: Config) -> anyhow::Result<()> {
    if config.dev_autologin {
        tracing::warn!("SURE_DEV_AUTOLOGIN is on: every request acts as the first user");
    }
    let bind = config.bind;
    let state = prepare_runtime(config).await?;
    let (jobs, _) = crate::registries();
    let listener = TcpListener::bind(bind)
        .await
        .with_context(|| format!("binding {bind}"))?;
    tracing::info!("listening on http://{}", listener.local_addr()?);
    run(state, jobs, listener, shutdown_signal()).await?;
    tracing::info!("stopped");
    Ok(())
}

/// Ctrl-C, or SIGTERM where there is one.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}
