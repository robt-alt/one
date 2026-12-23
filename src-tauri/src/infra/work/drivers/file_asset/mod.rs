mod output_naming;
mod snapshot;

use base64::Engine;
use serde_json::{json, Map};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::domain::work::{
    classify_artifact_kind, ArtifactPreview, DriverDetectionInfo, IsolationMode,
};
use crate::infra::work::driver::{
    image_mime_for_path, sanitize_relative_path, truncate_utf8_bytes, CapturedArtifact,
    CheckpointCapture, DeliveryOptions, SandboxHandle, WorkDriver, MAX_DIFF_PREVIEW_BYTES,
    MAX_IMAGE_PREVIEW_BYTES,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::paths::{folder_base_name, AppPaths};

pub use output_naming::{suggest_one_output_subdir, ONE_OUTPUTS_DIR};
pub(crate) use snapshot::{MAX_SANDBOX_BYTES, MAX_SANDBOX_FILES};

use output_naming::is_ascii_output_subdir;
use snapshot::{
    build_simple_unified_diff, copy_file_cow_or_std, copy_tree_filtered_cancellable,
    load_manifest, preflight_inspect_dir, prune_empty_subdirs, save_manifest, scan_manifest,
    scan_manifest_cancellable, snapshot_root, CopyProgress, PreflightOutcome, SnapshotManifest,
};

/// Universal non-Git directory execution driver for 3D modeling, design assets, scripts,
/// datasets, or document folders:
/// - Isolated copy-on-write sandbox under `AppData/sandboxes/<folder>/<unit_id>`
/// - Excludes giant cache/build folders (`node_modules`, `Library`, `target`, etc.)
pub struct FileAssetDriver;

impl FileAssetDriver {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_sandbox_with_limits(
        &self,
        unit_id: &str,
        target_cwd: &Path,
        isolation: &IsolationMode,
        paths: &AppPaths,
        max_files: usize,
        max_bytes: u64,
        cancel: &AtomicBool,
        on_progress: Option<&(dyn Fn(String) + Send + Sync)>,
    ) -> AppResult<SandboxHandle> {
        if !target_cwd.is_dir() {
            return Err(AppError::with_detail(
                "work.target_dir_missing",
                format!("Directory does not exist: {}", target_cwd.display()),
            ));
        }

        if let Some(cb) = on_progress {
            cb("preflight_inspect".to_string());
        }
        let preflight = preflight_inspect_dir(target_cwd, max_files, max_bytes, cancel)?;

        let base_name = folder_base_name(&target_cwd.to_string_lossy());
        let safe_name = if base_name.is_empty() {
            "workspace".to_string()
        } else {
            base_name
        };
        let sb_root = paths.sandboxes_dir.join(safe_name).join(unit_id);
        let snap_r0 = sb_root.join("snapshots").join("r0");

        match preflight {
            PreflightOutcome::AggregateMultiRepo { child_git_repos } => {
                if *isolation == IsolationMode::InPlace {
                    return Err(AppError::with_detail(
                        "work.aggregate_workspace_blocked",
                        format!(
                            "Directory '{}' contains {} nested Git repositories; select a specific project folder instead of editing an aggregate workspace in place.",
                            target_cwd.display(),
                            child_git_repos
                        ),
                    )
                    .with_param("repos", child_git_repos));
                }
                // Aggregate multi-project parent directory (e.g. Default Workspace `~/work`):
                // Provision a clean, empty isolated sandbox in <1ms without copying sibling repos.
                if sb_root.exists() {
                    let _ = std::fs::remove_dir_all(&sb_root);
                }
                let work_dir = sb_root.join("work");
                std::fs::create_dir_all(&snap_r0)?;
                std::fs::create_dir_all(&work_dir)?;
                save_manifest(
                    &sb_root.join("snapshots").join("manifest_r0.json"),
                    &SnapshotManifest::default(),
                )?;
                let mut meta = Map::new();
                meta.insert("sandbox_root".to_string(), json!(sb_root.to_string_lossy()));
                meta.insert("base_ref".to_string(), json!("r0"));
                meta.insert("blank_sandbox".to_string(), json!(true));
                meta.insert("aggregate_child_repos".to_string(), json!(child_git_repos));
                if let Some(cb) = on_progress {
                    cb("blank_sandbox_ready".to_string());
                }
                Ok(SandboxHandle {
                    unit_id: unit_id.to_string(),
                    driver_id: self.id().to_string(),
                    target_cwd: target_cwd.to_path_buf(),
                    sandbox_path: work_dir,
                    isolation: isolation.clone(),
                    meta,
                })
            }
            PreflightOutcome::TooLarge {
                files_seen,
                bytes_seen,
            } => {
                let max_mb = (max_bytes / (1024 * 1024)).max(1);
                let seen_mb = bytes_seen / (1024 * 1024);
                Err(AppError::with_detail(
                    "work.sandbox_dir_too_large",
                    format!(
                        "Directory '{}' exceeds the file-sandbox safety limit (scanned >= {} files / {} MB; limit {} files / {} MB). Use a Git repository (git worktree) or bind a smaller specific project subfolder.",
                        target_cwd.display(),
                        files_seen,
                        seen_mb,
                        max_files,
                        max_mb
                    ),
                )
                .with_param("files", files_seen)
                .with_param("max_files", max_files)
                .with_param("max_mb", max_mb))
            }
            PreflightOutcome::SmallEnough { files_seen, .. } => {
                if sb_root.exists() {
                    let _ = std::fs::remove_dir_all(&sb_root);
                }
                std::fs::create_dir_all(&snap_r0)?;

                let setup_res: AppResult<PathBuf> = (|| {
                    let mut snap_ctx = CopyProgress {
                        cancel,
                        copied_count: 0,
                        total_files: files_seen,
                        phase_label: "snapshot_baseline",
                        on_progress,
                    };
                    copy_tree_filtered_cancellable(
                        target_cwd,
                        &snap_r0,
                        Path::new(""),
                        &mut snap_ctx,
                    )?;
                    if let Some(cb) = on_progress {
                        cb("indexing_baseline".to_string());
                    }
                    let manifest_r0 = scan_manifest_cancellable(&snap_r0, cancel)?;
                    save_manifest(
                        &sb_root.join("snapshots").join("manifest_r0.json"),
                        &manifest_r0,
                    )?;

                    let sandbox_path = match isolation {
                        IsolationMode::Sandbox => {
                            let work_dir = sb_root.join("work");
                            let mut work_ctx = CopyProgress {
                                cancel,
                                copied_count: 0,
                                total_files: files_seen,
                                phase_label: "preparing_work_copy",
                                on_progress,
                            };
                            copy_tree_filtered_cancellable(
                                &snap_r0,
                                &work_dir,
                                Path::new(""),
                                &mut work_ctx,
                            )?;
                            work_dir
                        }
                        IsolationMode::InPlace => target_cwd.to_path_buf(),
                    };
                    Ok(sandbox_path)
                })();

                let sandbox_path = match setup_res {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = std::fs::remove_dir_all(&sb_root);
                        return Err(e);
                    }
                };

                let mut meta = Map::new();
                meta.insert("sandbox_root".to_string(), json!(sb_root.to_string_lossy()));
                meta.insert("base_ref".to_string(), json!("r0"));

                Ok(SandboxHandle {
                    unit_id: unit_id.to_string(),
                    driver_id: self.id().to_string(),
                    target_cwd: target_cwd.to_path_buf(),
                    sandbox_path,
                    isolation: isolation.clone(),
                    meta,
                })
            }
        }
    }
}

