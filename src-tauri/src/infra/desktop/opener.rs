use base64::Engine as _;
use serde::Serialize;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::shared::error::{AppError, AppResult};

const MAX_LOCAL_PREVIEW_BYTES: usize = 512 * 1024;
const MAX_LOCAL_IMAGE_PREVIEW_BYTES: u64 = 10 * 1024 * 1024;
const MAX_LOCAL_DIR_ENTRIES: usize = 200;

/// One child entry returned when previewing a local directory link in the left dock.
#[derive(Debug, Clone, Serialize)]
pub struct LocalDirEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
}

/// Safe read-only preview payload for rendering a clicked local file/folder inside One's left dock.
#[derive(Debug, Clone, Serialize)]
pub struct LocalFilePreview {
    pub kind: String,
    pub resolved_path: String,
    pub parent_dir: String,
    pub file_name: String,
    pub extension: String,
    pub size_bytes: u64,
    pub truncated: bool,
    pub text_content: String,
    pub line_start: Option<u32>,
    pub line_end: Option<u32>,
    pub entries: Vec<LocalDirEntry>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub image_data_url: String,
}

/// Resolved target produced from a Markdown hyperlink (`http(s)` URL or local file path).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedLinkTarget {
    ExternalUrl(String),
    LocalPath { path: PathBuf, reveal_only: bool },
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn strip_trailing_line_col(raw: &str) -> Option<&str> {
    // Strip `:line` or `:line:col` suffixes commonly appended by coding CLIs (Codex / Claude).
    let (prefix, last) = raw.rsplit_once(':')?;
    if last.is_empty() || !last.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if let Some((prefix2, prev)) = prefix.rsplit_once(':') {
        if !prev.is_empty() && prev.chars().all(|c| c.is_ascii_digit()) && !prefix2.is_empty() {
            return Some(prefix2);
        }
    }
    if prefix.is_empty() {
        None
    } else {
        Some(prefix)
    }
}

fn has_windows_drive_prefix(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

fn is_line_col_suffix(after_colon: &str) -> bool {
    let head = after_colon
        .split(['#', '?'])
        .next()
        .unwrap_or(after_colon)
        .trim();
    if head.is_empty() {
        return false;
    }
    if let Some((line, col)) = head.split_once(':') {
        !line.is_empty()
            && !col.is_empty()
            && line.chars().all(|c| c.is_ascii_digit())
            && col.chars().all(|c| c.is_ascii_digit())
    } else {
        head.chars().all(|c| c.is_ascii_digit())
    }
}

fn extract_uri_scheme(s: &str) -> Option<&str> {
    if has_windows_drive_prefix(s) {
        return None;
    }
    let colon = s.find(':')?;
    let candidate = &s[..colon];
    let rest = &s[colon + 1..];
    if candidate.is_empty() {
        return None;
    }
    // Treat root-level `file.ext:line(:col)` (e.g. `README.md:12`, `pyproject.toml:39:4`)
    // as a local file link with a line suffix rather than a URI scheme.
    if candidate.contains('.') && is_line_col_suffix(rest) {
        return None;
    }
    let mut chars = candidate.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        Some(candidate)
    } else {
        None
    }
}

/// Strip Windows `\\?\` / `\\?\UNC\` verbatim prefixes returned by `std::fs::canonicalize`
/// so paths stay compatible with `cmd /C start`, `explorer /select,`, and WebView asset URLs.
pub fn normalize_display_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc_rest) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc_rest}"));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

fn should_reveal_only(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "app"
            | "command"
            | "tool"
            | "dmg"
            | "pkg"
            | "exe"
            | "bat"
            | "cmd"
            | "msi"
            | "ps1"
            | "vbs"
            | "scr"
    )
}

