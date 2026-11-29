use regex::Regex;
use lru::LruCache;
use std::time::Duration;
use tracing::{info, warn};
use std::num::NonZeroUsize;
use serde_json::{json, Value};
use std::sync::{Mutex, OnceLock};
use std::collections::{BTreeMap, HashSet};
use reqwest::header::{HeaderMap, HeaderValue, COOKIE, REFERER, USER_AGENT};

const NETEASE_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Safari/537.36 Chrome/120.0.0.0 NeteaseMusicDesktop/3.0.0";
const NETEASE_REFERER: &str = "https://music.163.com/";
const PLACEHOLDER_MUSIC_U: &str = "YOUR_NETEASE_MUSIC_U";
const SEARCH_URL: &str = "https://music.163.com/api/cloudsearch/pc";
const LYRIC_URL: &str = "https://interface3.music.163.com/api/song/lyric";
const ARTIST_DESC_URL: &str = "https://music.163.com/api/artist/desc";
const ARTIST_DETAIL_URL: &str = "https://music.163.com/api/v1/artist";
const ALBUM_DETAIL_URL: &str = "https://music.163.com/api/v1/album";
const DEFAULT_ARTIST_AVATAR_ID: &str = "5639395138885805";

fn re_parens() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\(.*?\)|\[.*?\]").unwrap())
}

fn re_singer_split() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[/,&]").unwrap())
}

fn re_by_tag() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[by:.*?\]\r?\n?").unwrap())
}

fn re_ad_url() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\[\d{2,}:\d{2}[\.:]\d{2,3}\].*?(?:www\.|\.net|\.com).*?\r?\n?").unwrap()
    })
}

fn re_ad_trans() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\[\d{2,}:\d{2}[\.:]\d{2,3}\].*?(?:翻译:|QQ:|微信:).*?\r?\n?").unwrap()
    })
}

fn re_lrc_line() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\[(\d{2,}):(\d{2})(?:[\.:](\d{1,3}))?\](.*)").unwrap())
}

fn re_yrc_line() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\[(\d+),(\d+)\](.*)$").unwrap())
}

fn re_yrc_word() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\((\d+),(\d+)(?:,\d+)?\)").unwrap())
}

fn re_multi_space() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r" +").unwrap())
}

fn clean_text(text: &str) -> String {
    let stripped = re_parens().replace_all(text, "");
    stripped.split_whitespace().collect::<Vec<&str>>().join(" ").to_lowercase()
}

fn split_artist_tokens(text: &str) -> Vec<&str> {
    text.split(|c: char| {
        c.is_whitespace() || matches!(c, '/' | '／' | ',' | '，' | '&' | '、' | ';' | '；')
    })
    .filter(|w| !w.is_empty())
    .collect()
}

fn value_to_id_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn normalize_netease_img(url: Option<&str>, skip_default_avatar: bool) -> String {
    let trimmed = url.unwrap_or("").trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if skip_default_avatar && trimmed.contains(DEFAULT_ARTIST_AVATAR_ID) {
        return String::new();
    }
    trimmed.replace("http://", "https://")
}

fn sequence_matcher_ratio(a: &str, b: &str) -> f64 {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let total_len = a_chars.len() + b_chars.len();
    if total_len == 0 {
        return 1.0;
    }

    fn count_matches(a: &[char], b: &[char]) -> usize {
        if a.is_empty() || b.is_empty() {
            return 0;
        }
        let mut best_i = 0usize;
        let mut best_j = 0usize;
        let mut best_len = 0usize;
        let mut prev = vec![0usize; b.len() + 1];
        let mut curr = vec![0usize; b.len() + 1];

        for i in 0..a.len() {
            for j in 0..b.len() {
                if a[i] == b[j] {
                    let v = prev[j] + 1;
                    curr[j + 1] = v;
                    if v > best_len {
                        best_len = v;
                        best_i = i + 1 - v;
                        best_j = j + 1 - v;
                    }
                } else {
                    curr[j + 1] = 0;
                }
            }
            std::mem::swap(&mut prev, &mut curr);
            curr.fill(0);
        }

        if best_len == 0 {
            return 0;
        }

        let left = count_matches(&a[..best_i], &b[..best_j]);
        let right = count_matches(&a[best_i + best_len..], &b[best_j + best_len..]);
        best_len + left + right
    }

    let matches = count_matches(&a_chars, &b_chars);
    (2.0 * matches as f64) / (total_len as f64)
}

fn clean_lyric_keep_ms(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let step1 = re_by_tag().replace_all(text, "");
    let step2 = re_ad_url().replace_all(&step1, "");
    let step3 = re_ad_trans().replace_all(&step2, "");
    step3.trim().to_string()
}

fn parse_lrc_map(text: &str) -> BTreeMap<i64, (String, String)> {
    let mut parsed = BTreeMap::new();
    for raw_line in text.lines() {
        let mut rest = raw_line.trim_end_matches('\r').trim();
        let mut entries = Vec::new();
        while let Some(caps) = re_lrc_line().captures(rest) {
            let m_str = caps.get(1).map(|m| m.as_str()).unwrap_or("00");
            let s_str = caps.get(2).map(|m| m.as_str()).unwrap_or("00");
            let ms_raw = caps.get(3).map(|m| m.as_str()).unwrap_or("00");
            let next_rest = caps.get(4).map(|m| m.as_str()).unwrap_or("");

            let m: i64 = m_str.parse().unwrap_or(0);
            let s: i64 = s_str.parse().unwrap_or(0);
            let mut ms_padded = ms_raw.to_string();
            while ms_padded.len() < 3 {
                ms_padded.push('0');
            }
            let ms_val: i64 = ms_padded[..3].parse().unwrap_or(0);
            let time_ms = m * 60000 + s * 1000 + ms_val;
            let tag = crate::format_line_time((time_ms.max(0) as f64) / 1000.0);
            entries.push((time_ms, tag));
            rest = next_rest;
        }
        let val = rest.trim();
        if !entries.is_empty() && !val.is_empty() {
            for (time_ms, tag) in entries {
                parsed.insert(time_ms, (tag, val.to_string()));
            }
        }
    }
    parsed
}

