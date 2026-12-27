//! Deterministic document version snapshot model, Myers unified line-diff engine,
//! and version-aware read policy for Room Docs & Project Space Docs.
//!
//! When an agent reads a document it already read at an earlier version (`v_old < v_new`)
//! inside its current live session, `format_versioned_doc_read` returns a compact unified diff
//! (with nearest Markdown heading anchors) instead of re-sending the entire document body.
//! Unread documents, massively rewritten documents, or explicit `mode = "full"` requests
//! cleanly deliver the full document content.

use serde::{Deserialize, Serialize};

use crate::shared::text::take_chars;

/// Maximum edit distance explored by Myers diff before falling back to full document delivery
/// in agent token-saving mode.
const MAX_MYERS_EDIT_DISTANCE: usize = 400;
/// Higher edit distance budget for interactive human UI diff inspection so large spec rewrites
/// still produce exact line-by-line hunks.
const UI_MAX_MYERS_EDIT_DISTANCE: usize = 2000;
/// Lines of surrounding context kept above and below each diff hunk.
const DIFF_CONTEXT_LINES: usize = 3;
/// Documents shorter than this threshold are delivered in full in `Auto` mode since a diff
/// wrapper adds little or no token savings.
const MIN_CONTENT_CHARS_FOR_AUTO_DIFF: usize = 400;
/// In `Auto` mode, fall back to full document text if the rendered diff exceeds this ratio
/// of the new document's character length.
const MAX_AUTO_DIFF_TO_FULL_RATIO: f64 = 0.72;

/// Stored immutable snapshot of a document at a specific version (`room_doc_revisions` or
/// `project_doc_revisions`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DocRevision {
    pub doc_id: i64,
    pub version: i64,
    pub title: String,
    pub category: String,
    pub summary: String,
    pub content: String,
    pub author_name: String,
    pub created_at: f64,
}

/// Lightweight version list entry for UI revision selectors (omits full Markdown body).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DocRevisionSummary {
    pub doc_id: i64,
    pub version: i64,
    pub title: String,
    pub category: String,
    pub summary: String,
    pub author_name: String,
    pub created_at: f64,
    pub char_count: usize,
}

impl DocRevision {
    pub fn to_summary(&self) -> DocRevisionSummary {
        DocRevisionSummary {
            doc_id: self.doc_id,
            version: self.version,
            title: self.title.clone(),
            category: self.category.clone(),
            summary: self.summary.clone(),
            author_name: self.author_name.clone(),
            created_at: self.created_at,
            char_count: self.content.chars().filter(|c| !c.is_whitespace()).count(),
        }
    }
}

/// Structured metadata change between two document revisions (title / category / summary).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocDiffMetaChange {
    pub field: String,
    pub old_value: String,
    pub new_value: String,
}

/// Single rendered line inside a structured diff hunk.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocDiffLine {
    /// `"context" | "add" | "del"`
    pub kind: String,
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub text: String,
}

/// Contiguous unified diff hunk with optional nearest Markdown heading anchor.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocDiffHunk {
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
    pub heading: Option<String>,
    pub lines: Vec<DocDiffLine>,
}

/// Structured version diff payload consumed by frontend document readers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DocStructuredDiff {
    pub doc_id: i64,
    pub from_version: i64,
    pub to_version: i64,
    pub from_author: String,
    pub to_author: String,
    pub from_created_at: f64,
    pub to_created_at: f64,
    pub meta_changes: Vec<DocDiffMetaChange>,
    /// `"unchanged" | "diff" | "too_large"`
    pub status: String,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub hunks: Vec<DocDiffHunk>,
    pub fallback_old_content: Option<String>,
    pub fallback_new_content: Option<String>,
}

/// Requested delivery mode for `read_room_doc` / `read_project_doc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DocReadMode {
    /// Default smart mode: full text if unread, compact diff if previously read at an older
    /// version (with auto-fallback to full on massive rewrites), or brief unchanged notice if
    /// already read at the latest version.
    #[default]
    Auto,
    /// Return ONLY the Markdown heading outline (`S1`, `S2`, ...) with line ranges and char counts.
    Outline,
    /// Always return full document content (escape hatch after CLI context compaction).
    Full,
    /// Prefer diff output whenever a base version snapshot is available.
    Diff,
}

