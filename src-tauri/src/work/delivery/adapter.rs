use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::execution::wire::{
    Baseline, DeliveryProof, Destination, OperationInput, WriteTarget,
};
use crate::infra::work::driver::{sanitize_relative_path, DeliveryOptions, SandboxHandle, WorkDriver};
use crate::infra::work::drivers::git_worktree::GitWorkDriver;
use crate::shared::error::{AppError, AppResult};

/// Verifiable delivery intent reconstructed strictly from `execution_operations` (`3.3` / `T-P0-04`).
#[derive(Debug, Clone)]
pub struct DeliveryIntent {
    pub operation_id: String,
    pub input: OperationInput,
    pub prior_proof: Option<DeliveryProof>,
}

impl DeliveryIntent {
    pub fn from_record(
        operation_id: String,
        input: OperationInput,
        prior_proof: Option<DeliveryProof>,
    ) -> Option<Self> {
        match input {
            OperationInput::Deliver { .. } => Some(Self {
                operation_id,
                input,
                prior_proof,
            }),
            _ => None,
        }
    }
}

/// Standardized observation returned by `DeliveryAdapter::apply` and `DeliveryAdapter::inspect`.
#[derive(Debug, Clone, PartialEq)]
pub enum DeliveryObservation {
    Applied(DeliveryProof),
    PartiallyApplied(DeliveryProof),
    NotApplied,
    InFlight,
    Unknown,
    Conflict { paths: Vec<String> },
}

/// Verifiable idempotent delivery adapter contract (`3.3` / `P0-10` / `T-P0-04`).
pub trait DeliveryAdapter: Send + Sync {
    fn apply(&self, intent: &DeliveryIntent) -> AppResult<DeliveryObservation>;
    fn inspect(&self, intent: &DeliveryIntent) -> AppResult<DeliveryObservation>;
}

/// Compute lowercase hex SHA-256 digest of a file on disk.
pub fn compute_file_sha256(path: &Path) -> AppResult<String> {
    let bytes = fs::read(path)?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok(hex::encode(hasher.finalize()))
}

/// Verifiable multi-file delivery adapter implementing **T-P0-04** (`PartiallyApplied` resume
/// across crash mid-batch, baseline verification, zero overwrites of already-applied files,
/// and user-edit conflict protection).
pub struct FileAssetDeliveryAdapter {
    pub source_snapshot_root: PathBuf,
    pub target_root: PathBuf,
    /// Optional deterministic interruption hook for testing T-P0-04 (stop cleanly after N files written).
    pub stop_after_writes: Option<usize>,
}

impl FileAssetDeliveryAdapter {
    pub fn new(source_snapshot_root: PathBuf, target_root: PathBuf) -> Self {
        Self {
            source_snapshot_root,
            target_root,
            stop_after_writes: None,
        }
    }

    pub fn with_stop_after(mut self, count: usize) -> Self {
        self.stop_after_writes = Some(count);
        self
    }

    fn resolve_target_dir(&self, target: &WriteTarget) -> AppResult<PathBuf> {
        match target {
            WriteTarget::Directory { relative_path, .. } => {
                if relative_path.trim().is_empty() || relative_path == "." {
                    Ok(self.target_root.clone())
                } else {
                    let clean = sanitize_relative_path(relative_path)?;
                    Ok(self.target_root.join(clean))
                }
            }
            WriteTarget::Git { .. } => Err(AppError::invalid("delivery.expected_file_destination")),
        }
    }
}

