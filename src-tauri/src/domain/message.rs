use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// Attach structured i18n message code & params onto `message.meta` so the frontend renders
/// platform-generated notices in the active UI locale (`chat:sysMsg.<code>`).
pub fn attach_sys_msg(meta: &mut Map<String, Value>, code: &str, params: Value) {
    if code.trim().is_empty() {
        return;
    }
    meta.insert("sys_code".to_string(), json!(code));
    if params.is_object() {
        meta.insert("sys_params".to_string(), params);
    }
}

/// Build a fresh `message.meta` map populated with a structured i18n `sys_code` & `sys_params`.
pub fn sys_meta(code: &str, params: Value) -> Map<String, Value> {
    let mut meta = Map::new();
    attach_sys_msg(&mut meta, code, params);
    meta
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attachment {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: i64,
    pub room_id: String,
    pub sender_type: String,
    pub sender_id: String,
    pub sender_name: String,
    pub content: String,
    pub attachments: Vec<Attachment>,
    pub mentions: Vec<String>,
    pub meta: Map<String, Value>,
    pub created_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopicIndexItem {
    pub topic_id: i64,
    pub unread: bool,
    pub msg_count: usize,
    pub participants: Vec<String>,
    pub status: String,
    pub summary: String,
    pub max_msg_id: i64,
    pub created_at: f64,
}
