use serde_json::{json, Map, Value};

use crate::domain::handoff::{HandoffCard, HandoffDocRef};
use crate::domain::room::RoomMember;
use crate::infra::mcp::{
    McpToolAnnotations, McpToolSpec, McpTurnEffects, McpTurnScope, PlatformToolGroup,
};
use crate::infra::sqlite::{room_doc_repo::RoomDocRepo, room_repo::RoomRepo, Database};
use crate::shared::text::take_chars;

const MAX_HANDOFF_TARGETS: usize = 3;
const MAX_HANDOFF_PROVIDED_ITEMS: usize = 4;
const MAX_HANDOFF_DOCS: usize = 4;

/// Lightweight structured task handoff tool (`handoff_to_member`).
/// Validates targets strictly against members of `scope.room_id`, auto-links room documents
/// created/updated during the current turn, and records `effects.handoff_card` so the next
/// teammate receives the card + auto-loaded room doc(s) alongside chat context.
pub struct HandoffToolGroup {
    db: Database,
}

impl HandoffToolGroup {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    fn handle_handoff_to_member(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Result<String, String> {
        if scope.room_id.trim().is_empty() || !scope.is_group_chat {
            return Err("Handoff cards are only available in group chats.".to_string());
        }
        let room = RoomRepo::new(self.db.clone())
            .get(&scope.room_id)
            .map_err(|e| format!("Failed to load room: {}", e.detail))?
            .ok_or_else(|| "Current room not found.".to_string())?;
        if room.is_dissolved() {
            return Err("Cannot hand off in a dissolved room.".to_string());
        }

        let raw_targets = extract_string_list(args, "to_members", "to_member", MAX_HANDOFF_TARGETS);
        if raw_targets.is_empty() {
            return Err(
                "Provide `to_members` (array of 1-3 teammate names in this group).".to_string(),
            );
        }

        let task = take_chars(
            args.get("task")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim(),
            160,
        );
        if task.is_empty() {
            return Err("Provide a concise non-empty `task` describing what the receiver should do next.".to_string());
        }

        let provided: Vec<String> =
            extract_string_list(args, "provided", "provided_item", MAX_HANDOFF_PROVIDED_ITEMS)
                .into_iter()
                .map(|s| take_chars(&s, 100))
                .collect();

        let (to_agent_ids, to_names) =
            resolve_room_handoff_targets(&raw_targets, &room.members, &scope.agent_id, &room.admin_agent_id);
        if to_agent_ids.is_empty() {
            let valid_names: Vec<String> = room
                .members
                .iter()
                .filter(|m| {
                    m.agent.id != scope.agent_id
                        && (room.admin_agent_id.trim().is_empty()
                            || m.agent.id != room.admin_agent_id)
                })
                .map(|m| format!("{} ({})", m.agent.id, m.effective_name()))
                .collect();
            return Err(format!(
                "None of `to_members` ({}) matched a teammate in this group. Valid teammates: {}",
                raw_targets.join(", "),
                valid_names.join(", ")
            ));
        }

        let explicit_doc_ids =
            extract_positive_ids(args, "room_doc_ids", "room_doc_id", MAX_HANDOFF_DOCS);
        let rdoc_repo = RoomDocRepo::new(self.db.clone());
        let mut room_docs: Vec<HandoffDocRef> = Vec::new();
        for did in explicit_doc_ids {
            if let Ok(Some(doc)) = rdoc_repo.get_in_room(&scope.room_id, did) {
                if !room_docs.iter().any(|d| d.id == doc.id) {
                    room_docs.push(HandoffDocRef {
                        id: doc.id,
                        title: doc.title,
                        version: doc.version,
                    });
                }
            }
        }
        // Auto-link any room docs written/revised earlier in this same turn.
        for wd in &effects.written_room_docs {
            if room_docs.len() >= MAX_HANDOFF_DOCS {
                break;
            }
            if !room_docs.iter().any(|d| d.id == wd.id) {
                room_docs.push(HandoffDocRef {
                    id: wd.id,
                    title: wd.title.clone(),
                    version: wd.version,
                });
            }
        }

        let card = HandoffCard {
            to_agent_ids,
            to_names: to_names.clone(),
            task: task.clone(),
            provided,
            room_docs: room_docs.clone(),
        };
        effects.handoff_card = Some(card);

        tracing::info!(
            "[mcp:handoff_to_member] room={} from={} to={:?} docs={} task=\"{}\"",
            scope.room_id,
            scope.agent_id,
            to_names,
            room_docs.len(),
            task
        );

        let targets_str = to_names
            .iter()
            .map(|n| format!("@{n}"))
            .collect::<Vec<_>>()
            .join(", ");
        let docs_note = if room_docs.is_empty() {
            String::new()
        } else {
            let ids = room_docs
                .iter()
                .map(|d| format!("#{} v{}", d.id, d.version))
                .collect::<Vec<_>>()
                .join(", ");
            format!(" Auto-linked room doc(s): {ids} (their latest content will be delivered automatically with the card).")
        };
        Ok(format!(
            "Prepared Handoff Card for {targets_str} (task: \"{task}\").{docs_note} You do NOT need to write a separate `交接: @...` line; finish with a concise reply."
        ))
    }
}

impl PlatformToolGroup for HandoffToolGroup {
    fn list_tools(&self, scope: &McpTurnScope) -> Vec<McpToolSpec> {
        if !scope.allow_handoff || !scope.is_group_chat || scope.room_id.trim().is_empty() {
            return Vec::new();
        }
        vec![McpToolSpec {
            name: "handoff_to_member",
            description: "Formally hand off the next step to 1-3 teammates in this group chat with a lightweight Task Card (what to do + what you provided + auto-linked room docs). ONLY call when your deliverable/proposal is ready and NO blocking user confirmation is missing (never combine with NEED_HUMAN).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "to_members": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Member key(s) (e.g. \"ag_1\", preferred so non-Chinese replies never lose target matching) or display name(s) of 1-3 teammates in this group to hand off to."
                    },
                    "task": {
                        "type": "string",
                        "description": "One concise sentence stating what the receiving teammate should do next (<= 160 chars)."
                    },
                    "provided": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional 1-4 concise bullet items summarizing what conclusions/artifacts you provided."
                    },
                    "room_doc_ids": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "description": "Optional room document IDs to attach (any docs written in this turn are auto-linked)."
                    }
                },
                "required": ["to_members", "task"]
            }),
            annotations: McpToolAnnotations::PLATFORM_ACTION,
        }]
    }

    fn call_tool(
        &self,
        tool_name: &str,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Option<Result<String, String>> {
        match tool_name {
            "handoff_to_member" => Some(self.handle_handoff_to_member(args, scope, effects)),
            _ => None,
        }
    }
}

