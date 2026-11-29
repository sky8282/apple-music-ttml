use std::fs;
use regex::Regex;
use lru::LruCache;
use axum::routing::get;
use axum::{Json, Router};
use std::num::NonZeroUsize;
use std::collections::HashMap;
use serde_json::{json, Value};
use tracing::{error, info, warn};
use serde::{Deserialize, Serialize};
use axum::extract::{RawQuery, State};
use tokio::sync::Mutex as AsyncMutex;
use std::sync::{Arc, Mutex, OnceLock};
use axum::http::{header, HeaderMap, StatusCode};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod align;
mod filter;
mod locale;
mod netease;

pub(crate) use align::{
    align_plain_to_tokens, clamp_line_tokens_end, format_line_time, format_word_time,
    is_phrase_break_punct, TimedToken,
};
pub(crate) use filter::has_valid_lyrics;

use align::{
    align_translation_xml_to_ttml, convert_time_line, extract_ttml_line, parse_time_seconds,
    split_role_spans,
};
use filter::{is_generic_apple_desc, is_invalid_str, re_html_tags, re_lrc_line};
use locale::{get_storefront_from_req, lang_param_for, matches_translation_lang};

use axum::response::{IntoResponse, Redirect, Response as AxumResponse};
use reqwest::header::{HeaderMap as ReqHeaderMap, HeaderValue, AUTHORIZATION, COOKIE, ORIGIN, USER_AGENT};

const CONFIG_FILE: &str = "config.yaml";
const PLACEHOLDER_MEDIA_TOKEN: &str = "YOUR_MEDIA_USER_TOKEN";
const PLACEHOLDER_MUSIC_U: &str = "YOUR_NETEASE_MUSIC_U";
const DEFAULT_BIND_ADDR: &str = "0.0.0.0:8880";
const DEFAULT_STOREFRONT: &str = "cn";
const NEGATIVE_CACHE_TTL_SECS: u64 = 900;

fn default_port() -> String {
    DEFAULT_BIND_ADDR.to_string()
}

fn default_storefront() -> String {
    DEFAULT_STOREFRONT.to_string()
}

fn deserialize_port<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = serde_yaml::Value::deserialize(deserializer)?;
    match val {
        serde_yaml::Value::String(s) => Ok(s),
        serde_yaml::Value::Number(n) => Ok(n.to_string()),
        _ => Ok(DEFAULT_BIND_ADDR.to_string()),
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct AppConfig {
    #[serde(rename = "PORT", default = "default_port", deserialize_with = "deserialize_port")]
    port: String,
    #[serde(rename = "STOREFRONT", default = "default_storefront")]
    storefront: String,
    #[serde(rename = "MEDIA_USER_TOKEN", default)]
    media_user_token: String,
    #[serde(rename = "MUSIC_U", default)]
    music_u: String,
    #[serde(rename = "SOCKS5_PROXY_ENABLED", default)]
    socks5_proxy_enabled: bool,
    #[serde(rename = "SOCKS5_PROXY", default)]
    socks5_proxy: String,
    #[serde(rename = "WORKER_NODES", default)]
    worker_nodes: Vec<String>,
    #[serde(rename = "developerToken", default)]
    developer_token: String,
    #[serde(rename = "developerTokenExpiresAt", default)]
    developer_token_expires_at: f64,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            port: DEFAULT_BIND_ADDR.to_string(),
            storefront: DEFAULT_STOREFRONT.to_string(),
            media_user_token: PLACEHOLDER_MEDIA_TOKEN.to_string(),
            music_u: PLACEHOLDER_MUSIC_U.to_string(),
            socks5_proxy_enabled: false,
            socks5_proxy: String::new(),
            worker_nodes: vec![
                "https://your-worker-1.workers.dev".to_string(),
                "https://your-worker-2.workers.dev".to_string(),
                "https://your-worker-3.workers.dev".to_string(),
                "https://your-worker-4.workers.dev".to_string(),
            ],
            developer_token: String::new(),
            developer_token_expires_at: 0.0,
        }
    }
}

struct TokenState {
    token: String,
    expires_at: f64,
}

struct SearchResult {
    songs: Vec<Value>,
    artists: Vec<Value>,
    albums: Vec<Value>,
}

struct MergedLine {
    start: i64,
    value: String,
    tag: String,
}

struct CachedLyric {
    value: String,
    expires_at: Option<Instant>,
}

struct AppleMusicAPI {
    storefront: String,
    base_url: String,
    config_file: String,
    config: AppConfig,
    active_workers: Vec<String>,
    token_state: AsyncMutex<TokenState>,
    lyric_cache: Mutex<LruCache<String, CachedLyric>>,
    lyric_lock: AsyncMutex<Option<Instant>>,
    current_worker_idx: AsyncMutex<usize>,
    http_client: reqwest::Client,
    worker_client: reqwest::Client,
    web_client: reqwest::Client,
    netease: netease::NeteaseAPI,
}

fn re_tq() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\([TQ]\)\s*").unwrap())
}

fn re_parens() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\(.*?\)|\[.*?\]").unwrap())
}

fn re_js_paths() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"/(?:assets|built)/[^"]+\.js"#).unwrap())
}

fn re_jwt() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"eyJ[A-Za-z0-9\-_=]+\.[A-Za-z0-9\-_=]+\.[A-Za-z0-9\-_=]+").unwrap())
}

fn re_div_trans() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?is)<div[^>]*ttm:role="x-translation"[^>]*>(.*?)</div>"#).unwrap())
}

fn re_lang_attr() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)xml:lang="([^"]+)""#).unwrap())
}

fn re_translations_block() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<translations[^>]*>(.*?)</translations>").unwrap())
}

fn re_translation_node() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<translation[^>]*>(.*?)</translation>").unwrap())
}

fn re_p_tag() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<p\b([^>]*)>(.*?)</p>").unwrap())
}

fn re_begin_attr() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)begin="([^"]+)""#).unwrap())
}

fn re_audio_tag() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<audio\b([^>]*)>").unwrap())
}

fn re_role_spatial() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)\brole\s*=\s*["']spatial["']"#).unwrap())
}

fn re_lyric_offset() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)\blyricOffset\s*=\s*["']([^"']+)["']"#).unwrap())
}

fn re_itunes_key() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)itunes:key="([^"]+)""#).unwrap())
}

fn re_web_desc() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#""description":"([^"\\]*(?:\\.[^"\\]*)*)""#).unwrap())
}

