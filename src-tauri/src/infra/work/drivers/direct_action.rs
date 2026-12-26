use base64::Engine;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

use crate::domain::work::{
    classify_artifact_kind, ArtifactPreview, DriverDetectionInfo, EffectLevel, IsolationMode,
};
use crate::infra::work::driver::{
    image_mime_for_path, sanitize_relative_path, truncate_utf8_bytes, CapturedArtifact,
    CheckpointCapture, DeliveryOptions, SandboxHandle, WorkDriver, MAX_DIFF_PREVIEW_BYTES,
    MAX_IMAGE_PREVIEW_BYTES,
};
use crate::infra::work::drivers::file_asset::suggest_one_output_subdir;
use crate::shared::error::{AppError, AppResult};
use crate::shared::paths::AppPaths;

const DIRECT_SCAN_MAX_FILES: usize = 120;
const DIRECT_SCAN_MAX_DEPTH: usize = 5;

const DIRECT_SCAN_SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".venv",
    "venv",
    "__pycache__",
];

/// Lightweight direct-execution driver for W1 (`Additive`) and W2 (`Action`) tasks:
/// - Never creates a `git worktree` or full directory copy;
/// - Never deletes created deliverables or running service folders on cleanup;
/// - Enforces an isolated new output directory for W1 (`Additive`) so existing assets cannot be
///   clobbered, while allowing W2 (`Action`) to operate directly in `target_cwd` (or with no
///   local folder bound for pure external MCP tool calls).
pub struct DirectActionDriver;

fn dir_has_any_entries(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .ok()
        .and_then(|mut rd| rd.next())
        .is_some()
}

/// Deterministically resolve a safe, clean relative subdirectory under `target_cwd` for W1
/// (`Additive`) outputs so an additive task can never run loose inside a populated repo root
/// or overwrite an existing populated folder (anti-bypass guardrail).
pub fn resolve_safe_additive_subdir(
    target_cwd: &Path,
    order_title: &str,
    order_id: &str,
    created_at_epoch: f64,
    requested_subdir: &str,
) -> Option<String> {
    if !target_cwd.is_dir() {
        return None;
    }
    let trimmed = requested_subdir.trim();
    if !trimmed.is_empty() {
        if let Ok(rel) = sanitize_relative_path(trimmed) {
            let candidate = target_cwd.join(&rel);
            if !candidate.exists() || (candidate.is_dir() && !dir_has_any_entries(&candidate)) {
                return Some(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    } else if !dir_has_any_entries(target_cwd) {
        // Brand-new empty folder: writing directly inside it cannot clobber any existing file.
        return None;
    }

    // Target directory (or requested subdir) already has existing files -> force a fresh isolated
    // subfolder under `one-outputs/YYYY-MM-DD/<slug>` so existing assets remain untouched.
    let base = suggest_one_output_subdir(order_title, order_id, created_at_epoch, &[]);
    if !target_cwd.join(&base).exists() {
        return Some(base);
    }
    for n in 2..=50 {
        let alt = format!("{base}-{n}");
        if !target_cwd.join(&alt).exists() {
            return Some(alt);
        }
    }
    Some(format!("{base}-{}", order_id.replace("wo_", "")))
}

fn scan_created_files(
    root: &Path,
    cur: &Path,
    depth: usize,
    out: &mut Vec<CapturedArtifact>,
) {
    if depth > DIRECT_SCAN_MAX_DEPTH || out.len() >= DIRECT_SCAN_MAX_FILES {
        return;
    }
    let Ok(rd) = std::fs::read_dir(cur) else {
        return;
    };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if out.len() >= DIRECT_SCAN_MAX_FILES {
            break;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if DIRECT_SCAN_SKIP_DIRS
                .iter()
                .any(|skip| skip.eq_ignore_ascii_case(&name))
            {
                continue;
            }
            scan_created_files(root, &path, depth + 1, out);
        } else if path.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
                out.push(CapturedArtifact {
                    artifact_kind: classify_artifact_kind(&rel_str).to_string(),
                    relative_path: rel_str,
                    change_kind: "added".to_string(),
                    size_bytes,
                    meta: Map::new(),
                });
            }
        }
    }
}

