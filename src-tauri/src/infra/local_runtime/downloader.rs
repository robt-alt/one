use futures_util::StreamExt;
use reqwest::header::{RANGE, USER_AGENT};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;

use crate::domain::local_runtime::RuntimeVariant;
use crate::shared::error::{AppError, AppResult};

const HTTP_USER_AGENT: &str = "One-Desktop/0.1.0";

pub struct ProgressSample {
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub speed_bytes_per_sec: u64,
}

fn build_http_client() -> AppResult<reqwest::Client> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .user_agent(HTTP_USER_AGENT)
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .map_err(|e| AppError::internal(format!("Failed to initialize HTTP client: {e}")))
}

/// Download a file with HTTP Range resume and automatic mirror failover.
pub async fn download_with_mirrors<F>(
    urls: &[String],
    dest_path: &Path,
    expected_total: u64,
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> AppResult<PathBuf>
where
    F: FnMut(ProgressSample),
{
    if let Some(parent) = dest_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let client = build_http_client()?;
    let part_path = dest_path.with_extension(format!(
        "{}.part",
        dest_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("bin")
    ));

    let mut last_err = String::from("No download mirrors configured");

    for url in urls {
        if cancel.load(Ordering::Relaxed) {
            return Err(AppError::invalid("runtime.download_cancelled"));
        }

        let existing_len = std::fs::metadata(&part_path)
            .ok()
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .unwrap_or(0);

        let mut req = client.get(url).header(USER_AGENT, HTTP_USER_AGENT);
        if existing_len > 0 {
            req = req.header(RANGE, format!("bytes={existing_len}-"));
        }

        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("{url}: {e}");
                continue;
            }
        };

        let status = resp.status();
        // If server rejected Range (416), wipe partial file and retry cleanly on next or same mirror.
        if status.as_u16() == 416 {
            let _ = std::fs::remove_file(&part_path);
            let retry_resp = match client.get(url).header(USER_AGENT, HTTP_USER_AGENT).send().await {
                Ok(r) if r.status().is_success() => r,
                Ok(r) => {
                    last_err = format!("{url}: HTTP {}", r.status());
                    continue;
                }
                Err(e) => {
                    last_err = format!("{url}: {e}");
                    continue;
                }
            };
            match stream_response_to_part(
                retry_resp,
                &part_path,
                0,
                expected_total,
                cancel.clone(),
                &mut on_progress,
            )
            .await
            {
                Ok(()) => {
                    std::fs::rename(&part_path, dest_path)?;
                    return Ok(dest_path.to_path_buf());
                }
                Err(e) => {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(AppError::invalid("runtime.download_cancelled"));
                    }
                    last_err = e.to_string();
                    continue;
                }
            }
        }

        if !status.is_success() {
            last_err = format!("{url}: HTTP {status}");
            continue;
        }

        let resume_offset = if status.as_u16() == 206 { existing_len } else { 0 };
        match stream_response_to_part(
            resp,
            &part_path,
            resume_offset,
            expected_total,
            cancel.clone(),
            &mut on_progress,
        )
        .await
        {
            Ok(()) => {
                std::fs::rename(&part_path, dest_path)?;
                return Ok(dest_path.to_path_buf());
            }
            Err(e) => {
                if cancel.load(Ordering::Relaxed) {
                    return Err(AppError::invalid("runtime.download_cancelled"));
                }
                last_err = e.to_string();
            }
        }
    }

    Err(AppError::internal(format!(
        "All download mirrors failed: {last_err}"
    )))
}

