use serde::Deserialize;
use tauri::State;

use crate::application::AppServices;
use crate::domain::message::{Attachment, Message, TopicIndexItem};
use crate::domain::reference::MessageReference;
use crate::ipc::run_blocking;
use crate::shared::error::AppResult;

#[derive(Debug, Deserialize)]
pub struct SendMessageInput {
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub references: Vec<MessageReference>,
    #[serde(default)]
    pub trigger_all: bool,
}

#[tauri::command]
pub async fn cmd_list_messages(
    services: State<'_, AppServices>,
    room_id: String,
    after_id: Option<i64>,
    limit: Option<i64>,
) -> AppResult<Vec<Message>> {
    let svc = services.rooms.clone();
    let after = after_id.unwrap_or(0);
    let lim = limit.unwrap_or(200);
    run_blocking(move || svc.list_messages(&room_id, after, lim)).await
}

#[tauri::command]
pub async fn cmd_send_message(
    services: State<'_, AppServices>,
    room_id: String,
    input: SendMessageInput,
) -> AppResult<Message> {
    let orch = services.orchestrator.clone();
    run_blocking(move || {
        orch.send_user_message(
            &room_id,
            &input.content,
            input.attachments,
            input.references,
            input.trigger_all,
        )
    })
    .await
}

#[tauri::command]
pub async fn cmd_list_room_topics(
    services: State<'_, AppServices>,
    room_id: String,
    limit: Option<usize>,
) -> AppResult<Vec<TopicIndexItem>> {
    let svc = services.rooms.clone();
    let lim = limit.unwrap_or(24);
    run_blocking(move || svc.list_topics(&room_id, lim)).await
}

#[tauri::command]
pub async fn cmd_get_topic_messages(
    services: State<'_, AppServices>,
    room_id: String,
    topic_id: i64,
) -> AppResult<Vec<Message>> {
    let svc = services.rooms.clone();
    run_blocking(move || svc.get_topic_messages(&room_id, topic_id)).await
}
