pub mod agents;
pub mod automation;
pub mod bootstrap;
pub mod cloud_auth;
pub mod files;
pub mod importer;
pub mod interactions;
pub mod local_runtime;
pub mod maintenance;
pub mod memory;
pub mod messages;
pub mod plugins;
pub mod project_docs;
pub mod providers;
pub mod proxy;
pub mod remote;
pub mod room_docs;
pub mod rooms;
pub mod settings;
pub mod spaces;
pub mod updater;
pub mod vault;
pub mod work;
pub mod workspaces;

/// Execute a synchronous SQLite/filesystem IPC handler on Tokio's blocking pool so it never
/// blocks the native WebView UI main thread or starves async worker threads.
pub async fn run_blocking<T, F>(f: F) -> crate::shared::error::AppResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> crate::shared::error::AppResult<T> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| crate::shared::error::AppError::internal(e.to_string()))?
}
