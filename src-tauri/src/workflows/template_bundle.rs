//! D25 / D26 Workflow Template Bundle Sanitized Export & Zero-Execution Import
//! (`Wave 2D — Slice 2D-3`: `A12`, `A16`, `A58`–`A63`, `A65`).
//!
//! Responsibilities:
//! 1. **Sanitized `.one-workflow.json` Export (`A59`)**:
//!    - Strips author credentials/tokens, local absolute file paths, account bindings, space IDs,
//!      local project/agent IDs, Space/Agent plugin grants, run history, session records, and active
//!      schedule rules while keeping reusable step logic, bundled Skills, sub-workflows, and
//!      declared external plugin dependencies (`plugin_id`, `version_req`, `uses`).
//!    - Computes deterministic SHA-256 content digest (`content_sha256`) so tampered imports fail closed.
//! 2. **Unified Market / Local Import Preview & One-Click Install (`A12`, `A58`, `A60`–`A63`)**:
//!    - Bridges directly into `plugins::dependencies::resolve_install_plan_in_tx` &
//!      `install_package_with_dependencies` so official market and local file imports share identical
//!      recursive dependency resolution, compatible local reuse, cycle/conflict detection, and
//!      source attribution (`"official_market"` vs `"local_file"`).
//!    - Applies receiver-side local bindings (project directories, knowledge paths, accounts, agents)
//!      without EVER triggering external tool execution or workflow runs (`external_executions_triggered == 0`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::infra::sqlite::Database;
use crate::plugins::dependencies::{
    compute_package_sha256, install_package_with_dependencies, resolve_install_plan_in_tx,
    DependencyResolutionPlan, PackageCatalogEntry, SemVer,
};
use crate::plugins::manifest::{PluginContributes, PluginDependencySpec, PluginManifest, PluginSkillEntry};
use crate::plugins::store as plugin_store;
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::time::now_epoch;
use crate::workflows::model::{WorkflowDefinition, WorkflowStep};
use crate::workflows::service::WorkflowService;
use crate::workflows::store as wf_store;

pub const TEMPLATE_BUNDLE_VERSION: u32 = 1;
pub const LOCAL_PATH_PLACEHOLDER: &str = "<LOCAL_PATH_PLACEHOLDER>";
pub const REDACTED_SECRET_PLACEHOLDER: &str = "<REDACTED_SECRET>";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequiredLocalBinding {
    /// `"plugin_account"` | `"project_directory"` | `"local_path"` | `"agent_role"`
    pub kind: String,
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub step_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SanitizationReport {
    pub stripped_account_bindings: usize,
    pub stripped_schedules: usize,
    pub stripped_history_fields: usize,
    pub stripped_project_bindings: usize,
    pub stripped_agent_bindings: usize,
    pub stripped_absolute_paths: usize,
    pub stripped_secret_patterns: usize,
    pub stripped_invocation_restrictions: usize,
}

/// Portable `.one-workflow.json` sanitized template / composite workflow package (`D25`, `A59`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTemplateBundle {
    #[serde(default = "default_bundle_version")]
    pub bundle_version: u32,
    pub bundle_id: String,
    pub version: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub categories: Vec<String>,
    pub primary_workflow_id: String,
    pub workflows: Vec<WorkflowDefinition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bundled_skills: Vec<PluginSkillEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<PluginDependencySpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_local_bindings: Vec<RequiredLocalBinding>,
    #[serde(default)]
    pub sanitization_report: SanitizationReport,
    #[serde(default)]
    pub content_sha256: String,
}

fn default_bundle_version() -> u32 {
    TEMPLATE_BUNDLE_VERSION
}

impl WorkflowTemplateBundle {
    /// Compute canonical deterministic SHA-256 over the bundle content (excluding `content_sha256`).
    pub fn compute_content_sha256(&self) -> String {
        let payload = json!({
            "bundleVersion": self.bundle_version,
            "bundleId": self.bundle_id,
            "version": self.version,
            "name": self.name,
            "description": self.description,
            "categories": self.categories,
            "primaryWorkflowId": self.primary_workflow_id,
            "workflows": self.workflows,
            "bundledSkills": self.bundled_skills,
            "dependencies": self.dependencies,
            "requiredLocalBindings": self.required_local_bindings,
        });
        let raw = canonical_json(&payload);
        let mut hasher = Sha256::new();
        hasher.update(raw.as_bytes());
        hex::encode(hasher.finalize())
    }

