//! 独立轻量级多语种双塔 ONNX VLM 语义检索引擎（`google/siglip2-base-patch16-224` INT8）。
//!
//! - 零 BioCLIP / `tokenizers` C++/Rust 重依赖：纯 Rust 解析 HuggingFace `tokenizer.json`
//!   （兼容 SentencePiece-BPE `["a", "b"]` 数组对与 `"a b"` 字符串两种 `merges` 形态、`byte_fallback` `<0xXX>`、
//!   `<eos>` 终止符与 64 定长右填充）。
//! - 图像塔 + 文本塔双 ONNX Runtime 会话：支持 `preprocessor_config.json` 均值/标准差/尺寸自适应，
//!   并在初始化时预计算中英双语「飞版 vs 停栖」零样本锚点向量，使每张入库照片自动获得 `bif_margin`。

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::path::{Path, PathBuf};

use image::{DynamicImage, GenericImageView, RgbImage, imageops::FilterType};
use ort::session::{Session, SessionInputValue, SessionInputs};
use ort::value::{Tensor, TensorElementType};
use photo_domain::{BBox, cosine_similarity, l2_normalize_vec};
use photo_recognize::Backend;
use serde::Deserialize;
use serde::de::{self, SeqAccess, Visitor};

use crate::{load_cpu_model, load_model};

/// SigLIP 2 Base Patch16-224 嵌入向量空间稳定标识。
pub const SIGLIP2_EMBED_SPACE: &str = "siglip2-base-p16-224";
/// SigLIP 2 Base 默认特征维度。
pub const SIGLIP2_DEFAULT_DIM: usize = 768;
/// SigLIP 2 Base 默认输入图像边长。
pub const SIGLIP2_IMAGE_SIZE: u32 = 224;
/// SigLIP 2 Base 默认最大文本序列长度。
pub const SIGLIP2_MAX_SEQ_LEN: usize = 64;

/// 零样本「飞版」多语锚点提示词（用于自动计算 `PhotoEmbedding::bif_margin`）。
pub const SIGLIP2_FLIGHT_PROMPT: &str = "飞版展翅飞行中的鸟 bird in flight flying";
/// 零样本「停栖」多语锚点提示词（用于自动计算 `PhotoEmbedding::bif_margin`）。
pub const SIGLIP2_PERCHED_PROMPT: &str = "停栖站在树枝或地面上的鸟 perched bird standing";

const SENTENCEPIECE_SPACE: char = '▁';
const SENTENCEPIECE_SPACE_STR: &str = "▁";

// ============================================================================
// 1. 纯 Rust `tokenizer.json` SentencePiece-BPE 分词器
// ============================================================================

struct MergePair(String, String);

impl<'de> Deserialize<'de> for MergePair {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct MergePairVisitor;

        impl<'de> Visitor<'de> for MergePairVisitor {
            type Value = MergePair;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("BPE merge entry as [\"a\", \"b\"] or \"a b\"")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                let (left, right) = value
                    .split_once(' ')
                    .ok_or_else(|| E::custom(format!("无效 BPE merge 字符串: {value:?}")))?;
                Ok(MergePair(left.to_owned(), right.to_owned()))
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                self.visit_str(&value)
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let left: String = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(0, &self))?;
                let right: String = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(1, &self))?;
                // 忽略潜在多余字段，保持强前向兼容
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(MergePair(left, right))
            }
        }

        deserializer.deserialize_any(MergePairVisitor)
    }
}

#[derive(Deserialize)]
struct RawAddedToken {
    id: u32,
    content: String,
}

