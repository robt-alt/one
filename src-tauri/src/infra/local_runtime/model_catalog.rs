use std::path::{Path, PathBuf};

use crate::domain::local_runtime::ManagedModelInfo;

pub struct ManagedModelSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub filename: &'static str,
    pub size_bytes: u64,
    pub recommended: bool,
    pub tier: &'static str,
    /// Ordered download mirrors: China-accelerated mirrors first, official HuggingFace fallback last.
    pub urls: &'static [&'static str],
}

pub const MANAGED_MODELS: &[ManagedModelSpec] = &[
    ManagedModelSpec {
        id: "qwen2.5-1.5b",
        label: "Qwen2.5 1.5B Instruct",
        filename: "qwen2.5-1.5b-instruct-q4_k_m.gguf",
        size_bytes: 1_117_320_736,
        recommended: true,
        tier: "balanced",
        urls: &[
            "https://www.modelscope.cn/models/Qwen/Qwen2.5-1.5B-Instruct-GGUF/resolve/master/qwen2.5-1.5b-instruct-q4_k_m.gguf",
            "https://hf-mirror.com/Qwen/Qwen2.5-1.5B-Instruct-GGUF/resolve/main/qwen2.5-1.5b-instruct-q4_k_m.gguf",
            "https://huggingface.co/Qwen/Qwen2.5-1.5B-Instruct-GGUF/resolve/main/qwen2.5-1.5b-instruct-q4_k_m.gguf",
        ],
    },
    ManagedModelSpec {
        id: "qwen2.5-3b",
        label: "Qwen2.5 3B Instruct",
        filename: "qwen2.5-3b-instruct-q4_k_m.gguf",
        size_bytes: 2_071_000_000,
        recommended: false,
        tier: "accurate",
        urls: &[
            "https://www.modelscope.cn/models/Qwen/Qwen2.5-3B-Instruct-GGUF/resolve/master/qwen2.5-3b-instruct-q4_k_m.gguf",
            "https://hf-mirror.com/Qwen/Qwen2.5-3B-Instruct-GGUF/resolve/main/qwen2.5-3b-instruct-q4_k_m.gguf",
            "https://huggingface.co/Qwen/Qwen2.5-3B-Instruct-GGUF/resolve/main/qwen2.5-3b-instruct-q4_k_m.gguf",
        ],
    },
    ManagedModelSpec {
        id: "qwen2.5-0.5b",
        label: "Qwen2.5 0.5B Instruct",
        filename: "qwen2.5-0.5b-instruct-q4_k_m.gguf",
        size_bytes: 491_400_032,
        recommended: false,
        tier: "light",
        urls: &[
            "https://www.modelscope.cn/models/Qwen/Qwen2.5-0.5B-Instruct-GGUF/resolve/master/qwen2.5-0.5b-instruct-q4_k_m.gguf",
            "https://hf-mirror.com/Qwen/Qwen2.5-0.5B-Instruct-GGUF/resolve/main/qwen2.5-0.5b-instruct-q4_k_m.gguf",
            "https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF/resolve/main/qwen2.5-0.5b-instruct-q4_k_m.gguf",
        ],
    },
];

pub const DEFAULT_MANAGED_MODEL_ID: &str = "qwen2.5-1.5b";
const MIN_VALID_GGUF_BYTES: u64 = 10 * 1024 * 1024;

pub fn find_model_spec(model_id: &str) -> Option<&'static ManagedModelSpec> {
    let trimmed = model_id.trim();
    MANAGED_MODELS
        .iter()
        .find(|m| m.id == trimmed || m.filename == trimmed)
}

pub fn model_file_path(models_dir: &Path, spec: &ManagedModelSpec) -> PathBuf {
    models_dir.join(spec.filename)
}

pub fn resolve_installed_model(models_dir: &Path, model_id: &str) -> Option<(&'static ManagedModelSpec, PathBuf)> {
    let spec = find_model_spec(model_id).or_else(|| find_model_spec(DEFAULT_MANAGED_MODEL_ID))?;
    let path = model_file_path(models_dir, spec);
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.is_file() && meta.len() >= MIN_VALID_GGUF_BYTES {
            return Some((spec, path));
        }
    }
    None
}

pub fn list_managed_models(models_dir: &Path, active_model_id: &str) -> Vec<ManagedModelInfo> {
    MANAGED_MODELS
        .iter()
        .map(|spec| {
            let path = model_file_path(models_dir, spec);
            let installed_size = std::fs::metadata(&path)
                .ok()
                .filter(|m| m.is_file() && m.len() >= MIN_VALID_GGUF_BYTES)
                .map(|m| m.len())
                .unwrap_or(0);
            ManagedModelInfo {
                id: spec.id.to_string(),
                label: spec.label.to_string(),
                filename: spec.filename.to_string(),
                size_bytes: spec.size_bytes,
                recommended: spec.recommended,
                tier: spec.tier.to_string(),
                installed: installed_size > 0,
                installed_size_bytes: installed_size,
                is_active: spec.id == active_model_id,
            }
        })
        .collect()
}
