use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::{Duration, SystemTime};
use tokio::process::Command;

use crate::domain::provider::{
    ModelInfo, ProviderAuthField, ProviderAuthSpec, ProviderCapabilities, ProviderCatalog,
    ProviderInstallSpec, ProviderTurnResult,
};
use crate::domain::usage::TurnUsage;
use crate::infra::providers::usage_collector::{find_exact_session_file, parse_codex_rollout_file};
use crate::infra::providers::adapter::{
    BoxFuture, ProbeContext, ProbeOutcome, ProviderAdapter, ProviderMeta, TurnRequest,
};
use crate::infra::providers::cli_executor::{
    collect_image_paths, collect_provider_env, effective_sandbox_mode,
    execute_cli_invocation_controlled, resolve_provider_binary, resolve_turn_cwd, sort_efforts,
    standard_efforts, CliInvocation,
};
use crate::infra::providers::cli_locator::{
    build_augmented_path, is_windows_cmd_shim, resolve_cli_for_provider,
};
use crate::infra::providers::codex_app_server::{
    run_codex_app_server_turn_controlled, CodexAppServerTurnConfig,
};
use crate::infra::providers::codex_home::{
    list_codex_session_roots, prepare_scoped_codex_home, CodexIsolationOutcome,
};
use crate::shared::paths::{expand_tilde, home_dir};

#[derive(Debug, Clone, Copy, Default)]
struct CodexBinaryCaps {
    supports_app_server_stdio: bool,
    supports_mcp_default_approval_mode: bool,
}

type CodexCapCache = HashMap<(PathBuf, Option<SystemTime>), CodexBinaryCaps>;

fn codex_caps_cache() -> &'static StdMutex<CodexCapCache> {
    static CACHE: OnceLock<StdMutex<CodexCapCache>> = OnceLock::new();
    CACHE.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn spawn_codex_probe_cmd(exe: &Path, args: &[&str], extra_env: &[(String, String)]) -> Command {
    let mut cmd = if is_windows_cmd_shim(exe) {
        let mut c = Command::new("cmd.exe");
        c.arg("/C").arg(exe);
        c
    } else {
        Command::new(exe)
    };
    cmd.args(args)
        .current_dir(std::env::temp_dir())
        .env("PATH", build_augmented_path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(0x08000000);
    }
    cmd
}

/// Offline, cached capability probe checking two Codex CLI features per `(exe, mtime)`:
/// 1. `codex app-server --listen stdio://` support (for real-time token/reasoning streaming
///    and bidirectional JSON-RPC); older Codex binaries seamlessly fall back to `codex exec --json`.
/// 2. `-c mcp_servers.<name>.default_tools_approval_mode="approve"` support so modern Codex
///    never cancels One Platform MCP calls under `approval_policy="never"`, while older releases
///    never fail on unknown `-c` keys.
async fn probe_codex_binary_caps(
    exe: &Path,
    extra_env: &[(String, String)],
) -> CodexBinaryCaps {
    let mtime = std::fs::metadata(exe).and_then(|m| m.modified()).ok();
    let cache_key = (exe.to_path_buf(), mtime);
    if let Ok(guard) = codex_caps_cache().lock() {
        if let Some(&cached) = guard.get(&cache_key) {
            return cached;
        }
    }

    let mut as_cmd = spawn_codex_probe_cmd(exe, &["app-server", "--help"], extra_env);
    let mut mcp_cmd = spawn_codex_probe_cmd(
        exe,
        &[
            "exec",
            "--skip-git-repo-check",
            "-c",
            "mcp_servers.one.url=\"http://127.0.0.1:1/mcp\"",
            "-c",
            "mcp_servers.one.default_tools_approval_mode=\"approve\"",
            "-c",
            "model_provider=\"__one_cap_probe__\"",
            "probe",
        ],
        extra_env,
    );

    let (as_res, mcp_res) = tokio::join!(
        tokio::time::timeout(Duration::from_secs(5), as_cmd.output()),
        tokio::time::timeout(Duration::from_secs(5), mcp_cmd.output()),
    );

    let supports_app_server_stdio = match as_res {
        Ok(Ok(out)) if out.status.success() => {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            combined.contains("--listen") && combined.contains("stdio://")
        }
        _ => false,
    };

    let (supports_mcp_default_approval_mode, mcp_completed) = match mcp_res {
        Ok(Ok(output)) => {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
            .to_ascii_lowercase();
            let rejected = combined.contains("unknown configuration field")
                || combined.contains("unknown field")
                || combined.contains("unknown variant")
                || combined.contains("error loading config")
                || (combined.contains("default_tools_approval_mode") && !output.status.success());
            let accepted = output.status.success() || combined.contains("__one_cap_probe__");
            (accepted && !rejected, true)
        }
        _ => (false, false),
    };

    let caps = CodexBinaryCaps {
        supports_app_server_stdio,
        supports_mcp_default_approval_mode,
    };
    if mcp_completed {
        if let Ok(mut guard) = codex_caps_cache().lock() {
            guard.insert(cache_key, caps);
        }
    }
    caps
}

