//! BioCLIP 视觉语义向量领域类型、IEEE-754 f16 紧凑编解码与余弦相似度纯计算。
//!
//! - 1024 维归一化向量按 `f16` 小端存储仅占 2048 字节（较 `f32` 减半），
//!   在 `[-1, 1]` 单位球面上的余弦相似度重构误差 < 1e-5。
//! - 同时提供 `f32` 小端编解码，方便数据库读写层兼容双格式。

use serde::{Deserialize, Serialize};

use crate::BBox;

/// BioCLIP 2.5 ViT-H/14 视觉嵌入稳定模型标识
pub const BIOCLIP_25_MODEL_ID: &str = "bioclip-2.5-vit-h-14";

/// BioCLIP 2.5 视觉嵌入默认维度
pub const BIOCLIP_25_DIM: usize = 1024;

/// 单张照片的持久化语义嵌入向量（由 BioCLIP 2.5 视觉塔计算并 L2 归一化）。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhotoEmbedding {
    /// 生成该向量的模型标识（如 `"bioclip-2.5-vit-h-14"`）
    pub model: String,
    /// 向量维度（与 `vector.len()` 一致）
    pub dim: u32,
    /// 主主体（无主体框时为整图）L2 归一化特征向量
    pub vector: Vec<f32>,
    /// 可选：全帧（整图）L2 归一化特征向量（存在独立主体框时可一并保留，用于生境/构图检索）
    #[serde(default)]
    pub full_frame_vector: Option<Vec<f32>>,
    /// 计算 `vector` 时使用的归一化裁切框（`None` 表示整图）
    #[serde(default)]
    pub bbox: Option<BBox>,
    /// 可选：与「飞版 vs 停栖」文本原型的余弦差值（正值偏飞版，负值偏停栖）
    #[serde(default)]
    pub bif_margin: Option<f32>,
    /// ISO8601 计算时间戳
    #[serde(default)]
    pub computed_at: String,
}

impl PhotoEmbedding {
    /// 构造标准 BioCLIP 2.5 嵌入记录（自动对主向量与可选全帧向量执行 L2 归一化）。
    pub fn new_bioclip(
        vector: Vec<f32>,
        full_frame_vector: Option<Vec<f32>>,
        bbox: Option<BBox>,
        bif_margin: Option<f32>,
        computed_at: String,
    ) -> Self {
        let norm_vec = l2_normalize_vec(&vector);
        let dim = norm_vec.len() as u32;
        let norm_full = full_frame_vector
            .filter(|v| v.len() == norm_vec.len())
            .map(|v| l2_normalize_vec(&v));
        Self {
            model: BIOCLIP_25_MODEL_ID.to_string(),
            dim,
            vector: norm_vec,
            full_frame_vector: norm_full,
            bbox,
            bif_margin: bif_margin.filter(|v| v.is_finite()),
            computed_at,
        }
    }

    /// 向量是否有效（非空且维度与长度自洽）
    pub fn is_valid(&self) -> bool {
        !self.vector.is_empty() && self.vector.len() == self.dim as usize
    }
}

/// 将任意切片 L2 归一化；全零或含非有限数时非有限项归零，零向量安全返回全零。
pub fn l2_normalize_vec(vec: &[f32]) -> Vec<f32> {
    if vec.is_empty() {
        return Vec::new();
    }
    let norm_sq: f64 = vec
        .iter()
        .map(|&x| {
            if x.is_finite() {
                (x as f64) * (x as f64)
            } else {
                0.0
            }
        })
        .sum();
    if norm_sq <= 0.0 || !norm_sq.is_finite() {
        return vec![0.0; vec.len()];
    }
    let inv = 1.0 / norm_sq.sqrt();
    vec.iter()
        .map(|&x| {
            if x.is_finite() {
                (x as f64 * inv) as f32
            } else {
                0.0
            }
        })
        .collect()
}

/// 计算两个向量的余弦相似度，结果夹紧至 `[-1.0, 1.0]`。
///
/// 空向量、长度不一致、包含 NaN/Inf 或零范数向量返回 `None`。
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> Option<f32> {
    if a.is_empty() || a.len() != b.len() {
        return None;
    }
    let mut dot = 0.0_f64;
    let mut na = 0.0_f64;
    let mut nb = 0.0_f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let xf = x as f64;
        let yf = y as f64;
        dot += xf * yf;
        na += xf * xf;
        nb += yf * yf;
    }
    let denom = (na * nb).sqrt();
    if denom <= f64::MIN_POSITIVE || !denom.is_finite() {
        return None;
    }
    Some(((dot / denom) as f32).clamp(-1.0, 1.0))
}