#[derive(Deserialize)]
struct RawPaddingStrategyObj {
    #[serde(rename = "Fixed")]
    fixed: Option<usize>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawPaddingStrategy {
    Named(#[allow(dead_code)] String),
    FixedObj(RawPaddingStrategyObj),
}

#[derive(Deserialize)]
struct RawPaddingConfig {
    #[serde(default)]
    strategy: Option<RawPaddingStrategy>,
    #[serde(default)]
    length: Option<usize>,
    #[serde(default)]
    pad_id: Option<u32>,
    #[serde(default)]
    pad_token: Option<String>,
}

#[derive(Deserialize)]
struct RawTruncationConfig {
    #[serde(default)]
    max_length: Option<usize>,
}

#[derive(Deserialize)]
struct RawModelConfig {
    vocab: HashMap<String, u32>,
    #[serde(default)]
    merges: Vec<MergePair>,
    #[serde(default)]
    unk_token: Option<String>,
    #[serde(default)]
    byte_fallback: Option<bool>,
    #[serde(default)]
    ignore_merges: Option<bool>,
}

#[derive(Deserialize)]
struct RawTokenizerJson {
    #[serde(default)]
    added_tokens: Vec<RawAddedToken>,
    #[serde(default)]
    normalizer: Option<serde_json::Value>,
    #[serde(default)]
    pre_tokenizer: Option<serde_json::Value>,
    #[serde(default)]
    post_processor: Option<serde_json::Value>,
    #[serde(default)]
    padding: Option<RawPaddingConfig>,
    #[serde(default)]
    truncation: Option<RawTruncationConfig>,
    model: RawModelConfig,
}

#[inline]
fn encode_merge_key(buf: &mut String, left: &str, right: &str) {
    buf.clear();
    let _ = write!(buf, "{}:{}{}", left.len(), left, right);
}

fn normalizer_uses_metaspace(norm: Option<&serde_json::Value>, vocab: &HashMap<String, u32>) -> (bool, bool) {
    let Some(v) = norm else {
        let has_sp = vocab.contains_key(SENTENCEPIECE_SPACE_STR)
            || vocab.keys().any(|k| k.starts_with(SENTENCEPIECE_SPACE));
        return (has_sp, false);
    };
    fn scan(v: &serde_json::Value) -> (bool, bool) {
        let ty = v.get("type").and_then(serde_json::Value::as_str).unwrap_or("");
        match ty {
            "Replace" => {
                let content = v.get("content").and_then(serde_json::Value::as_str).unwrap_or("");
                (content == SENTENCEPIECE_SPACE_STR, false)
            }
            "Metaspace" => {
                let add_prefix = v
                    .get("add_prefix_space")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false)
                    || matches!(
                        v.get("prepend_scheme").and_then(serde_json::Value::as_str),
                        Some("always" | "first")
                    );
                (true, add_prefix)
            }
            "Sequence" => {
                let mut use_sp = false;
                let mut add_prefix = false;
                if let Some(arr) = v.get("normalizers").and_then(serde_json::Value::as_array) {
                    for item in arr {
                        let (s, p) = scan(item);
                        use_sp |= s;
                        add_prefix |= p;
                    }
                }
                (use_sp, add_prefix)
            }
            _ => (false, false),
        }
    }
    let (s, p) = scan(v);
    if s {
        (true, p)
    } else {
        let has_sp = vocab.contains_key(SENTENCEPIECE_SPACE_STR)
            || vocab.keys().any(|k| k.starts_with(SENTENCEPIECE_SPACE));
        (has_sp, false)
    }
}

fn parse_post_processor_tokens(
    post: Option<&serde_json::Value>,
    vocab: &HashMap<String, u32>,
) -> (Option<u32>, Option<u32>, bool) {
    let default_eos = vocab
        .get("<eos>")
        .or_else(|| vocab.get("<|endoftext|>"))
        .or_else(|| vocab.get("</s>"))
        .copied();
    let Some(v) = post else {
        return (None, Some(default_eos.unwrap_or(1)), true);
    };

    let resolve_special_id = |name: &str| -> Option<u32> {
        v.get("special_tokens")
            .and_then(|st| st.get(name))
            .and_then(|entry| entry.get("ids"))
            .and_then(serde_json::Value::as_array)
            .and_then(|ids| ids.first())
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .or_else(|| vocab.get(name).copied())
    };

    let mut leading_bos: Option<u32> = None;
    let mut trailing_eos: Option<u32> = None;
    let mut saw_sequence = false;

    if let Some(single) = v.get("single").and_then(serde_json::Value::as_array) {
        for item in single {
            if item.get("Sequence").is_some() {
                saw_sequence = true;
            } else if let Some(sp) = item.get("SpecialToken")
                && let Some(tok_name) = sp.get("id").and_then(serde_json::Value::as_str)
            {
                if !saw_sequence {
                    leading_bos = resolve_special_id(tok_name);
                } else {
                    trailing_eos = resolve_special_id(tok_name);
                }
            }
        }
        let add_eos = trailing_eos.is_some();
        return (leading_bos, trailing_eos.or(default_eos), add_eos);
    }

    // 兼容 CLIP `ByteLevel` / `RobertaProcessing` 等其它 post_processor 结构
    if let Some(bos_arr) = v.get("bos").and_then(serde_json::Value::as_array)
        && let Some(id) = bos_arr.get(1).and_then(serde_json::Value::as_u64)
    {
        leading_bos = u32::try_from(id).ok();
    }
    if let Some(eos_arr) = v.get("eos").and_then(serde_json::Value::as_array)
        && let Some(id) = eos_arr.get(1).and_then(serde_json::Value::as_u64)
    {
        trailing_eos = u32::try_from(id).ok();
    }
    let eos = trailing_eos.or(default_eos).or(Some(1));
    (leading_bos, eos, true)
}

/// 纯 Rust 轻量级 SentencePiece-BPE 分词器（兼容 `google/siglip2-base-patch16-224` `tokenizer.json`）。
pub struct Siglip2Tokenizer {
    vocab: HashMap<String, u32>,
    /// 紧凑无碰撞键 `"{left.len()}:{left}{right}" -> merge_rank`
    merge_ranks: HashMap<Box<str>, u32>,
    byte_tokens: [Option<u32>; 256],
    byte_fallback: bool,
    ignore_merges: bool,
    use_metaspace: bool,
    add_prefix_space: bool,
    has_cross_metaspace_merges: bool,
    max_len: usize,
    pad_id: u32,
    eos_id: u32,
    add_eos: bool,
    bos_id: Option<u32>,
    unk_id: u32,
}

impl Siglip2Tokenizer {
    /// 从磁盘 `tokenizer.json` 文件解析分词器。
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("读取 tokenizer.json 失败 ({}): {e}", path.display()))?;
        Self::from_json_str(&text)
    }

    /// 从 `tokenizer.json` 字符串解析分词器。
    pub fn from_json_str(raw: &str) -> Result<Self, String> {
        let parsed: RawTokenizerJson =
            serde_json::from_str(raw).map_err(|e| format!("解析 tokenizer.json 失败: {e}"))?;
        let _ = &parsed.pre_tokenizer;

        let mut vocab = parsed.model.vocab;
        for added in parsed.added_tokens {
            vocab.entry(added.content).or_insert(added.id);
        }
        if vocab.is_empty() {
            return Err("tokenizer.json model.vocab 为空".to_owned());
        }

        let mut merge_ranks = HashMap::with_capacity(parsed.model.merges.len());
        let mut key_buf = String::with_capacity(64);
        let mut has_cross_metaspace_merges = false;
        for (rank, MergePair(left, right)) in parsed.model.merges.into_iter().enumerate() {
            if right.starts_with(SENTENCEPIECE_SPACE)
                && !left.is_empty()
                && !left.chars().all(|c| c == SENTENCEPIECE_SPACE)
            {
                has_cross_metaspace_merges = true;
            }
            encode_merge_key(&mut key_buf, &left, &right);
            if let Ok(r) = u32::try_from(rank) {
                merge_ranks.entry(key_buf.clone().into_boxed_str()).or_insert(r);
            }
        }

        let mut byte_tokens = [None; 256];
        let mut detected_byte_tokens = 0usize;
        for b in 0u16..=255 {
            let tag = format!("<0x{b:02X}>");
            if let Some(&id) = vocab.get(&tag) {
                byte_tokens[b as usize] = Some(id);
                detected_byte_tokens += 1;
            }
        }
        let byte_fallback = parsed
            .model
            .byte_fallback
            .unwrap_or(detected_byte_tokens == 256);
        let ignore_merges = parsed.model.ignore_merges.unwrap_or(false);

        let pad_id = parsed
            .padding
            .as_ref()
            .and_then(|p| {
                p.pad_id
                    .or_else(|| p.pad_token.as_deref().and_then(|t| vocab.get(t).copied()))
            })
            .or_else(|| vocab.get("<pad>").copied())
            .unwrap_or(0);

        let max_len = parsed
            .padding
            .as_ref()
            .and_then(|p| {
                p.length.or_else(|| match &p.strategy {
                    Some(RawPaddingStrategy::FixedObj(obj)) => obj.fixed,
                    _ => None,
                })
            })
            .or_else(|| parsed.truncation.as_ref().and_then(|t| t.max_length))
            .filter(|&n| n >= 2)
            .unwrap_or(SIGLIP2_MAX_SEQ_LEN);

        let (bos_id, eos_opt, add_eos) =
            parse_post_processor_tokens(parsed.post_processor.as_ref(), &vocab);
        let eos_id = eos_opt.unwrap_or(1);

        let unk_id = parsed
            .model
            .unk_token
            .as_deref()
            .and_then(|t| vocab.get(t).copied())
            .or_else(|| vocab.get("<unk>").copied())
            .unwrap_or(3);

        let (use_metaspace, add_prefix_space) =
            normalizer_uses_metaspace(parsed.normalizer.as_ref(), &vocab);

        Ok(Self {
            vocab,
            merge_ranks,
            byte_tokens,
            byte_fallback,
            ignore_merges,
            use_metaspace,
            add_prefix_space,
            has_cross_metaspace_merges,
            max_len,
            pad_id,
            eos_id,
            add_eos,
            bos_id,
            unk_id,
        })
    }

    pub fn vocab_size(&self) -> usize {
        self.vocab.len()
    }

    pub fn max_len(&self) -> usize {
        self.max_len
    }

    pub fn pad_id(&self) -> u32 {
        self.pad_id
    }

    pub fn eos_id(&self) -> u32 {
        self.eos_id
    }

    pub fn bos_id(&self) -> Option<u32> {
        self.bos_id
    }

    pub fn unk_id(&self) -> u32 {
        self.unk_id
    }

    pub fn byte_fallback(&self) -> bool {
        self.byte_fallback
    }

    /// 按分词器默认 `max_len`（SigLIP 2 为 64）编码文本，返回 `(input_ids, attention_mask)`。
    pub fn encode(&self, text: &str) -> (Vec<i64>, Vec<i64>) {
        self.encode_with_max_len(text, self.max_len)
    }

    /// 按指定序列长度 `target_len` 编码文本（追加 `<eos>` 并右填充 `<pad>`）。
    pub fn encode_with_max_len(&self, text: &str, target_len: usize) -> (Vec<i64>, Vec<i64>) {
        let max_len = target_len.max(2);
        let content_ids = self.encode_content_tokens(text);

        let reserved = usize::from(self.bos_id.is_some()) + usize::from(self.add_eos);
        let max_content = max_len.saturating_sub(reserved);

        let mut input_ids = Vec::with_capacity(max_len);
        let mut attention_mask = Vec::with_capacity(max_len);

        if let Some(bos) = self.bos_id
            && input_ids.len() < max_len
        {
            input_ids.push(i64::from(bos));
            attention_mask.push(1);
        }

        for &id in content_ids.iter().take(max_content) {
            input_ids.push(i64::from(id));
            attention_mask.push(1);
        }

        if self.add_eos && input_ids.len() < max_len {
            input_ids.push(i64::from(self.eos_id));
            attention_mask.push(1);
        }

        while input_ids.len() < max_len {
            input_ids.push(i64::from(self.pad_id));
            attention_mask.push(0);
        }

        (input_ids, attention_mask)
    }

    fn encode_content_tokens(&self, text: &str) -> Vec<u32> {
        // SigLIP 2 训练文本统一为小写（英文/拉丁字母转小写，中文/CJK 原样保留），折叠多余空白
        let collapsed: String = text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        if collapsed.is_empty() {
            return Vec::new();
        }

        let mut out = Vec::new();
        let mut key_buf = String::with_capacity(64);

        if self.use_metaspace {
            let mut normalized = String::with_capacity(collapsed.len() + 4);
            if self.add_prefix_space {
                normalized.push(SENTENCEPIECE_SPACE);
            }
            for ch in collapsed.chars() {
                if ch == ' ' {
                    normalized.push(SENTENCEPIECE_SPACE);
                } else {
                    normalized.push(ch);
                }
            }

            if self.has_cross_metaspace_merges {
                self.bpe_encode_piece(&normalized, &mut key_buf, &mut out);
            } else {
                // SentencePiece BPE 从不跨越 `<非▁> -> <▁>` 合并，按 `▁` 前缀切分为词段以加速并支持直接词表命中
                for piece in split_metaspace_pieces(&normalized) {
                    self.bpe_encode_piece(piece, &mut key_buf, &mut out);
                }
            }
        } else {
            for piece in collapsed.split(' ').filter(|s| !s.is_empty()) {
                self.bpe_encode_piece(piece, &mut key_buf, &mut out);
            }
        }

        out
    }

    fn bpe_encode_piece(&self, piece: &str, key_buf: &mut String, out: &mut Vec<u32>) {
        if piece.is_empty() {
            return;
        }
        if (self.ignore_merges || self.merge_ranks.is_empty())
            && let Some(&id) = self.vocab.get(piece)
        {
            out.push(id);
            return;
        }

        let mut syms: Vec<String> = Vec::with_capacity(piece.chars().count());
        let mut utf8_buf = [0u8; 4];
        for ch in piece.chars() {
            let s = ch.encode_utf8(&mut utf8_buf);
            if self.vocab.contains_key(s) {
                syms.push(s.to_owned());
            } else if self.byte_fallback
                && s.bytes().all(|b| self.byte_tokens[b as usize].is_some())
            {
                for b in s.bytes() {
                    syms.push(format!("<0x{b:02X}>"));
                }
            } else {
                syms.push(s.to_owned());
            }
        }

        if !self.merge_ranks.is_empty() {
            while syms.len() >= 2 {
                let mut best: Option<(usize, u32)> = None;
                for i in 0..(syms.len() - 1) {
                    encode_merge_key(key_buf, &syms[i], &syms[i + 1]);
                    if let Some(&rank) = self.merge_ranks.get(key_buf.as_str())
                        && best.is_none_or(|(_, best_rank)| rank < best_rank)
                    {
                        best = Some((i, rank));
                    }
                }
                let Some((idx, _)) = best else {
                    break;
                };
                let right = syms.remove(idx + 1);
                syms[idx].push_str(&right);
            }
        }

        for sym in syms {
            if let Some(&id) = self.vocab.get(&sym) {
                out.push(id);
            } else if self.byte_fallback {
                for &b in sym.as_bytes() {
                    out.push(self.byte_tokens[b as usize].unwrap_or(self.unk_id));
                }
            } else {
                out.push(self.unk_id);
            }
        }
    }
}