async fn stream_response_to_part<F>(
    resp: reqwest::Response,
    part_path: &Path,
    resume_offset: u64,
    expected_total: u64,
    cancel: Arc<AtomicBool>,
    on_progress: &mut F,
) -> AppResult<()>
where
    F: FnMut(ProgressSample),
{
    let content_len = resp.content_length().unwrap_or(0);
    let total_bytes = if content_len > 0 {
        resume_offset + content_len
    } else {
        expected_total
    };

    let mut file = if resume_offset > 0 {
        tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(part_path)
            .await?
    } else {
        tokio::fs::File::create(part_path).await?
    };

    let mut downloaded = resume_offset;
    let mut stream = resp.bytes_stream();
    let mut last_tick = Instant::now();
    let mut bytes_since_tick: u64 = 0;

    on_progress(ProgressSample {
        downloaded_bytes: downloaded,
        total_bytes,
        speed_bytes_per_sec: 0,
    });

    while let Some(chunk_res) = stream.next().await {
        if cancel.load(Ordering::Relaxed) {
            let _ = file.flush().await;
            return Err(AppError::invalid("runtime.download_cancelled"));
        }
        let chunk = chunk_res.map_err(|e| AppError::internal(format!("Download stream error: {e}")))?;
        file.write_all(&chunk).await?;
        let n = chunk.len() as u64;
        downloaded += n;
        bytes_since_tick += n;

        let elapsed = last_tick.elapsed();
        if elapsed >= Duration::from_millis(180) {
            let speed = ((bytes_since_tick as f64) / elapsed.as_secs_f64().max(0.05)) as u64;
            on_progress(ProgressSample {
                downloaded_bytes: downloaded,
                total_bytes,
                speed_bytes_per_sec: speed,
            });
            last_tick = Instant::now();
            bytes_since_tick = 0;
        }
    }

    file.flush().await?;
    on_progress(ProgressSample {
        downloaded_bytes: downloaded,
        total_bytes: total_bytes.max(downloaded),
        speed_bytes_per_sec: 0,
    });
    Ok(())
}

/// Resolve a recent official `ggml-org/llama.cpp` release binary URL for the active platform variant.
/// Queries `/releases?per_page=8` (since rolling `bXXXX` binary builds are tagged as prereleases),
/// with a verified pinned fallback (`b13545`) when the GitHub API is rate-limited or unavailable.
pub async fn resolve_llama_release_asset(variant: &RuntimeVariant) -> AppResult<(String, Vec<String>, u64)> {
    let client = build_http_client()?;
    let (pattern, fallback_file) = match variant {
        RuntimeVariant::MacosArm64Metal => ("bin-macos-arm64", "llama-b13545-bin-macos-arm64.tar.gz"),
        RuntimeVariant::MacosX64Cpu => ("bin-macos-x64", "llama-b13545-bin-macos-x64.tar.gz"),
        RuntimeVariant::WinX64Gpu => ("bin-win-vulkan-x64", "llama-b13545-bin-win-vulkan-x64.zip"),
        RuntimeVariant::WinX64Cpu => ("bin-win-cpu-x64", "llama-b13545-bin-win-cpu-x64.zip"),
        RuntimeVariant::LinuxX64Cpu => ("bin-ubuntu-x64", "llama-b13545-bin-ubuntu-x64.tar.gz"),
    };

    const PINNED_TAG: &str = "b13545";

    if let Ok(resp) = client
        .get("https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=8")
        .header(USER_AGENT, HTTP_USER_AGENT)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(Value::Array(releases)) = resp.json::<Value>().await {
                for rel in releases {
                    let Some(assets) = rel.get("assets").and_then(|v| v.as_array()) else {
                        continue;
                    };
                    for asset in assets {
                        let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let dl_url = asset
                            .get("browser_download_url")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let size = asset.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                        if name.contains(pattern)
                            && (name.ends_with(".zip") || name.ends_with(".tar.gz"))
                            && !name.contains("cudart")
                            && !dl_url.is_empty()
                        {
                            let urls = vec![
                                dl_url.to_string(),
                                format!("https://gh-proxy.com/{dl_url}"),
                                format!("https://ghfast.top/{dl_url}"),
                            ];
                            return Ok((name.to_string(), urls, size));
                        }
                    }
                }
            }
        }
    }

    // Verified direct download fallback (zero GitHub API rate-limit dependency)
    let direct_url = format!(
        "https://github.com/ggml-org/llama.cpp/releases/download/{PINNED_TAG}/{fallback_file}"
    );
    let urls = vec![
        direct_url.clone(),
        format!("https://gh-proxy.com/{direct_url}"),
        format!("https://ghfast.top/{direct_url}"),
    ];
    Ok((fallback_file.to_string(), urls, 0))
}

