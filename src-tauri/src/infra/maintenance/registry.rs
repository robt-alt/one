use crate::infra::maintenance::rule::CleanupRule;
use crate::infra::maintenance::rules::{
    expired_logs::ExpiredLogsRule,
    orphan_uploads::OrphanUploadsRule,
    sqlite_compact::SqliteCompactRule,
    stale_temp_files::StaleTempFilesRule,
    stale_work_sandboxes::StaleWorkSandboxesRule,
};

/// Single Open-Closed registration point for all maintenance cleanup rules.
static CLEANUP_RULES: &[&'static dyn CleanupRule] = &[
    &OrphanUploadsRule,
    &StaleTempFilesRule,
    &StaleWorkSandboxesRule,
    &ExpiredLogsRule,
    &SqliteCompactRule,
];

pub fn all_cleanup_rules() -> &'static [&'static dyn CleanupRule] {
    CLEANUP_RULES
}