fn merge_lrc_and_tlyric(raw_lrc: &str, raw_tlyric: &str) -> String {
    let lrc_text = clean_lyric_keep_ms(raw_lrc);
    let tlyric_text = clean_lyric_keep_ms(raw_tlyric);

    if lrc_text.is_empty() {
        return String::new();
    }

    let orig_map = parse_lrc_map(&lrc_text);
    if orig_map.is_empty() {
        return lrc_text;
    }
    let orig_lines: Vec<(i64, String, String)> = orig_map
        .into_iter()
        .map(|(t, (tag, val))| (t, tag, val))
        .collect();

    if tlyric_text.is_empty() {
        return orig_lines
            .into_iter()
            .map(|(_, tag, val)| format!("{}{}", tag, val))
            .collect::<Vec<String>>()
            .join("\n");
    }

    let trans_map = parse_trans_map(&tlyric_text);
    let mut matched_trans: Vec<Option<(i64, String)>> = vec![None; orig_lines.len()];
    for (t_ms, t_val) in trans_map {
        let mut best_idx: Option<usize> = None;
        let mut best_diff = i64::MAX;
        for (idx, (o_ms, _, _)) in orig_lines.iter().enumerate() {
            let diff = (*o_ms - t_ms).abs();
            if diff < best_diff {
                best_diff = diff;
                best_idx = Some(idx);
            }
        }
        if let Some(idx) = best_idx {
            if best_diff <= 600 {
                let should_replace = match &matched_trans[idx] {
                    Some((prev_diff, _)) => best_diff < *prev_diff,
                    None => true,
                };
                if should_replace {
                    matched_trans[idx] = Some((best_diff, t_val));
                }
            }
        }
    }

    let mut merged = Vec::new();
    for (idx, (_, tag, o_val)) in orig_lines.into_iter().enumerate() {
        merged.push(format!("{}{}", tag, o_val));
        if let Some((_, t_val)) = matched_trans[idx].take() {
            merged.push(format!("{}{}", tag, t_val));
        }
    }

    merged.join("\n")
}

fn parse_trans_map(text: &str) -> BTreeMap<i64, String> {
    let mut parsed = BTreeMap::new();
    for raw_line in text.lines() {
        let mut rest = raw_line.trim_end_matches('\r').trim();
        let mut times = Vec::new();
        while let Some(caps) = re_lrc_line().captures(rest) {
            let m_str = caps.get(1).map(|m| m.as_str()).unwrap_or("00");
            let s_str = caps.get(2).map(|m| m.as_str()).unwrap_or("00");
            let ms_raw = caps.get(3).map(|m| m.as_str()).unwrap_or("00");
            let next_rest = caps.get(4).map(|m| m.as_str()).unwrap_or("");

            let m: i64 = m_str.parse().unwrap_or(0);
            let s: i64 = s_str.parse().unwrap_or(0);
            let mut ms_padded = ms_raw.to_string();
            while ms_padded.len() < 3 {
                ms_padded.push('0');
            }
            let ms_val: i64 = ms_padded[..3].parse().unwrap_or(0);
            times.push(m * 60000 + s * 1000 + ms_val);
            rest = next_rest;
        }
        let val = rest.trim();
        if !times.is_empty() && !val.is_empty() && val != "//" {
            for t in times {
                parsed.insert(t, val.to_string());
            }
        }
    }
    parsed
}

struct YrcLine {
    start_ms: i64,
    tag: String,
    orig_body: String,
    tokens: Vec<crate::TimedToken>,
}

