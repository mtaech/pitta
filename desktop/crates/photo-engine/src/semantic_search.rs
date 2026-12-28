//! 语义检索、行为/姿态快捷筛选与以图搜图（Visual Similarity）引擎。
//!
//! 设计要点：
//! - **以图搜图（「找相似画面」）**：基于 `.pt/data.db` 中缓存的 BioCLIP 2.5 L2 归一化图像向量，
//!   按余弦相似度降序召回并标注百分比（可配置阈值与是否包含参考图本身）。
//! - **可选原型库（`semantic_prototypes.json` / `bif_prototypes.json`）与文本塔**：
//!   在存在概念原型 JSON 或可选 `bioclip25h_text.onnx` 输出的文本向量时，自动融合真正的零样本向量相似度。
//! - **多语种混合检索（无文本 ONNX 时同样开箱即用）**：
//!   解析中英文自然语言查询（如 `"飞版"`、`"in flight"`、`"育雏/喂食"`、`"群鸟/flock"`、`"高画质/精焦"`、
//!   `"逆光"`、`"长焦特写"`、`"广角生境"`、物种中/拉丁名、镜头/机身/关键词），融合已存 BioCLIP 向量、
//!   `bif_margin` 与 `CaptureMeta` 结构化信号输出可解释的匹配分数与中文理由标签。

use std::collections::HashMap;
use std::path::Path;

use photo_domain::{CaptureMeta, PhotoEmbedding, Rating, cosine_similarity, l2_normalize_vec};
use serde::Deserialize;

/// 默认「找相似画面」余弦相似度阈值（BioCLIP 2.5 图像-图像余弦在 0.55+ 具有明确视觉相关性）
pub const DEFAULT_SIMILARITY_THRESHOLD: f32 = 0.55;

/// 默认混合语义检索最低得分门槛
pub const DEFAULT_HYBRID_MIN_SCORE: f32 = 0.25;

/// 概念原型文件名（支持置于 `data/taxon/` 或 `models/`）
pub const SEMANTIC_PROTOTYPES_FILE: &str = "semantic_prototypes.json";

/// 飞版/停栖原型文件名（与 `photo-recognize/src/bioclip.rs` 一致）
pub const BIF_PROTOTYPES_FILE: &str = "bif_prototypes.json";

/// 文本-图像零样本余弦在 BioCLIP 2.5 下的参考区间（用于归一化到 0..1 展示分）
const TEXT_COS_FLOOR: f32 = 0.16;
const TEXT_COS_SPAN: f32 = 0.22;

/// 概念原型库（`concept -> L2 归一化向量` + 中英文别名映射）。
#[derive(Debug, Clone, Default)]
pub struct SemanticPrototypeBank {
    /// 规范概念键（小写，如 `"in_flight"`, `"feeding"`, `"backlit"`）→ 归一化向量
    vectors: HashMap<String, Vec<f32>>,
    /// 别名（小写，如 `"飞版"`, `"in flight"`, `"育雏"`）→ 规范概念键
    aliases: HashMap<String, String>,
    /// 模型标识（诊断用）
    model: Option<String>,
}

#[derive(Deserialize)]
struct RichConceptEntry {
    vector: Vec<f32>,
    #[serde(default)]
    aliases: Vec<String>,
}

#[derive(Deserialize)]
struct RichPrototypeFile {
    #[serde(default)]
    model: Option<String>,
    concepts: HashMap<String, RichConceptEntry>,
}

#[derive(Deserialize)]
struct BifPrototypeFile {
    in_flight: Vec<f32>,
    perched: Vec<f32>,
}

impl SemanticPrototypeBank {
    /// 从内存映射构造原型库（自动 L2 归一化并过滤非法/空向量）。
    pub fn from_map(map: HashMap<String, Vec<f32>>) -> Self {
        let mut bank = Self::default();
        for (key, vec) in map {
            bank.insert_concept(&key, vec, &[]);
        }
        bank
    }

    /// 注册单个概念向量与中英文别名。
    pub fn insert_concept(&mut self, concept: &str, vec: Vec<f32>, aliases: &[String]) {
        if vec.is_empty() || !vec.iter().all(|v| v.is_finite()) {
            return;
        }
        let norm = l2_normalize_vec(&vec);
        let mag_sq: f32 = norm.iter().map(|v| v * v).sum();
        if mag_sq <= 1e-6 {
            return;
        }
        let canonical = concept.trim().to_lowercase();
        if canonical.is_empty() {
            return;
        }
        self.aliases.insert(canonical.clone(), canonical.clone());
        for alias in aliases {
            let a = alias.trim().to_lowercase();
            if !a.is_empty() {
                self.aliases.insert(a, canonical.clone());
            }
        }
        self.vectors.insert(canonical, norm);
    }

    /// 从 JSON 字节解析 `semantic_prototypes.json`（同时兼容扁平字典与带 `aliases` 的富格式）。
    pub fn load_json_bytes(&mut self, bytes: &[u8]) -> Result<usize, serde_json::Error> {
        if let Ok(rich) = serde_json::from_slice::<RichPrototypeFile>(bytes) {
            if self.model.is_none() {
                self.model = rich.model;
            }
            let before = self.vectors.len();
            for (name, entry) in rich.concepts {
                self.insert_concept(&name, entry.vector, &entry.aliases);
            }
            return Ok(self.vectors.len().saturating_sub(before));
        }
        let flat: HashMap<String, Vec<f32>> = serde_json::from_slice(bytes)?;
        let before = self.vectors.len();
        for (name, vec) in flat {
            self.insert_concept(&name, vec, &[]);
        }
        Ok(self.vectors.len().saturating_sub(before))
    }

    /// 从候选目录列表（如 `[data/taxon, models]`）发现并加载 `semantic_prototypes.json`
    /// 与 `bif_prototypes.json`。缺失文件静默跳过，绝不报错。
    pub fn load_from_dirs(dirs: &[&Path]) -> Self {
        let mut bank = Self::default();
        for dir in dirs {
            let proto_path = dir.join(SEMANTIC_PROTOTYPES_FILE);
            if let Ok(bytes) = std::fs::read(&proto_path) {
                if let Err(e) = bank.load_json_bytes(&bytes) {
                    tracing::warn!("语义原型文件解析失败 {}: {e}", proto_path.display());
                }
            }
            let bif_path = dir.join(BIF_PROTOTYPES_FILE);
            if let Ok(bytes) = std::fs::read(&bif_path)
                && let Ok(bif) = serde_json::from_slice::<BifPrototypeFile>(&bytes)
            {
                if !bank.vectors.contains_key("in_flight") {
                    bank.insert_concept(
                        "in_flight",
                        bif.in_flight,
                        &["飞版".into(), "in flight".into(), "flying".into()],
                    );
                }
                if !bank.vectors.contains_key("perched") {
                    bank.insert_concept("perched", bif.perched, &["停栖".into(), "perched".into()]);
                }
            }
        }
        bank
    }

    /// 按规范键或别名查找概念原型向量。
    pub fn get(&self, key_or_alias: &str) -> Option<&[f32]> {
        let norm = key_or_alias.trim().to_lowercase();
        if let Some(v) = self.vectors.get(&norm) {
            return Some(v.as_slice());
        }
        let canonical = self.aliases.get(&norm)?;
        self.vectors.get(canonical).map(Vec::as_slice)
    }

    /// 计算图像向量与「飞版 vs 停栖」原型对的余弦差值（正值偏飞版，负值偏停栖）。
    pub fn bif_margin(&self, img_vec: &[f32]) -> Option<f32> {
        let flight = self.get("in_flight")?;
        let perched = self.get("perched")?;
        let sf = cosine_similarity(img_vec, flight)?;
        let sp = cosine_similarity(img_vec, perched)?;
        Some(sf - sp)
    }

    /// 已加载的概念原型总数。
    pub fn concept_count(&self) -> usize {
        self.vectors.len()
    }

    /// 是否为空（未加载任何原型）。
    pub fn is_empty(&self) -> bool {
        self.vectors.is_empty()
    }

    /// 原型库声明的模型标识（若有）。
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }
}

/// 行为 / 姿态 / 场景快捷筛选芯片（供 UI 语义条与筛选管线共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SemanticChip {
    InFlight,
    Flock,
    SharpFocus,
    TelephotoCloseUp,
    WideHabitat,
    Backlit,
    FeedingNesting,
    WaterWetland,
}

impl SemanticChip {
    /// 全部快捷行为/场景芯片（按观鸟高频顺序排列）
    pub const ALL: [SemanticChip; 8] = [
        Self::InFlight,
        Self::Flock,
        Self::SharpFocus,
        Self::TelephotoCloseUp,
        Self::WideHabitat,
        Self::Backlit,
        Self::FeedingNesting,
        Self::WaterWetland,
    ];

