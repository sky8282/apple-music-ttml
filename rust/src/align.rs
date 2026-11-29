use regex::Regex;
use std::sync::OnceLock;
use std::collections::HashMap;
use crate::locale::is_cjk;
use crate::filter::re_html_tags;

#[derive(Clone, Debug)]
pub(crate) struct TimedToken {
    pub(crate) start: f64,
    pub(crate) end: f64,
    pub(crate) text: String,
    pub(crate) is_bg: bool,
    pub(crate) has_space_after: bool,
    pub(crate) has_break_punct_after: bool,
}

struct SpanFrame {
    tag_start: usize,
    content_start: usize,
    begin: Option<f64>,
    end: Option<f64>,
    has_timed_child: bool,
    is_bg: bool,
    bg_group: usize,
}

struct LeafSpan {
    start_byte: usize,
    end_byte: usize,
    inner_start: usize,
    inner_end: usize,
    begin_sec: f64,
    end_sec: f64,
    is_bg: bool,
    bg_group: usize,
}

struct TranslationUnit {
    text: String,
    body: String,
    weight: f64,
    break_before_affinity: f64,
    has_sustain_punct: bool,
    is_modal_tail: bool,
    is_interjection: bool,
}

struct SegmentAnchor {
    unit_idx: usize,
    tok_idx: usize,
    is_pause_boundary: bool,
    priority: u8,
    cost: f64,
}

fn re_begin_attr() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)begin="([^"]+)""#).unwrap())
}

fn re_end_attr() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)end="([^"]+)""#).unwrap())
}

fn re_multi_space() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r" +").unwrap())
}

pub(crate) fn parse_time_seconds(time_str: &str) -> Option<f64> {
    let cleaned = time_str.trim().trim_end_matches('s');
    if cleaned.contains(':') {
        let parts: Vec<&str> = cleaned.split(':').collect();
        if parts.len() >= 2 {
            let s: f64 = parts[parts.len() - 1].parse().ok()?;
            let mut m: f64 = parts[parts.len() - 2].parse().ok()?;
            if parts.len() > 2 {
                let h: f64 = parts[parts.len() - 3].parse().ok()?;
                m += h * 60.0;
            }
            return Some(m * 60.0 + s);
        }
        None
    } else {
        cleaned.parse::<f64>().ok()
    }
}

fn format_time_parts(secs: f64) -> (u64, u64, u64) {
    let total_cs = (secs.max(0.0) * 100.0).round() as u64;
    let m = total_cs / 6000;
    let rem = total_cs % 6000;
    (m, rem / 100, rem % 100)
}

pub(crate) fn format_line_time(secs: f64) -> String {
    let (m, s, cs) = format_time_parts(secs);
    format!("[{:02}:{:02}.{:02}]", m, s, cs)
}

pub(crate) fn format_word_time(secs: f64) -> String {
    let (m, s, cs) = format_time_parts(secs);
    format!("<{:02}:{:02}.{:02}>", m, s, cs)
}

pub(crate) fn convert_time_line(time_str: &str, offset_sec: f64) -> String {
    match parse_time_seconds(time_str) {
        Some(secs) => format_line_time((secs + offset_sec).max(0.0)),
        None => "[00:00.00]".to_string(),
    }
}

pub(crate) fn clamp_line_tokens_end(
    tokens: &mut [TimedToken],
    next_line_start: Option<f64>,
) -> f64 {
    if tokens.is_empty() {
        return 0.0;
    }
    if let Some(ns) = next_line_start {
        let max_end = tokens.iter().map(|t| t.end).fold(0.0f64, f64::max);
        let last_start = tokens
            .iter()
            .filter(|t| t.start < ns - 0.04 && has_lexical_content(&t.text))
            .map(|t| t.start)
            .fold(None, |acc: Option<f64>, s| Some(acc.map_or(s, |a| a.max(s))))
            .or_else(|| {
                tokens
                    .iter()
                    .filter(|t| t.start < ns - 0.04)
                    .map(|t| t.start)
                    .fold(None, |acc: Option<f64>, s| Some(acc.map_or(s, |a| a.max(s))))
            });
        if let Some(ls) = last_start {
            let avail = ns - ls;
            let margin = (avail * 0.12).clamp(0.03, 0.08);
            let min_keep = (avail * 0.50).min(0.12).max(0.04);
            let cap = (ns - margin).max(ls + min_keep).min(ns - 0.03);
            if max_end > cap {
                for tok in tokens.iter_mut() {
                    if tok.start < cap && tok.end > cap {
                        tok.end = cap;
                    } else if tok.start >= cap && tok.start < ns - 0.04 && tok.end > ns - 0.04 {
                        tok.end = ns - 0.04;
                    }
                }
            }
        }
    }
    tokens.iter().map(|t| t.end).fold(0.0f64, f64::max)
}

pub(crate) fn is_phrase_break_punct(c: char) -> bool {
    matches!(
        c,
        ',' | '，' | '、' | ';' | '；' | ':' | '：' | '!' | '！' | '?' | '？' | '…' | '—' | '。'
    )
}

fn is_strong_break_punct(c: char) -> bool {
    matches!(c, '。' | '!' | '！' | '?' | '？' | ';' | '；' | '…' | '—')
}

fn is_sustain_punct(c: char) -> bool {
    matches!(c, '…' | '—' | '~' | '～' | '!' | '！' | '?' | '？')
}

fn phrase_break_strength(sep: &str) -> f64 {
    if sep.is_empty() {
        return 0.0;
    }
    if sep.chars().any(is_strong_break_punct) {
        return 1.0;
    }
    if sep.chars().any(|c| matches!(c, ',' | '，' | ':' | '：')) {
        return 0.65;
    }
    if sep.contains('、') {
        return 0.40;
    }
    if sep.contains('\u{3000}') || sep.chars().filter(|c| c.is_whitespace()).count() >= 2 {
        return 0.60;
    }
    0.35
}

fn is_open_punct(c: char) -> bool {
    matches!(c, '(' | '（' | '[' | '【' | '《' | '「' | '『' | '“' | '‘' | '‹' | '«')
}

fn is_trail_punct(c: char) -> bool {
    matches!(
        c,
        ')' | '）'
            | ']'
            | '】'
            | '》'
            | '」'
            | '』'
            | '”'
            | '’'
            | '›'
            | '»'
            | ','
            | '，'
            | '.'
            | '。'
            | '、'
            | ';'
            | '；'
            | ':'
            | '：'
            | '!'
            | '！'
            | '?'
            | '？'
            | '…'
            | '—'
            | '~'
            | '～'
    )
}

fn is_small_kana(c: char) -> bool {
    matches!(
        c,
        'ぁ' | 'ぃ'
            | 'ぅ'
            | 'ぇ'
            | 'ぉ'
            | 'っ'
            | 'ゃ'
            | 'ゅ'
            | 'ょ'
            | 'ゎ'
            | 'ァ'
            | 'ィ'
            | 'ゥ'
            | 'ェ'
            | 'ォ'
            | 'ッ'
            | 'ャ'
            | 'ュ'
            | 'ョ'
            | 'ヮ'
            | 'ー'
    )
}

fn is_kana(c: char) -> bool {
    ('\u{3040}'..='\u{30FF}').contains(&c)
}

fn is_non_cjk_vowel(c: char) -> bool {
    matches!(
        c,
        'a' | 'e'
            | 'i'
            | 'o'
            | 'u'
            | 'y'
            | 'á'
            | 'à'
            | 'â'
            | 'ä'
            | 'ã'
            | 'å'
            | 'ā'
            | 'é'
            | 'è'
            | 'ê'
            | 'ë'
            | 'ē'
            | 'í'
            | 'ì'
            | 'î'
            | 'ï'
            | 'ī'
            | 'ó'
            | 'ò'
            | 'ô'
            | 'ö'
            | 'õ'
            | 'ø'
            | 'ō'
            | 'ú'
            | 'ù'
            | 'û'
            | 'ü'
            | 'ū'
            | 'ý'
            | 'ÿ'
            | 'æ'
            | 'œ'
            | 'а'
            | 'е'
            | 'ё'
            | 'и'
            | 'о'
            | 'у'
            | 'ы'
            | 'э'
            | 'ю'
            | 'я'
    )
}

fn has_lexical_content(text: &str) -> bool {
    text.chars().any(|c| c.is_alphanumeric() || is_cjk(c))
}

fn sanitize_orig_tokens(orig_tokens: &[TimedToken]) -> Vec<TimedToken> {
    let mut valid: Vec<TimedToken> = Vec::with_capacity(orig_tokens.len());
    let mut fallback: Vec<TimedToken> = Vec::new();
    for tok in orig_tokens {
        if tok.text.trim().is_empty() || tok.end < tok.start {
            continue;
        }
        fallback.push(tok.clone());
        if has_lexical_content(&tok.text) {
            valid.push(tok.clone());
        } else if let Some(prev) = valid.last_mut() {
            if prev.is_bg == tok.is_bg {
                if tok.has_space_after || tok.text.chars().any(|c| c.is_whitespace()) {
                    prev.has_space_after = true;
                }
                if tok.has_break_punct_after
                    || tok
                        .text
                        .chars()
                        .any(|c| is_phrase_break_punct(c) || c == '.')
                {
                    prev.has_break_punct_after = true;
                }
            }
        }
    }
    if valid.is_empty() {
        fallback
    } else {
        valid
    }
}

