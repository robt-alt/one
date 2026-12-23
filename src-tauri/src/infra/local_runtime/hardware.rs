use std::sync::OnceLock;

use crate::domain::local_runtime::{HardwareProfile, RuntimeVariant};

/// Compile-time installer variant injected by CI / build scripts (e.g. `win-x64-gpu`, `win-x64-cpu`, `macos-arm64-metal`).
pub fn compile_time_build_variant() -> Option<RuntimeVariant> {
    option_env!("ONE_RUNTIME_VARIANT").and_then(RuntimeVariant::from_str_opt)
}

#[cfg(target_os = "macos")]
fn probe_macos_chip() -> String {
    std::process::Command::new("sysctl")
        .args(["-n", "machdep.cpu.brand_string"])
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
            None
        })
        .unwrap_or_else(|| "Apple Silicon".to_string())
}

#[cfg(target_os = "windows")]
fn probe_windows_gpu() -> Option<(String, String)> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    // 1. Check NVIDIA GPU via nvidia-smi
    if let Ok(out) = std::process::Command::new("nvidia-smi")
        .args(["--query-gpu=name", "--format=csv,noheader"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        if out.status.success() {
            if let Some(first) = String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
            {
                return Some(("vulkan".to_string(), first.to_string()));
            }
        }
    }

    // 2. Fallback: query Win32_VideoController via PowerShell for discrete NVIDIA / AMD / Intel Arc GPUs
    if let Ok(out) = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "(Get-CimInstance Win32_VideoController | Select-Object -ExpandProperty Name) -join \"`n\"",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                let low = line.to_ascii_lowercase();
                if low.contains("nvidia")
                    || low.contains("geforce")
                    || low.contains("rtx")
                    || low.contains("gtx")
                    || low.contains("radeon rx")
                    || low.contains("intel(r) arc")
                {
                    return Some(("vulkan".to_string(), line.to_string()));
                }
            }
        }
    }

    None
}

/// Detect host OS, architecture, GPU acceleration backend, and active installer variant.
/// Result is cached once per process so status polls never spawn repeated `sysctl` / GPU probes.
pub fn detect_hardware() -> HardwareProfile {
    static CACHED: OnceLock<HardwareProfile> = OnceLock::new();
    CACHED.get_or_init(detect_hardware_uncached).clone()
}

fn detect_hardware_uncached() -> HardwareProfile {
    let os = std::env::consts::OS.to_string();
    let arch = std::env::consts::ARCH.to_string();
    let build_variant = compile_time_build_variant();

    #[cfg(target_os = "macos")]
    let (has_gpu, gpu_backend, gpu_name, recommended_variant) = if arch == "aarch64" {
        let chip = probe_macos_chip();
        (
            true,
            "metal".to_string(),
            format!("{chip} (Metal)"),
            RuntimeVariant::MacosArm64Metal,
        )
    } else {
        (
            false,
            "cpu".to_string(),
            probe_macos_chip(),
            RuntimeVariant::MacosX64Cpu,
        )
    };

    #[cfg(target_os = "windows")]
    let (has_gpu, gpu_backend, gpu_name, recommended_variant) = match probe_windows_gpu() {
        Some((backend, name)) => (true, backend, name, RuntimeVariant::WinX64Gpu),
        None => (
            false,
            "cpu".to_string(),
            "CPU (AVX2)".to_string(),
            RuntimeVariant::WinX64Cpu,
        ),
    };

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let (has_gpu, gpu_backend, gpu_name, recommended_variant) = (
        false,
        "cpu".to_string(),
        "CPU".to_string(),
        RuntimeVariant::LinuxX64Cpu,
    );

    let active_variant = build_variant.clone().unwrap_or_else(|| recommended_variant.clone());

    HardwareProfile {
        os,
        arch,
        has_gpu,
        gpu_backend,
        gpu_name,
        recommended_variant,
        build_variant,
        active_variant,
    }
}