    /// UI 简洁中文标签（零 `·`）
    pub fn label(self) -> &'static str {
        match self {
            Self::InFlight => "飞版",
            Self::Flock => "群鸟",
            Self::SharpFocus => "精焦",
            Self::TelephotoCloseUp => "长焦特写",
            Self::WideHabitat => "广角生境",
            Self::Backlit => "逆光",
            Self::FeedingNesting => "育雏喂食",
            Self::WaterWetland => "水鸟湿地",
        }
    }

    /// 对应的结构化语义意图
    pub fn intent(self) -> SemanticIntent {
        match self {
            Self::InFlight => SemanticIntent::InFlight,
            Self::Flock => SemanticIntent::Flock,
            Self::SharpFocus => SemanticIntent::HighQualitySharp,
            Self::TelephotoCloseUp => SemanticIntent::TelephotoCloseUp,
            Self::WideHabitat => SemanticIntent::WideHabitat,
            Self::Backlit => SemanticIntent::Backlit,
            Self::FeedingNesting => SemanticIntent::FeedingNesting,
            Self::WaterWetland => SemanticIntent::WaterWetland,
        }
    }
}

/// 从中英文自然语言查询解析出的结构化语义意图。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SemanticIntent {
    InFlight,
    Perched,
    FeedingNesting,
    Flock,
    HighQualitySharp,
    Backlit,
    TelephotoCloseUp,
    WideHabitat,
    LowLightHighIso,
    WaterWetland,
}

impl SemanticIntent {
    /// 对应的规范概念键（用于查 `SemanticPrototypeBank`）
    pub fn canonical_concept(self) -> &'static str {
        match self {
            Self::InFlight => "in_flight",
            Self::Perched => "perched",
            Self::FeedingNesting => "feeding",
            Self::Flock => "flock",
            Self::HighQualitySharp => "sharp",
            Self::Backlit => "backlit",
            Self::TelephotoCloseUp => "close_up",
            Self::WideHabitat => "habitat",
            Self::LowLightHighIso => "low_light",
            Self::WaterWetland => "wetland",
        }
    }

    /// 简洁中文展示名
    pub fn label(self) -> &'static str {
        match self {
            Self::InFlight => "飞版",
            Self::Perched => "停栖",
            Self::FeedingNesting => "育雏喂食",
            Self::Flock => "群鸟",
            Self::HighQualitySharp => "精焦",
            Self::Backlit => "逆光",
            Self::TelephotoCloseUp => "长焦特写",
            Self::WideHabitat => "广角生境",
            Self::LowLightHighIso => "暗光高感",
            Self::WaterWetland => "水鸟湿地",
        }
    }
}

/// 解析后的自然语言语义查询结构。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSemanticQuery {
    /// 原始查询（去首尾空白）
    pub raw: String,
    /// 解析出的结构化行为/画质/构图/光线意图（去重保序）
    pub intents: Vec<SemanticIntent>,
    /// 剩余自由词项（物种中/拉丁名、相机、镜头、文件名、自定义关键词或开放文本概念）
    pub text_terms: Vec<String>,
    /// 候选概念原型键（含规范意图键与自由词项）
    pub prototype_concepts: Vec<String>,
}

impl ParsedSemanticQuery {
    pub fn is_empty(&self) -> bool {
        self.intents.is_empty() && self.text_terms.is_empty()
    }
}

/// 中英文语义关键词词典（较长短语排在前，防止子词抢先切碎多词短语）。
const INTENT_PHRASES_CN: &[(&str, SemanticIntent)] = &[
    // 飞版 / 飞行
    ("空中悬停", SemanticIntent::InFlight),
    ("振翅起飞", SemanticIntent::InFlight),
    ("展翅高飞", SemanticIntent::InFlight),
    ("飞行姿态", SemanticIntent::InFlight),
    ("飞版", SemanticIntent::InFlight),
    ("飞行", SemanticIntent::InFlight),
    ("展翅", SemanticIntent::InFlight),
    ("起飞", SemanticIntent::InFlight),
    ("降落", SemanticIntent::InFlight),
    ("悬停", SemanticIntent::InFlight),
    ("滞空", SemanticIntent::InFlight),
    ("滑翔", SemanticIntent::InFlight),
    ("俯冲", SemanticIntent::InFlight),
    // 停栖
    ("呆版", SemanticIntent::Perched),
    ("停栖", SemanticIntent::Perched),
    ("栖息", SemanticIntent::Perched),
    ("站枝", SemanticIntent::Perched),
    ("枝头", SemanticIntent::Perched),
    // 育雏 / 喂食 / 捕食
    ("育雏喂食", SemanticIntent::FeedingNesting),
    ("喂食", SemanticIntent::FeedingNesting),
    ("育雏", SemanticIntent::FeedingNesting),
    ("哺育", SemanticIntent::FeedingNesting),
    ("筑巢", SemanticIntent::FeedingNesting),
    ("衔枝", SemanticIntent::FeedingNesting),
    ("捕食", SemanticIntent::FeedingNesting),
    ("叼鱼", SemanticIntent::FeedingNesting),
    ("捉鱼", SemanticIntent::FeedingNesting),
    ("觅食", SemanticIntent::FeedingNesting),
    ("求偶", SemanticIntent::FeedingNesting),
    ("理羽", SemanticIntent::FeedingNesting),
    // 群鸟
    ("多主体", SemanticIntent::Flock),
    ("群鸟", SemanticIntent::Flock),
    ("鸟群", SemanticIntent::Flock),
    ("成群", SemanticIntent::Flock),
    ("多只", SemanticIntent::Flock),
    ("同框", SemanticIntent::Flock),
    ("群飞", SemanticIntent::Flock),
    // 高画质 / 精焦
    ("高画质", SemanticIntent::HighQualitySharp),
    ("精焦", SemanticIntent::HighQualitySharp),
    ("锐利", SemanticIntent::HighQualitySharp),
    ("数毛", SemanticIntent::HighQualitySharp),
    ("合焦", SemanticIntent::HighQualitySharp),
    ("清晰", SemanticIntent::HighQualitySharp),
    ("高清", SemanticIntent::HighQualitySharp),
    ("锐度高", SemanticIntent::HighQualitySharp),
    // 逆光 / 剪影 / 晨昏光
    ("轮廓光", SemanticIntent::Backlit),
    ("高反差", SemanticIntent::Backlit),
    ("逆光", SemanticIntent::Backlit),
    ("剪影", SemanticIntent::Backlit),
    ("金边", SemanticIntent::Backlit),
    ("晨光", SemanticIntent::Backlit),
    ("夕阳", SemanticIntent::Backlit),
    ("黄昏", SemanticIntent::Backlit),
    ("日出", SemanticIntent::Backlit),
    ("日落", SemanticIntent::Backlit),
    // 长焦特写
    ("超长焦", SemanticIntent::TelephotoCloseUp),
    ("长焦特写", SemanticIntent::TelephotoCloseUp),
    ("长焦", SemanticIntent::TelephotoCloseUp),
    ("特写", SemanticIntent::TelephotoCloseUp),
    ("大头", SemanticIntent::TelephotoCloseUp),
    ("肖像", SemanticIntent::TelephotoCloseUp),
    ("近拍", SemanticIntent::TelephotoCloseUp),
    // 广角生境
    ("广角生境", SemanticIntent::WideHabitat),
    ("环境版", SemanticIntent::WideHabitat),
    ("大场景", SemanticIntent::WideHabitat),
    ("广角", SemanticIntent::WideHabitat),
    ("生境", SemanticIntent::WideHabitat),
    ("环境", SemanticIntent::WideHabitat),
    ("远景", SemanticIntent::WideHabitat),
    // 暗光高感
    ("高iso", SemanticIntent::LowLightHighIso),
    ("暗光", SemanticIntent::LowLightHighIso),
    ("弱光", SemanticIntent::LowLightHighIso),
    ("高感", SemanticIntent::LowLightHighIso),
    ("夜景", SemanticIntent::LowLightHighIso),
    // 水鸟湿地
    ("水鸟湿地", SemanticIntent::WaterWetland),
    ("湿地", SemanticIntent::WaterWetland),
    ("涉水", SemanticIntent::WaterWetland),
    ("水面", SemanticIntent::WaterWetland),
    ("水上", SemanticIntent::WaterWetland),
    ("湖面", SemanticIntent::WaterWetland),
    ("倒影", SemanticIntent::WaterWetland),
    ("水鸟", SemanticIntent::WaterWetland),
    ("戏水", SemanticIntent::WaterWetland),
    ("洗澡", SemanticIntent::WaterWetland),
];

