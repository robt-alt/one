use serde_json::{json, Map};
use std::path::{Path, PathBuf};

use crate::domain::work::{ArtifactPreview, DriverDetectionInfo, IsolationMode};
use crate::infra::work::driver::{
    CheckpointCapture, DeliveryOptions, SandboxHandle, WorkDriver,
};
use crate::shared::error::AppResult;
use crate::shared::paths::AppPaths;

/// Zero-copy read-only execution driver for knowledge, research, planning, breakdown,
/// and cross-review stages that produce structured reports without mutating workspace files.
pub struct KnowledgeDocDriver;

impl WorkDriver for KnowledgeDocDriver {
    fn id(&self) -> &'static str {
        "knowledge_doc"
    }

    fn detect(&self, _target_cwd: &Path) -> Option<DriverDetectionInfo> {
        // Never hijack filesystem directory detection from GitWorkDriver / FileAssetDriver;
        // selected explicitly by read-only knowledge stages or user toggle.
        None
    }

    fn prepare_sandbox(
        &self,
        unit_id: &str,
        target_cwd: &Path,
        isolation: &IsolationMode,
        _paths: &AppPaths,
    ) -> AppResult<SandboxHandle> {
        let mut meta = Map::new();
        meta.insert("read_only".to_string(), json!(true));
        let effective_path = if target_cwd.is_dir() {
            target_cwd.to_path_buf()
        } else {
            PathBuf::new()
        };
        Ok(SandboxHandle {
            unit_id: unit_id.to_string(),
            driver_id: self.id().to_string(),
            target_cwd: effective_path.clone(),
            sandbox_path: effective_path,
            isolation: isolation.clone(),
            meta,
        })
    }

    fn capture_checkpoint(
        &self,
        _sandbox: &SandboxHandle,
        round: i32,
    ) -> AppResult<CheckpointCapture> {
        Ok(CheckpointCapture {
            ref_token: format!("k{round}"),
            summary: format!("Round {round}: knowledge output captured"),
            artifacts: Vec::new(),
        })
    }

    fn read_artifact_preview(
        &self,
        _sandbox: &SandboxHandle,
        relative_path: &str,
        _from_ref: &str,
        _to_ref: &str,
    ) -> AppResult<ArtifactPreview> {
        Ok(ArtifactPreview {
            relative_path: relative_path.to_string(),
            artifact_kind: "markdown".to_string(),
            change_kind: "modified".to_string(),
            diff_text: String::new(),
            text_content: String::new(),
            image_data_url: String::new(),
            before_image_data_url: String::new(),
            size_bytes: 0,
            truncated: false,
        })
    }

    fn restore_checkpoint(&self, _sandbox: &SandboxHandle, _ref_token: &str) -> AppResult<()> {
        Ok(())
    }

    fn deliver(&self, _sandbox: &SandboxHandle, _options: &DeliveryOptions) -> AppResult<String> {
        Ok("Published knowledge summary".to_string())
    }

    fn cleanup_sandbox(&self, _sandbox: &SandboxHandle) -> AppResult<()> {
        Ok(())
    }
}