fn now_unix_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn extract_spatial_lyric_offset(ttml: &str) -> f64 {
    for cap in re_audio_tag().captures_iter(ttml) {
        let attrs = &cap[1];
        if re_role_spatial().is_match(attrs) {
            if let Some(off_cap) = re_lyric_offset().captures(attrs) {
                if let Ok(val) = off_cap[1].trim().trim_end_matches('s').parse::<f64>() {
                    if val.is_finite() {
                        return val;
                    }
                }
            }
        }
    }
    0.0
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

fn clean_tq(s: &str) -> String {
    re_tq().replace_all(s, "").into_owned()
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

fn parse_query_params(raw_query: Option<&str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let qs = match raw_query {
        Some(q) => q,
        None => return map,
    };
    for pair in qs.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        let key_decoded = urlencoding::decode(&k.replace('+', " "))
            .map(|c| c.into_owned())
            .unwrap_or_else(|_| k.to_string());
        let val_decoded = urlencoding::decode(&v.replace('+', " "))
            .map(|c| c.into_owned())
            .unwrap_or_else(|_| v.to_string());
        map.insert(key_decoded, val_decoded);
    }
    map
}

fn extract_raw_param(raw_query: &str, key: &str) -> String {
    let prefix = format!("{}=", key);
    for part in raw_query.split('&') {
        if let Some(val) = part.strip_prefix(&prefix) {
            return urlencoding::decode(val)
                .map(|c| c.into_owned())
                .unwrap_or_else(|_| val.to_string());
        }
    }
    String::new()
}

fn process_apple_lyrics(lrc_text: &str, separator: &str) -> String {
    if lrc_text.is_empty() {
        return String::new();
    }
    let mut merged_lines: Vec<MergedLine> = Vec::new();
    for line in lrc_text.split('\n') {
        if let Some(caps) = re_lrc_line().captures(line) {
            let m_str = caps.get(1).map(|m| m.as_str()).unwrap_or("00");
            let s_str = caps.get(2).map(|m| m.as_str()).unwrap_or("00");
            let ms_opt = caps.get(3).map(|m| m.as_str());
            let val = caps.get(4).map(|m| m.as_str()).unwrap_or("");

            let m: i64 = m_str.parse().unwrap_or(0);
            let s: i64 = s_str.parse().unwrap_or(0);
            let ms_raw = ms_opt.unwrap_or("00");
            let mut ms_padded = ms_raw.to_string();
            while ms_padded.len() < 3 {
                ms_padded.push('0');
            }
            let ms: i64 = ms_padded[..3].parse().unwrap_or(0);
            let time_ms = m * 60000 + s * 1000 + ms;
            let text_val = val.trim().to_string();

            if let Some(last) = merged_lines.last_mut() {
                if last.start == time_ms {
                    last.value = format!("{}{}{}", last.value, separator, text_val);
                    continue;
                }
            }
            merged_lines.push(MergedLine {
                start: time_ms,
                value: text_val,
                tag: format!("[{}:{}.{}]", m_str, s_str, ms_opt.unwrap_or("00")),
            });
        } else if !line.trim().is_empty() {
            merged_lines.push(MergedLine {
                start: -1,
                value: line.trim().to_string(),
                tag: String::new(),
            });
        }
    }

    merged_lines
        .into_iter()
        .map(|item| {
            if item.start == -1 {
                item.value
            } else {
                format!("{}{}", item.tag, item.value)
            }
        })
        .collect::<Vec<String>>()
        .join("\n")
}

fn text_response(body: impl Into<String>) -> AxumResponse {
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], body.into()).into_response()
}

fn is_workers_dev_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let without_scheme = lower
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(&lower);
    let host_port = without_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host = host_port.split(':').next().unwrap_or("");
    host == "workers.dev" || host.ends_with(".workers.dev")
}

impl AppleMusicAPI {
    async fn new() -> Self {
        let config = if std::path::Path::new(CONFIG_FILE).exists() {
            match fs::read_to_string(CONFIG_FILE)
                .ok()
                .and_then(|c| serde_yaml::from_str::<AppConfig>(&c).ok())
            {
                Some(cfg) => {
                    info!("[Config] Loaded from {}.", CONFIG_FILE);
                    cfg
                }
                None => {
                    warn!("[Config] Failed to parse {}, using defaults.", CONFIG_FILE);
                    AppConfig::default()
                }
            }
        } else {
            let default_cfg = AppConfig::default();
            if let Ok(yaml) = serde_yaml::to_string(&default_cfg) {
                if let Err(e) = fs::write(CONFIG_FILE, yaml) {
                    error!("[Config] Failed to create {}: {}", CONFIG_FILE, e);
                } else {
                    info!("[Config] Created new {} with placeholder values.", CONFIG_FILE);
                }
            }
            default_cfg
        };

        let raw_proxy = config.socks5_proxy.trim();
        let proxy_url = if !raw_proxy.is_empty() && !raw_proxy.contains("://") {
            format!("socks5h://{}", raw_proxy)
        } else {
            raw_proxy.to_string()
        };
        let proxy_opt = if config.socks5_proxy_enabled {
            if !proxy_url.is_empty() {
                match reqwest::Proxy::all(&proxy_url) {
                    Ok(p) => {
                        info!("[Proxy] Enabled SOCKS5 proxy for *.workers.dev: {}", proxy_url);
                        Some(p)
                    }
                    Err(e) => {
                        error!("[Proxy] Invalid SOCKS5 proxy '{}': {}", proxy_url, e);
                        None
                    }
                }
            } else {
                warn!("[Proxy] SOCKS5_PROXY_ENABLED is true, but SOCKS5_PROXY is empty.");
                None
            }
        } else {
            info!("[Proxy] SOCKS5 proxy disabled.");
            None
        };

        let http_client = reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        let web_client = reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();

        let mut worker_builder = reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(Duration::from_secs(15));
        if let Some(ref p) = proxy_opt {
            worker_builder = worker_builder.proxy(p.clone());
        }
        let worker_client = worker_builder.build().unwrap();

        let active_workers: Vec<String> = config
            .worker_nodes
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && !s.contains("your-worker-"))
            .collect();

        let storefront = {
            let sf = config.storefront.trim().to_lowercase();
            if sf.is_empty() {
                DEFAULT_STOREFRONT.to_string()
            } else {
                sf
            }
        };
        info!("[Config] Using Apple Music storefront: {}", storefront);

        let init_token = config.developer_token.clone();
        let init_expires = config.developer_token_expires_at;
        let netease = netease::NeteaseAPI::new(config.music_u.clone(), http_client.clone());

