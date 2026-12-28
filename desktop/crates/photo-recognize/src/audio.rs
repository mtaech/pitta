//! 鸟声声纹识别抽象、进程插件适配与占位实现（Wave 2 / ADR 0012）。
//!
//! 本模块定义面向鸟声录音（WAV / MP3 / FLAC / M4A）的统一识别 trait 与值对象，
//! 提供 `driver = "process"` 的进程声纹识别器以及未安装模型插件时的占位回退实现。
//! 原生 `BirdNetOnnxRecognizer` 已迁至 `photo-inference`。

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use photo_domain::{
    BBox, CnLevel, MediaKind, Recognition, RecognitionFailureStage, RecognitionStatus,
    SubjectRecognition, SubjectSource, TaxonCandidate, TaxonMatch,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// BirdNET 标准模型文件名
pub const BIRDNET_MODEL_FILE: &str = "birdnet_v24.onnx";
/// BirdNET 标准输入采样率（48 kHz）
pub const BIRDNET_SAMPLE_RATE: u32 = 48_000;
/// BirdNET 标准滑窗时长（3.0 秒）
pub const BIRDNET_WINDOW_SECS: f32 = 3.0;
/// BirdNET 单窗样本数（48,000 Hz × 3.0s = 144,000）
pub const BIRDNET_WINDOW_SAMPLES: usize = 144_000;
/// 默认最低置信度过滤阈值（0.0–1.0）
pub const DEFAULT_AUDIO_MIN_CONFIDENCE: f32 = 0.15;
/// 默认返回 Top-K 声纹候选数
pub const DEFAULT_AUDIO_TOP_K: usize = 5;

/// 声纹识别错误类型。
#[derive(Debug, Error)]
pub enum AudioRecognizerError {
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("音频文件不存在: {0}")]
    AudioNotFound(PathBuf),
    #[error("不支持的音频格式: {0}")]
    UnsupportedFormat(String),
    #[error("声纹模型尚未就绪: {0}")]
    ModelUnavailable(String),
    #[error("声纹推理失败: {0}")]
    Inference(String),
}

/// 声纹检测命中的时间片段（毫秒，左闭右开）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioSegment {
    pub start_ms: u64,
    pub end_ms: u64,
}

impl AudioSegment {
    pub fn new(start_ms: u64, end_ms: u64) -> Self {
        Self {
            start_ms,
            end_ms: end_ms.max(start_ms),
        }
    }

    pub fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
}

/// 声纹识别输入上下文（支持文件路径与可选预解码单声道 PCM 样本 + BirdNET 地理/季节先验）。
#[derive(Debug, Clone)]
pub struct AudioPredictInput<'a> {
    /// 源录音文件路径
    pub path: &'a Path,
    /// 可选预解码单声道归一化 PCM 样本（`[-1.0, 1.0]`）；为 `None` 时由后端自行解码
    pub samples: Option<&'a [f32]>,
    /// 预解码样本采样率（Hz）
    pub sample_rate: Option<u32>,
    /// 可选录音地点纬度（十进制度，BirdNET 地理先验）
    pub latitude: Option<f64>,
    /// 可选录音地点经度（十进制度，BirdNET 地理先验）
    pub longitude: Option<f64>,
    /// 可选一年内周次（1–48，BirdNET 季节先验）
    pub week_of_year: Option<u8>,
    /// 最低置信度过滤阈值（0.0–1.0）
    pub min_confidence: f32,
    /// 最多返回的物种预测条数
    pub top_k: usize,
}

impl<'a> AudioPredictInput<'a> {
    /// 从音频路径构造默认推理输入。
    pub fn from_path(path: &'a Path) -> Self {
        Self {
            path,
            samples: None,
            sample_rate: None,
            latitude: None,
            longitude: None,
            week_of_year: None,
            min_confidence: DEFAULT_AUDIO_MIN_CONFIDENCE,
            top_k: DEFAULT_AUDIO_TOP_K,
        }
    }

