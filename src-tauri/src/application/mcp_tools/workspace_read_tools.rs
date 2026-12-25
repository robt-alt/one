use regex::RegexBuilder;
use serde_json::{json, Map, Value};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::infra::mcp::{
    McpToolAnnotations, McpToolSpec, McpTurnEffects, McpTurnScope, PlatformToolGroup,
};
use crate::shared::text::take_chars;

const DEFAULT_LIST_DEPTH: usize = 4;
const MAX_LIST_DEPTH: usize = 8;
const DEFAULT_LIST_LIMIT: usize = 200;
const MAX_LIST_LIMIT: usize = 500;
const MAX_LIST_VISITED: usize = 8_000;

const DEFAULT_SEARCH_LIMIT: usize = 80;
const MAX_SEARCH_LIMIT: usize = 200;
const MAX_SEARCH_FILES_SCANNED: usize = 4_000;
const MAX_SEARCH_FILE_BYTES: u64 = 1024 * 1024;
const BINARY_SNIFF_BYTES: usize = 4096;
const MAX_MATCH_LINE_CHARS: usize = 220;
const MAX_REGEX_BYTES: usize = 2 * 1024 * 1024;

const SKIPPED_DIR_NAMES: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    ".next",
    ".nuxt",
    ".venv",
    "venv",
    "__pycache__",
    ".cache",
    ".turbo",
    ".parcel-cache",
    ".idea",
    ".vscode",
    ".DS_Store",
];

/// Strictly read-only workspace exploration tools (`list_workspace_files`, `search_workspace_text`).
///
/// Serves as a universal, zero-enumeration fallback for any CLI/ACP provider running under
/// One's read-only boundary (such as `agy`, or future CLIs without built-in Glob/Grep tools):
/// all filesystem operations use pure read-only `std::fs` APIs strictly confined within
/// `scope.workspace_read_root` (no shell execution, no write capability, no symlink escape).
pub struct WorkspaceReadToolGroup;

impl WorkspaceReadToolGroup {
    pub fn new() -> Self {
        Self
    }

    fn resolve_root(scope: &McpTurnScope) -> Option<PathBuf> {
        let raw = scope.workspace_read_root.trim();
        if raw.is_empty() {
            return None;
        }
        let path = Path::new(raw);
        if !path.is_dir() {
            return None;
        }
        fs::canonicalize(path).ok().filter(|p| p.is_dir())
    }

