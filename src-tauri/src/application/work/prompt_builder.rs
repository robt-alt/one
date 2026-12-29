use crate::domain::agent::{role_label, Agent};
use crate::domain::orchestration::directives::sanitize_work_brief;
use crate::domain::orchestration::prompt_templates::{render_template, PromptId, PromptLocale};
use crate::domain::project_doc::ProjectDoc;
use crate::domain::work::{EffectLevel, IsolationMode, WorkOrder, WorkStage, WorkUnit};

fn format_optional_section(zh_heading: &str, en_heading: &str, locale: PromptLocale, body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let heading = match locale {
        PromptLocale::ZhCn => zh_heading,
        PromptLocale::EnUs => en_heading,
    };
    format!("\n\n## {heading}\n{trimmed}")
}

fn format_docs_section(docs: &[ProjectDoc], locale: PromptLocale, max_chars_each: usize) -> String {
    if docs.is_empty() {
        return String::new();
    }
    let mut buf = String::new();
    for doc in docs {
        let content: String = doc.content.chars().take(max_chars_each).collect();
        buf.push_str(&format!("### [#{}: {}]\n{}\n\n", doc.id, doc.title, content.trim()));
    }
    format_optional_section(
        "关联项目空间规格文档",
        "Linked Project Space Documents",
        locale,
        &buf,
    )
}

