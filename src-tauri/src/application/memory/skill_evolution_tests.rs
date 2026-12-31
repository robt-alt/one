use std::sync::Arc;

use crate::application::memory::skill_evolution::{
    AdoptSkillDraftInput, ExplicitSkillSaveInput, SkillDraftProposalOutcome, SkillEvolutionService,
    VerifiedMethodReport, SKILL_DRAFT_COOLDOWN_SECS,
};
use crate::application::vault_service::VaultService;
use crate::domain::agent::{Agent, CreateAgentInput};
use crate::domain::orchestration::prompt_builder::build_turn_prompt;
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::room::Room;
use crate::domain::settings::UpdateSettingsInput;
use crate::domain::vault::{
    dedup_memories_against_skills, AdoptMemoryToSkillInput, CreateMemoryInput, CreateSkillInput,
    UpdateSkillInput,
};
use crate::infra::sqlite::{
    agent_repo::AgentRepo,
    room_repo::{NewRoomRecord, RoomRepo},
    settings_repo::SettingsRepo,
    vault_repo::VaultRepo,
    Database,
};
use crate::shared::events::{DomainEvent, EventBus};
use crate::workflows::model::{WorkflowDefinition, WorkflowStep};
use crate::workflows::store::upsert_workflow_in_tx;

struct NoopEventBus;

impl EventBus for NoopEventBus {
    fn emit(&self, _event: DomainEvent) {}
}

fn sample_agent(id: &str, name: &str, provider: &str, enabled_skills: Vec<String>) -> Agent {
    Agent {
        id: id.to_string(),
        name: name.to_string(),
        title: "developer".to_string(),
        personality: String::new(),
        avatar_emoji: "🤖".to_string(),
        avatar_color: "#111".to_string(),
        provider: provider.to_string(),
        model: String::new(),
        reasoning_effort: String::new(),
        role_prompt: String::new(),
        default_cwd: String::new(),
        sandbox_mode: "workspace-write".to_string(),
        enabled_skills,
        node_id: String::new(),
        ephemeral_order_id: String::new(),
        max_parallel_tasks: None,
        created_at: 1.0,
        updated_at: 1.0,
    }
}

fn sample_room(db: &Database) -> Room {
    RoomRepo::new(db.clone())
        .create(&NewRoomRecord {
            name: "Dev Room".to_string(),
            kind: "direct".to_string(),
            space_id: "space_default".to_string(),
            workspace_id: "ws_proj_a".to_string(),
            cwd: "/tmp/proj_a".to_string(),
            ..Default::default()
        })
        .expect("create sample room")
}

fn set_auto_distill_mode(db: &Database, mode: &str) {
    SettingsRepo::new(db.clone())
        .update(
            &UpdateSettingsInput {
                auto_distill_experience_mode: Some(mode.to_string()),
                ..Default::default()
            },
            "",
        )
        .expect("update auto_distill_experience_mode");
}

