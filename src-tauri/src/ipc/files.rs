use serde::Serialize;
use std::path::PathBuf;
use tauri::{AppHandle, State};

use crate::application::AppServices;
use crate::domain::message::Attachment;
use crate::infra::desktop::{dialog, opener};
use crate::infra::files::upload_store::{save_bytes_upload, save_path_upload};
use crate::ipc::run_blocking;
use crate::shared::error::AppResult;

#[derive(Debug, Serialize)]
pub struct PickFolderResult {
    pub cancelled: bool,
    pub path: String,
}

#[tauri::command]
pub async fn cmd_pick_folder(
    app: AppHandle,
    initial_dir: Option<String>,
    title: Option<String>,
) -> AppResult<PickFolderResult> {
    let picked = dialog::pick_folder(
        &app,
        initial_dir.as_deref().unwrap_or(""),
        title.as_deref().unwrap_or(""),
    )
    .await;
    match picked {
        Some(path) if !path.is_empty() => Ok(PickFolderResult {
            cancelled: false,
            path,
        }),
        _ => Ok(PickFolderResult {
            cancelled: true,
            path: String::new(),
        }),
    }
}

#[tauri::command]
pub async fn cmd_pick_file(
    app: AppHandle,
    initial_path: Option<String>,
    title: Option<String>,
) -> AppResult<PickFolderResult> {
    let picked = dialog::pick_file(
        &app,
        initial_path.as_deref().unwrap_or(""),
        title.as_deref().unwrap_or(""),
    )
    .await;
    match picked {
        Some(path) if !path.is_empty() => Ok(PickFolderResult {
            cancelled: false,
            path,
        }),
        _ => Ok(PickFolderResult {
            cancelled: true,
            path: String::new(),
        }),
    }
}

#[tauri::command]
pub async fn cmd_upload_file_bytes(
    services: State<'_, AppServices>,
    name: String,
    base64_data: String,
    mime: Option<String>,
) -> AppResult<Attachment> {
    let dir = services.paths.uploads_dir.clone();
    run_blocking(move || save_bytes_upload(&dir, &name, &base64_data, mime.as_deref())).await
}

#[tauri::command]
pub async fn cmd_upload_file_path(
    services: State<'_, AppServices>,
    source_path: String,
) -> AppResult<Attachment> {
    let dir = services.paths.uploads_dir.clone();
    run_blocking(move || save_path_upload(&dir, &PathBuf::from(source_path.trim()))).await
}

#[tauri::command]
pub async fn cmd_open_link(
    href: String,
    base_cwd: Option<String>,
    app_target: Option<String>,
) -> AppResult<()> {
    tokio::task::spawn_blocking(move || {
        opener::open_markdown_link(&href, base_cwd.as_deref(), app_target.as_deref())
    })
    .await
    .map_err(|e| crate::shared::error::AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn cmd_read_local_file_preview(
    href: String,
    base_cwd: Option<String>,
) -> AppResult<opener::LocalFilePreview> {
    tokio::task::spawn_blocking(move || {
        opener::read_local_file_preview(&href, base_cwd.as_deref())
    })
    .await
    .map_err(|e| crate::shared::error::AppError::internal(e.to_string()))?
}