    /// 附加预解码 PCM 样本与采样率（避免重复磁盘解码）。
    pub fn with_pcm(mut self, samples: &'a [f32], sample_rate: u32) -> Self {
        self.samples = Some(samples);
        self.sample_rate = Some(sample_rate);
        self
    }

    /// 附加录音经纬度与周次先验（BirdNET meta-model 兼容）。
    pub fn with_location_prior(
        mut self,
        latitude: f64,
        longitude: f64,
        week_of_year: Option<u8>,
    ) -> Self {
        self.latitude = Some(latitude);
        self.longitude = Some(longitude);
        self.week_of_year = week_of_year.map(|w| w.clamp(1, 48));
        self
    }
}

/// 单条鸟声物种预测结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioPrediction {
    /// 物种中文名（若已映射到本地名录）
    pub species_cn: Option<String>,
    /// 物种拉丁学名
    pub latin_name: String,
    /// 英文俗名 / 模型原始标签
    pub common_name: String,
    /// 预测置信度（0.0–1.0）
    pub confidence: f32,
    /// 命中的时间窗口
    pub segment: AudioSegment,
    /// 可选本地名录匹配项
    pub taxon: Option<TaxonMatch>,
}

impl AudioPrediction {
    /// 转为 0–100 百分比口径（与 `photo-domain` 视觉识别 `confidence` 一致）。
    pub fn confidence_percent(&self) -> f32 {
        (self.confidence.clamp(0.0, 1.0)) * 100.0
    }

    /// 将当前预测转为 `TaxonMatch`（优先复用已映射项，否则由中文名/学名构造）。
    pub fn to_taxon_match(&self) -> TaxonMatch {
        if let Some(ref t) = self.taxon {
            return t.clone();
        }
        TaxonMatch {
            taxon_id: None,
            cn_name: self.species_cn.clone().unwrap_or_default(),
            latin_name: self.latin_name.clone(),
            cn_level: if self.species_cn.is_some() {
                CnLevel::Species
            } else {
                CnLevel::Missing
            },
            ranks: Vec::new(),
        }
    }

    /// 将一组按置信度降序排列的声纹预测收敛为 `photo-domain::Recognition`，便于直接落入 `FolderDb`。
    pub fn to_recognition(predictions: &[AudioPrediction]) -> Recognition {
        Self::to_recognition_with_backend(predictions, None)
    }

    /// 带可选来源插件 ID 的 `Recognition` 转换入口。
    pub fn to_recognition_with_backend(
        predictions: &[AudioPrediction],
        backend: Option<&str>,
    ) -> Recognition {
        let now = chrono::Utc::now().to_rfc3339();
        let Some(top) = predictions.first() else {
            return Recognition {
                status: RecognitionStatus::Unrecognized,
                failure_stage: RecognitionFailureStage::Detection,
                recognized_at: now,
                ..Default::default()
            };
        };
        let top_taxon = top.to_taxon_match();
        let top_conf = top.confidence_percent();
        let candidates: Vec<TaxonCandidate> = predictions
            .iter()
            .enumerate()
            .take(5)
            .map(|(i, p)| TaxonCandidate {
                taxon: Some(p.to_taxon_match()),
                class_index: i as u32,
                confidence: p.confidence_percent(),
            })
            .collect();
        let backend_owned = backend.map(str::to_string);

        Recognition {
            status: RecognitionStatus::Confirmed,
            taxon: Some(top_taxon.clone()),
            class_index: Some(0),
            confidence: Some(top_conf),
            bbox: None,
            candidates: candidates.clone(),
            failure_stage: RecognitionFailureStage::None,
            recognized_at: now,
            subjects: vec![SubjectRecognition {
                index: 0,
                bbox: BBox::full(),
                taxon: Some(top_taxon),
                class_index: Some(0),
                confidence: Some(top_conf),
                candidates,
                source: SubjectSource::Auto,
                verified: false,
                failure: RecognitionFailureStage::None,
                backend: backend_owned.clone(),
            }],
            human_verified: false,
            backend: backend_owned,
            ..Default::default()
        }
    }
}

