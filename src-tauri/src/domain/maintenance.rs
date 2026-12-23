use serde::{Deserialize, Serialize};

/// Disk footprint of one logical storage bucket inside One's AppData directory.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StorageCategoryStat {
    /// `"database"` | `"uploads"` | `"models"` | `"managed_clis"` | `"logs_cache"`
    pub key: String,
    pub bytes: u64,
    pub item_count: u64,
}

/// Dry-run scan estimate produced by one registered cleanup rule plugin.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CleanupRuleEstimate {
    pub rule_id: String,
    pub item_count: u64,
    pub reclaimable_bytes: u64,
}

/// Full storage breakdown + reclaimable estimate shown in Settings -> Storage & Cleanup.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StorageReport {
    pub total_bytes: u64,
    pub reclaimable_bytes: u64,
    pub categories: Vec<StorageCategoryStat>,
    pub rules: Vec<CleanupRuleEstimate>,
    pub last_cleanup_at: f64,
    pub auto_cleanup_enabled: bool,
    pub log_retention_days: i32,
}

/// Per-rule execution outcome produced by a real cleanup pass.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CleanupRuleOutcome {
    pub rule_id: String,
    pub removed_count: u64,
    pub freed_bytes: u64,
    #[serde(default)]
    pub skipped_reason: String,
}

/// Aggregated result of a completed cleanup run.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CleanupReport {
    pub trigger: String,
    pub finished_at: f64,
    pub total_removed: u64,
    pub total_freed_bytes: u64,
    pub outcomes: Vec<CleanupRuleOutcome>,
}

/// Live progress snapshot streamed over `DomainEvent::MaintenanceProgress` to Settings & Task Center.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MaintenanceRunState {
    /// `"idle"` | `"running"` | `"done"` | `"error"`
    pub status: String,
    /// `"manual"` | `"scheduled"`
    #[serde(default)]
    pub trigger: String,
    #[serde(default)]
    pub current_rule: String,
    #[serde(default)]
    pub completed_rules: u32,
    #[serde(default)]
    pub total_rules: u32,
    #[serde(default)]
    pub freed_bytes: u64,
    #[serde(default)]
    pub removed_count: u64,
    #[serde(default)]
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<CleanupReport>,
}
