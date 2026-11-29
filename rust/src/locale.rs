use regex::Regex;
use std::sync::OnceLock;
use std::collections::HashMap;
use axum::http::{header, HeaderMap};

fn re_header_lang_val() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)(?:accept-language|storefront|locale|lang|region|country)["']?\s*[:=]\s*["']?([^"'\r\n}&]+)"#).unwrap()
    })
}

fn re_bcp47_region() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\b[a-z]{2,3}(?:-[a-z]{4})?-([a-z]{2})\b").unwrap())
}

pub(crate) fn lang_param_for(sf: Option<&str>) -> &'static str {
    match sf {
        Some("cn") => "zh-Hans-CN,zh-Hans;q=0.9",
        Some("tw") => "zh-Hant-TW,zh-Hant;q=0.9",
        Some("hk") | Some("mo") => "zh-Hant-HK,zh-Hant;q=0.9",
        Some("jp") => "ja-JP,ja;q=0.9",
        Some("kr") => "ko-KR,ko;q=0.9",
        Some("us") => "en-US,en;q=0.9",
        Some("gb") => "en-GB,en;q=0.9",
        Some("ca") => "en-CA,fr-CA;q=0.9",
        Some("au") => "en-AU,en;q=0.9",
        Some("nz") => "en-NZ,en;q=0.9",
        Some("sg") => "en-SG,zh-Hans-SG;q=0.9",
        Some("my") => "ms-MY,en-MY;q=0.9",
        Some("in") => "en-IN,hi-IN;q=0.9",
        Some("fr") => "fr-FR,fr;q=0.9",
        Some("de") => "de-DE,de;q=0.9",
        Some("ch") => "de-CH,fr-CH,it-CH;q=0.9",
        Some("at") => "de-AT,de;q=0.9",
        Some("es") => "es-ES,es;q=0.9",
        Some("mx") => "es-MX,es;q=0.9",
        Some("ar") | Some("cl") | Some("co") => "es-419,es;q=0.9",
        Some("it") => "it-IT,it;q=0.9",
        Some("pt") => "pt-PT,pt;q=0.9",
        Some("br") => "pt-BR,pt;q=0.9",
        Some("ru") => "ru-RU,ru;q=0.9",
        Some("nl") => "nl-NL,nl;q=0.9",
        Some("se") => "sv-SE,sv;q=0.9",
        Some("no") => "nb-NO,no;q=0.9",
        Some("dk") => "da-DK,da;q=0.9",
        Some("fi") => "fi-FI,fi;q=0.9",
        Some("pl") => "pl-PL,pl;q=0.9",
        Some("tr") => "tr-TR,tr;q=0.9",
        Some("id") => "id-ID,id;q=0.9",
        Some("th") => "th-TH,th;q=0.9",
        Some("vn") => "vi-VN,vi;q=0.9",
        Some("sa") | Some("ae") => "ar-SA,en-US;q=0.9",
        _ => "en-US,en;q=0.9",
    }
}

fn target_prefix_for(sf: &str) -> &'static str {
    match sf {
        "jp" => "ja",
        "kr" => "ko",
        "fr" | "ca" => "fr",
        "de" | "ch" | "at" => "de",
        "es" | "mx" | "ar" | "cl" | "co" => "es",
        "it" => "it",
        "ru" => "ru",
        "br" | "pt" => "pt",
        "nl" => "nl",
        "se" => "sv",
        "no" => "nb",
        "dk" => "da",
        "fi" => "fi",
        "pl" => "pl",
        "tr" => "tr",
        "id" => "id",
        "th" => "th",
        "vn" => "vi",
        "my" => "ms",
        "sa" | "ae" => "ar",
        _ => "en",
    }
}

