use bytes::Bytes;
use http::StatusCode;
use std::path::{Component, Path, PathBuf};

pub struct StaticFileResponse {
    pub status: StatusCode,
    pub content_type: String,
    pub cache_control: String,
    pub body: Bytes,
}

/// Auto-locate the built frontend PWA `dist/` directory for single-port tunnel hosting (`t3code`-style).
pub fn resolve_dist_dir(explicit: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        if dir.join("index.html").is_file() {
            return Some(dir.canonicalize().unwrap_or(dir));
        }
    }
    if let Ok(env_dir) = std::env::var("ONE_DIST_DIR") {
        let p = PathBuf::from(env_dir.trim());
        if p.join("index.html").is_file() {
            return Some(p.canonicalize().unwrap_or(p));
        }
    }

    let mut candidates = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("dist"));
        if let Some(parent) = cwd.parent() {
            candidates.push(parent.join("dist"));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("dist"));
            if let Some(p1) = dir.parent() {
                candidates.push(p1.join("dist"));
                if let Some(p2) = p1.parent() {
                    candidates.push(p2.join("dist"));
                    if let Some(p3) = p2.parent() {
                        candidates.push(p3.join("dist"));
                    }
                }
            }
        }
    }
    candidates
        .into_iter()
        .find(|p| p.join("index.html").is_file())
        .map(|p| p.canonicalize().unwrap_or(p))
}

/// Serve a single file safely from `uploads_dir` under `/api/uploads/:filename` with strict
/// symlink rejection and `private, no-store` caching.
pub async fn serve_upload_file_strict(uploads_dir: &Path, raw_name: &str) -> StaticFileResponse {
    let trimmed = raw_name.trim_start_matches('/');
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return simple_text(StatusCode::BAD_REQUEST, "Invalid upload path");
    }

    let Ok(root) = uploads_dir.canonicalize() else {
        return simple_text(StatusCode::NOT_FOUND, "Upload not found");
    };
    let candidate = root.join(trimmed);
    let Ok(sym_meta) = tokio::fs::symlink_metadata(&candidate).await else {
        return simple_text(StatusCode::NOT_FOUND, "Upload not found");
    };
    // Reject symlinks explicitly so a symlink inside uploads_dir can never escape managed storage.
    if sym_meta.file_type().is_symlink() || !sym_meta.file_type().is_file() {
        return simple_text(StatusCode::FORBIDDEN, "Access denied");
    }
    let Ok(canonical) = candidate.canonicalize() else {
        return simple_text(StatusCode::NOT_FOUND, "Upload not found");
    };
    if !canonical.starts_with(&root) || !canonical.is_file() {
        return simple_text(StatusCode::FORBIDDEN, "Access denied");
    }

    serve_file_bytes(&canonical, "private, no-store").await
}

/// Serve a single file safely from `uploads_dir` under `/api/uploads/:filename`.
pub async fn serve_upload_file(uploads_dir: &Path, raw_name: &str) -> StaticFileResponse {
    serve_upload_file_strict(uploads_dir, raw_name).await
}

/// Serve built SPA static assets from `dist_dir`, falling back to `index.html` for client routes.
pub async fn serve_spa_asset(dist_dir: Option<&Path>, req_path: &str) -> StaticFileResponse {
    let Some(root) = dist_dir else {
        return simple_text(
            StatusCode::OK,
            "One Remote Gateway is running. Build frontend (`npm run build`) to host the mobile PWA directly on this port, or open the Vite dev server.",
        );
    };

    let rel = req_path.trim_start_matches('/');
    let mut safe_rel = PathBuf::new();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(part) => safe_rel.push(part),
            Component::CurDir => {}
            _ => return simple_text(StatusCode::BAD_REQUEST, "Invalid path"),
        }
    }

    let target = if safe_rel.as_os_str().is_empty() {
        root.join("index.html")
    } else {
        let candidate = root.join(&safe_rel);
        if candidate.is_file() {
            candidate
        } else if safe_rel.extension().is_some() {
            return simple_text(StatusCode::NOT_FOUND, "Asset not found");
        } else {
            root.join("index.html")
        }
    };

    let Ok(canonical) = target.canonicalize() else {
        return simple_text(StatusCode::NOT_FOUND, "Not found");
    };
    if !canonical.starts_with(root) || !canonical.is_file() {
        return simple_text(StatusCode::FORBIDDEN, "Forbidden");
    }

    let cache = if req_path.starts_with("/assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    serve_file_bytes(&canonical, cache).await
}

async fn serve_file_bytes(path: &Path, cache_control: &str) -> StaticFileResponse {
    match tokio::fs::read(path).await {
        Ok(bytes) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            StaticFileResponse {
                status: StatusCode::OK,
                content_type: mime.as_ref().to_string(),
                cache_control: cache_control.to_string(),
                body: Bytes::from(bytes),
            }
        }
        Err(_) => simple_text(StatusCode::NOT_FOUND, "File unreadable"),
    }
}

fn simple_text(status: StatusCode, msg: &str) -> StaticFileResponse {
    StaticFileResponse {
        status,
        content_type: "text/plain; charset=utf-8".to_string(),
        cache_control: "no-cache".to_string(),
        body: Bytes::from(msg.to_string()),
    }
}
