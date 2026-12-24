//! The Rust Phabricator service: answers the Conduit methods it implements
//! and hands the others back to PHP through nginx.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use phab_conduit::Registry;
use phab_server::AppState;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

fn init_logging() {
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with(tracing_subscriber::fmt::layer().json())
        .with(sentry::integrations::tracing::layer())
        .init();
}

fn methods(login: bool) -> Registry {
    let mut registry = Registry::default();
    if login {
        phab_app_auth::register(&mut registry);
    }
    phab_app_auth::register_queries(&mut registry);
    phab_app_conduit::register(&mut registry);
    phab_app_people::register(&mut registry);
    phab_app_feed::register(&mut registry);
    phab_app_differential::register(&mut registry);
    phab_app_diffusion::register(&mut registry);
    phab_app_project::register(&mut registry);
    phab_app_phid::register(&mut registry);
    phab_app_policy::register(&mut registry);
    phab_app_files::register(&mut registry);
    phab_app_flag::register(&mut registry);
    phab_app_remarkup::register(&mut registry);
    phab_app_harbormaster::register(&mut registry);
    phab_app_dashboard::register(&mut registry);
    registry.register(phab_web::ReviewHelperRequest::new());
    let images: Arc<dyn phab_app_people::profile_image::ProfileImages> =
        Arc::new(phab_web::ProfileImageUris);
    phab_app_people::register_profile_images(&mut registry, &images);
    let names: Arc<dyn phab_app_feed::text::TitleNames> = Arc::new(phab_web::FeedTitleNames);
    phab_app_feed::register_title_names(&mut registry, &names);
    registry
}

/// Resolves on SIGTERM (a container stopping) or Ctrl-C. The server then
/// stops accepting connections and finishes the requests it has.
async fn shutdown_signal() {
    let interrupt = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(%error, "cannot listen for Ctrl-C");
            std::future::pending::<()>().await;
        }
    };
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut terminate) => {
                terminate.recv().await;
            }
            Err(error) => {
                tracing::error!(%error, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
    tracing::info!("shutting down");
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    // Reads SENTRY_DSN; reporting is disabled without it.
    let _sentry = sentry::init(sentry::ClientOptions {
        release: sentry::release_name!(),
        ..sentry::ClientOptions::default()
    });
    init_logging();

    let config_dir = std::env::var_os("PHAB_CONFIG_DIR")
        .map_or_else(phab_server::default_config_dir, PathBuf::from);
    let listen: SocketAddr = match std::env::var("PHAB_LISTEN")
        .unwrap_or_else(|_| "0.0.0.0:8080".to_owned())
        .parse()
    {
        Ok(address) => address,
        Err(error) => {
            tracing::error!(%error, "invalid PHAB_LISTEN");
            return std::process::ExitCode::FAILURE;
        }
    };

    let context = match phab_server::build_context(&config_dir, phab_server::hostname()).await {
        Ok(context) => context,
        Err(error) => {
            tracing::error!(%error, "startup failed");
            return std::process::ExitCode::FAILURE;
        }
    };
    let remarkup = phab_web::remarkup::new_engine(&context.config);
    let login = phab_web::login::LoginSettings::from_env(context.hostname.clone());
    let state = Arc::new(AppState {
        remarkup,
        php: phab_web::php::PhpConduit::from_env(),
        registry: methods(login.is_some()),
        login,
        context,
        shadow: phab_server::shadow::Shadow::from_env(),
    });

    let listener = match tokio::net::TcpListener::bind(listen).await {
        Ok(listener) => listener,
        Err(error) => {
            tracing::error!(%error, %listen, "cannot listen");
            return std::process::ExitCode::FAILURE;
        }
    };
    tracing::info!(%listen, methods = ?state.registry.names(), "listening");
    if let Err(error) = axum::serve(listener, phab_server::router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await
    {
        tracing::error!(%error, "server stopped");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}