pub(crate) fn matches_translation_lang(sf_lang: &str, lang_val: &str) -> bool {
    let target_prefix = target_prefix_for(sf_lang);
    let is_hant = matches!(sf_lang, "tw" | "hk" | "mo");
    let is_cn = sf_lang == "cn";
    if is_hant && (lang_val.contains("hant") || matches!(lang_val, "zh-tw" | "zh-hk" | "zh-mo")) {
        true
    } else if is_cn && (lang_val.contains("hans") || matches!(lang_val, "zh-cn" | "zh")) {
        true
    } else {
        !is_hant && !is_cn && lang_val.starts_with(target_prefix)
    }
}

pub(crate) fn is_cjk(c: char) -> bool {
    ('\u{4E00}'..='\u{9FFF}').contains(&c)
        || ('\u{3400}'..='\u{4DBF}').contains(&c)
        || ('\u{3040}'..='\u{30FF}').contains(&c)
        || ('\u{AC00}'..='\u{D7AF}').contains(&c)
}

fn lookup_sf(token: &str) -> Option<&'static str> {
    match token {
        "jp" | "ja" => Some("jp"),
        "tw" | "hant" => Some("tw"),
        "hk" => Some("hk"),
        "mo" => Some("mo"),
        "kr" | "ko" => Some("kr"),
        "us" => Some("us"),
        "gb" => Some("gb"),
        "ca" => Some("ca"),
        "au" => Some("au"),
        "nz" => Some("nz"),
        "sg" => Some("sg"),
        "my" => Some("my"),
        "in" => Some("in"),
        "fr" => Some("fr"),
        "de" => Some("de"),
        "ch" => Some("ch"),
        "at" => Some("at"),
        "es" => Some("es"),
        "mx" => Some("mx"),
        "ar" => Some("ar"),
        "cl" => Some("cl"),
        "co" => Some("co"),
        "it" => Some("it"),
        "ru" => Some("ru"),
        "pt" => Some("pt"),
        "br" => Some("br"),
        "nl" => Some("nl"),
        "se" => Some("se"),
        "no" => Some("no"),
        "dk" => Some("dk"),
        "fi" => Some("fi"),
        "pl" => Some("pl"),
        "tr" => Some("tr"),
        "id" => Some("id"),
        "th" => Some("th"),
        "vn" | "vi" => Some("vn"),
        "sa" => Some("sa"),
        "ae" => Some("ae"),
        "cn" | "hans" => Some("cn"),
        _ => None,
    }
}

fn parse_storefront_from_lang_list(raw: &str) -> Option<String> {
    for item in raw.split(',') {
        let head = item.split(';').next().unwrap_or("").trim();
        for token in head.split_whitespace() {
            for part in token.split(['-', '_']).rev() {
                let clean = part.trim_matches(|c: char| !c.is_ascii_alphanumeric());
                if let Some(sf) = lookup_sf(clean) {
                    return Some(sf.to_string());
                }
            }
        }
    }
    if let Some(caps) = re_bcp47_region().captures(raw) {
        if let Some(m) = caps.get(1) {
            return Some(m.as_str().to_lowercase());
        }
    }
    None
}

pub(crate) fn get_storefront_from_req(
    params: &HashMap<String, String>,
    headers: &HeaderMap,
    default_sf: &str,
) -> String {
    let headers_param = params
        .get("headers")
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default();
    if !headers_param.is_empty() {
        if let Some(caps) = re_header_lang_val().captures(&headers_param) {
            if let Some(m) = caps.get(1) {
                if let Some(sf) = parse_storefront_from_lang_list(m.as_str()) {
                    return sf;
                }
            }
        } else if !headers_param.contains(':') && !headers_param.contains('=') {
            if let Some(sf) = parse_storefront_from_lang_list(&headers_param) {
                return sf;
            }
        }
    }
    if let Some(al) = headers.get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok()) {
        let lower_al = al.to_lowercase();
        if let Some(sf) = parse_storefront_from_lang_list(&lower_al) {
            return sf;
        }
    }
    default_sf.to_string()
}