impl DirectActionDriver {
    /// Prepare a direct execution working directory honoring pre-attached `sandbox_meta` hints
    /// (`direct_subdir`, `effect_level`).
    pub fn prepare_direct(
        &self,
        unit_id: &str,
        target_cwd: &Path,
        isolation: &IsolationMode,
        existing_meta: Option<&Map<String, Value>>,
    ) -> AppResult<SandboxHandle> {
        let mut meta = existing_meta.cloned().unwrap_or_default();
        let effect = meta
            .get("effect_level")
            .and_then(|v| v.as_str())
            .and_then(EffectLevel::parse_opt)
            .unwrap_or(EffectLevel::Action);
        let direct_subdir = meta
            .get("direct_subdir")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();

        let effective_path = if !direct_subdir.is_empty() {
            if !target_cwd.is_dir() {
                return Err(AppError::with_detail(
                    "work.target_dir_missing",
                    format!("Directory does not exist: {}", target_cwd.display()),
                ));
            }
            let rel = sanitize_relative_path(&direct_subdir)?;
            let sub = target_cwd.join(&rel);
            std::fs::create_dir_all(&sub)?;
            meta.insert("additive_isolated_dir".to_string(), json!(true));
            sub
        } else if target_cwd.is_dir() {
            if effect == EffectLevel::Additive {
                meta.insert("additive_isolated_dir".to_string(), json!(true));
            }
            target_cwd.to_path_buf()
        } else {
            PathBuf::new()
        };

        meta.insert("direct_action".to_string(), json!(true));
        meta.insert("effect_level".to_string(), json!(effect.as_str()));

        Ok(SandboxHandle {
            unit_id: unit_id.to_string(),
            driver_id: self.id().to_string(),
            target_cwd: if target_cwd.is_dir() {
                target_cwd.to_path_buf()
            } else {
                PathBuf::new()
            },
            sandbox_path: effective_path,
            isolation: isolation.clone(),
            meta,
        })
    }
}

