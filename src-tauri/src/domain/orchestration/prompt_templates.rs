/// Unified compile-time prompt template loader & renderer supporting `zh-CN` and `en-US`.
/// Keeps all orchestration & seed system prompts cleanly separated from Rust routing/domain logic.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PromptLocale {
    #[default]
    ZhCn,
    EnUs,
}

impl PromptLocale {
    pub fn from_code(raw: &str) -> Self {
        let lower = raw.trim().to_ascii_lowercase();
        if lower.starts_with("en") {
            Self::EnUs
        } else {
            Self::ZhCn
        }
    }

    pub fn as_code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptId {
    AdminLocalHop1Sys,
    AdminLocalHop1User,
    AdminLocalHop2Sys,
    AdminLocalHop2User,
    AdminCoarseHop1Sys,
    AdminCoarseHop1User,
    AdminCoarseHop2Sys,
    AdminCoarseHop2User,
    AdminCliFresh,
    AdminCliResume,
    MemberTurnRulesFresh,
    MemberTurnRulesResume,
    MemberRerouteFresh,
    MemberRerouteResume,
    MemberWorkbenchMcp,
    MemberWorkbenchFallback,
    MemberSelfToolsFallback,
    MemberFetchedTopics,
    MemberFetchedDocs,
    MemberClonedDm,
    MemberReadonlyRecovery,
    MemberHuddleLead,
    MemberHuddlePeer,
    HuddleLeadSynthesize,
    SeedAdmin,
    WorkProduce,
    WorkProduceReadonly,
    WorkVerifyFix,
    WorkRework,
    WorkReworkReadonly,
    WorkReview,
    WorkParentSynthesize,
    MemoryStageReportSelf,
    MemoryStageReportTranscript,
    MemoryWeeklyRollup,
    MemoryMilestoneClosingSummary,
    MemoryDistillCritique,
    MemoryDistillAgentCalibration,
}

/// Complete list of all prompt template IDs (used for parity & placeholder tests).
pub const ALL_PROMPT_IDS: &[PromptId] = &[
    PromptId::AdminLocalHop1Sys,
    PromptId::AdminLocalHop1User,
    PromptId::AdminLocalHop2Sys,
    PromptId::AdminLocalHop2User,
    PromptId::AdminCoarseHop1Sys,
    PromptId::AdminCoarseHop1User,
    PromptId::AdminCoarseHop2Sys,
    PromptId::AdminCoarseHop2User,
    PromptId::AdminCliFresh,
    PromptId::AdminCliResume,
    PromptId::MemberTurnRulesFresh,
    PromptId::MemberTurnRulesResume,
    PromptId::MemberRerouteFresh,
    PromptId::MemberRerouteResume,
    PromptId::MemberWorkbenchMcp,
    PromptId::MemberWorkbenchFallback,
    PromptId::MemberSelfToolsFallback,
    PromptId::MemberFetchedTopics,
    PromptId::MemberFetchedDocs,
    PromptId::MemberClonedDm,
    PromptId::MemberReadonlyRecovery,
    PromptId::MemberHuddleLead,
    PromptId::MemberHuddlePeer,
    PromptId::HuddleLeadSynthesize,
    PromptId::SeedAdmin,
    PromptId::WorkProduce,
    PromptId::WorkProduceReadonly,
    PromptId::WorkVerifyFix,
    PromptId::WorkRework,
    PromptId::WorkReworkReadonly,
    PromptId::WorkReview,
    PromptId::WorkParentSynthesize,
    PromptId::MemoryStageReportSelf,
    PromptId::MemoryStageReportTranscript,
    PromptId::MemoryWeeklyRollup,
    PromptId::MemoryMilestoneClosingSummary,
    PromptId::MemoryDistillCritique,
    PromptId::MemoryDistillAgentCalibration,
];

/// Header prefixes emitted by internal orchestration prompts (both zh-CN and en-US),
/// used by Harness importers to filter out platform-synthesized turns cleanly.
pub const INTERNAL_PROMPT_PREFIXES: &[&str] = &[
    "【你的身份】",
    "【本群新消息更新",
    "【调度更新",
    "【系统纠偏】",
    "/plan 你是本群的",
    "你是本群的「群管理员",
    "你是本群的管理员好友",
    "请只回复两个字：",
    "请用一句简洁中文（不超过",
    "[Your Identity]",
    "[Group Update",
    "[Dispatch Update",
    "[System Recovery]",
    "You are the group's administrator",
    "【后台个人阶段报告整理",
    "【后台个人周报提炼",
    "【后台里程碑结项纪要润色】",
    "【后台返工经验提炼】",
    "【后台个人协作校准经验提炼】",
    "[Background Personal Stage Report",
    "[Background Weekly Rollup",
    "[Background Milestone Closing Summary]",
    "[Background Rework Experience Distillation]",
    "[Background Personal Collaboration Calibration Distillation]",
];

pub fn load_template(id: PromptId, locale: PromptLocale) -> &'static str {
    match (locale, id) {
        (PromptLocale::ZhCn, PromptId::AdminLocalHop1Sys) => {
            include_str!("../../../prompts/zh-CN/admin_local_hop1_sys.txt")
        }
        (PromptLocale::ZhCn, PromptId::AdminLocalHop1User) => {
            include_str!("../../../prompts/zh-CN/admin_local_hop1_user.txt")
        }
        (PromptLocale::ZhCn, PromptId::AdminLocalHop2Sys) => {
            include_str!("../../../prompts/zh-CN/admin_local_hop2_sys.txt")
        }
        (PromptLocale::ZhCn, PromptId::AdminLocalHop2User) => {
            include_str!("../../../prompts/zh-CN/admin_local_hop2_user.txt")
        }
        (PromptLocale::ZhCn, PromptId::AdminCoarseHop1Sys) => {
            include_str!("../../../prompts/zh-CN/admin_coarse_hop1_sys.txt")
        }
        (PromptLocale::ZhCn, PromptId::AdminCoarseHop1User) => {
            include_str!("../../../prompts/zh-CN/admin_coarse_hop1_user.txt")
        }
        (PromptLocale::ZhCn, PromptId::AdminCoarseHop2Sys) => {
            include_str!("../../../prompts/zh-CN/admin_coarse_hop2_sys.txt")
        }
        (PromptLocale::ZhCn, PromptId::AdminCoarseHop2User) => {
            include_str!("../../../prompts/zh-CN/admin_coarse_hop2_user.txt")
        }
        (PromptLocale::ZhCn, PromptId::AdminCliFresh) => {
            include_str!("../../../prompts/zh-CN/admin_cli_fresh.txt")
        }
        (PromptLocale::ZhCn, PromptId::AdminCliResume) => {
            include_str!("../../../prompts/zh-CN/admin_cli_resume.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemberTurnRulesFresh) => {
            include_str!("../../../prompts/zh-CN/member_turn_rules_fresh.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemberTurnRulesResume) => {
            include_str!("../../../prompts/zh-CN/member_turn_rules_resume.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemberRerouteFresh) => {
            include_str!("../../../prompts/zh-CN/member_reroute_fresh.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemberRerouteResume) => {
            include_str!("../../../prompts/zh-CN/member_reroute_resume.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemberWorkbenchMcp) => {
            include_str!("../../../prompts/zh-CN/member_workbench_mcp.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemberWorkbenchFallback) => {
            include_str!("../../../prompts/zh-CN/member_workbench_fallback.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemberSelfToolsFallback) => {
            include_str!("../../../prompts/zh-CN/member_self_tools_fallback.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemberFetchedTopics) => {
            include_str!("../../../prompts/zh-CN/member_fetched_topics.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemberFetchedDocs) => {
            include_str!("../../../prompts/zh-CN/member_fetched_docs.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemberClonedDm) => {
            include_str!("../../../prompts/zh-CN/member_cloned_dm.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemberReadonlyRecovery) => {
            include_str!("../../../prompts/zh-CN/member_readonly_recovery.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemberHuddleLead) => {
            include_str!("../../../prompts/zh-CN/member_huddle_lead.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemberHuddlePeer) => {
            include_str!("../../../prompts/zh-CN/member_huddle_peer.txt")
        }
        (PromptLocale::ZhCn, PromptId::HuddleLeadSynthesize) => {
            include_str!("../../../prompts/zh-CN/huddle_lead_synthesize.txt")
        }
        (PromptLocale::ZhCn, PromptId::SeedAdmin) => {
            include_str!("../../../prompts/zh-CN/seed_admin.txt")
        }
        (PromptLocale::ZhCn, PromptId::WorkProduce) => {
            include_str!("../../../prompts/zh-CN/work_produce.txt")
        }
        (PromptLocale::ZhCn, PromptId::WorkProduceReadonly) => {
            include_str!("../../../prompts/zh-CN/work_produce_readonly.txt")
        }
        (PromptLocale::ZhCn, PromptId::WorkVerifyFix) => {
            include_str!("../../../prompts/zh-CN/work_verify_fix.txt")
        }
        (PromptLocale::ZhCn, PromptId::WorkRework) => {
            include_str!("../../../prompts/zh-CN/work_rework.txt")
        }
        (PromptLocale::ZhCn, PromptId::WorkReworkReadonly) => {
            include_str!("../../../prompts/zh-CN/work_rework_readonly.txt")
        }
        (PromptLocale::ZhCn, PromptId::WorkReview) => {
            include_str!("../../../prompts/zh-CN/work_review.txt")
        }
        (PromptLocale::ZhCn, PromptId::WorkParentSynthesize) => {
            include_str!("../../../prompts/zh-CN/work_parent_synthesize.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemoryStageReportSelf) => {
            include_str!("../../../prompts/zh-CN/memory_stage_report_self.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemoryStageReportTranscript) => {
            include_str!("../../../prompts/zh-CN/memory_stage_report_transcript.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemoryWeeklyRollup) => {
            include_str!("../../../prompts/zh-CN/memory_weekly_rollup.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemoryMilestoneClosingSummary) => {
            include_str!("../../../prompts/zh-CN/memory_milestone_closing_summary.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemoryDistillCritique) => {
            include_str!("../../../prompts/zh-CN/memory_distill_critique.txt")
        }
        (PromptLocale::ZhCn, PromptId::MemoryDistillAgentCalibration) => {
            include_str!("../../../prompts/zh-CN/memory_distill_agent_calibration.txt")
        }

        (PromptLocale::EnUs, PromptId::AdminLocalHop1Sys) => {
            include_str!("../../../prompts/en-US/admin_local_hop1_sys.txt")
        }
        (PromptLocale::EnUs, PromptId::AdminLocalHop1User) => {
            include_str!("../../../prompts/en-US/admin_local_hop1_user.txt")
        }
        (PromptLocale::EnUs, PromptId::AdminLocalHop2Sys) => {
            include_str!("../../../prompts/en-US/admin_local_hop2_sys.txt")
        }
        (PromptLocale::EnUs, PromptId::AdminLocalHop2User) => {
            include_str!("../../../prompts/en-US/admin_local_hop2_user.txt")
        }
        (PromptLocale::EnUs, PromptId::AdminCoarseHop1Sys) => {
            include_str!("../../../prompts/en-US/admin_coarse_hop1_sys.txt")
        }
        (PromptLocale::EnUs, PromptId::AdminCoarseHop1User) => {
            include_str!("../../../prompts/en-US/admin_coarse_hop1_user.txt")
        }
        (PromptLocale::EnUs, PromptId::AdminCoarseHop2Sys) => {
            include_str!("../../../prompts/en-US/admin_coarse_hop2_sys.txt")
        }
        (PromptLocale::EnUs, PromptId::AdminCoarseHop2User) => {
            include_str!("../../../prompts/en-US/admin_coarse_hop2_user.txt")
        }
        (PromptLocale::EnUs, PromptId::AdminCliFresh) => {
            include_str!("../../../prompts/en-US/admin_cli_fresh.txt")
        }
        (PromptLocale::EnUs, PromptId::AdminCliResume) => {
            include_str!("../../../prompts/en-US/admin_cli_resume.txt")
        }
        (PromptLocale::EnUs, PromptId::MemberTurnRulesFresh) => {
            include_str!("../../../prompts/en-US/member_turn_rules_fresh.txt")
        }
        (PromptLocale::EnUs, PromptId::MemberTurnRulesResume) => {
            include_str!("../../../prompts/en-US/member_turn_rules_resume.txt")
        }
        (PromptLocale::EnUs, PromptId::MemberRerouteFresh) => {
            include_str!("../../../prompts/en-US/member_reroute_fresh.txt")
        }
        (PromptLocale::EnUs, PromptId::MemberRerouteResume) => {
            include_str!("../../../prompts/en-US/member_reroute_resume.txt")
        }
        (PromptLocale::EnUs, PromptId::MemberWorkbenchMcp) => {
            include_str!("../../../prompts/en-US/member_workbench_mcp.txt")
        }
        (PromptLocale::EnUs, PromptId::MemberWorkbenchFallback) => {
            include_str!("../../../prompts/en-US/member_workbench_fallback.txt")
        }
        (PromptLocale::EnUs, PromptId::MemberSelfToolsFallback) => {
            include_str!("../../../prompts/en-US/member_self_tools_fallback.txt")
        }
        (PromptLocale::EnUs, PromptId::MemberFetchedTopics) => {
            include_str!("../../../prompts/en-US/member_fetched_topics.txt")
        }
        (PromptLocale::EnUs, PromptId::MemberFetchedDocs) => {
            include_str!("../../../prompts/en-US/member_fetched_docs.txt")
        }
        (PromptLocale::EnUs, PromptId::MemberClonedDm) => {
            include_str!("../../../prompts/en-US/member_cloned_dm.txt")
        }
        (PromptLocale::EnUs, PromptId::MemberReadonlyRecovery) => {
            include_str!("../../../prompts/en-US/member_readonly_recovery.txt")
        }
        (PromptLocale::EnUs, PromptId::MemberHuddleLead) => {
            include_str!("../../../prompts/en-US/member_huddle_lead.txt")
        }
        (PromptLocale::EnUs, PromptId::MemberHuddlePeer) => {
            include_str!("../../../prompts/en-US/member_huddle_peer.txt")
        }
        (PromptLocale::EnUs, PromptId::HuddleLeadSynthesize) => {
            include_str!("../../../prompts/en-US/huddle_lead_synthesize.txt")
        }
        (PromptLocale::EnUs, PromptId::SeedAdmin) => {
            include_str!("../../../prompts/en-US/seed_admin.txt")
        }
        (PromptLocale::EnUs, PromptId::WorkProduce) => {
            include_str!("../../../prompts/en-US/work_produce.txt")
        }
        (PromptLocale::EnUs, PromptId::WorkProduceReadonly) => {
            include_str!("../../../prompts/en-US/work_produce_readonly.txt")
        }
        (PromptLocale::EnUs, PromptId::WorkVerifyFix) => {
            include_str!("../../../prompts/en-US/work_verify_fix.txt")
        }
        (PromptLocale::EnUs, PromptId::WorkRework) => {
            include_str!("../../../prompts/en-US/work_rework.txt")
        }
        (PromptLocale::EnUs, PromptId::WorkReworkReadonly) => {
            include_str!("../../../prompts/en-US/work_rework_readonly.txt")
        }
        (PromptLocale::EnUs, PromptId::WorkReview) => {
            include_str!("../../../prompts/en-US/work_review.txt")
        }
        (PromptLocale::EnUs, PromptId::WorkParentSynthesize) => {
            include_str!("../../../prompts/en-US/work_parent_synthesize.txt")
        }
        (PromptLocale::EnUs, PromptId::MemoryStageReportSelf) => {
            include_str!("../../../prompts/en-US/memory_stage_report_self.txt")
        }
        (PromptLocale::EnUs, PromptId::MemoryStageReportTranscript) => {
            include_str!("../../../prompts/en-US/memory_stage_report_transcript.txt")
        }
        (PromptLocale::EnUs, PromptId::MemoryWeeklyRollup) => {
            include_str!("../../../prompts/en-US/memory_weekly_rollup.txt")
        }
        (PromptLocale::EnUs, PromptId::MemoryMilestoneClosingSummary) => {
            include_str!("../../../prompts/en-US/memory_milestone_closing_summary.txt")
        }
        (PromptLocale::EnUs, PromptId::MemoryDistillCritique) => {
            include_str!("../../../prompts/en-US/memory_distill_critique.txt")
        }
        (PromptLocale::EnUs, PromptId::MemoryDistillAgentCalibration) => {
            include_str!("../../../prompts/en-US/memory_distill_agent_calibration.txt")
        }
    }
}

/// Render a prompt template by substituting `{{key}}` placeholders cleanly.
pub fn render_template(id: PromptId, locale: PromptLocale, vars: &[(&str, &str)]) -> String {
    let mut out = load_template(id, locale).trim_end_matches('\n').to_string();
    for (k, v) in vars {
        let token = format!("{{{{{k}}}}}");
        if out.contains(&token) {
            out = out.replace(&token, v);
        }
    }
    out
}