/// IEEE-754 binary32 (`f32`) → binary16 (`u16`)，遵循 round-to-nearest-even 舍入规则。
#[inline]
pub fn f32_to_f16(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let frac = bits & 0x007F_FFFF;

    // NaN / Inf
    if exp == 0xFF {
        if frac != 0 {
            // quiet NaN，保留低位有效载荷并置 quiet bit
            let payload = ((frac >> 13) as u16) | 0x0200;
            return sign | 0x7C00 | payload;
        }
        return sign | 0x7C00;
    }

    // 去偏指数：f32 bias=127，f16 bias=15
    let unbiased = exp - 127;

    // 上溢 → ±Inf
    if unbiased > 15 {
        return sign | 0x7C00;
    }

    // 规格化 f16 区间：unbiased ∈ [-14, 15]
    if unbiased >= -14 {
        let f16_exp = ((unbiased + 15) as u16) << 10;
        let mantissa = frac >> 13;
        let remainder = frac & 0x1FFF;
        // round-to-nearest-even
        let round_up = remainder > 0x1000 || (remainder == 0x1000 && (mantissa & 1) != 0);
        let rounded = (f16_exp as u32) + mantissa + u32::from(round_up);
        // 尾数进位到指数（甚至进位到 Inf 0x7C00）均自动正确处理
        return sign | (rounded as u16);
    }

    // 次正规 f16 区间：unbiased ∈ [-25, -15]（unbiased = -25 仅在舍入进位时变最小次正规 1）
    if unbiased >= -25 {
        let full_mantissa = 0x0080_0000 | frac; // 补回隐含的 1
        let shift = (-14 - unbiased) as u32 + 13; // 范围 [14, 24]
        let mantissa = full_mantissa >> shift;
        let halfway = 1u32 << (shift - 1);
        let remainder = full_mantissa & ((1u32 << shift) - 1);
        let round_up = remainder > halfway || (remainder == halfway && (mantissa & 1) != 0);
        return sign | ((mantissa + u32::from(round_up)) as u16);
    }

    // 下溢到带符号零
    sign
}

/// IEEE-754 binary16 (`u16`) → binary32 (`f32`) 无损还原。
#[inline]
pub fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let frac = (bits & 0x03FF) as u32;

    if exp == 0 {
        if frac == 0 {
            return f32::from_bits(sign);
        }
        // 次正规数：归一化为 f32 规格化数
        let mut mant = frac;
        let mut e = -14i32;
        while (mant & 0x0400) == 0 {
            mant <<= 1;
            e -= 1;
        }
        mant &= 0x03FF;
        let f32_exp = ((e + 127) as u32) << 23;
        let f32_frac = mant << 13;
        return f32::from_bits(sign | f32_exp | f32_frac);
    }

    if exp == 0x1F {
        if frac == 0 {
            return f32::from_bits(sign | 0x7F80_0000);
        }
        return f32::from_bits(sign | 0x7FC0_0000 | (frac << 13));
    }

    let f32_exp = (exp + (127 - 15)) << 23;
    let f32_frac = frac << 13;
    f32::from_bits(sign | f32_exp | f32_frac)
}

/// 将 `f32` 向量编码为紧凑 `f16` 小端字节流（每维 2 字节，1024 维仅 2048B）。
pub fn encode_embedding_f16_le(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 2);
    for &v in vec {
        let clamped = if v.is_finite() { v } else { 0.0 };
        out.extend_from_slice(&f32_to_f16(clamped).to_le_bytes());
    }
    out
}

/// 从 `f16` 小端字节流解码回 `f32` 向量（字节长度非偶数返回 `None`）。
pub fn decode_embedding_f16_le(bytes: &[u8]) -> Option<Vec<f32>> {
    if bytes.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let bits = u16::from_le_bytes([chunk[0], chunk[1]]);
        let val = f16_to_f32(bits);
        if !val.is_finite() {
            return None;
        }
        out.push(val);
    }
    Some(out)
}

/// 将 `f32` 向量编码为 `f32` 小端字节流（每维 4 字节）。
pub fn encode_embedding_f32_le(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for &v in vec {
        let clamped = if v.is_finite() { v } else { 0.0 };
        out.extend_from_slice(&clamped.to_le_bytes());
    }
    out
}