/// Resolve a Markdown hyperlink into either a safe external URL or an existing local filesystem path.
pub fn resolve_link_target(href: &str, base_cwd: Option<&str>) -> AppResult<ResolvedLinkTarget> {
    let trimmed = href.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| matches!(c, '\0' | '\r' | '\n')) {
        return Err(AppError::with_detail("link.unsupported_scheme", "invalid href"));
    }

    if let Some(scheme) = extract_uri_scheme(trimmed) {
        let lower_scheme = scheme.to_ascii_lowercase();
        if matches!(lower_scheme.as_str(), "http" | "https" | "mailto") {
            return Ok(ResolvedLinkTarget::ExternalUrl(trimmed.to_string()));
        }
        if lower_scheme != "file" {
            return Err(AppError::with_detail("link.unsupported_scheme", scheme));
        }
    }

    // Strip #fragment (e.g. #L12-L30) and ?query before resolving local paths.
    let without_frag = trimmed.split('#').next().unwrap_or(trimmed);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);

    let raw_path_part = if without_query.to_ascii_lowercase().starts_with("file://") {
        let rest = &without_query[7..];
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        // On Windows, `file:///C:/foo` has a leading slash before drive letter.
        if rest.len() >= 4
            && rest.starts_with('/')
            && has_windows_drive_prefix(&rest[1..])
        {
            &rest[1..]
        } else {
            rest
        }
    } else {
        without_query
    };

    let decoded = percent_decode_utf8(raw_path_part.trim());
    if decoded.is_empty() {
        return Err(AppError::with_detail("link.path_not_found", trimmed));
    }

    let expand_and_join = |candidate: &str| -> PathBuf {
        if let Some(rest) = candidate.strip_prefix("~/") {
            if let Some(home) = dirs::home_dir() {
                return home.join(rest);
            }
        }
        let pb = PathBuf::from(candidate);
        if pb.is_absolute() || has_windows_drive_prefix(candidate) {
            pb
        } else if let Some(base) = base_cwd.map(str::trim).filter(|b| !b.is_empty()) {
            Path::new(base).join(pb)
        } else {
            pb
        }
    };

    let primary = expand_and_join(&decoded);
    if primary.exists() {
        return Ok(ResolvedLinkTarget::LocalPath {
            reveal_only: should_reveal_only(&primary),
            path: primary,
        });
    }

    if let Some(stripped) = strip_trailing_line_col(&decoded) {
        let fallback = expand_and_join(stripped);
        if fallback.exists() {
            return Ok(ResolvedLinkTarget::LocalPath {
                reveal_only: should_reveal_only(&fallback),
                path: fallback,
            });
        }
    }

    Err(AppError::with_detail(
        "link.path_not_found",
        primary.display().to_string(),
    ))
}

fn open_url_in_os(url: &str) -> AppResult<()> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(url)
            .spawn()
            .map_err(|e| AppError::internal(format!("Failed to open URL: {e}")))?;
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        // Invoke ShellExecute via rundll32 directly rather than `cmd.exe /C start`,
        // avoiding shell metacharacter truncation/injection on URLs containing `&`, `|`, `%`.
        let mut cmd = Command::new("rundll32.exe");
        cmd.arg("url.dll,FileProtocolHandler").arg(url);
        cmd.creation_flags(0x08000000);
        cmd.spawn()
            .map_err(|e| AppError::internal(format!("Failed to open URL: {e}")))?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(url)
            .spawn()
            .map_err(|e| AppError::internal(format!("Failed to open URL: {e}")))?;
        Ok(())
    }
}

/// Safely open a clicked Markdown link (web URL in default browser, local file in OS app / Finder).
pub fn open_markdown_link(
    href: &str,
    base_cwd: Option<&str>,
    app_target: Option<&str>,
) -> AppResult<()> {
    match resolve_link_target(href, base_cwd)? {
        ResolvedLinkTarget::ExternalUrl(url) => open_url_in_os(&url),
        ResolvedLinkTarget::LocalPath { path, reveal_only } => {
            let requested = app_target.unwrap_or("default").trim();
            let effective = if reveal_only {
                "reveal"
            } else if requested.is_empty() {
                "default"
            } else {
                requested
            };
            open_path_externally(&path, effective)
        }
    }
}

