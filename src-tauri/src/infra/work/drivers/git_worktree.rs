use base64::Engine;
use serde_json::{json, Map};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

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

fn run_git(cwd: &Path, args: &[&str], extra_env: &[(&str, String)]) -> AppResult<(bool, String, String)> {
    let mut cmd = Command::new("git");
    cmd.current_dir(cwd)
        .args(["-c", "core.quotepath=false"])
        .args(args);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let out = cmd
        .output()
        .map_err(|e| AppError::internal(format!("Failed to execute git: {e}")))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    Ok((out.status.success(), stdout, stderr))
}

/// Supply fallback Git author/committer identity only when the repo/global config lacks one,
/// so `deliver()` never fails on fresh machines with "Author identity unknown".
fn fallback_git_author_env(repo_dir: &Path) -> Vec<(&'static str, String)> {
    let has_name = run_git(repo_dir, &["config", "user.name"], &[])
        .map(|(ok, out, _)| ok && !out.trim().is_empty())
        .unwrap_or(false);
    let has_email = run_git(repo_dir, &["config", "user.email"], &[])
        .map(|(ok, out, _)| ok && !out.trim().is_empty())
        .unwrap_or(false);
    let mut env = Vec::new();
    if !has_name {
        env.push(("GIT_AUTHOR_NAME", "One".to_string()));
        env.push(("GIT_COMMITTER_NAME", "One".to_string()));
    }
    if !has_email {
        env.push(("GIT_AUTHOR_EMAIL", "one@local".to_string()));
        env.push(("GIT_COMMITTER_EMAIL", "one@local".to_string()));
    }
    env
}

fn run_git_ok(cwd: &Path, args: &[&str], extra_env: &[(&str, String)]) -> AppResult<String> {
    let (ok, stdout, stderr) = run_git(cwd, args, extra_env)?;
    if !ok {
        return Err(AppError::with_detail(
            "work.git_failed",
            if stderr.trim().is_empty() {
                stdout.trim().to_string()
            } else {
                stderr.trim().to_string()
            },
        ));
    }
    Ok(stdout)
}

fn hidden_ref_name(unit_id: &str, round: i32) -> String {
    format!("refs/one/checkpoints/{unit_id}/r{round}")
}

fn snapshot_tree_to_hidden_ref(
    worktree_dir: &Path,
    unit_id: &str,
    round: i32,
    parent_ref: Option<&str>,
    label: &str,
) -> AppResult<String> {
    let tmp_index = std::env::temp_dir().join(format!(
        "one-git-idx-{}-{}-{}",
        unit_id,
        round,
        uuid::Uuid::new_v4().simple()
    ));
    let idx_env = [("GIT_INDEX_FILE", tmp_index.to_string_lossy().into_owned())];

    let result = (|| -> AppResult<String> {
        // Seed temp index from HEAD when available so unchanged tracked files match cleanly.
        let _ = run_git(worktree_dir, &["read-tree", "HEAD"], &idx_env);
        run_git_ok(worktree_dir, &["add", "-A"], &idx_env)?;
        let tree = run_git_ok(worktree_dir, &["write-tree"], &idx_env)?;
        let tree_oid = tree.trim();

        let mut commit_args = vec!["commit-tree", tree_oid];
        let parent_oid = parent_ref.and_then(|r| {
            run_git(worktree_dir, &["rev-parse", "--verify", r], &[])
                .ok()
                .filter(|(ok, _, _)| *ok)
                .map(|(_, out, _)| out.trim().to_string())
        });
        if let Some(ref p) = parent_oid {
            if !p.is_empty() {
                commit_args.push("-p");
                commit_args.push(p.as_str());
            }
        }
        commit_args.push("-m");
        commit_args.push(label);

        let commit_env = [
            ("GIT_AUTHOR_NAME", "One".to_string()),
            ("GIT_AUTHOR_EMAIL", "one@local".to_string()),
            ("GIT_COMMITTER_NAME", "One".to_string()),
            ("GIT_COMMITTER_EMAIL", "one@local".to_string()),
        ];
        let commit_out = run_git_ok(worktree_dir, &commit_args, &commit_env)?;
        let commit_oid = commit_out.trim();
        let ref_name = hidden_ref_name(unit_id, round);
        run_git_ok(worktree_dir, &["update-ref", &ref_name, commit_oid], &[])?;
        Ok(ref_name)
    })();

    let _ = std::fs::remove_file(&tmp_index);
    result
}