fn codex_home_dir(ctx: &ProbeContext<'_>) -> PathBuf {
    ctx.env_value("codex", "CODEX_HOME")
        .map(|p| expand_tilde(&p))
        .unwrap_or_else(|| home_dir().join(".codex"))
}

fn has_codex_local_auth(ctx: &ProbeContext<'_>) -> bool {
    let dir = codex_home_dir(ctx);
    if dir.join("auth.json").is_file() || dir.join("credentials.json").is_file() {
        return true;
    }
    if let Ok(raw) = std::fs::read_to_string(dir.join("config.toml")) {
        if raw.contains("model_provider") || raw.contains("api_key") {
            return true;
        }
    }
    false
}

pub struct CodexAdapter;

impl ProviderAdapter for CodexAdapter {
    fn meta(&self) -> ProviderMeta {
        ProviderMeta {
            id: "codex",
            label: "Codex",
            cli: "codex",
            description: "OpenAI Codex CLI",
            accent: "#10a37f",
            default_emoji: "🛠️",
        }
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            transport: "cli".to_string(),
            supports_streaming: true,
            supports_thinking: true,
            supports_session_resume: true,
            supports_native_fork: true,
            supports_images: true,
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
            strategy: "npm_managed".to_string(),
            npm_package: "@openai/codex".to_string(),
            command_hint: "npm install -g @openai/codex".to_string(),
            docs_url: "https://github.com/openai/codex".to_string(),
            requires_node: true,
        })
    }

    fn auth_spec(&self) -> Option<ProviderAuthSpec> {
        Some(ProviderAuthSpec {
            fields: vec![
                ProviderAuthField {
                    env_key: "OPENAI_API_KEY".to_string(),
                    label_key: "apiKey".to_string(),
                    secret: true,
                    input_kind: "text".to_string(),
                    required_when_no_oauth: false,
                    placeholder: "sk-...".to_string(),
                    default_value: String::new(),
                },
                ProviderAuthField {
                    env_key: "OPENAI_BASE_URL".to_string(),
                    label_key: "baseUrl".to_string(),
                    secret: false,
                    input_kind: "text".to_string(),
                    required_when_no_oauth: false,
                    placeholder: "https://api.openai.com/v1".to_string(),
                    default_value: String::new(),
                },
                ProviderAuthField {
                    env_key: "CODEX_HOME".to_string(),
                    label_key: "configDir".to_string(),
                    secret: false,
                    input_kind: "folder".to_string(),
                    required_when_no_oauth: false,
                    placeholder: "~/.codex".to_string(),
                    default_value: String::new(),
                },
            ],
            supports_oauth_login: true,
            login_args: vec!["login".to_string()],
            login_hint: "codex login".to_string(),
            supports_custom_binary: true,
        })
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> ProbeOutcome {
        let Some((path, managed)) = resolve_cli_for_provider(
            self.meta().id,
            self.meta().cli,
            ctx.custom_binary_path(self.meta().id),
            ctx.runtime_dir,
        ) else {
            return ProbeOutcome::default();
        };
        let resolved = path.to_string_lossy().into_owned();
        if ctx.env_value("codex", "OPENAI_API_KEY").is_some() {
            return ProbeOutcome::ready(resolved, managed, "API Key");
        }
        if has_codex_local_auth(ctx) {
            return ProbeOutcome::ready(resolved, managed, "OAuth");
        }
        ProbeOutcome::needs_auth(resolved, managed, "OPENAI_API_KEY / OAuth")
    }

    fn load_catalog(&self, ctx: &ProbeContext<'_>) -> ProviderCatalog {
        let codex_dir = codex_home_dir(ctx);
        let mut default_model = String::new();
        let mut default_effort = String::new();
        let mut catalog_path: Option<PathBuf> = None;

        let cfg_path = codex_dir.join("config.toml");
        if let Ok(raw) = std::fs::read_to_string(&cfg_path) {
            if let Ok(val) = raw.parse::<toml::Value>() {
                if let Some(m) = val.get("model").and_then(|v| v.as_str()) {
                    default_model = m.to_string();
                }
                if let Some(e) = val.get("model_reasoning_effort").and_then(|v| v.as_str()) {
                    default_effort = e.to_string();
                }
                if let Some(p) = val.get("model_catalog_json").and_then(|v| v.as_str()) {
                    let cand = expand_tilde(p);
                    if cand.is_file() {
                        catalog_path = Some(cand);
                    }
                }
            }
        }

        if catalog_path.is_none() {
            let fallback = codex_dir.join("models_cache.json");
            if fallback.is_file() {
                catalog_path = Some(fallback);
            }
        }

        let mut models = Vec::new();
        if let Some(path) = catalog_path {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Ok(data) = serde_json::from_str::<Value>(&raw) {
                    let list_opt = data
                        .get("models")
                        .and_then(|v| v.as_array())
                        .or_else(|| data.as_array());
                    if let Some(raw_models) = list_opt {
                        for item in raw_models {
                            let Some(obj) = item.as_object() else {
                                continue;
                            };
                            let slug = obj
                                .get("slug")
                                .or_else(|| obj.get("id"))
                                .or_else(|| obj.get("name"))
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .unwrap_or("");
                            if slug.is_empty() {
                                continue;
                            }
                            let label = obj
                                .get("display_name")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or(slug)
                                .to_string();
                            let raw_levels = obj
                                .get("supported_reasoning_levels")
                                .and_then(|v| v.as_array())
                                .cloned()
                                .unwrap_or_default();
                            let parsed_efforts: Vec<String> = raw_levels
                                .into_iter()
                                .filter_map(|x| match x {
                                    Value::String(s) => Some(s),
                                    Value::Object(m) => {
                                        m.get("effort").and_then(|e| e.as_str()).map(String::from)
                                    }
                                    _ => None,
                                })
                                .collect();
                            let mut efforts = sort_efforts(parsed_efforts);
                            if efforts.is_empty() {
                                efforts = vec![
                                    "low".to_string(),
                                    "medium".to_string(),
                                    "high".to_string(),
                                    "xhigh".to_string(),
                                ];
                            }
                            models.push(ModelInfo {
                                id: slug.to_string(),
                                label,
                                efforts,
                                variant_map: HashMap::new(),
                            });
                        }
                    }
                }
            }
        }

        ProviderCatalog {
            provider: self.meta().id.to_string(),
            default_model,
            default_effort,
            models,
            fallback_efforts: standard_efforts(),
        }
    }

    fn delete_session(&self, session_id: &str, ctx: &ProbeContext<'_>) -> bool {
        use crate::infra::providers::session_cleanup::{
            is_safe_session_id, remove_exact_session_files,
        };
        let sid = session_id.trim();
        if !is_safe_session_id(sid) {
            return false;
        }
        let exact = format!("{sid}.jsonl");
        let suffix = format!("-{sid}.jsonl");
        let mut removed = 0usize;
        let explicit_env: Vec<(String, String)> = ctx
            .env_value("codex", "CODEX_HOME")
            .map(|v| vec![("CODEX_HOME".to_string(), v)])
            .unwrap_or_default();
        for sessions_dir in list_codex_session_roots(ctx.runtime_dir, &explicit_env, None) {
            removed += remove_exact_session_files(&sessions_dir, 5, |name| {
                name == exact || (name.starts_with("rollout-") && name.ends_with(&suffix))
            });
        }
        removed > 0
    }

    fn collect_local_session_usage(
        &self,
        session_id: &str,
        runtime_dir: Option<&Path>,
        preferred_isolation_dir: Option<&Path>,
    ) -> Option<TurnUsage> {
        let exact = format!("{session_id}.jsonl");
        let suffix = format!("-{session_id}.jsonl");
        let matcher =
            |name: &str| name == exact || (name.starts_with("rollout-") && name.ends_with(&suffix));
        for root in list_codex_session_roots(runtime_dir, &[], preferred_isolation_dir) {
            if let Some(hit) = find_exact_session_file(&root, 5, &matcher) {
                if let Some(u) = parse_codex_rollout_file(&hit) {
                    return Some(u);
                }
            }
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
                    "CLI executable `codex` was not found on PATH",
                );
            };

            let cwd = resolve_turn_cwd(req.room, req.agent);
            let cwd_str = cwd.to_string_lossy().into_owned();
            let sandbox_mode = effective_sandbox_mode(req.agent);
            let (model, effort) = self.resolve_model_args(
                &req.agent.model,
                &req.agent.reasoning_effort,
                &ProbeContext::default_loopback(),
            );
            let images = collect_image_paths(req.recent_messages);
            let mut extra_env = collect_provider_env(self.meta().id, req.local_ctx);
            if let Some(rt_dir) = req.local_ctx.and_then(|c| c.runtime_dir.as_deref()) {
                let space_id = req.effective_space_id();
                let scope_key = req
                    .local_ctx
                    .and_then(|c| c.persistent_slot_key.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        let s = req.session_id.trim();
                        (!s.is_empty()).then_some(s)
                    })
                    .or_else(|| {
                        let r = req.room.id.trim();
                        (!r.is_empty()).then_some(r)
                    })
                    .unwrap_or(req.agent.id.as_str());
                match prepare_scoped_codex_home(
                    rt_dir,
                    &home_dir().join(".codex"),
                    space_id,
                    scope_key,
                    &extra_env,
                    &[req.session_id, req.fork_from_session_id],
                    req.strict_session_mode,
                ) {
                    CodexIsolationOutcome::Isolated { dir, .. } => {
                        extra_env.push((
                            "CODEX_HOME".to_string(),
                            dir.to_string_lossy().into_owned(),
                        ));
                    }
                    CodexIsolationOutcome::ExplicitOverride(_)
                    | CodexIsolationOutcome::UnisolatedKeychainFallback { .. } => {}
                    CodexIsolationOutcome::NeedsIsolatedLogin {
                        dir,
                        isolation_ref,
                        reason,
                    } => {
                        return ProviderTurnResult::coded_error(
                            req.session_id,
                            1,
                            "provider.auth_required",
                            serde_json::json!({
                                "provider": "codex",
                                "isolation_ref": isolation_ref,
                                "isolation_dir": dir.to_string_lossy(),
                                "login_hint": format!("CODEX_HOME=\"{}\" codex login", dir.display()),
                            }),
                            reason,
                        );
                    }
                }
            }
            let caps = probe_codex_binary_caps(&exe, &extra_env).await;

            // Preferred path: bidirectional JSON-RPC `codex app-server --listen stdio://`
            // providing true token-by-token streaming, live reasoning deltas, structured
            // ExecutionSteps, and instant turn completion.
            if caps.supports_app_server_stdio {
                return run_codex_app_server_turn_controlled(
                    CodexAppServerTurnConfig {
                        exe: &exe,
                        cwd: &cwd,
                        prompt: req.prompt,
                        session_id: req.session_id,
                        fork_from_session_id: req.fork_from_session_id,
                        model: &model,
                        effort: &effort,
                        sandbox_mode,
                        images: &images,
                        timeout_secs: req.timeout_secs,
                        extra_env: &extra_env,
                        platform_mcp: req.local_ctx.and_then(|c| c.platform_mcp.as_ref()),
                        preapprove_mcp_flag: caps.supports_mcp_default_approval_mode,
                        interaction_handler: req.local_ctx.and_then(|c| c.interaction_handler.as_ref()),
                        interaction_ctx: req.local_ctx.and_then(|c| c.interaction_ctx.as_ref()),
                        runtime_pool: req.local_ctx.and_then(|c| c.runtime_pool.as_ref()),
                        persistent_slot_key: req
                            .local_ctx
                            .and_then(|c| c.persistent_slot_key.as_deref()),
                        on_stream: req.on_stream,
                    },
                    req.strict_session_mode,
                    req.control,
                )
                .await;
            }

            // Fallback path for older Codex CLI installations without `app-server --listen stdio://`.
            let mut temp_dir: Option<tempfile::TempDir> = None;
            let mut last_msg_file: Option<PathBuf> = None;
            if let Ok(td) = tempfile::Builder::new().prefix("agent_chat_codex_").tempdir() {
                last_msg_file = Some(td.path().join("last_message.txt"));
                temp_dir = Some(td);
            }

            let is_fork = req.session_id.is_empty() && !req.fork_from_session_id.is_empty();
            let has_parent = !req.session_id.is_empty() || is_fork;
            let mut args: Vec<String> = Vec::new();
            args.push("exec".to_string());
            if !req.session_id.is_empty() {
                args.push("resume".to_string());
            } else if is_fork {
                args.push("fork".to_string());
            }
            args.push("--json".to_string());
            args.push("--skip-git-repo-check".to_string());
            if let Some(ref f) = last_msg_file {
                args.push("-o".to_string());
                args.push(f.to_string_lossy().into_owned());
            }
            if !has_parent {
                args.push("-C".to_string());
                args.push(cwd_str);
            }
            match sandbox_mode {
                "readonly" => {
                    if !has_parent {
                        args.push("-s".to_string());
                        args.push("read-only".to_string());
                    } else {
                        args.push("-c".to_string());
                        args.push("sandbox_mode=\"read-only\"".to_string());
                    }
                    // `codex exec` runs non-interactively without a TTY; local disk writes remain
                    // strictly blocked by `-s read-only`, while One's loopback MCP server is
                    // explicitly pre-approved below via `default_tools_approval_mode="approve"`
                    // so `approval_policy="never"` never cancels One Platform MCP calls.
                    args.push("-c".to_string());
                    args.push("approval_policy=\"never\"".to_string());
                }
                "auto" => {
                    args.push("--dangerously-bypass-approvals-and-sandbox".to_string());
                }
                _ => {
                    if !has_parent {
                        args.push("-s".to_string());
                        args.push("workspace-write".to_string());
                    }
                    args.push("-c".to_string());
                    args.push("approval_policy=\"never\"".to_string());
                }
            }
            if let Some(mcp) = req
                .local_ctx
                .and_then(|c| c.platform_mcp.as_ref())
                .filter(|m| !m.url.trim().is_empty() && !m.allowed_tools.is_empty())
            {
                let escaped = mcp.url.replace('\\', "\\\\").replace('"', "\\\"");
                args.push("-c".to_string());
                args.push(format!("mcp_servers.{}.url=\"{escaped}\"", mcp.server_name));
                if caps.supports_mcp_default_approval_mode {
                    args.push("-c".to_string());
                    args.push(format!(
                        "mcp_servers.{}.default_tools_approval_mode=\"approve\"",
                        mcp.server_name
                    ));
                }
            }
            if !model.is_empty() {
                args.push("-m".to_string());
                args.push(model);
            }
            if !effort.is_empty() {
                args.push("-c".to_string());
                args.push(format!("model_reasoning_effort=\"{effort}\""));
            }
            for img in images {
                args.push("-i".to_string());
                args.push(img);
            }
            if !req.session_id.is_empty() {
                args.push(req.session_id.to_string());
            } else if is_fork {
                args.push(req.fork_from_session_id.to_string());
            }
            args.push("-".to_string());

            execute_cli_invocation_controlled(
                CliInvocation {
                    provider_id: self.meta().id,
                    exe,
                    args,
                    cwd,
                    extra_env,
                    stdin_bytes: Some(req.prompt.as_bytes().to_vec()),
                    last_msg_file,
                    temp_dir,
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
