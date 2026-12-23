use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

use crate::shared::paths::{default_workspace_dir, expand_tilde, home_dir, resolve_existing_dir};

/// Open the native OS folder chooser (Finder on macOS, Explorer on Windows) asynchronously.
pub async fn pick_folder(
    app: &AppHandle,
    initial_dir: &str,
    title: &str,
) -> Option<String> {
    let fallback = default_workspace_dir();
    let start_dir = resolve_existing_dir(initial_dir, &fallback);
    let mut builder = app.dialog().file().set_directory(start_dir);
    if !title.trim().is_empty() {
        builder = builder.set_title(title.trim());
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    builder.pick_folder(move |picked| {
        let path_str = picked.and_then(|fp| fp.into_path().ok()).map(|p| {
            let s = p.to_string_lossy().into_owned();
            if s == "/" || (s.len() == 3 && s.ends_with(":\\")) {
                s
            } else {
                s.trim_end_matches(['/', '\\']).to_string()
            }
        });
        let _ = tx.send(path_str);
    });
    rx.await.ok().flatten()
}

/// Open the native OS file chooser (Finder on macOS, Explorer on Windows) asynchronously.
pub async fn pick_file(
    app: &AppHandle,
    initial_path: &str,
    title: &str,
) -> Option<String> {
    let trimmed = initial_path.trim();
    let candidate_dir = if !trimmed.is_empty() {
        let p = expand_tilde(trimmed);
        if p.is_file() {
            p.parent()
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            trimmed.to_string()
        }
    } else {
        String::new()
    };
    let fallback = home_dir().to_string_lossy().into_owned();
    let start_dir = resolve_existing_dir(&candidate_dir, &fallback);
    let mut builder = app.dialog().file().set_directory(start_dir);
    if !title.trim().is_empty() {
        builder = builder.set_title(title.trim());
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    builder.pick_file(move |picked| {
        let path_str = picked
            .and_then(|fp| fp.into_path().ok())
            .map(|p| p.to_string_lossy().into_owned());
        let _ = tx.send(path_str);
    });
    rx.await.ok().flatten()
}