impl WorkDriver for FileAssetDriver {
    fn id(&self) -> &'static str {
        "file_asset"
    }

    fn detect(&self, target_cwd: &Path) -> Option<DriverDetectionInfo> {
        if !target_cwd.is_dir() {
            return None;
        }
        Some(DriverDetectionInfo {
            driver_id: self.id().to_string(),
            is_git_repo: false,
            current_branch: String::new(),
            supported_delivery_modes: vec!["apply_merge_back".to_string()],
        })
    }

    fn prepare_sandbox(
        &self,
        unit_id: &str,
        target_cwd: &Path,
        isolation: &IsolationMode,
        paths: &AppPaths,
    ) -> AppResult<SandboxHandle> {
        let never_cancel = AtomicBool::new(false);
        self.prepare_sandbox_with_limits(
            unit_id,
            target_cwd,
            isolation,
            paths,
            MAX_SANDBOX_FILES,
            MAX_SANDBOX_BYTES,
            &never_cancel,
            None,
        )
    }

    fn prepare_sandbox_with_cancel(
        &self,
        unit_id: &str,
        target_cwd: &Path,
        isolation: &IsolationMode,
        paths: &AppPaths,
        cancel: &AtomicBool,
        on_progress: Option<&(dyn Fn(String) + Send + Sync)>,
    ) -> AppResult<SandboxHandle> {
        self.prepare_sandbox_with_limits(
            unit_id,
            target_cwd,
            isolation,
            paths,
            MAX_SANDBOX_FILES,
            MAX_SANDBOX_BYTES,
            cancel,
            on_progress,
        )
    }

    fn capture_checkpoint(
        &self,
        sandbox: &SandboxHandle,
        round: i32,
    ) -> AppResult<CheckpointCapture> {
        let sb_root = snapshot_root(sandbox);
        let snaps_dir = sb_root.join("snapshots");
        let base_manifest = load_manifest(&snaps_dir.join("manifest_r0.json"));
        let cur_manifest = scan_manifest(&sandbox.sandbox_path);

        let ref_token = format!("r{round}");
        let round_dir = snaps_dir.join(&ref_token);
        std::fs::create_dir_all(&round_dir)?;
        save_manifest(&snaps_dir.join(format!("manifest_{ref_token}.json")), &cur_manifest)?;

        let mut all_keys: BTreeSet<&String> = BTreeSet::new();
        all_keys.extend(base_manifest.files.keys());
        all_keys.extend(cur_manifest.files.keys());

        let mut artifacts = Vec::new();
        for rel in all_keys {
            let before = base_manifest.files.get(rel);
            let after = cur_manifest.files.get(rel);
            let (change_kind, size_bytes) = match (before, after) {
                (None, Some(a)) => ("added", a.size),
                (Some(b), Some(a)) if b.hash != a.hash || b.size != a.size => ("modified", a.size),
                (Some(b), None) => ("deleted", b.size),
                _ => continue,
            };
            if change_kind != "deleted" {
                let src = sandbox.sandbox_path.join(rel);
                let dst = round_dir.join(rel);
                let _ = copy_file_cow_or_std(&src, &dst);
            }
            let mut meta = Map::new();
            if let Some(b) = before {
                meta.insert("before_size".to_string(), json!(b.size));
            }
            artifacts.push(CapturedArtifact {
                artifact_kind: classify_artifact_kind(rel).to_string(),
                relative_path: rel.clone(),
                change_kind: change_kind.to_string(),
                size_bytes,
                meta,
            });
        }

        let summary = format!("Round {round}: {} file(s) changed", artifacts.len());
        Ok(CheckpointCapture {
            ref_token,
            summary,
            artifacts,
        })
    }

    fn read_artifact_preview(
        &self,
        sandbox: &SandboxHandle,
        relative_path: &str,
        from_ref: &str,
        to_ref: &str,
    ) -> AppResult<ArtifactPreview> {
        let clean_rel = sanitize_relative_path(relative_path)?;
        let rel_key = clean_rel.to_string_lossy().replace('\\', "/");

        let sb_root = snapshot_root(sandbox);
        let snaps_dir = sb_root.join("snapshots");
        let base_token = if from_ref.trim().is_empty() { "r0" } else { from_ref.trim() };
        let target_token = to_ref.trim();

        let before_path = snaps_dir.join(base_token).join(&clean_rel);
        // When inspecting a historical checkpoint (`to_ref`), consult its manifest strictly so
        // deleted files in an earlier round never leak newer files from the live sandbox.
        let after_path_opt: Option<PathBuf> = if !target_token.is_empty() {
            let manifest_file = snaps_dir.join(format!("manifest_{target_token}.json"));
            if manifest_file.is_file() {
                let target_manifest = load_manifest(&manifest_file);
                if target_manifest.files.contains_key(&rel_key) {
                    let round_file = snaps_dir.join(target_token).join(&clean_rel);
                    if round_file.is_file() {
                        Some(round_file)
                    } else {
                        let base_fallback = snaps_dir.join("r0").join(&clean_rel);
                        if base_fallback.is_file() {
                            Some(base_fallback)
                        } else {
                            None
                        }
                    }
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            let live_file = sandbox.sandbox_path.join(&clean_rel);
            if live_file.is_file() {
                Some(live_file)
            } else {
                None
            }
        };

        let before_exists = before_path.is_file();
        let after_exists = after_path_opt.as_ref().map(|p| p.is_file()).unwrap_or(false);
        let change_kind = match (before_exists, after_exists) {
            (false, true) => "added",
            (true, false) => "deleted",
            _ => "modified",
        }
        .to_string();
        let size_bytes = after_path_opt
            .as_ref()
            .and_then(|p| std::fs::metadata(p).ok())
            .or_else(|| std::fs::metadata(&before_path).ok())
            .map(|m| m.len())
            .unwrap_or(0);
        let artifact_kind = classify_artifact_kind(&rel_key).to_string();

        if artifact_kind == "image" {
            let mime = image_mime_for_path(&rel_key);
            let b64 = base64::engine::general_purpose::STANDARD;
            let after_url = if let Some(ref ap) = after_path_opt {
                if size_bytes as usize <= MAX_IMAGE_PREVIEW_BYTES {
                    std::fs::read(ap)
                        .ok()
                        .map(|b| format!("data:{mime};base64,{}", b64.encode(b)))
                        .unwrap_or_default()
                } else {
                    String::new()
                }
            } else {
                String::new()
            };
            let before_url = if before_exists
                && std::fs::metadata(&before_path)
                    .map(|m| m.len() as usize <= MAX_IMAGE_PREVIEW_BYTES)
                    .unwrap_or(false)
            {
                std::fs::read(&before_path)
                    .ok()
                    .map(|b| format!("data:{mime};base64,{}", b64.encode(b)))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            return Ok(ArtifactPreview {
                relative_path: rel_key,
                artifact_kind,
                change_kind,
                diff_text: String::new(),
                text_content: String::new(),
                image_data_url: after_url,
                before_image_data_url: before_url,
                size_bytes,
                truncated: size_bytes as usize > MAX_IMAGE_PREVIEW_BYTES,
            });
        }

        if artifact_kind == "binary" {
            return Ok(ArtifactPreview {
                relative_path: rel_key,
                artifact_kind,
                change_kind,
                diff_text: String::new(),
                text_content: String::new(),
                image_data_url: String::new(),
                before_image_data_url: String::new(),
                size_bytes,
                truncated: false,
            });
        }

        let before_text = if before_exists {
            std::fs::read(&before_path)
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default()
        } else {
            String::new()
        };
        let after_text = if let Some(ref ap) = after_path_opt {
            std::fs::read(ap)
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default()
        } else {
            String::new()
        };

        let mut diff_text = build_simple_unified_diff(&rel_key, &before_text, &after_text);
        let truncated = truncate_utf8_bytes(&mut diff_text, MAX_DIFF_PREVIEW_BYTES);

        let text_content = if artifact_kind == "markdown" {
            after_text.chars().take(120_000).collect()
        } else {
            String::new()
        };

        Ok(ArtifactPreview {
            relative_path: rel_key,
            artifact_kind,
            change_kind,
            diff_text,
            text_content,
            image_data_url: String::new(),
            before_image_data_url: String::new(),
            size_bytes,
            truncated,
        })
    }

    fn restore_checkpoint(&self, sandbox: &SandboxHandle, ref_token: &str) -> AppResult<()> {
        let sb_root = snapshot_root(sandbox);
        let snaps_dir = sb_root.join("snapshots");
        let target_manifest = load_manifest(&snaps_dir.join(format!("manifest_{ref_token}.json")));
        let cur_manifest = scan_manifest(&sandbox.sandbox_path);

        // Remove files that did not exist in the target checkpoint.
        for rel in cur_manifest.files.keys() {
            if !target_manifest.files.contains_key(rel) {
                let _ = std::fs::remove_file(sandbox.sandbox_path.join(rel));
            }
        }

        // Restore files from checkpoint directory (or baseline r0 for unchanged files).
        let snap_dir = snaps_dir.join(ref_token);
        let base_dir = snaps_dir.join("r0");
        for (rel, target_fp) in &target_manifest.files {
            if let Some(cur_fp) = cur_manifest.files.get(rel) {
                if cur_fp.hash == target_fp.hash && cur_fp.size == target_fp.size {
                    continue;
                }
            }
            let src = if snap_dir.join(rel).is_file() {
                snap_dir.join(rel)
            } else {
                base_dir.join(rel)
            };
            if src.is_file() {
                copy_file_cow_or_std(&src, &sandbox.sandbox_path.join(rel))?;
            }
        }

        // Prune any stray empty directories left behind by deleted files (e.g. temp test folders).
        prune_empty_subdirs(&sandbox.sandbox_path, &sandbox.sandbox_path);
        Ok(())
    }

    fn deliver(&self, sandbox: &SandboxHandle, options: &DeliveryOptions) -> AppResult<String> {
        let sb_root = snapshot_root(sandbox);
        let snaps_dir = sb_root.join("snapshots");
        let base_manifest = load_manifest(&snaps_dir.join("manifest_r0.json"));
        let cur_manifest = scan_manifest(&sandbox.sandbox_path);

        if sandbox.isolation == IsolationMode::InPlace {
            if options.cleanup_sandbox {
                let _ = self.cleanup_sandbox(sandbox);
            }
            return Ok("Accepted in-place workspace changes".to_string());
        }

        let is_blank = sandbox
            .meta
            .get("blank_sandbox")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let subdir_rel = if !options.target_subdir.trim().is_empty() {
            if !is_ascii_output_subdir(options.target_subdir.trim()) {
                return Err(AppError::with_detail(
                    "work.target_subdir_ascii_only",
                    "Target output subfolder must use ASCII English letters, digits, '-', '_', '.', or '/' only.",
                ));
            }
            Some(sanitize_relative_path(options.target_subdir.trim())?)
        } else if is_blank {
            return Err(AppError::with_detail(
                "work.target_subdir_required",
                "Please specify a target subfolder name before delivering a blank sandbox into an aggregate workspace.",
            ));
        } else {
            None
        };
        let deliver_root = match subdir_rel {
            Some(ref sub) => {
                let dest = sandbox.target_cwd.join(sub);
                std::fs::create_dir_all(&dest)?;
                dest
            }
            None => sandbox.target_cwd.clone(),
        };

        let mut files_to_write: Vec<(&String, bool)> = Vec::new();
        for (rel, after) in &cur_manifest.files {
            match base_manifest.files.get(rel) {
                None => files_to_write.push((rel, true)),
                Some(before) if before.hash != after.hash || before.size != after.size => {
                    files_to_write.push((rel, false));
                }
                _ => {}
            }
        }

        // Prevent redundant double-nesting (e.g. `one-outputs/2026-12-22/token-meter/token-meter/...`)
        // when every delivered file already sits under a single top-level folder matching the destination leaf.
        let unwrap_prefix: Option<String> = subdir_rel.as_ref().and_then(|sub| {
            let leaf = sub.file_name()?.to_str()?;
            if files_to_write.is_empty() {
                return None;
            }
            let mut matched_top: Option<&str> = None;
            for (rel, _) in &files_to_write {
                let (top, rest) = rel.split_once('/')?;
                if top.is_empty() || rest.is_empty() {
                    return None;
                }
                if let Some(prev) = matched_top {
                    if !prev.eq_ignore_ascii_case(top) {
                        return None;
                    }
                } else {
                    matched_top = Some(top);
                }
            }
            let top = matched_top?;
            if top.eq_ignore_ascii_case(leaf) {
                Some(format!("{top}/"))
            } else {
                None
            }
        });

        let mut added = 0u64;
        let mut modified = 0u64;
        let mut deleted = 0u64;

        for (rel, is_added) in files_to_write {
            let dst_rel = match unwrap_prefix {
                Some(ref pref) => rel.strip_prefix(pref.as_str()).unwrap_or(rel.as_str()),
                None => rel.as_str(),
            };
            copy_file_cow_or_std(
                &sandbox.sandbox_path.join(rel),
                &deliver_root.join(dst_rel),
            )?;
            if is_added {
                added += 1;
            } else {
                modified += 1;
            }
        }

        if options.apply_deletes && !is_blank && subdir_rel.is_none() {
            for rel in base_manifest.files.keys() {
                if !cur_manifest.files.contains_key(rel)
                    && std::fs::remove_file(deliver_root.join(rel)).is_ok()
                {
                    deleted += 1;
                }
            }
        }

        if options.cleanup_sandbox {
            let _ = self.cleanup_sandbox(sandbox);
        }

        if let Some(sub) = subdir_rel {
            let sub_disp = sub.to_string_lossy().replace('\\', "/");
            Ok(format!(
                "Delivered to '{sub_disp}': +{added} added, ~{modified} modified, -{deleted} deleted"
            ))
        } else {
            Ok(format!(
                "Synced back: +{added} added, ~{modified} modified, -{deleted} deleted"
            ))
        }
    }

    fn cleanup_sandbox(&self, sandbox: &SandboxHandle) -> AppResult<()> {
        let sb_root = snapshot_root(sandbox);
        if sb_root.exists() && sb_root != sandbox.target_cwd {
            let _ = std::fs::remove_dir_all(&sb_root);
        }
        Ok(())
    }
}
