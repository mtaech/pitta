//! BirdNET v2.4 原生 ONNX 声纹识别实现（从 `photo-recognize` 迁出）。
//!
//! 包含标签解析、WAV PCM 解码、重采样、logits 排序与 `BirdNetOnnxRecognizer`。
//! 声纹 trait、值对象与 `process`/占位实现仍留在宿主 `photo-recognize::audio`。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use ort::session::Session;
use ort::value::Tensor;
use photo_domain::{CnLevel, MediaKind};

use photo_recognize::{
    AudioModelInfo, AudioPredictInput, AudioPrediction, AudioRecognizer, AudioRecognizerError,
    AudioSegment, BIRDNET_MODEL_FILE, BIRDNET_SAMPLE_RATE, BIRDNET_WINDOW_SAMPLES,
    BIRDNET_WINDOW_SECS, CatalogDb, DEFAULT_AUDIO_MIN_CONFIDENCE,
};

/// BirdNET 标签表条目（对应 ONNX 输出列下标）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BirdNetLabel {
    pub latin_name: String,
    pub common_name: String,
    pub species_cn: Option<String>,
}

/// 从 `labels.txt` 或 `labels.json` 解析 BirdNET 标签列表。
pub fn parse_birdnet_labels(path: &Path) -> Result<Vec<BirdNetLabel>, AudioRecognizerError> {
    let text = std::fs::read_to_string(path)?;
    let trimmed = text.trim_start();
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        || trimmed.starts_with('[')
    {
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
            AudioRecognizerError::Inference(format!("解析 BirdNET JSON 标签失败: {e}"))
        })?;
        let arr = value.as_array().ok_or_else(|| {
            AudioRecognizerError::Inference("BirdNET labels.json 顶层必须为数组".into())
        })?;
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            match item {
                serde_json::Value::String(s) => {
                    if let Some(lbl) = parse_birdnet_label_line(s) {
                        out.push(lbl);
                    }
                }
                serde_json::Value::Array(pair) => {
                    let latin = pair.first().and_then(|v| v.as_str()).unwrap_or("").trim();
                    let common = pair.get(1).and_then(|v| v.as_str()).unwrap_or(latin).trim();
                    let cn = pair
                        .get(2)
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    if !latin.is_empty() {
                        out.push(BirdNetLabel {
                            latin_name: latin.to_string(),
                            common_name: common.to_string(),
                            species_cn: cn,
                        });
                    }
                }
                serde_json::Value::Object(obj) => {
                    let latin = obj
                        .get("latin")
                        .or_else(|| obj.get("latin_name"))
                        .or_else(|| obj.get("scientific_name"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim();
                    let common = obj
                        .get("common")
                        .or_else(|| obj.get("common_name"))
                        .or_else(|| obj.get("en"))
                        .and_then(|v| v.as_str())
                        .unwrap_or(latin)
                        .trim();
                    let cn = obj
                        .get("cn")
                        .or_else(|| obj.get("species_cn"))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    if !latin.is_empty() {
                        out.push(BirdNetLabel {
                            latin_name: latin.to_string(),
                            common_name: common.to_string(),
                            species_cn: cn,
                        });
                    } else if let Some(raw) = obj.get("label").and_then(|v| v.as_str())
                        && let Some(mut lbl) = parse_birdnet_label_line(raw)
                    {
                        if lbl.species_cn.is_none() {
                            lbl.species_cn = cn;
                        }
                        out.push(lbl);
                    }
                }
                _ => {}
            }
        }
        return Ok(out);
    }

    let mut labels = Vec::new();
    for line in text.lines() {
        if let Some(lbl) = parse_birdnet_label_line(line) {
            labels.push(lbl);
        }
    }
    Ok(labels)
}

fn parse_birdnet_label_line(raw: &str) -> Option<BirdNetLabel> {
    let line = raw.trim();
    if line.is_empty() {
        return None;
    }
    if let Some((latin, rest)) = line.split_once('\t') {
        let mut parts = rest.split('\t');
        let common = parts.next().unwrap_or(latin).trim();
        let cn = parts
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        return Some(BirdNetLabel {
            latin_name: latin.trim().to_string(),
            common_name: if common.is_empty() {
                latin.trim().to_string()
            } else {
                common.to_string()
            },
            species_cn: cn,
        });
    }
    if let Some((latin, common)) = line.split_once('_') {
        return Some(BirdNetLabel {
            latin_name: latin.trim().to_string(),
            common_name: common.trim().to_string(),
            species_cn: None,
        });
    }
    Some(BirdNetLabel {
        latin_name: line.to_string(),
        common_name: line.to_string(),
        species_cn: None,
    })
}

