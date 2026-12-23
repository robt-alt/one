use base64::Engine;
use std::path::Path;
use uuid::Uuid;

use crate::domain::message::Attachment;
use crate::shared::error::{AppError, AppResult};

pub const MAX_UPLOAD_BYTES: usize = 25 * 1024 * 1024;

pub fn save_bytes_upload(
    uploads_dir: &Path,
    original_name: &str,
    base64_data: &str,
    explicit_mime: Option<&str>,
) -> AppResult<Attachment> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(base64_data.trim())
        .map_err(|e| AppError::with_detail("files.invalid_base64", e.to_string()))?;
    if raw.len() > MAX_UPLOAD_BYTES {
        return Err(AppError::invalid("files.too_large").with_param("max_mb", 25));
    }

    std::fs::create_dir_all(uploads_dir)?;
    let safe_orig = Path::new(original_name)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "file.bin".to_string());
    let ext = Path::new(&safe_orig)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default();

    let id = Uuid::new_v4().simple().to_string();
    let stored_name = format!("{}{}", &id[..12], ext);
    let dest = uploads_dir.join(&stored_name);
    std::fs::write(&dest, &raw)?;

    let mime = explicit_mime
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| {
            mime_guess::from_path(&safe_orig)
                .first_or_octet_stream()
                .essence_str()
                .to_string()
        });

    Ok(Attachment {
        name: safe_orig,
        path: dest.to_string_lossy().into_owned(),
        url: format!("uploads/{stored_name}"),
        mime,
        size: raw.len() as u64,
    })
}

pub fn save_path_upload(uploads_dir: &Path, source_path: &Path) -> AppResult<Attachment> {
    if !source_path.is_file() {
        return Err(AppError::not_found("files.not_found"));
    }
    let meta = std::fs::metadata(source_path)?;
    if meta.len() as usize > MAX_UPLOAD_BYTES {
        return Err(AppError::invalid("files.too_large").with_param("max_mb", 25));
    }
    std::fs::create_dir_all(uploads_dir)?;
    let safe_orig = source_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file.bin".to_string());
    let ext = source_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default();
    let id = Uuid::new_v4().simple().to_string();
    let stored_name = format!("{}{}", &id[..12], ext);
    let dest = uploads_dir.join(&stored_name);
    std::fs::copy(source_path, &dest)?;

    let mime = mime_guess::from_path(&safe_orig)
        .first_or_octet_stream()
        .essence_str()
        .to_string();

    Ok(Attachment {
        name: safe_orig,
        path: dest.to_string_lossy().into_owned(),
        url: format!("uploads/{stored_name}"),
        mime,
        size: meta.len(),
    })
}
