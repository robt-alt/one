use super::*;

fn rev(version: i64, title: &str, summary: &str, content: &str) -> DocRevision {
    DocRevision {
        doc_id: 36,
        version,
        title: title.to_string(),
        category: "contract".to_string(),
        summary: summary.to_string(),
        content: content.to_string(),
        author_name: "方案专家".to_string(),
        created_at: 1_766_500_000.0,
    }
}

fn reconstruct_from_ops(old: &[String], new: &[String], ops: &[EditOp]) -> Vec<String> {
    let mut out = Vec::new();
    for &op in ops {
        match op {
            EditOp::Equal(oi, ni) => {
                assert_eq!(old[oi], new[ni], "Equal op mismatch");
                out.push(new[ni].clone());
            }
            EditOp::Delete(_) => {}
            EditOp::Insert(ni) => out.push(new[ni].clone()),
        }
    }
    out
}

#[test]
fn myers_edit_ops_accurately_reconstruct_diverse_line_edits() {
    let cases: Vec<(&[&str], &[&str])> = vec![
        (&[], &["a", "b"]),
        (&["a", "b"], &[]),
        (&["a", "b", "c"], &["a", "b", "c"]),
        (&["a", "b", "c"], &["a", "x", "c"]),
        (&["a", "b", "c"], &["z", "a", "b", "y", "c", "w"]),
        (&["a", "b", "c", "d", "e"], &["b", "d"]),
        (
            &["# 标题", "第一段", "旧规则 A", "旧规则 B", "结尾"],
            &["# 标题", "第一段", "新规则 A+", "结尾", "补充附录"],
        ),
    ];

    for (raw_old, raw_new) in cases {
        let old: Vec<String> = raw_old.iter().map(|s| s.to_string()).collect();
        let new: Vec<String> = raw_new.iter().map(|s| s.to_string()).collect();
        let ops = compute_edit_ops(&old, &new).expect("small edit distance must succeed");
        assert_eq!(reconstruct_from_ops(&old, &new, &ops), new);
    }
}

#[test]
fn format_versioned_doc_read_delivers_full_diff_unchanged_and_fallbacks_cleanly() {
    let section_1 = "## 1. 背景与目标\n".to_string()
        + &"本节固定背景说明用于模拟真实长文档正文保持不变的段落内容。\n".repeat(20);
    let section_2_v1 = "## 2. 出处标防伪\n- 旧规则：仅前端展示出处标签\n- 校验方式：客户端透传\n";
    let section_2_v2 =
        "## 2. 出处标防伪\n- 新规则：后端确定性写入每题 provenance（human / butler_confirmed / butler_unreviewed）\n- 校验方式：服务端签名强校验\n";
    let section_3 = "## 3. 兼容策略\n".to_string()
        + &"本节固定兼容约束保持原样不改动，确保 diff 远小于全文。\n".repeat(20);

    let v1_body = format!("{section_1}\n{section_2_v1}\n{section_3}");
    let v2_body = format!("{section_1}\n{section_2_v2}\n{section_3}");
    let r1 = rev(1, "存储契约", "初版契约", &v1_body);
    let r2 = rev(2, "存储契约", "补齐出处标防伪", &v2_body);

    // 1. Unread -> full document content
    let unread = format_versioned_doc_read(
        "Room Doc",
        &r2,
        None,
        None,
        DocReadMode::Auto,
        16_000,
        |_| Some(r1.clone()),
    );
    assert!(unread.contains("=== Room Doc #36 (v2"));
    assert!(unread.contains("本节固定背景说明"));
    assert!(unread.contains("新规则：后端确定性写入"));

    // 2. Previously read v1 -> compact unified diff with Markdown section heading anchor
    let diff_out = format_versioned_doc_read(
        "Room Doc",
        &r2,
        Some(1),
        None,
        DocReadMode::Auto,
        16_000,
        |v| (v == 1).then(|| r1.clone()),
    );
    assert!(diff_out.contains("Diff v1 → v2"), "diff_out={diff_out}");
    assert!(diff_out.contains("## 2. 出处标防伪"), "diff_out={diff_out}");
    assert!(diff_out.contains("- - 旧规则") || diff_out.contains("-- 旧规则"), "diff_out={diff_out}");
    assert!(diff_out.contains("+- 新规则：后端确定性写入"), "diff_out={diff_out}");
    assert!(
        diff_out.chars().count() < v2_body.chars().count() / 2,
        "diff must be much smaller than full doc ({} vs {})",
        diff_out.chars().count(),
        v2_body.chars().count()
    );

    // 3. Already read latest v2 in Auto mode -> concise unchanged notice
    let unchanged = format_versioned_doc_read(
        "Room Doc",
        &r2,
        Some(2),
        None,
        DocReadMode::Auto,
        16_000,
        |_| unreachable!("should not load snapshot when already at latest"),
    );
    assert!(unchanged.contains("Unchanged since v2"), "unchanged={unchanged}");
    assert!(unchanged.contains("mode: \"full\""), "unchanged={unchanged}");

    // 4. Explicit mode=Full overrides read_latest & returns complete body
    let forced_full = format_versioned_doc_read(
        "Room Doc",
        &r2,
        Some(2),
        None,
        DocReadMode::Full,
        16_000,
        |_| unreachable!("full mode skips snapshot load"),
    );
    assert!(forced_full.contains("本节固定背景说明"));
    assert!(forced_full.contains("本节固定兼容约束"));

    // 5. Metadata-only change (identical content, updated summary) -> NoContentChange notice
    let r2_meta = rev(2, "存储契约（定稿）", "仅改标题和摘要", &v1_body);
    let meta_only = format_versioned_doc_read(
        "Room Doc",
        &r2_meta,
        Some(1),
        None,
        DocReadMode::Auto,
        16_000,
        |_| Some(r1.clone()),
    );
    assert!(meta_only.contains("Body content unchanged since v1"), "meta_only={meta_only}");
    assert!(meta_only.contains("Title changed"), "meta_only={meta_only}");

    // 6. Massive rewrite in Auto mode -> automatically falls back to full content
    let rewritten = (0..35)
        .map(|i| format!("全新重写段落 {i}：完全不同的方案架构与数据表定义内容说明。"))
        .collect::<Vec<_>>()
        .join("\n");
    let r3_rewrite = rev(3, "存储契约", "整篇重写", &rewritten);
    let fallback_full = format_versioned_doc_read(
        "Room Doc",
        &r3_rewrite,
        Some(1),
        None,
        DocReadMode::Auto,
        16_000,
        |_| Some(r1.clone()),
    );
    assert!(fallback_full.contains("returning full v3 content"), "fallback_full={fallback_full}");
    assert!(fallback_full.contains("全新重写段落 0"));

    // 7. Missing base snapshot -> graceful fallback to full content
    let missing_snap = format_versioned_doc_read(
        "Room Doc",
        &r2,
        Some(1),
        None,
        DocReadMode::Auto,
        16_000,
        |_| None,
    );
    assert!(missing_snap.contains("Version snapshot v1 unavailable"), "missing_snap={missing_snap}");
    assert!(missing_snap.contains("新规则：后端确定性写入"));
}