/// 声纹模型后端元信息（用于 UI 展示与能力探测）。
#[derive(Debug, Clone, PartialEq)]
pub struct AudioModelInfo {
    pub backend_id: &'static str,
    pub display_name: &'static str,
    pub expected_sample_rate: u32,
    pub window_secs: f32,
    pub is_ready: bool,
}

/// 鸟声声纹识别统一 Trait（面向未来 BirdNET ONNX / Perch 等音频模型接入）。
pub trait AudioRecognizer: Send + Sync {
    /// 返回当前声纹后端的模型信息与就绪状态。
    fn model_info(&self) -> AudioModelInfo;

    /// 当前模型是否已完成加载并可执行推理。
    fn is_available(&self) -> bool {
        self.model_info().is_ready
    }

    /// 对输入音频执行物种声纹预测，返回按置信度降序排列的预测列表。
    fn predict(
        &self,
        input: &AudioPredictInput<'_>,
    ) -> Result<Vec<AudioPrediction>, AudioRecognizerError>;
}

/// 未来 BirdNET ONNX 集成前的占位声纹识别器。
///
/// 校验输入合法性后返回 `AudioRecognizerError::ModelUnavailable`，
/// 提示用户当前版本尚未内置 BirdNET ONNX 模型，可通过手动物种标注（`Shift+K`）记录鸟种。
#[derive(Debug, Clone, Default)]
pub struct PlaceholderAudioRecognizer {
    model_dir: Option<PathBuf>,
}

impl PlaceholderAudioRecognizer {
    pub fn new() -> Self {
        Self { model_dir: None }
    }

    /// 指定预期的 BirdNET 模型目录（供后续发现 `birdnet_v24.onnx` 使用）。
    pub fn with_model_dir(model_dir: PathBuf) -> Self {
        Self {
            model_dir: Some(model_dir),
        }
    }

    pub fn model_dir(&self) -> Option<&Path> {
        self.model_dir.as_deref()
    }
}

impl AudioRecognizer for PlaceholderAudioRecognizer {
    fn model_info(&self) -> AudioModelInfo {
        AudioModelInfo {
            backend_id: "birdnet-placeholder",
            display_name: "BirdNET 声纹识别（待接入 ONNX）",
            expected_sample_rate: BIRDNET_SAMPLE_RATE,
            window_secs: BIRDNET_WINDOW_SECS,
            is_ready: false,
        }
    }

    fn predict(
        &self,
        input: &AudioPredictInput<'_>,
    ) -> Result<Vec<AudioPrediction>, AudioRecognizerError> {
        if input.samples.is_none() && !input.path.exists() {
            return Err(AudioRecognizerError::AudioNotFound(
                input.path.to_path_buf(),
            ));
        }
        let ext = input
            .path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        if input.samples.is_none() && MediaKind::from_extension(ext) != Some(MediaKind::Audio) {
            return Err(AudioRecognizerError::UnsupportedFormat(format!(
                "非鸟声录音文件: {}",
                input.path.display()
            )));
        }
        Err(AudioRecognizerError::ModelUnavailable(
            "尚未内置 BirdNET ONNX 声纹模型，当前请使用手动物种标注（Shift+K）".to_string(),
        ))
    }
}

/// 原生进程声纹识别器（`driver = "process"`）：把声纹推理交给插件进程执行。
pub struct ProcessAudioRecognizer {
    client: photo_plugin::SharedProcessClient,
    plugin_id: String,
    expected_sample_rate: u32,
    window_secs: f32,
}

impl ProcessAudioRecognizer {
    /// 从扩展绑定装配进程声纹识别器；缺少安装目录或 `[process]` 配置时返回错误。
    pub fn from_binding(
        binding: &photo_plugin::ExtensionBinding,
    ) -> Result<Self, AudioRecognizerError> {
        Self::from_binding_with_permissions(binding, None)
    }