/// Build a focused, bilingual execution prompt for a Produce `WorkUnit` using centralized templates.
#[allow(clippy::too_many_arguments)]
pub fn build_produce_prompt(
    order: &WorkOrder,
    stage: &WorkStage,
    unit: &WorkUnit,
    agent: &Agent,
    linked_docs: &[ProjectDoc],
    prior_join_summary: &str,
    rework_feedback: Option<&str>,
    verify_failure_tail: Option<&str>,
    locale: PromptLocale,
) -> String {
    if let Some(err_log) = verify_failure_tail {
        return render_template(
            PromptId::WorkVerifyFix,
            locale,
            &[("error_log", err_log.trim())],
        );
    }

    let is_readonly_knowledge = unit.driver_id.eq_ignore_ascii_case("knowledge_doc");
    let is_resume = !unit.provider_session_id.trim().is_empty();
    if is_resume {
        if let Some(fb) = rework_feedback {
            let rework_id = if is_readonly_knowledge {
                PromptId::WorkReworkReadonly
            } else {
                PromptId::WorkRework
            };
            return render_template(rework_id, locale, &[("feedback", fb.trim())]);
        }
    }

    let is_blank_sandbox = unit
        .sandbox_meta
        .get("blank_sandbox")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let is_lazy_inplace = unit
        .sandbox_meta
        .get("lazy_inplace")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let is_direct_action = unit.driver_id.eq_ignore_ascii_case("direct_action");
    let direct_effect = unit
        .sandbox_meta
        .get("effect_level")
        .and_then(|v| v.as_str())
        .and_then(EffectLevel::parse_opt)
        .unwrap_or_else(|| order.effect_level.clone());
    let isolation_desc = if is_readonly_knowledge {
        match locale {
            PromptLocale::ZhCn => "只读分析与报告模式（严禁修改、新建或删除任何本地文件）",
            PromptLocale::EnUs => "Read-only analysis & reporting (do NOT modify, create, or delete any local files)",
        }
    } else if is_direct_action && direct_effect == EffectLevel::Additive {
        match locale {
            PromptLocale::ZhCn => {
                "增量产出模式（W1 · 仅在当前独立输出目录内新建产物文件，严禁修改或删除目录外已有文件；完成后直接落盘回报，无需沙箱合并）"
            }
            PromptLocale::EnUs => {
                "Additive output mode (W1 · create new deliverable files strictly inside this dedicated output directory; do NOT edit or delete existing files outside it; completes directly with no merge step)"
            }
        }
    } else if is_direct_action {
        match locale {
            PromptLocale::ZhCn => {
                "轻量直执模式（W2 · 直接执行本地排查/服务/环境命令或外部 MCP 工具动作，无 worktree 隔离与合并步骤；严禁修改已有业务源码。持久配置与脚本请直接落在持久目录而非临时路径；若需启动跨回合常驻服务，严禁仅靠留在原进程组的裸 `&` 或普通 `nohup ... &`（子任务退出会被回收），必须用容器、系统服务管理器或完全脱离进程组的新会话守护方式启动并在独立子 shell 实测端到端可用。若遇上游环境/服务阻塞且队友可修，严禁把终端命令甩给用户，应如实汇报故障并在末尾另起一行输出 `[NEXT: @角色或成员 具体修复事项]` 自动转交；仅确需人类亲自操作如登录、浏览器界面点击或业务拍板时才输出 `【结论: NEED_HUMAN】`）"
            }
            PromptLocale::EnUs => {
                "Direct action mode (W2 · execute local diagnostic/service/environment commands or external MCP tool calls directly with no git worktree or merge step; do NOT edit existing project source files. Keep durable configs/scripts in a persistent directory; for background services that must survive across turns, NEVER rely on bare `&` or process-group-bound `nohup ... &` (reaped on turn exit) — use a container, OS service manager, or a fully session-detached daemon verified end-to-end from a fresh subshell. If blocked by an upstream environment/service issue a teammate can fix, NEVER dump terminal commands onto the user — report the concrete failure and append a standalone `[NEXT: @role/member concrete fix]` line for automatic handoff; reserve `【结论: NEED_HUMAN】` strictly for genuinely human-only actions such as logins, browser UI clicks, or product decisions)"
            }
        }
    } else if is_blank_sandbox {
        match locale {
            PromptLocale::ZhCn => {
                "空白独立沙箱（未复制父目录中其他项目文件；请直接在当前空目录内从零创建并验证本项目文件，交付时将落盘到指定新子目录）"
            }
            PromptLocale::EnUs => {
                "Clean blank isolated sandbox (sibling files in the parent folder were not copied; create and verify all files directly inside this empty working directory—delivery will place them into a new subfolder)"
            }
        }
    } else if is_lazy_inplace {
        match locale {
            PromptLocale::ZhCn => {
                "原地按需写前备份模式（目录较大未整拷，平台会在每次文件写入审批前自动备份原文件以便一键还原；请优先使用文件编辑工具而非 shell 重定向改写文件，仅改必要文件）"
            }
            PromptLocale::EnUs => {
                "In-place lazy backup-before-write mode (oversized directory was not cloned; One automatically backs up each edited file right before write approval for clean rollback—prefer file edit tools over shell redirections and touch only required files)"
            }
        }
    } else {
        match (locale, &order.isolation_mode) {
            (PromptLocale::ZhCn, IsolationMode::Sandbox) => "隔离沙箱（可安全修改与试验，不会污染主目录）",
            (PromptLocale::ZhCn, IsolationMode::InPlace) => "当前目录直改（请格外谨慎，仅改必要文件）",
            (PromptLocale::EnUs, IsolationMode::Sandbox) => "Isolated sandbox (safe to edit without touching main directory)",
            (PromptLocale::EnUs, IsolationMode::InPlace) => "In-place target directory (edit carefully; only change required files)",
        }
    };

    let mut sandbox_line = if unit.sandbox_path.trim().is_empty() {
        String::new()
    } else if is_readonly_knowledge {
        match locale {
            PromptLocale::ZhCn => format!("\n- 只读参考目录：`{}`", unit.sandbox_path.trim()),
            PromptLocale::EnUs => format!("\n- Read-only reference directory: `{}`", unit.sandbox_path.trim()),
        }
    } else {
        match locale {
            PromptLocale::ZhCn => format!("\n- 当前工作目录：`{}`", unit.sandbox_path.trim()),
            PromptLocale::EnUs => format!("\n- Working directory: `{}`", unit.sandbox_path.trim()),
        }
    };
    if let Some(target_subdir) = unit
        .sandbox_meta
        .get("suggested_target_subdir")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let subdir_line = match locale {
            PromptLocale::ZhCn => format!(
                "\n- 负责模块子目录：`{target_subdir}`（请严格围绕该模块边界开展工作，避免越界改动其他并行成员负责的目录）"
            ),
            PromptLocale::EnUs => format!(
                "\n- Target module subdirectory: `{target_subdir}` (focus changes inside this module boundary and avoid modifying sibling directories owned by parallel teammates)"
            ),
        };
        sandbox_line.push_str(&subdir_line);
    }

    let role_section = format_optional_section("角色规范", "Role Instructions", locale, &agent.role_prompt);
    let clean_brief = sanitize_work_brief(&order.brief);
    let brief_section = format_optional_section("总目标与验收标准", "Goal & Acceptance Criteria", locale, &clean_brief);
    let unit_brief_section = format_optional_section("本子任务专属要求", "Unit-Specific Scope", locale, &unit.brief_override);
    let docs_section = format_docs_section(linked_docs, locale, 6000);
    let prior_section = format_optional_section("上一职责阶段汇合结果", "Aggregated Prior Stage Outputs", locale, prior_join_summary);
    let rework_section = rework_feedback
        .map(|fb| format_optional_section("本轮打回修改意见", "Revision Feedback", locale, fb))
        .unwrap_or_default();

    let role_display = format!("{} ({})", stage.role_key.trim(), role_label(stage.role_key.trim(), locale));
    let prompt_id = if is_readonly_knowledge {
        PromptId::WorkProduceReadonly
    } else {
        PromptId::WorkProduce
    };
    render_template(
        prompt_id,
        locale,
        &[
            ("order_title", order.title.trim()),
            ("agent_name", agent.name.trim()),
            ("role_key", &role_display),
            ("unit_title", unit.title.trim()),
            ("isolation_desc", isolation_desc),
            ("sandbox_line", &sandbox_line),
            ("role_section", &role_section),
            ("brief_section", &brief_section),
            ("unit_brief_section", &unit_brief_section),
            ("docs_section", &docs_section),
            ("prior_section", &prior_section),
            ("rework_section", &rework_section),
        ],
    )
}