fn is_cjk_light_particle(c: char) -> bool {
    matches!(
        c,
        '的' | '地' | '得' | '了' | '着' | '过' | '過' | '们' | '們' | '之' | '于' | '於' | '与' | '與' | '和' | '或' | '而'
    )
}

fn is_cjk_enclitic(c: char) -> bool {
    matches!(
        c,
        '的' | '地'
            | '得'
            | '了'
            | '着'
            | '过'
            | '過'
            | '们'
            | '們'
            | '吧'
            | '呢'
            | '吗'
            | '嗎'
            | '啊'
            | '呀'
            | '啦'
            | '嘛'
            | '呐'
            | '吶'
            | '呗'
            | '唄'
            | '罢'
            | '罷'
    )
}

fn is_cjk_modal_particle(c: char) -> bool {
    matches!(
        c,
        '啊' | '呀'
            | '哦'
            | '噢'
            | '喔'
            | '哇'
            | '呢'
            | '吧'
            | '嘛'
            | '啦'
            | '呐'
            | '吶'
            | '耶'
            | '哈'
            | '哼'
            | '呜'
            | '嗚'
            | '哟'
            | '喲'
            | '哎'
            | '唉'
    )
}

fn is_cjk_clause_starter(c: char) -> bool {
    matches!(
        c,
        '我' | '你'
            | '您'
            | '他'
            | '她'
            | '它'
            | '这'
            | '這'
            | '那'
            | '但'
            | '可'
            | '却'
            | '卻'
            | '就'
            | '也'
            | '还'
            | '還'
            | '又'
            | '而'
            | '因'
            | '所'
            | '如'
            | '若'
            | '当'
            | '當'
            | '在'
            | '把'
            | '被'
            | '给'
            | '給'
            | '让'
            | '讓'
            | '向'
            | '从'
            | '從'
            | '已'
            | '正'
            | '只'
            | '都'
            | '再'
            | '别'
            | '別'
            | '不'
            | '没'
            | '沒'
            | '总'
            | '總'
            | '像'
            | '想'
            | '要'
            | '会'
            | '會'
            | '能'
            | '愿'
            | '願'
    )
}

fn is_en_function_word(word: &str) -> bool {
    let lower = word
        .trim_matches(|c: char| !c.is_ascii_alphabetic() && c != '\'')
        .to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "a" | "an"
            | "the"
            | "to"
            | "of"
            | "in"
            | "on"
            | "at"
            | "for"
            | "by"
            | "with"
            | "and"
            | "or"
            | "but"
            | "is"
            | "am"
            | "are"
            | "was"
            | "were"
            | "be"
            | "been"
            | "it"
            | "its"
            | "as"
            | "so"
            | "if"
            | "my"
            | "your"
            | "his"
            | "her"
            | "our"
            | "their"
            | "that"
            | "this"
            | "from"
            | "into"
            | "than"
            | "then"
            | "do"
            | "does"
            | "did"
    )
}

fn collapse_ascii_runs(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev = '\0';
    for c in s.chars() {
        let lc = c.to_ascii_lowercase();
        if lc.is_ascii_alphabetic() {
            if lc != prev {
                out.push(lc);
                prev = lc;
            }
        }
    }
    out
}

fn vocalization_class(text: &str) -> Option<u8> {
    let trimmed = text.trim_matches(|c: char| !c.is_alphanumeric() && !is_cjk(c));
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() == 1 {
        let c = trimmed.chars().next().unwrap();
        return match c {
            '哦' | '噢' | '喔' | '哇' => Some(1),
            '啊' | '哈' => Some(2),
            '耶' => Some(3),
            '嘿' | '喂' => Some(4),
            '嗯' => Some(5),
            '啦' | '呐' | '吶' | '哒' | '噠' => Some(6),
            '呜' | '嗚' => Some(7),
            _ => None,
        };
    }
    if !trimmed.is_ascii() {
        return None;
    }
    let raw_lower = trimmed.to_ascii_lowercase();
    let collapsed = collapse_ascii_runs(&raw_lower);
    match collapsed.as_str() {
        "oh" | "woah" | "whoa" | "wo" => Some(1),
        "o" if raw_lower.len() >= 2 => Some(1),
        "ah" | "ha" | "hah" => Some(2),
        "a" if raw_lower.len() >= 2 => Some(2),
        "yeah" | "yea" | "ya" | "ye" => Some(3),
        "hey" | "ay" | "eh" => Some(4),
        "m" | "hm" | "uh" | "um" => Some(5),
        "la" | "na" | "da" => Some(6),
        "wu" | "hu" => Some(7),
        _ => None,
    }
}

fn normalize_anchor_key(text: &str) -> String {
    let key: String = text
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if key.len() < 2 || is_en_function_word(&key) {
        return String::new();
    }
    key
}

fn lexical_pair_match(unit_body: &str, tok_text: &str) -> u8 {
    let u_key = normalize_anchor_key(unit_body);
    if !u_key.is_empty() && u_key == normalize_anchor_key(tok_text) {
        return 2;
    }
    if let Some(u_voc) = vocalization_class(unit_body) {
        if vocalization_class(tok_text) == Some(u_voc) {
            return 1;
        }
    }
    0
}

fn has_stretched_vowel(text: &str) -> bool {
    if text.chars().any(|c| matches!(c, '…' | '~' | '～')) {
        return true;
    }
    let mut prev = '\0';
    let mut run = 0usize;
    for c in text.chars() {
        if c.is_ascii_alphabetic() {
            let lc = c.to_ascii_lowercase();
            if lc == prev {
                run += 1;
                if run >= 3 {
                    return true;
                }
            } else {
                prev = lc;
                run = 1;
            }
        } else {
            prev = '\0';
            run = 0;
        }
    }
    false
}

fn find_tag_close(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    let mut quote: u8 = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn has_ttm_role(attrs: &str, role: &str) -> bool {
    let lower = attrs.to_ascii_lowercase();
    let needle_dq = format!("ttm:role=\"{}\"", role);
    let needle_sq = format!("ttm:role='{}'", role);
    lower.contains(&needle_dq) || lower.contains(&needle_sq)
}

fn has_outer_parens(text: &str) -> bool {
    let chars: Vec<char> = text.trim().chars().collect();
    if chars.len() < 2 {
        return false;
    }
    let open = chars[0];
    let close = match open {
        '(' => ')',
        '（' => '）',
        _ => return false,
    };
    if *chars.last().unwrap() != close {
        return false;
    }
    let mut depth = 0usize;
    for (idx, &ch) in chars.iter().enumerate() {
        if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                return idx == chars.len() - 1;
            }
        }
    }
    false
}

fn ensure_bg_parens(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() || has_outer_parens(trimmed) {
        trimmed.to_string()
    } else {
        format!("({})", trimmed)
    }
}

fn insert_cp_in_leading_paren(text: &str) -> String {
    let trimmed = text.trim_start();
    if trimmed.is_empty() {
        return text.to_string();
    }
    let leading_ws = &text[..text.len() - trimmed.len()];
    let first = trimmed.chars().next().unwrap();
    if first == '(' || first == '（' {
        let open_len = first.len_utf8();
        let rest = trimmed[open_len..].trim_start();
        if rest.starts_with("CP：") || rest.starts_with("CP:") {
            text.to_string()
        } else {
            format!("{}{}CP：{}", leading_ws, &trimmed[..open_len], rest)
        }
    } else if trimmed.starts_with("CP：") || trimmed.starts_with("CP:") {
        text.to_string()
    } else {
        format!("{}CP：{}", leading_ws, trimmed)
    }
}

fn format_bg_cp(text: &str) -> String {
    insert_cp_in_leading_paren(&ensure_bg_parens(text))
}

fn decode_plain_xml(xml: &str) -> String {
    let stripped = re_html_tags().replace_all(xml, "");
    let decoded = html_escape::decode_html_entities(&stripped);
    re_multi_space().replace_all(&decoded, " ").trim().to_string()
}

