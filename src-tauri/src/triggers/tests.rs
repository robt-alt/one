use std::sync::Arc;

use chrono::NaiveDate;

use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{ExecutorRegistry, SystemClock};
use crate::infra::sqlite::Database;
use crate::plugins::PluginService;
use crate::triggers::{
    evaluate_schedule_due, DueDecision, SaveScheduleRuleInput, ScheduleRule, TriggerService,
};
use crate::workflows::{ToolNodeExecutor, WorkflowDefinition, WorkflowService, WorkflowStep};

fn sample_rule(cycle: &str, time: &str, miss_policy: &str) -> ScheduleRule {
    ScheduleRule {
        id: "sched_1".to_string(),
        space_id: "space_default".to_string(),
        enabled: true,
        cycle: cycle.to_string(),
        weekdays: vec![5],
        day_of_month: 15,
        time: time.to_string(),
        timezone: "Asia/Shanghai".to_string(),
        action_kind: "workflow".to_string(),
        workflow_id: Some("wf_1".to_string()),
        workflow_name: Some("Demo".to_string()),
        agent_id: None,
        agent_name: None,
        needs_target_rebind: false,
        instruction_text: None,
        task_title: None,
        task_project_id: None,
        task_project_name: None,
        task_assignee_id: None,
        initial_input_template: None,
        delivery_note: String::new(),
        miss_policy: miss_policy.to_string(),
        last_run_status: "never".to_string(),
        last_run_label: String::new(),
        missed_count: 0,
        created_by: "manual".to_string(),
        updated_at: 1000,
    }
}

#[test]
fn cron_evaluator_handles_fire_now_catch_up_and_skip_miss_policies() {
    // 2026-12-31 is a Thursday (weekday 4)
    let dt_exact = NaiveDate::from_ymd_opt(2026, 12, 31)
        .unwrap()
        .and_hms_opt(17, 1, 0)
        .unwrap();
    let rule = sample_rule("daily", "17:00", "skip_and_notify");
    assert_eq!(
        evaluate_schedule_due(&rule, dt_exact, None).unwrap(),
        DueDecision::FireNow {
            fire_key: "2026-12-31T17:00".to_string()
        }
    );
    // Already fired for that slot -> NotDue
    assert_eq!(
        evaluate_schedule_due(&rule, dt_exact, Some("2026-12-31T17:00")).unwrap(),
        DueDecision::NotDue
    );

    // 30 minutes late -> MarkMissedSleep for skip_and_notify, CatchUp for catch_up_once
    let dt_late = NaiveDate::from_ymd_opt(2026, 12, 31)
        .unwrap()
        .and_hms_opt(17, 30, 0)
        .unwrap();
    assert_eq!(
        evaluate_schedule_due(&rule, dt_late, None).unwrap(),
        DueDecision::MarkMissedSleep {
            fire_key: "2026-12-31T17:00".to_string()
        }
    );
    let rule_catchup = sample_rule("daily", "17:00", "catch_up_once");
    assert_eq!(
        evaluate_schedule_due(&rule_catchup, dt_late, None).unwrap(),
        DueDecision::CatchUp {
            fire_key: "2026-12-31T17:00".to_string()
        }
    );
}

#[tokio::test]
async fn schedule_tick_fires_workflow_idempotently_via_unique_fire_key() {
    let db = Database::open_in_memory().expect("in-memory db");
    let clock = Arc::new(SystemClock::new());
    let plugins = PluginService::new(db.clone());
    let mut reg = ExecutorRegistry::new();
    reg.register(Arc::new(ToolNodeExecutor::new(plugins)));
    let engine = Arc::new(ExecutionEngine::new(db.clone(), Arc::new(reg), clock, "boot_trig"));
    let workflows = WorkflowService::new(db.clone(), engine.clone());
    let triggers = TriggerService::new(db.clone(), workflows.clone());

    workflows
        .save_workflow(WorkflowDefinition {
            id: "wf_daily".to_string(),
            space_id: "space_default".to_string(),
            name: "每日早报".to_string(),
            description: "自动汇总".to_string(),
            icon: "report".to_string(),
            tag: "每天 09:00".to_string(),
            lifecycle: Some("ready".to_string()),
            version: 1,
            schedule_enabled: true,
            schedule_summary: Some("每天 09:00".to_string()),
            chat_callable: true,
            harness_policy: "follow_global".to_string(),
            harness_config: None,
            recovery_policy: None,
            invocation_restriction: None,
            account_bindings: Default::default(),
            source_template_id: None,
            steps: vec![WorkflowStep {
                id: "s1".to_string(),
                kind: "tool".to_string(),
                title: "抓取数据".to_string(),
                subtitle: "".to_string(),
                prompt: None,
                tool_source: Some("本地知识库".to_string()),
                agent_role: None,
                attached_skills: None,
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
            updated_at: 1000,
        })
        .expect("save wf");

    triggers
        .save_schedule(SaveScheduleRuleInput {
            id: None,
            space_id: Some("space_default".to_string()),
            enabled: Some(true),
            cycle: "daily".to_string(),
            weekdays: vec![],
            day_of_month: 1,
            time: "09:00".to_string(),
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_daily".to_string()),
            delivery_note: "自动回传".to_string(),
            miss_policy: "catch_up_once".to_string(),
            created_by: Some("manual".to_string()),
            ..Default::default()
        })
        .expect("save schedule");

    let tick_time = NaiveDate::from_ymd_opt(2026, 12, 31)
        .unwrap()
        .and_hms_opt(9, 0, 30)
        .unwrap();

    // Tick three times in the same minute -> MUST fire exactly ONCE!
    assert_eq!(triggers.tick_due_schedules_at(tick_time).unwrap(), 1);
    assert_eq!(triggers.tick_due_schedules_at(tick_time).unwrap(), 0);
    assert_eq!(triggers.tick_due_schedules_at(tick_time).unwrap(), 0);

    let runs = workflows
        .list_workflow_runs(Some("space_default"))
        .expect("list runs");
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].workflow_id, "wf_daily");
    assert!(runs[0].trigger_label.contains("2026-12-31T09:00"));
}