impl WorkDriver for DirectActionDriver {
    fn id(&self) -> &'static str {
        "direct_action"
    }

    fn detect(&self, _target_cwd: &Path) -> Option<DriverDetectionInfo> {
        // Never hijack filesystem directory detection from GitWorkDriver / FileAssetDriver;
        // selected explicitly by W1 (`Additive`) and W2 (`Action`) effect levels.
        None
    }

    fn prepare_sandbox(
        &self,
        unit_id: &str,
        target_cwd: &Path,
        isolation: &IsolationMode,
        _paths: &AppPaths,
    ) -> AppResult<SandboxHandle> {
        self.prepare_direct(unit_id, target_cwd, isolation, None)
    }

    fn capture_checkpoint(
        &self,
        sandbox: &SandboxHandle,
        round: i32,
    ) -> AppResult<CheckpointCapture> {
        let should_scan = sandbox
            .meta
            .get("additive_isolated_dir")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let mut artifacts = Vec::new();
        if should_scan && sandbox.sandbox_path.is_dir() {
            scan_created_files(&sandbox.sandbox_path, &sandbox.sandbox_path, 0, &mut artifacts);
        }
        let summary = if artifacts.is_empty() {
            format!("Round {round}: direct action completed")
        } else {
            format!("Round {round}: {} file(s) created", artifacts.len())
        };
        Ok(CheckpointCapture {
            ref_token: format!("a{round}"),
            summary,
            artifacts,
        })
    }

    fn read_artifact_preview(
        &self,
        sandbox: &SandboxHandle,
        relative_path: &str,
        _from_ref: &str,
        _to_ref: &str,
    ) -> AppResult<ArtifactPreview> {
        let rel = sanitize_relative_path(relative_path)?;
        let full = sandbox.sandbox_path.join(&rel);
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let artifact_kind = classify_artifact_kind(&rel_str).to_string();
        if !full.is_file() {
            return Ok(ArtifactPreview {
                relative_path: rel_str,
                artifact_kind,
                change_kind: "added".to_string(),
                diff_text: String::new(),
                text_content: String::new(),
                image_data_url: String::new(),
                before_image_data_url: String::new(),
                size_bytes: 0,
                truncated: false,
            });
        }
        let bytes = std::fs::read(&full)?;
        let size_bytes = bytes.len() as u64;
        if artifact_kind == "image" {
            let (image_data_url, truncated) = if bytes.len() <= MAX_IMAGE_PREVIEW_BYTES {
                let mime = image_mime_for_path(&rel_str);
                let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                (format!("data:{mime};base64,{b64}"), false)
            } else {
                (String::new(), true)
            };
            return Ok(ArtifactPreview {
                relative_path: rel_str,
                artifact_kind,
                change_kind: "added".to_string(),
                diff_text: String::new(),
                text_content: String::new(),
                image_data_url,
                before_image_data_url: String::new(),
                size_bytes,
                truncated,
            });
        }
        let mut text_content = String::from_utf8_lossy(&bytes).into_owned();
        let truncated = truncate_utf8_bytes(&mut text_content, MAX_DIFF_PREVIEW_BYTES);
        Ok(ArtifactPreview {
            relative_path: rel_str,
            artifact_kind,
            change_kind: "added".to_string(),
            diff_text: String::new(),
            text_content,
            image_data_url: String::new(),
            before_image_data_url: String::new(),
            size_bytes,
            truncated,
        })
    }

    fn restore_checkpoint(&self, _sandbox: &SandboxHandle, _ref_token: &str) -> AppResult<()> {
        Ok(())
    }

    fn deliver(&self, _sandbox: &SandboxHandle, _options: &DeliveryOptions) -> AppResult<String> {
        Ok("Direct action completed in place".to_string())
    }

    fn cleanup_sandbox(&self, _sandbox: &SandboxHandle) -> AppResult<()> {
        // Never delete user deliverables or running local service directories.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn additive_guardrail_never_clobbers_populated_dir_or_existing_subdir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        // 1. Brand-new empty folder with no requested subdir -> writes directly inside it.
        assert_eq!(
            resolve_safe_additive_subdir(root, "travel-plan", "wo_1", 1_700_000_000.0, ""),
            None
        );

        // Populate root + an existing `src/` directory.
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();

        // 2. Omitting subdir on populated root -> isolates into `one-outputs/...`.
        let auto_sub =
            resolve_safe_additive_subdir(root, "quarterly-report", "wo_2", 1_700_000_000.0, "")
                .expect("must isolate populated root");
        assert!(auto_sub.starts_with("one-outputs/"));

        // 3. Requesting existing non-empty `src` -> blocked & redirected to `one-outputs/...`.
        let bypass_attempt =
            resolve_safe_additive_subdir(root, "sneaky", "wo_3", 1_700_000_000.0, "src")
                .expect("must redirect populated subdir");
        assert!(bypass_attempt.starts_with("one-outputs/"));

        // 4. Requesting a brand-new subdir `penpot-proto` -> honored directly!
        let clean_sub = resolve_safe_additive_subdir(
            root,
            "penpot",
            "wo_4",
            1_700_000_000.0,
            "penpot-proto",
        );
        assert_eq!(clean_sub.as_deref(), Some("penpot-proto"));
    }

    #[test]
    fn direct_action_driver_creates_subdir_captures_files_and_preserves_on_cleanup() {
        let tmp = tempfile::tempdir().unwrap();
        let mut meta = Map::new();
        meta.insert("effect_level".into(), json!("additive"));
        meta.insert("direct_subdir".into(), json!("reports/q4"));

        let handle = DirectActionDriver
            .prepare_direct("wu_1", tmp.path(), &IsolationMode::InPlace, Some(&meta))
            .unwrap();
        assert_eq!(handle.driver_id, "direct_action");
        assert_eq!(handle.sandbox_path, tmp.path().join("reports/q4"));
        assert!(handle.sandbox_path.is_dir());

        std::fs::write(handle.sandbox_path.join("summary.md"), "# Q4 Summary").unwrap();
        let cap = DirectActionDriver.capture_checkpoint(&handle, 1).unwrap();
        assert_eq!(cap.artifacts.len(), 1);
        assert_eq!(cap.artifacts[0].relative_path, "summary.md");
        assert_eq!(cap.artifacts[0].change_kind, "added");

        let preview = DirectActionDriver
            .read_artifact_preview(&handle, "summary.md", "", "a1")
            .unwrap();
        assert!(preview.text_content.contains("Q4 Summary"));

        // Cleanup MUST preserve the user's created deliverable!
        DirectActionDriver.cleanup_sandbox(&handle).unwrap();
        assert!(handle.sandbox_path.join("summary.md").is_file());
    }

    #[test]
    fn direct_action_driver_supports_empty_cwd_for_pure_external_mcp_actions() {
        let handle = DirectActionDriver
            .prepare_direct("wu_mcp", Path::new(""), &IsolationMode::InPlace, None)
            .unwrap();
        assert!(handle.sandbox_path.as_os_str().is_empty());
        let cap = DirectActionDriver.capture_checkpoint(&handle, 1).unwrap();
        assert_eq!(cap.ref_token, "a1");
        assert!(cap.artifacts.is_empty());
    }
}