/// Resolve raw teammate keys (`ag_1`, `@ag_1`, `<@ag_1>`) or display names against current room
/// members (exact key match first, then exact display/raw/nickname match, then unique contains),
/// strictly excluding the sender (`exclude_agent_id`) and Group Admin.
pub fn resolve_room_handoff_targets(
    raw_names: &[String],
    members: &[RoomMember],
    exclude_agent_id: &str,
    admin_agent_id: &str,
) -> (Vec<String>, Vec<String>) {
    let eligible: Vec<&RoomMember> = members
        .iter()
        .filter(|m| {
            m.agent.id != exclude_agent_id
                && (admin_agent_id.trim().is_empty() || m.agent.id != admin_agent_id)
        })
        .collect();

    let mut ids = Vec::new();
    let mut names = Vec::new();

    for raw in raw_names {
        let q = raw
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .trim()
            .trim_start_matches('@')
            .trim();
        if q.is_empty() {
            continue;
        }
        let leading_key = q
            .split(|c: char| c.is_whitespace() || matches!(c, '(' | '（' | ')' | '）' | ':' | '：'))
            .next()
            .unwrap_or("")
            .trim();
        let q_low = q.to_ascii_lowercase();
        let exact = eligible
            .iter()
            .find(|m| {
                m.agent.id.eq_ignore_ascii_case(q)
                    || (!leading_key.is_empty() && m.agent.id.eq_ignore_ascii_case(leading_key))
            })
            .or_else(|| {
                eligible.iter().find(|m| {
                    m.effective_name().eq_ignore_ascii_case(q)
                        || m.agent.name.eq_ignore_ascii_case(q)
                        || (!m.room_nickname.trim().is_empty()
                            && m.room_nickname.trim().eq_ignore_ascii_case(q))
                })
            });
        let matched = exact.copied().or_else(|| {
            let partial: Vec<&RoomMember> = eligible
                .iter()
                .copied()
                .filter(|m| {
                    m.effective_name().to_ascii_lowercase().contains(&q_low)
                        || m.agent.name.to_ascii_lowercase().contains(&q_low)
                })
                .collect();
            if partial.len() == 1 {
                Some(partial[0])
            } else {
                None
            }
        });
        if let Some(m) = matched {
            if !ids.contains(&m.agent.id) {
                ids.push(m.agent.id.clone());
                names.push(m.effective_name().to_string());
                if ids.len() >= MAX_HANDOFF_TARGETS {
                    break;
                }
            }
        }
    }
    (ids, names)
}

