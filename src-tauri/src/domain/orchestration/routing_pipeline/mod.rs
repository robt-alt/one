mod admin_guards;
mod coarse_role;
mod ingress;
mod relay;

use serde::{Deserialize, Serialize};

pub use admin_guards::{
    run_admin_post_pipeline, run_admin_pre_pipeline, AdminPostInput, AdminPreInput,
    AdminPreOutcome, AdminRoutingContext,
};
pub use coarse_role::{
    apply_coarse_role_decision, should_use_two_stage_routing, CoarseRoleOutcome,
};
pub use ingress::{evaluate_ingress_routing, IngressAction, IngressContext, IngressOutcome};
pub use relay::{
    evaluate_relay_routing, trace_has_unapproved_write_permission, RelayAction, RelayContext,
    RelayOutcome,
};

/// Candidate count above which One switches both member prompts (role-aggregated roster)
/// and Group Admin dispatch (Stage-1 coarse role narrowing -> Stage-2 fine member pick).
pub const TWO_STAGE_CANDIDATE_THRESHOLD: usize = 8;

/// Single rule evaluation record emitted by a Chain-of-Responsibility node for tracing & debugging.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RuleTraceEntry {
    pub rule: String,
    pub stage: String,
    pub outcome: String,
    pub detail: String,
}

/// Complete ordered trace of every rule evaluated during one routing pass.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoutingTrace {
    pub matched_rule: String,
    pub steps: Vec<RuleTraceEntry>,
}

impl RoutingTrace {
    pub fn record(&mut self, rule: &str, stage: &str, outcome: &str, detail: impl Into<String>) {
        if matches!(outcome, "matched" | "overridden") {
            self.matched_rule = rule.to_string();
        }
        self.steps.push(RuleTraceEntry {
            rule: rule.to_string(),
            stage: stage.to_string(),
            outcome: outcome.to_string(),
            detail: detail.into(),
        });
    }

    /// Format a compact single-line trace summary such as
    /// `CandidatePoolRule(narrowed) -> RerouteRoleFastPathRule(matched)`.
    pub fn compact_path(&self) -> String {
        self.steps
            .iter()
            .map(|s| {
                if s.detail.is_empty() {
                    format!("{}({})", s.rule, s.outcome)
                } else {
                    format!("{}({}: {})", s.rule, s.outcome, s.detail)
                }
            })
            .collect::<Vec<_>>()
            .join(" -> ")
    }
}
