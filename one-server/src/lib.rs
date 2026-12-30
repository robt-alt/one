pub mod auth_service;
pub mod config;
pub mod crypto;
pub mod error;
pub mod http_server;
pub mod mailer;
pub mod repo;
pub mod team_service;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use auth_service::AuthService;
use config::ServerConfig;
use mailer::build_mailer;
use repo::ServerStore;
use team_service::TeamService;

#[derive(Clone)]
pub struct AppState {
    pub auth: AuthService,
    pub team: TeamService,
}

pub fn build_app_state(config: ServerConfig) -> Result<AppState, error::ServerError> {
    let store = ServerStore::open(&config.db_path)?;
    let mailer = build_mailer(&config);
    let auth = AuthService::new(config, store.clone(), mailer);
    let team = TeamService::new(store);
    Ok(AppState { auth, team })
}

pub fn now_epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn build_app_state_with_mailer(
    config: ServerConfig,
    mailer: Arc<dyn mailer::Mailer>,
) -> Result<AppState, error::ServerError> {
    let store = ServerStore::open(&config.db_path)?;
    let auth = AuthService::new(config, store.clone(), mailer);
    let team = TeamService::new(store);
    Ok(AppState { auth, team })
}
