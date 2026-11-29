use regex::Regex;
use std::sync::OnceLock;
use crate::locale::is_cjk;

pub(crate) fn re_html_tags() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<[^>]+>").unwrap())
}

pub(crate) fn re_lrc_line() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\[(\d{2,}):(\d{2})(?:\.(\d{1,3}))?\](.*)").unwrap())
}

fn re_netease_ts() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:\[-?\d{1,3}:\d{2}(?:[.:]\d{1,4})?(?:-\d+)?\]\s*)+").unwrap())
}

fn re_word_time() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<\d{2,}:\d{2}(?:\.\d{1,3})?>").unwrap())
}

fn re_lrc_meta_tag() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\[[A-Za-z][A-Za-z0-9_-]*:[^\]]*\]$").unwrap())
}

fn re_generic_zh_duration() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\d+\s*首歌曲[。.,，\s]*[时時][长長][:：]").unwrap())
}

fn re_generic_en_duration() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\d+\s*songs?\.\s*duration:").unwrap())
}

pub(crate) fn is_generic_apple_desc(text: &str) -> bool {
    let stripped = re_html_tags().replace_all(text, "");
    let clean = stripped.split_whitespace().collect::<Vec<&str>>().join(" ");
    if clean.is_empty() {
        return true;
    }
    let lower = clean.to_lowercase();
    if lower.contains("apple music") {
        const GENERIC_PATTERNS: &[&str] = &[
            "在 apple music 中畅听",
            "在 apple music 上畅听",
            "在 apple music 畅听",
            "在 apple music 中收听",
            "在 apple music 上收听",
            "在 apple music 收听",
            "在 apple music 中聆听",
            "在 apple music 上聆听",
            "在 apple music 聆听",
            "在 apple music 中欣赏",
            "在 apple music 上欣赏",
            "在 apple music 中播放",
            "在 apple music 上播放",
            "在 apple music 播放",
            "在 apple music 中暢聽",
            "在 apple music 上暢聽",
            "在 apple music 暢聽",
            "在 apple music 中聆聽",
            "在 apple music 上聆聽",
            "在 apple music 聆聽",
            "apple music 上收听",
            "apple music 中畅听",
            "apple music 上畅听",
            "热门歌曲和专辑",
            "熱門歌曲和專輯",
            "listen to ",
            "find top songs and albums",
            "songs. duration:",
            "song. duration:",
        ];
        if GENERIC_PATTERNS.iter().any(|p| lower.contains(p)) {
            return true;
        }
    }
    if re_generic_zh_duration().is_match(&clean) {
        return true;
    }
    if re_generic_en_duration().is_match(&lower) {
        return true;
    }
    false
}

pub(crate) fn is_invalid_str(val: &str) -> bool {
    let v = val.trim().to_lowercase();
    v.is_empty()
        || matches!(
            v.as_str(),
            "[unknown album]"
                | "unknown album"
                | "[unknown artist]"
                | "unknown artist"
                | "未知专辑"
                | "未知歌手"
                | "[unknown title]"
                | "unknown title"
                | "未知歌曲"
        )
}