fn split_metaspace_pieces(s: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0usize;
    let mut prev_was_non_sp = false;
    for (idx, ch) in s.char_indices() {
        if ch == SENTENCEPIECE_SPACE && prev_was_non_sp && idx > start {
            pieces.push(&s[start..idx]);
            start = idx;
        }
        prev_was_non_sp = ch != SENTENCEPIECE_SPACE;
    }
    if start < s.len() {
        pieces.push(&s[start..]);
    }
    pieces
}

// ============================================================================
// 2. 图像预处理配置（支持 `preprocessor_config.json`）
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct ImagePreprocessConfig {
    width: u32,
    height: u32,
    mean: [f32; 3],
    std: [f32; 3],
}

impl Default for ImagePreprocessConfig {
    fn default() -> Self {
        Self {
            width: SIGLIP2_IMAGE_SIZE,
            height: SIGLIP2_IMAGE_SIZE,
            mean: [0.5, 0.5, 0.5],
            std: [0.5, 0.5, 0.5],
        }
    }
}

#[derive(Deserialize)]
struct RawPreprocessorConfig {
    #[serde(default)]
    image_mean: Option<[f32; 3]>,
    #[serde(default)]
    image_std: Option<[f32; 3]>,
    #[serde(default)]
    size: Option<serde_json::Value>,
}