/// 解码 WAV PCM（16/24/32-bit int 与 32-bit float）为单声道归一化 `f32`（`[-1.0, 1.0]`）与采样率。
pub fn decode_wav_mono_pcm(bytes: &[u8]) -> Result<(Vec<f32>, u32), AudioRecognizerError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(AudioRecognizerError::UnsupportedFormat(
            "仅支持标准 RIFF/WAVE PCM 音频文件".into(),
        ));
    }

    let mut pos = 12usize;
    let mut audio_format: Option<u16> = None;
    let mut num_channels: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut bits_per_sample: Option<u16> = None;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;
        let available = bytes.len().saturating_sub(pos);
        let actual_size = chunk_size.min(available);
        let chunk = &bytes[pos..pos + actual_size];

        if chunk_id == b"fmt " {
            if chunk.len() < 16 {
                return Err(AudioRecognizerError::UnsupportedFormat(
                    "WAV fmt 块不完整".into(),
                ));
            }
            let fmt_tag = u16::from_le_bytes([chunk[0], chunk[1]]);
            let ch = u16::from_le_bytes([chunk[2], chunk[3]]);
            let sr = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            let bps = u16::from_le_bytes([chunk[14], chunk[15]]);
            let effective_tag = if fmt_tag == 0xFFFE && chunk.len() >= 26 {
                u16::from_le_bytes([chunk[24], chunk[25]])
            } else {
                fmt_tag
            };
            audio_format = Some(effective_tag);
            num_channels = Some(ch);
            sample_rate = Some(sr);
            bits_per_sample = Some(bps);
        } else if chunk_id == b"data" {
            data_slice = Some(chunk);
        }

        // RIFF 子块按 2 字节偶对齐
        let padded = chunk_size.saturating_add(chunk_size & 1);
        pos = pos.saturating_add(padded);
    }

    let fmt = audio_format
        .ok_or_else(|| AudioRecognizerError::UnsupportedFormat("WAV 缺少 fmt 块".into()))?;
    let channels = num_channels.unwrap_or(0) as usize;
    let sr = sample_rate.unwrap_or(0);
    let bps = bits_per_sample.unwrap_or(0);
    let data = data_slice
        .ok_or_else(|| AudioRecognizerError::UnsupportedFormat("WAV 缺少 data 块".into()))?;

    if channels == 0 || sr == 0 {
        return Err(AudioRecognizerError::UnsupportedFormat(format!(
            "WAV 通道或采样率非法: ch={channels}, sr={sr}"
        )));
    }
    let bytes_per_sample = (bps / 8) as usize;
    if !matches!((fmt, bps), (1, 16) | (1, 24) | (1, 32) | (3, 32)) {
        return Err(AudioRecognizerError::UnsupportedFormat(format!(
            "暂不支持的 WAV PCM 格式: format={fmt}, bits={bps}"
        )));
    }
    let frame_bytes = channels * bytes_per_sample;
    if frame_bytes == 0 {
        return Err(AudioRecognizerError::UnsupportedFormat(
            "WAV 帧大小非法".into(),
        ));
    }

    let num_frames = data.len() / frame_bytes;
    let mut mono = Vec::with_capacity(num_frames);
    let inv_ch = 1.0 / (channels as f32);

    for frame in data.chunks_exact(frame_bytes) {
        let mut acc = 0.0f32;
        for ch_bytes in frame.chunks_exact(bytes_per_sample) {
            let sample = match (fmt, bps) {
                (1, 16) => {
                    let v = i16::from_le_bytes([ch_bytes[0], ch_bytes[1]]);
                    v as f32 / 32768.0
                }
                (1, 24) => {
                    let raw = ((ch_bytes[2] as i32) << 24)
                        | ((ch_bytes[1] as i32) << 16)
                        | ((ch_bytes[0] as i32) << 8);
                    (raw >> 8) as f32 / 8_388_608.0
                }
                (1, 32) => {
                    let v =
                        i32::from_le_bytes([ch_bytes[0], ch_bytes[1], ch_bytes[2], ch_bytes[3]]);
                    (v as f64 / 2_147_483_648.0) as f32
                }
                (3, 32) => {
                    let v =
                        f32::from_le_bytes([ch_bytes[0], ch_bytes[1], ch_bytes[2], ch_bytes[3]]);
                    if v.is_finite() {
                        v.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    }
                }
                _ => 0.0,
            };
            acc += sample;
        }
        mono.push((acc * inv_ch).clamp(-1.0, 1.0));
    }

    Ok((mono, sr))
}