fn is_netease_credit_key(key: &str) -> bool {
    const CREDIT_KEYS: &[&str] = &[
        "作词", "作詞", "词", "詞", "填词", "填詞", "作曲", "曲", "编曲", "編曲",
        "词曲", "詞曲", "译词", "譯詞", "翻译", "翻譯", "歌词", "歌詞", "改编", "改編",
        "制作人", "製作人", "制作", "製作", "联合制作人", "执行制作人", "配唱制作人", "人声制作人",
        "监制", "監製", "总监制", "總監製", "出品", "出品人", "出品方", "统筹", "統籌",
        "企划", "企劃", "策划", "策劃", "文案", "宣发", "宣發", "宣传", "宣傳",
        "推广", "推廣", "发行", "發行", "发行方", "發行方", "版权", "版權", "版权方", "版權方",
        "唱片公司", "厂牌", "廠牌", "封面", "封面设计", "视觉", "視覺", "鸣谢", "鳴謝", "特别鸣谢",
        "演唱", "原唱", "翻唱", "主唱", "歌手", "艺人", "藝人", "歌曲", "歌名", "歌曲名", "专辑", "專輯",
        "乐队", "樂隊", "乐团", "樂團", "演奏", "指挥", "指揮", "独奏", "獨奏", "合奏", "合唱",
        "和声", "和聲", "和音", "合声", "合聲", "合音", "伴唱", "和声编写", "和聲編寫", "和声设计",
        "人声", "人聲", "声乐指导", "配唱", "吉他", "木吉他", "电吉他", "箱琴", "贝斯", "貝斯",
        "鼓", "架子鼓", "爵士鼓", "打击乐", "打擊樂", "钢琴", "鋼琴", "键盘", "鍵盤", "合成器",
        "弦乐", "弦樂", "弦乐编写", "弦樂編寫", "弦乐监制", "弦乐团", "弦樂團",
        "小提琴", "中提琴", "大提琴", "低音提琴", "管弦乐", "管乐", "管樂", "萨克斯", "小号", "长笛",
        "录音", "錄音", "录音师", "錄音師", "录音室", "錄音室", "录音棚", "錄音棚",
        "人声录音", "人声录音师", "人声录音室", "乐器录音",
        "混音", "混音师", "混音師", "混音室", "混音棚", "缩混", "縮混", "分轨混音",
        "母带", "母帶", "母带师", "母帶師", "母带处理", "母帶處理", "母带工程", "母带工程师",
        "母带后期", "母带制作", "母带室", "母带棚",
        "后期", "後期", "音频编辑", "音頻編輯", "人声编辑", "修音", "调音", "贴唱",
        "校对", "校對", "时间轴", "時間軸", "打轴", "打軸",
        "op", "sp", "isrc", "pgm", "midi", "by", "a&r", "bgm",
        "lyric", "lyrics", "lyrics by", "lyricist", "composer", "composed by",
        "arranger", "arranged by", "arrangement", "music", "music by",
        "written by", "writer", "producer", "produced by", "executive producer", "co-producer",
        "vocal", "vocals", "backing vocals", "guitar", "bass", "drums", "piano", "keyboard", "keyboards", "strings",
        "mixing", "mixed by", "mix", "mastering", "mastered by", "master",
        "recording", "recorded by", "studio", "engineer", "recording engineer", "mixing engineer", "mastering engineer",
        "publisher", "label", "copyright", "artist", "singer", "title", "album", "translator", "translation",
    ];
    const CREDIT_ZH_SUFFIXES: &[&str] = &[
        "统筹", "統籌", "制作人", "製作人", "制作", "製作", "监制", "監製", "总监", "總監",
        "策划", "策劃", "企划", "企劃", "出品", "出品人", "出品方", "发行", "發行", "发行方", "發行方",
        "版权", "版權", "版权方", "版權方", "宣发", "宣發", "宣传", "宣傳", "推广", "推廣",
        "营销", "營銷", "运营", "運營", "设计", "設計", "摄影", "攝影",
        "录制", "錄製", "录音", "錄音", "录音师", "錄音師", "录音室", "錄音室", "录音棚", "錄音棚",
        "混音", "混音师", "混音師", "混音室", "混音棚", "缩混", "縮混",
        "母带", "母帶", "母带师", "母帶師", "后期", "後期", "工程师", "工程師", "工程",
        "编写", "編寫", "编排", "編排", "编曲", "編曲", "编程", "編程",
        "作词", "作詞", "作曲", "填词", "填詞", "配唱", "和声", "和聲", "合声", "合聲",
        "伴唱", "人声", "人聲", "编辑", "編輯", "处理", "處理", "指导", "指導", "顾问", "顧問",
        "助理", "团队", "團隊", "公司", "工作室", "厂牌", "廠牌",
        "吉他", "贝斯", "貝斯", "钢琴", "鋼琴", "键盘", "鍵盤", "合成器",
        "弦乐", "弦樂", "管乐", "管樂", "打击乐", "打擊樂", "提琴",
        "乐团", "樂團", "乐队", "樂隊", "乐手", "樂手", "演奏", "独奏", "獨奏", "合奏", "合唱", "指挥", "指揮",
        "校对", "校對", "翻译", "翻譯", "打轴", "打軸", "时间轴", "時間軸", "鸣谢", "鳴謝",
        "作者", "演唱", "主唱", "主创", "主創",
    ];
    const CREDIT_EN_TOKENS: &[&str] = &[
        "lyric", "lyrics", "lyricist", "composer", "composed", "arranger", "arranged", "arrangement",
        "music", "written", "writer", "songwriter", "producer", "produced", "production",
        "executive", "co", "coordinator", "coordination", "director", "manager", "supervisor",
        "assistant", "associate", "associated", "performer", "performance", "personnel",
        "vocal", "vocals", "vocalist", "lead", "backing", "background", "choir",
        "guitar", "acoustic", "electric", "bass", "drum", "drums", "drummer", "percussion",
        "piano", "keyboard", "keyboards", "synth", "synthesizer", "strings", "violin", "viola", "cello",
        "orchestra", "conductor", "programming", "programmer", "midi", "pgm",
        "mix", "mixer", "mixing", "mixed", "master", "mastering", "mastered",
        "record", "recording", "recorded", "studio", "engineer", "engineering",
        "audio", "sound", "edit", "editor", "editing",
        "publisher", "publishing", "label", "records", "company", "copyright",
        "artist", "singer", "title", "album", "translator", "translation",
        "design", "artwork", "cover", "photography", "marketing", "promotion", "distribution",
        "a&r", "op", "sp", "isrc", "by", "of", "and",
    ];
    let is_single_credit = |s: &str| -> bool {
        if CREDIT_KEYS.contains(&s) {
            return true;
        }
        let char_len = s.chars().count();
        if char_len <= 16 && s.chars().any(is_cjk) {
            if CREDIT_ZH_SUFFIXES.iter().any(|&suf| s.ends_with(suf)) {
                return true;
            }
        }
        if char_len <= 40 && s.is_ascii() {
            let words: Vec<&str> = s
                .split(|c: char| c.is_ascii_whitespace() || c == '-')
                .filter(|w| !w.is_empty())
                .collect();
            if !words.is_empty()
                && words.iter().all(|w| CREDIT_EN_TOKENS.contains(w))
                && words.iter().any(|w| !matches!(*w, "by" | "of" | "and" | "co"))
            {
                return true;
            }
        }
        false
    };
    let normalized = key.trim().to_lowercase();
    if normalized.is_empty() {
        return false;
    }
    if is_single_credit(&normalized) {
        return true;
    }
    let parts: Vec<&str> = normalized
        .split(|c: char| matches!(c, '/' | '／' | '、' | '&' | '+' | '·' | ',' | '，'))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    parts.len() > 1 && parts.iter().all(|p| is_single_credit(p))
}

