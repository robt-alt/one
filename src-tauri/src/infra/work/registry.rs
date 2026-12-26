use std::path::Path;

use crate::domain::work::DriverDetectionInfo;
use crate::infra::work::driver::WorkDriver;
use crate::infra::work::drivers::{
    direct_action::DirectActionDriver, file_asset::FileAssetDriver, git_worktree::GitWorkDriver,
    knowledge_doc::KnowledgeDocDriver,
};

/// Single Open-Closed registration point for all workspace execution drivers.
/// Ordered by specificity: Git repos match `GitWorkDriver` first; any non-Git directory
/// cleanly falls back to `FileAssetDriver`; `DirectActionDriver` and `KnowledgeDocDriver`
/// are selected explicitly by effect level (`additive`/`action` and `read`).
static WORK_DRIVERS: &[&'static dyn WorkDriver] = &[
    &GitWorkDriver,
    &FileAssetDriver,
    &DirectActionDriver,
    &KnowledgeDocDriver,
];

pub fn all_drivers() -> &'static [&'static dyn WorkDriver] {
    WORK_DRIVERS
}

pub fn find_driver(id: &str) -> Option<&'static dyn WorkDriver> {
    let needle = id.trim().to_ascii_lowercase();
    WORK_DRIVERS
        .iter()
        .copied()
        .find(|d| d.id() == needle)
}

/// Automatically select the most specific driver matching `target_cwd`.
pub fn detect_best_driver(target_cwd: &Path) -> DriverDetectionInfo {
    for driver in WORK_DRIVERS {
        if let Some(info) = driver.detect(target_cwd) {
            return info;
        }
    }
    DriverDetectionInfo {
        driver_id: "file_asset".to_string(),
        is_git_repo: false,
        current_branch: String::new(),
        supported_delivery_modes: vec!["apply_merge_back".to_string()],
    }
}