/// 线性重采样单声道 PCM 至目标采样率（48 kHz）。
pub fn resample_linear(samples: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if samples.is_empty() || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    if src_rate == dst_rate {
        return samples.to_vec();
    }
    let out_len = ((samples.len() as f64) * (dst_rate as f64) / (src_rate as f64))
        .round()
        .max(1.0) as usize;
    let ratio = src_rate as f64 / dst_rate as f64;
    let last_idx = samples.len() - 1;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx0 = (pos.floor() as usize).min(last_idx);
        let idx1 = (idx0 + 1).min(last_idx);
        let frac = (pos - idx0 as f64) as f32;
        let v = samples[idx0] * (1.0 - frac) + samples[idx1] * frac;
        out.push(v);
    }
    out
}

/// 将单窗 BirdNET 输出 logits 转换为按置信度降序排列的 `(class_idx, confidence_0_to_1)`。
///
/// 若所有输出值已在 `[0.0, 1.0]` 且和接近 `1.0`（即模型已内嵌 softmax/概率输出），直接读取；
/// 否则对 raw logits 执行逐类 `sigmoid(x)`（BirdNET v2.4 多标签声纹标准口径）。
pub fn rank_birdnet_logits(logits: &[f32], min_confidence: f32, top_k: usize) -> Vec<(usize, f32)> {
    if logits.is_empty() || top_k == 0 {
        return Vec::new();
    }
    let floor = if min_confidence.is_finite() {
        min_confidence.clamp(0.0, 1.0)
    } else {
        DEFAULT_AUDIO_MIN_CONFIDENCE
    };
    let mut all_unit = true;
    let mut sum = 0.0f64;
    for &x in logits {
        if !x.is_finite() || !(0.0..=1.0).contains(&x) {
            all_unit = false;
            break;
        }
        sum += x as f64;
    }
    let already_prob = all_unit && logits.len() > 1 && (sum - 1.0).abs() < 1e-2;

    let mut scored: Vec<(usize, f32)> = logits
        .iter()
        .enumerate()
        .filter_map(|(idx, &raw)| {
            if !raw.is_finite() {
                return None;
            }
            let prob = if already_prob {
                raw.clamp(0.0, 1.0)
            } else {
                1.0 / (1.0 + (-raw).exp())
            };
            (prob >= floor).then_some((idx, prob))
        })
        .collect();

    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    scored.truncate(top_k);
    scored
}

/// 基于 BirdNET v2.4 ONNX 的真实鸟声声纹识别器。
pub struct BirdNetOnnxRecognizer {
    session: Mutex<Session>,
    labels: Vec<BirdNetLabel>,
    catalog: Option<Mutex<CatalogDb>>,
    plugin_id: String,
    expects_meta_input: bool,
}

impl BirdNetOnnxRecognizer {
    /// 从显式 `birdnet_v24.onnx`、标签文件与可选名录库装配。
    pub fn load(
        model_path: &Path,
        labels_path: &Path,
        catalog_db: Option<&Path>,
        plugin_id: impl Into<String>,
    ) -> Result<Self, AudioRecognizerError> {
        if !model_path.is_file() {
            return Err(AudioRecognizerError::ModelUnavailable(format!(
                "BirdNET ONNX 模型不存在: {}",
                model_path.display()
            )));
        }
        if !labels_path.is_file() {
            return Err(AudioRecognizerError::ModelUnavailable(format!(
                "BirdNET 标签文件不存在: {}",
                labels_path.display()
            )));
        }
        let labels = parse_birdnet_labels(labels_path)?;
        if labels.is_empty() {
            return Err(AudioRecognizerError::ModelUnavailable(format!(
                "BirdNET 标签文件为空: {}",
                labels_path.display()
            )));
        }
        let session = crate::load_cpu_model(model_path)
            .map_err(|e| AudioRecognizerError::ModelUnavailable(e.to_string()))?;
        let expects_meta_input = session.inputs().len() >= 2;
        let catalog = catalog_db
            .filter(|p| p.is_file())
            .and_then(|p| CatalogDb::open(p).ok())
            .map(Mutex::new);

        Ok(Self {
            session: Mutex::new(session),
            labels,
            catalog,
            plugin_id: plugin_id.into(),
            expects_meta_input,
        })
    }