/// Build a Review & QA prompt providing ONLY sandbox directory paths, compact artifact manifests,
/// developer summaries, and host verification status — never dumping raw source code or diffs so
/// the underlying CLI harness inspects files and executes real tests directly inside the sandbox.
pub fn build_review_prompt(
    order: &WorkOrder,
    stage: &WorkStage,
    agent: &Agent,
    linked_docs: &[ProjectDoc],
    prior_stage: &WorkStage,
    has_review_mcp: bool,
    locale: PromptLocale,
) -> String {
    let role_section =
        format_optional_section("角色规范", "Role Instructions", locale, &agent.role_prompt);
    let brief_section = format_optional_section(
        "原始目标与验收标准",
        "Original Goal & Criteria",
        locale,
        &order.brief,
    );
    let docs_section = format_docs_section(linked_docs, locale, 4000);

    let has_sandbox_dir = order.isolation_mode == IsolationMode::Sandbox
        && prior_stage.units.iter().any(|u| {
            !u.driver_id.eq_ignore_ascii_case("knowledge_doc") && !u.sandbox_path.trim().is_empty()
        });
    let is_knowledge_only = prior_stage
        .units
        .iter()
        .all(|u| u.driver_id.eq_ignore_ascii_case("knowledge_doc"));

    let mode_desc = if has_sandbox_dir {
        match locale {
            PromptLocale::ZhCn => "隔离沙箱实测模式（当前工作目录即独立沙箱，可直接读文件并运行单测/构建/验证命令；你的审查不应以修改代码替代返工，审查结束后宿主机将自动还原沙箱至实施快照，临时测试文件不会污染正式交付）",
            PromptLocale::EnUs => "Isolated Sandbox QA mode (your cwd IS the isolated sandbox; inspect files and run real test/build/probe commands freely; do not ship fixes yourself — the host automatically restores the sandbox to the implementation checkpoint after review so temporary test artifacts never pollute delivery)",
        }
    } else if is_knowledge_only {
        match locale {
            PromptLocale::ZhCn => "只读报告评审模式（不修改本地文件，请直接评审报告内容与结论质量）",
            PromptLocale::EnUs => "Read-only report review (no local file edits; review the report content & conclusions directly)",
        }
    } else {
        match locale {
            PromptLocale::ZhCn => "只读目录审查模式（原地工作区，严禁修改文件）",
            PromptLocale::EnUs => "Read-only directory inspection (in-place workspace; do not modify files)",
        }
    };

    let mut units_summary = String::new();
    for u in &prior_stage.units {
        if u.driver_id.eq_ignore_ascii_case("knowledge_doc") {
            let mode_note = match locale {
                PromptLocale::ZhCn => "只读报告产物（本阶段不预期本地文件改动，请直接评审报告内容与结论质量）",
                PromptLocale::EnUs => "read-only knowledge report (no local file edits expected; review the report content & conclusions directly)",
            };
            units_summary.push_str(&format!(
                "- `unit_id={}` | {} | {}\n",
                u.id, u.title, mode_note
            ));
            if !u.summary.trim().is_empty() {
                units_summary.push_str(&format!("  report:\n{}\n", u.summary.trim()));
            }
            continue;
        }
        let verify_part = u
            .latest_verification
            .as_ref()
            .map(|v| {
                if v.passed {
                    match locale {
                        PromptLocale::ZhCn => " | 宿主机验收=通过",
                        PromptLocale::EnUs => " | host_verify=PASSED",
                    }
                } else {
                    match locale {
                        PromptLocale::ZhCn => " | 宿主机验收=失败",
                        PromptLocale::EnUs => " | host_verify=FAILED",
                    }
                }
            })
            .unwrap_or("");
        let sb_part = if !u.sandbox_path.trim().is_empty() {
            format!(" | sandbox=`{}`", u.sandbox_path.trim())
        } else if !u.target_cwd.trim().is_empty() {
            format!(" | dir=`{}`", u.target_cwd.trim())
        } else {
            String::new()
        };
        units_summary.push_str(&format!(
            "- `unit_id={}` | {} | driver={} | artifacts={}{}{}\n",
            u.id,
            u.title,
            u.driver_id,
            u.latest_artifacts.len(),
            sb_part,
            verify_part
        ));
        if !u.summary.trim().is_empty() {
            units_summary.push_str(&format!("  summary: {}\n", u.summary.trim()));
        }
        for art in u.latest_artifacts.iter().take(50) {
            units_summary.push_str(&format!(
                "  - [{}] {} ({}, {} B)\n",
                art.change_kind, art.relative_path, art.artifact_kind, art.size_bytes
            ));
        }
        if u.latest_artifacts.len() > 50 {
            units_summary.push_str(&format!(
                "  - ... (+{} more files inside sandbox)\n",
                u.latest_artifacts.len() - 50
            ));
        }
    }

    let verdict_instruction = match (locale, has_review_mcp) {
        (PromptLocale::ZhCn, true) => {
            "请调用 One 平台 MCP 工具 `submit_review_verdict` 提交三态正交结构化结论：\n- `approved`：验收目标全部达成且实测通过，可交付（**严禁对 0 产出或因环境阻塞停机的工单标 `approved`**）；\n- `changes_requested`：当前单元自身代码/产物存在缺陷需返工（在 `target_unit_ids` 填写对应 `unit_id`）；\n- `blocked_upstream`：当前单元本身无缺陷、因上游交付或外部环境前置未就绪而诚实停机（**不扣当前成员分、不耗返工轮次**，请在 `blocker_role` 填负责修复的上游角色如 `execution`）。\n同时在 `summary` 写清实测项与结论、在 `checks_run` 列出执行的验证命令；提交后简短回复即可，无需手写文本标签。"
        }
        (PromptLocale::EnUs, true) => {
            "Call the One platform MCP tool `submit_review_verdict` with one of three orthogonal verdicts:\n- `approved`: acceptance criteria met and tests pass for delivery (**NEVER mark `approved` on incomplete work stopped by an environment blocker**);\n- `changes_requested`: defects in this unit's own deliverable require rework (set `target_unit_ids`);\n- `blocked_upstream`: unit stopped cleanly due to a broken upstream deliverable or external environment prerequisite (not this unit's defect — preserves state without consuming rework budget; set `blocker_role` such as `execution`).\nInclude checks and findings in `summary` and executed commands in `checks_run`; finish briefly without text verdict tags."
        }
        (PromptLocale::ZhCn, false) => {
            "并在回复最后一行附带如下三态结构化结论标记之一（严禁对因前置阻塞而未达标的工单标 APPROVED）：\n- 若实测与审查全部达标、可交付：`[VERDICT: APPROVED]`\n- 若当前单元自身存在缺陷需返工：`[VERDICT: CHANGES_REQUESTED | TARGETS: <需返工的 unit_id，多个用逗号分隔>]`\n- 若非当前单元缺陷，而是上游交付或外部环境未就绪阻塞：`[VERDICT: BLOCKED_UPSTREAM | ROLE: <负责修复的上游角色如 execution>]`"
        }
        (PromptLocale::EnUs, false) => {
            "End your reply with one structured verdict line (never mark APPROVED on incomplete work blocked by a prerequisite):\n- If acceptance criteria and tests pass for delivery: `[VERDICT: APPROVED]`\n- If defects in this unit require rework: `[VERDICT: CHANGES_REQUESTED | TARGETS: <comma-separated unit_id list>]`\n- If blocked by an upstream deliverable or external environment prerequisite (not this unit's defect): `[VERDICT: BLOCKED_UPSTREAM | ROLE: <upstream role e.g. execution>]`"
        }
    };

    let role_display = format!(
        "{} ({})",
        stage.role_key.trim(),
        role_label(stage.role_key.trim(), locale)
    );
    render_template(
        PromptId::WorkReview,
        locale,
        &[
            ("order_title", order.title.trim()),
            ("agent_name", agent.name.trim()),
            ("role_key", &role_display),
            ("mode_desc", mode_desc),
            ("role_section", &role_section),
            ("brief_section", &brief_section),
            ("docs_section", &docs_section),
            ("units_summary", units_summary.trim_end()),
            ("verdict_instruction", verdict_instruction),
        ],
    )
}

