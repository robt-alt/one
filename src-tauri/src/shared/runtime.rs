use std::future::Future;
use std::sync::OnceLock;
use tokio::runtime::Handle;
use tokio::task::AbortHandle;

static REGISTERED_HANDLE: OnceLock<Handle> = OnceLock::new();

/// Register the primary Tokio runtime handle for headless daemons (`one-daemon`) so background
/// tasks spawned from synchronous OS threads never fall back to Tauri's desktop async runtime.
pub fn register_tokio_handle(handle: Handle) {
    let _ = REGISTERED_HANDLE.set(handle);
}

/// Spawn a fire-and-forget background task safely across Tokio workers, headless `one-daemon`,
/// unit tests, and Tauri desktop synchronous hooks.
pub fn spawn_bg<F>(fut: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    if let Ok(handle) = Handle::try_current() {
        handle.spawn(fut);
    } else if let Some(handle) = REGISTERED_HANDLE.get() {
        handle.spawn(fut);
    } else {
        tauri::async_runtime::spawn(fut);
    }
}

/// Spawn a cancellable background task and return its `AbortHandle`.
pub fn spawn_abortable<F>(fut: F) -> AbortHandle
where
    F: Future<Output = ()> + Send + 'static,
{
    if let Ok(handle) = Handle::try_current() {
        handle.spawn(fut).abort_handle()
    } else if let Some(handle) = REGISTERED_HANDLE.get() {
        handle.spawn(fut).abort_handle()
    } else {
        tauri::async_runtime::spawn(fut).inner().abort_handle()
    }
}
