//! Multilingual prose cleaning, normalization, and similarity tokenization.
//!
//! Shared zero-dependency similarity engine used by:
//! - Phase 1/2: MMR redundancy suppression & lexical relevance in `memory_scorer`
//! - Phase 3: Zero-LLM Stage Report pre-check & range extension
//! - Phase 4: Dual-layer Experience deduplication & `dismissed` blacklist guard
//!
//! Design principle: compare **natural prose text** (Chinese, English, and other Unicode
//! alphabetic/CJK languages) while stripping non-prose artifacts such as fenced code blocks,
//! Markdown/HTML images, attachment markers, URLs, timestamps, `@mentions`, and platform
//! control tags.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

static FENCED_CODE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)```.*?```|~~~.*?~~~").unwrap());
static MD_IMAGE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!\[[^\]]*\]\([^)]*\)").unwrap());
static HTML_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)</?[a-z][^>]*>").unwrap());
static MD_LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([^\]]+)\]\([^)]*\)").unwrap());
static URL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:https?|ftp|file)://\S+").unwrap());
static ATTACHMENT_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[(?:附件|Attachment|图片|Image|代码|代码块|code)\s*(?:[:：][^\]]*)?\]").unwrap());
static PLATFORM_DIRECTIVE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\[(?:SUMMARY|NEXT|DONE|CITE_DOC|READ_DOC|FETCH|LEARN|WORK_ORDER|WORK_REWORK)(?:\s*[:：][^\]]*)?\]|【结论\s*[:：][^】]*】").unwrap()
});
static TIMESTAMP_HEADER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[\s*(?:\d{4}-)?\d{2}-\d{2}\s+\d{2}:\d{2}(?:\s+#\d+)?\s*\]").unwrap());
static MSG_ID_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|\s)#\d+\b").unwrap());
static MENTION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[\s(（\[【])@[\p{L}\p{N}_\-·]{1,32}").unwrap());
/// High-frequency conversational Chinese filler phrases replaced with a space BEFORE CJK bigram
/// extraction so they don't leave behind cross-boundary noise bigrams (e.g. "改一"/"下登" in "修改一下登录").
static CN_FILLER_PHRASE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        "一下|一个|一些|我们|你们|他们|麻烦|谢谢|好的|收到|明白|了解|觉得|感觉|看看|现在|目前|然后|因为|所以|如果|已经|应该|可以|需要|进行|这样|那样|这里|那里|刚才|之前|之后|关于|或者|没有|还是|什么|怎么|自己",
    )
    .unwrap()
});

/// Clean and normalize raw chat/document text down to pure comparable prose:
/// 1. Strips fenced code blocks, Markdown/HTML images, attachment markers, URLs,
///    timestamps, `#msg_id` tags, `@mentions`, and platform directives.
/// 2. Unwraps Markdown links `[text](url)` -> `text` so prose labels are preserved.
/// 3. Converts fullwidth ASCII (`Ａ-Ｚ`, `ａ-ｚ`, `０-９`, punctuation) & fullwidth space to ASCII.
pub fn normalize_prose_for_similarity(raw: &str) -> String {
    if raw.trim().is_empty() {
        return String::new();
    }

    let s = FENCED_CODE_RE.replace_all(raw, " ");
    let s = MD_IMAGE_RE.replace_all(&s, " ");
    let s = HTML_TAG_RE.replace_all(&s, " ");
    let s = ATTACHMENT_TAG_RE.replace_all(&s, " ");
    let s = PLATFORM_DIRECTIVE_RE.replace_all(&s, " ");
    let s = TIMESTAMP_HEADER_RE.replace_all(&s, " ");
    let s = MD_LINK_RE.replace_all(&s, " $1 ");
    let s = URL_RE.replace_all(&s, " ");
    let s = MENTION_RE.replace_all(&s, " ");
    let s = MSG_ID_TAG_RE.replace_all(&s, " ");
    let s = CN_FILLER_PHRASE_RE.replace_all(&s, " ");

    // Strip zero-width & invisible Unicode formatting characters (common in copied web/doc text),
    // normalize NBSP / fullwidth ASCII / fullwidth space to ASCII, and fold whitespace.
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for ch in s.chars() {
        if is_invisible_unicode(ch) {
            continue;
        }
        let mapped = match ch as u32 {
            0x00A0 | 0x3000 => ' ',
            0xFF01..=0xFF5E => char::from_u32((ch as u32) - 0xFEE0).unwrap_or(ch),
            _ => ch,
        };
        if mapped.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(mapped);
            prev_space = false;
        }
    }
    out.trim().to_string()
}

