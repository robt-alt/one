use chrono::{DateTime, Local};

pub const ONE_OUTPUTS_DIR: &str = "one-outputs";

const GENERIC_TOP_DIRS: &[&str] = &[
    "src",
    "lib",
    "bin",
    "cmd",
    "pkg",
    "app",
    "docs",
    "doc",
    "test",
    "tests",
    "spec",
    "dist",
    "build",
    "out",
    "public",
    "assets",
    "static",
    "scripts",
    "config",
    ".github",
    ".vscode",
    "one-outputs",
];

fn sanitize_ascii_slug(raw: &str, max_len: usize) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if matches!(ch, '-' | '_' | '.' | ' ' | '/' | '\\') {
            if !out.is_empty() && !prev_dash {
                out.push('-');
                prev_dash = true;
            }
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    let capped: String = trimmed.chars().take(max_len).collect();
    capped.trim_end_matches('-').to_string()
}

fn detect_single_ascii_artifact_root(artifact_paths: &[&str]) -> Option<String> {
    if artifact_paths.is_empty() {
        return None;
    }
    let mut common_top: Option<String> = None;
    for raw in artifact_paths {
        let norm = raw.trim().replace('\\', "/");
        let stripped = norm.trim_start_matches("./");
        let (top, rest) = stripped.split_once('/')?;
        if top.is_empty() || rest.is_empty() {
            return None;
        }
        if let Some(ref prev) = common_top {
            if !prev.eq_ignore_ascii_case(top) {
                return None;
            }
        } else {
            common_top = Some(top.to_string());
        }
    }
    let top = common_top?;
    if !top.is_ascii()
        || !top
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return None;
    }
    if GENERIC_TOP_DIRS
        .iter()
        .any(|g| g.eq_ignore_ascii_case(&top))
    {
        return None;
    }
    let slug = sanitize_ascii_slug(&top, 40);
    if slug.chars().any(|c| c.is_ascii_alphabetic()) && slug.len() >= 2 {
        Some(slug)
    } else {
        None
    }
}

/// Build a deterministic, pure-ASCII English output directory path under `<root>/one-outputs/YYYY-MM-DD/<slug>`.
pub fn suggest_one_output_subdir(
    order_title: &str,
    order_id: &str,
    created_at_epoch: f64,
    artifact_paths: &[&str],
) -> String {
    let date_str = if created_at_epoch > 0.0 {
        DateTime::from_timestamp(created_at_epoch as i64, 0)
            .map(|utc| utc.with_timezone(&Local).format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| Local::now().format("%Y-%m-%d").to_string())
    } else {
        Local::now().format("%Y-%m-%d").to_string()
    };

    let slug = detect_single_ascii_artifact_root(artifact_paths)
        .or_else(|| {
            let s = sanitize_ascii_slug(order_title, 40);
            if s.chars().any(|c| c.is_ascii_alphabetic()) && s.len() >= 3 {
                Some(s)
            } else {
                None
            }
        })
        .unwrap_or_else(|| {
            let suffix: String = order_id
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .rev()
                .take(6)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            let clean_suffix = if suffix.is_empty() {
                "output".to_string()
            } else {
                suffix.to_ascii_lowercase()
            };
            format!("project-{clean_suffix}")
        });

    format!("{ONE_OUTPUTS_DIR}/{date_str}/{slug}")
}

pub(super) fn is_ascii_output_subdir(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '\\'))
}

