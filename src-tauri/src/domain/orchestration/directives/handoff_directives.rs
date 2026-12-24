use regex::Regex;
use std::sync::LazyLock;

use crate::shared::text::strip_code;

use super::NUMBER_RE;

/// Structured fallback handoff directive for non-MCP providers:
/// `[HANDOFF: 给=@审核专家|任务=评审国密方案边界|提供=已完成SM4-GCM方案;已补齐数据模型|文档=#1]`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffCardDirective {
    pub to_raw: Vec<String>,
    pub task: String,
    pub provided: Vec<String>,
    pub room_doc_ids: Vec<i64>,
}

pub(super) static HANDOFF_CARD_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[(?:HANDOFF|交接卡|任务交接)\s*[:：]\s*([^\]]+?)\s*\]\s*$").unwrap()
});

fn split_list_items(raw: &str, max_items: usize) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split([';', '；', '、']) {
        let cleaned = part.trim().trim_start_matches(['-', '*', '·', ' ']).trim();
        if !cleaned.is_empty() && !out.iter().any(|x| x == cleaned) {
            out.push(cleaned.to_string());
            if out.len() >= max_items {
                break;
            }
        }
    }
    out
}

fn split_targets(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split([',', '，', '、', ';', '；', ' ']) {
        let cleaned = part.trim().trim_start_matches('@').trim();
        if !cleaned.is_empty() && !out.iter().any(|x| x == cleaned) {
            out.push(cleaned.to_string());
            if out.len() >= 3 {
                break;
            }
        }
    }
    out
}

/// Extract the last `[HANDOFF: ...]` card directive outside Markdown code blocks.
pub fn extract_handoff_card_directive(text: &str) -> Option<HandoffCardDirective> {
    let cleaned = strip_code(text);
    let mut found: Option<HandoffCardDirective> = None;

    for caps in HANDOFF_CARD_LINE_RE.captures_iter(&cleaned) {
        let body = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let mut to_raw: Vec<String> = Vec::new();
        let mut task = String::new();
        let mut provided: Vec<String> = Vec::new();
        let mut room_doc_ids: Vec<i64> = Vec::new();

        for seg in body.split(['|', '｜']) {
            let trimmed = seg.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=').or_else(|| trimmed.split_once('＝')) {
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim();
                if val.is_empty() {
                    continue;
                }
                match key.as_str() {
                    "to" | "target" | "targets" | "给" | "交给" | "目标" | "接收人" => {
                        for t in split_targets(val) {
                            if !to_raw.contains(&t) {
                                to_raw.push(t);
                            }
                        }
                    }
                    "task" | "todo" | "goal" | "任务" | "要干什么" | "做什么" | "事项" => {
                        task = val.to_string();
                    }
                    "provided" | "given" | "artifacts" | "提供" | "提供了什么" | "已提供" | "产出" => {
                        for item in split_list_items(val, 4) {
                            if !provided.contains(&item) {
                                provided.push(item);
                            }
                        }
                    }
                    "doc" | "docs" | "room_docs" | "room_doc_ids" | "文档" | "群文档" => {
                        for m in NUMBER_RE.find_iter(val) {
                            if let Ok(n) = m.as_str().parse::<i64>() {
                                if n > 0 && !room_doc_ids.contains(&n) && room_doc_ids.len() < 4 {
                                    room_doc_ids.push(n);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        if !to_raw.is_empty() && !task.is_empty() {
            found = Some(HandoffCardDirective {
                to_raw,
                task,
                provided,
                room_doc_ids,
            });
        }
    }

    found
}

/// Extract trailing task note after `交接: @成员名` on a legacy handoff line, if any.
pub fn extract_legacy_handoff_note(text: &str) -> String {
    let cleaned = strip_code(text);
    for caps in super::HANDOFF_LINE_RE.captures_iter(&cleaned) {
        let body = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
        // Strip leading `@Name` token(s) to see if there's an inline instruction right after
        let rest = body
            .split_whitespace()
            .skip_while(|tok| tok.starts_with('@'))
            .collect::<Vec<_>>()
            .join(" ");
        let trimmed = rest.trim_start_matches([':', '：', '-', '—', ',', '，', ' ']).trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_zh_and_en_handoff_card_directives_with_docs() {
        let zh = "已完成方案初稿。\n[HANDOFF: 给=@审核专家|任务=评审国密加解密协议与nonce防重放设计|提供=SM4-GCM+SM3方案;四层XML数据模型|文档=#1, #2]\n[SUMMARY: 提交方案交审核专家评审]";
        let parsed = extract_handoff_card_directive(zh).expect("zh handoff parsed");
        assert_eq!(parsed.to_raw, vec!["审核专家"]);
        assert_eq!(parsed.task, "评审国密加解密协议与nonce防重放设计");
        assert_eq!(parsed.provided, vec!["SM4-GCM+SM3方案", "四层XML数据模型"]);
        assert_eq!(parsed.room_doc_ids, vec![1, 2]);

        let en = "[HANDOFF: to=@Reviewer,@Dev|task=Review auth contract|provided=Updated OpenAPI spec;Added error codes|docs=#4]";
        let parsed_en = extract_handoff_card_directive(en).expect("en handoff parsed");
        assert_eq!(parsed_en.to_raw, vec!["Reviewer", "Dev"]);
        assert_eq!(parsed_en.task, "Review auth contract");
        assert_eq!(parsed_en.room_doc_ids, vec![4]);
    }
}