#[test]
fn compute_structured_doc_diff_returns_hunks_line_numbers_and_meta_changes() {
    let r1 = rev(
        1,
        "UI 规范 v1",
        "初版窄轨设计",
        "## 1. 导航栏\n- 左侧 220px 固定栏\n- 顶部提示条\n\n## 2. 配色\n- 浅灰背景\n",
    );
    let r2 = rev(
        2,
        "UI 规范 v2",
        "升级 52px 窄轨 + 248px 浮层",
        "## 1. 导航栏\n- 左侧 52px 常驻窄轨\n- 悬停弹出 248px 浮层\n- 右下角 Toast 提示\n\n## 2. 配色\n- 浅灰背景\n",
    );

    let diff = compute_structured_doc_diff(&r1, &r2);
    assert_eq!(diff.status, "diff");
    assert_eq!(diff.from_version, 1);
    assert_eq!(diff.to_version, 2);
    assert_eq!(diff.meta_changes.len(), 2);
    assert_eq!(diff.meta_changes[0].field, "title");
    assert_eq!(diff.meta_changes[1].field, "summary");
    assert_eq!(diff.removed_lines, 2);
    assert_eq!(diff.added_lines, 3);
    assert_eq!(diff.hunks.len(), 1);
    assert_eq!(diff.hunks[0].heading.as_deref(), Some("## 1. 导航栏"));
    assert!(diff.hunks[0].lines.iter().any(|l| l.kind == "del" && l.old_line == Some(2)));
    assert!(diff.hunks[0].lines.iter().any(|l| l.kind == "add" && l.new_line == Some(2)));

    // Identical content with title-only update -> status = unchanged, meta_changes populated
    let r1_meta = rev(2, "UI 规范 v1.1", "初版窄轨设计", &r1.content);
    let meta_only = compute_structured_doc_diff(&r1, &r1_meta);
    assert_eq!(meta_only.status, "unchanged");
    assert!(meta_only.hunks.is_empty());
    assert_eq!(meta_only.meta_changes.len(), 1);
}
