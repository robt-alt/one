//! Context budget evaluation, long-context automatic rollover to `Fresh` with One-hosted
//! structured navigation summary, and non-resume provider (`builtin` / `ollama`) policy
//! (`N-P2-01` / `T-P3-01` / 3.1).

use serde::{Deserialize, Serialize};

/// Return whether a provider natively supports verifiable multi-turn session resumption.
///
/// Mirrors `adapters/builtin.rs` and `adapters/ollama.rs` (`supports_session_resume = false`):
/// stateless local HTTP runtimes always use `Fresh` with One-hosted context bundles, making
/// 0 native resume calls, 0 24h post-delivery extensions, and 0 native delete calls.
pub fn provider_supports_native_resume(provider_id: &str) -> bool {
    !matches!(
        provider_id.trim().to_ascii_lowercase().as_str(),
        "builtin" | "ollama" | "one-predict"
    )
}

/// Structured One-hosted records compiled into a compact navigation bundle when rolling over
/// to a `Fresh` session (`N-P2-01` rule 3: zero extra LLM calls).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummaryBundleInput {
    pub goal: String,
    pub constraints: Vec<String>,
    pub current_assignment: String,
    pub approved_artifacts: Vec<String>,
    pub checkpoint_refs: Vec<String>,
    pub open_issues: Vec<String>,
    pub feedback: Option<String>,
}

/// Deterministic navigation bundle injected into a fresh turn so the agent can retrieve exact
/// underlying artifacts/receipts on demand before any mutating write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummaryNavigationBundle {
    pub rendered_markdown: String,
    pub estimated_tokens: u64,
}

impl SummaryBundleInput {
    /// Render a deterministic, bounded navigation summary purely from One-hosted structured records.
    pub fn build_navigation_bundle(&self) -> SummaryNavigationBundle {
        let mut lines = Vec::new();
        lines.push("## One Session Context Summary (Navigation Only)".to_string());
        if !self.goal.trim().is_empty() {
            lines.push(format!("- **Goal**: {}", self.goal.trim()));
        }
        if !self.current_assignment.trim().is_empty() {
            lines.push(format!(
                "- **Current Assignment**: {}",
                self.current_assignment.trim()
            ));
        }
        if !self.constraints.is_empty() {
            lines.push("- **Hard Constraints**:".to_string());
            for c in &self.constraints {
                if !c.trim().is_empty() {
                    lines.push(format!("  - {}", c.trim()));
                }
            }
        }
        if !self.approved_artifacts.is_empty() {
            lines.push("- **Approved Artifacts & Versions**:".to_string());
            for a in &self.approved_artifacts {
                if !a.trim().is_empty() {
                    lines.push(format!("  - {}", a.trim()));
                }
            }
        }
        if !self.checkpoint_refs.is_empty() {
            lines.push(format!(
                "- **Checkpoints**: {}",
                self.checkpoint_refs.join(", ")
            ));
        }
        if !self.open_issues.is_empty() {
            lines.push("- **Open Issues**:".to_string());
            for issue in &self.open_issues {
                if !issue.trim().is_empty() {
                    lines.push(format!("  - {}", issue.trim()));
                }
            }
        }
        if let Some(ref fb) = self.feedback {
            if !fb.trim().is_empty() {
                lines.push(format!("- **Current Feedback**: {}", fb.trim()));
            }
        }
        lines.push(
            "- **Note**: Verify original grants, files, and receipts directly before performing any write."
                .to_string(),
        );
        let rendered = lines.join("\n");
        let estimated_tokens = estimate_text_tokens(&rendered);
        SummaryNavigationBundle {
            rendered_markdown: rendered,
            estimated_tokens,
        }
    }
}

/// Conservative UTF-8 token estimator (~3 chars per token across mixed CJK/ASCII text) requiring
/// zero extra model or tokenizer network calls.
pub fn estimate_text_tokens(text: &str) -> u64 {
    let chars = text.chars().count() as u64;
    chars.div_ceil(3)
}

