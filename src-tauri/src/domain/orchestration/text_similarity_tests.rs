use super::*;

#[test]
fn strips_code_blocks_images_urls_mentions_and_platform_tags() {
    let raw = r#"
[12-23 14:30 #102] @架构师 请帮我看一下登录鉴权流程
![架构图](https://example.com/arch.png)
<img src="diagram.png" alt="ignored" />
[附件: design.png -> /tmp/design.png]
参考文档：[鉴权说明](https://docs.example.com/auth)
```rust
pub fn secret_code_block_only_symbol() { let x = 42; }
```
---
[SUMMARY: 登录鉴权流程] [CITE_DOC: #4] 【结论: APPROVED】
"#;
    let tokens = extract_similarity_tokens(raw);
    assert!(tokens.contains("登录"));
    assert!(tokens.contains("鉴权"));
    assert!(tokens.contains("流程"));
    assert!(tokens.contains("说明"));
    // Code blocks, images, URLs, mentions, markdown horizontal rules, and directives must be excluded
    assert!(!tokens.contains("secret"));
    assert!(!tokens.contains("secret_code_block_only_symbol"));
    assert!(!tokens.contains("example"));
    assert!(!tokens.contains("diagram"));
    assert!(!tokens.contains("design"));
    assert!(!tokens.contains("架构"));
    assert!(!tokens.contains("---"));
    assert!(!tokens.contains("approved"));
    assert!(!tokens.contains("summary"));
}

#[test]
fn normalizes_chinese_particles_fullwidth_and_multilingual_prose() {
    // Chinese functional particles & filler phrases act as clean word boundaries (zero noise bigrams)
    let sim_cn_same = bigram_jaccard("请帮我修改了登录的接口", "修改了登录的接口");
    assert!((sim_cn_same - 1.0).abs() < 1e-9, "same CN prose minus polite prefix should be 1.0, got {sim_cn_same}");
    let sim_cn_filler = bigram_jaccard("请帮我修改一下登录的接口", "修改登录的接口");
    assert!(sim_cn_filler >= 0.74, "CN prose minus filler phrase should score >= 0.75, got {sim_cn_filler}");
    let sim_cn_reordered = bigram_jaccard("请帮我修改一下登录的接口", "登录接口修改");
    assert!(sim_cn_reordered >= 0.58, "reordered CN prose should align strongly, got {sim_cn_reordered}");

    // Unrelated Chinese sentences sharing only particles/stopwords should have near-zero similarity
    let sim_unrelated = bigram_jaccard("我们现在可以看一下这个方案", "你们觉得已经没有结果了吗");
    assert!(sim_unrelated < 0.01, "stopword-only overlap should be 0, got {sim_unrelated}");

    // Fullwidth ASCII + camelCase / snake_case / kebab-case / English prose all align cleanly
    let sim_en_case = bigram_jaccard(
        "Please update the RefreshToken rotation policy in ＡＰＩ gateway",
        "refresh_token rotation policy for api-gateway",
    );
    assert!(sim_en_case > 0.65, "normalized EN/fullwidth prose should align strongly, got {sim_en_case}");

    // Pure English prose with stopwords stripped compares core semantics accurately
    let sim_en_prose = bigram_jaccard(
        "The authentication service should validate expired session cookies",
        "validate expired session cookies in authentication service",
    );
    assert!(sim_en_prose > 0.90, "English prose semantic match got {sim_en_prose}");

    // Code block differences do NOT affect prose similarity
    let a = "修复流式响应超时重试逻辑\n```ts\nconst alpha = 1;\nconst beta = 2;\n```";
    let b = "修复流式响应超时重试逻辑\n```python\ndef totally_different_code(): pass\n```";
    assert!((bigram_jaccard(a, b) - 1.0).abs() < 1e-9);
}

#[test]
fn strips_zero_width_chars_normalizes_english_inflections_and_measures_containment() {
    // Zero-width space & BOM hidden inside copied text must not split identical words
    let dirty = "Re\u{200B}fresh\u{FEFF}Token\u{00A0}超\u{200B}时重试";
    let clean = "refresh_token 超时重试";
    assert!(
        (bigram_jaccard(dirty, clean) - 1.0).abs() < 1e-9,
        "zero-width chars must vanish cleanly"
    );

    // English inflections align without mangling technical nouns (`redis`, `status`)
    let t1 = extract_similarity_tokens("Handling retries and timeouts for Redis proxies and policies");
    let t2 = extract_similarity_tokens("Handle retry timeout on redis proxy policy");
    let dice = token_set_dice(&t1, &t2);
    assert!(dice >= 0.75, "English inflection alignment dice={dice}");
    assert!(t1.contains("redis"));

    // Short follow-up vs long Stage Report: Jaccard is small, but Containment accurately catches continuation!
    let prev_report = "本阶段完成了登录鉴权服务改造，落地 JWT 签发与 Refresh Token 单次轮换防重放机制，\
            补充并发刷新锁保护并完成全量接口单元测试与压力验证，文档已同步至项目空间。";
    let short_followup = "顺手调整了下 Refresh Token 的单次轮换防重放过期时间";
    let jacc = bigram_jaccard(short_followup, prev_report);
    let cont = containment_ratio(short_followup, prev_report);
    assert!(cont >= 0.55, "Containment should recognize short follow-up continuation, got {cont} (jaccard={jacc})");
    assert!(cont > jacc * 3.0);
}