pub(crate) fn split_role_spans(xml: &str, role: &str) -> (String, Vec<String>, bool) {
    let bytes = xml.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    let mut main_out = String::with_capacity(xml.len());
    let mut extracted = Vec::new();
    let mut first_role_before_main = false;
    let mut seen_main_text = false;
    let mut cursor = 0;

    let mut depth = 0usize;
    let mut capture_depth: Option<usize> = None;
    let mut capture_outer_start = 0usize;
    let mut capture_inner_start = 0usize;

    while i < n {
        if bytes[i] == b'<' {
            if i + 5 <= n
                && bytes[i + 1..i + 5].eq_ignore_ascii_case(b"span")
                && (i + 5 == n
                    || bytes[i + 5].is_ascii_whitespace()
                    || bytes[i + 5] == b'>'
                    || bytes[i + 5] == b'/')
            {
                if let Some(gt) = find_tag_close(bytes, i + 5) {
                    let self_closing = gt > i + 5 && bytes[gt - 1] == b'/';
                    if !self_closing {
                        depth += 1;
                        if capture_depth.is_none() && has_ttm_role(&xml[i + 5..gt], role) {
                            let before_chunk = &xml[cursor..i];
                            if !re_html_tags().replace_all(before_chunk, "").trim().is_empty() {
                                seen_main_text = true;
                            }
                            if extracted.is_empty() && !seen_main_text {
                                first_role_before_main = true;
                            }
                            main_out.push_str(before_chunk);
                            capture_depth = Some(depth);
                            capture_outer_start = i;
                            capture_inner_start = gt + 1;
                        }
                    }
                    i = gt + 1;
                    continue;
                }
            } else if i + 6 <= n
                && bytes[i + 1..i + 6].eq_ignore_ascii_case(b"/span")
                && (i + 6 == n || bytes[i + 6].is_ascii_whitespace() || bytes[i + 6] == b'>')
            {
                if let Some(gt) = find_tag_close(bytes, i + 6) {
                    if let Some(cd) = capture_depth {
                        if depth == cd {
                            extracted.push(xml[capture_inner_start..i].to_string());
                            cursor = gt + 1;
                            capture_depth = None;
                        }
                    }
                    if depth > 0 {
                        depth -= 1;
                    }
                    i = gt + 1;
                    continue;
                }
            }
        }
        i += 1;
    }

    if capture_depth.is_some() {
        main_out.push_str(&xml[capture_outer_start..]);
    } else if cursor < n {
        main_out.push_str(&xml[cursor..]);
    }

    (main_out, extracted, first_role_before_main)
}

fn split_paren_bg(text: &str, bg_first: bool) -> Option<(String, String)> {
    let trimmed = text.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() < 3 {
        return None;
    }
    if !bg_first {
        let last = *chars.last()?;
        let open = match last {
            ')' => '(',
            '）' => '（',
            _ => return None,
        };
        let mut depth = 0usize;
        let mut open_idx = None;
        for (idx, &ch) in chars.iter().enumerate().rev() {
            if ch == last {
                depth += 1;
            } else if ch == open {
                depth -= 1;
                if depth == 0 {
                    open_idx = Some(idx);
                    break;
                }
            }
        }
        let oi = open_idx?;
        if oi == 0 || oi + 2 > chars.len() - 1 {
            return None;
        }
        let main_part: String = chars[..oi].iter().collect();
        let bg_part: String = chars[oi..].iter().collect();
        if !main_part.trim().is_empty() && !bg_part.trim().is_empty() {
            return Some((main_part.trim().to_string(), bg_part.trim().to_string()));
        }
    } else {
        let first = chars[0];
        let close = match first {
            '(' => ')',
            '（' => '）',
            _ => return None,
        };
        let mut depth = 0usize;
        let mut close_idx = None;
        for (idx, &ch) in chars.iter().enumerate() {
            if ch == first {
                depth += 1;
            } else if ch == close {
                depth -= 1;
                if depth == 0 {
                    close_idx = Some(idx);
                    break;
                }
            }
        }
        let ci = close_idx?;
        if ci <= 1 || ci + 1 >= chars.len() {
            return None;
        }
        let bg_part: String = chars[..=ci].iter().collect();
        let main_part: String = chars[ci + 1..].iter().collect();
        if !main_part.trim().is_empty() && !bg_part.trim().is_empty() {
            return Some((main_part.trim().to_string(), bg_part.trim().to_string()));
        }
    }
    None
}

pub(crate) fn extract_ttml_line(
    xml_content: &str,
    mark_bg_prefix: bool,
    offset_sec: f64,
    next_line_start: Option<f64>,
) -> (String, Vec<TimedToken>) {
    if xml_content.is_empty() {
        return (String::new(), Vec::new());
    }

    let bytes = xml_content.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    let mut stack: Vec<SpanFrame> = Vec::new();
    let mut leaf_spans: Vec<LeafSpan> = Vec::new();
    let mut bg_group_counter = 0usize;

    while i < n {
        if bytes[i] == b'<' {
            if i + 5 <= n
                && bytes[i + 1..i + 5].eq_ignore_ascii_case(b"span")
                && (i + 5 == n
                    || bytes[i + 5].is_ascii_whitespace()
                    || bytes[i + 5] == b'>'
                    || bytes[i + 5] == b'/')
            {
                if let Some(gt) = find_tag_close(bytes, i + 5) {
                    let self_closing = gt > i + 5 && bytes[gt - 1] == b'/';
                    if !self_closing {
                        let attrs = &xml_content[i + 5..gt];
                        let begin = re_begin_attr()
                            .captures(attrs)
                            .and_then(|c| c.get(1))
                            .and_then(|m| parse_time_seconds(m.as_str()))
                            .map(|s| (s + offset_sec).max(0.0));
                        let end = re_end_attr()
                            .captures(attrs)
                            .and_then(|c| c.get(1))
                            .and_then(|m| parse_time_seconds(m.as_str()))
                            .map(|s| (s + offset_sec).max(0.0));
                        let parent_bg_group = stack.last().map(|f| f.bg_group).unwrap_or(0);
                        let is_this_bg = has_ttm_role(attrs, "x-bg");
                        let bg_group = if is_this_bg && parent_bg_group == 0 {
                            bg_group_counter += 1;
                            bg_group_counter
                        } else {
                            parent_bg_group
                        };
                        stack.push(SpanFrame {
                            tag_start: i,
                            content_start: gt + 1,
                            begin,
                            end,
                            has_timed_child: false,
                            is_bg: bg_group > 0,
                            bg_group,
                        });
                    }
                    i = gt + 1;
                    continue;
                }
            } else if i + 6 <= n
                && bytes[i + 1..i + 6].eq_ignore_ascii_case(b"/span")
                && (i + 6 == n || bytes[i + 6].is_ascii_whitespace() || bytes[i + 6] == b'>')
            {
                if let Some(gt) = find_tag_close(bytes, i + 6) {
                    if let Some(frame) = stack.pop() {
                        if let (Some(b), Some(e)) = (frame.begin, frame.end) {
                            if !frame.has_timed_child {
                                if let Some(parent) = stack.last_mut() {
                                    parent.has_timed_child = true;
                                }
                                leaf_spans.push(LeafSpan {
                                    start_byte: frame.tag_start,
                                    end_byte: gt + 1,
                                    inner_start: frame.content_start,
                                    inner_end: i,
                                    begin_sec: b,
                                    end_sec: e,
                                    is_bg: frame.is_bg,
                                    bg_group: frame.bg_group,
                                });
                            } else if let Some(parent) = stack.last_mut() {
                                parent.has_timed_child = true;
                            }
                        } else if frame.has_timed_child {
                            if let Some(parent) = stack.last_mut() {
                                parent.has_timed_child = true;
                            }
                        }
                    }
                    i = gt + 1;
                    continue;
                }
            }
        }
        i += 1;
    }

    if leaf_spans.is_empty() {
        if mark_bg_prefix {
            let (main_xml, bg_xmls, bg_first) = split_role_spans(xml_content, "x-bg");
            if !bg_xmls.is_empty() {
                let main_plain = decode_plain_xml(&main_xml);
                let bg_parts: Vec<String> = bg_xmls
                    .iter()
                    .map(|b| decode_plain_xml(b))
                    .filter(|s| !s.is_empty())
                    .map(|s| format_bg_cp(&s))
                    .collect();
                let bg_plain = bg_parts.join(" ");
                let combined = if main_plain.is_empty() {
                    bg_plain
                } else if bg_plain.is_empty() {
                    main_plain
                } else if bg_first {
                    format!("{} {}", bg_plain, main_plain)
                } else {
                    format!("{} {}", main_plain, bg_plain)
                };
                return (combined, Vec::new());
            }
        }
        return (decode_plain_xml(xml_content), Vec::new());
    }

    leaf_spans.sort_by_key(|s| s.start_byte);

    let mut bg_bounds: HashMap<usize, (usize, usize)> = HashMap::new();
    if mark_bg_prefix {
        for (idx, span) in leaf_spans.iter().enumerate() {
            if span.is_bg {
                let inner_plain = re_html_tags().replace_all(&xml_content[span.inner_start..span.inner_end], "");
                let inner_decoded = html_escape::decode_html_entities(&inner_plain);
                if !inner_decoded.trim().is_empty() {
                    bg_bounds
                        .entry(span.bg_group)
                        .and_modify(|(_, last)| *last = idx)
                        .or_insert((idx, idx));
                }
            }
        }
    }

    let mut out = String::new();
    let mut tokens: Vec<TimedToken> = Vec::new();
    let mut cursor = 0;

    for (idx, span) in leaf_spans.iter().enumerate() {
        if span.start_byte > cursor {
            let gap_plain = re_html_tags().replace_all(&xml_content[cursor..span.start_byte], "");
            let gap_decoded = html_escape::decode_html_entities(&gap_plain);
            if let Some(prev) = tokens.last_mut() {
                if gap_decoded.chars().any(|c| c.is_whitespace()) {
                    prev.has_space_after = true;
                }
                if gap_decoded
                    .chars()
                    .any(|c| is_phrase_break_punct(c) || c == '.')
                {
                    prev.has_break_punct_after = true;
                }
            }
            out.push_str(&gap_decoded);
        }
        let inner_plain = re_html_tags().replace_all(&xml_content[span.inner_start..span.inner_end], "");
        let inner_decoded = html_escape::decode_html_entities(&inner_plain).into_owned();
        if let Some(prev) = tokens.last_mut() {
            if inner_decoded
                .chars()
                .next()
                .map(|c| c.is_whitespace())
                .unwrap_or(false)
            {
                prev.has_space_after = true;
            }
        }
        let mut display_text = inner_decoded.clone();
        if mark_bg_prefix && span.is_bg {
            if let Some(&(first_idx, last_idx)) = bg_bounds.get(&span.bg_group) {
                if idx == first_idx {
                    if out.ends_with('(') {
                        out.pop();
                        display_text = insert_cp_in_leading_paren(&format!("({}", display_text.trim_start()));
                    } else if out.ends_with('（') {
                        out.pop();
                        display_text = insert_cp_in_leading_paren(&format!("（{}", display_text.trim_start()));
                    } else if out.trim_end().ends_with('(') || out.trim_end().ends_with('（') {
                        display_text = insert_cp_in_leading_paren(&display_text);
                    } else if display_text.trim_start().starts_with('(')
                        || display_text.trim_start().starts_with('（')
                    {
                        display_text = insert_cp_in_leading_paren(&display_text);
                    } else {
                        let trimmed = display_text.trim_start();
                        let lead_len = display_text.len() - trimmed.len();
                        let prefixed = insert_cp_in_leading_paren(trimmed);
                        display_text = format!("{}({}", &display_text[..lead_len], prefixed);
                    }
                }
                if idx == last_idx {
                    let close_in_self = display_text.trim_end().ends_with(')')
                        || display_text.trim_end().ends_with('）');
                    let next_slice_end = if idx + 1 < leaf_spans.len() {
                        leaf_spans[idx + 1].start_byte
                    } else {
                        xml_content.len()
                    };
                    let after_plain = re_html_tags().replace_all(&xml_content[span.end_byte..next_slice_end], "");
                    let after_decoded = html_escape::decode_html_entities(&after_plain);
                    let close_in_after = after_decoded.trim_start().starts_with(')')
                        || after_decoded.trim_start().starts_with('）');
                    if !close_in_self && !close_in_after {
                        let trimmed_end = display_text.trim_end();
                        let trail = &display_text[trimmed_end.len()..];
                        display_text = format!("{}){}", trimmed_end, trail);
                    }
                }
            }
        }
        let b_tag = format_word_time(span.begin_sec);
        out.push_str(&b_tag);
        out.push_str(&display_text);
        let has_space_after = inner_decoded
            .chars()
            .last()
            .map(|c| c.is_whitespace())
            .unwrap_or(false);
        let has_break_punct_after = inner_decoded
            .trim_end()
            .chars()
            .last()
            .map(|c| is_phrase_break_punct(c) || c == '.')
            .unwrap_or(false);
        tokens.push(TimedToken {
            start: span.begin_sec,
            end: span.end_sec,
            text: inner_decoded,
            is_bg: span.is_bg,
            has_space_after,
            has_break_punct_after,
        });
        cursor = span.end_byte;
    }

    if cursor < xml_content.len() {
        let tail_plain = re_html_tags().replace_all(&xml_content[cursor..], "");
        let tail_decoded = html_escape::decode_html_entities(&tail_plain);
        if let Some(prev) = tokens.last_mut() {
            if tail_decoded.chars().any(|c| c.is_whitespace()) {
                prev.has_space_after = true;
            }
            if tail_decoded
                .chars()
                .any(|c| is_phrase_break_punct(c) || c == '.')
            {
                prev.has_break_punct_after = true;
            }
        }
        out.push_str(&tail_decoded);
    }

    let collapsed = re_multi_space().replace_all(&out, " ").trim().to_string();
    let final_text = if !tokens.is_empty() {
        let max_end_sec = clamp_line_tokens_end(&mut tokens, next_line_start);
        format!("{}{}", collapsed, format_word_time(max_end_sec))
    } else {
        collapsed
    };
    (final_text, tokens)
}

