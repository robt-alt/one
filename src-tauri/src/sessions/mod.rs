pub mod context;
pub mod coordinator;
pub mod lease;
pub mod manager;
pub mod store;

pub use context::{
    estimate_text_tokens, evaluate_context_decision, provider_supports_native_resume,
    ContextBudgetInput, ContextDecision, ContextRolloverReason, SummaryBundleInput,
    SummaryNavigationBundle,
};
pub use coordinator::{
    CapacityLimits, CoordinatorHandoffOutcome, LeaseState, ProviderActivityEntry, ReleaseReport,
    SessionCoordinator,
};
pub use lease::{
    Admission, CheckingSignal, HandoffResult, OpenedSession, RefChange, SendPermit, SessionLease,
    SessionMode, TurnClass, TurnEnd, TurnIntent, WaitReason,
};
pub use manager::{SessionManager, SweepExpiredReport};
pub use store::POST_DELIVERY_SESSION_TTL_SECS;

#[cfg(test)]
#[path = "manager_tests.rs"]
mod tests;