fn is_invisible_unicode(ch: char) -> bool {
    matches!(
        ch as u32,
        0x00AD // Soft hyphen
            | 0x200B..=0x200F // ZWSP, ZWNJ, ZWJ, LRM, RLM
            | 0x202A..=0x202E // Bidi embedding/override marks
            | 0x2060..=0x2064 // Word joiner & invisible operators
            | 0xFEFF // BOM / ZWNBSP
    )
}

/// Extract cleaned, normalized multilingual tokens from prose text:
/// - **CJK / Kana / Hangul**: splits on high-frequency Chinese functional particles before
///   extracting character bigrams and filtering common conversational stopwords.
/// - **English & Unicode alphabetic words**: lowercases, splits `camelCase`/`snake_case`/`kebab-case`
///   into normalized words, drops pure numbers/symbols (`---`, `2026`) and common English stopwords.
pub fn extract_similarity_tokens(text: &str) -> HashSet<String> {
    let cleaned = normalize_prose_for_similarity(text);
    let mut tokens = HashSet::new();
    let mut word_buf = String::new();
    let mut cjk_run: Vec<char> = Vec::new();

    for ch in cleaned.chars() {
        if is_cjk_or_kana_hangul(ch) {
            flush_word_buf(&mut word_buf, &mut tokens);
            if is_cjk_boundary_particle(ch) {
                flush_cjk_run(&mut cjk_run, &mut tokens);
            } else {
                cjk_run.push(ch);
            }
        } else if ch.is_alphabetic() || ch.is_numeric() || ch == '_' || ch == '-' {
            flush_cjk_run(&mut cjk_run, &mut tokens);
            word_buf.push(ch);
        } else {
            flush_word_buf(&mut word_buf, &mut tokens);
            flush_cjk_run(&mut cjk_run, &mut tokens);
        }
    }
    flush_word_buf(&mut word_buf, &mut tokens);
    flush_cjk_run(&mut cjk_run, &mut tokens);
    tokens
}

fn flush_word_buf(buf: &mut String, out: &mut HashSet<String>) {
    if buf.is_empty() {
        return;
    }
    let trimmed = buf.trim_matches(['-', '_']);
    if !trimmed.is_empty() {
        // Split camelCase, PascalCase, snake_case, and kebab-case into normalized lowercase subwords.
        let mut subwords: Vec<String> = Vec::new();
        for seg in trimmed.split(['-', '_']) {
            if seg.is_empty() {
                continue;
            }
            split_camel_case(seg, &mut subwords);
        }

        let mut normalized_parts: Vec<String> = Vec::with_capacity(subwords.len());
        for word in &subwords {
            let norm = normalize_english_inflection(word);
            if is_valid_word_token(&norm) {
                out.insert(norm.clone());
                normalized_parts.push(norm);
            }
        }
        // When a compound identifier has 2-3 meaningful parts (e.g. `token-meter` / `refreshToken`),
        // also emit a canonical `part1_part2` token so exact compound matches rank slightly sharper
        // while still sharing subwords (`refresh`, `token`) with plain English prose.
        if (2..=3).contains(&normalized_parts.len()) {
            out.insert(normalized_parts.join("_"));
        }
    }
    buf.clear();
}