/// 英文短语与单词词典（均按 ASCII 词边界匹配，避免把普通词中的片段误判为意图）。
const INTENT_PHRASES_EN: &[(&str, SemanticIntent)] = &[
    // Multi-word phrases first
    ("in flight", SemanticIntent::InFlight),
    ("in-flight", SemanticIntent::InFlight),
    ("bird in flight", SemanticIntent::InFlight),
    ("take off", SemanticIntent::InFlight),
    ("high quality", SemanticIntent::HighQualitySharp),
    ("tack sharp", SemanticIntent::HighQualitySharp),
    ("in focus", SemanticIntent::HighQualitySharp),
    ("rim light", SemanticIntent::Backlit),
    ("golden hour", SemanticIntent::Backlit),
    ("close up", SemanticIntent::TelephotoCloseUp),
    ("close-up", SemanticIntent::TelephotoCloseUp),
    ("wide angle", SemanticIntent::WideHabitat),
    ("wide-angle", SemanticIntent::WideHabitat),
    ("low light", SemanticIntent::LowLightHighIso),
    ("low-light", SemanticIntent::LowLightHighIso),
    ("high iso", SemanticIntent::LowLightHighIso),
    // Single words
    ("bif", SemanticIntent::InFlight),
    ("flying", SemanticIntent::InFlight),
    ("flight", SemanticIntent::InFlight),
    ("soaring", SemanticIntent::InFlight),
    ("hovering", SemanticIntent::InFlight),
    ("takeoff", SemanticIntent::InFlight),
    ("landing", SemanticIntent::InFlight),
    ("wings", SemanticIntent::InFlight),
    ("perched", SemanticIntent::Perched),
    ("perching", SemanticIntent::Perched),
    ("resting", SemanticIntent::Perched),
    ("feeding", SemanticIntent::FeedingNesting),
    ("nesting", SemanticIntent::FeedingNesting),
    ("foraging", SemanticIntent::FeedingNesting),
    ("hunting", SemanticIntent::FeedingNesting),
    ("chicks", SemanticIntent::FeedingNesting),
    ("courtship", SemanticIntent::FeedingNesting),
    ("preening", SemanticIntent::FeedingNesting),
    ("flock", SemanticIntent::Flock),
    ("colony", SemanticIntent::Flock),
    ("group", SemanticIntent::Flock),
    ("multiple", SemanticIntent::Flock),
    ("sharp", SemanticIntent::HighQualitySharp),
    ("crisp", SemanticIntent::HighQualitySharp),
    ("hq", SemanticIntent::HighQualitySharp),
    ("detailed", SemanticIntent::HighQualitySharp),
    ("backlit", SemanticIntent::Backlit),
    ("backlight", SemanticIntent::Backlit),
    ("silhouette", SemanticIntent::Backlit),
    ("sunset", SemanticIntent::Backlit),
    ("sunrise", SemanticIntent::Backlit),
    ("telephoto", SemanticIntent::TelephotoCloseUp),
    ("closeup", SemanticIntent::TelephotoCloseUp),
    ("portrait", SemanticIntent::TelephotoCloseUp),
    ("headshot", SemanticIntent::TelephotoCloseUp),
    ("habitat", SemanticIntent::WideHabitat),
    ("wide", SemanticIntent::WideHabitat),
    ("landscape", SemanticIntent::WideHabitat),
    ("environment", SemanticIntent::WideHabitat),
    ("environmental", SemanticIntent::WideHabitat),
    ("scenic", SemanticIntent::WideHabitat),
    ("dark", SemanticIntent::LowLightHighIso),
    ("night", SemanticIntent::LowLightHighIso),
    ("wetland", SemanticIntent::WaterWetland),
    ("water", SemanticIntent::WaterWetland),
    ("wading", SemanticIntent::WaterWetland),
    ("swimming", SemanticIntent::WaterWetland),
    ("reflection", SemanticIntent::WaterWetland),
    ("bathing", SemanticIntent::WaterWetland),
    ("splash", SemanticIntent::WaterWetland),
];

/// 按 ASCII 词边界匹配并从 `working` 字符串中剥离英文短语（替换为等长空格以保持词分隔）。
fn consume_ascii_phrase(working: &mut String, phrase: &str) -> bool {
    let mut found = false;
    loop {
        let Some(pos) = find_ascii_word_phrase(working, phrase) else {
            break;
        };
        let end = pos + phrase.len();
        working.replace_range(pos..end, &" ".repeat(phrase.len()));
        found = true;
    }
    found
}

fn is_ascii_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn find_ascii_word_phrase(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    let bytes = haystack.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = haystack[start..].find(needle) {
        let pos = start + rel;
        let end = pos + needle.len();
        let left_ok = pos == 0 || !is_ascii_word_byte(bytes[pos - 1]);
        let right_ok = end == bytes.len() || !is_ascii_word_byte(bytes[end]);
        if left_ok && right_ok {
            return Some(pos);
        }
        start = pos + 1;
        while start < haystack.len() && !haystack.is_char_boundary(start) {
            start += 1;
        }
    }
    None
}

/// 解析中英文自然语言查询为结构化意图、概念原型键与自由文本词项。
pub fn parse_semantic_query(query: &str) -> ParsedSemanticQuery {
    let raw = query.trim().to_string();
    if raw.is_empty() {
        return ParsedSemanticQuery {
            raw,
            intents: Vec::new(),
            text_terms: Vec::new(),
            prototype_concepts: Vec::new(),
        };
    }

    // 统一分隔符（斜杠、顿号、中英文逗号、加号）为空格，保留连字符给英文短语匹配
    let mut working: String = raw
        .to_lowercase()
        .chars()
        .map(|c| match c {
            '/' | '\\' | '、' | ',' | '，' | ';' | '；' | '+' | '|' | '　' => ' ',
            other => other,
        })
        .collect();

    let mut intents: Vec<SemanticIntent> = Vec::new();
    let mut push_intent = |intent: SemanticIntent| {
        if !intents.contains(&intent) {
            intents.push(intent);
        }
    };

    // 1. 中文复合/单词意图抽取（支持无空格连写如 "白鹭飞版精焦"）
    for &(phrase, intent) in INTENT_PHRASES_CN {
        if working.contains(phrase) {
            push_intent(intent);
            working = working.replace(phrase, " ");
        }
    }

    // 2. 英文短语与单词意图抽取（严格 ASCII 词边界）
    for &(phrase, intent) in INTENT_PHRASES_EN {
        if consume_ascii_phrase(&mut working, phrase) {
            push_intent(intent);
        }
    }

    // 3. 剩余非停用词作为自由文本词项（物种名、镜头、文件名、自定义概念等）
    let mut text_terms: Vec<String> = Vec::new();
    for tok in working.split_whitespace() {
        let cleaned = tok.trim_matches(|c: char| matches!(c, '-' | ':' | '：' | '.' | '"' | '\''));
        if cleaned.is_empty() {
            continue;
        }
        if matches!(
            cleaned,
            "the"
                | "a"
                | "an"
                | "of"
                | "with"
                | "on"
                | "at"
                | "in"
                | "and"
                | "or"
                | "的"
                | "和"
                | "与"
        ) {
            continue;
        }
        if !text_terms.iter().any(|t| t == cleaned) {
            text_terms.push(cleaned.to_string());
        }
    }

    // 4. 概念原型候选键
    let mut prototype_concepts: Vec<String> = intents
        .iter()
        .map(|i| i.canonical_concept().to_string())
        .collect();
    for term in &text_terms {
        if !prototype_concepts.contains(term) {
            prototype_concepts.push(term.clone());
        }
    }

    ParsedSemanticQuery {
        raw,
        intents,
        text_terms,
        prototype_concepts,
    }
}

/// 检索命中条目（视觉相似度检索与混合语义检索共用统一结构）。
#[derive(Debug, Clone, PartialEq)]
pub struct SemanticMatch {
    /// 对应 `items` 切片中的下标
    pub index: usize,
    /// 相对路径键
    pub rel_path: String,
    /// 综合匹配分（`0.0..=1.0`，视觉相似检索中即余弦相似度）
    pub score: f32,
    /// 向量余弦相似度（仅当嵌入参与打分时为 `Some`）
    pub visual_similarity: Option<f32>,
    /// 中文可解释命中原因（按重要度排序，零中点 `·`）
    pub reasons: Vec<String>,
    /// 是否为视觉相似检索的参考图自身
    pub is_reference: bool,
}

