use serde_json::{Map, Value};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::domain::work::{ArtifactPreview, DriverDetectionInfo, IsolationMode};
use crate::shared::error::{AppError, AppResult};
use crate::shared::paths::AppPaths;

/// Validate and normalize a sandbox-relative artifact path, rejecting absolute paths,
/// Windows prefixes, and parent-directory traversal (`..`).
pub fn sanitize_relative_path(raw: &str) -> AppResult<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::with_detail("work.invalid_path", "Empty path"));
    }
    let normalized = trimmed.replace('\\', "/");
    let mut clean = PathBuf::new();
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(AppError::with_detail("work.invalid_path", trimmed));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(AppError::with_detail("work.invalid_path", trimmed));
    }
    Ok(clean)
}

/// Shared preview size caps across all [`WorkDriver`] implementations.
pub const MAX_DIFF_PREVIEW_BYTES: usize = 200 * 1024;
pub const MAX_IMAGE_PREVIEW_BYTES: usize = 8 * 1024 * 1024;

/// Map a file extension to an image MIME type for artifact previews.
pub fn image_mime_for_path(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        _ => "application/octet-stream",
    }
}

/// Safely truncate a UTF-8 `String` to at most `max_bytes` without ever slicing inside a
/// multi-byte character. Returns `true` when truncation occurred.
pub fn truncate_utf8_bytes(s: &mut String, max_bytes: usize) -> bool {
    if s.len() <= max_bytes {
        return false;
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    s.truncate(idx);
    true
}

/// Concrete sandbox descriptor returned by a `WorkDriver` and persisted on `WorkUnit`.
#[derive(Debug, Clone)]
pub struct SandboxHandle {
    pub unit_id: String,
    pub driver_id: String,
    pub target_cwd: PathBuf,
    pub sandbox_path: PathBuf,
    pub isolation: IsolationMode,
    pub meta: Map<String, Value>,
}

/// One changed artifact discovered during a checkpoint capture.
#[derive(Debug, Clone)]
pub struct CapturedArtifact {
    pub relative_path: String,
    pub change_kind: String,
    pub artifact_kind: String,
    pub size_bytes: u64,
    pub meta: Map<String, Value>,
}

/// Output of capturing an immutable per-round checkpoint.
#[derive(Debug, Clone)]
pub struct CheckpointCapture {
    pub ref_token: String,
    pub summary: String,
    pub artifacts: Vec<CapturedArtifact>,
}

/// Options supplied by the user at final delivery time.
#[derive(Debug, Clone)]
pub struct DeliveryOptions {
    pub mode: String,
    pub commit_message: String,
    pub apply_deletes: bool,
    pub cleanup_sandbox: bool,
    /// Optional relative subdirectory inside `target_cwd` where FileAsset changes should be delivered
    /// (required when delivering a blank isolated sandbox created from an aggregate workspace).
    pub target_subdir: String,
}

/// Open-Closed plugin contract for any workspace execution backend (Git code, 3D/design file
/// assets, document drafts, etc.). Core orchestration never branches on driver internals.
pub trait WorkDriver: Send + Sync {
    fn id(&self) -> &'static str;

    /// Inspect `target_cwd` and return detection metadata if this driver supports it.
    fn detect(&self, target_cwd: &Path) -> Option<DriverDetectionInfo>;

    /// Create (or attach in-place to) a sandbox directory and record round-0 baseline state.
    fn prepare_sandbox(
        &self,
        unit_id: &str,
        target_cwd: &Path,
        isolation: &IsolationMode,
        paths: &AppPaths,
    ) -> AppResult<SandboxHandle>;

    /// Cancellable sandbox preparation with optional live progress callback.
    /// Drivers performing recursive filesystem copies override this method so cancellation
    /// aborts in-flight I/O promptly instead of blocking until completion.
    fn prepare_sandbox_with_cancel(
        &self,
        unit_id: &str,
        target_cwd: &Path,
        isolation: &IsolationMode,
        paths: &AppPaths,
        cancel: &AtomicBool,
        on_progress: Option<&(dyn Fn(String) + Send + Sync)>,
    ) -> AppResult<SandboxHandle> {
        let _ = (cancel, on_progress);
        self.prepare_sandbox(unit_id, target_cwd, isolation, paths)
    }

    /// Snapshot current sandbox state after round `round` and enumerate all changed artifacts.
    fn capture_checkpoint(
        &self,
        sandbox: &SandboxHandle,
        round: i32,
    ) -> AppResult<CheckpointCapture>;

    /// Read a structured preview (diff / image data URL / markdown / binary stats) for one file.
    fn read_artifact_preview(
        &self,
        sandbox: &SandboxHandle,
        relative_path: &str,
        from_ref: &str,
        to_ref: &str,
    ) -> AppResult<ArtifactPreview>;

    /// Time-travel restore the sandbox working files back to `ref_token`.
    fn restore_checkpoint(&self, sandbox: &SandboxHandle, ref_token: &str) -> AppResult<()>;

    /// Atomically deliver verified sandbox changes back to the user's formal target workspace.
    fn deliver(&self, sandbox: &SandboxHandle, options: &DeliveryOptions) -> AppResult<String>;

    /// Dispose of the sandbox directory and any driver-managed hidden refs/branches.
    fn cleanup_sandbox(&self, sandbox: &SandboxHandle) -> AppResult<()>;
}