    /// 从扩展绑定与显式权限列表装配共享进程声纹识别器。
    pub fn from_binding_with_permissions(
        binding: &photo_plugin::ExtensionBinding,
        permissions: Option<&[photo_plugin::PluginPermission]>,
    ) -> Result<Self, AudioRecognizerError> {
        let plugin_id = &binding.plugin_id;
        let dir = binding.install_dir.as_ref().ok_or_else(|| {
            AudioRecognizerError::ModelUnavailable(format!("进程声纹插件 {plugin_id} 缺少安装目录"))
        })?;
        let decl = binding.process.clone().ok_or_else(|| {
            AudioRecognizerError::ModelUnavailable(format!(
                "进程声纹插件 {plugin_id} 缺少 [process] 配置"
            ))
        })?;
        let expected_sample_rate = binding
            .decl
            .get_i64("sample_rate")
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| *v > 0)
            .unwrap_or(BIRDNET_SAMPLE_RATE);
        let window_secs = binding
            .decl
            .get_f64("window_secs")
            .map(|v| v as f32)
            .filter(|v| *v > 0.0)
            .unwrap_or(BIRDNET_WINDOW_SECS);
        Ok(Self {
            client: photo_plugin::shared_process_client(
                plugin_id,
                dir,
                decl,
                permissions.map(|list| list.to_vec()),
            ),
            plugin_id: plugin_id.clone(),
            expected_sample_rate,
            window_secs,
        })
    }
}

#[derive(Deserialize)]
struct ProcessAudioResponse {
    #[serde(default)]
    predictions: Vec<ProcessAudioPrediction>,
}

#[derive(Deserialize)]
struct ProcessAudioPrediction {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    latin_name: Option<String>,
    #[serde(default)]
    common_name: Option<String>,
    #[serde(default)]
    species_cn: Option<String>,
    confidence: f32,
    #[serde(default)]
    start: Option<f64>,
    #[serde(default)]
    end: Option<f64>,
    #[serde(default, alias = "startMs")]
    start_ms: Option<u64>,
    #[serde(default, alias = "endMs")]
    end_ms: Option<u64>,
    #[serde(default)]
    segment: Option<ProcessAudioSegment>,
}

#[derive(Deserialize)]
struct ProcessAudioSegment {
    #[serde(default, alias = "startMs")]
    start_ms: Option<u64>,
    #[serde(default, alias = "endMs")]
    end_ms: Option<u64>,
    #[serde(default)]
    start: Option<f64>,
    #[serde(default)]
    end: Option<f64>,
}