    fn resolve_contained_target(
        root_canon: &Path,
        sub_path: Option<&str>,
    ) -> Result<PathBuf, String> {
        let raw = sub_path.map(str::trim).unwrap_or("");
        if raw.is_empty() || raw == "." {
            return Ok(root_canon.to_path_buf());
        }
        let candidate = {
            let p = Path::new(raw);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                root_canon.join(p)
            }
        };
        let target_canon = fs::canonicalize(&candidate)
            .map_err(|_| format!("Path `{raw}` does not exist inside the active workspace."))?;
        if !target_canon.starts_with(root_canon) {
            return Err(format!(
                "Access denied: `{raw}` resolves outside the scoped workspace root."
            ));
        }
        Ok(target_canon)
    }

    fn handle_list_workspace_files(
        args: &Map<String, Value>,
        scope: &McpTurnScope,
    ) -> Result<String, String> {
        let Some(root_canon) = Self::resolve_root(scope) else {
            return Err("Workspace read-only exploration is not enabled for this turn.".to_string());
        };
        let sub_path = args.get("path").and_then(|v| v.as_str());
        let start_path = Self::resolve_contained_target(&root_canon, sub_path)?;
        let max_depth = args
            .get("max_depth")
            .and_then(|v| v.as_u64())
            .map(|n| (n as usize).clamp(1, MAX_LIST_DEPTH))
            .unwrap_or(DEFAULT_LIST_DEPTH);
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|n| (n as usize).clamp(1, MAX_LIST_LIMIT))
            .unwrap_or(DEFAULT_LIST_LIMIT);
        let include_hidden = args
            .get("include_hidden")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let pattern = args
            .get("pattern")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");

        if start_path.is_file() {
            let rel = display_rel(&root_canon, &start_path);
            return Ok(
                serde_json::to_string_pretty(&json!({
                    "root": root_canon.to_string_lossy(),
                    "path": rel,
                    "entries": [rel],
                    "truncated": false,
                }))
                .unwrap_or_else(|_| "{}".into()),
            );
        }

        let mut entries: Vec<String> = Vec::new();
        let mut visited: usize = 0;
        let mut truncated = false;

        walk_list_dir(
            &root_canon,
            &start_path,
            1,
            max_depth,
            include_hidden,
            pattern,
            limit,
            &mut visited,
            &mut entries,
            &mut truncated,
        );

        let rel_start = display_rel(&root_canon, &start_path);
        Ok(serde_json::to_string_pretty(&json!({
            "root": root_canon.to_string_lossy(),
            "path": if rel_start.is_empty() { "." } else { rel_start.as_str() },
            "count": entries.len(),
            "truncated": truncated,
            "entries": entries,
        }))
        .unwrap_or_else(|_| "{}".into()))
    }

    fn handle_search_workspace_text(
        args: &Map<String, Value>,
        scope: &McpTurnScope,
    ) -> Result<String, String> {
        let Some(root_canon) = Self::resolve_root(scope) else {
            return Err("Workspace read-only exploration is not enabled for this turn.".to_string());
        };
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if query.is_empty() {
            return Err("Provide a non-empty `query` string.".to_string());
        }
        let sub_path = args.get("path").and_then(|v| v.as_str());
        let start_path = Self::resolve_contained_target(&root_canon, sub_path)?;
        let file_pattern = args
            .get("file_pattern")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        let is_regex = args
            .get("is_regex")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let case_sensitive = args
            .get("case_sensitive")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|n| (n as usize).clamp(1, MAX_SEARCH_LIMIT))
            .unwrap_or(DEFAULT_SEARCH_LIMIT);

        let matcher = if is_regex {
            let re = RegexBuilder::new(query)
                .case_insensitive(!case_sensitive)
                .size_limit(MAX_REGEX_BYTES)
                .build()
                .map_err(|e| format!("Invalid regex `{query}`: {e}"))?;
            SearchMatcher::Regex(re)
        } else if case_sensitive {
            SearchMatcher::LiteralSensitive(query.to_string())
        } else {
            SearchMatcher::LiteralInsensitive(query.to_lowercase())
        };

        let mut matches: Vec<String> = Vec::new();
        let mut files_scanned: usize = 0;
        let mut truncated = false;

        if start_path.is_file() {
            search_single_file(
                &root_canon,
                &start_path,
                &matcher,
                limit,
                &mut files_scanned,
                &mut matches,
                &mut truncated,
            );
        } else {
            walk_search_dir(
                &root_canon,
                &start_path,
                file_pattern,
                &matcher,
                limit,
                &mut files_scanned,
                &mut matches,
                &mut truncated,
            );
        }

        let rel_start = display_rel(&root_canon, &start_path);
        Ok(serde_json::to_string_pretty(&json!({
            "root": root_canon.to_string_lossy(),
            "path": if rel_start.is_empty() { "." } else { rel_start.as_str() },
            "query": query,
            "files_scanned": files_scanned,
            "match_count": matches.len(),
            "truncated": truncated,
            "matches": matches,
        }))
        .unwrap_or_else(|_| "{}".into()))
    }
}

impl Default for WorkspaceReadToolGroup {
    fn default() -> Self {
        Self::new()
    }
}