impl SemanticMatch {
    /// 返回最适合展示在网格卡片上的单枚精简中文徽标（零 `·`）。
    pub fn primary_badge(&self) -> Option<String> {
        if self.is_reference {
            return Some("参考图".to_string());
        }
        if let Some(first) = self.reasons.first() {
            return Some(first.clone());
        }
        if let Some(sim) = self.visual_similarity {
            let pct = (sim.clamp(0.0, 1.0) * 100.0).round() as i32;
            return Some(format!("相似 {pct}%"));
        }
        None
    }

    /// 供悬停提示使用的完整命中说明（空格分隔，零 `·`）。
    pub fn tooltip_summary(&self) -> String {
        if self.reasons.is_empty() {
            format!("匹配 {:.0}%", self.score.clamp(0.0, 1.0) * 100.0)
        } else {
            self.reasons.join("  ")
        }
    }
}

/// 以图搜图（Visual Similarity）参数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SimilarityOptions {
    /// 最低余弦相似度阈值（默认 `0.55`，范围 `0.0..=1.0`）
    pub min_similarity: f32,
    /// 最多返回条数（`None` = 全部达标结果）
    pub max_results: Option<usize>,
    /// 是否在结果中保留参考图本身（默认 `false` 跳过自身；`true` 时标记 `is_reference = true`）
    pub include_self: bool,
    /// 若参考图与候选图同时存在 `full_frame_vector`，全帧余弦占比（默认 `0.0` = 纯主主体余弦）
    pub full_frame_weight: f32,
}

impl Default for SimilarityOptions {
    fn default() -> Self {
        Self {
            min_similarity: DEFAULT_SIMILARITY_THRESHOLD,
            max_results: None,
            include_self: false,
            full_frame_weight: 0.0,
        }
    }
}

/// 以图搜图：给定参考向量（与可选参考 `rel_path`），按余弦相似度降序召回目录中相似画面。
pub fn rank_visual_similarity(
    items: &[CaptureMeta],
    rel_paths: &[String],
    embeddings: &HashMap<String, PhotoEmbedding>,
    reference_vector: &[f32],
    reference_full_frame: Option<&[f32]>,
    reference_rel_path: Option<&str>,
    options: &SimilarityOptions,
) -> Vec<SemanticMatch> {
    if reference_vector.is_empty() || items.len() != rel_paths.len() {
        return Vec::new();
    }
    let threshold = options.min_similarity.clamp(-1.0, 1.0);
    let full_w = options.full_frame_weight.clamp(0.0, 1.0);
    let ref_norm = reference_rel_path.map(|s| s.replace('\\', "/"));

    let mut matches: Vec<SemanticMatch> = Vec::new();
    for (idx, rel) in rel_paths.iter().enumerate() {
        let rel_norm = rel.replace('\\', "/");
        let is_self = ref_norm.as_deref() == Some(rel_norm.as_str());
        if is_self && !options.include_self {
            continue;
        }
        let Some(emb) = embeddings.get(&rel_norm).or_else(|| embeddings.get(rel)) else {
            continue;
        };
        let Some(mut sim) = cosine_similarity(reference_vector, &emb.vector) else {
            continue;
        };
        if full_w > 0.0
            && let (Some(ref_full), Some(cand_full)) =
                (reference_full_frame, emb.full_frame_vector.as_deref())
            && let Some(full_sim) = cosine_similarity(ref_full, cand_full)
        {
            sim = (1.0 - full_w) * sim + full_w * full_sim;
        }
        if !is_self && sim < threshold {
            continue;
        }
        let clamped = sim.clamp(0.0, 1.0);
        let pct = (clamped * 100.0).round() as i32;
        let mut reasons = Vec::with_capacity(2);
        if is_self {
            reasons.push("参考图".to_string());
        } else {
            reasons.push(format!("相似 {pct}%"));
        }
        if let Some(sp) = items[idx].taxon_name.as_deref().filter(|s| !s.is_empty()) {
            reasons.push(sp.to_string());
        }
        matches.push(SemanticMatch {
            index: idx,
            rel_path: rel_norm,
            score: if is_self { 1.0 } else { clamped },
            visual_similarity: Some(sim),
            reasons,
            is_reference: is_self,
        });
    }

    matches.sort_by(|a, b| {
        b.is_reference
            .cmp(&a.is_reference)
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| a.index.cmp(&b.index))
    });
    if let Some(limit) = options.max_results {
        matches.truncate(limit);
    }
    matches
}

/// 混合语义检索上下文（支持纯结构化、原型库、文本 ONNX 与样例向量四路融合）。
pub struct HybridSearchContext<'a> {
    /// 目录内已缓存的 BioCLIP 图像向量（键为正斜杠 `rel_path`）
    pub embeddings: &'a HashMap<String, PhotoEmbedding>,
    /// 可选：从 `semantic_prototypes.json` / `bif_prototypes.json` 加载的概念原型库
    pub prototypes: Option<&'a SemanticPrototypeBank>,
    /// 可选：由 `bioclip25h_text.onnx` 对当前查询编码得到的 L2 归一化文本向量
    pub query_text_vector: Option<&'a [f32]>,
    /// 可选：参考样例图像向量（可用于正例扩展检索）
    pub exemplar_vectors: &'a [Vec<f32>],
    /// 额外激活的快捷行为/场景意图（来自 UI 快捷芯片）
    pub extra_intents: &'a [SemanticIntent],
    /// 最低综合匹配分门槛（默认 `0.25`）
    pub min_score: f32,
}

impl<'a> HybridSearchContext<'a> {
    pub fn new(embeddings: &'a HashMap<String, PhotoEmbedding>) -> Self {
        Self {
            embeddings,
            prototypes: None,
            query_text_vector: None,
            exemplar_vectors: &[],
            extra_intents: &[],
            min_score: DEFAULT_HYBRID_MIN_SCORE,
        }
    }
}

/// 混合语义 / 行为 / 姿态检索：融合 BioCLIP 视觉向量、概念原型、可选文本塔与 `CaptureMeta` 结构化信号。
pub fn search_hybrid(
    items: &[CaptureMeta],
    rel_paths: &[String],
    query: &str,
    ctx: &HybridSearchContext<'_>,
) -> Vec<SemanticMatch> {
    if items.len() != rel_paths.len() {
        return Vec::new();
    }
    let mut parsed = parse_semantic_query(query);
    for &intent in ctx.extra_intents {
        if !parsed.intents.contains(&intent) {
            parsed.intents.push(intent);
            let key = intent.canonical_concept().to_string();
            if !parsed.prototype_concepts.contains(&key) {
                parsed.prototype_concepts.push(key);
            }
        }
    }
    if parsed.is_empty() && ctx.query_text_vector.is_none() && ctx.exemplar_vectors.is_empty() {
        return Vec::new();
    }

    let min_score = ctx.min_score.clamp(0.0, 1.0);
    let mut results: Vec<SemanticMatch> = Vec::new();

    for (idx, meta) in items.iter().enumerate() {
        let rel_norm = rel_paths[idx].replace('\\', "/");
        let emb = ctx
            .embeddings
            .get(&rel_norm)
            .or_else(|| ctx.embeddings.get(&rel_paths[idx]));

        if let Some(m) = score_single_capture(idx, &rel_norm, meta, emb, &parsed, ctx, min_score) {
            results.push(m);
        }
    }

    results.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| {
                let qa = items[a.index].quality_score.unwrap_or(-1.0);
                let qb = items[b.index].quality_score.unwrap_or(-1.0);
                qb.total_cmp(&qa)
            })
            .then_with(|| a.index.cmp(&b.index))
    });
    results
}

