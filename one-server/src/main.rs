use tracing_subscriber::EnvFilter;

use one_server::{build_app_state, config::ServerConfig, http_server::start_http_server};

#[tokio::main]
async fn main() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .try_init();

    let config = match ServerConfig::from_env() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("Failed to initialize one-server config: {err}");
            std::process::exit(1);
        }
    };
    let bind_addr = config.bind_addr.clone();
    let delivery_mode = config.mail_delivery_mode().to_string();
    let db_path = config.db_path.display().to_string();

    let state = match build_app_state(config) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("Failed to initialize one-server storage: {err}");
            std::process::exit(1);
        }
    };

    let (local_addr, shutdown_tx) = match start_http_server(&bind_addr, state).await {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("Failed to bind one-server on {bind_addr}: {err}");
            std::process::exit(1);
        }
    };

    tracing::info!(
        "one-server listening on http://{local_addr} (mail_delivery={delivery_mode}, db={db_path})"
    );

    if let Err(err) = tokio::signal::ctrl_c().await {
        tracing::warn!("ctrl_c listener failed: {err}");
    }
    tracing::info!("shutting down one-server...");
    let _ = shutdown_tx.send(());
}
