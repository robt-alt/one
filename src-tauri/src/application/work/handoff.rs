/// Outbound handoff contract invoked by `WorkService` when a scoped Parent-Agent WorkOrder
/// completes and posts its synthesized report back into the originating group chat.
///
/// Decouples `application::work` from `application::orchestrator` (strict unidirectional layering)
/// so the Group Admin (small model) remains the sole dynamic router selecting the concrete next
/// speaker in chat.
pub trait ChatHandoffSink: Send + Sync {
    fn on_work_returned_to_chat(
        &self,
        room_id: String,
        conclusion_msg_id: i64,
        parent_speaker_name: String,
        next_role: String,
        next_hint: String,
    );
}
