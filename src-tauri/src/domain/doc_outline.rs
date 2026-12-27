//! Fence-aware Markdown document outline parser and targeted section extractor.
//!
//! Enables agents to inspect a large Room Doc or Project Space Doc's heading tree first
//! (`mode = "outline"`) and fetch only the specific chapter(s) relevant to their role
//! (`sections = ["S3", "§3.1", "出处标防伪"]`) instead of loading the entire document.

use std::collections::HashSet;

use crate::domain::doc_diff::DocRevision;
use crate::shared::text::take_chars;

/// One parsed Markdown heading section (or non-empty preamble `S0`) spanning `[start_line..end_line)`.
/// For headings, `end_line` covers the entire nested subtree until the next heading with
/// `level <= self.level` (or EOF).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocSection {
    /// Stable short selector ID (`"S0"` for non-empty preamble, `"S1"`, `"S2"`, ... for headings).
    pub id: String,
    /// Markdown heading depth (`0` for preamble, `1..=6` for `#..######`).
    pub level: usize,
    /// Raw heading text without leading `#` markers (or `"Preamble"` for `S0`).
    pub heading: String,
    /// Raw heading line (e.g. `"## 2. SQLite 表结构"`), or empty for `S0`.
    pub raw_heading_line: String,
    /// 0-based inclusive start line in normalized LF text.
    pub start_line: usize,
    /// 0-based exclusive end line in normalized LF text (covers nested sub-sections).
    pub end_line: usize,
    /// Exact character count of this section's subtree text.
    pub char_count: usize,
}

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