fn split_translation_phrases(text: &str) -> Vec<(String, String)> {
    let chars: Vec<char> = text.chars().collect();
    let has_cjk = chars.iter().any(|&c| is_cjk(c));
    let mut phrases: Vec<(String, String)> = Vec::new();
    let mut body = String::new();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        let is_cjk_space_break = if has_cjk && c.is_whitespace() {
            if c == '\u{3000}' {
                true
            } else {
                let mut sp_end = i;
                while sp_end < chars.len() && chars[sp_end].is_whitespace() {
                    sp_end += 1;
                }
                let sp_len = sp_end - i;
                let prev_cjk = body.chars().rev().find(|ch| !ch.is_whitespace()).map(is_cjk).unwrap_or(false);
                let next_cjk = chars.get(sp_end).copied().map(is_cjk).unwrap_or(false);
                sp_len >= 2 || (prev_cjk && next_cjk)
            }
        } else {
            false
        };

        if is_phrase_break_punct(c) || is_cjk_space_break {
            let mut sep = String::new();
            while i < chars.len() && (is_phrase_break_punct(chars[i]) || chars[i].is_whitespace()) {
                sep.push(chars[i]);
                i += 1;
            }
            if !body.trim().is_empty() {
                phrases.push((std::mem::take(&mut body), sep));
            } else {
                body.push_str(&sep);
            }
        } else {
            body.push(c);
            i += 1;
        }
    }

    if !body.is_empty() {
        if body.trim().is_empty() && !phrases.is_empty() {
            if let Some(last) = phrases.last_mut() {
                last.1.push_str(&body);
            }
        } else {
            phrases.push((body, String::new()));
        }
    }

    phrases
}

fn estimate_latin_syllables(word: &str) -> f64 {
    let mut syllables = 0usize;
    let mut prev_vowel = false;
    let mut letter_count = 0usize;
    let mut digit_count = 0usize;
    let mut last_char = '\0';
    for c in word.chars() {
        if c.is_alphabetic() && !is_cjk(c) {
            let lc = c.to_lowercase().next().unwrap_or(c);
            let is_v = is_non_cjk_vowel(lc);
            if is_v && !prev_vowel {
                syllables += 1;
            }
            prev_vowel = is_v;
            letter_count += 1;
            last_char = lc;
        } else if c.is_ascii_digit() {
            digit_count += 1;
            prev_vowel = false;
        } else if !matches!(c, '\'' | '-' | '’') {
            prev_vowel = false;
        }
    }
    if last_char == 'e' && syllables > 1 && letter_count > 2 {
        syllables -= 1;
    }
    if syllables == 0 && letter_count > 0 {
        syllables = 1;
    }
    (syllables as f64) + (digit_count as f64) * 0.85
}

fn token_weight(text: &str) -> f64 {
    let mut cjk_w = 0.0f64;
    let mut cjk_count = 0usize;
    let mut alnum_count = 0usize;
    for c in text.chars() {
        if is_cjk(c) {
            cjk_count += 1;
            if is_small_kana(c) {
                cjk_w += 0.38;
            } else if is_kana(c) || is_cjk_light_particle(c) {
                cjk_w += 0.72;
            } else {
                cjk_w += 1.0;
            }
        } else if c.is_alphanumeric() {
            alnum_count += 1;
        }
    }
    let latin_w = if alnum_count > 0 {
        let syl = estimate_latin_syllables(text);
        let root_w = (alnum_count as f64).sqrt().max(1.0);
        let base = if syl > 0.0 {
            0.65 * syl + 0.35 * root_w
        } else {
            root_w
        };
        if is_en_function_word(text) {
            base * 0.72
        } else {
            base
        }
    } else {
        0.0
    };
    if cjk_count > 0 {
        cjk_w + latin_w
    } else if latin_w > 0.0 {
        latin_w
    } else {
        1.0
    }
}