/// Input parameters for deciding whether a turn may safely `ReuseNative`, must roll over to
/// `FreshWithSummary`, or requires narrowing scope (`T-P3-01` / `N-P2-01`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextBudgetInput {
    pub supports_session_resume: bool,
    pub has_reusable_session: bool,
    pub session_expired: bool,
    pub authorization_matches: bool,
    pub explicit_fresh: bool,
    pub current_context_tokens: u64,
    pub estimated_input_tokens: u64,
    pub tool_result_reserve_tokens: u64,
    pub output_reserve_tokens: u64,
    pub model_context_window: Option<u64>,
}

/// Why a turn rolled over to a fresh session instead of resuming an older native session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextRolloverReason {
    UnsupportedNativeResume,
    NoExistingSession,
    SessionExpired,
    AuthorizationMismatch,
    ExplicitFresh,
    ContextWindowExceeded,
}

/// Decision produced by [`evaluate_context_decision`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextDecision {
    ReuseNative,
    FreshWithSummary {
        reason: ContextRolloverReason,
        bundle: SummaryNavigationBundle,
    },
    NarrowScopeRequired {
        required_tokens: u64,
        available_tokens: u64,
        reason: &'static str,
    },
}

/// Deterministically decide between native session reuse, automatic fresh rollover with One-hosted
/// navigation summary, or scope-narrowing rejection (`N-P2-01` / `T-P3-01`).
pub fn evaluate_context_decision(
    budget: &ContextBudgetInput,
    summary_input: &SummaryBundleInput,
) -> ContextDecision {
    let bundle = summary_input.build_navigation_bundle();
    let fresh_required = budget
        .estimated_input_tokens
        .saturating_add(bundle.estimated_tokens)
        .saturating_add(budget.tool_result_reserve_tokens)
        .saturating_add(budget.output_reserve_tokens);

    // Helper verifying whether a fresh session with summary fits inside the model context window.
    let fresh_or_narrow = |reason: ContextRolloverReason| -> ContextDecision {
        if let Some(window) = budget.model_context_window {
            if window > 0 && fresh_required > window {
                return ContextDecision::NarrowScopeRequired {
                    required_tokens: fresh_required,
                    available_tokens: window,
                    reason: "context.fresh_exceeds_window",
                };
            }
        }
        ContextDecision::FreshWithSummary { reason, bundle }
    };

    // 1. Providers without verifiable native session resume (`builtin`, `ollama`) ALWAYS use Fresh.
    if !budget.supports_session_resume {
        return fresh_or_narrow(ContextRolloverReason::UnsupportedNativeResume);
    }

    // 2. Explicit isolation request (e.g. independent task) NEVER reuses history merely for cache.
    if budget.explicit_fresh {
        return fresh_or_narrow(ContextRolloverReason::ExplicitFresh);
    }

    // 3. No compatible existing session candidate.
    if !budget.has_reusable_session {
        return fresh_or_narrow(ContextRolloverReason::NoExistingSession);
    }

    // 4. 24h post-delivery retention expired.
    if budget.session_expired {
        return fresh_or_narrow(ContextRolloverReason::SessionExpired);
    }

    // 5. Grant/history authorization mismatch (prevents privilege/data bleed across sessions).
    if !budget.authorization_matches {
        return fresh_or_narrow(ContextRolloverReason::AuthorizationMismatch);
    }

    // 6. Check whether continuing the existing native session fits within the model context window.
    if let Some(window) = budget.model_context_window {
        if window > 0 {
            let resume_required = budget
                .current_context_tokens
                .saturating_add(budget.estimated_input_tokens)
                .saturating_add(budget.tool_result_reserve_tokens)
                .saturating_add(budget.output_reserve_tokens);
            if resume_required > window {
                return fresh_or_narrow(ContextRolloverReason::ContextWindowExceeded);
            }
        }
    }

    ContextDecision::ReuseNative
}