fn is_netease_placeholder_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() || re_lrc_meta_tag().is_match(trimmed) {
        return true;
    }
    if trimmed.starts_with('{') && trimmed.ends_with('}') && trimmed.contains("\"c\"") {
        return true;
    }
    let stripped = re_netease_ts().replace(trimmed, "");
    let no_word_ts = re_word_time().replace_all(&stripped, "");
    let content = no_word_ts.trim();
    if content.is_empty() {
        return true;
    }
    if !content.chars().any(|c| c.is_alphanumeric() || is_cjk(c)) {
        return true;
    }
    let lower = content.to_lowercase();
    const PLACEHOLDER_EXACT: &[&str] = &[
        "纯音乐",
        "純音樂",
        "instrumental",
        "no lyrics",
    ];
    if PLACEHOLDER_EXACT.contains(&lower.as_str()) {
        return true;
    }
    const PLACEHOLDER_CONTAINS: &[&str] = &[
        "纯音乐，请欣赏",
        "纯音乐,请欣赏",
        "纯音乐 请欣赏",
        "純音樂，請欣賞",
        "純音樂,請欣賞",
        "純音樂 請欣賞",
        "此歌曲为没有填词的纯音乐",
        "此歌曲為沒有填詞的純音樂",
        "该歌曲为纯音乐",
        "该歌曲暂未收录歌词",
        "暂无歌词",
        "暫無歌詞",
        "无歌词",
        "無歌詞",
        "未经著作权人书面许可",
        "未經著作權人書面許可",
    ];
    if PLACEHOLDER_CONTAINS.iter().any(|p| lower.contains(p)) {
        return true;
    }
    if let Some((key, _)) = content.split_once(|c| c == ':' || c == '：') {
        if is_netease_credit_key(key) {
            return true;
        }
    }
    const PREFIX_CREDITS: &[&str] = &[
        "作词 ",
        "作詞 ",
        "作曲 ",
        "编曲 ",
        "編曲 ",
        "制作人 ",
        "製作人 ",
        "lyrics by ",
        "composed by ",
        "written by ",
        "arranged by ",
        "produced by ",
        "mixed by ",
        "mastered by ",
        "music by ",
        "recorded by ",
    ];
    if PREFIX_CREDITS.iter().any(|p| lower.starts_with(p)) {
        return true;
    }
    false
}

fn count_actual_lyric_lines(lrc: &str) -> usize {
    let mut count = 0usize;
    let mut seen_ts: std::collections::HashSet<i64> = std::collections::HashSet::new();
    for line in lrc.lines() {
        if is_netease_placeholder_line(line) {
            continue;
        }
        let trimmed = line.trim();
        if let Some(caps) = re_lrc_line().captures(trimmed) {
            let m: i64 = caps.get(1).and_then(|v| v.as_str().parse().ok()).unwrap_or(0);
            let s: i64 = caps.get(2).and_then(|v| v.as_str().parse().ok()).unwrap_or(0);
            let ms_raw = caps.get(3).map(|v| v.as_str()).unwrap_or("00");
            let mut ms_padded = ms_raw.to_string();
            while ms_padded.len() < 3 {
                ms_padded.push('0');
            }
            let ms: i64 = ms_padded[..3].parse().unwrap_or(0);
            let time_ms = m * 60000 + s * 1000 + ms;
            if seen_ts.insert(time_ms) {
                count += 1;
            }
        } else {
            count += 1;
        }
    }
    count
}

pub(crate) fn has_valid_lyrics(lrc: &str) -> bool {
    count_actual_lyric_lines(lrc) > 5
}