impl DeliveryAdapter for FileAssetDeliveryAdapter {
    fn inspect(&self, intent: &DeliveryIntent) -> AppResult<DeliveryObservation> {
        let OperationInput::Deliver {
            destination: Destination::Files { directory, manifest },
            ..
        } = &intent.input
        else {
            return Err(AppError::invalid("delivery.expected_files_intent"));
        };

        let dest_root = self.resolve_target_dir(directory)?;
        let mut applied = BTreeMap::new();
        let mut outstanding = Vec::new();
        let mut conflicts = Vec::new();

        for change in manifest {
            let rel = sanitize_relative_path(&change.relative_path)?;
            let target_path = dest_root.join(&rel);
            let meta_opt = fs::symlink_metadata(&target_path).ok();

            if let Some(meta) = meta_opt {
                if meta.file_type().is_symlink() {
                    conflicts.push(change.relative_path.clone());
                    continue;
                }
                let actual_digest = compute_file_sha256(&target_path)?;
                if actual_digest == change.digest {
                    applied.insert(change.relative_path.clone(), actual_digest);
                } else {
                    match &change.expected_base {
                        Baseline::Existing { version } if version == &actual_digest => {
                            outstanding.push(change.relative_path.clone());
                        }
                        Baseline::NotApplicable {} => {
                            outstanding.push(change.relative_path.clone());
                        }
                        _ => {
                            // User modified or created a conflicting file at target path!
                            conflicts.push(change.relative_path.clone());
                        }
                    }
                }
            } else {
                match &change.expected_base {
                    Baseline::Absent {} | Baseline::NotApplicable {} => {
                        outstanding.push(change.relative_path.clone());
                    }
                    Baseline::Existing { .. } => {
                        conflicts.push(change.relative_path.clone());
                    }
                }
            }
        }

        if !conflicts.is_empty() {
            return Ok(DeliveryObservation::Conflict { paths: conflicts });
        }
        if outstanding.is_empty() {
            return Ok(DeliveryObservation::Applied(DeliveryProof::Files {
                applied,
                outstanding,
            }));
        }
        if applied.is_empty() {
            return Ok(DeliveryObservation::NotApplied);
        }
        Ok(DeliveryObservation::PartiallyApplied(DeliveryProof::Files {
            applied,
            outstanding,
        }))
    }

    fn apply(&self, intent: &DeliveryIntent) -> AppResult<DeliveryObservation> {
        let OperationInput::Deliver {
            destination: Destination::Files { directory, manifest },
            ..
        } = &intent.input
        else {
            return Err(AppError::invalid("delivery.expected_files_intent"));
        };

        // 1. Always inspect live disk state first (T-P0-04: never overwrite already-applied files or user edits!)
        let current = self.inspect(intent)?;
        let (mut applied, mut pending_paths) = match current {
            DeliveryObservation::Applied(proof) => return Ok(DeliveryObservation::Applied(proof)),
            DeliveryObservation::Conflict { paths } => {
                return Ok(DeliveryObservation::Conflict { paths });
            }
            DeliveryObservation::PartiallyApplied(DeliveryProof::Files {
                applied,
                outstanding,
            }) => (applied, outstanding),
            DeliveryObservation::NotApplied => (
                BTreeMap::new(),
                manifest.iter().map(|c| c.relative_path.clone()).collect(),
            ),
            other => return Ok(other),
        };

        let dest_root = self.resolve_target_dir(directory)?;
        fs::create_dir_all(&dest_root)?;

        let mut writes_this_call = 0usize;
        let mut remaining = Vec::new();
        let mut iter = pending_paths.drain(..);

        while let Some(rel_str) = iter.next() {
            if let Some(cap) = self.stop_after_writes {
                if writes_this_call >= cap {
                    remaining.push(rel_str);
                    remaining.extend(iter);
                    break;
                }
            }
            let Some(change) = manifest.iter().find(|c| c.relative_path == rel_str) else {
                continue;
            };
            let rel = sanitize_relative_path(&change.relative_path)?;
            let src_path = self.source_snapshot_root.join(&rel);
            if !src_path.is_file() {
                return Err(AppError::not_found("delivery.missing_snapshot_file"));
            }
            let src_digest = compute_file_sha256(&src_path)?;
            if src_digest != change.digest {
                return Err(AppError::conflict("delivery.snapshot_digest_mismatch"));
            }

            let dst_path = dest_root.join(&rel);
            if let Some(parent) = dst_path.parent() {
                fs::create_dir_all(parent)?;
            }

            // Stage in same-volume temporary file, flush/sync, then atomic rename!
            let tmp_name = format!(
                ".one_deliv_{}_{}.tmp",
                intent.operation_id, writes_this_call
            );
            let tmp_path = dst_path
                .parent()
                .unwrap_or(&dest_root)
                .join(tmp_name);
            let data = fs::read(&src_path)?;
            {
                let mut f = fs::File::create(&tmp_path)?;
                f.write_all(&data)?;
                f.sync_all()?;
            }
            fs::rename(&tmp_path, &dst_path)?;

            applied.insert(change.relative_path.clone(), src_digest);
            writes_this_call += 1;
        }

        if remaining.is_empty() {
            Ok(DeliveryObservation::Applied(DeliveryProof::Files {
                applied,
                outstanding: Vec::new(),
            }))
        } else {
            Ok(DeliveryObservation::PartiallyApplied(DeliveryProof::Files {
                applied,
                outstanding: remaining,
            }))
        }
    }
}