impl DocReadMode {
    pub fn from_str_lossy(raw: Option<&str>) -> Self {
        match raw.map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
            "outline" | "toc" | "headings" | "index" => Self::Outline,
            "full" | "all" | "raw" => Self::Full,
            "diff" | "delta" | "changes" => Self::Diff,
            _ => Self::Auto,
        }
    }
}

/// Outcome of computing a line diff between two revisions of a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocDiffOutcome {
    /// Body text is identical (only metadata such as title/summary may have changed).
    NoContentChange { metadata_notes: Vec<String> },
    /// Compact unified diff with Markdown section heading anchors.
    UnifiedDiff {
        metadata_notes: Vec<String>,
        hunks_text: String,
        added_lines: usize,
        removed_lines: usize,
    },
    /// Edit distance too large to compute compactly; caller should deliver full content.
    TooLarge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

/// Normalize CRLF/CR into LF so cross-platform edits never produce phantom full-file diffs.
fn normalize_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .split('\n')
        .map(str::to_string)
        .collect()
}

/// Compute shortest edit script between `old_lines` and `new_lines` using O((N+M)D) Myers diff
/// after stripping identical leading/trailing lines. Returns `None` if edit distance exceeds
/// `MAX_MYERS_EDIT_DISTANCE`.
pub(crate) fn compute_edit_ops(old_lines: &[String], new_lines: &[String]) -> Option<Vec<EditOp>> {
    compute_edit_ops_with_limit(old_lines, new_lines, MAX_MYERS_EDIT_DISTANCE)
}

fn compute_edit_ops_with_limit(
    old_lines: &[String],
    new_lines: &[String],
    max_edit_distance: usize,
) -> Option<Vec<EditOp>> {
    let old_len = old_lines.len();
    let new_len = new_lines.len();

    // 1. Trim common prefix & suffix in O(min(N, M))
    let mut prefix = 0usize;
    while prefix < old_len && prefix < new_len && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < (old_len - prefix)
        && suffix < (new_len - prefix)
        && old_lines[old_len - 1 - suffix] == new_lines[new_len - 1 - suffix]
    {
        suffix += 1;
    }

    let a = &old_lines[prefix..old_len - suffix];
    let b = &new_lines[prefix..new_len - suffix];
    let n = a.len();
    let m = b.len();

    let mut ops = Vec::with_capacity(old_len.max(new_len) + 16);
    for i in 0..prefix {
        ops.push(EditOp::Equal(i, i));
    }

    if n == 0 {
        for j in 0..m {
            ops.push(EditOp::Insert(prefix + j));
        }
    } else if m == 0 {
        for i in 0..n {
            ops.push(EditOp::Delete(prefix + i));
        }
    } else {
        let max_d = (n + m).min(max_edit_distance);
        let offset = max_d as isize;
        let mut v = vec![0usize; 2 * max_d + 1];
        let mut trace: Vec<Vec<usize>> = Vec::with_capacity(max_d + 1);
        let mut found_d: Option<usize> = None;

        'outer: for d in 0..=max_d {
            trace.push(v.clone());
            let mut k = -(d as isize);
            while k <= d as isize {
                let mut x = if d == 0 {
                    0
                } else if k == -(d as isize)
                    || (k != d as isize
                        && v[(k - 1 + offset) as usize] < v[(k + 1 + offset) as usize])
                {
                    v[(k + 1 + offset) as usize]
                } else {
                    v[(k - 1 + offset) as usize] + 1
                };
                let y_signed = x as isize - k;
                if y_signed >= 0 {
                    let mut y = y_signed as usize;
                    while x < n && y < m && a[x] == b[y] {
                        x += 1;
                        y += 1;
                    }
                    v[(k + offset) as usize] = x;
                    if x == n && y == m {
                        found_d = Some(d);
                        break 'outer;
                    }
                }
                k += 2;
            }
        }

        let d_final = found_d?;
        let mut mid_ops: Vec<EditOp> = Vec::with_capacity(n + m);
        let mut x = n;
        let mut y = m;
        for d in (1..=d_final).rev() {
            let prev_v = &trace[d];
            let k = x as isize - y as isize;
            let down = k == -(d as isize)
                || (k != d as isize
                    && prev_v[(k - 1 + offset) as usize] < prev_v[(k + 1 + offset) as usize]);
            let prev_k = if down { k + 1 } else { k - 1 };
            let prev_x = prev_v[(prev_k + offset) as usize];
            let prev_y = (prev_x as isize - prev_k) as usize;
            let mid_x = if down { prev_x } else { prev_x + 1 };
            let mid_y = if down { prev_y + 1 } else { prev_y };

            while x > mid_x && y > mid_y {
                x -= 1;
                y -= 1;
                mid_ops.push(EditOp::Equal(prefix + x, prefix + y));
            }
            if down {
                mid_ops.push(EditOp::Insert(prefix + prev_y));
            } else {
                mid_ops.push(EditOp::Delete(prefix + prev_x));
            }
            x = prev_x;
            y = prev_y;
        }
        while x > 0 && y > 0 {
            x -= 1;
            y -= 1;
            mid_ops.push(EditOp::Equal(prefix + x, prefix + y));
        }
        mid_ops.reverse();
        ops.extend(mid_ops);
    }

    for s in 0..suffix {
        ops.push(EditOp::Equal(old_len - suffix + s, new_len - suffix + s));
    }
    Some(ops)
}