/// Detect ATX Markdown heading (`# Title` .. `###### Title`), ignoring `#comment` without space.
fn parse_atx_heading(line: &str) -> Option<(usize, String)> {
    let trimmed = line.trim_start();
    let hashes = trimmed.chars().take_while(|&c| c == '#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let after = &trimmed[hashes..];
    if !after.is_empty() && !after.starts_with(' ') && !after.starts_with('\t') {
        return None;
    }
    let title = after
        .trim()
        .trim_end_matches('#')
        .trim()
        .to_string();
    if title.is_empty() {
        return None;
    }
    Some((hashes, title))
}

/// Detect fenced code block delimiters (` ``` ` or ` ~~~ `).
fn parse_fence_delimiter(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start();
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    Some((first, count))
}

fn is_closing_fence(line: &str, open_char: char, open_len: usize) -> bool {
    let trimmed = line.trim();
    if trimmed.len() < open_len {
        return false;
    }
    let count = trimmed.chars().take_while(|&c| c == open_char).count();
    count >= open_len && trimmed[count..].trim().is_empty()
}

/// Parse a Markdown document into fence-aware heading sections (`S1`, `S2`, ...) plus an
/// optional `S0` preamble when substantial non-heading text precedes the first heading.
pub fn parse_doc_sections(content: &str) -> Vec<DocSection> {
    let lines = normalize_lines(content.trim());
    if lines.is_empty() {
        return Vec::new();
    }

    let mut raw_headings: Vec<(usize, usize, String, String)> = Vec::new();
    let mut active_fence: Option<(char, usize)> = None;

    for (idx, line) in lines.iter().enumerate() {
        if let Some((fc, flen)) = active_fence {
            if is_closing_fence(line, fc, flen) {
                active_fence = None;
            }
            continue;
        }
        if let Some((fc, flen)) = parse_fence_delimiter(line) {
            active_fence = Some((fc, flen));
            continue;
        }
        if let Some((level, title)) = parse_atx_heading(line) {
            raw_headings.push((idx, level, title, line.trim().to_string()));
        }
    }

    if raw_headings.is_empty() {
        return Vec::new();
    }

    let mut sections: Vec<DocSection> = Vec::with_capacity(raw_headings.len() + 1);

    // Capture non-empty preamble before the first heading as `S0` so top summary blocks remain addressable.
    let first_heading_line = raw_headings[0].0;
    if first_heading_line > 0 {
        let preamble_text = lines[..first_heading_line].join("\n");
        let preamble_chars = preamble_text.trim().chars().count();
        if preamble_chars > 0 {
            sections.push(DocSection {
                id: "S0".to_string(),
                level: 0,
                heading: "Preamble / Overview".to_string(),
                raw_heading_line: String::new(),
                start_line: 0,
                end_line: first_heading_line,
                char_count: preamble_chars,
            });
        }
    }

    for (i, (start_line, level, heading, raw_heading_line)) in raw_headings.iter().enumerate() {
        let mut end_line = lines.len();
        for &(next_line, next_level, _, _) in &raw_headings[i + 1..] {
            if next_level <= *level {
                end_line = next_line;
                break;
            }
        }
        let body_text = lines[*start_line..end_line].join("\n");
        let char_count = body_text.trim().chars().count();
        sections.push(DocSection {
            id: format!("S{}", i + 1),
            level: *level,
            heading: heading.clone(),
            raw_heading_line: raw_heading_line.clone(),
            start_line: *start_line,
            end_line,
            char_count,
        });
    }

    sections
}

/// Count Markdown heading sections (excluding optional `S0` preamble) for compact TOC metadata.
pub fn count_doc_sections(content: &str) -> usize {
    parse_doc_sections(content)
        .iter()
        .filter(|s| s.level > 0)
        .count()
}

/// Render a compact outline tree showing each section's selector ID (`S1`, `S2`, ...),
/// line range, character count, and Markdown heading.
pub fn format_doc_outline_read(doc_kind_label: &str, doc: &DocRevision) -> String {
    let author_note = if doc.author_name.trim().is_empty() {
        String::new()
    } else {
        format!(" · by {}", doc.author_name.trim())
    };
    let total_chars = doc.content.trim().chars().count();
    let sections = parse_doc_sections(&doc.content);
    let header = format!(
        "=== {} #{} Outline (v{} · {} chars · {}{}) : {} ===",
        doc_kind_label,
        doc.doc_id,
        doc.version,
        total_chars,
        doc.category,
        author_note,
        doc.title
    );
    if sections.is_empty() {
        return format!(
            "{header}\n[No Markdown headings found ({total_chars} chars). Call again with `mode: \"full\"` to read the document directly.]"
        );
    }

    let min_heading_level = sections
        .iter()
        .filter(|s| s.level > 0)
        .map(|s| s.level)
        .min()
        .unwrap_or(1);

    let mut lines = Vec::with_capacity(sections.len() + 3);
    lines.push(header);
    lines.push(
        "[Pass `sections: [\"S1\", ...]` (or heading keywords like \"§3.1\" / title substring) to read only the chapters you need; parent sections include nested sub-sections.]"
            .to_string(),
    );
    for sec in &sections {
        let indent_depth = if sec.level == 0 {
            0
        } else {
            sec.level.saturating_sub(min_heading_level).min(4)
        };
        let indent = "  ".repeat(indent_depth);
        let title_display = if sec.raw_heading_line.is_empty() {
            sec.heading.as_str()
        } else {
            sec.raw_heading_line.as_str()
        };
        lines.push(format!(
            "{indent}- {} [L{}-L{} · {} chars] {}",
            sec.id,
            sec.start_line + 1,
            sec.end_line,
            sec.char_count,
            take_chars(title_display, 100)
        ));
    }
    lines.join("\n")
}

/// Normalize a user/model section-number selector such as `"§3.1"`, `"3.1."`, `"第2章"` -> `"3.1"` / `"2"`.
fn extract_numeric_section_token(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_start_matches(['§', '第', ' '])
        .trim_end_matches(['.', '、', ':', '：', '章', '节', ' ']);
    if trimmed.is_empty() {
        return None;
    }
    if trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || c == '.')
        && trimmed.chars().any(|c| c.is_ascii_digit())
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Check if a heading starts with section number `token` (e.g. `"3.1"` matches `"3.1 出处标"` or
/// `"§3.1: 出处标"`, while `"3"` matches `"3. 出处标"` without falsely matching `"3.1"` or `"30."`).
fn heading_matches_number_token(heading: &str, token: &str) -> bool {
    let h = heading
        .trim()
        .trim_start_matches(['§', '第', ' ']);
    let Some(rest) = h.strip_prefix(token) else {
        return false;
    };
    match rest.chars().next() {
        None => true,
        Some('.') => {
            // Allow trailing dot `"3. 标题"` or `"3."`, but reject `"3.1"` when caller asked `"3"`.
            let after_dot = &rest[1..];
            !after_dot
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
        }
        Some(c) => {
            c.is_whitespace() || matches!(c, '、' | ':' | '：' | ')' | '）' | '-' | '—' | '章' | '节')
        }
    }
}

/// Match requested selectors against `sections`, returning deduplicated non-overlapping section
/// indices (dropping child sections already covered by a matched parent) plus unmatched selectors.
pub fn select_doc_sections<'a>(
    sections: &[DocSection],
    selectors: &'a [String],
) -> (Vec<usize>, Vec<&'a str>) {
    let mut matched_set: HashSet<usize> = HashSet::new();
    let mut unmatched: Vec<&'a str> = Vec::new();

    for raw in selectors {
        let q = raw.trim();
        if q.is_empty() {
            continue;
        }
        let id_norm = q.trim_start_matches('#');

        // 1. Exact section ID match (`S1`, `s3`, `S0`)
        let id_hits: Vec<usize> = sections
            .iter()
            .enumerate()
            .filter(|(_, s)| s.id.eq_ignore_ascii_case(id_norm))
            .map(|(idx, _)| idx)
            .collect();
        if !id_hits.is_empty() {
            matched_set.extend(id_hits);
            continue;
        }

        // 2. Section number prefix match (`§3.1`, `3.1`, `§2`)
        if let Some(num_tok) = extract_numeric_section_token(q) {
            let num_hits: Vec<usize> = sections
                .iter()
                .enumerate()
                .filter(|(_, s)| s.level > 0 && heading_matches_number_token(&s.heading, &num_tok))
                .map(|(idx, _)| idx)
                .collect();
            if !num_hits.is_empty() {
                matched_set.extend(num_hits);
                continue;
            }
        }

        // 3. Case-insensitive heading substring match
        let q_low = q.to_ascii_lowercase();
        let sub_hits: Vec<usize> = sections
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                s.heading.to_ascii_lowercase().contains(&q_low)
                    || s.raw_heading_line.to_ascii_lowercase().contains(&q_low)
            })
            .map(|(idx, _)| idx)
            .collect();
        if !sub_hits.is_empty() {
            matched_set.extend(sub_hits);
            continue;
        }

        unmatched.push(q);
    }

    // Sort in natural document order and drop nested sub-sections already contained in a matched parent.
    let mut ordered: Vec<usize> = matched_set.into_iter().collect();
    ordered.sort_unstable();
    let mut deduped: Vec<usize> = Vec::with_capacity(ordered.len());
    for idx in ordered {
        let sec = &sections[idx];
        let covered_by_parent = deduped.iter().any(|&prev_idx| {
            let prev = &sections[prev_idx];
            prev.start_line <= sec.start_line && sec.end_line <= prev.end_line
        });
        if !covered_by_parent {
            deduped.push(idx);
        }
    }
    (deduped, unmatched)
}