fn merge_yrc_and_tlyric(raw_yrc: &str, raw_ytlrc: &str, raw_tlyric: &str) -> String {
    if raw_yrc.trim().is_empty() {
        return String::new();
    }

    let mut yrc_lines: Vec<YrcLine> = Vec::new();
    for line in raw_yrc.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('{') {
            continue;
        }
        let caps = match re_yrc_line().captures(trimmed) {
            Some(c) => c,
            None => continue,
        };
        let line_start_ms: i64 = caps
            .get(1)
            .and_then(|m| m.as_str().parse().ok())
            .unwrap_or(0);
        let body = caps.get(3).map(|m| m.as_str()).unwrap_or("");
        let matches: Vec<_> = re_yrc_word().captures_iter(body).collect();
        if matches.is_empty() {
            continue;
        }

        let mut out = String::new();
        let mut plain = String::new();
        let mut tokens: Vec<crate::TimedToken> = Vec::new();

        for idx in 0..matches.len() {
            let cap = &matches[idx];
            let full_m = cap.get(0).unwrap();
            let w_start_ms: i64 = cap
                .get(1)
                .and_then(|m| m.as_str().parse().ok())
                .unwrap_or(line_start_ms);
            let w_dur_ms: i64 = cap
                .get(2)
                .and_then(|m| m.as_str().parse().ok())
                .unwrap_or(0);
            let text_start = full_m.end();
            let text_end = if idx + 1 < matches.len() {
                matches[idx + 1].get(0).unwrap().start()
            } else {
                body.len()
            };
            let token_text = &body[text_start..text_end];
            if token_text.is_empty() {
                continue;
            }
            plain.push_str(token_text);

            if let Some(prev) = tokens.last_mut() {
                if token_text
                    .chars()
                    .next()
                    .map(|c| c.is_whitespace())
                    .unwrap_or(false)
                {
                    prev.has_space_after = true;
                }
            }

            if token_text.trim().is_empty() {
                if let Some(prev) = tokens.last_mut() {
                    prev.has_space_after = true;
                }
                out.push_str(token_text);
                continue;
            }

            let begin_sec = (w_start_ms.max(0) as f64) / 1000.0;
            let end_sec = ((w_start_ms + w_dur_ms.max(0)).max(0) as f64) / 1000.0;
            let b_tag = crate::format_word_time(begin_sec);
            out.push_str(&b_tag);
            out.push_str(token_text);

            let has_space_after = token_text
                .chars()
                .last()
                .map(|c| c.is_whitespace())
                .unwrap_or(false);
            let has_break_punct_after = token_text
                .trim_end()
                .chars()
                .last()
                .map(|c| crate::is_phrase_break_punct(c) || c == '.')
                .unwrap_or(false);
            tokens.push(crate::TimedToken {
                start: begin_sec,
                end: end_sec,
                text: token_text.to_string(),
                is_bg: false,
                has_space_after,
                has_break_punct_after,
            });
        }

        if tokens.is_empty() {
            continue;
        }

        let tag = crate::format_line_time((line_start_ms.max(0) as f64) / 1000.0);
        let check_line = format!("{}{}", tag, plain.trim());
        if re_ad_url().is_match(&check_line) || re_ad_trans().is_match(&check_line) {
            continue;
        }

        let orig_body = re_multi_space().replace_all(&out, " ").trim().to_string();
        yrc_lines.push(YrcLine {
            start_ms: line_start_ms,
            tag,
            orig_body,
            tokens,
        });
    }

    if yrc_lines.is_empty() {
        return String::new();
    }

    let mut trans_map = parse_trans_map(&clean_lyric_keep_ms(raw_ytlrc));
    if trans_map.is_empty() {
        trans_map = parse_trans_map(&clean_lyric_keep_ms(raw_tlyric));
    }

    let mut matched_trans: Vec<Option<(i64, String)>> = vec![None; yrc_lines.len()];
    for (t_ms, t_val) in trans_map {
        let mut best_idx: Option<usize> = None;
        let mut best_diff = i64::MAX;
        for (idx, yl) in yrc_lines.iter().enumerate() {
            let diff = (yl.start_ms - t_ms).abs();
            if diff < best_diff {
                best_diff = diff;
                best_idx = Some(idx);
            }
        }
        if let Some(idx) = best_idx {
            if best_diff <= 600 {
                let should_replace = match &matched_trans[idx] {
                    Some((prev_diff, _)) => best_diff < *prev_diff,
                    None => true,
                };
                if should_replace {
                    matched_trans[idx] = Some((best_diff, t_val));
                }
            }
        }
    }

    let start_ms_list: Vec<i64> = yrc_lines.iter().map(|y| y.start_ms).collect();
    let mut merged = Vec::new();
    for (idx, mut yl) in yrc_lines.into_iter().enumerate() {
        let next_line_start = start_ms_list[idx + 1..]
            .iter()
            .copied()
            .find(|&ms| ms > yl.start_ms + 20)
            .map(|ms| (ms.max(0) as f64) / 1000.0);
        let max_end_sec = crate::clamp_line_tokens_end(&mut yl.tokens, next_line_start);
        merged.push(format!(
            "{}{}{}",
            yl.tag,
            yl.orig_body,
            crate::format_word_time(max_end_sec)
        ));
        if let Some((_, t_val)) = matched_trans[idx].take() {
            let valid_tokens: Vec<crate::TimedToken> = yl
                .tokens
                .into_iter()
                .filter(|t| !t.text.trim().is_empty() && t.end >= t.start)
                .collect();
            let aligned_trans = crate::align_plain_to_tokens(&t_val, &valid_tokens, false, true);
            if !aligned_trans.is_empty() {
                merged.push(format!("{}{}", yl.tag, aligned_trans));
            }
        }
    }

    merged.join("\n")
}

pub struct NeteaseAPI {
    cookie_header: String,
    http_client: reqwest::Client,
    lyric_cache: Mutex<LruCache<String, String>>,
    artist_desc_cache: Mutex<LruCache<String, String>>,
    album_desc_cache: Mutex<LruCache<String, String>>,
    artist_image_cache: Mutex<LruCache<String, String>>,
    album_cover_cache: Mutex<LruCache<String, String>>,
}