fn load_preprocessor_config(
    tokenizer_path: &Path,
    vision_session: &Session,
) -> ImagePreprocessConfig {
    let mut cfg = ImagePreprocessConfig::default();
    let mut size_from_json = false;

    if let Some(parent) = tokenizer_path.parent() {
        let pp_path = parent.join("preprocessor_config.json");
        if let Ok(bytes) = std::fs::read(&pp_path)
            && let Ok(raw) = serde_json::from_slice::<RawPreprocessorConfig>(&bytes)
        {
            if let Some(mean) = raw.image_mean
                && mean.iter().all(|v| v.is_finite())
            {
                cfg.mean = mean;
            }
            if let Some(std) = raw.image_std
                && std.iter().all(|v| v.is_finite() && *v > 1e-6)
            {
                cfg.std = std;
            }
            if let Some(sz) = raw.size {
                if let Some(n) = sz.as_u64() {
                    let side = (n as u32).clamp(8, 1024);
                    cfg.width = side;
                    cfg.height = side;
                    size_from_json = true;
                } else if let Some(obj) = sz.as_object() {
                    let h = obj
                        .get("height")
                        .or_else(|| obj.get("shortest_edge"))
                        .and_then(serde_json::Value::as_u64);
                    let w = obj
                        .get("width")
                        .or_else(|| obj.get("shortest_edge"))
                        .and_then(serde_json::Value::as_u64);
                    if let (Some(hv), Some(wv)) = (h, w) {
                        cfg.height = (hv as u32).clamp(8, 1024);
                        cfg.width = (wv as u32).clamp(8, 1024);
                        size_from_json = true;
                    }
                }
            }
        }
    }

    // 若未提供 preprocessor_config.json 且 ONNX 视觉输入声明了固定 [B, 3, H, W]，自动跟随其尺寸
    if !size_from_json
        && let Some(first_input) = vision_session.inputs().first()
        && let Some(shape) = first_input.dtype().tensor_shape()
        && shape.len() == 4
        && shape[1] == 3
        && shape[2] > 0
        && shape[3] > 0
    {
        cfg.height = (shape[2] as u32).clamp(4, 1024);
        cfg.width = (shape[3] as u32).clamp(4, 1024);
    }

    cfg
}

/// 按可选归一化框 `bbox` 裁切（`None` 或全画幅时不拷贝直接借用），并用双线性插值缩放到目标尺寸，输出 `NCHW` 浮点张量数据。
pub fn preprocess_siglip2_image(
    img: &DynamicImage,
    bbox: Option<BBox>,
    width: u32,
    height: u32,
    mean: [f32; 3],
    std: [f32; 3],
) -> Vec<f32> {
    let (orig_w, orig_h) = img.dimensions();
    let resized: RgbImage = match bbox {
        Some(b) if orig_w > 0 && orig_h > 0 => {
            let x1 = b.x1.clamp(0.0, 1.0);
            let y1 = b.y1.clamp(0.0, 1.0);
            let x2 = b.x2.clamp(0.0, 1.0);
            let y2 = b.y2.clamp(0.0, 1.0);
            let is_full = x1 <= 1e-4 && y1 <= 1e-4 && x2 >= 1.0 - 1e-4 && y2 >= 1.0 - 1e-4;
            if is_full || x2 <= x1 || y2 <= y1 {
                image::imageops::resize(&img.to_rgb8(), width, height, FilterType::Triangle)
            } else {
                let cx1 = ((x1 * orig_w as f32).floor() as u32).min(orig_w.saturating_sub(1));
                let cy1 = ((y1 * orig_h as f32).floor() as u32).min(orig_h.saturating_sub(1));
                let cx2 = ((x2 * orig_w as f32).ceil() as u32)
                    .max(cx1 + 1)
                    .min(orig_w);
                let cy2 = ((y2 * orig_h as f32).ceil() as u32)
                    .max(cy1 + 1)
                    .min(orig_h);
                let crop_w = (cx2 - cx1).max(1);
                let crop_h = (cy2 - cy1).max(1);
                let cropped = img.crop_imm(cx1, cy1, crop_w, crop_h).to_rgb8();
                image::imageops::resize(&cropped, width, height, FilterType::Triangle)
            }
        }
        _ => image::imageops::resize(&img.to_rgb8(), width, height, FilterType::Triangle),
    };

    let plane = (width as usize) * (height as usize);
    let mut nchw = vec![0.0f32; 3 * plane];
    let inv_255 = 1.0f32 / 255.0;
    for (idx, px) in resized.pixels().enumerate() {
        nchw[idx] = (px[0] as f32 * inv_255 - mean[0]) / std[0];
        nchw[plane + idx] = (px[1] as f32 * inv_255 - mean[1]) / std[1];
        nchw[2 * plane + idx] = (px[2] as f32 * inv_255 - mean[2]) / std[2];
    }
    nchw
}

// ============================================================================
// 3. `Siglip2Engine`（图像塔 + 文本塔 ONNX Runtime 推理）
// ============================================================================

fn is_quantized_model_path(path: &Path) -> bool {
    let lower = path
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    lower.contains("int8") || lower.contains("uint8") || lower.contains("quant")
}

fn load_onnx_session_for_vlm(path: &Path) -> Result<(Session, Backend), String> {
    if !path.is_file() {
        return Err(format!("ONNX 模型文件不存在: {}", path.display()));
    }
    // INT8 动态量化算子（ConvInteger / DynamicQuantizeLinear）在 CPU EP 下跨平台最稳定
    if is_quantized_model_path(path) {
        let session =
            load_cpu_model(path).map_err(|e| format!("加载 INT8 模型失败 ({}): {e}", path.display()))?;
        return Ok((session, Backend::Cpu));
    }
    match load_model(path) {
        Ok(pair) => Ok(pair),
        Err(_) => {
            let session =
                load_cpu_model(path).map_err(|e| format!("加载模型失败 ({}): {e}", path.display()))?;
            Ok((session, Backend::Cpu))
        }
    }
}

#[derive(Debug, Clone)]
struct TextInputSpec {
    name: String,
    is_i32: bool,
}