/// Extract and format ONLY the requested section(s) of a document, preserving full subtree lines
/// and falling back to an actionable outline hint if no selector matched.
pub fn format_doc_sections_read(
    doc_kind_label: &str,
    doc: &DocRevision,
    selectors: &[String],
    max_chars: usize,
) -> String {
    let lines = normalize_lines(doc.content.trim());
    let sections = parse_doc_sections(&doc.content);
    let author_note = if doc.author_name.trim().is_empty() {
        String::new()
    } else {
        format!(" · by {}", doc.author_name.trim())
    };

    if sections.is_empty() {
        return format!(
            "=== {} #{} (v{} · {}{}) : {} ===\n[This document has no Markdown headings to filter by section. Returning full content.]\n{}",
            doc_kind_label,
            doc.doc_id,
            doc.version,
            doc.category,
            author_note,
            doc.title,
            take_chars(doc.content.trim(), max_chars)
        );
    }

    let (matched_indices, unmatched) = select_doc_sections(&sections, selectors);
    if matched_indices.is_empty() {
        let outline = format_doc_outline_read(doc_kind_label, doc);
        let miss_list = unmatched.join(", ");
        return format!(
            "[No sections matched ({miss_list}) in {} #{}. Available outline below:]\n{outline}",
            doc_kind_label, doc.doc_id
        );
    }

    let ids_joined = matched_indices
        .iter()
        .map(|&i| sections[i].id.as_str())
        .collect::<Vec<_>>()
        .join(", ");

    let mut out_parts: Vec<String> = Vec::new();
    out_parts.push(format!(
        "=== {} #{} Sections [{}] (v{} · {}{}) : {} ===",
        doc_kind_label,
        doc.doc_id,
        ids_joined,
        doc.version,
        doc.category,
        author_note,
        doc.title
    ));
    out_parts.push(
        "[Partial section read — does not mark the full document as read. Use `mode: \"outline\"` to see all headings or `mode: \"full\"` for the complete document.]"
            .to_string(),
    );
    if !unmatched.is_empty() {
        out_parts.push(format!(
            "[Note: unmatched section selector(s): {}]",
            unmatched.join(", ")
        ));
    }

    let mut remaining = max_chars;
    for idx in matched_indices {
        let sec = &sections[idx];
        let body = lines[sec.start_line..sec.end_line].join("\n");
        let trimmed = body.trim();
        if trimmed.is_empty() || remaining == 0 {
            continue;
        }
        let chunk = take_chars(trimmed, remaining);
        remaining = remaining.saturating_sub(chunk.chars().count());
        out_parts.push(format!(
            "--- {} (L{}-L{}) ---\n{}",
            sec.id,
            sec.start_line + 1,
            sec.end_line,
            chunk
        ));
    }
    out_parts.join("\n\n")
}

#[cfg(test)]
#[path = "doc_outline_tests.rs"]
mod tests;