/// 从 `f32` 小端字节流解码回 `f32` 向量（字节长度非 4 的倍数返回 `None`）。
pub fn decode_embedding_f32_le(bytes: &[u8]) -> Option<Vec<f32>> {
    if bytes.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.chunks_exact(4) {
        let val = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if !val.is_finite() {
            return None;
        }
        out.push(val);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_f16_special_and_subnormal_values() {
        assert_eq!(f32_to_f16(0.0), 0x0000);
        assert_eq!(f16_to_f32(0x0000).to_bits(), 0.0f32.to_bits());
        assert_eq!(f32_to_f16(-0.0), 0x8000);
        assert_eq!(f16_to_f32(0x8000).to_bits(), (-0.0f32).to_bits());

        assert_eq!(f32_to_f16(1.0), 0x3C00);
        assert_eq!(f16_to_f32(0x3C00), 1.0);
        assert_eq!(f32_to_f16(-1.0), 0xBC00);
        assert_eq!(f16_to_f32(0xBC00), -1.0);
        assert_eq!(f32_to_f16(0.5), 0x3800);
        assert_eq!(f16_to_f32(0x3800), 0.5);

        // 最小正次正规 f16 = 2^-24 ≈ 5.9604645e-8
        let min_sub = f16_to_f32(0x0001);
        assert!((min_sub - 2.0f32.powi(-24)).abs() < 1e-12);
        assert_eq!(f32_to_f16(min_sub), 0x0001);

        // 最大有限 f16 = 65504.0
        assert_eq!(f32_to_f16(65504.0), 0x7BFF);
        assert_eq!(f16_to_f32(0x7BFF), 65504.0);

        // 上溢与 NaN
        assert!(f16_to_f32(f32_to_f16(100_000.0)).is_infinite());
        assert!(f16_to_f32(f32_to_f16(f32::NAN)).is_nan());
    }

    #[test]
    fn test_f16_and_f32_blob_roundtrip_precision_1024d() {
        let raw: Vec<f32> = (0..BIOCLIP_25_DIM)
            .map(|i| ((i as f32 * 0.173).sin() * 0.7) + ((i as f32 * 0.037).cos() * 0.3))
            .collect();
        let unit = l2_normalize_vec(&raw);

        // f16 体积严格减半（2048B vs 4096B）
        let blob16 = encode_embedding_f16_le(&unit);
        let blob32 = encode_embedding_f32_le(&unit);
        assert_eq!(blob16.len(), BIOCLIP_25_DIM * 2);
        assert_eq!(blob32.len(), BIOCLIP_25_DIM * 4);

        let dec16 = decode_embedding_f16_le(&blob16).expect("f16 解码应成功");
        let dec32 = decode_embedding_f32_le(&blob32).expect("f32 解码应成功");
        assert_eq!(dec16.len(), BIOCLIP_25_DIM);
        assert_eq!(dec32, unit);

        let max_err = unit
            .iter()
            .zip(dec16.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(max_err < 1e-4, "单位向量 f16 最大分量误差过大: {max_err}");

        let cos = cosine_similarity(&unit, &dec16).expect("余弦有效");
        assert!(
            cos > 0.99999,
            "1024 维 f16 往返余弦保真度应 > 0.99999，实际 {cos}"
        );

        // 奇数/非对齐长度安全拒绝
        assert!(decode_embedding_f16_le(&[1, 2, 3]).is_none());
        assert!(decode_embedding_f32_le(&[1, 2, 3]).is_none());
    }

    #[test]
    fn test_cosine_similarity_cases() {
        let a = l2_normalize_vec(&[1.0, 2.0, 3.0]);
        let b = l2_normalize_vec(&[2.0, 4.0, 6.0]);
        let ortho = vec![1.0, 0.0, 0.0];
        let ortho2 = vec![0.0, 1.0, 0.0];
        let opp = l2_normalize_vec(&[-1.0, -2.0, -3.0]);

        assert!((cosine_similarity(&a, &b).unwrap() - 1.0).abs() < 1e-6);
        assert!(cosine_similarity(&ortho, &ortho2).unwrap().abs() < 1e-6);
        assert!((cosine_similarity(&a, &opp).unwrap() + 1.0).abs() < 1e-6);

        assert!(cosine_similarity(&[], &[]).is_none());
        assert!(cosine_similarity(&[1.0], &[1.0, 2.0]).is_none());
        assert!(cosine_similarity(&[0.0, 0.0], &[1.0, 0.0]).is_none());
        assert!(cosine_similarity(&[f32::NAN, 1.0], &[1.0, 0.0]).is_none());
    }
}