    /// 从目录自动发现 `birdnet_v24.onnx` 与 `labels.txt` / `labels.json`。
    pub fn from_dir(dir: &Path, catalog_db: Option<&Path>) -> Result<Self, AudioRecognizerError> {
        let model_path = dir.join(BIRDNET_MODEL_FILE);
        let labels_path = ["labels.txt", "labels.json"]
            .into_iter()
            .map(|f| dir.join(f))
            .find(|p| p.is_file())
            .ok_or_else(|| {
                AudioRecognizerError::ModelUnavailable(format!(
                    "未找到 BirdNET 标签文件 (labels.txt / labels.json): {}",
                    dir.display()
                ))
            })?;
        Self::load(
            &model_path,
            &labels_path,
            catalog_db,
            "pitta.audio.birdnet-v24",
        )
    }

    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    pub fn label_count(&self) -> usize {
        self.labels.len()
    }

    fn run_window(
        &self,
        window_pcm: &[f32],
        lat: Option<f64>,
        lon: Option<f64>,
        week: Option<u8>,
    ) -> Result<Vec<f32>, AudioRecognizerError> {
        let mut buf = Vec::with_capacity(BIRDNET_WINDOW_SAMPLES);
        buf.extend_from_slice(&window_pcm[..window_pcm.len().min(BIRDNET_WINDOW_SAMPLES)]);
        if buf.len() < BIRDNET_WINDOW_SAMPLES {
            buf.resize(BIRDNET_WINDOW_SAMPLES, 0.0);
        }
        let audio_tensor =
            Tensor::from_array(([1usize, BIRDNET_WINDOW_SAMPLES], buf.into_boxed_slice()))
                .map_err(|e| AudioRecognizerError::Inference(e.to_string()))?;

        let mut session = self
            .session
            .lock()
            .map_err(|_| AudioRecognizerError::Inference("ONNX Session 锁中毒".into()))?;

        let outputs = if self.expects_meta_input {
            let meta_vec = vec![
                lat.unwrap_or(-1.0) as f32,
                lon.unwrap_or(-1.0) as f32,
                week.map(|w| w as f32).unwrap_or(-1.0),
            ];
            let meta_tensor = Tensor::from_array(([1usize, 3], meta_vec.into_boxed_slice()))
                .map_err(|e| AudioRecognizerError::Inference(e.to_string()))?;
            session
                .run(ort::inputs![audio_tensor, meta_tensor])
                .map_err(|e| AudioRecognizerError::Inference(e.to_string()))?
        } else {
            session
                .run(ort::inputs![audio_tensor])
                .map_err(|e| AudioRecognizerError::Inference(e.to_string()))?
        };

        if outputs.len() == 0 {
            return Err(AudioRecognizerError::Inference("BirdNET 推理无输出".into()));
        }
        let (_shape, flat) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| AudioRecognizerError::Inference(e.to_string()))?;
        Ok(flat.to_vec())
    }
}

impl AudioRecognizer for BirdNetOnnxRecognizer {
    fn model_info(&self) -> AudioModelInfo {
        AudioModelInfo {
            backend_id: "birdnet-v24",
            display_name: "BirdNET v2.4 鸟声声纹识别",
            expected_sample_rate: BIRDNET_SAMPLE_RATE,
            window_secs: BIRDNET_WINDOW_SECS,
            is_ready: true,
        }
    }

