use regex::Regex;
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::LazyLock;
use tokio::process::Command;

use crate::domain::provider::{
    ModelInfo, ProviderAuthSpec, ProviderCapabilities, ProviderCatalog, ProviderInstallSpec,
    ProviderTurnResult,
};
use crate::domain::runtime_interaction::RuntimePermissionMode;
use crate::domain::usage::TurnUsage;
use crate::infra::providers::usage_collector::parse_agy_transcript_file;
use crate::shared::paths::home_dir;
use crate::infra::providers::acp_client::{
    probe_acp_stdio, run_acp_turn_with_config_controlled, AcpTurnConfig,
};
use crate::infra::providers::adapter::{
    BoxFuture, ProbeContext, ProbeOutcome, ProviderAdapter, ProviderMeta, TurnRequest,
};
use crate::infra::providers::catalog::get_provider_catalog;
use crate::infra::providers::cli_executor::{
    collect_provider_env, effective_sandbox_mode, execute_cli_invocation_controlled,
    probe_cli_for_provider, resolve_provider_binary, resolve_turn_cwd, run_cli_sync_with_exe,
    sort_efforts, standard_efforts, truncate_windows_cli_prompt, CliInvocation,
};
use crate::infra::providers::cli_locator::{
    build_augmented_path, is_windows_cmd_shim, resolve_cli_for_provider,
};
use crate::infra::providers::session_cleanup::is_safe_session_id;

static AGY_SERVER_WARMED: AtomicBool = AtomicBool::new(false);
static AGY_VARIANT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(.+?)\s*\((Low|Medium|High|XHigh|Max|Ultra|None)\)$").unwrap()
});
static AGY_SUFFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)-(low|medium|high|xhigh|max|ultra|none)$").unwrap());

const AGY_ENV: &[(&str, &str)] = &[("AGY_CLI_DISABLE_AUTO_UPDATE", "1")];
/// Per-session `agy --settings` policy for read-only group-chat turns:
/// explicitly denies all file writes (`Deny > Ask > Allow`) while allowing harmless read-only
/// inspection commands so planning/review agents do not crash when running `ls`/`rg`/`git status`.
const AGY_READONLY_SETTINGS: &str = r#"{"permissions":{"allow":["read_file(*)","command(ls)","command(find)","command(cat)","command(rg)","command(grep)","command(head)","command(tail)","command(wc)","command(pwd)","command(tree)","command(git status)","command(git diff)","command(git log)","command(git branch)","command(git show)","command(git rev-parse)"],"deny":["write_file(*)"]}}"#;

/// Best-effort background start of `agy server start` once per session so subsequent `agy` turns
/// attach to the warm shared server instead of paying an ~8–10s cold boot every message.
fn warmup_agy_shared_server_once(exe: &Path) {
    if AGY_SERVER_WARMED.swap(true, Ordering::SeqCst) {
        return;
    }
    let exe_owned = exe.to_path_buf();
    tokio::spawn(async move {
        let mut status_cmd = if is_windows_cmd_shim(&exe_owned) {
            let mut c = Command::new("cmd.exe");
            c.arg("/C").arg(&exe_owned);
            c
        } else {
            Command::new(&exe_owned)
        };
        status_cmd
            .args(["server", "status"])
            .env("PATH", build_augmented_path())
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(target_os = "windows")]
        {
            status_cmd.creation_flags(0x08000000);
        }
        let already_active = match status_cmd.output().await {
            Ok(out) => {
                let s = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
                out.status.success() && !s.contains("inactive") && !s.contains("not running")
            }
            Err(_) => false,
        };
        if already_active {
            return;
        }
        let mut start_cmd = if is_windows_cmd_shim(&exe_owned) {
            let mut c = Command::new("cmd.exe");
            c.arg("/C").arg(&exe_owned);
            c
        } else {
            Command::new(&exe_owned)
        };
        start_cmd
            .args(["server", "start"])
            .env("PATH", build_augmented_path())
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(target_os = "windows")]
        {
            start_cmd.creation_flags(0x08000000);
        }
        let _ = start_cmd.status().await;
    });
}