/// 独立轻量级双塔多语种 VLM 引擎（支持 `onnx-community/siglip2-base-patch16-224-ONNX` 及兼容 CLIP/SigLIP 模型）。
pub struct Siglip2Engine {
    vision_session: Session,
    vision_backend: Backend,
    vision_path: PathBuf,
    vision_input_name: String,
    preprocess: ImagePreprocessConfig,
    text_session: Session,
    text_backend: Backend,
    text_path: PathBuf,
    text_inputs: Vec<TextInputSpec>,
    text_seq_len: usize,
    tokenizer: Siglip2Tokenizer,
    dim: usize,
    /// 预计算的零样本 `(flight_vec, perched_vec)`，用于无 BioCLIP 时自动赋予每张图 `bif_margin`。
    bif_anchors: Option<(Vec<f32>, Vec<f32>)>,
}

impl Siglip2Engine {
    /// 加载视觉塔、文本塔与 `tokenizer.json`，并预计算「飞版 / 停栖」零样本锚点向量。
    pub fn load(
        vision_path: &Path,
        text_path: &Path,
        tokenizer_path: &Path,
    ) -> Result<Self, String> {
        let tokenizer = Siglip2Tokenizer::from_file(tokenizer_path)?;
        let (vision_session, vision_backend) = load_onnx_session_for_vlm(vision_path)?;
        let (text_session, text_backend) = load_onnx_session_for_vlm(text_path)?;

        let vision_input_name = vision_session
            .inputs()
            .first()
            .map(|i| i.name().to_owned())
            .unwrap_or_else(|| "pixel_values".to_owned());
        let preprocess = load_preprocessor_config(tokenizer_path, &vision_session);

        let text_inputs: Vec<TextInputSpec> = text_session
            .inputs()
            .iter()
            .map(|inp| TextInputSpec {
                name: inp.name().to_owned(),
                is_i32: matches!(inp.dtype().tensor_type(), Some(TensorElementType::Int32)),
            })
            .collect();
        let text_seq_len = text_session
            .inputs()
            .first()
            .and_then(|inp| inp.dtype().tensor_shape())
            .filter(|shape| shape.len() == 2 && shape[1] >= 2)
            .map(|shape| shape[1] as usize)
            .unwrap_or_else(|| tokenizer.max_len());

        let detected_dim = infer_session_embed_dim(&vision_session, &["image_embeds", "pooler_output"], true)
            .or_else(|| infer_session_embed_dim(&text_session, &["text_embeds", "pooler_output"], false))
            .unwrap_or(SIGLIP2_DEFAULT_DIM);

        let mut engine = Self {
            vision_session,
            vision_backend,
            vision_path: vision_path.to_path_buf(),
            vision_input_name,
            preprocess,
            text_session,
            text_backend,
            text_path: text_path.to_path_buf(),
            text_inputs,
            text_seq_len,
            tokenizer,
            dim: detected_dim,
            bif_anchors: None,
        };

        if let (Ok(flight), Ok(perched)) = (
            engine.embed_text(SIGLIP2_FLIGHT_PROMPT),
            engine.embed_text(SIGLIP2_PERCHED_PROMPT),
        ) && !flight.is_empty()
            && flight.len() == perched.len()
        {
            engine.dim = flight.len();
            engine.bif_anchors = Some((flight, perched));
        }

        Ok(engine)
    }

    pub fn dim(&self) -> usize {
        self.dim
    }

    pub fn embed_space(&self) -> &'static str {
        SIGLIP2_EMBED_SPACE
    }

    pub fn tokenizer(&self) -> &Siglip2Tokenizer {
        &self.tokenizer
    }

    /// 编码单张图像（可选按 `bbox` 裁切），返回 `(L2归一化图像向量, bif_margin)`。
    pub fn embed_image(
        &mut self,
        img: &DynamicImage,
        bbox: Option<BBox>,
    ) -> Result<(Vec<f32>, Option<f32>), String> {
        let w = self.preprocess.width;
        let h = self.preprocess.height;
        let nchw = preprocess_siglip2_image(
            img,
            bbox,
            w,
            h,
            self.preprocess.mean,
            self.preprocess.std,
        );

        let shape = [1usize, 3, h as usize, w as usize];
        let raw_vec = match run_vision_once(&mut self.vision_session, &self.vision_input_name, shape, nchw.clone()) {
            Ok(v) => v,
            Err(err) => {
                if crate::model::try_fallback_session_to_cpu(
                    &mut self.vision_session,
                    &mut self.vision_backend,
                    Some(&self.vision_path),
                    &err,
                ) {
                    run_vision_once(&mut self.vision_session, &self.vision_input_name, shape, nchw)
                        .map_err(|e| format!("SigLIP2 视觉推理失败: {e}"))?
                } else {
                    return Err(format!("SigLIP2 视觉推理失败: {err}"));
                }
            }
        };

        if raw_vec.is_empty() {
            return Err("SigLIP2 视觉塔输出为空".to_owned());
        }
        let unit = l2_normalize_vec(&raw_vec);
        self.dim = unit.len();

        let bif_margin = self.bif_anchors.as_ref().and_then(|(flight, perched)| {
            let cos_flight = cosine_similarity(&unit, flight)?;
            let cos_perched = cosine_similarity(&unit, perched)?;
            let diff = cos_flight - cos_perched;
            diff.is_finite().then_some(diff)
        });

        Ok((unit, bif_margin))
    }

    /// 编码自然语言文本查询（中/英等多语种），返回 L2 归一化特征向量。
    pub fn embed_text(&mut self, query: &str) -> Result<Vec<f32>, String> {
        let (ids, mask) = self.tokenizer.encode_with_max_len(query, self.text_seq_len);
        let seq_len = self.text_seq_len;
        let specs = self.text_inputs.clone();

        let raw_vec = match run_text_once(&mut self.text_session, &specs, seq_len, &ids, &mask) {
            Ok(v) => v,
            Err(err) => {
                if crate::model::try_fallback_session_to_cpu(
                    &mut self.text_session,
                    &mut self.text_backend,
                    Some(&self.text_path),
                    &err,
                ) {
                    run_text_once(&mut self.text_session, &specs, seq_len, &ids, &mask)
                        .map_err(|e| format!("SigLIP2 文本推理失败: {e}"))?
                } else {
                    return Err(format!("SigLIP2 文本推理失败: {err}"));
                }
            }
        };

        if raw_vec.is_empty() {
            return Err("SigLIP2 文本塔输出为空".to_owned());
        }
        let unit = l2_normalize_vec(&raw_vec);
        Ok(unit)
    }
}