fn tokenize_translation_units(text: &str) -> Vec<TranslationUnit> {
    let chars: Vec<char> = text.chars().collect();
    let mut units: Vec<TranslationUnit> = Vec::new();
    let mut prefix = String::new();
    let mut prev_ended_with_boundary = false;
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        if is_open_punct(c) {
            prefix.push(c);
            i += 1;
        } else if is_cjk(c) {
            let mut unit = std::mem::take(&mut prefix);
            unit.push(c);
            i += 1;
            let mut trail = String::new();
            while i < chars.len() && (is_trail_punct(chars[i]) || chars[i].is_whitespace()) {
                unit.push(chars[i]);
                trail.push(chars[i]);
                i += 1;
            }
            let has_more_lexical = chars[i..].iter().any(|&ch| ch.is_alphanumeric() || is_cjk(ch));
            let has_sustain = trail.chars().any(is_sustain_punct);
            let has_strong_break = has_more_lexical && trail.chars().any(is_strong_break_punct);
            let has_any_break = has_more_lexical && trail.chars().any(is_phrase_break_punct);
            let mut w = if is_small_kana(c) && !has_any_break {
                0.38
            } else if (is_kana(c) || is_cjk_light_particle(c)) && !has_any_break {
                0.72
            } else {
                1.0
            };
            if has_strong_break {
                w += 0.35;
            } else if has_any_break {
                w += 0.20;
            }
            let mut affinity = if prev_ended_with_boundary { 1.0 } else { 0.0 };
            if is_small_kana(c) {
                affinity -= 0.95;
            } else if is_cjk_enclitic(c) {
                affinity -= 0.85;
            } else if is_cjk_clause_starter(c) {
                affinity += 0.45;
            }
            let body = c.to_string();
            let is_interj = vocalization_class(&body).is_some();
            prev_ended_with_boundary = trail.chars().any(|ch| ch.is_whitespace() || is_trail_punct(ch));
            units.push(TranslationUnit {
                text: unit,
                body,
                weight: w,
                break_before_affinity: affinity,
                has_sustain_punct: has_sustain,
                is_modal_tail: is_cjk_modal_particle(c),
                is_interjection: is_interj,
            });
        } else if c.is_alphanumeric()
            || c == '\''
            || c == '-'
            || (c == '’'
                && chars
                    .get(i + 1)
                    .map(|&nc| nc.is_alphabetic() && !is_cjk(nc))
                    .unwrap_or(false))
        {
            let mut unit = std::mem::take(&mut prefix);
            let mut word_body = String::new();
            while i < chars.len()
                && ((!is_cjk(chars[i]) && chars[i].is_alphanumeric())
                    || chars[i] == '\''
                    || chars[i] == '-'
                    || (chars[i] == '’'
                        && chars
                            .get(i + 1)
                            .map(|&nc| nc.is_alphabetic() && !is_cjk(nc))
                            .unwrap_or(false)))
            {
                unit.push(chars[i]);
                word_body.push(chars[i]);
                i += 1;
            }
            let mut trail = String::new();
            while i < chars.len() && (is_trail_punct(chars[i]) || chars[i].is_whitespace()) {
                unit.push(chars[i]);
                trail.push(chars[i]);
                i += 1;
            }
            let has_more_lexical = chars[i..].iter().any(|&ch| ch.is_alphanumeric() || is_cjk(ch));
            let has_sustain = trail.chars().any(is_sustain_punct) || has_stretched_vowel(&word_body);
            let has_strong_break = has_more_lexical && trail.chars().any(is_strong_break_punct);
            let has_any_break = has_more_lexical && trail.chars().any(is_phrase_break_punct);
            let mut w = token_weight(&word_body);
            if has_strong_break {
                w += 0.35;
            } else if has_any_break {
                w += 0.20;
            }
            let affinity = if prev_ended_with_boundary { 0.90 } else { 0.0 };
            let is_interj = vocalization_class(&word_body).is_some();
            prev_ended_with_boundary = trail.chars().any(|ch| ch.is_whitespace() || is_trail_punct(ch));
            units.push(TranslationUnit {
                text: unit,
                body: word_body,
                weight: w,
                break_before_affinity: affinity,
                has_sustain_punct: has_sustain,
                is_modal_tail: is_interj,
                is_interjection: is_interj,
            });
        } else {
            if let Some(last) = units.last_mut() {
                last.text.push(c);
                if is_sustain_punct(c) {
                    last.has_sustain_punct = true;
                }
            } else {
                prefix.push(c);
            }
            i += 1;
        }
    }

    if !prefix.is_empty() {
        if let Some(last) = units.last_mut() {
            last.text.push_str(&prefix);
        } else {
            units.push(TranslationUnit {
                text: prefix,
                body: String::new(),
                weight: 1.0,
                break_before_affinity: 0.0,
                has_sustain_punct: false,
                is_modal_tail: false,
                is_interjection: false,
            });
        }
    }

    if units.len() >= 2 {
        if let Some(first) = units.first_mut() {
            if first.is_interjection
                && first
                    .text
                    .chars()
                    .any(|ch| is_phrase_break_punct(ch) || ch.is_whitespace())
            {
                first.weight *= 1.15;
            }
        }
        if let Some(last) = units.last_mut() {
            if last.is_modal_tail {
                last.weight = (last.weight * 1.28).max(1.15);
            } else if last.body.chars().count() == 1
                && last.body.chars().next().map(is_cjk_light_particle).unwrap_or(false)
            {
                last.weight = last.weight.max(0.90);
            }
            if last.has_sustain_punct {
                last.weight *= 1.18;
            }
        }
    }

    units
}

fn is_intra_latin_join(cur: &TimedToken, nxt: &TimedToken) -> bool {
    if cur.has_space_after || cur.has_break_punct_after {
        return false;
    }
    if (nxt.start - cur.end) >= 0.15 {
        return false;
    }
    let cur_has_cjk = cur.text.chars().any(is_cjk);
    let nxt_has_cjk = nxt.text.chars().any(is_cjk);
    if cur_has_cjk || nxt_has_cjk {
        return false;
    }
    let cur_has_latin = cur.text.chars().any(|c| c.is_alphanumeric());
    let nxt_has_latin = nxt.text.chars().any(|c| c.is_alphanumeric());
    cur_has_latin && nxt_has_latin
}

fn soft_melisma_dur(dur: f64) -> f64 {
    let d = dur.max(0.02);
    if d <= 0.85 {
        d.powf(0.55)
    } else {
        0.85f64.powf(0.55) + (1.0 + (d - 0.85)).ln() * 0.28
    }
}

fn compute_token_weights(tokens: &[TimedToken]) -> Vec<f64> {
    let n = tokens.len();
    if n == 0 {
        return Vec::new();
    }

    let mut text_weights = vec![0.0f64; n];
    let mut i = 0usize;
    while i < n {
        let mut j = i + 1;
        while j < n && is_intra_latin_join(&tokens[j - 1], &tokens[j]) {
            j += 1;
        }
        if j == i + 1 {
            text_weights[i] = token_weight(&tokens[i].text);
        } else {
            let mut combined = String::new();
            let mut group_durs = Vec::with_capacity(j - i);
            for tok in &tokens[i..j] {
                combined.push_str(tok.text.trim());
                group_durs.push(soft_melisma_dur(tok.end - tok.start).max(0.04));
            }
            let word_w = token_weight(&combined);
            let sum_d: f64 = group_durs.iter().sum::<f64>().max(1e-9);
            for (offset, &d) in group_durs.iter().enumerate() {
                text_weights[i + offset] = word_w * (d / sum_d);
            }
        }
        i = j;
    }

    let damped_durs: Vec<f64> = tokens
        .iter()
        .map(|t| {
            let base = soft_melisma_dur(t.end - t.start);
            if has_stretched_vowel(&t.text) {
                base * 0.92
            } else {
                base
            }
        })
        .collect();

    let sum_tw: f64 = text_weights.iter().sum::<f64>().max(1e-9);
    let sum_dd: f64 = damped_durs.iter().sum::<f64>().max(1e-9);

    let mut blended = Vec::with_capacity(n);
    for idx in 0..n {
        let w = 0.46 * (text_weights[idx] / sum_tw) + 0.54 * (damped_durs[idx] / sum_dd);
        blended.push(w.max(1e-6));
    }
    blended
}

fn boundary_split_score(tokens: &[TimedToken], idx: usize, sep_strength: f64) -> f64 {
    let cur = &tokens[idx];
    let nxt = &tokens[idx + 1];
    if is_intra_latin_join(cur, nxt) {
        return -1.5;
    }
    let gap = (nxt.start - cur.end).max(0.0);
    let punct_str = if cur.has_break_punct_after {
        let strong = cur
            .text
            .trim_end()
            .chars()
            .last()
            .map(is_strong_break_punct)
            .unwrap_or(false);
        if strong { 0.14 } else { 0.09 }
    } else {
        0.0
    };
    let gap_str = if gap >= 0.06 {
        ((gap - 0.04) * 0.30).min(0.18)
    } else {
        0.0
    };
    let orig_strength = (punct_str + gap_str).min(0.24);
    let mut bonus = orig_strength * (0.55 + 0.45 * sep_strength);
    if sep_strength >= 0.85 && (gap >= 0.22 || punct_str >= 0.14) {
        bonus += 0.04;
    } else if sep_strength >= 0.85 && gap < 0.03 && !cur.has_break_punct_after {
        bonus -= 0.04;
    }
    bonus
}

