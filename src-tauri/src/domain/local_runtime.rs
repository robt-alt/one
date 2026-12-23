use serde::{Deserialize, Serialize};

/// Target execution backend / installer flavor for managed local GGUF inference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuntimeVariant {
    MacosArm64Metal,
    MacosX64Cpu,
    WinX64Gpu,
    WinX64Cpu,
    LinuxX64Cpu,
}

impl RuntimeVariant {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::MacosArm64Metal => "macos-arm64-metal",
            Self::MacosX64Cpu => "macos-x64-cpu",
            Self::WinX64Gpu => "win-x64-gpu",
            Self::WinX64Cpu => "win-x64-cpu",
            Self::LinuxX64Cpu => "linux-x64-cpu",
        }
    }

    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "macos-arm64-metal" | "macos-arm64" => Some(Self::MacosArm64Metal),
            "macos-x64-cpu" | "macos-x64" => Some(Self::MacosX64Cpu),
            "win-x64-gpu" | "windows-x64-gpu" | "win-gpu" => Some(Self::WinX64Gpu),
            "win-x64-cpu" | "windows-x64-cpu" | "win-cpu" => Some(Self::WinX64Cpu),
            "linux-x64-cpu" | "linux-x64" => Some(Self::LinuxX64Cpu),
            _ => None,
        }
    }

    pub fn uses_gpu(&self) -> bool {
        matches!(self, Self::MacosArm64Metal | Self::WinX64Gpu)
    }
}

/// Detected host hardware capabilities used to pick the best acceleration path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareProfile {
    pub os: String,
    pub arch: String,
    pub has_gpu: bool,
    pub gpu_backend: String,
    pub gpu_name: String,
    pub recommended_variant: RuntimeVariant,
    pub build_variant: Option<RuntimeVariant>,
    pub active_variant: RuntimeVariant,
}

/// A curated GGUF model managed by One's built-in local router engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedModelInfo {
    pub id: String,
    pub label: String,
    pub filename: String,
    pub size_bytes: u64,
    pub recommended: bool,
    pub tier: String,
    pub installed: bool,
    pub installed_size_bytes: u64,
    pub is_active: bool,
}

/// Snapshot of local Ollama server connectivity and installed models.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OllamaStatus {
    pub base_url: String,
    pub cli_installed: bool,
    pub running: bool,
    pub models: Vec<String>,
    pub error: String,
}

/// Current download/setup task status for either built-in GGUF/runtime or Ollama pull.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadTaskState {
    /// "builtin_setup" | "ollama_pull"
    pub kind: String,
    pub target_id: String,
    /// "idle" | "preparing" | "downloading_engine" | "extracting_engine" | "downloading_model" | "pulling" | "ready" | "error" | "cancelled"
    pub stage: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub speed_bytes_per_sec: u64,
    pub percent: f64,
    pub message: String,
    pub error: String,
}

impl Default for DownloadTaskState {
    fn default() -> Self {
        Self {
            kind: String::new(),
            target_id: String::new(),
            stage: "idle".to_string(),
            downloaded_bytes: 0,
            total_bytes: 0,
            speed_bytes_per_sec: 0,
            percent: 0.0,
            message: String::new(),
            error: String::new(),
        }
    }
}

/// Unified status payload returned to the Onboarding Wizard and Platform Settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalRuntimeStatus {
    pub hardware: HardwareProfile,
    pub engine_installed: bool,
    pub engine_running: bool,
    pub engine_port: u16,
    pub active_model_id: String,
    pub models: Vec<ManagedModelInfo>,
    pub ollama: OllamaStatus,
    pub download: DownloadTaskState,
}