/// Build a read-only Parent Synthesis prompt so the initiating Parent Agent digests all
/// private background sub-agent reports into ONE crisp group-chat report (body + `[SUMMARY: ...]`).
pub fn build_parent_synthesize_prompt(
    order: &WorkOrder,
    stage: &WorkStage,
    parent_agent: &Agent,
    linked_docs: &[ProjectDoc],
    locale: PromptLocale,
) -> String {
    let role_section = format_optional_section(
        "角色规范",
        "Role Instructions",
        locale,
        &parent_agent.role_prompt,
    );
    let brief_section = format_optional_section(
        "原始任务目标",
        "Original Task Goal",
        locale,
        &order.brief,
    );
    let docs_section = format_docs_section(linked_docs, locale, 4000);

    let mut children = String::new();
    for (idx, u) in stage.units.iter().enumerate() {
        let mode_tag = if u.driver_id.eq_ignore_ascii_case("knowledge_doc") {
            match locale {
                PromptLocale::ZhCn => "只读子任务",
                PromptLocale::EnUs => "read-only sub-unit",
            }
        } else {
            u.driver_id.as_str()
        };
        children.push_str(&format!(
            "### {}. {} (`unit_id={}`, {})\n",
            idx + 1,
            u.title.trim(),
            u.id,
            mode_tag
        ));
        if !u.brief_override.trim().is_empty() {
            children.push_str(&format!("Scope: {}\n", u.brief_override.trim()));
        }
        if !u.sandbox_path.trim().is_empty() && !u.driver_id.eq_ignore_ascii_case("knowledge_doc") {
            children.push_str(&format!("Sandbox: `{}`\n", u.sandbox_path.trim()));
        }
        if let Some(ref v) = u.latest_verification {
            children.push_str(&format!(
                "Host Verify: {} (`{}`)\n",
                if v.passed { "PASSED" } else { "FAILED" },
                v.command_label
            ));
        }
        if !u.latest_artifacts.is_empty() {
            let files: Vec<String> = u
                .latest_artifacts
                .iter()
                .take(15)
                .map(|a| format!("[{}] {}", a.change_kind, a.relative_path))
                .collect();
            children.push_str(&format!("Artifacts ({}): {}\n", u.latest_artifacts.len(), files.join(", ")));
        }
        let body = if u.summary.trim().is_empty() {
            "(empty output)"
        } else {
            u.summary.trim()
        };
        children.push_str(&format!("\n{}\n\n", body));
    }

    let handoff_note = if !order.next_role.trim().is_empty() {
        let next_lbl = role_label(order.next_role.trim(), locale);
        match locale {
            PromptLocale::ZhCn => format!(
                "\n5. 本步汇报发回群聊后将交由群管理员指定「{next_lbl}」职责承接下一步，请在汇报中突出供该职责重点关注或审查的要点。"
            ),
            PromptLocale::EnUs => format!(
                "\n5. After posting to chat, the Group Admin will hand off to the \"{next_lbl}\" role; highlight key points for that next step."
            ),
        }
    } else if !order.target_order_id.trim().is_empty() {
        match locale {
            PromptLocale::ZhCn => "\n5. 你正在汇总对沙箱工单的并行审查结论：若整体通过请单独一行输出 `【结论: APPROVED】`，若存在必须修复的问题请单独一行输出 `【结论: BLOCK】` 并逐条列出需修改点。".to_string(),
            PromptLocale::EnUs => "\n5. You are synthesizing a parallel review of a sandbox work order: end with standalone `【结论: APPROVED】` if ready to merge, or `【结论: BLOCK】` with concrete required fixes.".to_string(),
        }
    } else if order.is_direct_action_only() {
        match locale {
            PromptLocale::ZhCn => "\n5. 若汇总发现上游工程或环境阻塞且队友可修复（如本地服务/MCP 端口未就绪），请勿把终端命令甩给用户，直接写清故障并在末尾另起一行输出 `[NEXT: @角色或成员 具体修复事项]` 以便系统自动拉队友修复；仅当确需人类亲自操作（如登录、浏览器界面点击或业务拍板）时再单独一行输出 `【结论: NEED_HUMAN】`。".to_string(),
            PromptLocale::EnUs => "\n5. If synthesis uncovers an upstream engineering/environment blocker a teammate can fix (e.g., local service or MCP port down), do NOT ask the user to run shell commands — state the failure clearly and append a standalone `[NEXT: @role/member concrete fix]` line for automatic handoff; reserve standalone `【结论: NEED_HUMAN】` strictly for human-only actions (logins, browser clicks, product decisions).".to_string(),
        }
    } else {
        String::new()
    };

    let role_display = format!(
        "{} ({})",
        stage.role_key.trim(),
        role_label(stage.role_key.trim(), locale)
    );
    let count_str = stage.units.len().to_string();
    render_template(
        PromptId::WorkParentSynthesize,
        locale,
        &[
            ("order_title", order.title.trim()),
            ("agent_name", parent_agent.name.trim()),
            ("role_key", &role_display),
            ("subtask_count", &count_str),
            ("role_section", &role_section),
            ("brief_section", &brief_section),
            ("docs_section", &docs_section),
            ("children_reports", children.trim_end()),
            ("handoff_note", &handoff_note),
        ],
    )
}