fn score_single_capture(
    index: usize,
    rel_path: &str,
    meta: &CaptureMeta,
    emb: Option<&PhotoEmbedding>,
    parsed: &ParsedSemanticQuery,
    ctx: &HybridSearchContext<'_>,
    min_score: f32,
) -> Option<SemanticMatch> {
    let mut clause_scores: Vec<f32> = Vec::new();
    let mut reasons: Vec<String> = Vec::new();
    let mut best_visual_sim: Option<f32> = None;

    let mut push_reason = |r: String| {
        if !r.is_empty() && !reasons.contains(&r) {
            reasons.push(r);
        }
    };

    // 1. 计算可选 BioCLIP 文本塔零样本相似度
    let text_vec_norm_score: Option<(f32, f32)> = ctx
        .query_text_vector
        .and_then(|qv| emb.and_then(|e| cosine_similarity(qv, &e.vector)))
        .map(|cos| {
            let norm = ((cos - TEXT_COS_FLOOR) / TEXT_COS_SPAN).clamp(0.0, 1.0);
            (cos, norm)
        });
    if let Some((cos, norm)) = text_vec_norm_score {
        best_visual_sim = Some(best_visual_sim.map_or(cos, |cur| cur.max(cos)));
        if norm >= 0.35 {
            push_reason(format!("语义 {:.0}%", norm * 100.0));
        }
    }

    // 2. 计算参考样例向量相似度（若提供）
    let exemplar_sim: Option<f32> = if !ctx.exemplar_vectors.is_empty() {
        emb.and_then(|e| {
            ctx.exemplar_vectors
                .iter()
                .filter_map(|ev| cosine_similarity(ev, &e.vector))
                .fold(None, |acc: Option<f32>, s| {
                    Some(acc.map_or(s, |a| a.max(s)))
                })
        })
    } else {
        None
    };
    if let Some(sim) = exemplar_sim {
        best_visual_sim = Some(best_visual_sim.map_or(sim, |cur| cur.max(sim)));
    }

    // 3. 逐项评估结构化语义意图（融合结构化元数据 + BioCLIP 向量/原型）
    for &intent in &parsed.intents {
        let (score, reason, proto_cos) = evaluate_intent(intent, meta, emb, ctx.prototypes);
        if let Some(c) = proto_cos {
            best_visual_sim = Some(best_visual_sim.map_or(c, |cur| cur.max(c)));
        }
        // 允许高分文本塔零样本召回对行为意图做补充
        let final_intent_score = match text_vec_norm_score {
            Some((_, tv)) if tv >= 0.55 => score.max(tv * 0.85),
            _ => score,
        };
        if final_intent_score <= 0.0 {
            return None;
        }
        if let Some(r) = reason {
            push_reason(r);
        }
        clause_scores.push(final_intent_score);
    }

    // 4. 逐项评估自由文本词项（物种中/拉丁名、镜头、机身、文件名、关键词、或概念原型/文本塔零样本）
    for term in &parsed.text_terms {
        let (mut term_score, mut term_reason) = match_metadata_term(meta, term);

        // 若自由词命中概念原型库（如用户自定义概念 "snow", "owl"），引入向量打分
        if let Some(proto_vec) = ctx.prototypes.and_then(|p| p.get(term))
            && let Some(e) = emb
            && let Some(cos) = cosine_similarity(proto_vec, &e.vector)
        {
            best_visual_sim = Some(best_visual_sim.map_or(cos, |cur| cur.max(cos)));
            let norm = normalize_prototype_cosine(cos);
            if norm >= 0.45 && norm > term_score {
                term_score = norm;
                term_reason = Some(format!("语义 {:.0}%", norm * 100.0));
            }
        }

        // 若存在外部文本 ONNX 塔，零样本高分可直接召回元数据里未写的视觉概念
        if term_score <= 0.0
            && let Some((_, tv)) = text_vec_norm_score
            && tv >= 0.45
        {
            term_score = tv;
            term_reason = Some(format!("语义 {:.0}%", tv * 100.0));
        }

        if term_score <= 0.0 {
            return None;
        }
        if let Some(r) = term_reason {
            push_reason(r);
        }
        clause_scores.push(term_score);
    }

    // 5. 若没有任何意图与文本词，仅按文本向量 / 样例向量召回
    if clause_scores.is_empty() {
        if let Some((_, tv)) = text_vec_norm_score
            && tv >= min_score
        {
            clause_scores.push(tv);
        } else if let Some(es) = exemplar_sim
            && es >= min_score
        {
            push_reason(format!("相似 {:.0}%", es.clamp(0.0, 1.0) * 100.0));
            clause_scores.push(es.clamp(0.0, 1.0));
        } else {
            return None;
        }
    }

    let mut total = clause_scores.iter().sum::<f32>() / clause_scores.len() as f32;
    // 若同时存在高分文本塔/样例向量，给综合分温和加成，让视觉更契合的帧排在最前
    if let Some((_, tv)) = text_vec_norm_score {
        total = (0.80 * total + 0.20 * tv).clamp(0.0, 1.0);
    }
    if let Some(es) = exemplar_sim {
        total = (0.85 * total + 0.15 * es.clamp(0.0, 1.0)).clamp(0.0, 1.0);
    }

    if total < min_score {
        return None;
    }

    Some(SemanticMatch {
        index,
        rel_path: rel_path.to_string(),
        score: total.clamp(0.0, 1.0),
        visual_similarity: best_visual_sim,
        reasons,
        is_reference: false,
    })
}

/// 将原型向量余弦映射至 `[0, 1]`（同时兼容文本原型 0.18..0.38 与图像原型 0.55..0.95）。
fn normalize_prototype_cosine(cos: f32) -> f32 {
    if !cos.is_finite() {
        return 0.0;
    }
    ((cos - TEXT_COS_FLOOR) / TEXT_COS_SPAN).clamp(0.0, 1.0)
}