fn parse_line_range(href: &str) -> (Option<u32>, Option<u32>) {
    // Support GitHub-style `#L12` / `#L12-L30` fragments and CLI `:line(:col)` suffixes.
    if let Some((_, frag)) = href.split_once('#') {
        let trimmed = frag.trim();
        if let Some(rest) = trimmed.strip_prefix('L').or_else(|| trimmed.strip_prefix('l')) {
            if let Some((a, b)) = rest.split_once('-') {
                let start = a.trim().parse::<u32>().ok();
                let b_clean = b.trim().strip_prefix('L').or_else(|| b.trim().strip_prefix('l')).unwrap_or(b.trim());
                let end = b_clean.parse::<u32>().ok().or(start);
                if start.is_some() {
                    return (start, end);
                }
            } else if let Ok(n) = rest.trim().parse::<u32>() {
                return (Some(n), Some(n));
            }
        }
    }
    let without_frag = href.split('#').next().unwrap_or(href);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);
    if let Some((prefix, last)) = without_query.rsplit_once(':') {
        if !last.is_empty() && last.chars().all(|c| c.is_ascii_digit()) {
            if let Some((_, prev)) = prefix.rsplit_once(':') {
                if !prev.is_empty() && prev.chars().all(|c| c.is_ascii_digit()) {
                    if let Ok(line) = prev.parse::<u32>() {
                        return (Some(line), Some(line));
                    }
                }
            }
            if let Ok(line) = last.parse::<u32>() {
                return (Some(line), Some(line));
            }
        }
    }
    (None, None)
}

fn classify_local_file_kind(path: &Path) -> (&'static str, String) {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let base = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let kind = match ext.as_str() {
        "md" | "mdx" | "markdown" => "markdown",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" | "avif" => "image",
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "java" | "kt"
        | "swift" | "c" | "cc" | "cpp" | "h" | "hpp" | "cs" | "rb" | "php" | "lua" | "sql"
        | "sh" | "bash" | "zsh" | "fish" | "ps1" | "html" | "htm" | "css" | "scss" | "less"
        | "xml" | "json" | "jsonc" | "yaml" | "yml" | "toml" | "ini" | "cfg" | "conf"
        | "env" | "dockerfile" | "makefile" | "gradle" | "proto" | "graphql" | "vue"
        | "svelte" | "dart" | "zig" | "ex" | "exs" | "r" | "scala" => "code",
        "txt" | "log" | "csv" | "tsv" | "gitignore" | "gitattributes" | "editorconfig"
        | "license" | "lock" => "text",
        _ => {
            if matches!(
                base.as_str(),
                "dockerfile"
                    | "makefile"
                    | "cargo.lock"
                    | "license"
                    | "readme"
                    | "cmakelists.txt"
                    | "justfile"
                    | ".gitignore"
                    | ".env"
            ) {
                "code"
            } else {
                "unknown"
            }
        }
    };
    (kind, ext)
}