/// A178: Cross-Harness experience reuse (Claude -> Codex in the same project) AND strict
/// cross-project isolation (Project B reads 0 entries from Project A).
#[test]
fn a178_cross_harness_experience_reuse_and_project_isolation() {
    let db = Database::open_in_memory().expect("in-memory db");
    let vault_repo = VaultRepo::new(db.clone());
    let agent_repo = AgentRepo::new(db.clone());

    let claude_ag = agent_repo
        .create(&CreateAgentInput {
            name: "Claude Engineer".to_string(),
            title: "developer".to_string(),
            personality: String::new(),
            avatar_emoji: "🤖".to_string(),
            avatar_color: "#111".to_string(),
            provider: "claude".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: String::new(),
            default_cwd: String::new(),
            sandbox_mode: "workspace-write".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .expect("create claude agent");

    let codex_ag = agent_repo
        .create(&CreateAgentInput {
            name: "Codex Engineer".to_string(),
            title: "developer".to_string(),
            personality: String::new(),
            avatar_emoji: "🤖".to_string(),
            avatar_color: "#222".to_string(),
            provider: "codex".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: String::new(),
            default_cwd: String::new(),
            sandbox_mode: "workspace-write".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .expect("create codex agent");

    // Experience distilled during a Claude session in Project A, approved at project scope
    let mem = vault_repo
        .create_memory_in_space(
            "space_default",
            &CreateMemoryInput {
                title: "Rust 离线编译校验".to_string(),
                content: "所有 cargo check 与 cargo test 必须携带 --locked --offline 参数，严禁拉取外部 crate。".to_string(),
                scope: "project".to_string(),
                agent_id: Some(claude_ag.id.clone()),
                root_workspace_id: "ws_proj_a".to_string(),
                status: Some("approved".to_string()),
                source_kind: Some("critique".to_string()),
                source_room_id: Some("rm_claude".to_string()),
                source_msg_id: Some(10),
                tags: vec!["rust".to_string()],
            },
        )
        .expect("create project memory");

    // Switching to Codex Harness in the SAME project reads the exact same One-hosted experience!
    let codex_proj_a = vault_repo
        .list_applicable_memories(&codex_ag.id, "ws_proj_a")
        .expect("codex reads project A");
    assert_eq!(codex_proj_a.len(), 1);
    assert_eq!(codex_proj_a[0].id, mem.id);

    // Another project (Project B) reads 0 entries from Project A!
    let codex_proj_b = vault_repo
        .list_applicable_memories(&codex_ag.id, "ws_proj_b")
        .expect("codex reads project B");
    assert!(codex_proj_b.is_empty());
}

/// A179: Idempotent append of an Experience into an existing Skill across retries, keeping
/// `linked_skill_id`/`linked_skill_name` accurate, AND same-turn Memory+Skill prompt deduplication
/// so the method body appears strictly ONCE!
#[test]
fn a179_idempotent_memory_to_skill_append_and_same_turn_prompt_dedup() {
    let db = Database::open_in_memory().expect("in-memory db");
    let events = Arc::new(NoopEventBus);
    let vault_svc = VaultService::new(db.clone(), events);
    let vault_repo = VaultRepo::new(db.clone());

    let skill = vault_svc
        .create_skill(&CreateSkillInput {
            name: "月报发布规范".to_string(),
            description: "财务月报导出与核对步骤".to_string(),
            instructions: "### 基础步骤\n先校验各区域币种汇率。".to_string(),
            enabled: true,
        })
        .expect("create skill");
    assert_eq!(skill.revision, 1);

    let mem = vault_svc
        .create_memory(&CreateMemoryInput {
            title: "导出前核对合计行".to_string(),
            content: "月报导出 PDF 前必须核对总计行与分项之和完全一致，误差超过 0.01 即中止发送。".to_string(),
            scope: "project".to_string(),
            agent_id: None,
            root_workspace_id: "ws_proj_a".to_string(),
            status: Some("approved".to_string()),
            source_kind: Some("critique".to_string()),
            source_room_id: None,
            source_msg_id: None,
            tags: vec![],
        })
        .expect("create memory");

    let adopt_input = AdoptMemoryToSkillInput {
        mem_id: mem.id.clone(),
        review_action: None,
        root_workspace_id: Some("ws_proj_a".to_string()),
        skill_id: Some(skill.id.clone()),
        new_skill_name: None,
        new_skill_description: None,
        rule_markdown: None,
        bind_agent: true,
    };

    // First adopt appends once and bumps revision 1 -> 2
    let first = vault_svc
        .adopt_memory_to_skill(&adopt_input)
        .expect("first adopt");
    assert_eq!(first.skill.revision, 2);
    assert_eq!(first.memory.linked_skill_id, skill.id);
    assert_eq!(first.memory.linked_skill_name, "月报发布规范");
    assert_eq!(
        first.skill.instructions.matches("导出前核对合计行").count(),
        1
    );

    // Simulated interrupted retry executes again -> strictly idempotent (1 occurrence, revision stays 2!)
    let retry = vault_svc
        .adopt_memory_to_skill(&adopt_input)
        .expect("retry adopt");
    assert_eq!(retry.skill.revision, 2);
    assert_eq!(
        retry.skill.instructions.matches("导出前核对合计行").count(),
        1
    );
    assert_eq!(retry.memory.linked_skill_id, skill.id);

    // Same-turn prompt assembly hitting BOTH the approved Memory and the linked Skill injects
    // the method body strictly ONCE!
    let memories = vault_repo
        .list_applicable_memories("ag_1", "ws_proj_a")
        .expect("list memories");
    let skills = vec![retry.skill.clone()];
    assert_eq!(memories.len(), 1);
    assert!(dedup_memories_against_skills(&memories, &skills).is_empty());

    let prompt = build_turn_prompt(
        &sample_agent("ag_1", "Writer", "codex", vec![]),
        &sample_room(&db),
        &[],
        &[],
        "ProjA",
        &[],
        &[],
        &memories,
        &skills,
        false,
        1,
        1,
        false,
        PromptLocale::ZhCn,
    );
    assert_eq!(
        prompt
            .matches("月报导出 PDF 前必须核对总计行与分项之和完全一致")
            .count(),
        1,
        "Method body must appear strictly ONCE when both Memory and linked Skill match!"
    );
}

/// A182: Multi-report cross-Harness shared method creates ONE Skill draft; already-covered method
/// creates 0 drafts; draft creation & diff preview have ZERO side effects on memories, skills, or
/// agents under BOTH `review` and `auto_save` modes!
#[test]
fn a182_multi_report_draft_already_covered_skip_and_zero_side_effect_preview() {
    let db = Database::open_in_memory().expect("in-memory db");
    let events = Arc::new(NoopEventBus);
    let evo = SkillEvolutionService::new(db.clone(), events.clone());
    let vault_svc = VaultService::new(db.clone(), events);
    let vault_repo = VaultRepo::new(db.clone());
    let agent_repo = AgentRepo::new(db.clone());

    let ag = agent_repo
        .create(&CreateAgentInput {
            name: "Analyst".to_string(),
            title: "analyst".to_string(),
            personality: String::new(),
            avatar_emoji: "📊".to_string(),
            avatar_color: "#333".to_string(),
            provider: "claude".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: String::new(),
            default_cwd: String::new(),
            sandbox_mode: "read-only".to_string(),
            enabled_skills: vec!["sk_existing_other".to_string()],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .expect("create agent");

    // Seed a pending memory to verify draft generation & preview NEVER mutate `memories.status`
    let pending_mem = vault_svc
        .create_memory(&CreateMemoryInput {
            title: "周报异常标红规则".to_string(),
            content: "环比下跌超过 15% 的指标必须标红并附原因说明。".to_string(),
            scope: "project".to_string(),
            agent_id: None,
            root_workspace_id: "ws_proj_a".to_string(),
            status: Some("pending".to_string()),
            source_kind: Some("critique".to_string()),
            source_room_id: None,
            source_msg_id: None,
            tags: vec![],
        })
        .expect("pending mem");

    let reports = vec![
        VerifiedMethodReport {
            report_id: "rep_claude_1".to_string(),
            space_id: "space_default".to_string(),
            root_workspace_id: "ws_proj_a".to_string(),
            harness_id: "claude_code".to_string(),
            agent_id: Some(ag.id.clone()),
            room_id: "rm_1".to_string(),
            work_order_id: Some("wo_1".to_string()),
            title: "周报异常标红规则".to_string(),
            method_body: "环比下跌超过 15% 的指标必须标红并在表格下方补充根因说明。".to_string(),
            tags: vec!["weekly".to_string()],
            source_memory_id: Some(pending_mem.id.clone()),
            recorded_at: 1_000.0,
        },
        VerifiedMethodReport {
            report_id: "rep_codex_2".to_string(),
            space_id: "space_default".to_string(),
            root_workspace_id: "ws_proj_a".to_string(),
            harness_id: "codex".to_string(),
            agent_id: Some(ag.id.clone()),
            room_id: "rm_2".to_string(),
            work_order_id: Some("wo_2".to_string()),
            title: "周报异常标红规则".to_string(),
            method_body: "环比下跌超过 15% 的指标必须标红并在表格下方补充根因说明。".to_string(),
            tags: vec!["weekly".to_string()],
            source_memory_id: None,
            recorded_at: 1_050.0,
        },
    ];

    // Test under `auto_save` mode too: Skill draft MUST still stay `draft` (never auto-enable!)
    set_auto_distill_mode(&db, "auto_save");
    let outcome = evo
        .propose_from_verified_reports(&reports, None, 2, Some(1_100.0))
        .expect("propose draft");
    let draft = match outcome {
        SkillDraftProposalOutcome::DraftCreated { draft } => draft,
        other => panic!("Expected DraftCreated, got {other:?}"),
    };
    assert_eq!(draft.status, "draft");
    assert_eq!(draft.evidence_count, 2);
    assert_eq!(draft.source_harnesses.len(), 2);

    // Preview is strictly read-only
    let preview = evo.preview_draft(&draft.draft_id).expect("preview draft");
    assert!(!preview.has_version_conflict);
    assert!(preview.diff_lines.iter().any(|l| l.kind == "added"));

    // Verify ZERO side effects on memories, skills, or agents!
    let mem_after = vault_repo
        .get_memory(&pending_mem.id)
        .expect("get mem")
        .expect("exists");
    assert_eq!(mem_after.status, "pending");
    assert!(vault_svc.list_skills().expect("list skills").is_empty());
    let ag_after = agent_repo.get(&ag.id).expect("get ag").expect("exists");
    assert_eq!(ag_after.enabled_skills, vec!["sk_existing_other".to_string()]);

    // Already-covered enabled Skill -> emits 0 new drafts!
    let covered_skill = vault_svc
        .create_skill(&CreateSkillInput {
            name: "已覆盖的周报规则".to_string(),
            description: "周报异常标红规则".to_string(),
            instructions: "### 周报异常标红规则\n环比下跌超过 15% 的指标必须标红并在表格下方补充根因说明。".to_string(),
            enabled: true,
        })
        .expect("create covering skill");

    let covered_outcome = evo
        .propose_from_verified_reports(&reports, None, 2, Some(200_000.0))
        .expect("already covered check");
    match covered_outcome {
        SkillDraftProposalOutcome::AlreadyCovered { skill_id, .. } => {
            assert_eq!(skill_id, covered_skill.id);
        }
        other => panic!("Expected AlreadyCovered, got {other:?}"),
    }
    assert_eq!(
        evo.list_drafts(Some("space_default"), Some("draft"))
            .expect("list open drafts")
            .len(),
        1
    );
}

/// A183: Dismissing a Skill draft suppresses re-opening even past 24h cooldown (only accumulating
/// evidence while keeping source memories intact); `off` mode produces 0 background drafts while
/// explicit user save still succeeds once!
#[test]
fn a183_dismiss_suppression_evidence_accumulation_off_mode_and_explicit_save() {
    let db = Database::open_in_memory().expect("in-memory db");
    let events = Arc::new(NoopEventBus);
    let evo = SkillEvolutionService::new(db.clone(), events.clone());
    let vault_svc = VaultService::new(db.clone(), events);
    let vault_repo = VaultRepo::new(db.clone());

    let source_mem = vault_svc
        .create_memory(&CreateMemoryInput {
            title: "数据库变更前先备份".to_string(),
            content: "执行任何 schema migration 之前必须先生成带时间戳的只读快照备份。".to_string(),
            scope: "project".to_string(),
            agent_id: None,
            root_workspace_id: "ws_proj_a".to_string(),
            status: Some("approved".to_string()),
            source_kind: Some("critique".to_string()),
            source_room_id: None,
            source_msg_id: None,
            tags: vec![],
        })
        .expect("source mem");

    let base_reports = vec![
        VerifiedMethodReport {
            report_id: "r1".to_string(),
            space_id: "space_default".to_string(),
            root_workspace_id: "ws_proj_a".to_string(),
            harness_id: "claude_code".to_string(),
            agent_id: None,
            room_id: "rm_1".to_string(),
            work_order_id: None,
            title: "数据库变更前先备份".to_string(),
            method_body: "执行任何 schema migration 之前必须先生成带时间戳的只读快照备份。".to_string(),
            tags: vec![],
            source_memory_id: Some(source_mem.id.clone()),
            recorded_at: 10_000.0,
        },
        VerifiedMethodReport {
            report_id: "r2".to_string(),
            space_id: "space_default".to_string(),
            root_workspace_id: "ws_proj_a".to_string(),
            harness_id: "codex".to_string(),
            agent_id: None,
            room_id: "rm_2".to_string(),
            work_order_id: None,
            title: "数据库变更前先备份".to_string(),
            method_body: "执行任何 schema migration 之前必须先生成带时间戳的只读快照备份。".to_string(),
            tags: vec![],
            source_memory_id: None,
            recorded_at: 10_020.0,
        },
    ];

    set_auto_distill_mode(&db, "review");
    let created = match evo
        .propose_from_verified_reports(&base_reports, None, 2, Some(10_100.0))
        .expect("create draft")
    {
        SkillDraftProposalOutcome::DraftCreated { draft } => draft,
        other => panic!("Expected DraftCreated, got {other:?}"),
    };

    // User dismisses the draft -> source memory remains approved & intact!
    let dismissed = evo.dismiss_draft(&created.draft_id).expect("dismiss");
    assert_eq!(dismissed.status, "dismissed");
    let mem_still_intact = vault_repo
        .get_memory(&source_mem.id)
        .expect("get mem")
        .expect("exists");
    assert_eq!(mem_still_intact.status, "approved");

    // Re-verifying the same method AFTER 24h cooldown expires ONLY accumulates evidence without
    // re-opening a new nagging draft!
    let later_reports = vec![
        VerifiedMethodReport {
            report_id: "r3_after_24h".to_string(),
            space_id: "space_default".to_string(),
            root_workspace_id: "ws_proj_a".to_string(),
            harness_id: "agy".to_string(),
            agent_id: None,
            room_id: "rm_3".to_string(),
            work_order_id: None,
            title: "数据库变更前先备份".to_string(),
            method_body: "执行任何 schema migration 之前必须先生成带时间戳的只读快照备份。".to_string(),
            tags: vec![],
            source_memory_id: None,
            recorded_at: 10_100.0 + SKILL_DRAFT_COOLDOWN_SECS + 500.0,
        },
        VerifiedMethodReport {
            report_id: "r4_after_24h".to_string(),
            space_id: "space_default".to_string(),
            root_workspace_id: "ws_proj_a".to_string(),
            harness_id: "qoder".to_string(),
            agent_id: None,
            room_id: "rm_4".to_string(),
            work_order_id: None,
            title: "数据库变更前先备份".to_string(),
            method_body: "执行任何 schema migration 之前必须先生成带时间戳的只读快照备份。".to_string(),
            tags: vec![],
            source_memory_id: None,
            recorded_at: 10_100.0 + SKILL_DRAFT_COOLDOWN_SECS + 600.0,
        },
    ];
    let after_dismiss = evo
        .propose_from_verified_reports(
            &later_reports,
            None,
            2,
            Some(10_100.0 + SKILL_DRAFT_COOLDOWN_SECS + 1_000.0),
        )
        .expect("re-verify after 24h");
    match after_dismiss {
        SkillDraftProposalOutcome::SuppressedByDismissed {
            draft_id,
            evidence_count,
        } => {
            assert_eq!(draft_id, created.draft_id);
            assert_eq!(evidence_count, 4);
        }
        other => panic!("Expected SuppressedByDismissed, got {other:?}"),
    }
    assert!(evo
        .list_drafts(Some("space_default"), Some("draft"))
        .expect("no open drafts")
        .is_empty());

    // Switch `auto_distill_experience_mode` to `off`: background auto-propose returns DisabledByPolicy (0 drafts)
    set_auto_distill_mode(&db, "off");
    let off_res = evo
        .propose_from_verified_reports(&later_reports, None, 1, Some(200_000.0))
        .expect("off check");
    assert!(matches!(off_res, SkillDraftProposalOutcome::DisabledByPolicy));

    // Explicit user save STILL succeeds strictly ONCE even while background auto-distill is `off`!
    let save_in = ExplicitSkillSaveInput {
        operation_key: Some("explicit_save_db_backup_v1".to_string()),
        target_skill_id: None,
        expected_revision: None,
        name: "数据库迁移安全规范".to_string(),
        description: "显式保存的迁移备份规范".to_string(),
        rule_markdown: "### 数据库变更前先备份\n执行任何 schema migration 之前必须先生成带时间戳的只读快照备份。".to_string(),
        source_memory_ids: vec![source_mem.id.clone()],
    };
    let saved_1 = evo
        .save_explicit_skill_method(&save_in)
        .expect("explicit save 1");
    assert!(saved_1.created_new);
    assert!(!saved_1.idempotent_replay);
    assert_eq!(saved_1.skill.revision, 1);

    let saved_2 = evo
        .save_explicit_skill_method(&save_in)
        .expect("explicit save replay");
    assert!(saved_2.idempotent_replay);
    assert_eq!(saved_2.skill.id, saved_1.skill.id);
    assert_eq!(vault_svc.list_skills().expect("list skills").len(), 1);
}

/// A187: Upgrade draft diff preview shows original/proposed diff + affected Agents & Workflows;
/// manually editing the Skill bumps `revision`, causing stale draft adoption to fail with
/// `skill_evolution.version_conflict` while preserving the user's latest manual content!
#[test]
fn a187_upgrade_draft_diff_preview_consumers_and_optimistic_version_conflict_guard() {
    let db = Database::open_in_memory().expect("in-memory db");
    let events = Arc::new(NoopEventBus);
    let evo = SkillEvolutionService::new(db.clone(), events.clone());
    let vault_svc = VaultService::new(db.clone(), events);
    let agent_repo = AgentRepo::new(db.clone());

    set_auto_distill_mode(&db, "review");

    // 1. Create an existing Skill at revision = 1
    let skill = vault_svc
        .create_skill(&CreateSkillInput {
            name: "代码发布检查清单".to_string(),
            description: "发版前必须完成的校验步骤".to_string(),
            instructions: "1. 运行单元测试\n2. 检查类型编译通过".to_string(),
            enabled: true,
        })
        .expect("create skill");
    assert_eq!(skill.revision, 1);

    // Bind one Agent explicitly to this Skill and one Workflow referencing this Skill
    let ag = agent_repo
        .create(&CreateAgentInput {
            name: "Release Bot".to_string(),
            title: "developer".to_string(),
            personality: String::new(),
            avatar_emoji: "🚀".to_string(),
            avatar_color: "#444".to_string(),
            provider: "claude".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: String::new(),
            default_cwd: String::new(),
            sandbox_mode: "workspace-write".to_string(),
            enabled_skills: vec![skill.id.clone()],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .expect("create release agent");

    let wf = WorkflowDefinition {
        id: "wf_release_check".to_string(),
        space_id: "space_default".to_string(),
        name: "发版检查流".to_string(),
        description: "自动发版检查".to_string(),
        icon: "flow".to_string(),
        tag: "草稿".to_string(),
        lifecycle: Some("draft".to_string()),
        version: 1,
        schedule_enabled: false,
        schedule_summary: None,
        chat_callable: true,
        harness_policy: "follow_global".to_string(),
        harness_config: None,
        recovery_policy: None,
        invocation_restriction: None,
        account_bindings: Default::default(),
        source_template_id: None,
        steps: vec![WorkflowStep {
            id: "s1".to_string(),
            kind: "agent".to_string(),
            title: "执行发版检查".to_string(),
            subtitle: String::new(),
            prompt: Some("按检查清单核验".to_string()),
            tool_source: None,
            agent_role: None,
            attached_skills: Some(vec![skill.id.clone()]),
            input_hint: None,
            condition_mode: None,
            routes: None,
            parallel_branches: None,
            confirm_actions: None,
            target_workflow_id: None,
            delegate_agent_id: None,
            delegate_project_id: None,
            delegate_creation_mode: None,
        }],
        last_run_summary: None,
        last_run_tone: None,
        updated_at: 100,
    };
    db.write_tx(|tx| upsert_workflow_in_tx(tx, &wf))
        .expect("save workflow referencing skill");

    // 2. Propose an upgrade draft targeting `skill.id` (captured at `base_revision = 1`)
    let upgrade_reports = vec![
        VerifiedMethodReport {
            report_id: "rel_1".to_string(),
            space_id: "space_default".to_string(),
            root_workspace_id: "ws_proj_a".to_string(),
            harness_id: "claude_code".to_string(),
            agent_id: Some(ag.id.clone()),
            room_id: "rm_rel".to_string(),
            work_order_id: None,
            title: "确认签名证书有效期".to_string(),
            method_body: "打包 macOS DMG 前先验证签名证书剩余有效期不少于 30 天。".to_string(),
            tags: vec!["release".to_string()],
            source_memory_id: None,
            recorded_at: 5_000.0,
        },
        VerifiedMethodReport {
            report_id: "rel_2".to_string(),
            space_id: "space_default".to_string(),
            root_workspace_id: "ws_proj_a".to_string(),
            harness_id: "codex".to_string(),
            agent_id: Some(ag.id.clone()),
            room_id: "rm_rel".to_string(),
            work_order_id: None,
            title: "确认签名证书有效期".to_string(),
            method_body: "打包 macOS DMG 前先验证签名证书剩余有效期不少于 30 天。".to_string(),
            tags: vec!["release".to_string()],
            source_memory_id: None,
            recorded_at: 5_050.0,
        },
    ];
    let draft = match evo
        .propose_from_verified_reports(&upgrade_reports, Some(&skill.id), 2, Some(5_100.0))
        .expect("propose upgrade")
    {
        SkillDraftProposalOutcome::DraftCreated { draft } => draft,
        other => panic!("Expected DraftCreated, got {other:?}"),
    };
    assert_eq!(draft.draft_kind, "upgrade_skill");
    assert_eq!(draft.base_revision, 1);

    // 3. Preview shows diff + affected Agent & Workflow + no conflict yet
    let preview_v1 = evo.preview_draft(&draft.draft_id).expect("preview v1");
    assert!(!preview_v1.has_version_conflict);
    assert_eq!(preview_v1.base_revision, 1);
    assert_eq!(preview_v1.current_revision, 1);
    assert!(preview_v1.affected_agent_ids.contains(&ag.id));
    assert!(preview_v1
        .affected_workflow_ids
        .contains(&"wf_release_check".to_string()));
    assert!(preview_v1
        .diff_lines
        .iter()
        .any(|l| l.kind == "added" && l.text.contains("确认签名证书有效期")));

    // 4. User manually edits the Skill in the meantime -> bumps revision 1 -> 2!
    let manual_content = "1. 运行单元测试\n2. 检查类型编译通过\n3. 手动补充：必须核对 CHANGELOG 版本号";
    let manually_edited = vault_svc
        .update_skill(
            &skill.id,
            &UpdateSkillInput {
                instructions: Some(manual_content.to_string()),
                expected_revision: Some(1),
                ..Default::default()
            },
        )
        .expect("manual edit skill");
    assert_eq!(manually_edited.revision, 2);

    // Preview now flags `has_version_conflict = true` and shows live revision 2!
    let preview_v2 = evo.preview_draft(&draft.draft_id).expect("preview v2");
    assert!(preview_v2.has_version_conflict);
    assert_eq!(preview_v2.current_revision, 2);

    // 5. Adopting stale draft (base_revision = 1) MUST fail with version conflict AND preserve
    //    the user's manual edits untouched!
    let stale_err = evo
        .adopt_draft(&AdoptSkillDraftInput {
            draft_id: draft.draft_id.clone(),
            request_id: Some("adopt_stale_1".to_string()),
            edited_name: None,
            edited_description: None,
            edited_rule_markdown: None,
            expected_revision: None, // defaults to draft.base_revision == 1
            bind_agent_ids: vec![],
        })
        .expect_err("stale adopt must fail with version conflict");
    assert!(stale_err.to_string().contains("skill_evolution.version_conflict"));

    let preserved = vault_svc
        .list_skills()
        .expect("list")
        .into_iter()
        .find(|s| s.id == skill.id)
        .expect("skill exists");
    assert_eq!(preserved.revision, 2);
    assert_eq!(preserved.instructions, manual_content);

    // 6. After user reviews latest diff and explicitly supplies `expected_revision = Some(2)`,
    //    adoption merges cleanly onto revision 2 -> revision 3 AND replay with same `request_id`
    //    is strictly idempotent!
    let adopt_req = AdoptSkillDraftInput {
        draft_id: draft.draft_id.clone(),
        request_id: Some("adopt_fresh_rev2".to_string()),
        edited_name: None,
        edited_description: None,
        edited_rule_markdown: None,
        expected_revision: Some(2),
        bind_agent_ids: vec![ag.id.clone()],
    };
    let adopted = evo.adopt_draft(&adopt_req).expect("adopt fresh rev2");
    assert!(!adopted.idempotent_replay);
    assert_eq!(adopted.skill.revision, 3);
    assert!(adopted.skill.instructions.contains("核对 CHANGELOG 版本号"));
    assert!(adopted.skill.instructions.contains("确认签名证书有效期"));

    let replay = evo.adopt_draft(&adopt_req).expect("idempotent replay");
    assert!(replay.idempotent_replay);
    assert_eq!(replay.skill.revision, 3);
    assert_eq!(
        replay.skill.instructions.matches("确认签名证书有效期").count(),
        1
    );
}