fn evaluate_intent(
    intent: SemanticIntent,
    meta: &CaptureMeta,
    emb: Option<&PhotoEmbedding>,
    prototypes: Option<&SemanticPrototypeBank>,
) -> (f32, Option<String>, Option<f32>) {
    let proto_cos = prototypes
        .and_then(|bank| bank.get(intent.canonical_concept()))
        .and_then(|pv| emb.and_then(|e| cosine_similarity(pv, &e.vector)));
    let proto_norm = proto_cos.map(normalize_prototype_cosine).unwrap_or(0.0);

    let has_kw = |needles: &[&str]| -> bool {
        meta.keywords.iter().any(|k| {
            let kl = k.to_lowercase();
            needles.iter().any(|n| kl.contains(n))
        }) || meta.active_auto_tags().any(|t| {
            let ll = t.label.to_lowercase();
            let kl = t.tag_key.to_lowercase();
            needles.iter().any(|n| ll.contains(n) || kl.contains(n))
        }) || {
            let name = meta.base_name.to_lowercase();
            needles.iter().any(|n| name.contains(n))
        }
    };

    let effective_bif = meta.effective_in_flight();

    match intent {
        SemanticIntent::InFlight => {
            let bif_margin = emb.and_then(|e| {
                e.bif_margin
                    .or_else(|| prototypes.and_then(|b| b.bif_margin(&e.vector)))
            });
            let mut score = 0.0_f32;
            let mut reason: Option<String> = None;
            if effective_bif == Some(true) {
                score = 0.88;
                reason = Some("飞版".to_string());
            }
            if let Some(m) = bif_margin {
                if m > 0.02 {
                    let boost = (0.55 + (m * 4.0).clamp(0.0, 0.42)).clamp(0.0, 0.98);
                    if effective_bif == Some(true) {
                        score = score.max(boost);
                    } else if effective_bif.is_none() {
                        score = score.max(boost * 0.9);
                        reason = Some("飞版语义".to_string());
                    }
                } else if m < -0.04 && effective_bif != Some(true) {
                    score = 0.0;
                }
            }
            if proto_norm >= 0.50 && effective_bif != Some(false) {
                score = score.max(proto_norm * 0.92);
                if reason.is_none() {
                    reason = Some(format!("飞版 {:.0}%", proto_norm * 100.0));
                }
            }
            if score <= 0.0
                && (if effective_bif == Some(false) {
                    meta.keywords.iter().any(|k| {
                        let kl = k.to_lowercase();
                        ["飞版", "飞行", "展翅", "bif", "flight", "flying"]
                            .iter()
                            .any(|n| kl.contains(n))
                    })
                } else {
                    has_kw(&["飞版", "飞行", "展翅", "bif", "flight", "flying"])
                })
            {
                score = 0.72;
                reason = Some("飞版".to_string());
            }
            (score, reason, proto_cos)
        }

        SemanticIntent::Perched => {
            let bif_margin = emb.and_then(|e| {
                e.bif_margin
                    .or_else(|| prototypes.and_then(|b| b.bif_margin(&e.vector)))
            });
            let mut score = 0.0_f32;
            let mut reason = None;
            if effective_bif == Some(false) {
                score = 0.82;
                reason = Some("停栖".to_string());
            } else if let Some(m) = bif_margin
                && m < -0.02
                && effective_bif != Some(true)
            {
                score = (0.60 + ((-m) * 4.0).clamp(0.0, 0.32)).clamp(0.0, 0.94);
                reason = Some("停栖语义".to_string());
            }
            if proto_norm >= 0.50 && effective_bif != Some(true) {
                score = score.max(proto_norm * 0.9);
                if reason.is_none() {
                    reason = Some("停栖".to_string());
                }
            }
            if score <= 0.0 && has_kw(&["停栖", "站枝", "呆版", "perched"]) {
                score = 0.70;
                reason = Some("停栖".to_string());
            }
            (score, reason, proto_cos)
        }

        SemanticIntent::Flock => {
            let subj_cnt = meta.subjects.len();
            let mut score = 0.0_f32;
            let mut reason = None;
            if subj_cnt >= 2 {
                score = (0.76 + ((subj_cnt - 2) as f32 * 0.05).min(0.20)).clamp(0.0, 0.96);
                reason = Some(format!("群鸟 ×{subj_cnt}"));
            }
            if proto_norm >= 0.52 {
                score = score.max(proto_norm * 0.9);
                if reason.is_none() {
                    reason = Some("群鸟语义".to_string());
                }
            }
            if score <= 0.0 && has_kw(&["群鸟", "鸟群", "成群", "flock", "colony"]) {
                score = 0.72;
                reason = Some("群鸟".to_string());
            }
            (score, reason, proto_cos)
        }

        SemanticIntent::HighQualitySharp => {
            let q = meta.quality_score.filter(|v| v.is_finite());
            let sharp = meta.subject_sharpness.filter(|v| v.is_finite());
            let head = meta.head_sharpness.filter(|v| v.is_finite());
            let best_metric = head.or(sharp).or(q);
            let mut score = 0.0_f32;
            let mut reason = None;

            if let Some(qv) = q
                && qv >= 70.0
            {
                score = (0.72 + ((qv - 70.0) / 30.0) * 0.26).clamp(0.72, 0.98);
                reason = Some(format!("精焦 Q{qv:.0}"));
            } else if let Some(sv) = sharp
                && sv >= 70.0
            {
                score = (0.70 + ((sv - 70.0) / 30.0) * 0.25).clamp(0.70, 0.95);
                reason = Some(format!("锐度 {sv:.0}"));
            } else if let Some(hv) = head
                && hv >= 75.0
            {
                score = (0.72 + ((hv - 75.0) / 25.0) * 0.24).clamp(0.72, 0.96);
                reason = Some(format!("眼锐 {hv:.0}"));
            } else if matches!(meta.rating, Rating::Four | Rating::Five) {
                score = if meta.rating == Rating::Five {
                    0.76
                } else {
                    0.65
                };
                reason = Some(format!(
                    "{}★ 高分",
                    if meta.rating == Rating::Five { 5 } else { 4 }
                ));
            }
            if best_metric.is_none() && proto_norm >= 0.55 {
                score = score.max(proto_norm * 0.85);
                if reason.is_none() {
                    reason = Some("精焦".to_string());
                }
            }
            if score <= 0.0 && has_kw(&["精焦", "数毛", "高画质", "sharp", "crisp"]) {
                score = 0.68;
                reason = Some("精焦".to_string());
            }
            (score, reason, proto_cos)
        }

        SemanticIntent::TelephotoCloseUp => {
            let focal = meta.focal_length.as_deref().and_then(parse_focal_length_mm);
            let bbox_area = meta.taxon_bbox.map(|b| b.area());
            let mut score = 0.0_f32;
            let mut reason = None;

            if let Some(mm) = focal
                && mm >= 300.0
            {
                score = if mm >= 500.0 { 0.86 } else { 0.74 };
                reason = Some(format!("长焦 {:.0}mm", mm));
            }
            if let Some(area) = bbox_area
                && area >= 0.18
            {
                let close_s = (0.76 + ((area - 0.18) * 0.5).min(0.20)).clamp(0.76, 0.96);
                if close_s > score {
                    score = close_s;
                    if reason.is_none() {
                        reason = Some("特写构图".to_string());
                    }
                }
            }
            if proto_norm >= 0.52 {
                score = score.max(proto_norm * 0.88);
                if reason.is_none() {
                    reason = Some("特写".to_string());
                }
            }
            if score <= 0.0 && has_kw(&["长焦", "特写", "close", "telephoto", "portrait"]) {
                score = 0.70;
                reason = Some("长焦特写".to_string());
            }
            (score, reason, proto_cos)
        }

        SemanticIntent::WideHabitat => {
            let focal = meta.focal_length.as_deref().and_then(parse_focal_length_mm);
            let bbox_area = meta.taxon_bbox.map(|b| b.area());
            let mut score = 0.0_f32;
            let mut reason = None;

            if let Some(mm) = focal
                && mm <= 135.0
            {
                score = if mm <= 50.0 { 0.88 } else { 0.74 };
                reason = Some(format!("广角 {:.0}mm", mm));
            }
            if let Some(area) = bbox_area
                && area > 0.002
                && area <= 0.08
            {
                let hab_s = 0.78;
                if hab_s > score {
                    score = hab_s;
                    if reason.is_none() {
                        reason = Some("生境构图".to_string());
                    }
                }
            }
            if proto_norm >= 0.52 {
                score = score.max(proto_norm * 0.88);
                if reason.is_none() {
                    reason = Some("生境".to_string());
                }
            }
            if score <= 0.0 && has_kw(&["广角", "生境", "环境", "habitat", "wide", "landscape"])
            {
                score = 0.70;
                reason = Some("广角生境".to_string());
            }
            (score, reason, proto_cos)
        }

        SemanticIntent::Backlit => {
            let mut score = 0.0_f32;
            let mut reason = None;
            if proto_norm >= 0.48 {
                score = (proto_norm * 0.95).clamp(0.48, 0.96);
                reason = Some(format!("逆光 {:.0}%", proto_norm * 100.0));
            }
            if has_kw(&[
                "逆光",
                "剪影",
                "轮廓光",
                "夕阳",
                "晨光",
                "backlit",
                "silhouette",
                "golden",
            ]) {
                score = score.max(0.84);
                reason = Some("逆光".to_string());
            }
            // 晨昏黄金时段（05:00–07:59 / 16:30–19:59）作为无原型时的结构化光位线索
            if score <= 0.0
                && let Some((h, m)) = meta.date_taken.as_deref().and_then(parse_hour_minute)
            {
                let mins = h * 60 + m;
                let golden = (5 * 60..=7 * 60 + 45).contains(&mins)
                    || (16 * 60 + 30..=19 * 60 + 45).contains(&mins);
                if golden {
                    score = 0.56;
                    reason = Some(format!("晨昏光 {:02}:{:02}", h, m));
                }
            }
            (score, reason, proto_cos)
        }

        SemanticIntent::FeedingNesting => {
            let mut score = 0.0_f32;
            let mut reason = None;
            if proto_norm >= 0.48 {
                score = (proto_norm * 0.95).clamp(0.48, 0.96);
                reason = Some(format!("育雏喂食 {:.0}%", proto_norm * 100.0));
            }
            if has_kw(&[
                "育雏", "喂食", "哺育", "筑巢", "捕食", "叼鱼", "觅食", "求偶", "feeding",
                "nesting", "foraging", "hunting", "chicks",
            ]) {
                score = score.max(0.86);
                reason = Some("育雏喂食".to_string());
            }
            (score, reason, proto_cos)
        }

        SemanticIntent::LowLightHighIso => {
            let mut score = 0.0_f32;
            let mut reason = None;
            if let Some(iso) = meta.iso
                && iso >= 1600
            {
                score = if iso >= 3200 { 0.88 } else { 0.74 };
                reason = Some(format!("ISO {iso}"));
            }
            if proto_norm >= 0.52 {
                score = score.max(proto_norm * 0.88);
                if reason.is_none() {
                    reason = Some("暗光".to_string());
                }
            }
            if score <= 0.0 && has_kw(&["暗光", "弱光", "高感", "夜景", "low light", "night"])
            {
                score = 0.70;
                reason = Some("暗光".to_string());
            }
            (score, reason, proto_cos)
        }

        SemanticIntent::WaterWetland => {
            let mut score = 0.0_f32;
            let mut reason = None;
            if proto_norm >= 0.48 {
                score = (proto_norm * 0.95).clamp(0.48, 0.96);
                reason = Some(format!("湿地 {:.0}%", proto_norm * 100.0));
            }
            if has_kw(&[
                "湿地", "水面", "涉水", "倒影", "水鸟", "湖面", "戏水", "wetland", "water",
                "wading", "swimming",
            ]) {
                score = score.max(0.84);
                reason = Some("水鸟湿地".to_string());
            }
            if score <= 0.0 && is_waterbird_species(meta) {
                score = 0.74;
                reason = Some("水鸟".to_string());
            }
            (score, reason, proto_cos)
        }
    }
}

/// 判断单个自由文本词项是否命中 `CaptureMeta` 的结构化数据库字段（物种名、拉丁名、关键词、标签、器材、文件名）。
pub fn matches_metadata_term(meta: &CaptureMeta, term: &str) -> bool {
    match_metadata_term(meta, term).0 > 0.0
}