/// Build CLI launch flags for `agy acp --stdio`, mapping One's 4-tier permission mode.
pub fn build_agy_acp_args(sandbox_mode: &str) -> Vec<String> {
    let mut args = vec!["acp".to_string(), "--stdio".to_string()];
    if RuntimePermissionMode::from_str_lossy(sandbox_mode) == RuntimePermissionMode::FullAuto {
        args.push("--dangerously-skip-permissions".to_string());
    }
    args
}

pub struct AgyAdapter;

impl ProviderAdapter for AgyAdapter {
    fn meta(&self) -> ProviderMeta {
        ProviderMeta {
            id: "agy",
            label: "Antigravity (Gemini)",
            cli: "agy",
            description: "Google Antigravity CLI",
            accent: "#1456f0",
            default_emoji: "🧠",
        }
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            transport: "cli".to_string(),
            supports_streaming: true,
            supports_thinking: false,
            supports_session_resume: true,
            supports_native_fork: true,
            supports_images: false,
            supports_reasoning_effort: true,
            supports_json_schema: false,
            cache_model_catalog: true,
            uses_managed_models: false,
            supports_platform_mcp: true,
            supports_strict_toolless: false,
        }
    }

    fn install_spec(&self) -> Option<ProviderInstallSpec> {
        Some(ProviderInstallSpec {
            strategy: "external_guide".to_string(),
            npm_package: String::new(),
            command_hint: String::new(),
            docs_url: "https://antigravity.google".to_string(),
            requires_node: false,
        })
    }

    fn auth_spec(&self) -> Option<ProviderAuthSpec> {
        Some(ProviderAuthSpec {
            fields: Vec::new(),
            supports_oauth_login: false,
            login_args: Vec::new(),
            login_hint: String::new(),
            supports_custom_binary: true,
        })
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> ProbeOutcome {
        probe_cli_for_provider(self.meta().id, self.meta().cli, ctx)
    }

    fn load_catalog(&self, ctx: &ProbeContext<'_>) -> ProviderCatalog {
        let mut grouped: HashMap<String, ModelInfo> = HashMap::new();
        let mut order: Vec<String> = Vec::new();

        let env_pairs: Vec<(String, String)> = AGY_ENV
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        let stdout_opt = resolve_cli_for_provider(
            self.meta().id,
            self.meta().cli,
            ctx.custom_binary_path(self.meta().id),
            ctx.runtime_dir,
        )
        .and_then(|(exe, _)| run_cli_sync_with_exe(&exe, &["models"], &env_pairs));

        if let Some(stdout) = stdout_opt {
            for raw_line in stdout.lines() {
                let line = raw_line.trim();
                let Some((model_id_raw, display_raw)) = line.split_once('\t') else {
                    continue;
                };
                let model_id = model_id_raw.trim();
                let display = display_raw.trim();
                if model_id.is_empty() || display.is_empty() {
                    continue;
                }
                if let Some(caps) = AGY_VARIANT_RE.captures(display) {
                    let base_label = caps[1].trim().to_string();
                    let effort = caps[2].to_ascii_lowercase();
                    if !grouped.contains_key(&base_label) {
                        let base_id = AGY_SUFFIX_RE.replace(model_id, "").into_owned();
                        grouped.insert(
                            base_label.clone(),
                            ModelInfo {
                                id: base_id,
                                label: base_label.clone(),
                                efforts: Vec::new(),
                                variant_map: HashMap::new(),
                            },
                        );
                        order.push(base_label.clone());
                    }
                    if let Some(entry) = grouped.get_mut(&base_label) {
                        entry.variant_map.insert(effort.clone(), model_id.to_string());
                        if !entry.efforts.contains(&effort) {
                            entry.efforts.push(effort);
                        }
                    }
                } else if !grouped.contains_key(display) {
                    grouped.insert(
                        display.to_string(),
                        ModelInfo {
                            id: model_id.to_string(),
                            label: display.to_string(),
                            efforts: Vec::new(),
                            variant_map: HashMap::new(),
                        },
                    );
                    order.push(display.to_string());
                }
            }
        }

        let models = order
            .into_iter()
            .filter_map(|key| {
                grouped.remove(&key).map(|mut entry| {
                    entry.efforts = sort_efforts(entry.efforts);
                    entry
                })
            })
            .collect();

        ProviderCatalog {
            provider: self.meta().id.to_string(),
            default_model: String::new(),
            default_effort: String::new(),
            models,
            fallback_efforts: standard_efforts(),
        }
    }

    fn resolve_model_args(
        &self,
        model: &str,
        effort: &str,
        _ctx: &ProbeContext<'_>,
    ) -> (String, String) {
        let clean_model = model.trim();
        let clean_effort = effort.trim().to_ascii_lowercase();
        if clean_model.is_empty() {
            return (String::new(), clean_effort);
        }

        let catalog = get_provider_catalog(self.meta().id, false);
        for item in &catalog.models {
            if item.id == clean_model || item.label == clean_model {
                if !item.variant_map.is_empty() {
                    if !clean_effort.is_empty() {
                        if let Some(exact) = item.variant_map.get(&clean_effort) {
                            return (exact.clone(), String::new());
                        }
                    }
                    for pref in ["high", "medium", "low", "xhigh"] {
                        if let Some(exact) = item.variant_map.get(pref) {
                            return (exact.clone(), String::new());
                        }
                    }
                    if let Some(first) = item.variant_map.values().next() {
                        return (first.clone(), String::new());
                    }
                }
                return (item.id.clone(), clean_effort);
            }
            if item.variant_map.values().any(|v| v == clean_model) {
                return (clean_model.to_string(), String::new());
            }
        }
        (clean_model.to_string(), clean_effort)
    }

    fn delete_session(&self, session_id: &str, ctx: &ProbeContext<'_>) -> bool {
        let sid = session_id.trim();
        if !is_safe_session_id(sid) {
            return false;
        }
        let custom = ctx.custom_binary_path(self.meta().id);
        let Some((exe, _managed)) = resolve_cli_for_provider(
            self.meta().id,
            self.meta().cli,
            custom,
            ctx.runtime_dir,
        ) else {
            return false;
        };
        let mut cmd = if is_windows_cmd_shim(&exe) {
            let mut c = std::process::Command::new("cmd.exe");
            c.arg("/C").arg(&exe);
            c
        } else {
            std::process::Command::new(&exe)
        };
        cmd.args(["conversations", "clean", "--yes", sid])
            .env("PATH", build_augmented_path())
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let Ok(out) = cmd.output() else {
            return false;
        };
        if !out.status.success() {
            return false;
        }
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
        .to_ascii_lowercase();
        !combined.contains("no matching") && !combined.contains("not found") && !combined.contains("0 conversation")
    }

    fn collect_local_session_usage(
        &self,
        session_id: &str,
        _runtime_dir: Option<&Path>,
        _preferred_isolation_dir: Option<&Path>,
    ) -> Option<TurnUsage> {
        let logs = home_dir()
            .join(".gemini")
            .join("antigravity-cli")
            .join("brain")
            .join(session_id)
            .join(".system_generated")
            .join("logs");
        let full = logs.join("transcript_full.jsonl");
        if full.is_file() {
            return parse_agy_transcript_file(&full);
        }
        let compact = logs.join("transcript.jsonl");
        if compact.is_file() {
            return parse_agy_transcript_file(&compact);
        }
        None
    }

    fn run_turn<'a>(&'a self, req: TurnRequest<'a>) -> BoxFuture<'a, ProviderTurnResult> {
        Box::pin(async move {
            let Some(exe) = resolve_provider_binary(self.meta().id, self.meta().cli, req.local_ctx)
            else {
                return ProviderTurnResult::coded_error(
                    req.session_id,
                    127,
                    "provider.cli_not_found",
                    serde_json::json!({ "cli": self.meta().cli }),
                    "CLI executable `agy` was not found on PATH",
                );
            };

            warmup_agy_shared_server_once(&exe);

            let cwd = resolve_turn_cwd(req.room, req.agent);
            let sandbox_mode = effective_sandbox_mode(req.agent);
            let (model, effort) = self.resolve_model_args(
                &req.agent.model,
                &req.agent.reasoning_effort,
                &ProbeContext::default_loopback(),
            );

            let mut extra_env: Vec<(String, String)> = AGY_ENV
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect();
            extra_env.extend(collect_provider_env(self.meta().id, req.local_ctx));

            let interaction_handler = req.local_ctx.and_then(|c| c.interaction_handler.as_ref());
            let platform_mcp = req.local_ctx.and_then(|c| c.platform_mcp.as_ref());
            let runtime_pool = req.local_ctx.and_then(|c| c.runtime_pool.as_ref());
            let persistent_slot_key = req
                .local_ctx
                .and_then(|c| c.persistent_slot_key.as_deref());
            let has_json_schema = req
                .local_ctx
                .and_then(|c| c.json_schema.as_ref())
                .is_some();

            // Preferred interactive / MCP / pooled path: Antigravity ACP stdio server (`agy acp --stdio`).
            // Admin routing (no interaction handler, no Platform MCP, no persistent slot) and
            // schema-constrained turns stay on fast `agy -p`.
            if (interaction_handler.is_some()
                || platform_mcp.is_some()
                || persistent_slot_key.is_some())
                && !has_json_schema
                && probe_acp_stdio(&exe, &["acp", "--stdio"], &extra_env).await
            {
                let acp_args = build_agy_acp_args(sandbox_mode);
                let acp_res = run_acp_turn_with_config_controlled(
                    AcpTurnConfig {
                        provider_id: self.meta().id,
                        exe: &exe,
                        extra_args: &acp_args,
                        cwd: &cwd,
                        prompt: req.prompt,
                        session_id: req.session_id,
                        fork_from_session_id: req.fork_from_session_id,
                        model: &model,
                        effort: &effort,
                        sandbox_mode,
                        timeout_secs: req.timeout_secs,
                        extra_env: &extra_env,
                        platform_mcp,
                        interaction_handler,
                        interaction_ctx: req.local_ctx.and_then(|c| c.interaction_ctx.as_ref()),
                        runtime_pool,
                        persistent_slot_key,
                        on_stream: req.on_stream.clone(),
                    },
                    req.strict_session_mode,
                    req.control,
                )
                .await;

                // P0-8: Controlled/strict turns MUST NEVER silently fall back from ACP to `agy -p`
                // (which drops Platform MCP, interactive permissions, and risks duplicate delivery).
                if req.strict_session_mode || acp_res.outcome_unknown {
                    return acp_res;
                }
                let acp_auth_missing = acp_res.returncode != 0
                    && acp_res.text.is_empty()
                    && acp_res
                        .error
                        .to_ascii_lowercase()
                        .contains("authentication required");
                if !acp_auth_missing {
                    return acp_res;
                }
            }

            let safe_prompt = truncate_windows_cli_prompt(req.prompt);

            let mut args: Vec<String> = vec![
                "-p".to_string(),
                safe_prompt,
                "--output-format".to_string(),
                "stream-json".to_string(),
            ];
            if !req.session_id.is_empty() {
                args.push("--conversation".to_string());
                args.push(req.session_id.to_string());
            }
            match sandbox_mode {
                "readonly" => {
                    args.push("--mode".to_string());
                    args.push("plan".to_string());
                    args.push("--settings".to_string());
                    args.push(AGY_READONLY_SETTINGS.to_string());
                }
                "auto" => {
                    args.push("--dangerously-skip-permissions".to_string());
                }
                _ => {
                    args.push("--mode".to_string());
                    args.push("auto".to_string());
                }
            }
            if !model.is_empty() {
                args.push("--model".to_string());
                args.push(model);
            }
            if !effort.is_empty() {
                args.push("--effort".to_string());
                args.push(effort);
            }

            execute_cli_invocation_controlled(
                CliInvocation {
                    provider_id: self.meta().id,
                    exe,
                    args,
                    cwd,
                    extra_env,
                    stdin_bytes: None,
                    last_msg_file: None,
                    temp_dir: None,
                },
                req.session_id,
                req.timeout_secs,
                req.on_stream,
                req.control,
            )
            .await
        })
    }
}