/// Build an injected context block for a chat Reviewer inspecting an `AwaitingReview` sandbox
/// WorkOrder (passes ONLY sandbox paths and compact artifact manifests — never raw diff dumps).
pub fn build_chat_sandbox_review_context(order: &WorkOrder, locale: PromptLocale) -> String {
    let mut units_buf = String::new();
    for st in &order.stages {
        if st.stage_kind != crate::domain::work::WorkStageKind::Produce {
            continue;
        }
        for u in &st.units {
            let verify = u
                .latest_verification
                .as_ref()
                .map(|v| {
                    if v.passed {
                        format!(" | host_verify=PASSED (`{}`)", v.command_label)
                    } else {
                        format!(" | host_verify=FAILED (`{}`)", v.command_label)
                    }
                })
                .unwrap_or_default();
            let sb = if u.sandbox_path.trim().is_empty() {
                String::new()
            } else {
                format!(" | sandbox=`{}`", u.sandbox_path.trim())
            };
            units_buf.push_str(&format!(
                "- `{}` | {} | driver={} | artifacts={}{}{}\n",
                u.id,
                u.title.trim(),
                u.driver_id,
                u.latest_artifacts.len(),
                sb,
                verify
            ));
            for art in u.latest_artifacts.iter().take(40) {
                units_buf.push_str(&format!(
                    "  - [{}] {} ({}, {} B)\n",
                    art.change_kind, art.relative_path, art.artifact_kind, art.size_bytes
                ));
            }
        }
    }

    match locale {
        PromptLocale::ZhCn => format!(
            "【待审查隔离沙箱工单（路径与清单）】\n\
            - 工单 ID：`{}`｜标题：{}\n\
            - 返工轮次：{}/{}\n\
            - 沙箱单元与产物清单：\n{}\n\
            - **审查规则**：当前工单改动仍在隔离沙箱内，**尚未合入主目录**。请按上述沙箱路径自主查阅文件并给出审查意见；\n\
            - 若审查通过可交付合并，请单独一行输出 `【结论: APPROVED】`；\n\
            - 若发现必须修复的问题，请逐条列出问题与修改要求，并单独一行输出 `【结论: BLOCK】`（并附 `[NEXT: 审查未通过，请原负责人在原沙箱继续修复]`）。\n\
            - 若你需要拆分多个并发只读子审，也可附 `[WORK_ORDER: {{\"title\":\"...\",\"role\":\"review\",\"target_order_id\":\"{}\",\"subtasks\":[...]}}]`。",
            order.id,
            order.title.trim(),
            order.rework_count,
            order.max_rework_rounds,
            units_buf.trim_end(),
            order.id
        ),
        PromptLocale::EnUs => format!(
            "[Pending Sandbox WorkOrder for Review (Paths & Manifest)]\n\
            - Order ID: `{}` | Title: {}\n\
            - Rework round: {}/{}\n\
            - Sandbox units & artifact manifest:\n{}\n\
            - **Review Rules**: Changes live inside the isolated sandbox and are **NOT merged yet**. Inspect files via the sandbox path above and give your verdict:\n\
            - Output standalone `【结论: APPROVED】` if ready to deliver/merge;\n\
            - Output standalone `【结论: BLOCK】` with concrete fixes if rework is required (plus `[NEXT: review blocked, developer please fix in sandbox]`).\n\
            - To run parallel read-only sub-reviews, you may emit `[WORK_ORDER: {{\"title\":\"...\",\"role\":\"review\",\"target_order_id\":\"{}\",\"subtasks\":[...]}}]`.",
            order.id,
            order.title.trim(),
            order.rework_count,
            order.max_rework_rounds,
            units_buf.trim_end(),
            order.id
        ),
    }
}