/// 自由文本词项与 `CaptureMeta` 结构化字段的匹配与打分（物种名优先于文件名/器材）。
fn match_metadata_term(meta: &CaptureMeta, term: &str) -> (f32, Option<String>) {
    if term.is_empty() {
        return (0.0, None);
    }
    if let Some(sp) = meta.taxon_name.as_deref()
        && sp.to_lowercase().contains(term)
    {
        let exact = sp.to_lowercase() == term;
        return (if exact { 0.96 } else { 0.88 }, Some(sp.to_string()));
    }
    for subj in &meta.subjects {
        if subj.display_name.to_lowercase().contains(term) {
            return (0.86, Some(subj.display_name.clone()));
        }
        if !subj.latin_name.is_empty() && subj.latin_name.to_lowercase().contains(term) {
            let label = if !subj.display_name.is_empty() && subj.display_name != "<未识别>" {
                subj.display_name.clone()
            } else {
                subj.latin_name.clone()
            };
            return (0.86, Some(label));
        }
    }
    if let Some(kw) = meta
        .keywords
        .iter()
        .find(|k| k.to_lowercase().contains(term))
    {
        return (0.82, Some(kw.clone()));
    }
    if let Some(tag) = meta
        .active_auto_tags()
        .find(|t| t.label.to_lowercase().contains(term) || t.tag_key.to_lowercase().contains(term))
    {
        return (0.80, Some(tag.label.clone()));
    }
    if let Some(lens) = meta.lens.as_deref()
        && lens.to_lowercase().contains(term)
    {
        return (0.76, Some(lens.to_string()));
    }
    if let Some(model) = meta.camera_model.as_deref()
        && model.to_lowercase().contains(term)
    {
        return (0.74, Some(model.to_string()));
    }
    if let Some(make) = meta.camera_make.as_deref()
        && make.to_lowercase().contains(term)
    {
        return (0.72, Some(make.to_string()));
    }
    if let Some(fl) = meta.focal_length.as_deref()
        && fl.to_lowercase().contains(term)
    {
        return (0.72, Some(fl.to_string()));
    }
    if meta.display_name().to_lowercase().contains(term) {
        return (0.70, None);
    }
    (0.0, None)
}

/// 常见湿地/水鸟中文与拉丁属名启发式匹配（无概念原型时的结构化湿地召回）。
fn is_waterbird_species(meta: &CaptureMeta) -> bool {
    const WATERBIRD_CN: &[&str] = &[
        "鹭",
        "鹤",
        "鸭",
        "鸥",
        "鹬",
        "鸻",
        "翠鸟",
        "琵鹭",
        "鸬鹚",
        "潜鸟",
        "鹅",
        "雁",
        "天鹅",
        "鹈鹕",
        "鹮",
        "秧鸡",
        "鸊鷉",
        "䴙䴘",
        "骨顶鸡",
        "水雉",
        "黑翅长脚鹬",
        "反嘴鹬",
        "秋沙鸭",
        "鸳鸯",
        "渔鸥",
        "燕鸥",
        "翠",
    ];
    const WATERBIRD_LATIN: &[&str] = &[
        "egretta",
        "ardea",
        "anas",
        "aythya",
        "alcedo",
        "platalea",
        "grus",
        "larus",
        "sterna",
        "charadrius",
        "calidris",
        "tringa",
        "phalacrocorax",
        "podiceps",
        "cygnus",
        "anser",
        "fulica",
        "gallinula",
        "himantopus",
        "recurvirostra",
    ];
    let check_name = |name: &str| -> bool {
        let lower = name.to_lowercase();
        WATERBIRD_CN.iter().any(|k| name.contains(k))
            || WATERBIRD_LATIN.iter().any(|k| lower.contains(k))
    };
    if meta.taxon_name.as_deref().is_some_and(check_name) {
        return true;
    }
    meta.subjects
        .iter()
        .any(|s| check_name(&s.display_name) || check_name(&s.latin_name))
}

/// 解析焦距字符串（如 `"600mm"`, `"200-600mm"`, `"400.0 mm"`）中的首个数值（mm）。
pub fn parse_focal_length_mm(s: &str) -> Option<f64> {
    let mut buf = String::new();
    let mut found = false;
    let mut dot = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            buf.push(c);
            found = true;
        } else if c == '.' && found && !dot {
            buf.push(c);
            dot = true;
        } else if found {
            break;
        }
    }
    found.then(|| buf.parse::<f64>().ok()).flatten()
}