fn dp_split_phrases(
    phrases: &[(String, String)],
    tokens: &[TimedToken],
    weights: &[f64],
) -> Option<Vec<usize>> {
    let m = phrases.len();
    let n = tokens.len();
    if m <= 1 || n < m || n > 128 {
        return None;
    }

    let mut phrase_weights: Vec<f64> = Vec::with_capacity(m);
    let mut phrase_first_bodies: Vec<String> = Vec::with_capacity(m);
    let mut phrase_last_bodies: Vec<String> = Vec::with_capacity(m);
    for (b, s) in phrases {
        let mut units = tokenize_translation_units(b);
        if s.chars().any(is_sustain_punct) {
            let has_multi = units.len() >= 2;
            if let Some(last) = units.last_mut() {
                if !last.has_sustain_punct {
                    last.has_sustain_punct = true;
                    if has_multi {
                        last.weight *= 1.18;
                    }
                }
            }
        }
        let sum: f64 = units.iter().map(|u| u.weight).sum();
        phrase_weights.push(sum.max(1.0));
        phrase_first_bodies.push(units.first().map(|u| u.body.clone()).unwrap_or_default());
        phrase_last_bodies.push(units.last().map(|u| u.body.clone()).unwrap_or_default());
    }
    let sep_strengths: Vec<f64> = phrases
        .iter()
        .map(|(_, s)| phrase_break_strength(s))
        .collect();
    let total_pw: f64 = phrase_weights.iter().sum::<f64>().max(1e-9);
    let mut phrase_frac = Vec::with_capacity(m);
    let mut prefix_pf = Vec::with_capacity(m + 1);
    prefix_pf.push(0.0);
    let mut acc_p = 0.0;
    for &w in &phrase_weights {
        let f = w / total_pw;
        phrase_frac.push(f);
        acc_p += f;
        prefix_pf.push(acc_p);
    }

    let total_tw: f64 = weights.iter().sum::<f64>().max(1e-9);
    let mut prefix_tw = Vec::with_capacity(n + 1);
    prefix_tw.push(0.0);
    let mut acc_t = 0.0;
    for &w in weights {
        acc_t += w / total_tw;
        prefix_tw.push(acc_t);
    }

    let inf = f64::INFINITY;
    let mut dp = vec![vec![inf; n + 1]; m + 1];
    let mut parent = vec![vec![0usize; n + 1]; m + 1];
    dp[0][0] = 0.0;

    for seg in 1..=m {
        let min_end = seg;
        let max_end = n - (m - seg);
        let target_seg_f = phrase_frac[seg - 1];
        let target_cum_f = prefix_pf[seg];
        let seg_sep_str = sep_strengths[seg - 1];
        for end in min_end..=max_end {
            let min_prev = seg - 1;
            let max_prev = end - 1;
            let split_term = if seg < m {
                -boundary_split_score(tokens, end - 1, seg_sep_str)
            } else {
                0.0
            };
            let cum_err = (prefix_tw[end] - target_cum_f).powi(2) * 2.5;
            let end_lex = match lexical_pair_match(&phrase_last_bodies[seg - 1], &tokens[end - 1].text) {
                2 => 0.10,
                1 => 0.06,
                _ => 0.0,
            };
            for prev in min_prev..=max_prev {
                let prev_cost = dp[seg - 1][prev];
                if !prev_cost.is_finite() {
                    continue;
                }
                let start_lex = match lexical_pair_match(&phrase_first_bodies[seg - 1], &tokens[prev].text) {
                    2 => 0.10,
                    1 => 0.06,
                    _ => 0.0,
                };
                let seg_f = (prefix_tw[end] - prefix_tw[prev]).max(1e-4);
                let seg_err = (seg_f - target_seg_f).powi(2) * 4.5;
                let ratio_err = (seg_f / target_seg_f.max(1e-4)).ln().powi(2) * 0.12;
                let cost = prev_cost + seg_err + cum_err + ratio_err + split_term - start_lex - end_lex;
                if cost < dp[seg][end] {
                    dp[seg][end] = cost;
                    parent[seg][end] = prev;
                }
            }
        }
    }

    if !dp[m][n].is_finite() {
        return None;
    }

    let mut ends = vec![0usize; m];
    let mut cur = n;
    for seg in (1..=m).rev() {
        ends[seg - 1] = cur;
        cur = parent[seg][cur];
    }
    Some(ends)
}

fn find_internal_anchors(
    units: &[TranslationUnit],
    chunk: &[TimedToken],
    chunk_weights: &[f64],
) -> Vec<SegmentAnchor> {
    let u_len = units.len();
    let k_len = chunk.len();
    if u_len < 2 || k_len < 2 {
        return Vec::new();
    }

    let total_u: f64 = units.iter().map(|u| u.weight).sum::<f64>().max(1e-9);
    let mut unit_pref = Vec::with_capacity(u_len + 1);
    unit_pref.push(0.0);
    let mut acc_u = 0.0;
    for u in units {
        acc_u += u.weight;
        unit_pref.push(acc_u / total_u);
    }

    let total_w: f64 = chunk_weights.iter().sum::<f64>().max(1e-9);
    let mut tok_pref = Vec::with_capacity(k_len + 1);
    tok_pref.push(0.0);
    let mut acc_w = 0.0;
    for &w in chunk_weights {
        acc_w += w;
        tok_pref.push(acc_w / total_w);
    }

    let mut candidates: Vec<SegmentAnchor> = Vec::new();

    let head_match = lexical_pair_match(&units[0].body, &chunk[0].text);
    if head_match > 0 {
        let head_gap = (chunk[1].start - chunk[0].end).max(0.0);
        candidates.push(SegmentAnchor {
            unit_idx: 1,
            tok_idx: 1,
            is_pause_boundary: head_gap >= 0.12 || chunk[0].has_break_punct_after,
            priority: if head_match == 2 { 4 } else { 3 },
            cost: (unit_pref[1] - tok_pref[1]).abs(),
        });
    }

    let tail_match = lexical_pair_match(&units[u_len - 1].body, &chunk[k_len - 1].text);
    if tail_match > 0 {
        let tail_gap = (chunk[k_len - 1].start - chunk[k_len - 2].end).max(0.0);
        candidates.push(SegmentAnchor {
            unit_idx: u_len - 1,
            tok_idx: k_len - 1,
            is_pause_boundary: tail_gap >= 0.12 || chunk[k_len - 2].has_break_punct_after,
            priority: if tail_match == 2 { 4 } else { 3 },
            cost: (unit_pref[u_len - 1] - tok_pref[k_len - 1]).abs(),
        });
    }

    for k in 0..k_len.saturating_sub(1) {
        if is_intra_latin_join(&chunk[k], &chunk[k + 1]) {
            continue;
        }
        let gap = chunk[k + 1].start - chunk[k].end;
        let is_punct_pause = gap >= 0.14 && chunk[k].has_break_punct_after;
        let is_pause = gap >= 0.26 || is_punct_pause;
        if !is_pause {
            continue;
        }
        let p_gap = tok_pref[k + 1];
        let mut best_u: Option<(usize, f64)> = None;
        for u_idx in 1..u_len {
            if units[u_idx].break_before_affinity < -0.2 && gap < 0.45 {
                continue;
            }
            let dist = (unit_pref[u_idx] - p_gap).abs();
            let u_frac = units[u_idx].weight / total_u;
            let radius = (u_frac * 0.55).max(0.05).min(0.13);
            if dist <= radius {
                let score = dist - units[u_idx].break_before_affinity * 0.035;
                if best_u.map(|(_, bs)| score < bs).unwrap_or(true) {
                    best_u = Some((u_idx, score));
                }
            }
        }
        if let Some((u_idx, score)) = best_u {
            candidates.push(SegmentAnchor {
                unit_idx: u_idx,
                tok_idx: k + 1,
                is_pause_boundary: true,
                priority: if is_punct_pause { 2 } else { 1 },
                cost: score,
            });
        }
    }

    for u_idx in 1..u_len {
        let mut best_k: Option<(usize, u8, f64)> = None;
        for k in 1..k_len {
            let m_kind = lexical_pair_match(&units[u_idx].body, &chunk[k].text);
            if m_kind == 0 {
                continue;
            }
            let dist = (unit_pref[u_idx] - tok_pref[k]).abs();
            if dist <= 0.25 {
                let adjusted = if m_kind == 2 { dist } else { dist + 0.04 };
                if best_k.map(|(_, _, bd)| adjusted < bd).unwrap_or(true) {
                    best_k = Some((k, m_kind, adjusted));
                }
            }
        }
        if let Some((k, m_kind, cost)) = best_k {
            candidates.push(SegmentAnchor {
                unit_idx: u_idx,
                tok_idx: k,
                is_pause_boundary: false,
                priority: if m_kind == 2 { 4 } else { 3 },
                cost,
            });
        }
    }

    candidates.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| a.cost.partial_cmp(&b.cost).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| a.unit_idx.cmp(&b.unit_idx))
    });

    let mut anchors: Vec<SegmentAnchor> = Vec::new();
    for cand in candidates {
        let pos = anchors.partition_point(|a| a.unit_idx < cand.unit_idx);
        let (prev_u, prev_t) = if pos > 0 {
            (anchors[pos - 1].unit_idx, anchors[pos - 1].tok_idx)
        } else {
            (0, 0)
        };
        let (next_u, next_t) = if pos < anchors.len() {
            (anchors[pos].unit_idx, anchors[pos].tok_idx)
        } else {
            (u_len, k_len)
        };
        if cand.unit_idx <= prev_u
            || cand.unit_idx >= next_u
            || cand.tok_idx <= prev_t
            || cand.tok_idx >= next_t
        {
            continue;
        }
        if cand.priority <= 2 {
            let parent_u = (unit_pref[next_u] - unit_pref[prev_u]).max(1e-6);
            let parent_t = (tok_pref[next_t] - tok_pref[prev_t]).max(1e-6);
            let parent_ratio = parent_u / parent_t;
            let left_ratio = (unit_pref[cand.unit_idx] - unit_pref[prev_u]).max(1e-6)
                / (tok_pref[cand.tok_idx] - tok_pref[prev_t]).max(1e-6);
            let right_ratio = (unit_pref[next_u] - unit_pref[cand.unit_idx]).max(1e-6)
                / (tok_pref[next_t] - tok_pref[cand.tok_idx]).max(1e-6);
            let l_dev = left_ratio / parent_ratio;
            let r_dev = right_ratio / parent_ratio;
            if !(0.45..=2.2).contains(&l_dev) || !(0.45..=2.2).contains(&r_dev) {
                continue;
            }
        }
        anchors.insert(pos, cand);
    }

    anchors
}