fn read_git_blob_bytes(worktree_dir: &Path, ref_token: &str, relative_path: &str) -> Option<Vec<u8>> {
    if ref_token.trim().is_empty() {
        return None;
    }
    let spec = format!("{ref_token}:{relative_path}");
    let mut cmd = Command::new("git");
    cmd.current_dir(worktree_dir)
        .args(["-c", "core.quotepath=false", "show", &spec]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let out = cmd.output().ok()?;
    if out.status.success() && out.stdout.len() <= MAX_IMAGE_PREVIEW_BYTES {
        Some(out.stdout)
    } else {
        None
    }
}

/// Git-backed execution driver inspired by t3code:
/// - Isolated worktree under `AppData/worktrees/<repo>/<unit_id>` (or in-place fallback)
/// - Zero-pollution hidden ref checkpoints (`refs/one/checkpoints/<unit_id>/r<n>`)
/// - Unified diff & image preview + Squash / Merge / KeepBranch delivery
pub struct GitWorkDriver;

impl WorkDriver for GitWorkDriver {
    fn id(&self) -> &'static str {
        "git_worktree"
    }

    fn detect(&self, target_cwd: &Path) -> Option<DriverDetectionInfo> {
        if !target_cwd.is_dir() {
            return None;
        }
        let (ok, top_out, _) = run_git(target_cwd, &["rev-parse", "--show-toplevel"], &[]).ok()?;
        if !ok || top_out.trim().is_empty() {
            return None;
        }
        let (_, branch_out, _) = run_git(target_cwd, &["branch", "--show-current"], &[]).ok()?;
        Some(DriverDetectionInfo {
            driver_id: self.id().to_string(),
            is_git_repo: true,
            current_branch: branch_out.trim().to_string(),
            supported_delivery_modes: vec![
                "squash".to_string(),
                "merge".to_string(),
                "keep_branch".to_string(),
            ],
        })
    }

    fn prepare_sandbox(
        &self,
        unit_id: &str,
        target_cwd: &Path,
        isolation: &IsolationMode,
        paths: &AppPaths,
    ) -> AppResult<SandboxHandle> {
        let repo_root_str = run_git_ok(target_cwd, &["rev-parse", "--show-toplevel"], &[])?;
        let repo_root = PathBuf::from(repo_root_str.trim());
        let base_branch = run_git(target_cwd, &["branch", "--show-current"], &[])
            .map(|(_, o, _)| o.trim().to_string())
            .unwrap_or_default();
        let base_commit = run_git_ok(target_cwd, &["rev-parse", "HEAD"], &[])
            .map(|s| s.trim().to_string())
            .map_err(|_| {
                AppError::with_detail(
                    "work.git_empty_repo",
                    "Git repository has no commits yet; please make an initial commit first.",
                )
            })?;

        let mut meta = Map::new();
        meta.insert("repo_root".to_string(), json!(repo_root.to_string_lossy()));
        meta.insert("base_branch".to_string(), json!(base_branch));
        meta.insert("base_commit".to_string(), json!(base_commit));

        let sandbox_path = match isolation {
            IsolationMode::Sandbox => {
                let repo_name = folder_base_name(&repo_root.to_string_lossy());
                let safe_repo = if repo_name.is_empty() {
                    "repo".to_string()
                } else {
                    repo_name
                };
                let wt_dir = paths.worktrees_dir.join(safe_repo).join(unit_id);
                if let Some(parent) = wt_dir.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                if wt_dir.exists() {
                    let _ = run_git(
                        &repo_root,
                        &["worktree", "remove", "--force", &wt_dir.to_string_lossy()],
                        &[],
                    );
                    let _ = std::fs::remove_dir_all(&wt_dir);
                }
                let branch_name = format!("one/{unit_id}");
                let _ = run_git(&repo_root, &["branch", "-D", &branch_name], &[]);
                run_git_ok(
                    &repo_root,
                    &[
                        "worktree",
                        "add",
                        "-b",
                        &branch_name,
                        &wt_dir.to_string_lossy(),
                        &base_commit,
                    ],
                    &[],
                )?;
                meta.insert("branch".to_string(), json!(branch_name));
                wt_dir
            }
            IsolationMode::InPlace => {
                meta.insert("branch".to_string(), json!(base_branch));
                target_cwd.to_path_buf()
            }
        };

        // Capture round-0 hidden baseline snapshot so Round 1+ diff accurately against starting state.
        let base_ref = snapshot_tree_to_hidden_ref(
            &sandbox_path,
            unit_id,
            0,
            Some(&base_commit),
            "one baseline r0",
        )?;
        meta.insert("base_ref".to_string(), json!(base_ref));

        Ok(SandboxHandle {
            unit_id: unit_id.to_string(),
            driver_id: self.id().to_string(),
            target_cwd: target_cwd.to_path_buf(),
            sandbox_path,
            isolation: isolation.clone(),
            meta,
        })
    }

    fn capture_checkpoint(
        &self,
        sandbox: &SandboxHandle,
        round: i32,
    ) -> AppResult<CheckpointCapture> {
        let base_ref = sandbox
            .meta
            .get("base_ref")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| hidden_ref_name(&sandbox.unit_id, 0));
        let prev_ref = if round > 1 {
            hidden_ref_name(&sandbox.unit_id, round - 1)
        } else {
            base_ref.clone()
        };

        let ref_token = snapshot_tree_to_hidden_ref(
            &sandbox.sandbox_path,
            &sandbox.unit_id,
            round,
            Some(&prev_ref),
            &format!("one checkpoint r{round}"),
        )?;

        let name_status = run_git_ok(
            &sandbox.sandbox_path,
            &["diff", "--no-renames", "--name-status", &base_ref, &ref_token],
            &[],
        )?;
        let numstat = run_git_ok(
            &sandbox.sandbox_path,
            &["diff", "--no-renames", "--numstat", &base_ref, &ref_token],
            &[],
        )?;

        let mut stats_map: HashMap<String, (u64, u64)> = HashMap::new();
        for line in numstat.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() >= 3 {
                let added = parts[0].parse::<u64>().unwrap_or(0);
                let deleted = parts[1].parse::<u64>().unwrap_or(0);
                let path = parts[parts.len() - 1].to_string();
                stats_map.insert(path, (added, deleted));
            }
        }

        let mut artifacts = Vec::new();
        for line in name_status.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 2 {
                continue;
            }
            let status_code = parts[0].trim();
            let rel_path = parts[parts.len() - 1].trim().to_string();
            if rel_path.is_empty() {
                continue;
            }
            let change_kind = if status_code.starts_with('A') {
                "added"
            } else if status_code.starts_with('D') {
                "deleted"
            } else {
                "modified"
            };
            let abs_path = sandbox.sandbox_path.join(&rel_path);
            let size_bytes = std::fs::metadata(&abs_path).map(|m| m.len()).unwrap_or(0);
            let mut meta = Map::new();
            if let Some(&(add_n, del_n)) = stats_map.get(&rel_path) {
                meta.insert("lines_added".to_string(), json!(add_n));
                meta.insert("lines_removed".to_string(), json!(del_n));
            }
            artifacts.push(CapturedArtifact {
                artifact_kind: classify_artifact_kind(&rel_path).to_string(),
                relative_path: rel_path,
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
        let git_rel = clean_rel.to_string_lossy().replace('\\', "/");
        let artifact_kind = classify_artifact_kind(&git_rel).to_string();

        if !sandbox.sandbox_path.is_dir() {
            return Ok(ArtifactPreview {
                relative_path: git_rel,
                artifact_kind,
                change_kind: "modified".to_string(),
                diff_text: String::new(),
                text_content: String::new(),
                image_data_url: String::new(),
                before_image_data_url: String::new(),
                size_bytes: 0,
                truncated: false,
            });
        }

        let base_ref = if from_ref.trim().is_empty() {
            sandbox
                .meta
                .get("base_ref")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| hidden_ref_name(&sandbox.unit_id, 0))
        } else {
            from_ref.to_string()
        };
        let target_ref = to_ref.trim();
        let abs_path = sandbox.sandbox_path.join(&clean_rel);
        let size_bytes = std::fs::metadata(&abs_path).map(|m| m.len()).unwrap_or(0);

        let change_kind = run_git(
            &sandbox.sandbox_path,
            &[
                "diff",
                "--no-renames",
                "--name-status",
                &base_ref,
                target_ref,
                "--",
                &git_rel,
            ],
            &[],
        )
        .ok()
        .and_then(|(ok, out, _)| {
            if !ok {
                return None;
            }
            out.lines().next().map(|l| {
                if l.starts_with('A') {
                    "added"
                } else if l.starts_with('D') {
                    "deleted"
                } else {
                    "modified"
                }
            })
        })
        .unwrap_or("modified")
        .to_string();

        if artifact_kind == "image" {
            let mime = image_mime_for_path(&git_rel);
            let after_bytes = if !target_ref.is_empty() {
                read_git_blob_bytes(&sandbox.sandbox_path, target_ref, &git_rel)
            } else {
                None
            }
            .or_else(|| {
                if target_ref.is_empty() {
                    std::fs::metadata(&abs_path)
                        .ok()
                        .filter(|m| m.len() as usize <= MAX_IMAGE_PREVIEW_BYTES)
                        .and_then(|_| std::fs::read(&abs_path).ok())
                } else {
                    None
                }
            });
            let before_bytes = read_git_blob_bytes(&sandbox.sandbox_path, &base_ref, &git_rel);
            let b64 = base64::engine::general_purpose::STANDARD;
            return Ok(ArtifactPreview {
                relative_path: git_rel,
                artifact_kind,
                change_kind,
                diff_text: String::new(),
                text_content: String::new(),
                image_data_url: after_bytes
                    .map(|b| format!("data:{mime};base64,{}", b64.encode(b)))
                    .unwrap_or_default(),
                before_image_data_url: before_bytes
                    .map(|b| format!("data:{mime};base64,{}", b64.encode(b)))
                    .unwrap_or_default(),
                size_bytes,
                truncated: size_bytes as usize > MAX_IMAGE_PREVIEW_BYTES,
            });
        }

        if artifact_kind == "binary" {
            return Ok(ArtifactPreview {
                relative_path: git_rel,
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

        let mut diff_text = if !target_ref.is_empty() {
            run_git(
                &sandbox.sandbox_path,
                &["diff", &base_ref, target_ref, "--", &git_rel],
                &[],
            )
            .map(|(_, o, _)| o)
            .unwrap_or_default()
        } else {
            String::new()
        };
        let truncated = truncate_utf8_bytes(&mut diff_text, MAX_DIFF_PREVIEW_BYTES);

        let text_content = if artifact_kind == "markdown" {
            read_git_blob_bytes(&sandbox.sandbox_path, target_ref, &git_rel)
                .or_else(|| {
                    if target_ref.is_empty() {
                        std::fs::read(&abs_path).ok()
                    } else {
                        None
                    }
                })
                .map(|b| String::from_utf8_lossy(&b).chars().take(120_000).collect())
                .unwrap_or_default()
        } else {
            String::new()
        };

        Ok(ArtifactPreview {
            relative_path: git_rel,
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
        if ref_token.trim().is_empty() {
            return Err(AppError::invalid("work.checkpoint_missing"));
        }
        run_git_ok(
            &sandbox.sandbox_path,
            &["read-tree", "--reset", "-u", ref_token],
            &[],
        )?;
        // Only clean untracked files inside a verified isolated linked worktree sandbox.
        // Never run `git clean -fd` on `InPlace` / main repository directories so user untracked files stay intact.
        if is_managed_isolated_worktree(sandbox) {
            let _ = run_git(&sandbox.sandbox_path, &["clean", "-fd"], &[]);
        }
        Ok(())
    }

    fn deliver(&self, sandbox: &SandboxHandle, options: &DeliveryOptions) -> AppResult<String> {
        let mode = match options.mode.trim().to_ascii_lowercase().as_str() {
            "merge" => "merge",
            "keep_branch" => "keep_branch",
            _ => "squash",
        };
        let commit_msg = if options.commit_message.trim().is_empty() {
            format!("feat(work): deliver {}", sandbox.unit_id)
        } else {
            options.commit_message.trim().to_string()
        };

        // In-place mode simply commits in target directory (or leaves working tree intact for keep_branch).
        if sandbox.isolation == IsolationMode::InPlace {
            let status = run_git_ok(&sandbox.sandbox_path, &["status", "--porcelain"], &[])?;
            if status.trim().is_empty() {
                return Ok("No pending changes in workspace".to_string());
            }
            if mode == "keep_branch" {
                return Ok("Kept in-place changes uncommitted".to_string());
            }
            let author_env = fallback_git_author_env(&sandbox.sandbox_path);
            run_git_ok(&sandbox.sandbox_path, &["add", "-A"], &[])?;
            run_git_ok(&sandbox.sandbox_path, &["commit", "-m", &commit_msg], &author_env)?;
            return Ok(format!("Committed in-place changes: {commit_msg}"));
        }

        let repo_root = sandbox
            .meta
            .get("repo_root")
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
            .unwrap_or_else(|| sandbox.target_cwd.clone());
        let branch = sandbox
            .meta
            .get("branch")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("one/{}", sandbox.unit_id));

        let author_env = fallback_git_author_env(&repo_root);

        // Ensure all worktree changes are committed onto the worktree branch first.
        let wt_status = run_git_ok(&sandbox.sandbox_path, &["status", "--porcelain"], &[])?;
        if !wt_status.trim().is_empty() {
            run_git_ok(&sandbox.sandbox_path, &["add", "-A"], &[])?;
            run_git_ok(
                &sandbox.sandbox_path,
                &["commit", "-m", &commit_msg],
                &author_env,
            )?;
        }

        if mode == "keep_branch" {
            // Detach & remove only the linked worktree directory (keeping the committed branch!)
            // so the user can immediately `git checkout <branch>` in their main repository without
            // hitting Git's "branch is already used by worktree" lock.
            if sandbox.sandbox_path.exists() {
                let _ = run_git(
                    &repo_root,
                    &[
                        "worktree",
                        "remove",
                        "--force",
                        &sandbox.sandbox_path.to_string_lossy(),
                    ],
                    &[],
                );
                if sandbox.sandbox_path.exists() {
                    let _ = std::fs::remove_dir_all(&sandbox.sandbox_path);
                }
                let _ = run_git(&repo_root, &["worktree", "prune"], &[]);
            }
            return Ok(format!("Branch '{branch}' committed and kept for manual merge/PR"));
        }

        // Verify the main checkout has no conflicting unstaged/staged changes before merging.
        let main_status = run_git_ok(&repo_root, &["status", "--porcelain"], &[])?;
        if !main_status.trim().is_empty() {
            return Err(AppError::with_detail(
                "work.git_main_dirty",
                "Main repository has uncommitted changes; commit or stash them before merging, or choose 'Keep Branch'.",
            ));
        }

        if mode == "squash" {
            if let Err(err) = run_git_ok(&repo_root, &["merge", "--squash", &branch], &[]) {
                // Roll back only staged/conflicted index & tracked state via `reset --merge`.
                // Never run `git clean -fd` on the user's main repository (`repo_root`) so any
                // untracked user files created concurrently remain untouched.
                let _ = run_git(&repo_root, &["reset", "--merge"], &[]);
                if let Ok((true, git_dir_out, _)) =
                    run_git(&repo_root, &["rev-parse", "--git-dir"], &[])
                {
                    let gd = PathBuf::from(git_dir_out.trim());
                    let squash_msg = if gd.is_absolute() {
                        gd.join("SQUASH_MSG")
                    } else {
                        repo_root.join(gd).join("SQUASH_MSG")
                    };
                    let _ = std::fs::remove_file(squash_msg);
                }
                return Err(err);
            }
            let staged = run_git_ok(&repo_root, &["diff", "--cached", "--name-only"], &[])?;
            if staged.trim().is_empty() {
                if options.cleanup_sandbox {
                    let _ = self.cleanup_sandbox(sandbox);
                }
                return Ok("No diff to merge (already up to date)".to_string());
            }
            run_git_ok(&repo_root, &["commit", "-m", &commit_msg], &author_env)?;
        } else if let Err(err) = run_git_ok(
            &repo_root,
            &["merge", "--no-ff", &branch, "-m", &commit_msg],
            &author_env,
        ) {
            let _ = run_git(&repo_root, &["merge", "--abort"], &[]);
            return Err(err);
        }

        if options.cleanup_sandbox {
            let _ = self.cleanup_sandbox(sandbox);
        }

        Ok(format!("Delivered branch '{branch}' via {mode}"))
    }

    fn cleanup_sandbox(&self, sandbox: &SandboxHandle) -> AppResult<()> {
        let repo_root = sandbox
            .meta
            .get("repo_root")
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
            .unwrap_or_else(|| sandbox.target_cwd.clone());

        if sandbox.isolation == IsolationMode::Sandbox && sandbox.sandbox_path.exists() {
            let _ = run_git(
                &repo_root,
                &[
                    "worktree",
                    "remove",
                    "--force",
                    &sandbox.sandbox_path.to_string_lossy(),
                ],
                &[],
            );
            if sandbox.sandbox_path.exists() {
                let _ = std::fs::remove_dir_all(&sandbox.sandbox_path);
            }
            let _ = run_git(&repo_root, &["worktree", "prune"], &[]);
            if let Some(branch) = sandbox.meta.get("branch").and_then(|v| v.as_str()) {
                if branch.starts_with("one/") {
                    let _ = run_git(&repo_root, &["branch", "-D", branch], &[]);
                }
            }
        }

        // Prune hidden checkpoint refs for this unit.
        let prefix = format!("refs/one/checkpoints/{}/", sandbox.unit_id);
        if let Ok((true, out, _)) =
            run_git(&repo_root, &["for-each-ref", "--format=%(refname)", &prefix], &[])
        {
            for r in out.lines().map(str::trim).filter(|l| !l.is_empty()) {
                let _ = run_git(&repo_root, &["update-ref", "-d", r], &[]);
            }
        }

        Ok(())
    }
}

/// Verify that `sandbox` points to an isolated One-managed linked worktree distinct from the
/// user's main repository checkout (`.git` is a linked worktree file, never the primary `.git` dir).
fn is_managed_isolated_worktree(sandbox: &SandboxHandle) -> bool {
    if sandbox.isolation != IsolationMode::Sandbox {
        return false;
    }
    let Ok(canonical_sandbox) = sandbox.sandbox_path.canonicalize() else {
        return false;
    };
    let repo_root = sandbox
        .meta
        .get("repo_root")
        .and_then(|v| v.as_str())
        .map(PathBuf::from)
        .unwrap_or_else(|| sandbox.target_cwd.clone());
    if let Ok(canonical_root) = repo_root.canonicalize() {
        if canonical_sandbox == canonical_root {
            return false;
        }
    }
    let dot_git = canonical_sandbox.join(".git");
    let Ok(meta) = std::fs::symlink_metadata(&dot_git) else {
        return false;
    };
    if !meta.file_type().is_file() {
        return false;
    }
    std::fs::read_to_string(&dot_git)
        .map(|content| content.contains("/worktrees/") || content.contains("\\worktrees\\"))
        .unwrap_or(false)
}

#[cfg(test)]
#[path = "git_worktree_tests.rs"]
mod tests;