/// Build an injected context block for the responsible Produce agent when a sandbox WorkOrder
/// failed review/QA (`AwaitingRework`) and returned to group chat for alignment & rework.
pub fn build_chat_sandbox_rework_context(order: &WorkOrder, locale: PromptLocale) -> String {
    let latest_review = order
        .stages
        .iter()
        .flat_map(|s| s.reviews.iter())
        .max_by(|a, b| a.created_at.partial_cmp(&b.created_at).unwrap_or(std::cmp::Ordering::Equal));
    let review_note = latest_review
        .map(|r| format!("{}：{}", r.reviewer_name, r.summary.trim()))
        .unwrap_or_default();
    let unit_ids: Vec<String> = order
        .stages
        .iter()
        .filter(|s| s.stage_kind == crate::domain::work::WorkStageKind::Produce)
        .flat_map(|s| s.units.iter())
        .map(|u| format!("`{}` ({})", u.id, u.title.trim()))
        .collect();

    if order.is_paused_by_upstream_blocker() {
        return match locale {
            PromptLocale::ZhCn => format!(
                "【上游阻塞暂停中的沙箱工单（恢复不消耗返工次数）】\n\
                - 工单 ID：`{}`｜标题：{}\n\
                - 已保留的沙箱单元：{}\n\
                - 审查确认的上游阻塞原因：{}\n\
                - **恢复与自愈规则**：\n\
                  1. 若上游环境或前置条件尚未修复且属于本机可执行操作（查状态、起停服务、修配置等），严禁把终端命令甩给用户手动跑——负责该环节的成员请直接调用 `launch_work_order(access_mode=\"action\")` 自动修好并验证存活，或输出 `[NEXT: @上游角色或成员 具体修复事项]` 移交修复。\n\
                  2. 一旦上游前置条件已恢复就绪，直接调用 `rework_work_order`（参数 `order_id=\"{}\"`、`feedback` 写清环境恢复状态与续跑约束）在原沙箱原地恢复续跑（不会消耗返工额度、不会重复新建工单）。\n\
                  3. 仅当确需人类亲自操作（如登录、浏览器界面点击或业务拍板）时才输出 `【结论: NEED_HUMAN】`。",
                order.id,
                order.title.trim(),
                unit_ids.join("、"),
                if review_note.is_empty() { "见上文审查意见" } else { &review_note },
                order.id,
            ),
            PromptLocale::EnUs => format!(
                "[Sandbox WorkOrder Paused by Upstream Blocker (Resuming Consumes 0 Rework Rounds)]\n\
                - Order ID: `{}` | Title: {}\n\
                - Preserved sandbox units: {}\n\
                - Confirmed upstream blocker: {}\n\
                - **Recovery & Resume Rules**:\n\
                  1. If the upstream prerequisite is not yet fixed and can be repaired locally (diagnostics, service startup, config fixes), NEVER dump terminal commands onto the user — run `launch_work_order(access_mode=\"action\")` directly if in your scope, or emit `[NEXT: @role/member concrete fix]` to hand off recovery.\n\
                  2. Once the prerequisite is ready, call `rework_work_order` (`order_id=\"{}\"` with updated readiness context in `feedback`) to resume inside the existing sandbox without consuming rework budget or creating a duplicate order.\n\
                  3. Reserve `【结论: NEED_HUMAN】` strictly for genuinely human-only steps (logins, GUI/browser clicks, product decisions).",
                order.id,
                order.title.trim(),
                unit_ids.join(", "),
                if review_note.is_empty() { "See reviewer message above" } else { &review_note },
                order.id,
            ),
        };
    }

    match locale {
        PromptLocale::ZhCn => format!(
            "【待原沙箱返工工单】\n\
            - 工单 ID：`{}`｜标题：{}\n\
            - 即将进入返工轮次：{}/{}\n\
            - 现有沙箱单元：{}\n\
            - 最近审查/测试打回意见：{}\n\
            - **协作与返工规则**：\n\
              1. 若缺陷定位清晰且与既有方案无冲突，请调用 `rework_work_order` 工具（参数 `order_id=\"{}\"`、`feedback` 写清本次修复要点；若无 MCP 工具则在回复末尾单独一行输出 `[WORK_REWORK: {{\"order_id\":\"{}\",\"feedback\":\"本次针对审查意见的修复要点\"}}]`）。系统将在原沙箱内直接返工并在修复后自动复审，不会重复新建工单。\n\
              2. 若实际阻塞来自上游队友的交付或本机环境问题，严禁把终端命令甩给用户执行，应先输出 `[NEXT: @上游角色或成员 具体修复事项]` 自动移交修好后再续跑；若对审查结论或修复方案存在分歧，在群内讨论对齐；仅当确需人类亲自操作或拍板业务取舍时输出 `【结论: NEED_HUMAN】`。",
            order.id,
            order.title.trim(),
            order.rework_count + 1,
            order.max_rework_rounds,
            unit_ids.join("、"),
            if review_note.is_empty() { "见上文审查意见" } else { &review_note },
            order.id,
            order.id
        ),
        PromptLocale::EnUs => format!(
            "[Sandbox WorkOrder Awaiting Rework]\n\
            - Order ID: `{}` | Title: {}\n\
            - Next rework round: {}/{}\n\
            - Existing sandbox units: {}\n\
            - Latest review/QA feedback: {}\n\
            - **Alignment & Rework Rules**:\n\
              1. If the findings are clear and actionable, call `rework_work_order` (`order_id=\"{}\"` with concise `feedback`; or without MCP emit standalone `[WORK_REWORK: {{\"order_id\":\"{}\",\"feedback\":\"Concise fixes to apply\"}}]`). One will resume inside the existing sandbox and re-run review automatically.\n\
              2. If blocked by an upstream teammate's deliverable or local environment issue, NEVER dump terminal commands onto the user — emit `[NEXT: @role/member concrete fix]` to trigger automatic upstream repair first; otherwise align in chat and reserve `【结论: NEED_HUMAN】` strictly for genuinely human-only steps or trade-off sign-off.",
            order.id,
            order.title.trim(),
            order.rework_count + 1,
            order.max_rework_rounds,
            unit_ids.join(", "),
            if review_note.is_empty() { "See reviewer message above" } else { &review_note },
            order.id,
            order.id
        ),
    }
}