fn interpolate_subsegment_times(
    sub_units: &[TranslationUnit],
    sub_chunk: &[TimedToken],
    sub_weights: &[f64],
    min_start: f64,
    next_pause_after: bool,
) -> Vec<f64> {
    let m = sub_units.len();
    if m == 0 || sub_chunk.is_empty() {
        return Vec::new();
    }

    let total_w: f64 = sub_weights.iter().sum::<f64>().max(1e-9);
    let mut curve: Vec<(f64, f64, f64, f64)> = Vec::with_capacity(sub_chunk.len());
    let mut acc_w = 0.0;
    for (idx, (tok, &w)) in sub_chunk.iter().zip(sub_weights.iter()).enumerate() {
        let ns = acc_w / total_w;
        acc_w += w;
        let ne = acc_w / total_w;
        let ts = tok.start;
        let mut te = tok.end.max(ts);
        if idx + 1 < sub_chunk.len() {
            let next_ts = sub_chunk[idx + 1].start;
            if next_ts >= ts && te > next_ts {
                te = next_ts;
            }
        }
        curve.push((ns, ne, ts, te));
    }

    let total_u: f64 = sub_units.iter().map(|u| u.weight).sum::<f64>().max(1e-9);
    let last_unit_tail = sub_units
        .last()
        .map(|u| u.is_modal_tail || u.has_sustain_punct)
        .unwrap_or(false);
    let first_unit_interj = sub_units
        .first()
        .map(|u| u.is_interjection)
        .unwrap_or(false);
    let curve_len = curve.len();

    let mut unit_ps = Vec::with_capacity(m);
    let mut acc_u = 0.0;
    for unit in sub_units {
        unit_ps.push((acc_u / total_u).clamp(0.0, 1.0));
        acc_u += unit.weight;
    }

    let last_seg = curve[curve_len - 1];
    let last_dur = (last_seg.3 - last_seg.2).max(0.0);
    let natural_pace = if curve_len > 1 {
        let pre_dur: f64 = curve[..curve_len - 1]
            .iter()
            .map(|&(_, _, ts, te)| (te - ts).max(0.0).min(0.85))
            .sum();
        let pre_u_w = (total_u * last_seg.0).max(0.5);
        (pre_dur / pre_u_w).clamp(0.14, 0.52)
    } else {
        ((last_dur / total_u) * 0.72).clamp(0.14, 0.55)
    };

    let first_in_last = if last_dur > 0.75 {
        unit_ps.iter().position(|&p| p >= last_seg.0)
    } else {
        None
    };
    let (melisma_entry_t, melisma_last_start_t, melisma_pre_w) = if let Some(fil) = first_in_last {
        let offset_w = (unit_ps[fil] - last_seg.0).max(0.0) * total_u;
        let entry_cap = if fil + 1 == m { 0.32 } else { 0.24 };
        let entry_t = last_seg.2 + (offset_w * natural_pace * 1.05).min(last_dur * entry_cap);
        let pre_w: f64 = sub_units[fil..m - 1].iter().map(|u| u.weight).sum();
        let max_core_frac = if next_pause_after || last_unit_tail || curve_len == 1 {
            0.58
        } else {
            0.68
        };
        let target_last = if fil + 1 < m {
            let tail_w = sub_units[m - 1].weight.max(0.5);
            let lin_span = last_dur * (pre_w / (pre_w + tail_w));
            let pace_span = pre_w * natural_pace * 1.15;
            (entry_t + pace_span.min(lin_span)).min(last_seg.2 + last_dur * max_core_frac)
        } else {
            entry_t
        };
        (entry_t, target_last.max(entry_t), pre_w)
    } else {
        (0.0, 0.0, 0.0)
    };

    let mut raw_times = Vec::with_capacity(m);
    for (u_idx, &p) in unit_ps.iter().enumerate() {
        let t = if let Some(fil) = first_in_last.filter(|&f| u_idx >= f) {
            if u_idx + 1 == m {
                melisma_last_start_t
            } else {
                let local_w: f64 = sub_units[fil..u_idx].iter().map(|u| u.weight).sum();
                let frac = (local_w / melisma_pre_w.max(1e-9)).clamp(0.0, 1.0);
                melisma_entry_t + frac * (melisma_last_start_t - melisma_entry_t)
            }
        } else {
            let mut val = curve.last().unwrap().3;
            for (c_idx, &(ns, ne, ts, te)) in curve.iter().enumerate() {
                if p < ne || c_idx + 1 == curve_len {
                    let span = (ne - ns).max(1e-9);
                    let ratio = ((p - ns) / span).clamp(0.0, 1.0);
                    let dur = (te - ts).max(0.0);
                    let curved_ratio = if dur > 0.75 {
                        let is_first_tok = c_idx == 0;
                        let tok_gap_after = if c_idx + 1 < curve_len {
                            (sub_chunk[c_idx + 1].start - te).max(0.0)
                        } else {
                            0.0
                        };
                        let gamma = if is_first_tok && curve_len > 1 && first_unit_interj {
                            (1.0 - ((dur - 0.75) * 0.14).min(0.22)).max(0.78)
                        } else if tok_gap_after >= 0.15 {
                            (1.0 + ((dur - 0.75) * 0.22).min(0.40)).min(1.40)
                        } else {
                            (1.0 + ((dur - 0.75) * 0.10).min(0.15)).min(1.15)
                        };
                        ratio.powf(gamma)
                    } else {
                        ratio
                    };
                    val = ts + curved_ratio * dur;
                    break;
                }
            }
            val
        };
        raw_times.push(t);
    }

    let seg_start = if min_start > 0.0 && sub_chunk[0].start <= min_start {
        (min_start + 0.02).min(sub_chunk.last().unwrap().end.max(min_start))
    } else {
        sub_chunk[0].start.max(min_start)
    };
    let seg_end = sub_chunk.last().unwrap().end.max(seg_start);
    let min_step = if m > 1 && seg_end > seg_start {
        ((seg_end - seg_start) / (m as f64) * 0.32).min(0.035)
    } else {
        0.0
    };

    let mut times = Vec::with_capacity(m);
    for (idx, &rt) in raw_times.iter().enumerate() {
        let max_allowed = (seg_end - min_step * ((m - idx) as f64)).max(seg_start);
        let t = if idx == 0 {
            rt.max(seg_start).min(max_allowed)
        } else {
            let prev = times[idx - 1];
            rt.max(prev + min_step).min(max_allowed.max(prev))
        };
        times.push(t);
    }

    times
}