impl PlatformToolGroup for WorkspaceReadToolGroup {
    fn list_tools(&self, scope: &McpTurnScope) -> Vec<McpToolSpec> {
        if Self::resolve_root(scope).is_none() {
            return Vec::new();
        }
        vec![
            McpToolSpec {
                name: "list_workspace_files",
                description: "Read-only directory tree & file finder strictly scoped to the active project directory (automatically skips .git/node_modules/target/dist). Use this instead of shell ls/find whenever shell commands are disabled or unavailable.",
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Optional relative subdirectory under the workspace root (default: \".\")"
                        },
                        "max_depth": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 8,
                            "description": "Max directory recursion depth (default: 4)"
                        },
                        "pattern": {
                            "type": "string",
                            "description": "Optional case-insensitive filename/path filter supporting `*` and `?` wildcards (e.g. `*.rs`, `*.tsx`, `chat`)"
                        },
                        "include_hidden": {
                            "type": "boolean",
                            "description": "Include dotfiles/hidden entries (default: false; .git is always skipped unless explicitly targeted)"
                        },
                        "limit": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 500,
                            "description": "Max entries to return (default: 200)"
                        }
                    },
                    "additionalProperties": false
                }),
                annotations: McpToolAnnotations::READ_ONLY,
            },
            McpToolSpec {
                name: "search_workspace_text",
                description: "Read-only full-text or regex search across source/text files in the active project directory, returning `relative/path:line: snippet` hits. Use this instead of shell grep/rg whenever shell commands are disabled or unavailable.",
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "query": {
                            "type": "string",
                            "description": "Keyword or regex pattern to search for"
                        },
                        "path": {
                            "type": "string",
                            "description": "Optional relative subdirectory or single file under the workspace root (default: \".\")"
                        },
                        "file_pattern": {
                            "type": "string",
                            "description": "Optional file filter supporting `*` and `?` wildcards (e.g. `*.rs`, `*.tsx`, `src/features/*`)"
                        },
                        "is_regex": {
                            "type": "boolean",
                            "description": "Treat `query` as a regular expression (default: false = literal substring)"
                        },
                        "case_sensitive": {
                            "type": "boolean",
                            "description": "Match case sensitively (default: false)"
                        },
                        "limit": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 200,
                            "description": "Max matching lines to return (default: 80)"
                        }
                    },
                    "required": ["query"],
                    "additionalProperties": false
                }),
                annotations: McpToolAnnotations::READ_ONLY,
            },
        ]
    }

    fn call_tool(
        &self,
        tool_name: &str,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        _effects: &mut McpTurnEffects,
    ) -> Option<Result<String, String>> {
        if Self::resolve_root(scope).is_none() {
            return None;
        }
        match tool_name {
            "list_workspace_files" => Some(Self::handle_list_workspace_files(args, scope)),
            "search_workspace_text" => Some(Self::handle_search_workspace_text(args, scope)),
            _ => None,
        }
    }
}

enum SearchMatcher {
    LiteralSensitive(String),
    LiteralInsensitive(String),
    Regex(regex::Regex),
}

impl SearchMatcher {
    fn is_match(&self, line: &str) -> bool {
        match self {
            Self::LiteralSensitive(q) => line.contains(q.as_str()),
            Self::LiteralInsensitive(q_lc) => line.to_lowercase().contains(q_lc.as_str()),
            Self::Regex(re) => re.is_match(line),
        }
    }
}

fn display_rel(root_canon: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root_canon).unwrap_or(path);
    rel.to_string_lossy().replace('\\', "/")
}

fn should_skip_entry(name: &str, include_hidden: bool) -> bool {
    if SKIPPED_DIR_NAMES.contains(&name) {
        return true;
    }
    if !include_hidden && name.starts_with('.') {
        return true;
    }
    false
}