fn extract_string_list(
    args: &Map<String, Value>,
    array_key: &str,
    single_key: &str,
    max_items: usize,
) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = args.get(array_key).and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                if !out.iter().any(|x| x == s) {
                    out.push(s.to_string());
                    if out.len() >= max_items {
                        break;
                    }
                }
            }
        }
    }
    if out.is_empty() {
        if let Some(s) = args
            .get(single_key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push(s.to_string());
        }
    }
    out
}

fn extract_positive_ids(
    args: &Map<String, Value>,
    array_key: &str,
    single_key: &str,
    max_items: usize,
) -> Vec<i64> {
    let mut ids = Vec::new();
    if let Some(arr) = args.get(array_key).and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(id) = item.as_i64().filter(|&n| n > 0) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
                if ids.len() >= max_items {
                    break;
                }
            }
        }
    }
    if ids.is_empty() {
        if let Some(id) = args
            .get(single_key)
            .and_then(|v| v.as_i64())
            .filter(|&n| n > 0)
        {
            ids.push(id);
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::agent::CreateAgentInput;
    use crate::domain::room_doc::CreateRoomDocInput;
    use crate::infra::mcp::McpWrittenRoomDoc;
    use crate::infra::sqlite::agent_repo::AgentRepo;
    use crate::infra::sqlite::room_repo::NewRoomRecord;

    #[test]
    fn handoff_mcp_tool_validates_teammates_auto_links_written_docs_and_isolates_rooms() {
        let dir =
            std::env::temp_dir().join(format!("one-mcp-handoff-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Database::open(&dir.join("test.sqlite3")).unwrap();
        let agent_repo = AgentRepo::new(db.clone());
        let room_repo = RoomRepo::new(db.clone());
        let rdoc_repo = RoomDocRepo::new(db.clone());

        let mk_ag = |name: &str, title: &str| {
            agent_repo
                .create(&CreateAgentInput {
                    name: name.to_string(),
                    provider: "codex".to_string(),
                    title: title.to_string(),
                    personality: String::new(),
                    avatar_emoji: "🤖".to_string(),
                    avatar_color: "#2563eb".to_string(),
                    model: String::new(),
                    reasoning_effort: String::new(),
                    role_prompt: String::new(),
                    default_cwd: String::new(),
                    sandbox_mode: "readonly".to_string(),
                    enabled_skills: vec![],
                    node_id: String::new(),
                })
                .unwrap()
        };
        let arch = mk_ag("方案专家", "planning");
        let rev = mk_ag("审核专家", "review");

        let r1 = room_repo
            .create(&NewRoomRecord {
                name: "Room 1".to_string(),
                kind: "group".to_string(),
                workspace_id: "ws_default".to_string(),
                member_ids: vec![arch.id.clone(), rev.id.clone()],
                ..Default::default()
            })
            .unwrap();
        let r2 = room_repo
            .create(&NewRoomRecord {
                name: "Room 2".to_string(),
                kind: "group".to_string(),
                workspace_id: "ws_default".to_string(),
                member_ids: vec![arch.id.clone()],
                ..Default::default()
            })
            .unwrap();

        let other_doc = rdoc_repo
            .create(
                &r2.id,
                &CreateRoomDocInput {
                    title: "他群机密文档".to_string(),
                    category: "design".to_string(),
                    summary: "隔离测试".to_string(),
                    content: "# Secret".to_string(),
                    ..Default::default()
                },
            )
            .unwrap();

        let group = HandoffToolGroup::new(db.clone());
        let disabled = McpTurnScope {
            room_id: r1.id.clone(),
            is_group_chat: true,
            allow_handoff: false,
            ..Default::default()
        };
        assert!(group.list_tools(&disabled).is_empty());

        let scope = McpTurnScope {
            room_id: r1.id.clone(),
            agent_id: arch.id.clone(),
            agent_name: "方案专家".to_string(),
            is_group_chat: true,
            allow_handoff: true,
            ..Default::default()
        };
        assert_eq!(group.list_tools(&scope).len(), 1);

        let mut effects = McpTurnEffects::default();
        effects.push_written_room_doc(McpWrittenRoomDoc {
            id: 42,
            title: "接口国密安全方案".to_string(),
            category: "design".to_string(),
            summary: "SM4-GCM 方案".to_string(),
            version: 1,
            action: "created".to_string(),
        });

        // Self handoff must be rejected
        let mut self_args = Map::new();
        self_args.insert("to_members".to_string(), json!(["方案专家"]));
        self_args.insert("task".to_string(), json!("自己接自己"));
        assert!(group
            .call_tool("handoff_to_member", &self_args, &scope, &mut effects)
            .unwrap()
            .is_err());

        // Valid handoff to 审核专家 auto-links written doc #42 and strictly ignores Room 2's doc
        let mut ok_args = Map::new();
        ok_args.insert("to_members".to_string(), json!(["@审核专家"]));
        ok_args.insert("task".to_string(), json!("评审协议边界与 nonce 防重放设计"));
        ok_args.insert("provided".to_string(), json!(["SM4-GCM 加密方案", "XML 分层模型"]));
        ok_args.insert("room_doc_ids".to_string(), json!([other_doc.id]));
        let res = group
            .call_tool("handoff_to_member", &ok_args, &scope, &mut effects)
            .unwrap()
            .expect("valid handoff succeeds");
        assert!(res.contains("@审核专家"));

        let card = effects.handoff_card.expect("handoff card recorded");
        assert_eq!(card.to_agent_ids, vec![rev.id.clone()]);
        assert_eq!(card.to_names, vec!["审核专家"]);
        assert_eq!(card.task, "评审协议边界与 nonce 防重放设计");
        assert_eq!(card.provided.len(), 2);
        assert_eq!(card.room_docs.len(), 1);
        assert_eq!(card.room_docs[0].id, 42);

        // Key-based handoff (`@ag_x` / `ag_x`) resolves identically regardless of language.
        let mut key_effects = McpTurnEffects::default();
        let mut key_args = Map::new();
        key_args.insert("to_members".to_string(), json!([format!("@{}", rev.id)]));
        key_args.insert("task".to_string(), json!("Review plan"));
        let key_res = group
            .call_tool("handoff_to_member", &key_args, &scope, &mut key_effects)
            .unwrap()
            .expect("key-based handoff succeeds");
        assert!(key_res.contains("@审核专家"));
        let key_card = key_effects.handoff_card.expect("key handoff card recorded");
        assert_eq!(key_card.to_agent_ids, vec![rev.id]);
        assert_eq!(key_card.to_names, vec!["审核专家"]);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