fn split_camel_case(seg: &str, out: &mut Vec<String>) {
    let chars: Vec<char> = seg.chars().collect();
    if chars.is_empty() {
        return;
    }
    let mut cur = String::new();
    for i in 0..chars.len() {
        let c = chars[i];
        let prev = if i > 0 { Some(chars[i - 1]) } else { None };
        let next = chars.get(i + 1).copied();

        let boundary = match prev {
            Some(p) if p.is_lowercase() && c.is_uppercase() => true,
            Some(p) if p.is_uppercase() && c.is_uppercase() && next.is_some_and(char::is_lowercase) => {
                true
            }
            _ => false,
        };
        if boundary && !cur.is_empty() {
            out.push(cur.to_lowercase());
            cur.clear();
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        out.push(cur.to_lowercase());
    }
}

fn is_valid_word_token(word: &str) -> bool {
    let char_len = word.chars().count();
    if char_len < 2 {
        return false;
    }
    // Ignore pure numbers (dates, ports, message counts) while preserving alphanumeric tags (`m1`, `v2`, `http2`).
    if !word.chars().any(char::is_alphabetic) {
        return false;
    }
    if is_english_stopword(word) {
        return false;
    }
    true
}

/// Conservative zero-dependency English inflection normalizer (plurals / -ies / -ied / -ing / -ed)
/// with technical-noun guards so terms like `redis`, `status`, `macos`, `class`, `string` stay intact.
fn normalize_english_inflection(word: &str) -> String {
    if !word.is_ascii() || !word.bytes().all(|b| b.is_ascii_lowercase()) || word.len() < 4 {
        return word.to_string();
    }
    if matches!(
        word,
        "this" | "series" | "species" | "status" | "redis" | "macos" | "https" | "string" | "thing"
    ) {
        return word.to_string();
    }
    if word.len() >= 5 && word.ends_with("ies") && !matches!(word, "cookies" | "movies" | "proxies") {
        return format!("{}y", &word[..word.len() - 3]);
    }
    if word == "proxies" {
        return "proxy".to_string();
    }
    if word.len() >= 5 && word.ends_with("ied") {
        return format!("{}y", &word[..word.len() - 3]);
    }
    if word.len() >= 6 && word.ends_with("ying") {
        return format!("{}y", &word[..word.len() - 4]);
    }
    if word.len() >= 6 && word.ends_with("ing") && !word.ends_with("thing") && !word.ends_with("string") {
        let stem = collapse_doubled_tail(&word[..word.len() - 3]);
        if stem.len() >= 3 {
            return stem;
        }
    }
    if word.len() >= 5 && word.ends_with("ed") && !word.ends_with("eed") {
        let stem = collapse_doubled_tail(&word[..word.len() - 2]);
        if stem.len() >= 3 {
            return stem;
        }
    }
    if word.len() >= 5
        && (word.ends_with("shes")
            || word.ends_with("ches")
            || word.ends_with("xes")
            || word.ends_with("zes")
            || word.ends_with("sses"))
    {
        return word[..word.len() - 2].to_string();
    }
    if word.ends_with('s')
        && !word.ends_with("ss")
        && !word.ends_with("us")
        && !word.ends_with("is")
        && !word.ends_with("os")
    {
        return word[..word.len() - 1].to_string();
    }
    word.to_string()
}

fn collapse_doubled_tail(stem: &str) -> String {
    let bytes = stem.as_bytes();
    if bytes.len() >= 4
        && bytes[bytes.len() - 1] == bytes[bytes.len() - 2]
        && !matches!(bytes[bytes.len() - 1], b's' | b'l' | b'z' | b'f')
    {
        return stem[..stem.len() - 1].to_string();
    }
    stem.to_string()
}

fn flush_cjk_run(run: &mut Vec<char>, out: &mut HashSet<String>) {
    if run.len() == 1 {
        let single = run[0].to_string();
        if !is_cjk_stopword(&single) {
            out.insert(single);
        }
    } else if run.len() >= 2 {
        for win in run.windows(2) {
            let mut bi = String::with_capacity(6);
            bi.push(win[0]);
            bi.push(win[1]);
            if !is_cjk_stopword(&bi) {
                out.insert(bi);
            }
        }
    }
    run.clear();
}

fn is_cjk_or_kana_hangul(ch: char) -> bool {
    matches!(
        ch as u32,
        0x4E00..=0x9FFF
            | 0x3400..=0x4DBF
            | 0xF900..=0xFAFF
            | 0x3040..=0x30FF // Hiragana & Katakana
            | 0xAC00..=0xD7AF // Hangul Syllables
    )
}

/// High-frequency Chinese functional particles treated as natural word boundaries before bigram extraction,
/// so `"修改了登录的接口"` cleanly yields `{修改, 登录, 接口}` without noisy cross-boundary bigrams.
fn is_cjk_boundary_particle(ch: char) -> bool {
    matches!(
        ch,
        '的' | '了'
            | '在'
            | '是'
            | '把'
            | '被'
            | '给'
            | '和'
            | '与'
            | '及'
            | '并'
            | '也'
            | '都'
            | '就'
            | '很'
            | '请'
            | '帮'
            | '我'
            | '你'
            | '他'
            | '她'
            | '它'
            | '这'
            | '那'
            | '吗'
            | '呢'
            | '吧'
            | '啊'
            | '呀'
            | '哦'
            | '着'
            | '过'
            | '到'
            | '从'
            | '对'
            | '向'
    )
}

fn is_cjk_stopword(tok: &str) -> bool {
    matches!(
        tok,
        "一下"
            | "一个"
            | "一些"
            | "一致"
            | "一样"
            | "可以"
            | "已经"
            | "应该"
            | "需要"
            | "进行"
            | "目前"
            | "现在"
            | "然后"
            | "还是"
            | "因为"
            | "所以"
            | "如果"
            | "没有"
            | "觉得"
            | "感觉"
            | "看看"
            | "麻烦"
            | "谢谢"
            | "好的"
            | "收到"
            | "明白"
            | "了解"
            | "我们"
            | "你们"
            | "他们"
            | "自己"
            | "什么"
            | "怎么"
            | "这样"
            | "那样"
            | "这里"
            | "那里"
            | "刚才"
            | "之前"
            | "之后"
            | "关于"
            | "通过"
            | "或者"
    )
}

fn is_english_stopword(word: &str) -> bool {
    matches!(
        word,
        "in" | "on"
            | "at"
            | "to"
            | "of"
            | "is"
            | "be"
            | "by"
            | "as"
            | "or"
            | "if"
            | "it"
            | "we"
            | "he"
            | "so"
            | "do"
            | "no"
            | "up"
            | "an"
            | "my"
            | "me"
            | "us"
            | "am"
            | "the"
            | "and"
            | "for"
            | "with"
            | "this"
            | "that"
            | "from"
            | "into"
            | "have"
            | "has"
            | "had"
            | "been"
            | "being"
            | "will"
            | "would"
            | "could"
            | "should"
            | "just"
            | "also"
            | "then"
            | "than"
            | "when"
            | "what"
            | "which"
            | "where"
            | "there"
            | "their"
            | "they"
            | "them"
            | "your"
            | "yours"
            | "ours"
            | "about"
            | "after"
            | "before"
            | "please"
            | "thanks"
            | "thank"
            | "okay"
            | "sure"
            | "here"
            | "some"
            | "more"
            | "most"
            | "very"
            | "only"
            | "still"
            | "already"
            | "need"
            | "want"
            | "make"
            | "like"
            | "doing"
            | "done"
            | "are"
            | "was"
            | "were"
            | "not"
            | "but"
            | "can"
            | "all"
            | "any"
            | "our"
            | "out"
            | "use"
            | "using"
            | "used"
            | "get"
            | "got"
            | "let"
            | "its"
            | "you"
            | "how"
            | "why"
            | "who"
            | "now"
            | "too"
            | "yes"
            | "per"
            | "via"
            | "etc"
    )
}

/// Symmetric Jaccard similarity over cleaned multilingual prose tokens in `[0.0, 1.0]`.
pub fn bigram_jaccard(a: &str, b: &str) -> f64 {
    let ta = extract_similarity_tokens(a);
    let tb = extract_similarity_tokens(b);
    token_set_jaccard(&ta, &tb)
}

pub fn token_set_jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count();
    let union = a.len() + b.len() - inter;
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

/// Sørensen–Dice coefficient (`2|A∩B| / (|A| + |B|)`) — smoother than Jaccard for near-duplicate
/// rules and experience deduplication.
pub fn token_set_dice(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count();
    (2.0 * inter as f64) / (a.len() + b.len()) as f64
}

pub fn sorensen_dice(a: &str, b: &str) -> f64 {
    let ta = extract_similarity_tokens(a);
    let tb = extract_similarity_tokens(b);
    token_set_dice(&ta, &tb)
}

/// Asymmetric Containment (`|short ∩ long| / |short|`) — measures how much of `short` is already
/// covered by `long`. Ideal for Phase 3 Stage Report pre-checks (short follow-up vs longer report).
pub fn token_set_containment(short: &HashSet<String>, long: &HashSet<String>) -> f64 {
    if short.is_empty() || long.is_empty() {
        return 0.0;
    }
    let inter = short.intersection(long).count();
    inter as f64 / short.len() as f64
}

pub fn containment_ratio(short: &str, long: &str) -> f64 {
    let ts = extract_similarity_tokens(short);
    let tl = extract_similarity_tokens(long);
    token_set_containment(&ts, &tl)
}

/// Szymkiewicz–Simpson Overlap Coefficient (`|A∩B| / min(|A|, |B|)`) — symmetric subset detector.
pub fn token_set_overlap(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count();
    inter as f64 / a.len().min(b.len()) as f64
}

pub fn overlap_coefficient(a: &str, b: &str) -> f64 {
    let ta = extract_similarity_tokens(a);
    let tb = extract_similarity_tokens(b);
    token_set_overlap(&ta, &tb)
}

/// Query-focused overlap in `[0.0, 1.0]` (recall-weighted so short focused queries match longer items).
pub fn query_lexical_strength(query_tokens: &HashSet<String>, cand_tokens: &HashSet<String>) -> f64 {
    if query_tokens.is_empty() || cand_tokens.is_empty() {
        return 0.0;
    }
    let hits = query_tokens.intersection(cand_tokens).count();
    if hits == 0 {
        return 0.0;
    }
    let recall = hits as f64 / query_tokens.len() as f64;
    let jaccard = token_set_jaccard(query_tokens, cand_tokens);
    (0.75 * recall + 0.25 * jaccard).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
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
}