        let api = Self {
            storefront,
            base_url: "https://api.music.apple.com/v1".to_string(),
            config_file: CONFIG_FILE.to_string(),
            config,
            active_workers,
            token_state: AsyncMutex::new(TokenState {
                token: init_token,
                expires_at: init_expires,
            }),
            lyric_cache: Mutex::new(LruCache::new(NonZeroUsize::new(1000).unwrap())),
            lyric_lock: AsyncMutex::new(None),
            current_worker_idx: AsyncMutex::new(0),
            http_client,
            worker_client,
            web_client,
            netease,
        };
        api.ensure_valid_token().await;
        api
    }

    async fn get_worker_url(&self) -> String {
        if self.active_workers.is_empty() {
            return self.base_url.clone();
        }
        let idx = *self.current_worker_idx.lock().await % self.active_workers.len();
        let base = self.active_workers[idx].trim_end_matches('/');
        if base.ends_with("/v1") {
            base.to_string()
        } else {
            format!("{}/v1", base)
        }
    }

    async fn rotate_worker(&self) {
        if self.active_workers.len() <= 1 {
            return;
        }
        let mut idx = self.current_worker_idx.lock().await;
        let old_idx = *idx;
        *idx = (*idx + 1) % self.active_workers.len();
        warn!(
            "[Worker] 触发节点切换: 节点 {} 故障/限流，已切换至备用节点 {} ({})",
            old_idx, *idx, self.active_workers[*idx]
        );
    }

    async fn ensure_valid_token(&self) -> String {
        let mut state = self.token_state.lock().await;
        let current_time = now_unix_secs();
        if !state.token.is_empty() && current_time < state.expires_at {
            return state.token.clone();
        }

        if let Ok(content) = fs::read_to_string(&self.config_file) {
            if let Ok(cfg) = serde_yaml::from_str::<AppConfig>(&content) {
                if !cfg.developer_token.is_empty() && current_time < cfg.developer_token_expires_at {
                    state.token = cfg.developer_token;
                    state.expires_at = cfg.developer_token_expires_at;
                    info!("[Token] Loaded from {}.", self.config_file);
                    return state.token.clone();
                }
            }
        }

        info!("[Token] Fetching new token from music.apple.com...");
        match self.http_client.get("https://music.apple.com").send().await {
            Ok(resp) => {
                if let Ok(body) = resp.text().await {
                    for mat in re_js_paths().find_iter(&body) {
                        let js_url = format!("https://music.apple.com{}", mat.as_str());
                        if let Ok(js_resp) = self.web_client.get(&js_url).send().await {
                            if let Ok(js_text) = js_resp.text().await {
                                if let Some(tok_match) = re_jwt().find(&js_text) {
                                    let tok = tok_match.as_str().to_string();
                                    let expires_at = current_time + 86400.0 * 7.0;
                                    state.token = tok.clone();
                                    state.expires_at = expires_at;
                                    let mut cfg_to_save = fs::read_to_string(&self.config_file)
                                        .ok()
                                        .and_then(|c| serde_yaml::from_str::<AppConfig>(&c).ok())
                                        .unwrap_or_else(|| self.config.clone());
                                    cfg_to_save.developer_token = tok;
                                    cfg_to_save.developer_token_expires_at = expires_at;
                                    if let Ok(serialized) = serde_yaml::to_string(&cfg_to_save) {
                                        let _ = fs::write(&self.config_file, serialized);
                                    }
                                    info!("[Token] Successfully fetched and saved new token to {}.", self.config_file);
                                    return state.token.clone();
                                }
                            }
                        }
                    }
                }
            }
            Err(e) => {
                error!("[Token] Error fetching token: {}", e);
            }
        }

        state.token.clone()
    }

    async fn build_headers(&self) -> ReqHeaderMap {
        let token = self.ensure_valid_token().await;
        let mut h = ReqHeaderMap::new();
        h.insert(ORIGIN, HeaderValue::from_static("https://music.apple.com"));
        h.insert(
            USER_AGENT,
            HeaderValue::from_static("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Safari/537.36 Chrome/120.0.0.0 NeteaseMusicDesktop/3.0.0"),
        );
        h.insert("Default-User-Language", HeaderValue::from_static("zh-CN"));
        if !token.is_empty() {
            if let Ok(val) = HeaderValue::from_str(&format!("Bearer {}", token)) {
                h.insert(AUTHORIZATION, val);
            }
        }
        h
    }

    async fn safe_get(&self, path: &str, params: &[(&str, String)]) -> Option<reqwest::Response> {
        let max_retries = self.active_workers.len().max(1);
        let headers = self.build_headers().await;

        for attempt in 0..max_retries {
            let url_base = self.get_worker_url().await;
            let full_url = format!("{}{}", url_base, path);
            info!("[GET] URL: {}", full_url);

            let client = if is_workers_dev_url(&full_url) {
                &self.worker_client
            } else {
                &self.http_client
            };

            match client
                .get(&full_url)
                .headers(headers.clone())
                .query(params)
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    if matches!(status, 429 | 502 | 503 | 504) {
                        let snippet: String = resp
                            .text()
                            .await
                            .unwrap_or_default()
                            .chars()
                            .take(100)
                            .collect();
                        error!("[GET] 节点异常 HTTP {}: {}", status, snippet);
                        if self.active_workers.len() > 1 {
                            self.rotate_worker().await;
                            continue;
                        }
                        return None;
                    }
                    return Some(resp);
                }
                Err(e) => {
                    error!("[GET] 请求失败 (Attempt {}): {}", attempt + 1, e);
                    if self.active_workers.len() > 1 {
                        self.rotate_worker().await;
                        continue;
                    }
                }
            }
        }

        let full_url = format!("{}{}", self.base_url, path);
        warn!("[GET] 代理节点全挂，尝试直连: {}", full_url);
        match self
            .http_client
            .get(&full_url)
            .headers(headers)
            .query(params)
            .send()
            .await
        {
            Ok(resp) => Some(resp),
            Err(e) => {
                error!("[GET] 直连彻底失败: {}", e);
                None
            }
        }
    }

    async fn search(&self, keyword: &str, limit: usize, sf: Option<&str>, types: &str) -> SearchResult {
        let cleaned_kw = clean_tq(keyword);
        let lang_param = lang_param_for(sf);
        let lim = limit.min(25).to_string();
        let params = [
            ("term", cleaned_kw),
            ("limit", lim),
            ("types", types.to_string()),
            ("l", lang_param.to_string()),
        ];

        let path = format!("/catalog/{}/search", self.storefront);
        if let Some(resp) = self.safe_get(&path, & params).await {
            if resp.status().is_success() {
                if let Ok(json_val) = resp.json::<Value>().await {
                    let results = json_val.get("results").cloned().unwrap_or(Value::Null);
                    let songs = results
                        .pointer("/songs/data")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let artists = results
                        .pointer("/artists/data")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let albums = results
                        .pointer("/albums/data")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    info!(
                        "[Search] Found {} songs, {} artists, {} albums.",
                        songs.len(),
                        artists.len(),
                        albums.len()
                    );
                    return SearchResult {
                        songs,
                        artists,
                        albums,
                    };
                }
            }
        }
        SearchResult {
            songs: Vec::new(),
            artists: Vec::new(),
            albums: Vec::new(),
        }
    }

    async fn get_album_detail(&self, album_id: &str, sf: &str) -> Value {
        let path = format!("/catalog/{}/albums/{}", sf, album_id);
        let params = [("include", "tracks".to_string())];
        if let Some(resp) = self.safe_get(&path, & params).await {
            if resp.status().is_success() {
                if let Ok(json_val) = resp.json::<Value>().await {
                    if let Some(first) = json_val.pointer("/data/0") {
                        return first.clone();
                    }
                }
            }
        }
        Value::Null
    }

    fn parse_ttml_to_lrc(&self, ttml: &str, client_storefront: Option<&str>, offset_sec: f64) -> String {
        let mut lines: Vec<String> = Vec::new();
        let sf_lang = client_storefront
            .unwrap_or(&self.storefront)
            .to_lowercase();

        let mut trans_scope = String::new();
        let mut any_scope = String::new();
        let mut is_replacement = false;
        let mut any_is_replacement = false;

        for caps in re_div_trans().captures_iter(ttml) {
            let block_xml = caps.get(0).map(|m| m.as_str()).unwrap_or("");
            let block_content = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            let lang_match = re_lang_attr()
                .captures(block_xml)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_lowercase());
            match lang_match {
                None => {
                    if any_scope.is_empty() {
                        any_scope = block_content.to_string();
                    }
                }
                Some(lang_val) => {
                    if matches_translation_lang(&sf_lang, &lang_val) {
                        trans_scope = block_content.to_string();
                        break;
                    }
                }
            }
        }

        if trans_scope.is_empty() {
            if let Some(old_caps) = re_translations_block().captures(ttml) {
                let inner_translations = old_caps.get(1).map(|m| m.as_str()).unwrap_or("");
                for caps in re_translation_node().captures_iter(inner_translations) {
                    let node_xml = caps.get(0).map(|m| m.as_str()).unwrap_or("");
                    let node_content = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                    let open_tag = node_xml.split('>').next().unwrap_or("").to_ascii_lowercase();
                    let node_is_repl = open_tag.contains(r#"type="replacement""#)
                        || open_tag.contains("type='replacement'");
                    let lang_match = re_lang_attr()
                        .captures(node_xml)
                        .and_then(|c| c.get(1))
                        .map(|m| m.as_str().to_lowercase());
                    match lang_match {
                        None => {
                            if any_scope.is_empty() {
                                any_scope = node_content.to_string();
                                any_is_replacement = node_is_repl;
                            }
                        }
                        Some(lang_val) => {
                            if matches_translation_lang(&sf_lang, &lang_val) {
                                trans_scope = node_content.to_string();
                                is_replacement = node_is_repl;
                                break;
                            }
                        }
                    }
                }
            }
        }

        if trans_scope.is_empty() {
            trans_scope = any_scope;
            is_replacement = any_is_replacement;
        }

        let main_ttml_step1 = re_div_trans().replace_all(ttml, "");
        let main_ttml = re_translations_block().replace_all(&main_ttml_step1, "");

        let p_items: Vec<(&str, &str, Option<f64>)> = re_p_tag()
            .captures_iter(&main_ttml)
            .map(|caps| {
                let attrs = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                let content = caps.get(2).map(|m| m.as_str()).unwrap_or("");
                let begin_sec = re_begin_attr()
                    .captures(attrs)
                    .and_then(|c| c.get(1))
                    .and_then(|m| parse_time_seconds(m.as_str()))
                    .map(|s| (s + offset_sec).max(0.0));
                (attrs, content, begin_sec)
            })
            .collect();

        for (p_idx, &(attrs, raw_content, begin_sec)) in p_items.iter().enumerate() {
            let mut content = raw_content.to_string();

            let timestamp = re_begin_attr()
                .captures(attrs)
                .and_then(|c| c.get(1))
                .map(|m| convert_time_line(m.as_str(), offset_sec))
                .unwrap_or_default();

            let next_line_start = begin_sec.and_then(|cur_b| {
                p_items[p_idx + 1..]
                    .iter()
                    .find(|&&(_, nc, nb)| {
                        nb.map(|t| t > cur_b + 0.02).unwrap_or(false)
                            && !re_html_tags().replace_all(nc, "").trim().is_empty()
                    })
                    .and_then(|&(_, _, nb)| nb)
            });

            let (cleaned_content, inline_trans_list, _) = split_role_spans(&content, "x-translation");
            content = cleaned_content;
            let mut trans_raw_xml = inline_trans_list.join(" ");

            let (original_text, orig_tokens) =
                extract_ttml_line(&content, true, offset_sec, next_line_start);

            if trans_raw_xml.trim().is_empty() && !trans_scope.is_empty() {
                if let Some(key_caps) = re_itunes_key().captures(attrs) {
                    if let Some(key_m) = key_caps.get(1) {
                        let needle_a = format!(r#"itunes:key="{}""#, key_m.as_str());
                        let needle_b = format!(r#"for="{}""#, key_m.as_str());
                        let pos = trans_scope.find(&needle_a).or_else(|| trans_scope.find(&needle_b));
                        if let Some(idx) = pos {
                            if let Some(gt_rel) = trans_scope[idx..].find('>') {
                                let content_start = idx + gt_rel + 1;
                                let rest = &trans_scope[content_start..];
                                let end_rel = match (rest.find("</p>"), rest.find("</text>")) {
                                    (Some(a), Some(b)) => Some(a.min(b)),
                                    (a, b) => a.or(b),
                                };
                                if let Some(e_idx) = end_rel {
                                    trans_raw_xml = rest[..e_idx].to_string();
                                }
                            }
                        }
                    }
                }
            }

            let trans_text = if !trans_raw_xml.trim().is_empty() {
                let (t_text, t_toks) =
                    extract_ttml_line(&trans_raw_xml, true, offset_sec, next_line_start);
                if !t_toks.is_empty() || orig_tokens.is_empty() {
                    t_text
                } else {
                    align_translation_xml_to_ttml(&trans_raw_xml, &orig_tokens)
                }
            } else {
                String::new()
            };

            if is_replacement && !trans_text.is_empty() {
                lines.push(format!("{}{}", timestamp, trans_text));
            } else {
                if !original_text.is_empty() {
                    lines.push(format!("{}{}", timestamp, original_text));
                }
                if !trans_text.is_empty() {
                    lines.push(format!("{}{}", timestamp, trans_text));
                }
            }
        }

        lines.join("\n")
    }

    async fn get_lyrics(&self, song_id: &str, client_storefront: Option<&str>, is_atmos: bool) -> String {
        let cache_key = match client_storefront {
            Some(sf) => format!("{}_{}_{}", song_id, sf, is_atmos),
            None => format!("{}_{}", song_id, is_atmos),
        };

        if let Ok(mut cache) = self.lyric_cache.lock() {
            let hit = cache.get(&cache_key).map(|entry| {
                let expired = entry
                    .expires_at
                    .map(|exp| Instant::now() >= exp)
                    .unwrap_or(false);
                (expired, entry.value.clone())
            });
            if let Some((expired, val)) = hit {
                if !expired {
                    info!("[Lyrics] Found ID {} in memory cache.", song_id);
                    return val;
                }
                cache.pop(&cache_key);
            }
        }

        {
            let mut last_time = self.lyric_lock.lock().await;
            if let Some(prev) = *last_time {
                let elapsed = prev.elapsed();
                if elapsed < Duration::from_secs(2) {
                    tokio::time::sleep(Duration::from_secs(2) - elapsed).await;
                }
            }
            *last_time = Some(Instant::now());
        }

        let mut req_headers = self.build_headers().await;
        let media_token = self.config.media_user_token.trim();
        if !media_token.is_empty() && media_token != PLACEHOLDER_MEDIA_TOKEN {
            if let Ok(v) = HeaderValue::from_str(media_token) {
                req_headers.insert("Music-User-Token", v);
            }
            if let Ok(v) = HeaderValue::from_str(&format!("media-user-token={}", media_token)) {
                req_headers.insert(COOKIE, v);
            }
        }

        let lang_param = lang_param_for(client_storefront);
        let mut got_response = false;

        for ltype in ["syllable-lyrics", "lyrics"] {
            let url = format!(
                "https://amp-api.music.apple.com/v1/catalog/{}/songs/{}/{}",
                self.storefront, song_id, ltype
            );
            let params = [
                ("l", lang_param.to_string()),
                ("extend", "ttmlLocalizations".to_string()),
            ];
            if let Ok(resp) = self
                .web_client
                .get(&url)
                .headers(req_headers.clone())
                .query(& params)
                .send()
                .await
            {
                let status = resp.status();
                if status.is_success() || status.as_u16() == 404 {
                    got_response = true;
                }
                if status.is_success() {
                    if let Ok(json_val) = resp.json::<Value>().await {
                        if let Some(first) = json_val.pointer("/data/0/attributes") {
                            let ttml_val = first
                                .get("ttmlLocalizations")
                                .filter(|v| !v.is_null())
                                .or_else(|| first.get("ttml"));
                            let ttml_str = match ttml_val {
                                Some(Value::String(s)) => s.clone(),
                                Some(Value::Object(map)) => {
                                    let picked = client_storefront
                                        .and_then(|sf| map.get(sf))
                                        .or_else(|| map.get(&self.storefront))
                                        .or_else(|| map.get("cn"))
                                        .or_else(|| map.get("en"))
                                        .or_else(|| map.values().next());
                                    picked
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string()
                                }
                                _ => String::new(),
                            };

                            if !ttml_str.is_empty() {
                                let offset_sec = if is_atmos { extract_spatial_lyric_offset(&ttml_str) } else { 0.0 };
                                let final_lrc = self.parse_ttml_to_lrc(&ttml_str, client_storefront, offset_sec);
                                if has_valid_lyrics(&final_lrc) {
                                    if let Ok(mut cache) = self.lyric_cache.lock() {
                                        cache.put(
                                            cache_key,
                                            CachedLyric {
                                                value: final_lrc.clone(),
                                                expires_at: None,
                                            },
                                        );
                                    }
                                    return final_lrc;
                                }
                            }
                        }
                    }
                }
            }
        }

        if got_response {
            if let Ok(mut cache) = self.lyric_cache.lock() {
                cache.put(
                    cache_key,
                    CachedLyric {
                        value: String::new(),
                        expires_at: Some(Instant::now() + Duration::from_secs(NEGATIVE_CACHE_TTL_SECS)),
                    },
                );
            }
        }

        String::new()
    }

    async fn find_best_album(
        &self,
        album: &str,
        artist: &str,
        song_count: i64,
        duration: i64,
        sf: &str,
    ) -> Option<Value> {
        let query = format!("{} {}", album, artist).trim().to_string();
        let res = self.search(&query, 10, Some(sf), "albums").await;
        if res.albums.is_empty() {
            return None;
        }

        let target_album_lower = album.trim().to_lowercase();
        let mut scored_cands: Vec<(f64, Value)> = Vec::with_capacity(res.albums.len());

        for cand in res.albums {
            let cand_name = cand
                .pointer("/attributes/name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_lowercase();
            let mut score = sequence_matcher_ratio(&target_album_lower, &cand_name);
            if target_album_lower == cand_name {
                score += 1.0;
            } else if target_album_lower.contains(&cand_name) || cand_name.contains(&target_album_lower) {
                score += 0.5;
            }

            let cand_track_count = cand
                .pointer("/attributes/trackCount")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            if song_count > 0 {
                if cand_track_count == song_count {
                    score += 1.0;
                } else {
                    score -= 0.5;
                }
            }

            scored_cands.push((score, cand));
        }

        scored_cands.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

        if duration > 0 {
            for (_, cand) in scored_cands.iter().take(3) {
                if let Some(id) = cand.get("id").and_then(|v| v.as_str()) {
                    let detail = self.get_album_detail(id, sf).await;
                    let total_ms: i64 = detail
                        .pointer("/relationships/tracks/data")
                        .and_then(|v| v.as_array())
                        .map(|tracks| {
                            tracks
                                .iter()
                                .filter_map(|t| t.pointer("/attributes/durationInMillis").and_then(|v| v.as_i64()))
                                .sum()
                        })
                        .unwrap_or(0);
                    let total_sec = total_ms / 1000;
                    if (total_sec - duration).abs() <= 5 {
                        return Some(cand.clone());
                    }
                }
            }
        }

        scored_cands.into_iter().next().map(|(_, c)| c)
    }

    async fn find_track_isrc(
        &self,
        title: &str,
        artist: &str,
        album: &str,
        duration: Option<f64>,
        sf: &str,
    ) -> Option<String> {
        let target_title = {
            let t = clean_text(title);
            if t.is_empty() { title.trim().to_lowercase() } else { t }
        };
        let target_artist = clean_text(artist);
        let target_album = clean_text(album);
        let target_artist_words = split_artist_tokens(&target_artist);

        let match_artist = |cand_artist_raw: &str| -> (bool, f64) {
            if target_artist.is_empty() {
                return (true, 0.0);
            }
            let cand_artist = clean_text(cand_artist_raw);
            if cand_artist.is_empty() {
                return (false, 0.0);
            }
            let ratio = sequence_matcher_ratio(&target_artist, &cand_artist);
            let mut score = ratio;
            let mut matched = ratio >= 0.45;
            if target_artist == cand_artist {
                score += 0.8;
                matched = true;
            } else if target_artist.contains(&cand_artist) || cand_artist.contains(&target_artist) {
                score += 0.5;
                matched = true;
            } else if !target_artist_words.is_empty()
                && target_artist_words.iter().any(|w| cand_artist.contains(w))
            {
                score += 0.3;
                matched = true;
            }
            (matched, score)
        };

        let check_duration = |item: &Value| -> Option<f64> {
            match duration {
                Some(target_sec) if target_sec > 0.0 => {
                    let dur_ms = item
                        .pointer("/attributes/durationInMillis")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                    if dur_ms <= 0 {
                        return None;
                    }
                    let diff = ((dur_ms as f64 / 1000.0) - target_sec).abs();
                    if diff <= 2.0 {
                        Some(diff)
                    } else {
                        None
                    }
                }
                _ => Some(0.0),
            }
        };

        if !target_album.is_empty() {
            let album_query = format!("{} {}", album, artist).trim().to_string();
            let album_res = self.search(&album_query, 10, Some(sf), "albums").await;
            if !album_res.albums.is_empty() {
                let mut scored_albums: Vec<(f64, Value)> = Vec::new();
                for cand in album_res.albums {
                    let cand_album = clean_text(
                        cand.pointer("/attributes/name")
                            .and_then(|v| v.as_str())
                            .unwrap_or(""),
                    );
                    let album_ratio = sequence_matcher_ratio(&target_album, &cand_album);
                    let album_contains = !cand_album.is_empty()
                        && (target_album.contains(&cand_album) || cand_album.contains(&target_album));
                    if album_ratio < 0.45 && !album_contains {
                        continue;
                    }
                    let mut score = album_ratio;
                    if target_album == cand_album {
                        score += 1.0;
                    } else if album_contains {
                        score += 0.5;
                    }
                    let cand_artist_raw = cand
                        .pointer("/attributes/artistName")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let (art_ok, art_score) = match_artist(cand_artist_raw);
                    if art_ok {
                        score += art_score;
                    } else {
                        score -= 0.5;
                    }
                    scored_albums.push((score, cand));
                }

                scored_albums.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

                let mut best_album_track: Option<(f64, String)> = None;
                for (alb_score, cand_alb) in scored_albums.iter().take(3) {
                    if let Some(alb_id) = cand_alb.get("id").and_then(|v| v.as_str()) {
                        let mut detail = self.get_album_detail(alb_id, sf).await;
                        if detail.is_null() && sf != self.storefront {
                            detail = self.get_album_detail(alb_id, &self.storefront).await;
                        }
                        if let Some(tracks) = detail
                            .pointer("/relationships/tracks/data")
                            .and_then(|v| v.as_array())
                        {
                            for track in tracks {
                                let isrc = track
                                    .pointer("/attributes/isrc")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .trim();
                                if isrc.is_empty() {
                                    continue;
                                }
                                let dur_diff = match check_duration(track) {
                                    Some(d) => d,
                                    None => continue,
                                };
                                let t_name_raw = track
                                    .pointer("/attributes/name")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                let t_name = {
                                    let t = clean_text(t_name_raw);
                                    if t.is_empty() { t_name_raw.trim().to_lowercase() } else { t }
                                };
                                let mut t_score = sequence_matcher_ratio(&target_title, &t_name);
                                if target_title == t_name {
                                    t_score += 0.5;
                                } else if !t_name.is_empty()
                                    && (target_title.contains(&t_name) || t_name.contains(&target_title))
                                {
                                    t_score += 0.2;
                                }
                                if t_score < 0.55 {
                                    continue;
                                }
                                let dur_bonus = if duration.map(|d| d > 0.0).unwrap_or(false) {
                                    (2.0 - dur_diff) * 0.05
                                } else {
                                    0.0
                                };
                                let total = t_score + alb_score * 0.35 + dur_bonus;
                                if best_album_track
                                    .as_ref()
                                    .map(|(bs, _)| total > *bs)
                                    .unwrap_or(true)
                                {
                                    best_album_track = Some((total, isrc.to_string()));
                                }
                            }
                        }
                    }
                }

                if let Some((_, isrc)) = best_album_track {
                    return Some(isrc);
                }
            }
        }

        let mut song_queries = Vec::new();
        let full_query = format!("{} {} {}", title, artist, album).trim().to_string();
        if !full_query.is_empty() {
            song_queries.push(full_query);
        }
        if !target_album.is_empty() {
            let short_query = format!("{} {}", title, artist).trim().to_string();
            if !short_query.is_empty() && !song_queries.contains(&short_query) {
                song_queries.push(short_query);
            }
        }

        for query in song_queries {
            let search_res = self.search(&query, 25, Some(sf), "songs").await;
            if search_res.songs.is_empty() {
                continue;
            }
            let mut best_song: Option<(f64, String)> = None;
            for s in search_res.songs {
                let isrc = s
                    .pointer("/attributes/isrc")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if isrc.is_empty() {
                    continue;
                }
                let dur_diff = match check_duration(&s) {
                    Some(d) => d,
                    None => continue,
                };
                let s_name_raw = s
                    .pointer("/attributes/name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let s_name = {
                    let t = clean_text(s_name_raw);
                    if t.is_empty() { s_name_raw.trim().to_lowercase() } else { t }
                };
                let mut t_score = sequence_matcher_ratio(&target_title, &s_name);
                if target_title == s_name {
                    t_score += 0.5;
                } else if !s_name.is_empty()
                    && (target_title.contains(&s_name) || s_name.contains(&target_title))
                {
                    t_score += 0.2;
                }
                if t_score < 0.55 {
                    continue;
                }

                let s_artist_raw = s
                    .pointer("/attributes/artistName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let (art_ok, art_score) = match_artist(s_artist_raw);

                let s_album = clean_text(
                    s.pointer("/attributes/albumName")
                        .and_then(|v| v.as_str())
                        .unwrap_or(""),
                );
                let mut alb_score = 0.0;
                let mut alb_ok = target_album.is_empty();
                if !target_album.is_empty() && !s_album.is_empty() {
                    let alb_ratio = sequence_matcher_ratio(&target_album, &s_album);
                    alb_score = alb_ratio;
                    if target_album == s_album {
                        alb_score += 0.5;
                        alb_ok = true;
                    } else if target_album.contains(&s_album) || s_album.contains(&target_album) {
                        alb_score += 0.2;
                        alb_ok = true;
                    } else if alb_ratio >= 0.45 {
                        alb_ok = true;
                    }
                }

                if target_album.is_empty() && !target_artist.is_empty() && !art_ok {
                    continue;
                }
                if !target_album.is_empty() && !alb_ok && !art_ok {
                    continue;
                }

                let dur_bonus = if duration.map(|d| d > 0.0).unwrap_or(false) {
                    (2.0 - dur_diff) * 0.05
                } else {
                    0.0
                };
                let total = t_score + alb_score + art_score + dur_bonus;
                if best_song.as_ref().map(|(bs, _)| total > *bs).unwrap_or(true) {
                    best_song = Some((total, isrc.to_string()));
                }
            }
            if let Some((_, isrc)) = best_song {
                return Some(isrc);
            }
        }

        None
    }
}

async fn get_artist_image_api(
    State(api): State<Arc<AppleMusicAPI>>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
) -> AxumResponse {
    let params = parse_query_params(raw_query.as_deref());
    let mut artist = clean_tq(params.get("artist").map(|s| s.as_str()).unwrap_or(""));
    let mut album = clean_tq(params.get("album").map(|s| s.as_str()).unwrap_or(""));

    if is_invalid_str(&artist) {
        artist.clear();
    }
    if is_invalid_str(&album) {
        album.clear();
    }

    let sf = get_storefront_from_req(& params, &headers, &api.storefront);

    if artist.is_empty() && !album.is_empty() {
        let res = api.search(&album, 1, Some(&sf), "albums").await;
        if let Some(first) = res.albums.first() {
            if let Some(name) = first.pointer("/attributes/artistName").and_then(|v| v.as_str()) {
                artist = name.to_string();
            }
        }
    }

    if artist.is_empty() || is_invalid_str(&artist) {
        return StatusCode::NOT_FOUND.into_response();
    }

    let res = api.search(&artist, 1, Some(&sf), "artists").await;
    if let Some(first) = res.artists.first() {
        if let Some(url) = first.pointer("/attributes/artwork/url").and_then(|v| v.as_str()) {
            if !url.is_empty() {
                let final_url = url
                    .replace("{w}", "600")
                    .replace("{h}", "600")
                    .replace("{f}", "jpg");
                return Redirect::temporary(&final_url).into_response();
            }
        }
    }

    info!("[ArtistImage] Apple Music artwork not found, falling back to Netease: {}", artist);
    let netease_img = api.netease.search_and_get_artist_image(&artist).await;
    if !netease_img.is_empty() {
        return Redirect::temporary(&netease_img).into_response();
    }

    StatusCode::NOT_FOUND.into_response()
}

async fn get_artist_info_api(
    State(api): State<Arc<AppleMusicAPI>>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
) -> AxumResponse {
    let params = parse_query_params(raw_query.as_deref());
    let mut artist = clean_tq(params.get("artist").map(|s| s.as_str()).unwrap_or(""));
    let mut album = clean_tq(params.get("album").map(|s| s.as_str()).unwrap_or(""));

    if is_invalid_str(&artist) {
        artist.clear();
    }
    if is_invalid_str(&album) {
        album.clear();
    }

    let sf = get_storefront_from_req(& params, &headers, &api.storefront);

    if artist.is_empty() && !album.is_empty() {
        let res = api.search(&album, 1, Some(&sf), "albums").await;
        if let Some(first) = res.albums.first() {
            if let Some(name) = first.pointer("/attributes/artistName").and_then(|v| v.as_str()) {
                artist = name.to_string();
            }
        }
    }

    if artist.is_empty() || is_invalid_str(&artist) {
        return text_response("Missing artist");
    }

    let res = api.search(&artist, 1, Some(&sf), "artists").await;
    let mut apple_short = String::new();

    if let Some(art_id) = res.artists.first().and_then(|a| a.get("id")).and_then(|v| v.as_str()) {
        let api_path = format!("/catalog/{}/artists/{}", sf, art_id);
        if let Some(resp) = api
            .safe_get(&api_path, &[("extend", "editorialNotes".to_string())])
            .await
        {
            if resp.status().is_success() {
                if let Ok(json_val) = resp.json::<Value>().await {
                    if let Some(attr) = json_val.pointer("/data/0/attributes") {
                        let std_desc = attr
                            .pointer("/editorialNotes/standard")
                            .and_then(|v| v.as_str())
                            .or_else(|| attr.get("description").and_then(|v| v.as_str()));
                        if let Some(d) = std_desc {
                            let cleaned = re_html_tags().replace_all(d, "").trim().to_string();
                            if !cleaned.is_empty() && !is_generic_apple_desc(&cleaned) {
                                return text_response(cleaned);
                            }
                        }
                        if let Some(sd) = attr.pointer("/editorialNotes/short").and_then(|v| v.as_str()) {
                            apple_short = re_html_tags().replace_all(sd, "").trim().to_string();
                        }
                    }
                }
            }
        }

        let web_url = format!("https://music.apple.com/{}/artist/{}", sf, art_id);
        if let Ok(resp) = api
            .web_client
            .get(&web_url)
            .header(USER_AGENT, "Mozilla/5.0")
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(text) = resp.text().await {
                    if let Some(caps) = re_web_desc().captures(&text) {
                        if let Some(m) = caps.get(1) {
                            let json_str = format!("\"{}\"", m.as_str());
                            if let Ok(clean_desc) = serde_json::from_str::<String>(&json_str) {
                                let decoded = html_escape::decode_html_entities(&clean_desc);
                                let cleaned = re_html_tags().replace_all(&decoded, "").trim().to_string();
                                if !cleaned.is_empty()
                                    && !is_generic_apple_desc(&cleaned)
                                    && (apple_short.is_empty() || cleaned != apple_short)
                                {
                                    return text_response(cleaned);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    info!("[ArtistInfo] Apple Music bio not found, falling back to Netease: {}", artist);
    let netease_desc = api.netease.search_and_get_artist_desc(&artist).await;
    if !netease_desc.is_empty() {
        return text_response(netease_desc);
    }

    text_response("暂无简介")
}

async fn get_album_cover_api(
    State(api): State<Arc<AppleMusicAPI>>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
) -> AxumResponse {
    let params = parse_query_params(raw_query.as_deref());
    let album = clean_tq(params.get("album").map(|s| s.as_str()).unwrap_or(""));
    let mut artist = clean_tq(params.get("artist").map(|s| s.as_str()).unwrap_or(""));

    if is_invalid_str(&album) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if is_invalid_str(&artist) {
        artist.clear();
    }

    let sf = get_storefront_from_req(& params, &headers, &api.storefront);
    let song_count: i64 = params
        .get("songCount")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let duration: i64 = params
        .get("duration")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    if let Some(best_album) = api.find_best_album(&album, &artist, song_count, duration, &sf).await {
        if let Some(url) = best_album.pointer("/attributes/artwork/url").and_then(|v| v.as_str()) {
            if !url.is_empty() {
                let final_url = url
                    .replace("{w}", "600")
                    .replace("{h}", "600")
                    .replace("{f}", "jpg");
                return Redirect::temporary(&final_url).into_response();
            }
        }
    }

    info!("[AlbumCover] Apple Music cover not found, falling back to Netease: {} - {}", artist, album);
    let netease_cover = api.netease.search_and_get_album_cover(&album, &artist).await;
    if !netease_cover.is_empty() {
        return Redirect::temporary(&netease_cover).into_response();
    }

    StatusCode::NOT_FOUND.into_response()
}

async fn get_album_info_api(
    State(api): State<Arc<AppleMusicAPI>>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
) -> AxumResponse {
    let params = parse_query_params(raw_query.as_deref());
    let album = clean_tq(params.get("album").map(|s| s.as_str()).unwrap_or(""));
    let mut artist = clean_tq(params.get("artist").map(|s| s.as_str()).unwrap_or(""));

    if is_invalid_str(&album) {
        return text_response("Missing album");
    }
    if is_invalid_str(&artist) {
        artist.clear();
    }

    let sf = get_storefront_from_req(& params, &headers, &api.storefront);
    let song_count: i64 = params
        .get("songCount")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let duration: i64 = params
        .get("duration")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let mut apple_short = String::new();

    if let Some(best_album) = api.find_best_album(&album, &artist, song_count, duration, &sf).await {
        if let Some(album_id) = best_album.get("id").and_then(|v| v.as_str()) {
            let api_path = format!("/catalog/{}/albums/{}", api.storefront, album_id);
            if let Some(resp) = api
                .safe_get(&api_path, &[("extend", "editorialNotes".to_string())])
                .await
            {
                if resp.status().is_success() {
                    if let Ok(json_val) = resp.json::<Value>().await {
                        if let Some(notes) = json_val.pointer("/data/0/attributes/editorialNotes") {
                            if let Some(d) = notes.get("standard").and_then(|v| v.as_str()) {
                                let cleaned = re_html_tags().replace_all(d, "").trim().to_string();
                                if !cleaned.is_empty() && !is_generic_apple_desc(&cleaned) {
                                    return text_response(cleaned);
                                }
                            }
                            if let Some(sd) = notes.get("short").and_then(|v| v.as_str()) {
                                apple_short = re_html_tags().replace_all(sd, "").trim().to_string();
                            }
                        }
                    }
                }
            }

            let web_url = format!("https://music.apple.com/{}/album/{}", sf, album_id);
            if let Ok(resp) = api
                .web_client
                .get(&web_url)
                .header(USER_AGENT, "Mozilla/5.0")
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(text) = resp.text().await {
                        if let Some(caps) = re_web_desc().captures(&text) {
                            if let Some(m) = caps.get(1) {
                                let json_str = format!("\"{}\"", m.as_str());
                                if let Ok(clean_desc) = serde_json::from_str::<String>(&json_str) {
                                    let decoded = html_escape::decode_html_entities(&clean_desc);
                                    let cleaned = re_html_tags().replace_all(&decoded, "").trim().to_string();
                                    if !cleaned.is_empty()
                                        && !is_generic_apple_desc(&cleaned)
                                        && (apple_short.is_empty() || cleaned != apple_short)
                                    {
                                        return text_response(cleaned);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    info!("[AlbumInfo] Apple Music description not found, falling back to Netease: {} - {}", artist, album);
    let netease_desc = api.netease.search_and_get_album_desc(&album, &artist).await;
    if !netease_desc.is_empty() {
        return text_response(netease_desc);
    }

    text_response("暂无简介")
}

async fn get_isrc_api(
    State(api): State<Arc<AppleMusicAPI>>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
) -> AxumResponse {
    let raw_qs = raw_query.as_deref().unwrap_or("");
    let params = parse_query_params(Some(raw_qs));

    let mut artist = params.get("artist").map(|s| s.trim().to_string()).unwrap_or_default();
    let mut album = params.get("album").map(|s| s.trim().to_string()).unwrap_or_default();
    let mut title = params.get("title").map(|s| s.trim().to_string()).unwrap_or_default();
    let mut duration_raw = params.get("duration").map(|s| s.trim().to_string()).unwrap_or_default();

    if title.is_empty() {
        title = extract_raw_param(raw_qs, "title");
    }
    if artist.is_empty() {
        artist = extract_raw_param(raw_qs, "artist");
    }
    if album.is_empty() {
        album = extract_raw_param(raw_qs, "album");
    }
    if duration_raw.is_empty() {
        duration_raw = extract_raw_param(raw_qs, "duration");
    }

    artist = clean_tq(&artist);
    album = clean_tq(&album);
    title = clean_tq(&title);

    if is_invalid_str(&title) {
        return text_response("");
    }
    if is_invalid_str(&artist) {
        artist.clear();
    }
    if is_invalid_str(&album) {
        album.clear();
    }

    let duration = parse_time_seconds(&duration_raw).filter(|&d| d > 0.0);
    let sf = get_storefront_from_req(& params, &headers, &api.storefront);

    info!(
        "[ISRC] Query Start: Title='{}', Artist='{}', Album='{}', Duration={:?}, Storefront='{}'",
        title, artist, album, duration, sf
    );

    if let Some(isrc) = api.find_track_isrc(&title, &artist, &album, duration, &sf).await {
        info!("[ISRC] Matched ISRC '{}' for '{}' - '{}'", isrc, artist, title);
        return text_response(isrc);
    }

    warn!("[ISRC] No matching ISRC found for '{}' - '{}'", artist, title);
    text_response("")
}

async fn custom_lrc_api(
    State(api): State<Arc<AppleMusicAPI>>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
) -> AxumResponse {
    let empty_lrc = "";
    let raw_qs = raw_query.as_deref().unwrap_or("");
    let params = parse_query_params(Some(raw_qs));

    let mut title = params.get("title").map(|s| s.trim().to_string()).unwrap_or_default();
    let mut artist = params.get("artist").map(|s| s.trim().to_string()).unwrap_or_default();
    let mut album = params.get("album").map(|s| s.trim().to_string()).unwrap_or_default();
    let mut code = params.get("code").map(|s| s.trim().to_string()).unwrap_or_default();

    if title.is_empty() || artist.is_empty() {
        if title.is_empty() {
            title = extract_raw_param(raw_qs, "title");
        }
        if artist.is_empty() {
            artist = extract_raw_param(raw_qs, "artist");
        }
        if album.is_empty() {
            album = extract_raw_param(raw_qs, "album");
        }
    }
    if code.is_empty() {
        code = extract_raw_param(raw_qs, "code");
    }
    let is_atmos = code.eq_ignore_ascii_case("atmos");

    title = clean_tq(&title);
    artist = clean_tq(&artist);
    album = clean_tq(&album);

    if is_invalid_str(&title) || is_invalid_str(&artist) {
        warn!("[Match] Invalid dirty title/artist '{}' / '{}' intercepted.", title, artist);
        return text_response(empty_lrc);
    }
    if is_invalid_str(&album) {
        album.clear();
    }

    let target_title = clean_text(&title);
    let target_artist = clean_text(&artist);
    let target_album = clean_text(&album);

    let sf = get_storefront_from_req(& params, &headers, &api.storefront);
    info!(
        "[Match] Query Start: Title='{}', Artist='{}', Album='{}', Storefront='{}', Atmos={}",
        target_title, target_artist, target_album, sf, is_atmos
    );

    let mut search_queries = Vec::new();
    let full_query = format!("{} {} {}", title, artist, album).trim().to_string();
    if !full_query.is_empty() {
        search_queries.push(full_query);
    }
    if !target_album.is_empty() {
        let short_query = format!("{} {}", title, artist).trim().to_string();
        if !short_query.is_empty() && !search_queries.contains(&short_query) {
            search_queries.push(short_query);
        }
    }

    let target_artist_words = split_artist_tokens(&target_artist);
    let mut best_id_opt: Option<String> = None;
    let mut best_overall_score = 0.0f64;

    for search_query in search_queries {
        let search_res = api.search(&search_query, 20, Some(&sf), "songs").await;
        let candidates = search_res.songs;

        if candidates.is_empty() {
            warn!("[Match] Search returned 0 candidates for '{}'.", search_query);
            continue;
        }

        let mut filtered: Vec<&Value> = candidates
            .iter()
            .filter(|s| {
                let artist_names = s
                    .pointer("/attributes/artistName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_lowercase();
                !target_artist_words.is_empty()
                    && target_artist_words.iter().any(|w| artist_names.contains(w))
            })
            .collect();

        if filtered.is_empty() {
            info!("[Match] No artists strictly matched, falling back to all candidates.");
            filtered = candidates.iter().collect();
        }

        let mut best_song: Option<&Value> = None;
        let mut best_score = 0.0f64;

        for s in filtered {
            let s_name = clean_text(s.pointer("/attributes/name").and_then(|v| v.as_str()).unwrap_or(""));
            let s_album = clean_text(s.pointer("/attributes/albumName").and_then(|v| v.as_str()).unwrap_or(""));

            let mut score = sequence_matcher_ratio(&target_title, &s_name);
            if target_title == s_name {
                score += 0.5;
            } else if target_title.contains(&s_name) || s_name.contains(&target_title) {
                score += 0.2;
            }

            if !target_album.is_empty() {
                if target_album == s_album {
                    score += 0.5;
                } else if target_album.contains(&s_album) || s_album.contains(&target_album) {
                    score += 0.2;
                }
            }

            if is_atmos {
                let has_atmos = s
                    .pointer("/attributes/audioTraits")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter().any(|t| {
                            t.as_str()
                                .map(|x| x.eq_ignore_ascii_case("atmos") || x.eq_ignore_ascii_case("spatial"))
                                .unwrap_or(false)
                        })
                    })
                    .unwrap_or(false);
                if has_atmos {
                    score += 0.1;
                }
            }

            if score > best_score {
                best_score = score;
                best_song = Some(s);
            }
        }

        if best_score > best_overall_score {
            best_overall_score = best_score;
        }

        if let Some(song) = best_song {
            let matched_title = clean_text(song.pointer("/attributes/name").and_then(|v| v.as_str()).unwrap_or(""));
            let matched_id = song.get("id").and_then(|v| v.as_str()).unwrap_or("");
            info!(
                "[Match] Best match evaluated. Score: {} | Matched Title: '{}' | Apple ID: {}",
                best_score, matched_title, matched_id
            );
            if best_score >= 0.55 && !matched_id.is_empty() {
                best_id_opt = Some(matched_id.to_string());
                break;
            }
        }
    }

    let mut raw_lrc_text = String::new();
    if let Some(best_id) = best_id_opt {
        raw_lrc_text = api.get_lyrics(&best_id, Some(&sf), is_atmos).await;
        if raw_lrc_text.is_empty() {
            warn!("[Match] Apple API returned empty lyrics for ID {}", best_id);
        }
    } else {
        warn!("[Match] Dropped due to low score. Best score: {}", best_overall_score);
    }

    if raw_lrc_text.is_empty() {
        info!("[Match] Falling back to Netease lyrics for '{}' - '{}'", artist, title);
        raw_lrc_text = api.netease.search_and_get_lyrics(&title, &artist).await;
        if !raw_lrc_text.is_empty() && !has_valid_lyrics(&raw_lrc_text) {
            info!("[Match] Filtered placeholder-only or insufficient Netease lyrics for '{}' - '{}'", artist, title);
            raw_lrc_text.clear();
        }
    }

    if raw_lrc_text.is_empty() {
        warn!("[Match] Both Apple and Netease returned empty lyrics.");
        return text_response(empty_lrc);
    }

    let final_lrc_text = process_apple_lyrics(&raw_lrc_text, "\n");
    info!("[Match] Processed lyrics successfully and returning 200.");
    text_response(final_lrc_text)
}

async fn get_comment_api(
    State(api): State<Arc<AppleMusicAPI>>,
    RawQuery(raw_query): RawQuery,
    body: axum::body::Bytes,
) -> Json<Value> {
    let raw_qs = raw_query.as_deref().unwrap_or("");
    let params = parse_query_params(Some(raw_qs));
    let json_body: Option<Value> = if !body.is_empty() {
        serde_json::from_slice(&body).ok()
    } else {
        None
    };

    let get_str_param = |keys: &[&str]| -> String {
        if let Some(obj) = json_body.as_ref().and_then(|v| v.as_object()) {
            for &k in keys {
                if let Some(s) = obj.get(k).and_then(|v| v.as_str()) {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        return trimmed.to_string();
                    }
                }
            }
        }
        for &k in keys {
            if let Some(s) = params.get(k) {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
        for &k in keys {
            let extracted = extract_raw_param(raw_qs, k);
            let trimmed = extracted.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        String::new()
    };

    let title = clean_tq(&get_str_param(&["title", "song_name"]));
    let mut artist = clean_tq(&get_str_param(&["artist", "singer_name"]));

    let start: usize = json_body
        .as_ref()
        .and_then(|v| v.get("start").or_else(|| v.get("offset")))
        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .map(|n| n as usize)
        .or_else(|| {
            params
                .get("start")
                .or_else(|| params.get("offset"))
                .and_then(|s| s.parse().ok())
        })
        .unwrap_or(0);

    if is_invalid_str(&title) {
        return Json(json!({
            "code": 200,
            "msg": "获取成功",
            "body": []
        }));
    }
    if is_invalid_str(&artist) {
        artist.clear();
    }

    let comments = api.netease.get_comments(&title, &artist, start).await;
    Json(comments)
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let api = Arc::new(AppleMusicAPI::new().await);
    let raw_port = api.config.port.trim();
    let bind_addr = if raw_port.is_empty() || raw_port == "0" {
        DEFAULT_BIND_ADDR.to_string()
    } else if raw_port.contains(':') {
        raw_port.to_string()
    } else {
        format!("0.0.0.0:{}", raw_port)
    };

    let app = Router::new()
        .route("/rest/ttml.view/artist/image", get(get_artist_image_api).post(get_artist_image_api))
        .route("/rest/ttml.view/artist/info", get(get_artist_info_api).post(get_artist_info_api))
        .route("/rest/ttml.view/album/cover", get(get_album_cover_api).post(get_album_cover_api))
        .route("/rest/ttml.view/album/info", get(get_album_info_api).post(get_album_info_api))
        .route("/rest/ttml.view/comment", get(get_comment_api).post(get_comment_api))
        .route("/rest/ttml.view/isrc", get(get_isrc_api).post(get_isrc_api))
        .route("/rest/ttml.view", get(custom_lrc_api).post(custom_lrc_api))
        .with_state(api);

    let listener = tokio::net::TcpListener::bind(&bind_addr).await.unwrap();
    let local_addr = listener.local_addr().unwrap();
    info!("Listening on http://{}", local_addr);
    axum::serve(listener, app).await.unwrap();
}