/// Find the nearest preceding Markdown heading (`# ...` .. `###### ...`) at or before `line_idx`
/// so unified diff hunk headers show which section of the document changed.
fn nearest_markdown_heading(lines: &[String], before_idx: usize) -> Option<&str> {
    if lines.is_empty() {
        return None;
    }
    let start = before_idx.min(lines.len().saturating_sub(1));
    for idx in (0..=start).rev() {
        let trimmed = lines[idx].trim();
        if trimmed.starts_with('#') {
            let hashes = trimmed.chars().take_while(|&c| c == '#').count();
            if (1..=6).contains(&hashes) && trimmed.chars().nth(hashes).is_some_and(|c| c == ' ') {
                return Some(trimmed);
            }
        }
    }
    None
}

/// Compute a unified diff between two document revisions (including metadata changes).
pub fn compute_doc_diff(old_rev: &DocRevision, new_rev: &DocRevision) -> DocDiffOutcome {
    let mut metadata_notes = Vec::new();
    if old_rev.title.trim() != new_rev.title.trim() {
        metadata_notes.push(format!(
            "Title changed: \"{}\" -> \"{}\"",
            old_rev.title.trim(),
            new_rev.title.trim()
        ));
    }
    if old_rev.category.trim() != new_rev.category.trim() {
        metadata_notes.push(format!(
            "Category changed: {} -> {}",
            old_rev.category.trim(),
            new_rev.category.trim()
        ));
    }
    if old_rev.summary.trim() != new_rev.summary.trim() {
        metadata_notes.push(format!(
            "Summary updated: {}",
            new_rev.summary.trim()
        ));
    }

    let old_lines = normalize_lines(old_rev.content.trim());
    let new_lines = normalize_lines(new_rev.content.trim());
    if old_lines == new_lines {
        return DocDiffOutcome::NoContentChange { metadata_notes };
    }

    let Some(ops) = compute_edit_ops(&old_lines, &new_lines) else {
        return DocDiffOutcome::TooLarge;
    };

    // Group non-Equal ops into unified hunks separated by more than `2 * DIFF_CONTEXT_LINES`.
    let mut change_ranges: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i < ops.len() {
        if matches!(ops[i], EditOp::Equal(_, _)) {
            i += 1;
            continue;
        }
        let start = i;
        while i < ops.len() && !matches!(ops[i], EditOp::Equal(_, _)) {
            i += 1;
        }
        let end = i; // exclusive
        if let Some(last) = change_ranges.last_mut() {
            if start <= last.1 + DIFF_CONTEXT_LINES * 2 {
                last.1 = end;
            } else {
                change_ranges.push((start, end));
            }
        } else {
            change_ranges.push((start, end));
        }
    }

    if change_ranges.is_empty() {
        return DocDiffOutcome::NoContentChange { metadata_notes };
    }

    let mut hunk_blocks: Vec<String> = Vec::with_capacity(change_ranges.len());
    let mut total_added = 0usize;
    let mut total_removed = 0usize;

    for (chg_start, chg_end) in change_ranges {
        let h_start = chg_start.saturating_sub(DIFF_CONTEXT_LINES);
        let h_end = (chg_end + DIFF_CONTEXT_LINES).min(ops.len());
        let slice = &ops[h_start..h_end];

        let mut old_start: Option<usize> = None;
        let mut new_start: Option<usize> = None;
        let mut old_count = 0usize;
        let mut new_count = 0usize;
        let mut body_lines: Vec<String> = Vec::with_capacity(slice.len() + 1);

        for &op in slice {
            match op {
                EditOp::Equal(oi, ni) => {
                    if old_start.is_none() {
                        old_start = Some(oi + 1);
                    }
                    if new_start.is_none() {
                        new_start = Some(ni + 1);
                    }
                    old_count += 1;
                    new_count += 1;
                    body_lines.push(format!(" {}", new_lines[ni]));
                }
                EditOp::Delete(oi) => {
                    if old_start.is_none() {
                        old_start = Some(oi + 1);
                    }
                    old_count += 1;
                    total_removed += 1;
                    body_lines.push(format!("-{}", old_lines[oi]));
                }
                EditOp::Insert(ni) => {
                    if new_start.is_none() {
                        new_start = Some(ni + 1);
                    }
                    new_count += 1;
                    total_added += 1;
                    body_lines.push(format!("+{}", new_lines[ni]));
                }
            }
        }

        let old_ln = old_start.unwrap_or(0);
        let new_ln = new_start.unwrap_or(0);
        let heading = new_start
            .and_then(|ln| nearest_markdown_heading(&new_lines, ln.saturating_sub(1)))
            .or_else(|| {
                old_start.and_then(|ln| nearest_markdown_heading(&old_lines, ln.saturating_sub(1)))
            });
        let header = match heading {
            Some(h) => format!(
                "@@ -{},{} +{},{} @@ {}",
                old_ln,
                old_count,
                new_ln,
                new_count,
                take_chars(h, 80)
            ),
            None => format!("@@ -{},{} +{},{} @@", old_ln, old_count, new_ln, new_count),
        };
        let mut block = Vec::with_capacity(body_lines.len() + 1);
        block.push(header);
        block.extend(body_lines);
        hunk_blocks.push(block.join("\n"));
    }

    DocDiffOutcome::UnifiedDiff {
        metadata_notes,
        hunks_text: hunk_blocks.join("\n\n"),
        added_lines: total_added,
        removed_lines: total_removed,
    }
}

