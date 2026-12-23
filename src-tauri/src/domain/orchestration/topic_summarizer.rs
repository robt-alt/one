use crate::domain::message::Message;
use crate::shared::text::clean_short;

/// Synthesize a crisp zero-cost topic index line from agent self-summaries (`meta.summary`),
/// falling back deterministically to user question + latest agent conclusion when omitted.
pub fn build_topic_summary(messages: &[Message]) -> String {
    let visible: Vec<&Message> = messages
        .iter()
        .filter(|m| m.sender_type != "system")
        .collect();
    if visible.is_empty() {
        return "（空话题）".to_string();
    }

    let first_user = visible
        .iter()
        .copied()
        .find(|m| m.sender_type == "user")
        .unwrap_or(visible[0]);
    let q_text = clean_short(&first_user.content, 36, " [代码] ");

    let agent_msgs: Vec<&Message> = visible
        .iter()
        .copied()
        .filter(|m| m.sender_type == "agent")
        .collect();
    if agent_msgs.is_empty() {
        return if q_text.is_empty() {
            "群内提问".to_string()
        } else {
            q_text
        };
    }

    let mut self_summaries: Vec<(String, String)> = Vec::new();
    for m in &agent_msgs {
        if let Some(s) = m.meta.get("summary").and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                let who = if m.sender_name.trim().is_empty() {
                    "成员".to_string()
                } else {
                    m.sender_name.trim().to_string()
                };
                self_summaries.push((who, clean_short(trimmed, 42, " [代码] ")));
            }
        }
    }

    if !self_summaries.is_empty() {
        if self_summaries.len() == 1 {
            let only = &self_summaries[0].1;
            return if q_text.is_empty() {
                only.clone()
            } else {
                format!("{q_text} → {only}")
            };
        }
        let picked: Vec<&(String, String)> = if self_summaries.len() <= 3 {
            self_summaries.iter().collect()
        } else {
            vec![
                &self_summaries[0],
                &self_summaries[self_summaries.len() - 2],
                &self_summaries[self_summaries.len() - 1],
            ]
        };
        let chain = picked
            .iter()
            .map(|(who, s)| format!("{who}：{s}"))
            .collect::<Vec<_>>()
            .join("；");
        return if q_text.is_empty() {
            chain
        } else {
            format!("{q_text} → {chain}")
        };
    }

    let last_agent = agent_msgs[agent_msgs.len() - 1];
    let tail = if let Some(hint) = last_agent
        .meta
        .get("next_hint")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        clean_short(hint, 42, " [代码] ")
    } else {
        let body = clean_short(&last_agent.content, 500, " [代码] ");
        let chars: Vec<char> = body.chars().collect();
        if chars.len() > 46 {
            let suffix: String = chars[chars.len() - 42..].iter().collect();
            format!("…{}", suffix.trim_start())
        } else {
            body
        }
    };

    if q_text.is_empty() {
        if tail.is_empty() {
            "群内讨论".to_string()
        } else {
            tail
        }
    } else if tail.is_empty() {
        q_text
    } else {
        format!("{q_text} → {tail}")
    }
}
