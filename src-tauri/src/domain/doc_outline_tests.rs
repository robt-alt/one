use super::*;

fn sample_doc(content: &str) -> DocRevision {
    DocRevision {
        doc_id: 36,
        version: 3,
        title: "存储、路由与交互契约".to_string(),
        category: "contract".to_string(),
        summary: "v3 契约".to_string(),
        content: content.to_string(),
        author_name: "方案专家".to_string(),
        created_at: 1_766_500_000.0,
    }
}

#[test]
fn parses_headings_ignoring_fenced_code_and_tracks_nested_subtrees() {
    let md = r#"顶部导言说明（在第一个标题之前）。

## 1. 背景与目标
背景正文内容。

```bash
# 这是 bash 注释，绝不能识别成 Markdown 标题
echo "ok"
```

## 2. SQLite 表结构
表结构正文内容。

## 3. 出处标与编译
总述。

### 3.1 出处标防伪
后端确定性写入 provenance。

### 3.2 两段式编译并发
本地 800ms 切句 + 后台 CAS 精修。

## 30. 附录
附录内容。
"#;

    let sections = parse_doc_sections(md);
    // S0 (preamble) + S1 (1.) + S2 (2.) + S3 (3.) + S4 (3.1) + S5 (3.2) + S6 (30.)
    assert_eq!(sections.len(), 7, "sections={sections:#?}");
    assert_eq!(sections[0].id, "S0");
    assert_eq!(sections[1].id, "S1");
    assert_eq!(sections[1].heading, "1. 背景与目标");
    assert_eq!(sections[2].id, "S2");
    assert_eq!(sections[3].id, "S3");
    assert_eq!(sections[3].heading, "3. 出处标与编译");
    assert_eq!(sections[4].id, "S4");
    assert_eq!(sections[4].heading, "3.1 出处标防伪");
    assert_eq!(sections[5].id, "S5");
    assert_eq!(sections[5].heading, "3.2 两段式编译并发");
    assert_eq!(sections[6].id, "S6");
    assert_eq!(sections[6].heading, "30. 附录");
    assert_eq!(count_doc_sections(md), 6);

    // S3 (## 3.) subtree covers S4 & S5 and stops right before S6 (## 30.)
    assert_eq!(sections[3].end_line, sections[6].start_line);
    assert_eq!(sections[4].end_line, sections[5].start_line);

    let doc = sample_doc(md);
    let outline = format_doc_outline_read("Room Doc", &doc);
    assert!(outline.contains("S1 [L"));
    assert!(outline.contains("## 3. 出处标与编译"));
    assert!(outline.contains("  - S4 [L"));
    assert!(!outline.contains("bash 注释"));

    // Selecting by §3.1 returns ONLY 3.1 (not 3.2 or 30.)
    let s31 = format_doc_sections_read("Room Doc", &doc, &["§3.1".to_string()], 16_000);
    assert!(s31.contains("后端确定性写入 provenance"), "s31={s31}");
    assert!(!s31.contains("本地 800ms 切句"), "s31={s31}");
    assert!(!s31.contains("表结构正文内容"), "s31={s31}");

    // Selecting "§3" matches "## 3." (with its children 3.1 & 3.2) and does NOT falsely match "## 30."
    let s3 = format_doc_sections_read("Room Doc", &doc, &["§3".to_string()], 16_000);
    assert!(s3.contains("后端确定性写入 provenance"), "s3={s3}");
    assert!(s3.contains("本地 800ms 切句"), "s3={s3}");
    assert!(!s3.contains("附录内容"), "s3={s3}");

    // Selecting BOTH parent S3 and child S4 deduplicates so S4 isn't printed twice
    let dedup = format_doc_sections_read(
        "Room Doc",
        &doc,
        &["S3".to_string(), "S4".to_string()],
        16_000,
    );
    assert_eq!(dedup.matches("后端确定性写入 provenance").count(), 1, "dedup={dedup}");

    // Selecting by title substring works cleanly
    let by_title = format_doc_sections_read("Room Doc", &doc, &["SQLite".to_string()], 16_000);
    assert!(by_title.contains("表结构正文内容"), "by_title={by_title}");
    assert!(!by_title.contains("附录内容"), "by_title={by_title}");

    // Unmatched selector falls back to showing the outline so caller can pick a valid S# ID
    let miss = format_doc_sections_read("Room Doc", &doc, &["不存在的章节".to_string()], 16_000);
    assert!(miss.contains("No sections matched"), "miss={miss}");
    assert!(miss.contains("S1 [L"), "miss={miss}");
}

#[test]
fn headingless_document_handles_outline_and_sections_gracefully() {
    let plain = "这是一段没有 Markdown 标题的纯文本说明。";
    let doc = sample_doc(plain);
    assert_eq!(count_doc_sections(plain), 0);

    let outline = format_doc_outline_read("Room Doc", &doc);
    assert!(outline.contains("No Markdown headings found"));

    let sec = format_doc_sections_read("Room Doc", &doc, &["S1".to_string()], 16_000);
    assert!(sec.contains("no Markdown headings"));
    assert!(sec.contains(plain));
}