/// Extract `llama-server` and its companion shared libraries flat into `target_dir`.
pub fn extract_llama_archive(archive_path: &Path, target_dir: &Path) -> AppResult<PathBuf> {
    std::fs::create_dir_all(target_dir)?;
    let name = archive_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if name.ends_with(".zip") {
        extract_zip(archive_path, target_dir)?;
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        extract_tar_gz(archive_path, target_dir)?;
    } else {
        return Err(AppError::invalid("runtime.unsupported_archive"));
    }

    let exe_name = if cfg!(target_os = "windows") {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    let server_bin = target_dir.join(exe_name);
    if !server_bin.is_file() {
        return Err(AppError::internal(format!(
            "Extracted archive did not contain `{exe_name}`"
        )));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(&server_bin) {
            let mut perms = meta.permissions();
            perms.set_mode(0o755);
            let _ = std::fs::set_permissions(&server_bin, perms);
        }
    }

    Ok(server_bin)
}

fn should_extract_runtime_entry(file_name: &str) -> bool {
    let low = file_name.to_ascii_lowercase();
    low == "llama-server"
        || low == "llama-server.exe"
        || low.ends_with(".dylib")
        || low.ends_with(".dll")
        || low.ends_with(".so")
        || low.contains(".so.")
        || low.ends_with(".metal")
        || low.ends_with(".metallib")
}

fn extract_zip(archive_path: &Path, target_dir: &Path) -> AppResult<()> {
    let file = std::fs::File::open(archive_path)?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| AppError::internal(format!("Invalid zip archive: {e}")))?;

    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| AppError::internal(format!("Failed reading zip entry: {e}")))?;
        if entry.is_dir() {
            continue;
        }
        let Some(fname) = Path::new(entry.name())
            .file_name()
            .and_then(|s| s.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if !should_extract_runtime_entry(&fname) {
            continue;
        }
        let out_path = target_dir.join(&fname);
        let mut out_file = std::fs::File::create(&out_path)?;
        std::io::copy(&mut entry, &mut out_file)?;
        out_file.flush()?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = out_file.metadata()?.permissions();
            perms.set_mode(0o755);
            let _ = std::fs::set_permissions(&out_path, perms);
        }
    }
    Ok(())
}

fn extract_tar_gz(archive_path: &Path, target_dir: &Path) -> AppResult<()> {
    let file = std::fs::File::open(archive_path)?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);

    for entry_res in archive.entries()? {
        let mut entry = entry_res?;
        let entry_type = entry.header().entry_type();
        if entry_type.is_dir() {
            continue;
        }
        let path = entry.path()?.into_owned();
        let Some(fname) = path.file_name().and_then(|s| s.to_str()).map(str::to_string) else {
            continue;
        };
        if !should_extract_runtime_entry(&fname) {
            continue;
        }
        let out_path = target_dir.join(&fname);
        if entry_type.is_symlink() {
            #[cfg(unix)]
            if let Ok(Some(link_target)) = entry.link_name() {
                if let Some(target_fname) = link_target.file_name() {
                    let _ = std::fs::remove_file(&out_path);
                    let _ = std::os::unix::fs::symlink(target_fname, &out_path);
                }
            }
            continue;
        }
        let mut out_file = std::fs::File::create(&out_path)?;
        std::io::copy(&mut entry, &mut out_file)?;
        out_file.flush()?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = out_file.metadata()?.permissions();
            perms.set_mode(0o755);
            let _ = std::fs::set_permissions(&out_path, perms);
        }
    }
    Ok(())
}