/// Case-insensitive matcher: if `pattern` contains `*` or `?`, performs wildcard matching against
/// either the basename or the full relative path; otherwise performs a case-insensitive substring check.
fn matches_filter(rel_path: &str, pattern: &str) -> bool {
    let pat = pattern.trim();
    if pat.is_empty() {
        return true;
    }
    let pat_lc = pat.to_lowercase();
    let rel_lc = rel_path.to_lowercase();
    if !pat_lc.contains('*') && !pat_lc.contains('?') {
        return rel_lc.contains(&pat_lc);
    }
    if wildcard_match(&pat_lc, &rel_lc) {
        return true;
    }
    if !pat_lc.contains('/') {
        let base = rel_lc.rsplit('/').next().unwrap_or(&rel_lc);
        return wildcard_match(&pat_lc, base);
    }
    false
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            pi += 1;
            star_t = ti;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[allow(clippy::too_many_arguments)]
fn walk_list_dir(
    root_canon: &Path,
    dir: &Path,
    depth: usize,
    max_depth: usize,
    include_hidden: bool,
    pattern: &str,
    limit: usize,
    visited: &mut usize,
    out: &mut Vec<String>,
    truncated: &mut bool,
) {
    if depth > max_depth || *truncated {
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<(String, PathBuf, bool)> = Vec::new();
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if should_skip_entry(&name, include_hidden) {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        // Skip symlinks to prevent traversal cycles or escaping `root_canon`.
        if ft.is_symlink() {
            continue;
        }
        children.push((name, entry.path(), ft.is_dir()));
    }
    // Directories first, then lexicographical order for clean, deterministic tree reading.
    children.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));

    for (_name, path, is_dir) in children {
        *visited += 1;
        if *visited > MAX_LIST_VISITED {
            *truncated = true;
            return;
        }
        let rel = display_rel(root_canon, &path);
        let include_entry = pattern.is_empty() || matches_filter(&rel, pattern);
        if include_entry {
            if out.len() >= limit {
                *truncated = true;
                return;
            }
            out.push(if is_dir { format!("{rel}/") } else { rel });
        }
        if is_dir && depth < max_depth {
            walk_list_dir(
                root_canon,
                &path,
                depth + 1,
                max_depth,
                include_hidden,
                pattern,
                limit,
                visited,
                out,
                truncated,
            );
            if *truncated {
                return;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_search_dir(
    root_canon: &Path,
    dir: &Path,
    file_pattern: &str,
    matcher: &SearchMatcher,
    limit: usize,
    files_scanned: &mut usize,
    matches: &mut Vec<String>,
    truncated: &mut bool,
) {
    if *truncated {
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<(String, PathBuf, bool)> = Vec::new();
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if should_skip_entry(&name, false) {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        children.push((name, entry.path(), ft.is_dir()));
    }
    children.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));

    for (_name, path, is_dir) in children {
        if *truncated {
            return;
        }
        if is_dir {
            walk_search_dir(
                root_canon,
                &path,
                file_pattern,
                matcher,
                limit,
                files_scanned,
                matches,
                truncated,
            );
        } else {
            let rel = display_rel(root_canon, &path);
            if !file_pattern.is_empty() && !matches_filter(&rel, file_pattern) {
                continue;
            }
            search_single_file(
                root_canon,
                &path,
                matcher,
                limit,
                files_scanned,
                matches,
                truncated,
            );
        }
    }
}

fn search_single_file(
    root_canon: &Path,
    path: &Path,
    matcher: &SearchMatcher,
    limit: usize,
    files_scanned: &mut usize,
    matches: &mut Vec<String>,
    truncated: &mut bool,
) {
    if *files_scanned >= MAX_SEARCH_FILES_SCANNED {
        *truncated = true;
        return;
    }
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_SEARCH_FILE_BYTES {
        return;
    }
    let Ok(mut file) = File::open(path) else {
        return;
    };
    let mut buf = Vec::with_capacity((meta.len() as usize).min(65_536));
    if file.read_to_end(&mut buf).is_err() {
        return;
    }
    let sniff_len = buf.len().min(BINARY_SNIFF_BYTES);
    if buf[..sniff_len].contains(&0) {
        return;
    }
    let text = String::from_utf8_lossy(&buf);
    *files_scanned += 1;

    let rel = display_rel(root_canon, path);
    for (idx, line) in text.lines().enumerate() {
        if matcher.is_match(line) {
            if matches.len() >= limit {
                *truncated = true;
                return;
            }
            let snippet = take_chars(line.trim(), MAX_MATCH_LINE_CHARS);
            matches.push(format!("{rel}:{}: {snippet}", idx + 1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn workspace_read_tools_list_search_skip_noise_and_block_escape() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src/features")).unwrap();
        fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join("package.json"), r#"{"name":"one-test"}"#).unwrap();
        fs::write(
            root.join("src/features/ChatView.tsx"),
            "export function ChatView() {\n  return <div>Hello One Workbench</div>;\n}\n",
        )
        .unwrap();
        fs::write(
            root.join("src/main.rs"),
            "fn main() {\n    println!(\"hello workbench\");\n}\n",
        )
        .unwrap();
        fs::write(root.join("node_modules/pkg/index.js"), "Hello One Workbench\n").unwrap();
        fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(root.join("src/binary.bin"), b"\x00\x01\x02Hello One Workbench\x00").unwrap();

        let group = WorkspaceReadToolGroup::new();
        let mut effects = McpTurnEffects::default();

        // 1. Disabled when workspace_read_root is empty
        let disabled_scope = McpTurnScope::default();
        assert!(group.list_tools(&disabled_scope).is_empty());
        assert!(group
            .call_tool("list_workspace_files", &Map::new(), &disabled_scope, &mut effects)
            .is_none());

        let scope = McpTurnScope {
            workspace_read_root: root.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let specs = group.list_tools(&scope);
        assert_eq!(specs.len(), 2);
        assert!(specs.iter().all(|s| s.annotations.read_only_hint && !s.annotations.destructive_hint));

        // 2. Lists files cleanly while skipping node_modules and .git
        let list_raw = group
            .call_tool("list_workspace_files", &Map::new(), &scope, &mut effects)
            .unwrap()
            .unwrap();
        let list_val: Value = serde_json::from_str(&list_raw).unwrap();
        let entries: Vec<&str> = list_val["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(entries.contains(&"package.json"));
        assert!(entries.contains(&"src/features/ChatView.tsx"));
        assert!(!entries.iter().any(|e| e.contains("node_modules") || e.contains(".git")));

        // 3. Pattern filter (*.rs)
        let mut pat_args = Map::new();
        pat_args.insert("pattern".into(), json!("*.rs"));
        let pat_raw = group
            .call_tool("list_workspace_files", &pat_args, &scope, &mut effects)
            .unwrap()
            .unwrap();
        let pat_val: Value = serde_json::from_str(&pat_raw).unwrap();
        assert_eq!(pat_val["entries"], json!(["src/main.rs"]));

        // 4. Text search skips node_modules and binary files, supports file_pattern & regex
        let mut search_args = Map::new();
        search_args.insert("query".into(), json!("Workbench"));
        let search_raw = group
            .call_tool("search_workspace_text", &search_args, &scope, &mut effects)
            .unwrap()
            .unwrap();
        let search_val: Value = serde_json::from_str(&search_raw).unwrap();
        let hits: Vec<&str> = search_val["matches"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().any(|h| h.starts_with("src/features/ChatView.tsx:2:")));
        assert!(hits.iter().any(|h| h.starts_with("src/main.rs:2:")));

        let mut regex_args = Map::new();
        regex_args.insert("query".into(), json!(r"fn\s+main\(\)"));
        regex_args.insert("is_regex".into(), json!(true));
        regex_args.insert("file_pattern".into(), json!("*.rs"));
        let regex_raw = group
            .call_tool("search_workspace_text", &regex_args, &scope, &mut effects)
            .unwrap()
            .unwrap();
        let regex_val: Value = serde_json::from_str(&regex_raw).unwrap();
        assert_eq!(regex_val["match_count"], json!(1));

        // 5. Blocks path traversal escaping workspace_read_root
        let mut escape_args = Map::new();
        escape_args.insert("path".into(), json!("../../"));
        let escape_err = group
            .call_tool("list_workspace_files", &escape_args, &scope, &mut effects)
            .unwrap()
            .unwrap_err();
        assert!(escape_err.contains("outside"));
    }
}
