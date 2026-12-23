use std::path::Path;

/// Strictly validate an external CLI session ID before touching local CLI state or spawning a
/// cleanup subcommand. Rejects empty strings, short tokens, path separators, wildcards, and spaces.
pub fn is_safe_session_id(session_id: &str) -> bool {
    let trimmed = session_id.trim();
    if trimmed.len() < 8 || trimmed.len() > 128 {
        return false;
    }
    trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Safely scan `root` up to `max_depth` (without following symlinks) and remove ONLY regular files
/// whose exact filename satisfies `matcher`. Never deletes directories.
pub fn remove_exact_session_files(
    root: &Path,
    max_depth: usize,
    matcher: impl Fn(&str) -> bool,
) -> usize {
    fn walk(
        dir: &Path,
        depth: usize,
        max_depth: usize,
        matcher: &dyn Fn(&str) -> bool,
        removed: &mut usize,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_file() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if matcher(&name) && std::fs::remove_file(&path).is_ok() {
                    *removed += 1;
                }
            } else if meta.is_dir() && depth < max_depth {
                walk(&path, depth + 1, max_depth, matcher, removed);
            }
        }
    }

    if !root.is_dir() {
        return 0;
    }
    let mut removed = 0usize;
    walk(root, 0, max_depth, &matcher, &mut removed);
    removed
}