    /// Verify bundle version and content digest BEFORE previewing or importing (`A58`, `A60`).
    pub fn verify_integrity(&self) -> AppResult<()> {
        if self.bundle_version != TEMPLATE_BUNDLE_VERSION {
            return Err(AppError::with_detail(
                "workflow.unsupported_bundle_version",
                format!(
                    "Unsupported workflow bundle version {}; expected {}",
                    self.bundle_version, TEMPLATE_BUNDLE_VERSION
                ),
            ));
        }
        if self.workflows.is_empty() {
            return Err(AppError::validation("workflow.bundle_empty"));
        }
        let expected = self.content_sha256.trim();
        if !expected.is_empty() {
            let actual = self.compute_content_sha256();
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(AppError::with_detail(
                    "workflow.bundle_digest_mismatch",
                    format!(
                        "Workflow bundle `{}` digest mismatch (expected {}, got {}); import aborted",
                        self.bundle_id, expected, actual
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Convert this workflow bundle into a unified D26 [`PackageCatalogEntry`] so official market
    /// and local file installs share identical dependency resolution, digest verification, and
    /// source-kind recording (`A58`, `A60`, `A61`).
    pub fn to_package_catalog_entry(
        &self,
        source_kind: &str,
        source_ref: &str,
        reviewed: bool,
    ) -> PackageCatalogEntry {
        let manifest = PluginManifest {
            manifest_version: 1,
            id: self.bundle_id.clone(),
            version: self.version.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            categories: if self.categories.is_empty() {
                vec!["workflow".to_string()]
            } else {
                self.categories.clone()
            },
            contributes: PluginContributes {
                skills: self.bundled_skills.clone(),
                mcp_runtime: None,
                workflows: self.workflows.iter().map(|w| w.id.clone()).collect(),
            },
            capabilities: Vec::new(),
            dependencies: self.dependencies.clone(),
        };
        let sha = compute_package_sha256(&manifest, &self.workflows);
        PackageCatalogEntry {
            plugin_id: self.bundle_id.clone(),
            version: self.version.clone(),
            source_kind: source_kind.to_string(),
            source_ref: source_ref.to_string(),
            reviewed,
            expected_sha256: sha,
            manifest,
            changelog: None,
            bundled_workflows: self.workflows.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportWorkflowTemplateInput {
    #[serde(default)]
    pub space_id: Option<String>,
    pub workflow_id: String,
    #[serde(default)]
    pub bundle_id: Option<String>,
    #[serde(default)]
    pub bundle_version: Option<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    /// Include in-space sub-workflows referenced by `kind == "workflow"` steps (default `true`).
    #[serde(default = "default_true")]
    pub include_subworkflows: bool,
    /// Optional author-authored Skills to ship inside the bundle (`A59`, `A61`).
    #[serde(default)]
    pub bundled_skills: Vec<PluginSkillEntry>,
    /// Optional explicit dependency version requirement overrides (`plugin_id -> version_req`).
    #[serde(default)]
    pub dependency_version_overrides: BTreeMap<String, String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiverLocalBindings {
    /// Receiver's per-plugin account profile bindings (`plugin_id -> account_profile_id`).
    #[serde(default)]
    pub account_bindings: BTreeMap<String, String>,
    /// Receiver's local project IDs mapped by step ID (`step_id -> local_workspace_id`).
    #[serde(default)]
    pub project_bindings: BTreeMap<String, String>,
    /// Receiver's local agent IDs mapped by step ID (`step_id -> local_agent_id`).
    #[serde(default)]
    pub agent_bindings: BTreeMap<String, String>,
    /// Replacement local knowledge/data directory path substituted for `<LOCAL_PATH_PLACEHOLDER>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_data_dir: Option<String>,
    /// Optional override for the imported primary workflow name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_name_override: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewTemplateImportInput {
    pub bundle: WorkflowTemplateBundle,
    /// `"local_file"` | `"official_market"`
    #[serde(default = "default_local_file_source")]
    pub source_kind: String,
    #[serde(default)]
    pub source_ref: String,
    #[serde(default)]
    pub reviewed: bool,
    #[serde(default)]
    pub catalog: Vec<PackageCatalogEntry>,
    #[serde(default)]
    pub extra_local_packages: Vec<PackageCatalogEntry>,
}

fn default_local_file_source() -> String {
    "local_file".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateImportPreview {
    pub bundle_id: String,
    pub bundle_version: String,
    pub source_kind: String,
    pub dependency_plan: DependencyResolutionPlan,
    pub required_local_bindings: Vec<RequiredLocalBinding>,
    pub can_import: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportTemplateBundleInput {
    #[serde(default)]
    pub space_id: Option<String>,
    pub bundle: WorkflowTemplateBundle,
    /// `"local_file"` | `"official_market"`
    #[serde(default = "default_local_file_source")]
    pub source_kind: String,
    #[serde(default)]
    pub source_ref: String,
    #[serde(default)]
    pub reviewed: bool,
    #[serde(default)]
    pub catalog: Vec<PackageCatalogEntry>,
    #[serde(default)]
    pub extra_local_packages: Vec<PackageCatalogEntry>,
    #[serde(default)]
    pub bindings: ReceiverLocalBindings,
    #[serde(default = "default_true")]
    pub enable_plugins_in_space: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportTemplateBundleResult {
    pub bundle_id: String,
    pub bundle_version: String,
    pub source_kind: String,
    pub source_ref: String,
    pub primary_workflow_id: String,
    pub imported_workflow_ids: Vec<String>,
    pub installed_plugins: Vec<String>,
    pub reused_plugins: Vec<String>,
    pub remaining_unbound_items: Vec<RequiredLocalBinding>,
    /// Strictly `0` — importing a template NEVER runs external tools or starts workflow runs!
    pub external_executions_triggered: usize,
}

// ============================================================================
// Export Implementation (`A59`)
// ============================================================================

/// Export a sanitized, portable `.one-workflow.json` [`WorkflowTemplateBundle`] from `space_id`.
/// Automatically strips credentials, local paths, account bindings, Space/Agent grants, run history,
/// and enabled schedule rules while keeping reusable logic, Skills, and dependency declarations (`A59`).
pub fn export_workflow_template_bundle(
    workflows: &WorkflowService,
    db: &Database,
    input: ExportWorkflowTemplateInput,
) -> AppResult<WorkflowTemplateBundle> {
    let space_id = workflows.resolve_space_id(input.space_id.as_deref())?;
    let root_wf_id = input.workflow_id.trim();
    if root_wf_id.is_empty() {
        return Err(AppError::validation("workflow.export_id_empty"));
    }

    let (raw_wfs, installed_plugins) = db.read_snapshot(|conn| {
        let root = wf_store::get_workflow_in_tx(conn, &space_id, root_wf_id)?.ok_or_else(|| {
            AppError::with_detail(
                "workflow.not_found",
                format!("Workflow `{root_wf_id}` not found in space `{space_id}`"),
            )
        })?;
        let mut collected = vec![root.clone()];
        let mut seen = HashSet::from([root.id.clone()]);
        if input.include_subworkflows {
            let mut queue = collect_subworkflow_ids(&root.steps);
            while let Some(sub_id) = queue.pop() {
                if !seen.insert(sub_id.clone()) {
                    continue;
                }
                if let Some(sub_wf) = wf_store::get_workflow_in_tx(conn, &space_id, &sub_id)? {
                    queue.extend(collect_subworkflow_ids(&sub_wf.steps));
                    collected.push(sub_wf);
                }
            }
        }
        let plugins: HashMap<String, String> = plugin_store::list_plugins_in_tx(conn)?
            .into_iter()
            .map(|p| (p.plugin_id, p.version))
            .collect();
        Ok((collected, plugins))
    })?;

    let mut report = SanitizationReport::default();
    let mut dep_caps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut binding_map: BTreeMap<(String, String), RequiredLocalBinding> = BTreeMap::new();
    let bundled_skill_ids: HashSet<String> = input
        .bundled_skills
        .iter()
        .map(|s| s.id.clone())
        .collect();

    let mut sanitized_wfs = Vec::with_capacity(raw_wfs.len());
    for wf in raw_wfs {
        let sanitized = sanitize_workflow_for_export(
            wf,
            &bundled_skill_ids,
            &mut report,
            &mut dep_caps,
            &mut binding_map,
        );
        sanitized_wfs.push(sanitized);
    }

    // Sanitize bundled skills too (scrub any author paths or accidental secret tokens)
    let mut clean_skills = Vec::with_capacity(input.bundled_skills.len());
    for mut sk in input.bundled_skills {
        sk.description = scrub_text(&sk.description, &mut report, None, &mut binding_map);
        sk.instructions = scrub_text(&sk.instructions, &mut report, None, &mut binding_map);
        clean_skills.push(sk);
    }

    // Build deterministic `PluginDependencySpec` list from discovered `tool_source` / external Skills
    let mut dependencies = Vec::new();
    for (plugin_id, uses_set) in dep_caps {
        let ver_req = input
            .dependency_version_overrides
            .get(&plugin_id)
            .cloned()
            .or_else(|| {
                installed_plugins
                    .get(&plugin_id)
                    .and_then(|v| SemVer::parse(v).ok())
                    .map(|sv| format!("^{}.{}.0", sv.major, sv.minor))
            })
            .or_else(|| Some("*".to_string()));
        dependencies.push(PluginDependencySpec {
            plugin_id: plugin_id.clone(),
            version_req: ver_req,
            optional: false,
            uses: uses_set.into_iter().collect(),
        });
        binding_map
            .entry(("plugin_account".to_string(), plugin_id.clone()))
            .or_insert_with(|| RequiredLocalBinding {
                kind: "plugin_account".to_string(),
                key: plugin_id.clone(),
                label: format!("为插件 `{plugin_id}` 绑定本机账号/配置"),
                step_ids: Vec::new(),
            });
    }

    let primary = &sanitized_wfs[0];
    let bundle_id = input
        .bundle_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| sanitize_bundle_id(&primary.id));
    let version = input
        .bundle_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("1.0.0")
        .to_string();
    let _ = SemVer::parse(&version)?;

    let mut bundle = WorkflowTemplateBundle {
        bundle_version: TEMPLATE_BUNDLE_VERSION,
        bundle_id,
        version,
        name: primary.name.clone(),
        description: primary.description.clone(),
        categories: if input.categories.is_empty() {
            vec!["workflow".to_string()]
        } else {
            input.categories
        },
        primary_workflow_id: primary.id.clone(),
        workflows: sanitized_wfs,
        bundled_skills: clean_skills,
        dependencies,
        required_local_bindings: binding_map.into_values().collect(),
        sanitization_report: report,
        content_sha256: String::new(),
    };
    bundle.content_sha256 = bundle.compute_content_sha256();
    Ok(bundle)
}

// ============================================================================
// Import Preview & Zero-Execution Import (`A12`, `A58`, `A60`–`A63`, `A65`)
// ============================================================================

/// Read-only preview of importing a `.one-workflow.json` bundle (`A12`, `A60`, `A61`, `A62`, `A65`).
pub fn preview_template_bundle_import(
    db: &Database,
    input: PreviewTemplateImportInput,
) -> AppResult<TemplateImportPreview> {
    input.bundle.verify_integrity()?;
    let source_ref = if input.source_ref.trim().is_empty() {
        format!("{}://{}", input.source_kind, input.bundle.bundle_id)
    } else {
        input.source_ref.trim().to_string()
    };
    let root_entry =
        input
            .bundle
            .to_package_catalog_entry(&input.source_kind, &source_ref, input.reviewed);
    let plan = db.read_snapshot(|conn| {
        resolve_install_plan_in_tx(conn, &root_entry, &input.catalog, &input.extra_local_packages)
    })?;
    let can_import = plan.can_install;
    Ok(TemplateImportPreview {
        bundle_id: input.bundle.bundle_id,
        bundle_version: input.bundle.version,
        source_kind: input.source_kind,
        dependency_plan: plan,
        required_local_bindings: input.bundle.required_local_bindings,
        can_import,
    })
}

/// Import a `.one-workflow.json` bundle into `target_space_id` with atomic D26 dependency resolution
/// and receiver local bindings — strictly triggering **0** external executions (`A12`, `A60`–`A63`).
pub fn import_template_bundle(
    workflows: &WorkflowService,
    db: &Database,
    input: ImportTemplateBundleInput,
) -> AppResult<ImportTemplateBundleResult> {
    input.bundle.verify_integrity()?;
    let target_space = workflows.resolve_space_id(input.space_id.as_deref())?;
    let source_ref = if input.source_ref.trim().is_empty() {
        format!("{}://{}", input.source_kind, input.bundle.bundle_id)
    } else {
        input.source_ref.trim().to_string()
    };

    // 1. Install bundle plugin + missing dependencies atomically (reusing compatible local plugins!)
    let root_entry =
        input
            .bundle
            .to_package_catalog_entry(&input.source_kind, &source_ref, input.reviewed);
    let install_res = install_package_with_dependencies(
        db,
        &target_space,
        &root_entry,
        &input.catalog,
        &input.extra_local_packages,
        input.enable_plugins_in_space,
        None,
    )?;

    // 2. Allocate fresh workflow IDs for receiver's space (remapping internal bundled sub-workflow links!)
    let mut id_remap: HashMap<String, String> = HashMap::new();
    for wf in &input.bundle.workflows {
        let new_id = uid("wf");
        id_remap.insert(wf.id.clone(), new_id);
    }

    let now_ms = (now_epoch() * 1000.0) as i64;
    let mut imported_ids = Vec::with_capacity(input.bundle.workflows.len());
    let mut primary_new_id = String::new();

    // Save sub-workflows first, primary workflow last (or any order since compiler only checks syntax)
    for (idx, template_wf) in input.bundle.workflows.iter().enumerate() {
        let new_id = id_remap
            .get(&template_wf.id)
            .cloned()
            .unwrap_or_else(|| uid("wf"));
        let is_primary =
            template_wf.id == input.bundle.primary_workflow_id || (idx == 0 && primary_new_id.is_empty());
        if is_primary {
            primary_new_id = new_id.clone();
        }

        let mut steps = template_wf.steps.clone();
        apply_receiver_bindings_to_steps(&mut steps, &input.bindings, &id_remap);

        let name = if is_primary {
            input
                .bindings
                .workflow_name_override
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| template_wf.name.clone())
        } else {
            template_wf.name.clone()
        };
        let description = replace_local_path_placeholder(
            &template_wf.description,
            input.bindings.local_data_dir.as_deref(),
        );

        let materialized = WorkflowDefinition {
            id: new_id.clone(),
            space_id: target_space.clone(),
            name,
            description,
            icon: template_wf.icon.clone(),
            tag: "手动 / 对话".to_string(),
            lifecycle: Some("ready".to_string()),
            version: 1,
            // Imported templates NEVER enable schedules or carry author history!
            schedule_enabled: false,
            schedule_summary: None,
            chat_callable: template_wf.chat_callable,
            harness_policy: template_wf.harness_policy.clone(),
            harness_config: template_wf.harness_config.clone(),
            recovery_policy: template_wf.recovery_policy.clone(),
            invocation_restriction: None,
            account_bindings: input.bindings.account_bindings.clone(),
            source_template_id: Some(format!("{}:{}", input.bundle.bundle_id, input.bundle.version)),
            steps,
            last_run_summary: None,
            last_run_tone: None,
            updated_at: now_ms,
        };
        let saved = workflows.save_workflow(materialized)?;
        imported_ids.push(saved.id);
    }

    // Compute remaining unbound local requirements for receiver checklist (`A60`)
    let remaining_unbound: Vec<RequiredLocalBinding> = input
        .bundle
        .required_local_bindings
        .into_iter()
        .filter(|req| match req.kind.as_str() {
            "plugin_account" => !input.bindings.account_bindings.contains_key(&req.key),
            "project_directory" => !req
                .step_ids
                .iter()
                .all(|sid| input.bindings.project_bindings.contains_key(sid)),
            "agent_role" => !req
                .step_ids
                .iter()
                .all(|sid| input.bindings.agent_bindings.contains_key(sid)),
            "local_path" => input
                .bindings
                .local_data_dir
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty(),
            _ => true,
        })
        .collect();

    Ok(ImportTemplateBundleResult {
        bundle_id: input.bundle.bundle_id,
        bundle_version: input.bundle.version,
        source_kind: input.source_kind,
        source_ref,
        primary_workflow_id: primary_new_id,
        imported_workflow_ids: imported_ids,
        installed_plugins: install_res.installed_plugins,
        reused_plugins: install_res.reused_plugins,
        remaining_unbound_items: remaining_unbound,
        external_executions_triggered: 0,
    })
}

// ============================================================================
// Deep Sanitization & Receiver Binding Helpers
// ============================================================================

fn sanitize_workflow_for_export(
    mut wf: WorkflowDefinition,
    bundled_skill_ids: &HashSet<String>,
    report: &mut SanitizationReport,
    dep_caps: &mut BTreeMap<String, BTreeSet<String>>,
    binding_map: &mut BTreeMap<(String, String), RequiredLocalBinding>,
) -> WorkflowDefinition {
    report.stripped_account_bindings += wf.account_bindings.len();
    wf.account_bindings.clear();

    if wf.schedule_enabled || wf.schedule_summary.is_some() {
        report.stripped_schedules += 1;
    }
    wf.schedule_enabled = false;
    wf.schedule_summary = None;

    if wf.last_run_summary.is_some() || wf.last_run_tone.is_some() {
        report.stripped_history_fields += 1;
    }
    wf.last_run_summary = None;
    wf.last_run_tone = None;
    wf.updated_at = 0;

    if wf.invocation_restriction.is_some() {
        report.stripped_invocation_restrictions += 1;
    }
    wf.invocation_restriction = None;
    wf.source_template_id = None;
    wf.space_id = String::new();
    wf.version = 1;
    wf.tag = "模板".to_string();
    wf.description = scrub_text(&wf.description, report, None, binding_map);

    sanitize_steps_for_export(
        &mut wf.steps,
        bundled_skill_ids,
        report,
        dep_caps,
        binding_map,
    );
    wf
}

fn sanitize_steps_for_export(
    steps: &mut [WorkflowStep],
    bundled_skill_ids: &HashSet<String>,
    report: &mut SanitizationReport,
    dep_caps: &mut BTreeMap<String, BTreeSet<String>>,
    binding_map: &mut BTreeMap<(String, String), RequiredLocalBinding>,
) {
    for step in steps {
        step.subtitle = scrub_text(&step.subtitle, report, Some(&step.id), binding_map);
        if let Some(ref p) = step.prompt {
            step.prompt = Some(scrub_text(p, report, Some(&step.id), binding_map));
        }
        if let Some(ref hint) = step.input_hint {
            step.input_hint = Some(scrub_text(hint, report, Some(&step.id), binding_map));
        }

        // Strip author's local project & agent IDs, replacing with receiver binding requirements
        if step
            .delegate_project_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            report.stripped_project_bindings += 1;
            step.delegate_project_id = None;
            let entry = binding_map
                .entry(("project_directory".to_string(), step.id.clone()))
                .or_insert_with(|| RequiredLocalBinding {
                    kind: "project_directory".to_string(),
                    key: step.id.clone(),
                    label: format!("为步骤「{}」绑定本机项目目录", step.title),
                    step_ids: Vec::new(),
                });
            if !entry.step_ids.contains(&step.id) {
                entry.step_ids.push(step.id.clone());
            }
        }
        if step
            .delegate_agent_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            report.stripped_agent_bindings += 1;
            step.delegate_agent_id = None;
            let entry = binding_map
                .entry(("agent_role".to_string(), step.id.clone()))
                .or_insert_with(|| RequiredLocalBinding {
                    kind: "agent_role".to_string(),
                    key: step.id.clone(),
                    label: format!("为步骤「{}」选择本机负责角色", step.title),
                    step_ids: Vec::new(),
                });
            if !entry.step_ids.contains(&step.id) {
                entry.step_ids.push(step.id.clone());
            }
        }

        // Extract external plugin dependency + capability ID from `tool_source`
        if let Some(ref ts) = step.tool_source {
            let trimmed = ts.trim();
            if let Some((pid, cap_name)) = trimmed.split_once(':') {
                let p = pid.trim();
                let c = cap_name.trim();
                if !p.is_empty() && p != "builtin" {
                    let set = dep_caps.entry(p.to_string()).or_default();
                    if !c.is_empty() {
                        set.insert(trimmed.to_string());
                    }
                }
            }
        }

        // Extract external plugin Skill dependencies (excluding skills bundled inside this package)
        if let Some(ref skills) = step.attached_skills {
            for sk in skills {
                let trimmed = sk.trim();
                if bundled_skill_ids.contains(trimmed) {
                    continue;
                }
                if let Some((pid, _)) = trimmed.split_once(':') {
                    let p = pid.trim();
                    if !p.is_empty() && p != "builtin" && !bundled_skill_ids.contains(trimmed) {
                        dep_caps
                            .entry(p.to_string())
                            .or_default()
                            .insert(trimmed.to_string());
                    }
                }
            }
        }

        if let Some(ref mut routes) = step.routes {
            for r in routes {
                r.condition_text = scrub_text(&r.condition_text, report, Some(&step.id), binding_map);
                sanitize_steps_for_export(
                    &mut r.steps,
                    bundled_skill_ids,
                    report,
                    dep_caps,
                    binding_map,
                );
            }
        }
        if let Some(ref mut lanes) = step.parallel_branches {
            for lane in lanes {
                sanitize_steps_for_export(
                    &mut lane.steps,
                    bundled_skill_ids,
                    report,
                    dep_caps,
                    binding_map,
                );
            }
        }
    }
}

fn scrub_text(
    raw: &str,
    report: &mut SanitizationReport,
    step_id: Option<&str>,
    binding_map: &mut BTreeMap<(String, String), RequiredLocalBinding>,
) -> String {
    if raw.trim().is_empty() {
        return raw.to_string();
    }
    let mut text = raw.to_string();

    // 1. Scrub secret / API key / Bearer token patterns FIRST
    let secret_re = secret_regex();
    let secret_hits = secret_re.find_iter(&text).count();
    if secret_hits > 0 {
        report.stripped_secret_patterns += secret_hits;
        text = secret_re
            .replace_all(&text, REDACTED_SECRET_PLACEHOLDER)
            .into_owned();
    }

    // 2. Scrub Unix & Windows absolute local file paths
    let path_re = local_path_regex();
    let path_hits = path_re.find_iter(&text).count();
    if path_hits > 0 {
        report.stripped_absolute_paths += path_hits;
        text = path_re
            .replace_all(&text, LOCAL_PATH_PLACEHOLDER)
            .into_owned();
        let entry = binding_map
            .entry(("local_path".to_string(), "local_data_dir".to_string()))
            .or_insert_with(|| RequiredLocalBinding {
                kind: "local_path".to_string(),
                key: "local_data_dir".to_string(),
                label: "绑定本机资料库或导出目录路径".to_string(),
                step_ids: Vec::new(),
            });
        if let Some(sid) = step_id {
            if !entry.step_ids.iter().any(|s| s == sid) {
                entry.step_ids.push(sid.to_string());
            }
        }
    }

    text
}

fn secret_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)(?:Bearer\s+[A-Za-z0-9._\-]{8,}|(?:sk|pk|ghp|gho|xoxb|xoxp|pat)_[A-Za-z0-9_\-]{8,}|sk-[A-Za-z0-9_\-]{12,}|(?:api_key|access_token|secret|password|token)\s*[:=]\s*[^\s,;'"\)\]]+)"#,
        )
        .expect("valid secret regex")
    })
}

fn local_path_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?:(?:/Users|/home|/Volumes|/private/var|/var/folders|/opt/local)/[^\s,;'"`<>()\[\]{}，。；：！？]+|[A-Za-z]:\\(?:Users|Documents|Projects|Work|Data)\\[^\s,;'"`<>()\[\]{}，。；：！？]+)"#,
        )
        .expect("valid local path regex")
    })
}

fn apply_receiver_bindings_to_steps(
    steps: &mut [WorkflowStep],
    bindings: &ReceiverLocalBindings,
    id_remap: &HashMap<String, String>,
) {
    for step in steps {
        step.subtitle =
            replace_local_path_placeholder(&step.subtitle, bindings.local_data_dir.as_deref());
        if let Some(ref p) = step.prompt {
            step.prompt = Some(replace_local_path_placeholder(
                p,
                bindings.local_data_dir.as_deref(),
            ));
        }
        if let Some(ref h) = step.input_hint {
            step.input_hint = Some(replace_local_path_placeholder(
                h,
                bindings.local_data_dir.as_deref(),
            ));
        }
        if let Some(proj) = bindings.project_bindings.get(&step.id) {
            step.delegate_project_id = Some(proj.clone());
        }
        if let Some(agent) = bindings.agent_bindings.get(&step.id) {
            step.delegate_agent_id = Some(agent.clone());
        }
        if step.kind == "workflow" {
            if let Some(ref old_target) = step.target_workflow_id {
                if let Some(remapped) = id_remap.get(old_target) {
                    step.target_workflow_id = Some(remapped.clone());
                }
            }
        }
        if let Some(ref mut routes) = step.routes {
            for r in routes {
                apply_receiver_bindings_to_steps(&mut r.steps, bindings, id_remap);
            }
        }
        if let Some(ref mut lanes) = step.parallel_branches {
            for l in lanes {
                apply_receiver_bindings_to_steps(&mut l.steps, bindings, id_remap);
            }
        }
    }
}

fn replace_local_path_placeholder(raw: &str, local_dir: Option<&str>) -> String {
    let Some(dir) = local_dir.map(str::trim).filter(|s| !s.is_empty()) else {
        return raw.to_string();
    };
    raw.replace(LOCAL_PATH_PLACEHOLDER, dir)
}

fn collect_subworkflow_ids(steps: &[WorkflowStep]) -> Vec<String> {
    let mut out = Vec::new();
    for s in steps {
        if s.kind == "workflow" {
            if let Some(ref tid) = s.target_workflow_id {
                let clean = tid.trim();
                if !clean.is_empty() {
                    out.push(clean.to_string());
                }
            }
        }
        if let Some(ref routes) = s.routes {
            for r in routes {
                out.extend(collect_subworkflow_ids(&r.steps));
            }
        }
        if let Some(ref lanes) = s.parallel_branches {
            for l in lanes {
                out.extend(collect_subworkflow_ids(&l.steps));
            }
        }
    }
    out
}

fn sanitize_bundle_id(raw: &str) -> String {
    let clean: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = clean.trim_matches('-');
    if trimmed.is_empty() {
        format!("tpl.{}", uid("wf"))
    } else {
        format!("tpl.{trimmed}")
    }
}

fn canonical_json(val: &Value) -> String {
    match val {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = String::from("{");
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push(':');
                if let Some(v) = map.get(*k) {
                    out.push_str(&canonical_json(v));
                }
            }
            out.push('}');
            out
        }
        Value::Array(arr) => {
            let mut out = String::from("[");
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json(item));
            }
            out.push(']');
            out
        }
        _ => serde_json::to_string(val).unwrap_or_else(|_| "null".to_string()),
    }
}