/// Compute a structured diff between two document revisions for frontend visual diff rendering.
pub fn compute_structured_doc_diff(old_rev: &DocRevision, new_rev: &DocRevision) -> DocStructuredDiff {
    let mut meta_changes = Vec::new();
    if old_rev.title.trim() != new_rev.title.trim() {
        meta_changes.push(DocDiffMetaChange {
            field: "title".to_string(),
            old_value: old_rev.title.trim().to_string(),
            new_value: new_rev.title.trim().to_string(),
        });
    }
    if old_rev.category.trim() != new_rev.category.trim() {
        meta_changes.push(DocDiffMetaChange {
            field: "category".to_string(),
            old_value: old_rev.category.trim().to_string(),
            new_value: new_rev.category.trim().to_string(),
        });
    }
    if old_rev.summary.trim() != new_rev.summary.trim() {
        meta_changes.push(DocDiffMetaChange {
            field: "summary".to_string(),
            old_value: old_rev.summary.trim().to_string(),
            new_value: new_rev.summary.trim().to_string(),
        });
    }

    let base_result = |status: &str| DocStructuredDiff {
        doc_id: new_rev.doc_id,
        from_version: old_rev.version,
        to_version: new_rev.version,
        from_author: old_rev.author_name.clone(),
        to_author: new_rev.author_name.clone(),
        from_created_at: old_rev.created_at,
        to_created_at: new_rev.created_at,
        meta_changes: meta_changes.clone(),
        status: status.to_string(),
        added_lines: 0,
        removed_lines: 0,
        hunks: Vec::new(),
        fallback_old_content: None,
        fallback_new_content: None,
    };

    let old_lines = normalize_lines(old_rev.content.trim());
    let new_lines = normalize_lines(new_rev.content.trim());
    if old_lines == new_lines {
        return base_result("unchanged");
    }

    let Some(ops) = compute_edit_ops_with_limit(&old_lines, &new_lines, UI_MAX_MYERS_EDIT_DISTANCE)
    else {
        let mut out = base_result("too_large");
        out.removed_lines = old_lines.len();
        out.added_lines = new_lines.len();
        out.fallback_old_content = Some(old_rev.content.clone());
        out.fallback_new_content = Some(new_rev.content.clone());
        return out;
    };

    let mut change_ranges: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i < ops.len() {
        if matches!(ops[i], EditOp::Equal(_, _)) {
            i += 1;
            continue;
        }
        let start = i;
        while i < ops.len() && !matches!(ops[i], EditOp::Equal(_, _)) {
            i += 1;
        }
        let end = i;
        if let Some(last) = change_ranges.last_mut() {
            if start <= last.1 + DIFF_CONTEXT_LINES * 2 {
                last.1 = end;
            } else {
                change_ranges.push((start, end));
            }
        } else {
            change_ranges.push((start, end));
        }
    }

    if change_ranges.is_empty() {
        return base_result("unchanged");
    }

    let mut hunks: Vec<DocDiffHunk> = Vec::with_capacity(change_ranges.len());
    let mut total_added = 0usize;
    let mut total_removed = 0usize;

    for (chg_start, chg_end) in change_ranges {
        let h_start = chg_start.saturating_sub(DIFF_CONTEXT_LINES);
        let h_end = (chg_end + DIFF_CONTEXT_LINES).min(ops.len());
        let slice = &ops[h_start..h_end];

        let mut old_start: Option<usize> = None;
        let mut new_start: Option<usize> = None;
        let mut old_count = 0usize;
        let mut new_count = 0usize;
        let mut lines: Vec<DocDiffLine> = Vec::with_capacity(slice.len());

        for &op in slice {
            match op {
                EditOp::Equal(oi, ni) => {
                    if old_start.is_none() {
                        old_start = Some(oi + 1);
                    }
                    if new_start.is_none() {
                        new_start = Some(ni + 1);
                    }
                    old_count += 1;
                    new_count += 1;
                    lines.push(DocDiffLine {
                        kind: "context".to_string(),
                        old_line: Some(oi + 1),
                        new_line: Some(ni + 1),
                        text: new_lines[ni].clone(),
                    });
                }
                EditOp::Delete(oi) => {
                    if old_start.is_none() {
                        old_start = Some(oi + 1);
                    }
                    old_count += 1;
                    total_removed += 1;
                    lines.push(DocDiffLine {
                        kind: "del".to_string(),
                        old_line: Some(oi + 1),
                        new_line: None,
                        text: old_lines[oi].clone(),
                    });
                }
                EditOp::Insert(ni) => {
                    if new_start.is_none() {
                        new_start = Some(ni + 1);
                    }
                    new_count += 1;
                    total_added += 1;
                    lines.push(DocDiffLine {
                        kind: "add".to_string(),
                        old_line: None,
                        new_line: Some(ni + 1),
                        text: new_lines[ni].clone(),
                    });
                }
            }
        }

        let heading = new_start
            .and_then(|ln| nearest_markdown_heading(&new_lines, ln.saturating_sub(1)))
            .or_else(|| {
                old_start.and_then(|ln| nearest_markdown_heading(&old_lines, ln.saturating_sub(1)))
            })
            .map(|h| take_chars(h, 80));

        hunks.push(DocDiffHunk {
            old_start: old_start.unwrap_or(0),
            old_count,
            new_start: new_start.unwrap_or(0),
            new_count,
            heading,
            lines,
        });
    }

    let mut out = base_result("diff");
    out.added_lines = total_added;
    out.removed_lines = total_removed;
    out.hunks = hunks;
    out
}