fn infer_session_embed_dim(
    session: &Session,
    preferred_names: &[&str],
    pick_first_2d: bool,
) -> Option<usize> {
    for &target in preferred_names {
        if let Some(out) = session.outputs().iter().find(|o| o.name() == target)
            && let Some(shape) = out.dtype().tensor_shape()
            && let Some(&last) = shape.last()
            && last > 0
        {
            return usize::try_from(last).ok();
        }
    }
    let iter: Box<dyn Iterator<Item = _>> = if pick_first_2d {
        Box::new(session.outputs().iter())
    } else {
        Box::new(session.outputs().iter().rev())
    };
    for out in iter {
        if let Some(shape) = out.dtype().tensor_shape()
            && shape.len() == 2
            && shape[1] > 0
        {
            return usize::try_from(shape[1]).ok();
        }
    }
    None
}

fn extract_embedding_from_outputs(
    outputs: &ort::session::SessionOutputs<'_>,
    preferred_names: &[&str],
    pick_first_2d: bool,
) -> Result<Vec<f32>, ort::Error> {
    // 1. 优先按命名输出（image_embeds / text_embeds / pooler_output）提取
    for &name in preferred_names {
        if let Some(val) = outputs.get(name) {
            let (shape, data) = val.try_extract_tensor::<f32>()?;
            if let Some(vec) = slice_first_batch_vector(&shape, data) {
                return Ok(vec);
            }
        }
    }

    // 2. 扫描全部 2-D [B, D] 输出（视觉塔取首个 2-D，文本塔取末尾 2-D）
    let mut matched_2d: Option<Vec<f32>> = None;
    let mut fallback_any: Option<Vec<f32>> = None;
    for (_name, val) in outputs.iter() {
        if let Ok((shape, data)) = val.try_extract_tensor::<f32>() {
            if shape.len() == 2
                && let Some(vec) = slice_first_batch_vector(&shape, data)
            {
                if pick_first_2d {
                    return Ok(vec);
                }
                matched_2d = Some(vec);
            } else if fallback_any.is_none()
                && let Some(vec) = slice_first_batch_vector(&shape, data)
            {
                fallback_any = Some(vec);
            }
        }
    }

    if let Some(v) = matched_2d.or(fallback_any) {
        return Ok(v);
    }
    Ok(Vec::new())
}

fn slice_first_batch_vector(shape: &[i64], data: &[f32]) -> Option<Vec<f32>> {
    if data.is_empty() {
        return None;
    }
    match shape.len() {
        1 => Some(data.to_vec()),
        2 => {
            let dim = usize::try_from(shape[1]).ok().filter(|&d| d > 0)?;
            (data.len() >= dim).then(|| data[..dim].to_vec())
        }
        3 => {
            // [1, seq, dim] 兜底：对序列维做均值池化
            let seq = usize::try_from(shape[1]).ok().filter(|&s| s > 0)?;
            let dim = usize::try_from(shape[2]).ok().filter(|&d| d > 0)?;
            if data.len() < seq * dim {
                return None;
            }
            let mut pooled = vec![0.0f32; dim];
            for s in 0..seq {
                let row = &data[s * dim..(s + 1) * dim];
                for (acc, &v) in pooled.iter_mut().zip(row.iter()) {
                    *acc += v;
                }
            }
            let inv = 1.0f32 / (seq as f32);
            for acc in &mut pooled {
                *acc *= inv;
            }
            Some(pooled)
        }
        _ => None,
    }
}

fn run_vision_once(
    session: &mut Session,
    input_name: &str,
    shape: [usize; 4],
    nchw: Vec<f32>,
) -> Result<Vec<f32>, ort::Error> {
    let tensor = Tensor::from_array((shape, nchw.into_boxed_slice()))?;
    let inputs: Vec<(Cow<'_, str>, SessionInputValue<'_>)> =
        vec![(Cow::Borrowed(input_name), SessionInputValue::from(tensor))];
    let outputs = session.run(SessionInputs::<'_, '_, 0>::ValueMap(inputs))?;
    extract_embedding_from_outputs(&outputs, &["image_embeds", "pooler_output"], true)
}

fn run_text_once(
    session: &mut Session,
    specs: &[TextInputSpec],
    seq_len: usize,
    ids: &[i64],
    mask: &[i64],
) -> Result<Vec<f32>, ort::Error> {
    let mut values: Vec<(Cow<'_, str>, SessionInputValue<'_>)> = Vec::with_capacity(specs.len().max(1));
    if specs.is_empty() {
        let t = Tensor::from_array(([1usize, seq_len], ids.to_vec().into_boxed_slice()))?;
        values.push((Cow::Borrowed("input_ids"), SessionInputValue::from(t)));
    } else {
        for (idx, spec) in specs.iter().enumerate() {
            let source: Cow<'_, [i64]> = if spec.name.contains("mask") {
                Cow::Borrowed(mask)
            } else if spec.name.contains("position") {
                Cow::Owned((0..seq_len as i64).collect())
            } else if idx == 0 || spec.name.contains("input_ids") {
                Cow::Borrowed(ids)
            } else {
                Cow::Borrowed(mask)
            };
            let val = if spec.is_i32 {
                let v32: Vec<i32> = source.iter().map(|&x| x as i32).collect();
                SessionInputValue::from(Tensor::from_array((
                    [1usize, seq_len],
                    v32.into_boxed_slice(),
                ))?)
            } else {
                SessionInputValue::from(Tensor::from_array((
                    [1usize, seq_len],
                    source.into_owned().into_boxed_slice(),
                ))?)
            };
            values.push((Cow::Borrowed(spec.name.as_str()), val));
        }
    }
    let outputs = session.run(SessionInputs::<'_, '_, 0>::ValueMap(values))?;
    extract_embedding_from_outputs(&outputs, &["text_embeds", "pooler_output"], false)
}