fn map_phrase_to_chunk(
    body: &str,
    trailing_sep: &str,
    chunk: &[TimedToken],
    chunk_weights: &[f64],
    next_chunk_start: Option<f64>,
    prepend_cp: bool,
    last_emitted_t: &mut f64,
    out: &mut String,
) {
    let mut units = tokenize_translation_units(body);
    if units.is_empty() || chunk.is_empty() {
        if prepend_cp {
            out.push_str(&insert_cp_in_leading_paren(body));
        } else {
            out.push_str(body);
        }
        out.push_str(trailing_sep);
        return;
    }
    if trailing_sep.chars().any(is_sustain_punct) {
        let has_multi = units.len() >= 2;
        if let Some(last) = units.last_mut() {
            if !last.has_sustain_punct {
                last.has_sustain_punct = true;
                if has_multi {
                    last.weight *= 1.18;
                }
            }
        }
    }

    let chunk_end = chunk.last().unwrap().end.max(*last_emitted_t);
    let has_pause_after = next_chunk_start
        .map(|ns| ns - chunk_end >= 0.04)
        .unwrap_or(false);

    let anchors = find_internal_anchors(&units, chunk, chunk_weights);
    let mut u_start = 0usize;
    let mut t_start = 0usize;
    let mut all_times: Vec<f64> = Vec::with_capacity(units.len());

    for anchor in &anchors {
        let sub_times = interpolate_subsegment_times(
            &units[u_start..anchor.unit_idx],
            &chunk[t_start..anchor.tok_idx],
            &chunk_weights[t_start..anchor.tok_idx],
            *last_emitted_t,
            anchor.is_pause_boundary,
        );
        if let Some(&last_t) = sub_times.last() {
            *last_emitted_t = last_t;
        }
        all_times.extend(sub_times);
        u_start = anchor.unit_idx;
        t_start = anchor.tok_idx;
    }

    let tail_times = interpolate_subsegment_times(
        &units[u_start..],
        &chunk[t_start..],
        &chunk_weights[t_start..],
        *last_emitted_t,
        has_pause_after,
    );
    if let Some(&last_t) = tail_times.last() {
        *last_emitted_t = last_t;
    }
    all_times.extend(tail_times);

    for (u_idx, (unit, t)) in units.into_iter().zip(all_times.into_iter()).enumerate() {
        out.push_str(&format_word_time(t));
        if prepend_cp && u_idx == 0 {
            out.push_str(&insert_cp_in_leading_paren(&unit.text));
        } else {
            out.push_str(&unit.text);
        }
    }

    if !trailing_sep.is_empty() {
        if has_pause_after {
            let sep_t = chunk_end.max(*last_emitted_t);
            *last_emitted_t = sep_t;
            out.push_str(&format_word_time(sep_t));
            out.push_str(trailing_sep);
        } else {
            out.push_str(trailing_sep);
        }
    }
}

pub(crate) fn align_plain_to_tokens(
    trans_text: &str,
    valid_tokens: &[TimedToken],
    prepend_cp: bool,
    emit_final_end: bool,
) -> String {
    let trimmed_trans = trans_text.trim();
    if trimmed_trans.is_empty() {
        return String::new();
    }

    let clean_tokens = sanitize_orig_tokens(valid_tokens);
    if clean_tokens.is_empty() {
        return if prepend_cp {
            format_bg_cp(trimmed_trans)
        } else {
            trimmed_trans.to_string()
        };
    }

    let prepared = if prepend_cp {
        ensure_bg_parens(trimmed_trans)
    } else {
        trimmed_trans.to_string()
    };

    let weights = compute_token_weights(&clean_tokens);
    let phrases = split_translation_phrases(&prepared);
    let mut out = String::new();
    let mut last_emitted_t = 0.0f64;

    if let Some(ends) = dp_split_phrases(&phrases, &clean_tokens, &weights) {
        let mut start_idx = 0usize;
        for (seg_idx, (body, sep)) in phrases.iter().enumerate() {
            let end_idx = ends[seg_idx];
            let chunk = &clean_tokens[start_idx..end_idx];
            let chunk_w = &weights[start_idx..end_idx];
            let next_start = if end_idx < clean_tokens.len() {
                Some(clean_tokens[end_idx].start)
            } else {
                None
            };
            map_phrase_to_chunk(
                body,
                sep,
                chunk,
                chunk_w,
                next_start,
                prepend_cp && seg_idx == 0,
                &mut last_emitted_t,
                &mut out,
            );
            start_idx = end_idx;
        }
    } else {
        map_phrase_to_chunk(
            &prepared,
            "",
            &clean_tokens,
            &weights,
            None,
            prepend_cp,
            &mut last_emitted_t,
            &mut out,
        );
    }

    if emit_final_end {
        let final_end = clean_tokens
            .iter()
            .map(|t| t.end)
            .fold(last_emitted_t, f64::max);
        out.push_str(&format_word_time(final_end));
    }
    out
}

pub(crate) fn align_translation_xml_to_ttml(trans_xml: &str, orig_tokens: &[TimedToken]) -> String {
    let valid_tokens = sanitize_orig_tokens(orig_tokens);

    let (trans_main_xml, trans_bg_xmls, trans_bg_first) = split_role_spans(trans_xml, "x-bg");
    let mut trans_main_plain = decode_plain_xml(&trans_main_xml);
    let mut trans_bg_plain = trans_bg_xmls
        .iter()
        .map(|b| decode_plain_xml(b))
        .filter(|s| !s.is_empty())
        .collect::<Vec<String>>()
        .join(" ");

    if valid_tokens.is_empty() {
        if trans_bg_plain.is_empty() {
            return trans_main_plain;
        }
        let bg_cp = format_bg_cp(&trans_bg_plain);
        if trans_main_plain.is_empty() {
            return bg_cp;
        }
        return if trans_bg_first {
            format!("{} {}", bg_cp, trans_main_plain)
        } else {
            format!("{} {}", trans_main_plain, bg_cp)
        };
    }

    let orig_main: Vec<TimedToken> = valid_tokens.iter().filter(|t| !t.is_bg).cloned().collect();
    let orig_bg: Vec<TimedToken> = valid_tokens.iter().filter(|t| t.is_bg).cloned().collect();
    let orig_bg_first = valid_tokens.first().map(|t| t.is_bg).unwrap_or(false);

    if orig_main.is_empty() && !orig_bg.is_empty() {
        let full_bg = if !trans_bg_plain.is_empty() && !trans_main_plain.is_empty() {
            if trans_bg_first {
                format!("{} {}", trans_bg_plain, trans_main_plain)
            } else {
                format!("{} {}", trans_main_plain, trans_bg_plain)
            }
        } else if !trans_bg_plain.is_empty() {
            trans_bg_plain
        } else {
            trans_main_plain
        };
        return align_plain_to_tokens(&full_bg, &orig_bg, true, true);
    }

    if orig_bg.is_empty() {
        if !trans_bg_plain.is_empty() {
            let combined = if trans_main_plain.is_empty() {
                return align_plain_to_tokens(&trans_bg_plain, &orig_main, true, true);
            } else if trans_bg_first {
                format!("{} {}", format_bg_cp(&trans_bg_plain), trans_main_plain)
            } else {
                format!("{} {}", trans_main_plain, format_bg_cp(&trans_bg_plain))
            };
            return align_plain_to_tokens(&combined, &orig_main, false, true);
        }
        return align_plain_to_tokens(&trans_main_plain, &orig_main, false, true);
    }

    let bg_first = if !trans_bg_plain.is_empty() {
        trans_bg_first
    } else {
        orig_bg_first
    };

    if trans_bg_plain.is_empty() && !trans_main_plain.is_empty() {
        if let Some((m_part, b_part)) = split_paren_bg(&trans_main_plain, bg_first) {
            trans_main_plain = m_part;
            trans_bg_plain = b_part;
        }
    }

    if trans_bg_plain.is_empty() {
        return align_plain_to_tokens(&trans_main_plain, &orig_main, false, true);
    }
    if trans_main_plain.is_empty() {
        return align_plain_to_tokens(&trans_bg_plain, &orig_bg, true, true);
    }

    let main_start = orig_main.first().unwrap().start;
    let main_end = orig_main.last().unwrap().end;
    let bg_start = orig_bg.first().unwrap().start;
    let bg_end = orig_bg.last().unwrap().end;

    if bg_first {
        let emit_first_end = main_start - bg_end >= 0.04 || main_start < bg_end;
        let bg_aligned = align_plain_to_tokens(&trans_bg_plain, &orig_bg, true, emit_first_end);
        let main_aligned = align_plain_to_tokens(&trans_main_plain, &orig_main, false, true);
        format!("{} {}", bg_aligned, main_aligned)
    } else {
        let emit_first_end = bg_start - main_end >= 0.04 || bg_start < main_end;
        let main_aligned = align_plain_to_tokens(&trans_main_plain, &orig_main, false, emit_first_end);
        let bg_aligned = align_plain_to_tokens(&trans_bg_plain, &orig_bg, true, true);
        format!("{} {}", main_aligned, bg_aligned)
    }
}