impl NeteaseAPI {
    pub fn new(music_u: String, http_client: reqwest::Client) -> Self {
        let trimmed = music_u.trim();
        let cookie_header = if trimmed.is_empty() || trimmed == PLACEHOLDER_MUSIC_U {
            "os=pc; appver=8.9.75;".to_string()
        } else if trimmed.contains("MUSIC_U=") {
            if trimmed.contains("os=") {
                trimmed.to_string()
            } else {
                format!("{}; os=pc; appver=8.9.75;", trimmed.trim_end_matches(';'))
            }
        } else {
            format!("MUSIC_U={}; os=pc; appver=8.9.75;", trimmed)
        };

        Self {
            cookie_header,
            http_client,
            lyric_cache: Mutex::new(LruCache::new(NonZeroUsize::new(1000).unwrap())),
            artist_desc_cache: Mutex::new(LruCache::new(NonZeroUsize::new(500).unwrap())),
            album_desc_cache: Mutex::new(LruCache::new(NonZeroUsize::new(500).unwrap())),
            artist_image_cache: Mutex::new(LruCache::new(NonZeroUsize::new(500).unwrap())),
            album_cover_cache: Mutex::new(LruCache::new(NonZeroUsize::new(500).unwrap())),
        }
    }

    fn build_headers(&self) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(USER_AGENT, HeaderValue::from_static(NETEASE_UA));
        h.insert(REFERER, HeaderValue::from_static(NETEASE_REFERER));
        if let Ok(v) = HeaderValue::from_str(&self.cookie_header) {
            h.insert(COOKIE, v);
        }
        h
    }

    async fn search_songs(&self, keyword: &str, limit: usize) -> Vec<Value> {
        let limit_str = limit.to_string();
        let form = [
            ("s", keyword),
            ("type", "1"),
            ("limit", limit_str.as_str()),
            ("offset", "0"),
        ];

        match self
            .http_client
            .post(SEARCH_URL)
            .headers(self.build_headers())
            .form(&form)
            .send()
            .await
        {
            Ok(resp) => {
                if resp.status().is_success() {
                    if let Ok(json_val) = resp.json::<Value>().await {
                        return json_val
                            .pointer("/result/songs")
                            .and_then(|v| v.as_array())
                            .cloned()
                            .unwrap_or_default();
                    }
                }
            }
            Err(e) => {
                warn!("[Netease] Search failed for '{}': {}", keyword, e);
            }
        }

        Vec::new()
    }

    async fn fetch_raw_lyric(&self, song_id: &str) -> Option<Value> {
        let form = [
            ("id", song_id),
            ("cp", "false"),
            ("tv", "0"),
            ("lv", "0"),
            ("rv", "0"),
            ("kv", "0"),
            ("yv", "0"),
            ("ytv", "0"),
            ("yrv", "0"),
        ];

        match self
            .http_client
            .post(LYRIC_URL)
            .headers(self.build_headers())
            .form(&form)
            .send()
            .await
        {
            Ok(resp) => {
                if resp.status().is_success() {
                    if let Ok(json_val) = resp.json::<Value>().await {
                        if json_val.get("code").and_then(|v| v.as_i64()) == Some(200) {
                            return Some(json_val);
                        }
                    }
                }
            }
            Err(e) => {
                warn!("[Netease] Lyric request failed for ID {}: {}", song_id, e);
            }
        }

        None
    }

    pub async fn search_and_get_lyrics(&self, title: &str, artist: &str) -> String {
        let cache_key = format!("{}||{}", title.to_lowercase(), artist.to_lowercase());
        if let Ok(mut cache) = self.lyric_cache.lock() {
            if let Some(cached) = cache.get(&cache_key) {
                info!("[Netease] Found lyrics in cache for '{}' - '{}'", artist, title);
                return cached.clone();
            }
        }

        let target_title = clean_text(title);
        let target_artist = clean_text(artist);
        let search_query = format!("{} {}", title, artist).trim().to_string();

        if search_query.is_empty() {
            return String::new();
        }

        let candidates = self.search_songs(&search_query, 20).await;
        if candidates.is_empty() {
            warn!("[Netease] Search returned 0 candidates for '{}'", search_query);
            return String::new();
        }

        let song_artist_names = |s: &Value| -> String {
            s.get("ar")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|ar| ar.get("name").and_then(|n| n.as_str()))
                        .collect::<Vec<&str>>()
                        .join(" ")
                        .to_lowercase()
                })
                .unwrap_or_default()
        };

        let target_artist_words = split_artist_tokens(&target_artist);
        let mut filtered: Vec<&Value> = candidates
            .iter()
            .filter(|s| {
                let artist_names = song_artist_names(s);
                !target_artist_words.is_empty()
                    && target_artist_words.iter().any(|w| artist_names.contains(w))
            })
            .collect();

        if filtered.is_empty() {
            filtered = candidates.iter().collect();
        }

        let mut best_song: Option<&Value> = None;
        let mut best_score = 0.0f64;

        for s in filtered {
            let s_name = clean_text(s.get("name").and_then(|v| v.as_str()).unwrap_or(""));
            let mut score = sequence_matcher_ratio(&target_title, &s_name);
            if target_title == s_name {
                score += 0.5;
            } else if target_title.contains(&s_name) || s_name.contains(&target_title) {
                score += 0.2;
            }
            if score > best_score {
                best_score = score;
                best_song = Some(s);
            }
        }

        let best = match best_song.filter(|_| best_score >= 0.55) {
            Some(s) => s,
            None => {
                warn!("[Netease] Lyric match dropped due to low score: {}", best_score);
                return String::new();
            }
        };

        let best_id = value_to_id_string(best.get("id"));
        if best_id.is_empty() {
            return String::new();
        }
        let best_clean_name = clean_text(best.get("name").and_then(|v| v.as_str()).unwrap_or(""));
        let best_dt = best.get("dt").and_then(|v| v.as_i64()).unwrap_or(0);
        let best_artist_names = song_artist_names(best);
        let best_artist_tokens = split_artist_tokens(&best_artist_names);
        info!(
            "[Netease] Matched song ID {} (score: {}) for '{}' - '{}'",
            best_id, best_score, artist, title
        );

        let mut lyric_data = match self.fetch_raw_lyric(&best_id).await {
            Some(v) => v,
            None => return String::new(),
        };

        let orig_has_yrc = lyric_data
            .pointer("/yrc/lyric")
            .and_then(|v| v.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        let has_tlyric = lyric_data
            .pointer("/ytlrc/lyric")
            .and_then(|v| v.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
            || lyric_data
                .pointer("/tlyric/lyric")
                .and_then(|v| v.as_str())
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);

        let mut fallback_trans: Option<(String, String)> = None;
        if !has_tlyric {
            for s in candidates.iter().take(5) {
                let s_id = value_to_id_string(s.get("id"));
                if s_id.is_empty() || s_id == best_id {
                    continue;
                }
                let s_clean_name = clean_text(s.get("name").and_then(|v| v.as_str()).unwrap_or(""));
                if s_clean_name != best_clean_name {
                    continue;
                }
                let s_artist_names = song_artist_names(s);
                let artist_ok = if !target_artist_words.is_empty() {
                    target_artist_words.iter().any(|w| s_artist_names.contains(w))
                } else if !best_artist_tokens.is_empty() {
                    best_artist_tokens.iter().any(|w| s_artist_names.contains(w))
                } else {
                    true
                };
                if !artist_ok {
                    continue;
                }
                let s_dt = s.get("dt").and_then(|v| v.as_i64()).unwrap_or(0);
                if best_dt > 0 && s_dt > 0 && (best_dt - s_dt).abs() > 2000 {
                    continue;
                }
                if let Some(temp) = self.fetch_raw_lyric(&s_id).await {
                    let temp_ytlrc = temp
                        .pointer("/ytlrc/lyric")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let temp_tlyric = temp
                        .pointer("/tlyric/lyric")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if temp_ytlrc.trim().is_empty() && temp_tlyric.trim().is_empty() {
                        continue;
                    }
                    let temp_has_yrc = temp
                        .pointer("/yrc/lyric")
                        .and_then(|v| v.as_str())
                        .map(|st| !st.trim().is_empty())
                        .unwrap_or(false);
                    if temp_has_yrc || !orig_has_yrc {
                        info!("[Netease] Found translated lyrics on alternate song ID {}", s_id);
                        lyric_data = temp;
                        fallback_trans = None;
                        break;
                    } else if fallback_trans.is_none() {
                        info!("[Netease] Borrowed translation from alternate song ID {} while keeping YRC", s_id);
                        fallback_trans = Some((temp_ytlrc.to_string(), temp_tlyric.to_string()));
                    }
                }
            }
        }

        let (fallback_ytlrc, fallback_tlyric) = fallback_trans.unwrap_or_default();
        let yrc_text = lyric_data
            .pointer("/yrc/lyric")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let ytlrc_text = {
            let s = lyric_data
                .pointer("/ytlrc/lyric")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if s.trim().is_empty() { fallback_ytlrc.as_str() } else { s }
        };
        let lrc_text = lyric_data
            .pointer("/lrc/lyric")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let tlyric_text = {
            let s = lyric_data
                .pointer("/tlyric/lyric")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if s.trim().is_empty() { fallback_tlyric.as_str() } else { s }
        };

        let yrc_lrc = merge_yrc_and_tlyric(yrc_text, ytlrc_text, tlyric_text);
        let final_lrc = if !yrc_lrc.is_empty() && crate::has_valid_lyrics(&yrc_lrc) {
            yrc_lrc
        } else {
            merge_lrc_and_tlyric(lrc_text, tlyric_text)
        };
        if !final_lrc.is_empty() {
            if let Ok(mut cache) = self.lyric_cache.lock() {
                cache.put(cache_key, final_lrc.clone());
            }
        }

        final_lrc
    }

    pub async fn get_comments(&self, title: &str, artist: &str, start: usize) -> Value {
        let empty_response = json!({
            "code": 200,
            "msg": "获取成功",
            "body": []
        });

        let song_name = title.trim();
        let singer_name = artist.trim();
        if song_name.is_empty() {
            return empty_response;
        }

        info!(
            "[Netease Comment] Query: {} - {}, start={}",
            song_name, singer_name, start
        );

        let primary_singer = if !singer_name.is_empty() {
            re_singer_split()
                .split(singer_name)
                .next()
                .unwrap_or("")
                .trim()
                .to_string()
        } else {
            String::new()
        };

        let mut search_queries: Vec<String> = Vec::new();
        if !singer_name.is_empty() {
            search_queries.push(format!("{} {}", song_name, singer_name));
        }
        if !primary_singer.is_empty() && primary_singer != singer_name {
            search_queries.push(format!("{} {}", song_name, primary_singer));
        }
        search_queries.push(song_name.to_string());

        let mut song_id = String::new();
        for query in &search_queries {
            let results = self.search_songs(query, 1).await;
            if let Some(first) = results.first() {
                let id = value_to_id_string(first.get("id"));
                if !id.is_empty() {
                    info!("[Netease Comment] Matched song ID {} via '{}'", id, query);
                    song_id = id;
                    break;
                }
            }
        }

        if song_id.is_empty() {
            warn!("[Netease Comment] Song not found for '{} - {}'", song_name, singer_name);
            return empty_response;
        }

        let target_total = 100usize;
        let per_page = 20usize;
        let mut formatted_body: Vec<Value> = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();
        let mut last_time: i64 = 0;
        let headers = self.build_headers();

        let mut current_offset = start;
        while current_offset < start + target_total {
            let page_num = (current_offset - start) / per_page + 1;
            let mut url = format!(
                "https://music.163.com/api/v1/resource/comments/R_SO_4_{}?limit={}&offset={}",
                song_id, per_page, current_offset
            );
            if last_time > 0 {
                url.push_str(&format!("&before={}", last_time));
            }

            let result = match self.http_client.get(&url).headers(headers.clone()).send().await {
                Ok(resp) => match resp.json::<Value>().await {
                    Ok(v) => v,
                    Err(e) => {
                        warn!("[Netease Comment] Page {} JSON error: {}", page_num, e);
                        break;
                    }
                },
                Err(e) => {
                    warn!("[Netease Comment] Page {} request error: {}", page_num, e);
                    break;
                }
            };

            if result.get("code").and_then(|v| v.as_i64()) != Some(200) {
                warn!(
                    "[Netease Comment] Page {} non-200 code: {:?}",
                    page_num,
                    result.get("code")
                );
                break;
            }

            if current_offset == start {
                if let Some(hot_comments) = result.get("hotComments").and_then(|v| v.as_array()) {
                    for c in hot_comments {
                        let cid = value_to_id_string(c.get("commentId"));
                        if !cid.is_empty() && seen_ids.insert(cid.clone()) {
                            let nick = c
                                .pointer("/user/nickname")
                                .and_then(|v| v.as_str())
                                .unwrap_or("匿名");
                            let avatarurl = c
                                .pointer("/user/avatarUrl")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            let content = c.get("content").and_then(|v| v.as_str()).unwrap_or("");
                            let praise_num = c.get("likedCount").and_then(|v| v.as_i64()).unwrap_or(0);
                            let create_time = c.get("time").and_then(|v| v.as_i64()).unwrap_or(0) / 1000;
                            formatted_body.push(json!({
                                "nick": nick,
                                "avatarurl": avatarurl,
                                "content": format!("🔥 [热评] {}", content),
                                "praiseNum": praise_num,
                                "createTime": create_time,
                                "commentId": cid
                            }));
                        }
                    }
                }
            }

            let comments = result
                .get("comments")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let norm_count = comments.len();
            let mut added_this_round = 0usize;

            for c in &comments {
                let cid = value_to_id_string(c.get("commentId"));
                if !cid.is_empty() && seen_ids.insert(cid.clone()) {
                    added_this_round += 1;
                    let nick = c
                        .pointer("/user/nickname")
                        .and_then(|v| v.as_str())
                        .unwrap_or("匿名");
                    let avatarurl = c
                        .pointer("/user/avatarUrl")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let content = c.get("content").and_then(|v| v.as_str()).unwrap_or("");
                    let praise_num = c.get("likedCount").and_then(|v| v.as_i64()).unwrap_or(0);
                    let create_time = c.get("time").and_then(|v| v.as_i64()).unwrap_or(0) / 1000;
                    formatted_body.push(json!({
                        "nick": nick,
                        "avatarurl": avatarurl,
                        "content": content,
                        "praiseNum": praise_num,
                        "createTime": create_time,
                        "commentId": cid
                    }));
                }
            }

            if let Some(last_c) = comments.last() {
                last_time = last_c.get("time").and_then(|v| v.as_i64()).unwrap_or(0);
            }

            if (added_this_round == 0 && norm_count > 0) || comments.is_empty() {
                break;
            }

            current_offset += per_page;
            if current_offset < start + target_total {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        }

        info!(
            "[Netease Comment] Returning {} comments for '{} - {}'",
            formatted_body.len(),
            song_name,
            singer_name
        );

        json!({
            "code": 200,
            "msg": "获取成功",
            "body": formatted_body
        })
    }

    async fn search_by_type(&self, keyword: &str, search_type: &str, limit: usize) -> Value {
        let limit_str = limit.to_string();
        let form = [
            ("s", keyword),
            ("type", search_type),
            ("limit", limit_str.as_str()),
            ("offset", "0"),
        ];

        match self
            .http_client
            .post(SEARCH_URL)
            .headers(self.build_headers())
            .form(&form)
            .send()
            .await
        {
            Ok(resp) => {
                if resp.status().is_success() {
                    if let Ok(json_val) = resp.json::<Value>().await {
                        return json_val.get("result").cloned().unwrap_or(Value::Null);
                    }
                }
            }
            Err(e) => {
                warn!("[Netease] Search(type={}) failed for '{}': {}", search_type, keyword, e);
            }
        }

        Value::Null
    }

    async fn find_best_artist(&self, artist_name: &str) -> Option<Value> {
        let target_name = clean_text(artist_name);
        let res = self.search_by_type(artist_name, "100", 15).await;
        let candidates = res
            .get("artists")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if candidates.is_empty() {
            return None;
        }

        let mut best_artist: Option<&Value> = None;
        let mut best_score = 0.0f64;

        for ar in &candidates {
            let mut names: Vec<String> = Vec::new();
            if let Some(n) = ar.get("name").and_then(|v| v.as_str()) {
                names.push(n.to_string());
            }
            if let Some(t) = ar.get("trans").and_then(|v| v.as_str()) {
                names.push(t.to_string());
            }
            if let Some(arr) = ar.get("alias").and_then(|v| v.as_array()) {
                for alias in arr {
                    if let Some(s) = alias.as_str() {
                        names.push(s.to_string());
                    }
                }
            }
            if let Some(arr) = ar.get("transNames").and_then(|v| v.as_array()) {
                for alias in arr {
                    if let Some(s) = alias.as_str() {
                        names.push(s.to_string());
                    }
                }
            }

            let mut cand_score = 0.0f64;
            for n in &names {
                let cn = clean_text(n);
                if cn.is_empty() {
                    continue;
                }
                let mut score = sequence_matcher_ratio(&target_name, &cn);
                if target_name == cn {
                    score += 0.5;
                } else if target_name.contains(&cn) || cn.contains(&target_name) {
                    score += 0.2;
                }
                if score > cand_score {
                    cand_score = score;
                }
            }

            if cand_score > best_score {
                best_score = cand_score;
                best_artist = Some(ar);
            }
        }

        best_artist.filter(|_| best_score >= 0.6).cloned()
    }

    async fn find_best_album(&self, album_name: &str, artist_name: &str) -> Option<Value> {
        let target_album = clean_text(album_name);
        let target_artist = clean_text(artist_name);
        let query = format!("{} {}", album_name, artist_name).trim().to_string();

        let res = self.search_by_type(&query, "10", 15).await;
        let mut candidates = res
            .get("albums")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        if candidates.is_empty() && !artist_name.trim().is_empty() {
            let fallback_res = self.search_by_type(album_name, "10", 15).await;
            candidates = fallback_res
                .get("albums")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
        }

        if candidates.is_empty() {
            return None;
        }

        let target_artist_words = split_artist_tokens(&target_artist);
        let mut filtered: Vec<&Value> = candidates
            .iter()
            .filter(|al| {
                let mut ar_names: Vec<&str> = Vec::new();
                if let Some(n) = al.pointer("/artist/name").and_then(|v| v.as_str()) {
                    ar_names.push(n);
                }
                if let Some(arr) = al.get("artists").and_then(|v| v.as_array()) {
                    for ar in arr {
                        if let Some(n) = ar.get("name").and_then(|v| v.as_str()) {
                            ar_names.push(n);
                        }
                    }
                }
                let joined_ar = ar_names.join(" ").to_lowercase();
                !target_artist_words.is_empty()
                    && target_artist_words.iter().any(|w| joined_ar.contains(w))
            })
            .collect();

        if filtered.is_empty() {
            filtered = candidates.iter().collect();
        }

        let mut best_album: Option<&Value> = None;
        let mut best_score = 0.0f64;

        for al in filtered {
            let al_name = clean_text(al.get("name").and_then(|v| v.as_str()).unwrap_or(""));
            let mut score = sequence_matcher_ratio(&target_album, &al_name);
            if target_album == al_name {
                score += 0.5;
            } else if target_album.contains(&al_name) || al_name.contains(&target_album) {
                score += 0.2;
            }
            if score > best_score {
                best_score = score;
                best_album = Some(al);
            }
        }

        best_album.filter(|_| best_score >= 0.55).cloned()
    }

    pub async fn search_and_get_artist_desc(&self, artist_name: &str) -> String {
        let artist_name = artist_name.trim();
        if artist_name.is_empty() {
            return String::new();
        }

        let cache_key = artist_name.to_lowercase();
        if let Ok(mut cache) = self.artist_desc_cache.lock() {
            if let Some(cached) = cache.get(&cache_key) {
                info!("[Netease] Found artist desc in cache for '{}'", artist_name);
                return cached.clone();
            }
        }

        let best_artist = match self.find_best_artist(artist_name).await {
            Some(a) => a,
            None => return String::new(),
        };

        let best_id = value_to_id_string(best_artist.get("id"));
        if best_id.is_empty() {
            return String::new();
        }

        let mut final_desc = String::new();
        if let Ok(resp) = self
            .http_client
            .post(ARTIST_DESC_URL)
            .headers(self.build_headers())
            .form(&[("id", best_id.as_str())])
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(desc_data) = resp.json::<Value>().await {
                    let mut parts: Vec<String> = Vec::new();
                    if let Some(brief) = desc_data.get("briefDesc").and_then(|v| v.as_str()) {
                        let b = brief.trim();
                        if !b.is_empty() {
                            parts.push(b.to_string());
                        }
                    }
                    if let Some(intro) = desc_data.get("introduction").and_then(|v| v.as_array()) {
                        for sec in intro {
                            let ti = sec.get("ti").and_then(|v| v.as_str()).unwrap_or("").trim();
                            let txt = sec.get("txt").and_then(|v| v.as_str()).unwrap_or("").trim();
                            if !ti.is_empty() && !txt.is_empty() {
                                parts.push(format!("{}\n{}", ti, txt));
                            } else if !txt.is_empty() {
                                parts.push(txt.to_string());
                            }
                        }
                    }
                    final_desc = parts.join("\n\n").trim().to_string();
                }
            }
        }

        if final_desc.is_empty() {
            let detail_url = format!("{}/{}", ARTIST_DETAIL_URL, best_id);
            if let Ok(resp) = self
                .http_client
                .get(&detail_url)
                .headers(self.build_headers())
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(detail_data) = resp.json::<Value>().await {
                        if let Some(brief) = detail_data.pointer("/artist/briefDesc").and_then(|v| v.as_str()) {
                            final_desc = brief.trim().to_string();
                        }
                    }
                }
            }
        }

        if !final_desc.is_empty() {
            info!("[Netease] Matched artist desc ID {} for '{}'", best_id, artist_name);
            if let Ok(mut cache) = self.artist_desc_cache.lock() {
                cache.put(cache_key, final_desc.clone());
            }
        }

        final_desc
    }

    pub async fn search_and_get_album_desc(&self, album_name: &str, artist_name: &str) -> String {
        let album_name = album_name.trim();
        let artist_name = artist_name.trim();
        if album_name.is_empty() {
            return String::new();
        }

        let cache_key = format!("{}||{}", album_name.to_lowercase(), artist_name.to_lowercase());
        if let Ok(mut cache) = self.album_desc_cache.lock() {
            if let Some(cached) = cache.get(&cache_key) {
                info!("[Netease] Found album desc in cache for '{}' - '{}'", artist_name, album_name);
                return cached.clone();
            }
        }

        let best_album = match self.find_best_album(album_name, artist_name).await {
            Some(a) => a,
            None => return String::new(),
        };

        let best_id = value_to_id_string(best_album.get("id"));
        if best_id.is_empty() {
            return String::new();
        }

        let mut final_desc = String::new();
        let detail_url = format!("{}/{}", ALBUM_DETAIL_URL, best_id);
        if let Ok(resp) = self
            .http_client
            .get(&detail_url)
            .headers(self.build_headers())
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(detail_data) = resp.json::<Value>().await {
                    if let Some(desc) = detail_data.pointer("/album/description").and_then(|v| v.as_str()) {
                        final_desc = desc.trim().to_string();
                    }
                }
            }
        }

        if !final_desc.is_empty() {
            info!("[Netease] Matched album desc ID {} for '{}' - '{}'", best_id, artist_name, album_name);
            if let Ok(mut cache) = self.album_desc_cache.lock() {
                cache.put(cache_key, final_desc.clone());
            }
        }

        final_desc
    }

    pub async fn search_and_get_artist_image(&self, artist_name: &str) -> String {
        let artist_name = artist_name.trim();
        if artist_name.is_empty() {
            return String::new();
        }

        let cache_key = artist_name.to_lowercase();
        if let Ok(mut cache) = self.artist_image_cache.lock() {
            if let Some(cached) = cache.get(&cache_key) {
                info!("[Netease] Found artist image in cache for '{}'", artist_name);
                return cached.clone();
            }
        }

        let best_artist = match self.find_best_artist(artist_name).await {
            Some(a) => a,
            None => return String::new(),
        };

        let mut final_url = normalize_netease_img(
            best_artist.get("picUrl").and_then(|v| v.as_str()),
            true,
        );
        if final_url.is_empty() {
            final_url = normalize_netease_img(
                best_artist.get("img1v1Url").and_then(|v| v.as_str()),
                true,
            );
        }

        let best_id = value_to_id_string(best_artist.get("id"));
        if final_url.is_empty() && !best_id.is_empty() {
            let detail_url = format!("{}/{}", ARTIST_DETAIL_URL, best_id);
            if let Ok(resp) = self
                .http_client
                .get(&detail_url)
                .headers(self.build_headers())
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(detail_data) = resp.json::<Value>().await {
                        final_url = normalize_netease_img(
                            detail_data.pointer("/artist/picUrl").and_then(|v| v.as_str()),
                            true,
                        );
                        if final_url.is_empty() {
                            final_url = normalize_netease_img(
                                detail_data.pointer("/artist/img1v1Url").and_then(|v| v.as_str()),
                                true,
                            );
                        }
                    }
                }
            }
        }

        if !final_url.is_empty() {
            info!("[Netease] Matched artist image ID {} for '{}'", best_id, artist_name);
            if let Ok(mut cache) = self.artist_image_cache.lock() {
                cache.put(cache_key, final_url.clone());
            }
        }

        final_url
    }

    pub async fn search_and_get_album_cover(&self, album_name: &str, artist_name: &str) -> String {
        let album_name = album_name.trim();
        let artist_name = artist_name.trim();
        if album_name.is_empty() {
            return String::new();
        }

        let cache_key = format!("{}||{}", album_name.to_lowercase(), artist_name.to_lowercase());
        if let Ok(mut cache) = self.album_cover_cache.lock() {
            if let Some(cached) = cache.get(&cache_key) {
                info!("[Netease] Found album cover in cache for '{}' - '{}'", artist_name, album_name);
                return cached.clone();
            }
        }

        let best_album = match self.find_best_album(album_name, artist_name).await {
            Some(a) => a,
            None => return String::new(),
        };

        let mut final_url = normalize_netease_img(
            best_album.get("picUrl").and_then(|v| v.as_str()),
            false,
        );

        let best_id = value_to_id_string(best_album.get("id"));
        if final_url.is_empty() && !best_id.is_empty() {
            let detail_url = format!("{}/{}", ALBUM_DETAIL_URL, best_id);
            if let Ok(resp) = self
                .http_client
                .get(&detail_url)
                .headers(self.build_headers())
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(detail_data) = resp.json::<Value>().await {
                        final_url = normalize_netease_img(
                            detail_data.pointer("/album/picUrl").and_then(|v| v.as_str()),
                            false,
                        );
                    }
                }
            }
        }

        if !final_url.is_empty() {
            info!("[Netease] Matched album cover ID {} for '{}' - '{}'", best_id, artist_name, album_name);
            if let Ok(mut cache) = self.album_cover_cache.lock() {
                cache.put(cache_key, final_url.clone());
            }
        }

        final_url
    }
}