fn nonempty(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn secs_to_ms(secs: f64) -> u64 {
    (secs.max(0.0) * 1000.0).round() as u64
}

fn process_audio_segment(pred: &ProcessAudioPrediction) -> AudioSegment {
    if let (Some(start_ms), Some(end_ms)) = (pred.start_ms, pred.end_ms) {
        return AudioSegment::new(start_ms, end_ms);
    }
    if let Some(seg) = pred.segment.as_ref() {
        if let (Some(start_ms), Some(end_ms)) = (seg.start_ms, seg.end_ms) {
            return AudioSegment::new(start_ms, end_ms);
        }
        let start = seg.start.or(pred.start).unwrap_or(0.0);
        let end = seg.end.or(pred.end).unwrap_or(start);
        return AudioSegment::new(secs_to_ms(start), secs_to_ms(end));
    }
    let start = pred
        .start_ms
        .map(|ms| ms as f64 / 1000.0)
        .or(pred.start)
        .unwrap_or(0.0);
    let end = pred
        .end_ms
        .map(|ms| ms as f64 / 1000.0)
        .or(pred.end)
        .unwrap_or(start);
    AudioSegment::new(secs_to_ms(start), secs_to_ms(end))
}

fn parse_process_audio_predictions(
    result: serde_json::Value,
    input: &AudioPredictInput<'_>,
) -> Result<Vec<AudioPrediction>, AudioRecognizerError> {
    let parsed: ProcessAudioResponse = serde_json::from_value(result)
        .map_err(|e| AudioRecognizerError::Inference(format!("进程声纹识别器返回格式错误: {e}")))?;
    let mut out = Vec::with_capacity(parsed.predictions.len());
    for pred in parsed.predictions {
        let segment = process_audio_segment(&pred);
        let label = nonempty(pred.label);
        let latin_name = nonempty(pred.latin_name)
            .or_else(|| label.clone())
            .unwrap_or_default();
        let common_name = nonempty(pred.common_name)
            .or_else(|| label.clone())
            .unwrap_or_else(|| latin_name.clone());
        out.push(AudioPrediction {
            species_cn: nonempty(pred.species_cn),
            latin_name,
            common_name,
            confidence: pred.confidence.clamp(0.0, 1.0),
            segment,
            taxon: None,
        });
    }
    out.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    if input.top_k > 0 {
        out.truncate(input.top_k);
    }
    Ok(out)
}

impl AudioRecognizer for ProcessAudioRecognizer {
    fn model_info(&self) -> AudioModelInfo {
        AudioModelInfo {
            backend_id: "process",
            display_name: "进程声纹识别",
            expected_sample_rate: self.expected_sample_rate,
            window_secs: self.window_secs,
            is_ready: true,
        }
    }

    fn predict(
        &self,
        input: &AudioPredictInput<'_>,
    ) -> Result<Vec<AudioPrediction>, AudioRecognizerError> {
        if input.samples.is_none() && !input.path.exists() {
            return Err(AudioRecognizerError::AudioNotFound(
                input.path.to_path_buf(),
            ));
        }
        let mut params = serde_json::json!({
            "path": input.path.to_string_lossy(),
            "sample_rate": input.sample_rate,
            "latitude": input.latitude,
            "longitude": input.longitude,
            "week_of_year": input.week_of_year,
            "min_confidence": input.min_confidence,
            "top_k": input.top_k,
        });
        if let Some(samples) = input.samples {
            let mut bytes = Vec::with_capacity(samples.len() * 4);
            for sample in samples {
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
            params["samples_b64"] = serde_json::json!(BASE64.encode(&bytes));
            params["sample_count"] = serde_json::json!(samples.len());
        }
        let result = self
            .client
            .request(photo_plugin::process::METHOD_AUDIO_CLASSIFY, params)
            .map_err(|e| AudioRecognizerError::Inference(format!("{}: {e}", self.plugin_id)))?;
        parse_process_audio_predictions(result, input)
    }
}

/// 从插件注册表装配可用的声纹识别器：
/// 若存在已启用且配置完整的 `recognize.audio_classifier` 进程插件则返回 [`ProcessAudioRecognizer`]，
/// 否则安全回退 [`PlaceholderAudioRecognizer`]。
pub fn load_audio_recognizer_from_registry(
    registry: &photo_plugin::PluginRegistry,
    _catalog_db: Option<&Path>,
) -> Box<dyn AudioRecognizer> {
    let bindings = registry
        .capabilities
        .bindings_for(photo_plugin::ExtensionPointId::RecognizeAudioClassifier);

    for binding in bindings {
        let Some(driver) = crate::resolve_decl_driver(
            photo_plugin::ExtensionPointId::RecognizeAudioClassifier,
            &binding.plugin_id,
            &binding.decl,
        ) else {
            continue;
        };
        if driver == "process" {
            match ProcessAudioRecognizer::from_binding_with_permissions(
                binding,
                registry.capabilities.permissions_for(&binding.plugin_id),
            ) {
                Ok(rec) => {
                    tracing::info!(
                        "已装配进程声纹识别插件 {}（backend={}）",
                        binding.plugin_id,
                        rec.model_info().backend_id
                    );
                    return Box::new(rec);
                }
                Err(e) => {
                    tracing::warn!(
                        "进程声纹插件 {} 装配失败，继续尝试其他插件: {e}",
                        binding.plugin_id
                    );
                    continue;
                }
            }
        }
        tracing::warn!(
            "声纹插件 {} 的驱动 '{}' 不再支持宿主原生装配（仅支持 process），跳过",
            binding.plugin_id,
            driver
        );
    }

    Box::new(PlaceholderAudioRecognizer::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_placeholder_audio_recognizer_trait_and_conversion() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<PlaceholderAudioRecognizer>();

        let recognizer: Box<dyn AudioRecognizer> = Box::new(PlaceholderAudioRecognizer::new());
        let info = recognizer.model_info();
        assert_eq!(info.backend_id, "birdnet-placeholder");
        assert_eq!(info.expected_sample_rate, BIRDNET_SAMPLE_RATE);
        assert!(!recognizer.is_available());

        // 不存在的文件返回 AudioNotFound
        let missing = AudioPredictInput::from_path(Path::new("/nonexistent/dawn.wav"));
        assert!(matches!(
            recognizer.predict(&missing),
            Err(AudioRecognizerError::AudioNotFound(_))
        ));

        // 传入预解码 PCM 样本时应安全返回 ModelUnavailable（无 panic）
        let pcm = vec![0.0f32; 4800];
        let input = AudioPredictInput::from_path(Path::new("pitta.wav"))
            .with_pcm(&pcm, 48_000)
            .with_location_prior(25.04, 102.71, Some(18));
        assert_eq!(input.week_of_year, Some(18));
        assert!(matches!(
            recognizer.predict(&input),
            Err(AudioRecognizerError::ModelUnavailable(_))
        ));

        // 预测结果到 Recognition 转换校验
        let preds = vec![
            AudioPrediction {
                species_cn: Some("仙八色鸫".into()),
                latin_name: "Pitta nympha".into(),
                common_name: "Fairy Pitta".into(),
                confidence: 0.91,
                segment: AudioSegment::new(0, 3000),
                taxon: None,
            },
            AudioPrediction {
                species_cn: Some("蓝翅八色鸫".into()),
                latin_name: "Pitta moluccensis".into(),
                common_name: "Blue-winged Pitta".into(),
                confidence: 0.34,
                segment: AudioSegment::new(0, 3000),
                taxon: None,
            },
        ];
        let rec = AudioPrediction::to_recognition(&preds);
        assert_eq!(rec.status, RecognitionStatus::Confirmed);
        assert_eq!(rec.taxon.as_ref().unwrap().cn_name, "仙八色鸫");
        assert_eq!(rec.candidates.len(), 2);
        assert!((rec.confidence.unwrap() - 91.0).abs() < 0.01);
        assert_eq!(
            AudioPrediction::to_recognition(&[]).status,
            RecognitionStatus::Unrecognized
        );
    }

    #[test]
    fn test_load_audio_recognizer_from_registry_falls_back_to_placeholder() {
        let reg = photo_plugin::PluginRegistry::default();
        let rec = load_audio_recognizer_from_registry(&reg, None);
        assert!(!rec.is_available());
        assert_eq!(rec.model_info().backend_id, "birdnet-placeholder");
    }

    /// 声纹插件装配：driver 为空或标签未显式声明时跳过并保留占位识别器。
    #[test]
    fn test_load_audio_recognizer_requires_driver_and_explicit_labels() {
        let tmp = tempfile::TempDir::new().unwrap();
        let plugin_dir = tmp.path().join("org.example.birdnet");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(plugin_dir.join("birdnet_v24.onnx"), b"dummy").unwrap();

        // 缺少 driver：即使声明了模型与标签也跳过，不触发模型加载
        std::fs::write(
            plugin_dir.join("plugin.toml"),
            r#"
schema = 1
id = "org.example.birdnet"
name = "示例声纹"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "recognize.audio_classifier"
model_file = "birdnet_v24.onnx"
labels_file = "labels.txt"
"#,
        )
        .unwrap();
        let mgr = photo_plugin::PluginManager::from_dirs(
            Some(tmp.path().to_path_buf()),
            None,
            None,
            Default::default(),
            false,
        );
        let rec = load_audio_recognizer_from_registry(&mgr.registry, None);
        assert!(!rec.is_available());

        // 声明 driver 与 model_file，但未声明 labels_json / labels_file：同样跳过
        std::fs::write(
            plugin_dir.join("plugin.toml"),
            r#"
schema = 1
id = "org.example.birdnet"
name = "示例声纹"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "recognize.audio_classifier"
driver = "onnx_birdnet_v24"
model_file = "birdnet_v24.onnx"
"#,
        )
        .unwrap();
        let mgr = photo_plugin::PluginManager::from_dirs(
            Some(tmp.path().to_path_buf()),
            None,
            None,
            Default::default(),
            false,
        );
        let rec = load_audio_recognizer_from_registry(&mgr.registry, None);
        assert!(!rec.is_available());
    }

    #[cfg(unix)]
    #[test]
    fn test_process_audio_recognizer_runs_in_plugin_process() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::TempDir::new().unwrap();
        let plugin_dir = tmp.path().join("org.example.audioproc");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(
            plugin_dir.join("plugin.toml"),
            r#"
schema = 1
id = "org.example.audioproc"
name = "进程声纹示例"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "plugin.py"
timeout_ms = 3000

[[extensions]]
point = "recognize.audio_classifier"
driver = "process"
sample_rate = 48000
window_secs = 3.0
"#,
        )
        .unwrap();
        let script = r#"#!/usr/bin/env python3
#!/usr/bin/env python3
import socket, struct, json, os
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(os.environ['PITTA_SOCKET'])
def read_msg():
    h = b''
    while len(h) < 4:
        c = s.recv(4 - len(h))
        if not c: return None
        h += c
    n = struct.unpack('>I', h)[0]
    b = b''
    while len(b) < n:
        c = s.recv(n - len(b))
        if not c: return None
        b += c
    return json.loads(b)
def write_msg(m):
    b = json.dumps(m).encode()
    s.sendall(struct.pack('>I', len(b)) + b)
for req in iter(read_msg, None):
    rid = req.get('id')
    params = req.get('params', {})
    if req.get('method') == 'audio.classify':
        assert os.path.exists(params['path']), 'path missing'
        assert params['top_k'] == 5
        assert params['min_confidence'] < 0.5
        if 'samples_b64' in params:
            import base64
            raw = base64.b64decode(params['samples_b64'])
            assert len(raw) == params['sample_count'] * 4, 'samples_b64 长度与 sample_count 不一致'
            assert 'samples' not in params, '不应再发送 samples 数组'
        result = {'predictions': [
            {'label': 'Pitta nympha', 'confidence': 0.35, 'start': 3.0, 'end': 6.0},
            {'label': 'Pitta nympha', 'confidence': 0.91, 'start': 0, 'end': 3},
        ]}
    else:
        result = {}
    write_msg({'jsonrpc': '2.0', 'id': rid, 'result': result})
"#;
        let script_path = plugin_dir.join("plugin.py");
        std::fs::write(&script_path, script).unwrap();
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();

        let wav = tmp.path().join("dawn.wav");
        std::fs::write(&wav, b"dummy").unwrap();

        let mgr = photo_plugin::PluginManager::from_dirs(
            Some(tmp.path().to_path_buf()),
            None,
            None,
            Default::default(),
            false,
        );
        let rec = load_audio_recognizer_from_registry(&mgr.registry, None);
        assert!(rec.is_available());
        let info = rec.model_info();
        assert_eq!(info.backend_id, "process");
        assert_eq!(info.expected_sample_rate, 48_000);
        assert!((info.window_secs - 3.0).abs() < 1e-5);

        let input = AudioPredictInput::from_path(&wav);
        let predictions = rec.predict(&input).unwrap();
        assert_eq!(predictions.len(), 2);
        let pcm = [0.25f32, -0.5, 0.75];
        let pcm_input = AudioPredictInput::from_path(&wav).with_pcm(&pcm, 48_000);
        assert_eq!(rec.predict(&pcm_input).unwrap().len(), 2);
        // 按置信度降序
        assert!((predictions[0].confidence - 0.91).abs() < 1e-5);
        assert_eq!(predictions[0].latin_name, "Pitta nympha");
        assert_eq!(predictions[0].common_name, "Pitta nympha");
        assert_eq!(predictions[0].segment, AudioSegment::new(0, 3000));
        assert_eq!(predictions[1].segment, AudioSegment::new(3000, 6000));
        assert!(predictions[0].species_cn.is_none());
        assert!(predictions[0].taxon.is_none());

        let missing = AudioPredictInput::from_path(Path::new("/nonexistent/dawn.wav"));
        assert!(matches!(
            rec.predict(&missing),
            Err(AudioRecognizerError::AudioNotFound(_))
        ));
    }
}