/// 从 EXIF `date_taken`（如 `"2026:12:15 06:30:12"` 或 `"2026-12-15T17:45:00"`）提取 `(hour, minute)`。
fn parse_hour_minute(date_taken: &str) -> Option<(u32, u32)> {
    let s = date_taken.trim();
    if s.len() < 16 {
        return None;
    }
    let sep_idx = s.find([' ', 'T'])?;
    let time_part = &s[sep_idx + 1..];
    if time_part.len() < 5 {
        return None;
    }
    let h: u32 = time_part.get(0..2)?.parse().ok()?;
    let m: u32 = time_part.get(3..5)?.parse().ok()?;
    (h < 24 && m < 60).then_some((h, m))
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_domain::{BBox, Capture, ImageFormat, SourceFile, SubjectSummary};
    use std::path::PathBuf;

    fn make_meta(name: &str, idx: usize) -> CaptureMeta {
        CaptureMeta::from_capture(
            &Capture {
                base_name: name.into(),
                source_files: vec![SourceFile {
                    path: PathBuf::from(format!("/photos/{name}.jpg")),
                    format: ImageFormat::Jpeg,
                    file_size: Some(2_000_000),
                }],
                primary_index: 0,
            },
            idx,
        )
    }

    fn make_emb(v: Vec<f32>, bif_margin: Option<f32>) -> PhotoEmbedding {
        PhotoEmbedding::new_bioclip(v, None, None, bif_margin, "2026-12-15T00:00:00Z".into())
    }

    #[test]
    fn test_parse_multilingual_semantic_queries() {
        let q1 = parse_semantic_query("白鹭飞版精焦");
        assert!(q1.intents.contains(&SemanticIntent::InFlight));
        assert!(q1.intents.contains(&SemanticIntent::HighQualitySharp));
        assert_eq!(q1.text_terms, vec!["白鹭"]);

        let q2 = parse_semantic_query("Egretta in flight flock");
        assert!(q2.intents.contains(&SemanticIntent::InFlight));
        assert!(q2.intents.contains(&SemanticIntent::Flock));
        assert_eq!(q2.text_terms, vec!["egretta"]);

        let q3 = parse_semantic_query("育雏/喂食 逆光 600mm");
        assert!(q3.intents.contains(&SemanticIntent::FeedingNesting));
        assert!(q3.intents.contains(&SemanticIntent::Backlit));
        assert_eq!(q3.text_terms, vec!["600mm"]);

        let q4 = parse_semantic_query("广角生境 wide angle");
        assert_eq!(q4.intents, vec![SemanticIntent::WideHabitat]);
        assert!(q4.text_terms.is_empty());

        // 确保英文词边界不误拆普通单词
        let q5 = parse_semantic_query("DSC_worldwide_01");
        assert!(q5.intents.is_empty());
        assert_eq!(q5.text_terms, vec!["dsc_worldwide_01"]);
    }

    #[test]
    fn test_visual_similarity_ranking_and_threshold_and_self_toggle() {
        let items = vec![
            make_meta("ref_egret", 0),
            make_meta("very_similar", 1),
            make_meta("somewhat_similar", 2),
            make_meta("unrelated", 3),
        ];
        let rels: Vec<String> = vec![
            "ref_egret.jpg".into(),
            "very_similar.jpg".into(),
            "somewhat_similar.jpg".into(),
            "unrelated.jpg".into(),
        ];

        let mut embs = HashMap::new();
        embs.insert(
            "ref_egret.jpg".into(),
            make_emb(vec![1.0, 0.0, 0.0, 0.0], None),
        );
        embs.insert(
            "very_similar.jpg".into(),
            make_emb(vec![0.96, 0.28, 0.0, 0.0], None),
        );
        embs.insert(
            "somewhat_similar.jpg".into(),
            make_emb(vec![0.70, 0.71, 0.0, 0.0], None),
        );
        embs.insert(
            "unrelated.jpg".into(),
            make_emb(vec![0.0, 0.0, 1.0, 0.0], None),
        );

        let ref_vec = embs["ref_egret.jpg"].vector.clone();

        // 默认跳过自身，阈值 0.65 -> 按相似度降序返回 [1, 2]，过滤掉 3
        let opts = SimilarityOptions {
            min_similarity: 0.65,
            include_self: false,
            ..Default::default()
        };
        let hits = rank_visual_similarity(
            &items,
            &rels,
            &embs,
            &ref_vec,
            None,
            Some("ref_egret.jpg"),
            &opts,
        );
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].index, 1);
        assert_eq!(hits[1].index, 2);
        assert!(hits[0].score > 0.95);
        assert!(hits[1].score > 0.68 && hits[1].score < 0.72);
        assert!(hits[0].primary_badge().unwrap().starts_with("相似 "));

        // 开启 include_self -> 参考图排第一并标记 is_reference
        let opts_self = SimilarityOptions {
            min_similarity: 0.65,
            include_self: true,
            ..Default::default()
        };
        let hits_self = rank_visual_similarity(
            &items,
            &rels,
            &embs,
            &ref_vec,
            None,
            Some("ref_egret.jpg"),
            &opts_self,
        );
        assert_eq!(hits_self.len(), 3);
        assert_eq!(hits_self[0].index, 0);
        assert!(hits_self[0].is_reference);
        assert_eq!(hits_self[0].primary_badge().as_deref(), Some("参考图"));
    }

    #[test]
    fn test_hybrid_search_structured_and_prototypes_and_bif() {
        let mut m0 = make_meta("egret_flight", 0);
        m0.taxon_name = Some("白鹭".into());
        m0.is_in_flight = Some(true);
        m0.quality_score = Some(88.0);
        m0.subject_sharpness = Some(85.0);
        m0.focal_length = Some("600mm".into());

        let mut m1 = make_meta("egret_perched", 1);
        m1.taxon_name = Some("白鹭".into());
        m1.is_in_flight = Some(false);
        m1.quality_score = Some(52.0);
        m1.focal_length = Some("35mm".into());
        m1.taxon_bbox = Some(BBox::new(0.45, 0.45, 0.55, 0.55));

        let mut m2 = make_meta("sparrow_flock", 2);
        m2.taxon_name = Some("树麻雀".into());
        m2.subjects = vec![
            SubjectSummary {
                index: 0,
                display_name: "树麻雀".into(),
                latin_name: "Passer montanus".into(),
                ..Default::default()
            },
            SubjectSummary {
                index: 1,
                display_name: "树麻雀".into(),
                latin_name: "Passer montanus".into(),
                ..Default::default()
            },
            SubjectSummary {
                index: 2,
                display_name: "树麻雀".into(),
                latin_name: "Passer montanus".into(),
                ..Default::default()
            },
        ];

        let mut m3 = make_meta("kingfisher_feeding", 3);
        m3.taxon_name = Some("普通翠鸟".into());
        m3.date_taken = Some("2026:12:15 06:40:00".into());

        let items = vec![m0, m1, m2, m3];
        let rels: Vec<String> = vec![
            "egret_flight.jpg".into(),
            "egret_perched.jpg".into(),
            "sparrow_flock.jpg".into(),
            "kingfisher_feeding.jpg".into(),
        ];

        // 构造概念原型库与嵌入向量：让 m3 的向量高度贴合 "feeding" 原型
        let mut bank = SemanticPrototypeBank::default();
        bank.insert_concept("feeding", vec![0.0, 0.0, 1.0, 0.0], &["育雏".into()]);
        bank.insert_concept("in_flight", vec![1.0, 0.0, 0.0, 0.0], &["飞版".into()]);
        bank.insert_concept("perched", vec![0.0, 1.0, 0.0, 0.0], &["停栖".into()]);

        let mut embs = HashMap::new();
        embs.insert(
            "egret_flight.jpg".into(),
            make_emb(vec![0.95, 0.05, 0.0, 0.0], Some(0.18)),
        );
        embs.insert(
            "egret_perched.jpg".into(),
            make_emb(vec![0.05, 0.95, 0.0, 0.0], Some(-0.16)),
        );
        embs.insert(
            "kingfisher_feeding.jpg".into(),
            make_emb(vec![0.0, 0.0, 0.98, 0.20], None),
        );

        let mut ctx = HybridSearchContext::new(&embs);
        ctx.prototypes = Some(&bank);

        // 1. "飞版" 与 "in flight" 均精准召回 m0
        let r_cn = search_hybrid(&items, &rels, "飞版", &ctx);
        assert_eq!(r_cn.len(), 1);
        assert_eq!(r_cn[0].index, 0);

        let r_en = search_hybrid(&items, &rels, "in flight", &ctx);
        assert_eq!(r_en.len(), 1);
        assert_eq!(r_en[0].index, 0);

        // 2. "群鸟" / "flock" 召回多主体 m2
        let r_flock = search_hybrid(&items, &rels, "flock", &ctx);
        assert_eq!(r_flock.len(), 1);
        assert_eq!(r_flock[0].index, 2);
        assert!(r_flock[0].reasons.iter().any(|r| r.contains("群鸟")));

        // 3. "白鹭 飞版 精焦" 组合查询精准筛掉停栖低分白鹭 m1，只留 m0
        let r_combo = search_hybrid(&items, &rels, "白鹭 飞版 精焦", &ctx);
        assert_eq!(r_combo.len(), 1);
        assert_eq!(r_combo[0].index, 0);

        // 4. "广角生境" 命中 35mm 小主体 m1
        let r_wide = search_hybrid(&items, &rels, "广角生境", &ctx);
        assert_eq!(r_wide.len(), 1);
        assert_eq!(r_wide[0].index, 1);

        // 5. "育雏/喂食" 通过概念原型库向量命中 m3（即便元数据无关键词）
        let r_feed = search_hybrid(&items, &rels, "育雏/喂食", &ctx);
        assert_eq!(r_feed.len(), 1);
        assert_eq!(r_feed[0].index, 3);
        assert!(r_feed[0].visual_similarity.unwrap() > 0.9);

        // 6. 物种名 / 拉丁名自由查询兼容
        let r_latin = search_hybrid(&items, &rels, "Passer montanus", &ctx);
        assert_eq!(r_latin.len(), 1);
        assert_eq!(r_latin[0].index, 2);
    }

    #[test]
    fn test_prototype_bank_loads_both_json_formats_and_bif_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        std::fs::write(
            tmp.path().join(SEMANTIC_PROTOTYPES_FILE),
            r#"{"concepts":{"feeding":{"vector":[0.0,1.0,0.0,0.0],"aliases":["喂食","育雏"]}}}"#,
        )
        .unwrap();
        std::fs::write(
            tmp.path().join(BIF_PROTOTYPES_FILE),
            r#"{"in_flight":[1.0,0.0,0.0,0.0],"perched":[0.0,0.0,1.0,0.0]}"#,
        )
        .unwrap();

        let bank = SemanticPrototypeBank::load_from_dirs(&[tmp.path()]);
        assert_eq!(bank.concept_count(), 3);
        assert!(bank.get("喂食").is_some());
        assert!(bank.get("育雏").is_some());
        assert!(bank.get("in_flight").is_some());
        assert!(bank.get("perched").is_some());

        let margin = bank.bif_margin(&[1.0, 0.0, 0.0, 0.0]).unwrap();
        assert!((margin - 1.0).abs() < 1e-5);
    }

    #[test]
    fn test_hybrid_search_respects_rejected_bif_and_custom_auto_tags() {
        let mut m0 = make_meta("egret_01_bif", 0);
        m0.taxon_name = Some("白鹭".into());
        m0.is_in_flight = Some(true);
        m0.auto_tags = vec![photo_domain::PhotoTag {
            tag_key: photo_domain::TAG_KEY_IN_FLIGHT.into(),
            label: "飞版".into(),
            namespace: "pose".into(),
            plugin_id: "pitta.bundled.bird-pose-tagger".into(),
            confidence: 0.72,
            status: photo_domain::TagStatus::Rejected,
            show_badge: true,
            updated_at: "2026-12-16T00:00:00Z".into(),
        }];

        let mut m1 = make_meta("ai_feeding", 1);
        m1.taxon_name = Some("翠鸟".into());
        m1.auto_tags = vec![photo_domain::PhotoTag {
            tag_key: "behavior:feeding".into(),
            label: "觅食".into(),
            namespace: "behavior".into(),
            plugin_id: "org.example.behavior".into(),
            confidence: 0.88,
            status: photo_domain::TagStatus::Auto,
            show_badge: false,
            updated_at: "2026-12-16T00:00:00Z".into(),
        }];

        let items = vec![m0, m1];
        let rels = vec!["egret_01_bif.jpg".into(), "ai_feeding.jpg".into()];
        let embs = HashMap::new();
        let ctx = HybridSearchContext::new(&embs);

        let r_bif = search_hybrid(&items, &rels, "飞版", &ctx);
        assert!(
            r_bif.is_empty(),
            "已否决飞版标签即便文件名含 bif 也不应继续被飞版语义命中"
        );

        let r_feed = search_hybrid(&items, &rels, "育雏", &ctx);
        assert_eq!(r_feed.len(), 1);
        assert_eq!(r_feed[0].index, 1);
    }
}
