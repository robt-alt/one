use regex::Regex;
use std::sync::LazyLock;

static CODE_FENCE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)```.*?```").unwrap());
static INLINE_CODE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`[^`\n]+`").unwrap());
static WS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

/// Remove fenced and inline code so directive/mention parsers never match code examples.
pub fn strip_code(text: &str) -> String {
    let no_fences = CODE_FENCE_RE.replace_all(text, "");
    INLINE_CODE_RE.replace_all(&no_fences, "").into_owned()
}

/// Collapse fenced code blocks to a short marker, fold whitespace, and truncate by Unicode char count.
pub fn clean_short(text: &str, max_chars: usize, code_marker: &str) -> String {
    let no_code = CODE_FENCE_RE.replace_all(text, code_marker);
    let collapsed = WS_RE.replace_all(&no_code, " ");
    let trimmed = collapsed.trim();
    truncate_chars(trimmed, max_chars)
}

/// Condense a message to head + tail conversational gist (no code blobs).
pub fn compact_gist(text: &str, head_chars: usize, tail_chars: usize) -> String {
    let no_code = CODE_FENCE_RE.replace_all(text, " [代码块] ");
    let collapsed = WS_RE.replace_all(&no_code, " ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let total = trimmed.chars().count();
    if total <= head_chars + tail_chars + 10 {
        return trimmed.to_string();
    }
    let head: String = trimmed.chars().take(head_chars).collect();
    let tail: String = trimmed
        .chars()
        .skip(total.saturating_sub(tail_chars))
        .collect();
    format!("{} … {}", head.trim_end(), tail.trim_start())
}

/// Safely truncate a UTF-8 string to `max_chars` characters, appending `…` when truncated.
pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let prefix: String = text.chars().take(max_chars).collect();
    format!("{}…", prefix.trim_end())
}

/// Take up to `max_chars` characters without appending an ellipsis.
pub fn take_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// Take the last `max_chars` characters of a string safely on char boundaries.
pub fn take_tail_chars(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    text.chars().skip(total - max_chars).collect()
}