/// Read a clicked local file or directory link for safe in-app left-dock preview.
pub fn read_local_file_preview(href: &str, base_cwd: Option<&str>) -> AppResult<LocalFilePreview> {
    let (line_start, line_end) = parse_line_range(href);
    match resolve_link_target(href, base_cwd)? {
        ResolvedLinkTarget::ExternalUrl(url) => Ok(LocalFilePreview {
            kind: "external_url".to_string(),
            resolved_path: url,
            parent_dir: String::new(),
            file_name: String::new(),
            extension: String::new(),
            size_bytes: 0,
            truncated: false,
            text_content: String::new(),
            line_start: None,
            line_end: None,
            entries: Vec::new(),
            image_data_url: String::new(),
        }),
        ResolvedLinkTarget::LocalPath { path, .. } => {
            let canonical = normalize_display_path(&std::fs::canonicalize(&path).unwrap_or(path));
            let file_name = canonical
                .file_name()
                .and_then(|n| n.to_str())
                .map(String::from)
                .unwrap_or_else(|| canonical.display().to_string());
            let parent_dir = canonical
                .parent()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            let resolved_str = canonical.display().to_string();

            if canonical.is_dir() {
                let mut entries: Vec<LocalDirEntry> = Vec::new();
                if let Ok(rd) = std::fs::read_dir(&canonical) {
                    for entry in rd.flatten() {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        let ep = entry.path();
                        let meta = entry.metadata().ok();
                        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                        let size_bytes = if is_dir {
                            0
                        } else {
                            meta.as_ref().map(|m| m.len()).unwrap_or(0)
                        };
                        entries.push(LocalDirEntry {
                            name,
                            path: ep.display().to_string(),
                            is_dir,
                            size_bytes,
                        });
                    }
                }
                entries.sort_by(|a, b| {
                    b.is_dir
                        .cmp(&a.is_dir)
                        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                });
                let truncated = entries.len() > MAX_LOCAL_DIR_ENTRIES;
                entries.truncate(MAX_LOCAL_DIR_ENTRIES);
                return Ok(LocalFilePreview {
                    kind: "directory".to_string(),
                    resolved_path: resolved_str.clone(),
                    parent_dir: resolved_str,
                    file_name,
                    extension: String::new(),
                    size_bytes: 0,
                    truncated,
                    text_content: String::new(),
                    line_start: None,
                    line_end: None,
                    entries,
                    image_data_url: String::new(),
                });
            }

            let meta = std::fs::metadata(&canonical)
                .map_err(|e| AppError::internal(format!("Failed to stat file: {e}")))?;
            let size_bytes = meta.len();
            let (classified, ext) = classify_local_file_kind(&canonical);

            if classified == "image" {
                let image_data_url = if size_bytes <= MAX_LOCAL_IMAGE_PREVIEW_BYTES {
                    std::fs::read(&canonical)
                        .ok()
                        .map(|bytes| {
                            let mime = mime_guess::from_path(&canonical)
                                .first_or_octet_stream()
                                .essence_str()
                                .to_string();
                            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                            format!("data:{mime};base64,{b64}")
                        })
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                return Ok(LocalFilePreview {
                    kind: "image".to_string(),
                    resolved_path: resolved_str,
                    parent_dir,
                    file_name,
                    extension: ext,
                    size_bytes,
                    truncated: false,
                    text_content: String::new(),
                    line_start: None,
                    line_end: None,
                    entries: Vec::new(),
                    image_data_url,
                });
            }

            // Read bounded bytes to inspect UTF-8 / binary safely even for unknown extensions.
            let mut file = std::fs::File::open(&canonical)
                .map_err(|e| AppError::internal(format!("Failed to open file: {e}")))?;
            let mut buf = Vec::with_capacity((size_bytes as usize).min(MAX_LOCAL_PREVIEW_BYTES + 1));
            file.by_ref()
                .take((MAX_LOCAL_PREVIEW_BYTES + 1) as u64)
                .read_to_end(&mut buf)
                .map_err(|e| AppError::internal(format!("Failed to read file: {e}")))?;

            let truncated = buf.len() > MAX_LOCAL_PREVIEW_BYTES;
            if truncated {
                buf.truncate(MAX_LOCAL_PREVIEW_BYTES);
            }

            let sample_len = buf.len().min(4096);
            let looks_binary = buf[..sample_len].contains(&0u8);
            if looks_binary && classified == "unknown" {
                return Ok(LocalFilePreview {
                    kind: "binary".to_string(),
                    resolved_path: resolved_str,
                    parent_dir,
                    file_name,
                    extension: ext,
                    size_bytes,
                    truncated: false,
                    text_content: String::new(),
                    line_start: None,
                    line_end: None,
                    entries: Vec::new(),
                    image_data_url: String::new(),
                });
            }

            let final_kind = if looks_binary {
                "binary"
            } else if classified == "unknown" {
                "text"
            } else {
                classified
            };
            let text_content = if final_kind == "binary" {
                String::new()
            } else {
                String::from_utf8_lossy(&buf).into_owned()
            };

            Ok(LocalFilePreview {
                kind: final_kind.to_string(),
                resolved_path: resolved_str,
                parent_dir,
                file_name,
                extension: ext,
                size_bytes,
                truncated,
                text_content,
                line_start,
                line_end,
                entries: Vec::new(),
                image_data_url: String::new(),
            })
        }
    }
}

/// Open a file or folder in the OS native file manager / default application,
/// or optionally in a requested external IDE (`cursor`, `code`, `zed`, `terminal`, `default`).
pub fn open_path_externally(path: &Path, app_target: &str) -> AppResult<()> {
    let normalized = normalize_display_path(path);
    let path = normalized.as_path();
    if !path.exists() {
        return Err(AppError::with_detail(
            "work.path_missing",
            format!("Path does not exist: {}", path.display()),
        ));
    }
    let target = app_target.trim().to_ascii_lowercase();

    #[cfg(target_os = "macos")]
    {
        let status = match target.as_str() {
            "cursor" => Command::new("open").args(["-a", "Cursor"]).arg(path).status(),
            "vscode" | "code" => Command::new("open")
                .args(["-a", "Visual Studio Code"])
                .arg(path)
                .status(),
            "zed" => Command::new("open").args(["-a", "Zed"]).arg(path).status(),
            "terminal" => Command::new("open").args(["-a", "Terminal"]).arg(path).status(),
            "reveal" => Command::new("open").arg("-R").arg(path).status(),
            _ => Command::new("open").arg(path).status(),
        }
        .map_err(|e| AppError::internal(format!("Failed to open path: {e}")))?;

        if !status.success() {
            return Err(AppError::with_detail(
                "work.open_external_failed",
                format!("Could not open {} with '{}'", path.display(), app_target),
            ));
        }
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        use crate::infra::providers::cli_locator::{is_windows_cmd_shim, resolve_cli};
        use std::os::windows::process::CommandExt;

        let spawn_windows_cli = |cli_name: &str, target_path: &Path| -> AppResult<()> {
            let exe = resolve_cli(cli_name).ok_or_else(|| {
                AppError::with_detail(
                    "work.open_external_failed",
                    format!("CLI '{cli_name}' not found on PATH"),
                )
            })?;
            let mut c = if is_windows_cmd_shim(&exe) {
                // Delayed expansion (`/V:ON`) passes paths verbatim without cmd metacharacter parsing.
                let mut sh = Command::new("cmd.exe");
                sh.args(["/D", "/V:ON", "/C", "\"!ONE_OPEN_EXE!\" \"!ONE_OPEN_TARGET!\""])
                    .env("ONE_OPEN_EXE", &exe)
                    .env("ONE_OPEN_TARGET", target_path);
                sh
            } else {
                let mut direct = Command::new(&exe);
                direct.arg(target_path);
                direct
            };
            c.creation_flags(0x08000000);
            c.spawn()
                .map_err(|e| AppError::internal(format!("Failed to open path: {e}")))?;
            Ok(())
        };

        match target.as_str() {
            "cursor" => return spawn_windows_cli("cursor", path),
            "vscode" | "code" => return spawn_windows_cli("code", path),
            "zed" => return spawn_windows_cli("zed", path),
            "terminal" => {
                let dir = if path.is_dir() {
                    path
                } else {
                    path.parent().unwrap_or(path)
                };
                let mut c = Command::new("powershell.exe");
                c.args(["-NoExit", "-Command", "Set-Location -LiteralPath $env:ONE_OPEN_TARGET"])
                    .env("ONE_OPEN_TARGET", dir);
                c.spawn()
                    .map_err(|e| AppError::internal(format!("Failed to open terminal: {e}")))?;
                return Ok(());
            }
            "reveal" => {
                let mut c = Command::new("explorer.exe");
                c.arg(format!("/select,{}", path.display()));
                c.creation_flags(0x08000000);
                c.spawn()
                    .map_err(|e| AppError::internal(format!("Failed to reveal path: {e}")))?;
                return Ok(());
            }
            _ => {
                let mut c = Command::new("rundll32.exe");
                c.arg("url.dll,FileProtocolHandler").arg(path);
                c.creation_flags(0x08000000);
                c.spawn()
                    .map_err(|e| AppError::internal(format!("Failed to open path: {e}")))?;
                return Ok(());
            }
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut cmd = match target.as_str() {
            "cursor" => {
                let mut c = Command::new("cursor");
                c.arg(path);
                c
            }
            "vscode" | "code" => {
                let mut c = Command::new("code");
                c.arg(path);
                c
            }
            _ => {
                let mut c = Command::new("xdg-open");
                c.arg(path);
                c
            }
        };
        cmd.spawn()
            .map_err(|e| AppError::internal(format!("Failed to open path: {e}")))?;
        return Ok(());
    }
}

#[cfg(test)]
#[path = "opener_tests.rs"]
mod tests;