/// Format a document read response applying version-aware diff delivery:
/// - `mode == Full` or no prior read version (`base_version == None`): full document content.
/// - `base_version >= latest.version` (when `mode != Full`): brief unchanged confirmation with
///   `mode: "full"` escape hatch.
/// - `base_version < latest.version`: load snapshot for `base_version` and return unified diff
///   (falling back cleanly to full text if snapshot is missing or rewrite is too large in `Auto`).
#[allow(clippy::too_many_arguments)]
pub fn format_versioned_doc_read<F>(
    doc_kind_label: &str,
    latest: &DocRevision,
    prior_read_version: Option<i64>,
    explicit_since_version: Option<i64>,
    mode: DocReadMode,
    max_content_chars: usize,
    load_revision: F,
) -> String
where
    F: FnOnce(i64) -> Option<DocRevision>,
{
    let author_note = if latest.author_name.trim().is_empty() {
        String::new()
    } else {
        format!(" · by {}", latest.author_name.trim())
    };
    let full_header = format!(
        "=== {} #{} (v{} · {}{}) : {} ===",
        doc_kind_label, latest.doc_id, latest.version, latest.category, author_note, latest.title
    );
    let render_full = |prefix_note: Option<&str>| {
        let body = take_chars(latest.content.trim(), max_content_chars);
        match prefix_note {
            Some(note) => format!("{full_header}\n[{note}]\n{body}"),
            None => format!("{full_header}\n{body}"),
        }
    };

    if mode == DocReadMode::Full {
        return render_full(None);
    }

    let base_ver = explicit_since_version
        .filter(|&v| v > 0)
        .or_else(|| prior_read_version.filter(|&v| v > 0));

    let Some(base_v) = base_ver else {
        return render_full(None);
    };

    let full_chars = latest.content.trim().chars().count();

    if base_v >= latest.version {
        // For very short documents (< 400 chars), returning the actual body is comparable to or
        // smaller than an "unchanged" notice and avoids surprising callers.
        if mode == DocReadMode::Auto && full_chars < MIN_CONTENT_CHARS_FOR_AUTO_DIFF {
            return render_full(None);
        }
        return format!(
            "{full_header}\n[Unchanged since v{base_v} — you already read/authored the latest version in this session. Pass `mode: \"full\"` if your context was compacted and you need the full text reloaded.]"
        );
    }

    let Some(old_rev) = load_revision(base_v) else {
        return render_full(Some(&format!(
            "Version snapshot v{base_v} unavailable; returning full v{} content",
            latest.version
        )));
    };
    match compute_doc_diff(&old_rev, latest) {
        DocDiffOutcome::NoContentChange { metadata_notes } => {
            let meta_block = if metadata_notes.is_empty() {
                String::new()
            } else {
                format!("\n{}", metadata_notes.join("\n"))
            };
            format!(
                "=== {} #{} (Diff v{} → v{} · {}{}) : {} ===\n[Body content unchanged since v{}; only metadata/version bumped. Pass `mode: \"full\"` to reload full text.]{}",
                doc_kind_label,
                latest.doc_id,
                base_v,
                latest.version,
                latest.category,
                author_note,
                latest.title,
                base_v,
                meta_block
            )
        }
        DocDiffOutcome::TooLarge => render_full(Some(&format!(
            "Extensive rewrite from v{base_v} → v{}; returning full v{} content",
            latest.version, latest.version
        ))),
        DocDiffOutcome::UnifiedDiff {
            metadata_notes,
            hunks_text,
            added_lines,
            removed_lines,
        } => {
            let diff_chars = hunks_text.chars().count();
            if mode == DocReadMode::Auto
                && (full_chars < MIN_CONTENT_CHARS_FOR_AUTO_DIFF
                    || (full_chars > 0
                        && (diff_chars as f64) > (full_chars as f64) * MAX_AUTO_DIFF_TO_FULL_RATIO))
            {
                return render_full(Some(&format!(
                    "Major update from v{base_v} → v{} (+{added_lines}/-{removed_lines} lines); returning full v{} content",
                    latest.version, latest.version
                )));
            }
            let mut parts = Vec::new();
            parts.push(format!(
                "=== {} #{} (Diff v{} → v{} · +{}/-{} lines · {}{}) : {} ===",
                doc_kind_label,
                latest.doc_id,
                base_v,
                latest.version,
                added_lines,
                removed_lines,
                latest.category,
                author_note,
                latest.title
            ));
            parts.push(format!(
                "[Showing changes since your last-read v{base_v}. Pass `mode: \"full\"` if you need the entire v{} document.]",
                latest.version
            ));
            if !metadata_notes.is_empty() {
                parts.push(metadata_notes.join("\n"));
            }
            parts.push(take_chars(&hunks_text, max_content_chars));
            parts.join("\n")
        }
    }
}

#[cfg(test)]
#[path = "doc_diff_tests.rs"]
mod tests;