    fn predict(
        &self,
        input: &AudioPredictInput<'_>,
    ) -> Result<Vec<AudioPrediction>, AudioRecognizerError> {
        let (mono, src_rate) = if let Some(samples) = input.samples {
            (
                samples.to_vec(),
                input.sample_rate.unwrap_or(BIRDNET_SAMPLE_RATE),
            )
        } else {
            if !input.path.exists() {
                return Err(AudioRecognizerError::AudioNotFound(
                    input.path.to_path_buf(),
                ));
            }
            let ext = input
                .path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default();
            if MediaKind::from_extension(ext) != Some(MediaKind::Audio) {
                return Err(AudioRecognizerError::UnsupportedFormat(format!(
                    "非鸟声录音文件: {}",
                    input.path.display()
                )));
            }
            let bytes = std::fs::read(input.path)?;
            decode_wav_mono_pcm(&bytes)?
        };

        let resampled = resample_linear(&mono, src_rate, BIRDNET_SAMPLE_RATE);
        if resampled.is_empty() {
            return Ok(Vec::new());
        }

        let top_k = input.top_k.max(1);
        let mut best_by_species: HashMap<String, (usize, f32, AudioSegment)> = HashMap::new();

        for (win_idx, chunk) in resampled.chunks(BIRDNET_WINDOW_SAMPLES).enumerate() {
            let start_sample = win_idx * BIRDNET_WINDOW_SAMPLES;
            let end_sample = start_sample + chunk.len();
            let start_ms = (start_sample as u64 * 1000) / BIRDNET_SAMPLE_RATE as u64;
            let end_ms =
                ((end_sample as u64 * 1000) / BIRDNET_SAMPLE_RATE as u64).max(start_ms + 1);
            let segment = AudioSegment::new(start_ms, end_ms);

            let logits =
                self.run_window(chunk, input.latitude, input.longitude, input.week_of_year)?;
            let limit = self.labels.len().min(logits.len());
            for (cls_idx, conf) in
                rank_birdnet_logits(&logits[..limit], input.min_confidence, top_k)
            {
                let latin = &self.labels[cls_idx].latin_name;
                match best_by_species.get_mut(latin) {
                    Some(existing) if existing.1 >= conf => {}
                    Some(existing) => *existing = (cls_idx, conf, segment),
                    None => {
                        best_by_species.insert(latin.clone(), (cls_idx, conf, segment));
                    }
                }
            }
        }

        let mut merged: Vec<(usize, f32, AudioSegment)> = best_by_species.into_values().collect();
        merged.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        merged.truncate(top_k);

        let catalog_guard = self.catalog.as_ref().and_then(|m| m.lock().ok());
        let predictions = merged
            .into_iter()
            .map(|(cls_idx, conf, segment)| {
                let lbl = &self.labels[cls_idx];
                let mut taxon = catalog_guard
                    .as_ref()
                    .and_then(|db| db.resolve_latin(&lbl.latin_name));
                let species_cn = lbl.species_cn.clone().or_else(|| {
                    taxon
                        .as_ref()
                        .map(|t| t.cn_name.clone())
                        .filter(|s| !s.is_empty())
                });
                if let (Some(t), Some(cn)) = (taxon.as_mut(), species_cn.as_ref())
                    && t.cn_name.is_empty()
                {
                    t.cn_name = cn.clone();
                    t.cn_level = CnLevel::Species;
                }
                AudioPrediction {
                    species_cn,
                    latin_name: lbl.latin_name.clone(),
                    common_name: lbl.common_name.clone(),
                    confidence: conf,
                    segment,
                    taxon,
                }
            })
            .collect();

        Ok(predictions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_wav_bytes(
        audio_format: u16,
        channels: u16,
        sample_rate: u32,
        bits_per_sample: u16,
        data: &[u8],
    ) -> Vec<u8> {
        let block_align = channels * (bits_per_sample / 8);
        let byte_rate = sample_rate * block_align as u32;
        let mut buf = Vec::new();
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&0u32.to_le_bytes()); // placeholder
        buf.extend_from_slice(b"WAVE");

        // 插入一个奇数长度 JUNK 子块以验证对齐跳过逻辑
        buf.extend_from_slice(b"JUNK");
        buf.extend_from_slice(&3u32.to_le_bytes());
        buf.extend_from_slice(&[1, 2, 3, 0]);

        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&audio_format.to_le_bytes());
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&byte_rate.to_le_bytes());
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&bits_per_sample.to_le_bytes());

        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
        buf.extend_from_slice(data);
        let riff_size = (buf.len() - 8) as u32;
        buf[4..8].copy_from_slice(&riff_size.to_le_bytes());
        buf
    }

    #[test]
    fn test_decode_wav_pcm_16_24_32_and_float32_stereo_downmix() {
        // 16-bit PCM 立体声 (left=16384 -> 0.5, right=-8192 -> -0.25 => mono=0.125)
        let mut d16 = Vec::new();
        d16.extend_from_slice(&16384i16.to_le_bytes());
        d16.extend_from_slice(&(-8192i16).to_le_bytes());
        let w16 = build_wav_bytes(1, 2, 44_100, 16, &d16);
        let (pcm16, sr16) = decode_wav_mono_pcm(&w16).unwrap();
        assert_eq!(sr16, 44_100);
        assert_eq!(pcm16.len(), 1);
        assert!((pcm16[0] - 0.125).abs() < 1e-4);

        // 24-bit PCM 单声道 (+0.5 = 4194304 = 0x400000, -0.5 = -4194304 = 0xC00000)
        let d24 = [0x00, 0x00, 0x40, 0x00, 0x00, 0xC0];
        let w24 = build_wav_bytes(1, 1, 48_000, 24, &d24);
        let (pcm24, sr24) = decode_wav_mono_pcm(&w24).unwrap();
        assert_eq!(sr24, 48_000);
        assert_eq!(pcm24.len(), 2);
        assert!((pcm24[0] - 0.5).abs() < 1e-5);
        assert!((pcm24[1] + 0.5).abs() < 1e-5);

        // 32-bit int PCM
        let mut d32 = Vec::new();
        d32.extend_from_slice(&(i32::MAX / 2).to_le_bytes());
        let w32 = build_wav_bytes(1, 1, 16_000, 32, &d32);
        let (pcm32, sr32) = decode_wav_mono_pcm(&w32).unwrap();
        assert_eq!(sr32, 16_000);
        assert!((pcm32[0] - 0.5).abs() < 1e-4);

        // 32-bit IEEE float
        let mut df32 = Vec::new();
        df32.extend_from_slice(&(-0.75f32).to_le_bytes());
        let wf32 = build_wav_bytes(3, 1, 48_000, 32, &df32);
        let (pcmf32, _) = decode_wav_mono_pcm(&wf32).unwrap();
        assert!((pcmf32[0] + 0.75).abs() < 1e-6);
    }

    #[test]
    fn test_resample_linear_to_48khz() {
        let src = vec![0.0f32, 1.0, 0.0];
        let resampled = resample_linear(&src, 16_000, BIRDNET_SAMPLE_RATE);
        assert_eq!(resampled.len(), 9);
        assert!((resampled[0] - 0.0).abs() < 1e-5);
        assert!((resampled[3] - 1.0).abs() < 1e-5);
        assert!((resampled[6] - 0.0).abs() < 1e-5);
    }

    #[test]
    fn test_parse_birdnet_labels_txt_and_json() {
        let tmp = tempfile::TempDir::new().unwrap();
        let txt_path = tmp.path().join("labels.txt");
        std::fs::write(
            &txt_path,
            "Passer montanus_Eurasian Tree Sparrow\nPitta nympha\tFairy Pitta\t仙八色鸫\n",
        )
        .unwrap();
        let txt_labels = parse_birdnet_labels(&txt_path).unwrap();
        assert_eq!(txt_labels.len(), 2);
        assert_eq!(txt_labels[0].latin_name, "Passer montanus");
        assert_eq!(txt_labels[0].common_name, "Eurasian Tree Sparrow");
        assert_eq!(txt_labels[1].species_cn.as_deref(), Some("仙八色鸫"));

        let json_path = tmp.path().join("labels.json");
        std::fs::write(
            &json_path,
            r#"[{"latin":"Turdus merula","common":"Common Blackbird","cn":"乌鸫"},"Anser anser_Greylag Goose"]"#,
        )
        .unwrap();
        let json_labels = parse_birdnet_labels(&json_path).unwrap();
        assert_eq!(json_labels.len(), 2);
        assert_eq!(json_labels[0].species_cn.as_deref(), Some("乌鸫"));
        assert_eq!(json_labels[1].latin_name, "Anser anser");
    }

    #[test]
    fn test_rank_birdnet_logits_raw_and_prob() {
        let raw_logits = [-5.0f32, 2.2, 0.0, -1.0];
        let ranked = rank_birdnet_logits(&raw_logits, 0.4, 2);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].0, 1);
        assert!(ranked[0].1 > 0.89);
        assert_eq!(ranked[1].0, 2);
        assert!((ranked[1].1 - 0.5).abs() < 1e-5);

        let probs = [0.05f32, 0.70, 0.25];
        let ranked_p = rank_birdnet_logits(&probs, 0.20, 3);
        assert_eq!(ranked_p, vec![(1, 0.70), (2, 0.25)]);
    }
}