// ============================================================================
// 4. 单元测试
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn build_siglip2_test_tokenizer_json(merges_as_strings: bool, byte_fallback: bool) -> String {
        let mut vocab = serde_json::Map::new();
        vocab.insert("<pad>".into(), json!(0));
        vocab.insert("<eos>".into(), json!(1));
        vocab.insert("<bos>".into(), json!(2));
        vocab.insert("<unk>".into(), json!(3));
        vocab.insert("▁".into(), json!(10));
        vocab.insert("b".into(), json!(11));
        vocab.insert("i".into(), json!(12));
        vocab.insert("r".into(), json!(13));
        vocab.insert("d".into(), json!(14));
        vocab.insert("n".into(), json!(15));
        vocab.insert("f".into(), json!(16));
        vocab.insert("l".into(), json!(17));
        vocab.insert("g".into(), json!(18));
        vocab.insert("h".into(), json!(19));
        vocab.insert("t".into(), json!(20));
        vocab.insert("bi".into(), json!(21));
        vocab.insert("bir".into(), json!(22));
        vocab.insert("bird".into(), json!(23));
        vocab.insert("▁i".into(), json!(24));
        vocab.insert("▁in".into(), json!(25));
        vocab.insert("▁f".into(), json!(26));
        vocab.insert("▁fl".into(), json!(27));
        vocab.insert("▁flight".into(), json!(28));
        vocab.insert("ight".into(), json!(29));
        vocab.insert("ig".into(), json!(30));
        vocab.insert("igh".into(), json!(31));

        // 中文字符与合并词项："海边飞版水鸟"
        vocab.insert("海".into(), json!(40));
        vocab.insert("边".into(), json!(41));
        vocab.insert("飞".into(), json!(42));
        vocab.insert("版".into(), json!(43));
        vocab.insert("水".into(), json!(44));
        vocab.insert("鸟".into(), json!(45));
        vocab.insert("海边".into(), json!(46));
        vocab.insert("飞版".into(), json!(47));
        vocab.insert("水鸟".into(), json!(48));

        for b in 0u16..=255 {
            vocab.insert(format!("<0x{b:02X}>"), json!(100 + u32::from(b)));
        }

        let pairs = [
            ["b", "i"],
            ["bi", "r"],
            ["bir", "d"],
            ["▁", "i"],
            ["▁i", "n"],
            ["▁", "f"],
            ["▁f", "l"],
            ["i", "g"],
            ["ig", "h"],
            ["igh", "t"],
            ["▁fl", "ight"],
            ["海", "边"],
            ["飞", "版"],
            ["水", "鸟"],
        ];
        let merges: serde_json::Value = if merges_as_strings {
            json!(pairs.iter().map(|p| format!("{} {}", p[0], p[1])).collect::<Vec<_>>())
        } else {
            json!(pairs)
        };

        json!({
            "normalizer": {
                "type": "Replace",
                "pattern": { "String": " " },
                "content": "▁"
            },
            "pre_tokenizer": {
                "type": "Split",
                "pattern": { "String": " " },
                "behavior": "MergedWithPrevious"
            },
            "post_processor": {
                "type": "TemplateProcessing",
                "single": [
                    { "Sequence": { "id": "A", "type_id": 0 } },
                    { "SpecialToken": { "id": "<eos>", "type_id": 0 } }
                ],
                "special_tokens": {
                    "<eos>": { "id": "<eos>", "ids": [1], "tokens": ["<eos>"] }
                }
            },
            "padding": {
                "strategy": { "Fixed": 64 },
                "direction": "Right",
                "pad_id": 0,
                "pad_token": "<pad>"
            },
            "model": {
                "type": "BPE",
                "unk_token": "<unk>",
                "byte_fallback": byte_fallback,
                "vocab": vocab,
                "merges": merges
            }
        })
        .to_string()
    }

    #[test]
    fn test_tokenizer_ascii_chinese_merges_and_padding_to_64() {
        for merges_as_str in [false, true] {
            let tok = Siglip2Tokenizer::from_json_str(&build_siglip2_test_tokenizer_json(
                merges_as_str,
                true,
            ))
            .expect("parse tokenizer");
            assert_eq!(tok.max_len(), 64);
            assert_eq!(tok.pad_id(), 0);
            assert_eq!(tok.eos_id(), 1);
            assert_eq!(tok.bos_id(), None);

            // 1. ASCII 大写转小写 + 多空格折叠 + `▁` 词首合并 + `<eos>`(1) + 64 定长填充
            let (ids_en, mask_en) = tok.encode("  Bird   in  FLIGHT ");
            assert_eq!(ids_en.len(), 64);
            assert_eq!(mask_en.len(), 64);
            assert_eq!(&ids_en[..5], &[23, 25, 28, 1, 0]);
            assert_eq!(&mask_en[..5], &[1, 1, 1, 1, 0]);
            assert!(ids_en[4..].iter().all(|&v| v == 0));
            assert!(mask_en[4..].iter().all(|&v| v == 0));

            // 2. 中文查询 "海边飞版水鸟" -> BPE 合并为 ["海边"(46), "飞版"(47), "水鸟"(48)] + <eos>(1)
            let (ids_zh, mask_zh) = tok.encode("海边飞版水鸟");
            assert_eq!(ids_zh.len(), 64);
            assert_eq!(mask_zh.len(), 64);
            assert_eq!(&ids_zh[..5], &[46, 47, 48, 1, 0]);
            assert_eq!(&mask_zh[..5], &[1, 1, 1, 1, 0]);
        }
    }

    #[test]
    fn test_tokenizer_byte_fallback_and_unk_and_truncation() {
        // 启用 byte_fallback："🦅" UTF-8 字节为 [0xF0, 0x9F, 0xA6, 0x85] -> 100 + byte
        let tok_bf =
            Siglip2Tokenizer::from_json_str(&build_siglip2_test_tokenizer_json(false, true))
                .unwrap();
        let (ids_bf, mask_bf) = tok_bf.encode("🦅");
        assert_eq!(
            &ids_bf[..6],
            &[
                100 + 0xF0,
                100 + 0x9F,
                100 + 0xA6,
                100 + 0x85,
                1, // <eos>
                0, // <pad>
            ]
        );
        assert_eq!(&mask_bf[..6], &[1, 1, 1, 1, 1, 0]);

        // 关闭 byte_fallback：未知字符回退到 unk_id (3)
        let tok_unk =
            Siglip2Tokenizer::from_json_str(&build_siglip2_test_tokenizer_json(true, false))
                .unwrap();
        let (ids_unk, _) = tok_unk.encode("🦅");
        assert_eq!(&ids_unk[..3], &[3, 1, 0]);

        // 超长文本自动截断至 63 个内容 token + 末尾 `<eos>` = 64
        let long_query = std::iter::repeat_n("海边飞版水鸟", 30)
            .collect::<Vec<_>>()
            .join(" ");
        let (ids_long, mask_long) = tok_bf.encode(&long_query);
        assert_eq!(ids_long.len(), 64);
        assert_eq!(ids_long[63], 1); // 最后一个位置必为 <eos>
        assert!(mask_long.iter().all(|&m| m == 1));
    }

    // ── 微型合成 ONNX Protobuf 构造器，用于端到端测试 Siglip2Engine ──

    fn push_varint(mut value: u64, out: &mut Vec<u8>) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                out.push(byte);
                break;
            }
            out.push(byte | 0x80);
        }
    }

    fn push_tag(field: u32, wire: u32, out: &mut Vec<u8>) {
        push_varint(u64::from((field << 3) | wire), out);
    }

    fn push_varint_field(field: u32, value: u64, out: &mut Vec<u8>) {
        push_tag(field, 0, out);
        push_varint(value, out);
    }

    fn push_bytes_field(field: u32, bytes: &[u8], out: &mut Vec<u8>) {
        push_tag(field, 2, out);
        push_varint(bytes.len() as u64, out);
        out.extend_from_slice(bytes);
    }

    fn push_str_field(field: u32, value: &str, out: &mut Vec<u8>) {
        push_bytes_field(field, value.as_bytes(), out);
    }

    fn tensor_value_info(name: &str, elem_type: u64, dims: &[i64]) -> Vec<u8> {
        let mut shape = Vec::new();
        for &d in dims {
            let mut dim_proto = Vec::new();
            push_varint_field(1, d as u64, &mut dim_proto);
            push_bytes_field(1, &dim_proto, &mut shape);
        }
        let mut tensor_type = Vec::new();
        push_varint_field(1, elem_type, &mut tensor_type);
        push_bytes_field(2, &shape, &mut tensor_type);
        let mut type_proto = Vec::new();
        push_bytes_field(1, &tensor_type, &mut type_proto);
        let mut info = Vec::new();
        push_str_field(1, name, &mut info);
        push_bytes_field(2, &type_proto, &mut info);
        info
    }

    /// 构造微型视觉 ONNX：`pixel_values [1, 3, 4, 4]` -> `Reshape` -> `pooler_output [1, 48]`。
    fn build_tiny_vision_onnx() -> Vec<u8> {
        // Initializer: target_shape = [1, 48] (INT64, elem_type = 7)
        let mut shape_init = Vec::new();
        push_varint_field(1, 2, &mut shape_init); // dims: [2]
        push_varint_field(2, 7, &mut shape_init); // INT64
        push_str_field(8, "target_shape", &mut shape_init);
        let mut raw_shape = Vec::new();
        raw_shape.extend_from_slice(&1i64.to_le_bytes());
        raw_shape.extend_from_slice(&48i64.to_le_bytes());
        push_bytes_field(9, &raw_shape, &mut shape_init);

        let mut node = Vec::new();
        push_str_field(1, "pixel_values", &mut node);
        push_str_field(1, "target_shape", &mut node);
        push_str_field(2, "pooler_output", &mut node);
        push_str_field(3, "reshape_vis", &mut node);
        push_str_field(4, "Reshape", &mut node);

        let mut graph = Vec::new();
        push_bytes_field(1, &node, &mut graph);
        push_str_field(2, "tiny_siglip2_vision", &mut graph);
        push_bytes_field(5, &shape_init, &mut graph);
        push_bytes_field(
            11,
            &tensor_value_info("pixel_values", 1, &[1, 3, 4, 4]),
            &mut graph,
        );
        push_bytes_field(
            12,
            &tensor_value_info("pooler_output", 1, &[1, 48]),
            &mut graph,
        );

        let mut model = Vec::new();
        push_varint_field(1, 8, &mut model);
        push_str_field(2, "siglip2-test", &mut model);
        push_bytes_field(7, &graph, &mut model);
        let mut opset = Vec::new();
        push_varint_field(2, 13, &mut opset);
        push_bytes_field(8, &opset, &mut model);
        model
    }

    /// 构造微型文本 ONNX：`input_ids [1, 48]` (INT64) -> `Cast(to=FLOAT)` -> `pooler_output [1, 48]`。
    fn build_tiny_text_onnx() -> Vec<u8> {
        let mut attr_to = Vec::new();
        push_str_field(1, "to", &mut attr_to);
        push_varint_field(3, 1, &mut attr_to); // FLOAT = 1
        push_varint_field(20, 2, &mut attr_to); // AttributeType::INT = 2

        let mut node = Vec::new();
        push_str_field(1, "input_ids", &mut node);
        push_str_field(2, "pooler_output", &mut node);
        push_str_field(3, "cast_txt", &mut node);
        push_str_field(4, "Cast", &mut node);
        push_bytes_field(5, &attr_to, &mut node);

        let mut graph = Vec::new();
        push_bytes_field(1, &node, &mut graph);
        push_str_field(2, "tiny_siglip2_text", &mut graph);
        push_bytes_field(
            11,
            &tensor_value_info("input_ids", 7, &[1, 48]),
            &mut graph,
        );
        push_bytes_field(
            12,
            &tensor_value_info("pooler_output", 1, &[1, 48]),
            &mut graph,
        );

        let mut model = Vec::new();
        push_varint_field(1, 8, &mut model);
        push_str_field(2, "siglip2-test", &mut model);
        push_bytes_field(7, &graph, &mut model);
        let mut opset = Vec::new();
        push_varint_field(2, 13, &mut opset);
        push_bytes_field(8, &opset, &mut model);
        model
    }

    #[test]
    fn test_siglip2_engine_load_embed_image_bbox_and_text_normalized() {
        let dir = tempfile::TempDir::new().unwrap();
        let onnx_dir = dir.path().join("onnx");
        std::fs::create_dir_all(&onnx_dir).unwrap();
        let vision_path = onnx_dir.join("vision_model_int8.onnx");
        let text_path = onnx_dir.join("text_model_int8.onnx");
        let tok_path = dir.path().join("tokenizer.json");

        std::fs::write(&vision_path, build_tiny_vision_onnx()).unwrap();
        std::fs::write(&text_path, build_tiny_text_onnx()).unwrap();
        std::fs::write(
            &tok_path,
            build_siglip2_test_tokenizer_json(false, true),
        )
        .unwrap();

        let mut engine =
            Siglip2Engine::load(&vision_path, &text_path, &tok_path).expect("load engine");
        assert_eq!(engine.embed_space(), SIGLIP2_EMBED_SPACE);
        assert_eq!(engine.dim(), 48);

        let q_vec = engine.embed_text("海边飞版水鸟").expect("embed text");
        assert_eq!(q_vec.len(), 48);
        let q_norm: f32 = q_vec.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((q_norm - 1.0).abs() < 1e-5, "text vec must be L2-normalized");

        let mut rgb = RgbImage::new(32, 24);
        for (x, y, px) in rgb.enumerate_pixels_mut() {
            *px = image::Rgb([(x * 7) as u8, (y * 9) as u8, 180]);
        }
        let img = DynamicImage::ImageRgb8(rgb);

        let (v_full, bif_full) = engine.embed_image(&img, None).expect("embed full image");
        assert_eq!(v_full.len(), 48);
        let v_norm: f32 = v_full.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((v_norm - 1.0).abs() < 1e-5, "image vec must be L2-normalized");
        assert!(bif_full.is_some_and(|m| m.is_finite()));

        let (v_crop, bif_crop) = engine
            .embed_image(&img, Some(BBox::new(0.1, 0.1, 0.6, 0.7)))
            .expect("embed cropped image");
        assert_eq!(v_crop.len(), 48);
        assert!(bif_crop.is_some_and(|m| m.is_finite()));
        assert_ne!(v_full, v_crop, "cropped region should produce distinct features");
    }
}