/// Verifiable Git delivery adapter wrapping `GitWorkDriver` while strictly enforcing **P0-10**
/// (`cleanup_sandbox = false` during apply so sandbox cleanup ONLY occurs in a separate cleanup
/// operation AFTER the delivery receipt commits to SQLite!).
pub struct GitDeliveryAdapter {
    sandbox: SandboxHandle,
}

impl GitDeliveryAdapter {
    pub fn new(sandbox: SandboxHandle) -> Self {
        Self { sandbox }
    }
}

impl DeliveryAdapter for GitDeliveryAdapter {
    fn inspect(&self, intent: &DeliveryIntent) -> AppResult<DeliveryObservation> {
        let OperationInput::Deliver {
            destination:
                Destination::Git {
                    reference,
                    commit,
                    ..
                },
            ..
        } = &intent.input
        else {
            return Err(AppError::invalid("delivery.expected_git_intent"));
        };

        let out = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&self.sandbox.target_cwd)
            .output()?;
        if !out.status.success() {
            return Ok(DeliveryObservation::Unknown);
        }
        let observed_head = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if observed_head == *commit {
            return Ok(DeliveryObservation::Applied(DeliveryProof::Git {
                reference: reference.clone(),
                delivered_commit: commit.clone(),
                observed_head,
                ancestry_proof: "head_exact_match".to_string(),
                worktree_proof: None,
            }));
        }
        let anc = std::process::Command::new("git")
            .args(["merge-base", "--is-ancestor", commit, &observed_head])
            .current_dir(&self.sandbox.target_cwd)
            .status()?;
        if anc.success() {
            return Ok(DeliveryObservation::Applied(DeliveryProof::Git {
                reference: reference.clone(),
                delivered_commit: commit.clone(),
                observed_head,
                ancestry_proof: "is_ancestor".to_string(),
                worktree_proof: None,
            }));
        }
        Ok(DeliveryObservation::NotApplied)
    }

    fn apply(&self, intent: &DeliveryIntent) -> AppResult<DeliveryObservation> {
        let OperationInput::Deliver {
            options,
            destination: Destination::Git { reference, commit, .. },
            ..
        } = &intent.input
        else {
            return Err(AppError::invalid("delivery.expected_git_intent"));
        };

        if let DeliveryObservation::Applied(proof) = self.inspect(intent)? {
            return Ok(DeliveryObservation::Applied(proof));
        }

        let frozen = options.as_ref();
        let driver = GitWorkDriver;
        // P0-10 CRITICAL: ALWAYS pass cleanup_sandbox = false during apply!
        // Sandbox cleanup is exclusively dispatched AFTER receipt commit.
        let opts = DeliveryOptions {
            mode: frozen
                .map(|o| o.mode.clone())
                .unwrap_or_else(|| "squash".to_string()),
            commit_message: frozen
                .map(|o| o.commit_message.clone())
                .unwrap_or_default(),
            apply_deletes: frozen.map(|o| o.apply_deletes).unwrap_or(false),
            cleanup_sandbox: false,
            target_subdir: frozen.map(|o| o.target_subdir.clone()).unwrap_or_default(),
        };
        driver.deliver(&self.sandbox, &opts)?;

        let out = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&self.sandbox.target_cwd)
            .output()?;
        let observed_head = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Ok(DeliveryObservation::Applied(DeliveryProof::Git {
            reference: reference.clone(),
            delivered_commit: commit.clone(),
            observed_head,
            ancestry_proof: "applied_without_cleanup".to_string(),
            worktree_proof: None,
        }))
    }
}
