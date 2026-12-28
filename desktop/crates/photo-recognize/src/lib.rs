//! 物种识别：YOLO 检测 → BioCLIP 全物种零样本分类 → 名录补充（全同步）。
//!
//! 管线语义与持久化格式见 `docs/adr/0002-folder-central-db.md`、
//! `docs/adr/0003-recognition-subsystem.md`；领域类型定义在 `photo-domain`。
//!
//! ## 实现说明
//!
//! - 候选列表中的未映射项 `taxon=None` 也保留（不跳过）
//! - 输入源解析：统一委托 `photo_engine::thumbnail::decode_image_for_recognition` /
//!   `decode_bytes_for_recognition`（含 JPEG 快路径、RAW 内嵌 ≥640px 优先、EXIF 旋正）
//! - 预处理/后处理常数与模型元数据一致
//!
//! ## 识别库表级边界契约
//!
//! `photo-engine` 的 `data.db`（SQLite 库）内含三表：
//!
//! | 表 | 性质 | 内容 |
//! |---|---|---|
//! | `exif_cache` | **缓存** | EXIF 元数据（可从源文件重算，可清） |
//! | `recognition` | **真相** | 识别结果（不可当缓存清） |
//!
//! 本 crate **不直接读写 `data.db`**——recognition 表的写入/读取由 `photo-engine`
//! 的 `FolderDb` 模块完成，本 crate 只负责计算 `Recognition` 值对象。

pub mod audio;
pub mod burst_species;
mod catalog;
mod classifier;
pub mod crop;
pub mod detect;
pub mod evaluation;
pub mod pinyin;
mod pipeline;
mod process_backend;
mod quality_scorer;
pub mod rarity;
pub mod region;
pub mod semantic;
pub mod tagger;

use std::path::{Path, PathBuf};

use photo_domain::{BBox, Capture, FocusPoint, PhotoEmbedding, Recognition};

pub use audio::{
    AudioModelInfo, AudioPredictInput, AudioPrediction, AudioRecognizer, AudioRecognizerError,
    AudioSegment, BIRDNET_MODEL_FILE, BIRDNET_SAMPLE_RATE, BIRDNET_WINDOW_SAMPLES,
    BIRDNET_WINDOW_SECS, DEFAULT_AUDIO_MIN_CONFIDENCE, DEFAULT_AUDIO_TOP_K,
    PlaceholderAudioRecognizer, ProcessAudioRecognizer, load_audio_recognizer_from_registry,
};
pub use burst_species::{
    BurstFrame, BurstGroupUnifyResult, BurstSyncResult, BurstUnifyConfig, BurstWinner,
    DEFAULT_BURST_UNIFY_MIN_CONFIDENCE, ManualBurstSyncOptions, select_burst_winning_frame,
    sync_photo_species_to_burst, sync_species_to_burst_group, unify_burst_group_species,
    unify_burst_groups_species,
};
pub use catalog::{CatalogDb, SpeciesSearchIndex};
pub use classifier::{
    Classified, Classifier, ClassifierCapabilities, ClassifierKind, StandaloneGuardConfig,
};
pub use crop::{
    DEFAULT_CONTEXT_PAD_RATIO, DEFAULT_MIN_CROP_SHORT_SIDE, DEFAULT_SQUARE_PAD_SCALE,
    SQUARE_CROP_PAD_RGB, SquareCropRegion, compute_square_crop_region, crop_pixel_dimensions,
    crop_square_batch_for_classifier, crop_square_for_classifier, crop_square_with_context,
    expand_bbox_square_with_context, expand_bbox_with_context, is_crop_too_small,
};
pub use detect::{
    CLASS_NAMES, Candidate, DEFAULT_RESCUE_CLASSIFIER_MIN_TOP1, DEFAULT_RESCUE_INPUT_SIZE,
    DEFAULT_RESCUE_NO_CLASSIFIER_MIN_BIRD_SCORE, DEFAULT_RESCUE_SCORE_FLOOR,
    DEFAULT_RESCUE_TRIGGER_MIN_BIRD_SCORE, DEFAULT_TILE_OVERLAP, DetectionResult, Detector,
    DetectorCaps, LetterBoxMeta, RescueCandidate, RescueCandidateKind, RescueScanConfig,
    TileDetectionMode, TileRect, TileTriggerInput, WEAK_AERIAL_CLASS_NAMES, choose_tile_grid,
    choose_tile_grid_for, coarse_class_id, generate_tile_grid, map_tile_bbox_to_full,
    match_weak_aerial_class, pick_rescue_candidates, should_trigger_rescue_scan,
};
pub use pinyin::{hanzi_pinyin_initial, pinyin_initials};
pub use pipeline::{
    ClassifierMode, ProgressCallback, RecognitionProgress, RecognitionWithEmbedding,
    RecognizeInput, RecognizeMode, RecognizeOptions, resolve_input,
};
pub use quality_scorer::QualityScorerEngine;
pub use rarity::{
    BIRD_COUNTY_RARITY_GZ, RarityAssessment, RarityAssetMeta, RarityLevel, RarityScopeLevel,
    RegionQuery, RegionalRarityIndex,
};
pub use region::{
    BIRD_COUNTRIES_JSON, BIRD_REGIONS_JSON, BIRD_TAXON_SYNONYM_GROUPS, CHINA_COUNTRY_CODE,
    CHINA_PROVINCES, COUNTRY_OPTIONS, CountryOption, GLOBAL_COUNTRY_CODE, RegionSelection,
    TaxonSynonymTable, are_bird_scientific_names_synonymous, bird_scientific_name_synonyms,
    canonical_bird_scientific_name, country_display_name, default_bird_synonym_table,
    format_region_display, format_region_spec, is_default_china_national,
    is_species_allowed_in_province, is_species_allowed_in_province_with_table,
    is_species_in_country, is_species_in_country_with_table, load_bird_countries,
    load_bird_countries_from_file, load_bird_regions, load_bird_regions_from_file,
    lookup_province_records, lookup_province_records_with_table, normalize_bird_countries_index,
    normalize_bird_regions_index, normalize_scientific_name, parse_region_spec,
};
pub use semantic::{
    BifPrototypes, BioClipTextEncoder, BioClipVisualEncoder, CLIP_CONTEXT_LENGTH, CLIP_EOT_TOKEN,
    CLIP_SOT_TOKEN, SemanticTextBackend, TEXT_MODEL_FILE,
    TEXT_MODEL_FILE as BIOCLIP_TEXT_MODEL_FILE, score_bif_embedding_margin, tokenize_clip_text,
};
pub use tagger::{ImageTagger, ImageTaggerEngine, TaggerCaps, TaggingInput};

// ---------------------------------------------------------------------------
// RecognizeError
// ---------------------------------------------------------------------------

/// 识别系统错误（仅系统级故障，非业务失败）。
///
/// 业务失败（检测无框、分类异常、映射失败）体现在 `Recognition.status`。
#[derive(Debug, thiserror::Error)]
pub enum RecognizeError {
    /// IO 操作失败
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),

    /// ONNX Runtime 推理错误（不依赖 ort 类型，原生推理在 photo-inference）
    #[error("ONNX Runtime 推理错误: {0}")]
    Inference(String),

    /// 名录库访问错误
    #[error("名录库错误: {0}")]
    Catalog(#[from] rusqlite::Error),

    /// 图片解码错误
    #[error("图片错误: {0}")]
    Image(#[from] image::ImageError),

    /// 模型文件加载失败
    #[error("模型加载失败: {0}")]
    ModelLoad(String),

    /// 分类器输出为空
    #[error("分类输出为空")]
    ClassificationOutputEmpty,

    /// RAW 预览提取失败
    #[error("RAW 预览提取失败: {0}")]
    RawPreview(String),

    /// 识别资产（标签 / 中文名表 / VERSION）JSON 解析失败
    #[error("识别资产 JSON 错误: {0}")]
    Json(#[from] serde_json::Error),

    /// 未安装或未启用任何 AI 识别插件
    #[error("未启用任何 AI 识别插件: {0}")]
    NoPluginsInstalled(String),
}

/// 推理后端。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    DirectML,
    Cpu,
}

impl std::fmt::Display for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Backend::DirectML => write!(f, "DirectML"),
            Backend::Cpu => write!(f, "CPU"),
        }
    }
}

/// 校验扩展绑定声明的驱动：未声明、为空或不在该扩展点白名单内时给出 warn 并返回 `None`。
///
/// 白名单直接取自 `photo-plugin` 的扩展点描述，避免宿主与平台清单约定漂移。
pub fn resolve_decl_driver<'a>(
    point: photo_plugin::ExtensionPointId,
    plugin_id: &str,
    decl: &'a photo_plugin::ExtensionDecl,
) -> Option<&'a str> {
    let raw = decl.driver.as_deref().map(str::trim).unwrap_or("");
    if raw.is_empty() {
        tracing::warn!(
            "插件 {} 的扩展点 {} 未声明 driver，跳过装配",
            plugin_id,
            point.as_str()
        );
        return None;
    }
    let allowed = point.supported_drivers();
    if !allowed.is_empty() && !allowed.contains(&raw) {
        tracing::warn!(
            "插件 {} 在扩展点 {} 声明了未知驱动 '{}'（支持：{}），跳过装配",
            plugin_id,
            point.as_str(),
            raw,
            allowed.join(", ")
        );
        return None;
    }
    Some(raw)
}

// ---------------------------------------------------------------------------
// Recognizer
// ---------------------------------------------------------------------------

/// 识别器：按能力集合动态装配检测器、通用分类器与垂类专精分类器，并持有只读名录库连接。
///
/// 示例：
/// ```no_run
/// use photo_recognize::Recognizer;
///
/// let recognizer = Recognizer::new(
///     &std::path::Path::new("./models"),
///     &std::path::Path::new("./data/bird_catalog.db"),
/// ).unwrap();
/// ```
pub struct Recognizer {
    detectors: Vec<Box<dyn Detector>>,
    /// 通用开放集分类后端（BioCLIP 2.5，缺失时可由垂类专精配合 Standalone Guard 独立运行）
    general_classifier: Option<Box<dyn Classifier>>,
    /// 额外通用开放集分类后端列表（多个开放集模型同时启用时保留，供按 `plugin_id` 显式路由）
    extra_general_classifiers: Vec<Box<dyn Classifier>>,
    /// 垂类闭集专精分类后端列表（如 BirdTrace-FastViT-MA36-10K 及未来昆虫/植物模型）
    specialists: Vec<Box<dyn Classifier>>,
    /// 可选的显式目标分类模型插件 ID（`None` 表示自动优选或遵循 `RecognizeOptions::classifier_mode`）
    target_classifier_id: Option<String>,
    catalog: CatalogDb,
    /// 通用检测模型（org_det）的 ONNX Runtime 执行提供程序（Windows 优先 DirectML，失败回退 CPU）
    detection_backend: Backend,
    /// 专职鸟类检测模型（bird_det）的 ONNX Runtime 执行提供程序（未加载时为 None）
    bird_detection_backend: Option<Backend>,
    /// 通用分类模型（bioclip2_model_int8）的 ONNX Runtime 执行提供程序（int8 量化模型固定走 CPU）
    classifier_execution_backend: Backend,
    /// 专职鸟类分类模型（birdtrace.onnx，FP32）的 ONNX Runtime 执行提供程序（未加载时为 None）
    bird_classifier_execution_backend: Option<Backend>,
    /// 图片自动标签器引擎（`recognize.image_tagger` 扩展点）
    tagger_engine: ImageTaggerEngine,
    quality_scorer: QualityScorerEngine,
    /// 已装配的分类模型插件 ID 列表
    loaded_classifier_ids: Vec<String>,
    /// 已装配的插件 ID 列表
    loaded_plugin_ids: Vec<String>,
}

fn normalize_target_classifier_id(model_id: Option<&str>) -> Option<String> {
    let trimmed = model_id.map(str::trim).unwrap_or("");
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return None;
    }
    match trimmed {
        "birds_only" | "bird_trace_only" | "birdtrace_only" => {
            Some("pitta.classifier.birdtrace".to_string())
        }
        "all_species" | "bio_clip_only" | "bioclip_only" => {
            Some("pitta.classifier.bioclip25".to_string())
        }
        other => Some(other.to_string()),
    }
}

impl Recognizer {
    /// 创建识别器（仅兼容包含外部插件子目录的目录布局，不再从扁平 `models/` 加载检测权重）。
    pub fn new(models_dir: &Path, catalog_db: &Path) -> Result<Self, RecognizeError> {
        Self::with_region(models_dir, catalog_db, "")
    }

    /// 创建识别器并启用地区过滤。
    ///
    /// 检测模型（`pitta.detector.general` / `pitta.detector.bird`）已拆分为纯外部插件：
    /// 若 `models_dir` 下存在包含 `plugin.toml` 的外部插件子目录，则自动委托 `PluginManager::from_dirs` 装配；
    /// 否则返回明确错误提示改用 `PluginManager` + `Recognizer::from_registry`。
    pub fn with_region(
        models_dir: &Path,
        catalog_db: &Path,
        region: &str,
    ) -> Result<Self, RecognizeError> {
        let has_plugin_subdirs = std::fs::read_dir(models_dir)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .any(|e| e.path().is_dir() && e.path().join("plugin.toml").is_file());
        if has_plugin_subdirs {
            let data_dir = catalog_db.parent().unwrap_or_else(|| Path::new("data"));
            let data_root = models_dir.parent().map(Path::to_path_buf);
            let mgr = photo_plugin::PluginManager::from_dirs(
                Some(models_dir.to_path_buf()),
                None,
                data_root,
                Default::default(),
                false,
            );
            return Self::from_registry(&mgr.registry, data_dir, catalog_db, region);
        }

        Err(RecognizeError::ModelLoad(format!(
            "检测模型已拆分为纯外部插件（pitta.detector.general / pitta.detector.bird），不再从旧版扁平目录 {} 加载；请安装/启用外部检测插件，或传入包含 plugin.toml 的外部插件目录",
            models_dir.display()
        )))
    }

    /// 从插件注册表动态装配识别器（支持 0 插件 / 仅鸟类专精 / 仅全物种 BioCLIP / 多插件协同）。
    pub fn from_registry(
        registry: &photo_plugin::PluginRegistry,
        builtin_data_dir: &Path,
        catalog_db: &Path,
        region: &str,
    ) -> Result<Self, RecognizeError> {
        let empty = std::collections::BTreeMap::new();
        Self::from_registry_with_settings(registry, &empty, builtin_data_dir, catalog_db, region)
    }

    /// 从插件注册表与插件配置表动态装配识别器与图片标签器。
    pub fn from_registry_with_settings(
        registry: &photo_plugin::PluginRegistry,
        settings: &std::collections::BTreeMap<String, toml::Table>,
        builtin_data_dir: &Path,
        catalog_db: &Path,
        region: &str,
    ) -> Result<Self, RecognizeError> {
        Self::from_capabilities_with_resolver_and_settings(
            &registry.capabilities,
            settings,
            |plugin_id, rel| registry.get(plugin_id).and_then(|p| p.resolve_asset(rel)),
            builtin_data_dir,
            catalog_db,
            region,
        )
    }

    /// 基于能力快照与资产解析回调装配识别器（便于插件热重载与测试注入）。
    pub fn from_capabilities_with_resolver<F>(
        capabilities: &photo_plugin::EffectiveCapabilities,
        resolve_asset: F,
        builtin_data_dir: &Path,
        catalog_db: &Path,
        region: &str,
    ) -> Result<Self, RecognizeError>
    where
        F: FnMut(&str, &str) -> Option<PathBuf>,
    {
        let empty = std::collections::BTreeMap::new();
        Self::from_capabilities_with_resolver_and_settings(
            capabilities,
            &empty,
            resolve_asset,
            builtin_data_dir,
            catalog_db,
            region,
        )
    }

    /// 基于能力快照、插件配置与资产解析回调装配识别器及图片标签引擎。
    pub fn from_capabilities_with_resolver_and_settings<F>(
        capabilities: &photo_plugin::EffectiveCapabilities,
        settings: &std::collections::BTreeMap<String, toml::Table>,
        resolve_asset: F,
        builtin_data_dir: &Path,
        catalog_db: &Path,
        region: &str,
    ) -> Result<Self, RecognizeError>
    where
        F: FnMut(&str, &str) -> Option<PathBuf>,
    {
        use photo_plugin::ExtensionPointId;

        // 宿主不再装配任何原生模型：原子更新资产目录与名录库，并仅合并缺失的插件设置，
        // 避免覆盖插件通过 host.settings.set 写入的运行时设置；地区过滤随每次分类请求传递。
        photo_plugin::update_recognition_host_context(|ctx| {
            ctx.builtin_data_dir = Some(builtin_data_dir.to_path_buf());
            ctx.catalog_db = catalog_db.is_file().then(|| catalog_db.to_path_buf());
            for (plugin_id, table) in settings {
                let entry = ctx.plugin_settings.entry(plugin_id.clone()).or_default();
                for (k, v) in table {
                    entry.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
        });

        let detector_bindings = capabilities.bindings_for(ExtensionPointId::RecognizeDetector);
        let classifier_bindings = capabilities.classifier_bindings();

        if !capabilities.has_any_recognition
            || (detector_bindings.is_empty() && classifier_bindings.is_empty())
        {
            return Err(RecognizeError::NoPluginsInstalled(
                "当前未安装或未启用任何 AI 识别插件，请在「插件管理」安装观鸟专精或全物种套装"
                    .into(),
            ));
        }

        let catalog = if catalog_db.is_file() {
            match CatalogDb::open(catalog_db) {
                Ok(db) => db,
                Err(err) => {
                    tracing::warn!(
                        "打开鸟种名录库失败 ({})，回退内存空库继续进程化识别: {err}",
                        catalog_db.display()
                    );
                    CatalogDb::open_in_memory()?
                }
            }
        } else {
            tracing::warn!(
                "未找到鸟种名录库 ({})，回退内存空库（依赖分类插件内置映射表识别）",
                catalog_db.display()
            );
            CatalogDb::open_in_memory()?
        };
        let mut detectors: Vec<Box<dyn Detector>> = Vec::new();
        let mut loaded_plugin_ids: Vec<String> = Vec::new();

        for binding in &detector_bindings {
            let Some(driver) = resolve_decl_driver(
                ExtensionPointId::RecognizeDetector,
                &binding.plugin_id,
                &binding.decl,
            ) else {
                continue;
            };
            if driver != "process" && driver != "builtin_broker" {
                tracing::warn!(
                    "检测插件 {} 的驱动 '{}' 不受支持（仅支持 process / builtin_broker），跳过",
                    binding.plugin_id,
                    driver
                );
                continue;
            }
            match process_backend::ProcessDetector::from_binding_with_permissions(
                &binding.plugin_id,
                binding,
                capabilities.permissions_for(&binding.plugin_id),
            ) {
                Ok(det) => {
                    detectors.push(Box::new(det));
                    if !loaded_plugin_ids.contains(&binding.plugin_id) {
                        loaded_plugin_ids.push(binding.plugin_id.clone());
                    }
                }
                Err(e) => {
                    tracing::warn!("检测插件 {} 进程装配失败，跳过: {e}", binding.plugin_id);
                }
            }
        }

        // 统一装配分类模型扩展点（`recognize.classifier` 及其历史别名 `recognize.taxon_index` / `recognize.specialist`）：
        // 依据 `ClassifierCapabilities` 自动分桶开放集通用分类器与垂类专精分类器，并记录每个已加载分类模型的 `plugin_id`。
        let mut general_classifier: Option<Box<dyn Classifier>> = None;
        let mut extra_general_classifiers: Vec<Box<dyn Classifier>> = Vec::new();
        let mut specialists: Vec<Box<dyn Classifier>> = Vec::new();
        let mut loaded_classifier_ids: Vec<String> = Vec::new();
        let mut legacy_taxon_index_loaded = false;

        for clf_binding in &classifier_bindings {
            if loaded_classifier_ids
                .iter()
                .any(|id| id == &clf_binding.plugin_id)
            {
                continue;
            }
            let declared_point = clf_binding.decl.point;
            if declared_point == ExtensionPointId::RecognizeTaxonIndex && legacy_taxon_index_loaded
            {
                continue;
            }
            let Some(driver) = resolve_decl_driver(
                declared_point,
                &clf_binding.plugin_id,
                &clf_binding.decl,
            ) else {
                continue;
            };
            let driver_ok = match declared_point {
                ExtensionPointId::RecognizeSpecialist => {
                    driver == "process" || driver == "builtin_broker"
                }
                _ => driver == "process",
            };
            if !driver_ok {
                tracing::warn!(
                    "分类插件 {} 在扩展点 {} 的驱动 '{}' 不受支持，跳过",
                    clf_binding.plugin_id,
                    declared_point.as_str(),
                    driver
                );
                continue;
            }
            let role_point = match declared_point {
                ExtensionPointId::RecognizeSpecialist => ExtensionPointId::RecognizeSpecialist,
                ExtensionPointId::RecognizeTaxonIndex => ExtensionPointId::RecognizeTaxonIndex,
                ExtensionPointId::RecognizeClassifier => {
                    let explicit_kind = clf_binding
                        .decl
                        .get_str("kind")
                        .or_else(|| clf_binding.decl.get_str("role"))
                        .unwrap_or("")
                        .trim();
                    let force_open_set = explicit_kind.eq_ignore_ascii_case("open_set")
                        || explicit_kind.eq_ignore_ascii_case("general")
                        || explicit_kind.eq_ignore_ascii_case("taxon_index");
                    let is_specialist = !force_open_set
                        && (explicit_kind.eq_ignore_ascii_case("specialist")
                            || !clf_binding.decl.domains().is_empty()
                            || !clf_binding.decl.trigger_classes().is_empty());
                    if is_specialist {
                        ExtensionPointId::RecognizeSpecialist
                    } else {
                        ExtensionPointId::RecognizeTaxonIndex
                    }
                }
                other => other,
            };
            match process_backend::ProcessClassifier::from_binding_with_region_and_permissions(
                &clf_binding.plugin_id,
                clf_binding,
                role_point,
                region,
                capabilities.permissions_for(&clf_binding.plugin_id),
            ) {
                Ok(clf) => {
                    let caps = clf.capabilities();
                    let clf_id = if caps.plugin_id.trim().is_empty() {
                        clf_binding.plugin_id.clone()
                    } else {
                        caps.plugin_id
                    };
                    match caps.kind {
                        ClassifierKind::GeneralOpenSet { .. } => {
                            if declared_point == ExtensionPointId::RecognizeTaxonIndex {
                                legacy_taxon_index_loaded = true;
                            }
                            if general_classifier.is_none() {
                                general_classifier = Some(Box::new(clf));
                            } else {
                                extra_general_classifiers.push(Box::new(clf));
                            }
                        }
                        ClassifierKind::DomainSpecialist { .. } => {
                            specialists.push(Box::new(clf));
                        }
                    }
                    if !loaded_classifier_ids.contains(&clf_id) {
                        loaded_classifier_ids.push(clf_id);
                    }
                    if !loaded_plugin_ids.contains(&clf_binding.plugin_id) {
                        loaded_plugin_ids.push(clf_binding.plugin_id.clone());
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        "分类插件 {} ({}) 进程装配失败，跳过: {e}",
                        clf_binding.plugin_id,
                        declared_point.as_str()
                    );
                }
            }
        }

        if general_classifier.is_none()
            && extra_general_classifiers.is_empty()
            && specialists.is_empty()
        {
            return Err(RecognizeError::NoPluginsInstalled(
                "当前未启用任何可用的物种分类插件（请启用 BioCLIP 标签包或 BirdTrace 等分类模型插件）"
                    .into(),
            ));
        }

        let detection_backend = detectors
            .iter()
            .find(|d| !d.is_bird_specialist_detector())
            .or_else(|| detectors.first())
            .and_then(|d| d.execution_backend())
            .unwrap_or(Backend::Cpu);
        let bird_detection_backend = detectors
            .iter()
            .find(|d| d.is_bird_specialist_detector())
            .map(|d| d.execution_backend().unwrap_or(Backend::Cpu));
        let bird_classifier_execution_backend = specialists.first().map(|_| Backend::Cpu);
        let tagger_engine = ImageTaggerEngine::from_capabilities_with_resolver(
            capabilities,
            settings,
            resolve_asset,
        );
        let quality_scorer = QualityScorerEngine::from_capabilities(capabilities);
        for pid in tagger_engine.loaded_plugin_ids() {
            if !loaded_plugin_ids.contains(pid) {
                loaded_plugin_ids.push(pid.clone());
            }
        }

        Ok(Self {
            detectors,
            general_classifier,
            extra_general_classifiers,
            specialists,
            target_classifier_id: None,
            catalog,
            detection_backend,
            bird_detection_backend,
            classifier_execution_backend: Backend::Cpu,
            bird_classifier_execution_backend,
            tagger_engine,
            quality_scorer,
            loaded_classifier_ids,
            loaded_plugin_ids,
        })
    }

    /// 使用注入组件构造识别器（供单元测试确定性验证 4 种能力组合与 Standalone Guard）。
    pub fn with_components(
        detectors: Vec<Box<dyn Detector>>,
        general_classifier: Option<Box<dyn Classifier>>,
        specialists: Vec<Box<dyn Classifier>>,
        catalog: CatalogDb,
    ) -> Self {
        let mut loaded_plugin_ids = Vec::new();
        let mut loaded_classifier_ids = Vec::new();
        for d in &detectors {
            loaded_plugin_ids.push(d.caps().plugin_id.clone());
        }
        if let Some(ref g) = general_classifier {
            let pid = g.plugin_id().to_string();
            loaded_classifier_ids.push(pid.clone());
            loaded_plugin_ids.push(pid);
        }
        for s in &specialists {
            let pid = s.plugin_id().to_string();
            if !loaded_classifier_ids.contains(&pid) {
                loaded_classifier_ids.push(pid.clone());
            }
            loaded_plugin_ids.push(pid);
        }
        let detection_backend = detectors
            .iter()
            .find(|d| !d.is_bird_specialist_detector())
            .or_else(|| detectors.first())
            .and_then(|d| d.execution_backend())
            .unwrap_or(Backend::Cpu);
        let bird_detection_backend = detectors
            .iter()
            .find(|d| d.is_bird_specialist_detector())
            .map(|d| d.execution_backend().unwrap_or(Backend::Cpu));
        let bird_classifier_execution_backend = specialists.first().map(|_| Backend::Cpu);

        Self {
            detectors,
            general_classifier,
            extra_general_classifiers: Vec::new(),
            specialists,
            target_classifier_id: None,
            catalog,
            detection_backend,
            bird_detection_backend,
            classifier_execution_backend: Backend::Cpu,
            bird_classifier_execution_backend,
            tagger_engine: ImageTaggerEngine::default(),
            quality_scorer: QualityScorerEngine::default(),
            loaded_classifier_ids,
            loaded_plugin_ids,
        }
    }

    /// 注入额外的分类模型实例（根据 `ClassifierCapabilities` 自动分入开放集或专精列表，便于多模型路由单测）。
    pub fn with_extra_classifier(mut self, clf: Box<dyn Classifier>) -> Self {
        let caps = clf.capabilities();
        let pid = if caps.plugin_id.trim().is_empty() {
            clf.plugin_id().to_string()
        } else {
            caps.plugin_id
        };
        match caps.kind {
            ClassifierKind::GeneralOpenSet { .. } => {
                if self.general_classifier.is_none() {
                    self.general_classifier = Some(clf);
                } else {
                    self.extra_general_classifiers.push(clf);
                }
            }
            ClassifierKind::DomainSpecialist { .. } => {
                self.specialists.push(clf);
                if self.bird_classifier_execution_backend.is_none() {
                    self.bird_classifier_execution_backend = Some(Backend::Cpu);
                }
            }
        }
        if !self.loaded_classifier_ids.contains(&pid) {
            self.loaded_classifier_ids.push(pid.clone());
        }
        if !self.loaded_plugin_ids.contains(&pid) {
            self.loaded_plugin_ids.push(pid);
        }
        self
    }

    /// 设置当前显式路由的目标分类模型插件 ID（`None` / `Some("")` / `Some("auto")` 恢复自动优选路由）。
    pub fn set_target_classifier(&mut self, model_id: Option<&str>) {
        self.target_classifier_id = normalize_target_classifier_id(model_id);
    }

    /// 返回当前显式路由的目标分类模型插件 ID（自动优选时为 `None`）。
    pub fn target_classifier(&self) -> Option<&str> {
        self.target_classifier_id.as_deref()
    }

    /// 返回已加载的分类模型插件 ID 列表。
    pub fn loaded_classifier_ids(&self) -> &[String] {
        &self.loaded_classifier_ids
    }

    /// 是否已加载指定 `plugin_id` 的分类模型。
    pub fn has_classifier(&self, plugin_id: &str) -> bool {
        let trimmed = plugin_id.trim();
        !trimmed.is_empty() && self.loaded_classifier_ids.iter().any(|id| id == trimmed)
    }

    /// 注入自定义画质评分器引擎（供单元测试验证）。
    pub fn with_quality_scorer_engine(mut self, engine: QualityScorerEngine) -> Self {
        self.quality_scorer = engine;
        self
    }

    /// 注入自定义图片标签器引擎（供单元测试验证）。
    pub fn with_tagger_engine(mut self, engine: ImageTaggerEngine) -> Self {
        for pid in engine.loaded_plugin_ids() {
            if !self.loaded_plugin_ids.contains(pid) {
                self.loaded_plugin_ids.push(pid.clone());
            }
        }
        self.tagger_engine = engine;
        self
    }

    /// 当前主识别后端标识（优先通用分类器，否则首个专精分类器）。
    pub fn classifier_backend(&self) -> &'static str {
        self.general_classifier
            .as_ref()
            .map(|c| c.backend())
            .or_else(|| self.specialists.first().map(|s| s.backend()))
            .unwrap_or("none")
    }

    /// 当前识别是否启用了地区过滤（诊断/状态栏/冒烟用）。
    pub fn region_filter_active(&self) -> bool {
        self.general_classifier
            .as_ref()
            .is_some_and(|c| c.region_filter_active())
            || self
                .extra_general_classifiers
                .iter()
                .any(|c| c.region_filter_active())
            || self.specialists.iter().any(|c| c.region_filter_active())
    }

    /// 原地热切换地区过滤（<1ms），无需卸载重载 ONNX Session 或 npy。
    ///
    /// 同步刷新通用分类器与全部已加载专精后端；空串切回全国（关闭过滤）；
    /// 返回切换后地区过滤是否生效。
    pub fn set_region(&mut self, region: &str) -> bool {
        let bio = self
            .general_classifier
            .as_mut()
            .is_some_and(|c| c.set_region(region));
        let mut any_extra = false;
        for extra in &mut self.extra_general_classifiers {
            if extra.set_region(region) {
                any_extra = true;
            }
        }
        let mut any_spec = false;
        for spec in &mut self.specialists {
            if spec.set_region(region) {
                any_spec = true;
            }
        }
        bio || any_extra || any_spec
    }

    /// 当前识别后端的资产版本（class_index 的语义依赖它），无版本信息时为 None。
    pub fn asset_version(&self) -> Option<String> {
        self.general_classifier
            .as_ref()
            .and_then(|c| c.asset_version())
            .or_else(|| self.specialists.first().and_then(|s| s.asset_version()))
    }

    /// 统一识别入口（默认 [`RecognizeOptions`]）：支持 Capture / 缓存派生字节 / 预解码图像与自动 / 焦点 / 手动框选模式。
    ///
    /// 业务失败体现在 `Recognition.status`，`Err` 仅用于模型/库不可用等系统性故障。
    pub fn recognize_input(
        &mut self,
        input: RecognizeInput<'_>,
        mode: RecognizeMode,
        on_progress: Option<&ProgressCallback>,
    ) -> Result<Recognition, RecognizeError> {
        self.recognize_input_with_options(input, mode, RecognizeOptions::default(), on_progress)
    }

    /// 带显式 [`RecognizeOptions`] 的统一识别入口：透传切片模式、主体上限与小裁片保护阈值。
    pub fn recognize_input_with_options(
        &mut self,
        input: RecognizeInput<'_>,
        mode: RecognizeMode,
        options: RecognizeOptions,
        on_progress: Option<&ProgressCallback>,
    ) -> Result<Recognition, RecognizeError> {
        let target_override = self.target_classifier_id.clone();
        self.recognize_input_with_model(
            input,
            mode,
            options,
            target_override.as_deref(),
            on_progress,
        )
    }

    /// 带显式目标分类模型 ID（`None` / `Some("auto")` 走自动优选，`Some(plugin_id)` 直派该模型）的统一识别入口。
    pub fn recognize_input_with_model(
        &mut self,
        input: RecognizeInput<'_>,
        mode: RecognizeMode,
        options: RecognizeOptions,
        target_classifier_id: Option<&str>,
        on_progress: Option<&ProgressCallback>,
    ) -> Result<Recognition, RecognizeError> {
        pipeline::recognize_input_with_options_and_model(
            &mut self.detectors,
            self.general_classifier.as_deref_mut(),
            &mut self.extra_general_classifiers,
            &mut self.specialists,
            &self.catalog,
            Some(&mut self.tagger_engine),
            Some(&mut self.quality_scorer),
            input,
            mode,
            options,
            target_classifier_id,
            on_progress,
        )
    }

    /// 识别并同步输出主主体的归一化 BioCLIP 2.5 视觉语义向量（不改变识别语义；优先复用分类缓存，零重复推理）。
    pub fn recognize_input_with_embedding(
        &mut self,
        input: RecognizeInput<'_>,
        mode: RecognizeMode,
        options: RecognizeOptions,
        on_progress: Option<&ProgressCallback>,
    ) -> Result<RecognitionWithEmbedding, RecognizeError> {
        let target_override = self.target_classifier_id.clone();
        self.recognize_input_with_embedding_and_model(
            input,
            mode,
            options,
            target_override.as_deref(),
            on_progress,
        )
    }

    /// 带显式目标分类模型 ID 并同步输出主主体视觉语义向量的统一识别入口。
    pub fn recognize_input_with_embedding_and_model(
        &mut self,
        input: RecognizeInput<'_>,
        mode: RecognizeMode,
        options: RecognizeOptions,
        target_classifier_id: Option<&str>,
        on_progress: Option<&ProgressCallback>,
    ) -> Result<RecognitionWithEmbedding, RecognizeError> {
        pipeline::recognize_input_with_embedding_options_and_model(
            &mut self.detectors,
            self.general_classifier.as_deref_mut(),
            &mut self.extra_general_classifiers,
            &mut self.specialists,
            &self.catalog,
            Some(&mut self.tagger_engine),
            Some(&mut self.quality_scorer),
            input,
            mode,
            options,
            target_classifier_id,
            on_progress,
        )
    }

    /// 复用常驻识别器的 BioCLIP 视觉塔为单张照片提取归一化语义向量（无需二次加载 ONNX）。
    /// 未装配通用视觉编码器（如仅鸟类专精模式）时安全返回 `Ok(None)`。
    pub fn extract_embedding(
        &mut self,
        input: RecognizeInput<'_>,
        bbox: Option<BBox>,
    ) -> Result<Option<PhotoEmbedding>, RecognizeError> {
        let Some(ref mut classifier) = self.general_classifier else {
            return Ok(None);
        };
        let embed_space = match classifier.capabilities().kind {
            ClassifierKind::GeneralOpenSet { embed_space } if !embed_space.is_empty() => {
                embed_space
            }
            _ => photo_domain::BIOCLIP_25_MODEL_ID.to_string(),
        };
        let img = match pipeline::resolve_input(input) {
            Ok(img) => img,
            Err((_, msg)) => return Err(RecognizeError::RawPreview(msg.to_string())),
        };
        let target_bbox = bbox.unwrap_or_else(BBox::full);
        let Some(vec) = classifier.embed_region(&img, target_bbox)? else {
            return Ok(None);
        };
        let bif_margin = classifier.score_bif_margin_of(&vec);
        let mut emb = PhotoEmbedding::new_bioclip(
            vec,
            None,
            bbox,
            bif_margin,
            chrono::Utc::now().to_rfc3339(),
        );
        emb.model = embed_space;
        Ok(Some(emb))
    }

    /// 单张全管线识别（[`Recognizer::recognize_input`] 的薄封装）。
    ///
    /// `focus_override`：相机对焦点（`Some` = 跳过检测用对焦点 ROI 直接分类；`None` = 全图检测）。
    pub fn recognize(
        &mut self,
        capture: &Capture,
        focus_override: Option<FocusPoint>,
        on_progress: Option<&ProgressCallback>,
    ) -> Result<Recognition, RecognizeError> {
        self.recognize_input(
            RecognizeInput::Capture(capture),
            RecognizeMode::Auto { focus_override },
            on_progress,
        )
    }

    /// 手动框选区域识别（[`Recognizer::recognize_input`] 的薄封装）。
    ///
    /// 跳过检测，直接对用户给的 `bbox`（归一化 0–1 坐标）分类 + 名录映射。
    pub fn recognize_region(
        &mut self,
        capture: &Capture,
        bbox: BBox,
        on_progress: Option<&ProgressCallback>,
    ) -> Result<Recognition, RecognizeError> {
        self.recognize_input(
            RecognizeInput::Capture(capture),
            RecognizeMode::Region(bbox),
            on_progress,
        )
    }

    /// 返回检测模型当前使用的推理执行后端（向后兼容接口，等价于 [`Self::detection_backend`]）。
    pub fn backend(&self) -> Backend {
        self.detection_backend
    }

    /// 返回主检测模型的推理执行后端。
    pub fn detection_backend(&self) -> Backend {
        self.detection_backend
    }

    /// 专职鸟类检测器是否已启用（按能力标志 `is_bird_specialist_detector` 判定）。
    pub fn bird_detector_active(&self) -> bool {
        self.detectors
            .iter()
            .any(|d| d.is_bird_specialist_detector())
    }

    /// 返回专职鸟类检测模型（`bird_det.onnx`）的执行后端（未加载时为 `None`）。
    pub fn bird_detection_backend(&self) -> Option<Backend> {
        self.bird_detection_backend
    }

    /// 返回通用分类模型（`bioclip2_model_int8.onnx`）的推理执行后端。
    pub fn classifier_execution_backend(&self) -> Backend {
        self.classifier_execution_backend
    }

    /// 专职鸟类分类模型（`birdtrace.onnx`）是否已启用。
    pub fn bird_classifier_active(&self) -> bool {
        !self.specialists.is_empty()
    }

    /// 返回专职鸟类分类后端标识（启用时为 `Some("birdtrace")`，未启用时为 `None`）。
    pub fn bird_classifier_backend(&self) -> Option<&'static str> {
        self.specialists.first().map(|c| c.backend())
    }

    /// 返回专职鸟类分类模型（`birdtrace.onnx`）的执行后端（未加载时为 `None`）。
    pub fn bird_classifier_execution_backend(&self) -> Option<Backend> {
        self.bird_classifier_execution_backend
    }

    /// 已装配的插件 ID 列表。
    pub fn loaded_plugin_ids(&self) -> &[String] {
        &self.loaded_plugin_ids
    }

    /// 是否已加载通用开放集分类器（如 BioCLIP 2.5）。
    pub fn has_general_classifier(&self) -> bool {
        self.general_classifier.is_some() || !self.extra_general_classifiers.is_empty()
    }

    /// 是否存在可用于粗类核验的分类器（如 BioCLIP）。
    pub fn has_coarse_verifier(&self) -> bool {
        self.general_classifier
            .as_ref()
            .is_some_and(|c| c.capabilities().can_verify_coarse)
            || self
                .extra_general_classifiers
                .iter()
                .any(|c| c.capabilities().can_verify_coarse)
            || self
                .specialists
                .iter()
                .any(|s| s.capabilities().can_verify_coarse)
    }

    /// 是否处于无通用核验器的独立专精模式（Standalone Specialist Mode）。
    pub fn is_standalone_specialist_mode(&self) -> bool {
        !self.has_coarse_verifier() && !self.specialists.is_empty()
    }

    /// 已装配的检测器数量。
    pub fn detector_count(&self) -> usize {
        self.detectors.len()
    }

    /// 已装配的垂类专精分类器数量。
    pub fn specialist_count(&self) -> usize {
        self.specialists.len()
    }
}

// ---------------------------------------------------------------------------
// 单元测试
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;
    use photo_domain::{BBox, ImageFormat, RecognitionFailureStage, RecognitionStatus, SourceFile};
    use std::path::PathBuf;

    /// 驱动解析：未声明、空串与未知驱动都返回 None，白名单内驱动原样返回。
    #[test]
    fn test_resolve_decl_driver_requires_declared_whitelisted_driver() {
        let decl = |driver: Option<&str>| photo_plugin::ExtensionDecl {
            point: photo_plugin::ExtensionPointId::RecognizeDetector,
            driver: driver.map(str::to_string),
            priority: None,
            params: toml::Table::new(),
        };
        let point = photo_plugin::ExtensionPointId::RecognizeDetector;
        assert!(resolve_decl_driver(point, "p", &decl(None)).is_none());
        assert!(resolve_decl_driver(point, "p", &decl(Some("   "))).is_none());
        assert!(resolve_decl_driver(point, "p", &decl(Some("unknown_driver"))).is_none());
        assert!(resolve_decl_driver(point, "p", &decl(Some("onnx_yolo"))).is_none());
        assert_eq!(
            resolve_decl_driver(point, "p", &decl(Some("process"))),
            Some("process")
        );
        // 白名单与平台扩展点描述同源
        assert_eq!(
            point.supported_drivers(),
            photo_plugin::all_extension_point_descriptors()
                .into_iter()
                .find(|d| d.id == point)
                .unwrap()
                .supported_drivers
        );
    }

    /// 常驻缓存的前提：识别器要能跨到后台执行器线程（photo-ui 的
    /// SharedRecognizer 把它放进 Arc<Mutex<..>> 后 move 进 background_executor）。
    #[test]
    fn test_recognizer_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<Recognizer>();
    }

    /// 验证失败阶段 → 识别状态的映射表
    #[test]
    fn test_failure_stage_status_mapping() {
        // 检测无框 → Unrecognized(Detection)
        let r = Recognition {
            status: RecognitionStatus::Unrecognized,
            taxon: None,
            class_index: None,
            confidence: None,
            bbox: None,
            candidates: vec![],
            failure_stage: RecognitionFailureStage::Detection,
            recognized_at: String::new(),
            subjects: vec![],
            ..Default::default()
        };
        assert_eq!(r.status, RecognitionStatus::Unrecognized);
        assert_eq!(r.failure_stage, RecognitionFailureStage::Detection);

        // 分类异常 → NeedsReview(Classification)
        let r = Recognition {
            status: RecognitionStatus::NeedsReview,
            taxon: None,
            class_index: None,
            confidence: None,
            bbox: None,
            candidates: vec![],
            failure_stage: RecognitionFailureStage::Classification,
            recognized_at: String::new(),
            subjects: vec![],
            ..Default::default()
        };
        assert_eq!(r.status, RecognitionStatus::NeedsReview);
        assert_eq!(r.failure_stage, RecognitionFailureStage::Classification);

        // 映射失败 → NeedsReview(Mapping)
        let r = Recognition {
            status: RecognitionStatus::NeedsReview,
            taxon: None,
            class_index: None,
            confidence: None,
            bbox: None,
            candidates: vec![],
            failure_stage: RecognitionFailureStage::Mapping,
            recognized_at: String::new(),
            subjects: vec![],
            ..Default::default()
        };
        assert_eq!(r.status, RecognitionStatus::NeedsReview);
        assert_eq!(r.failure_stage, RecognitionFailureStage::Mapping);

        // 资源不可用 → NeedsReview(Assets)
        let r = Recognition {
            status: RecognitionStatus::NeedsReview,
            taxon: None,
            class_index: None,
            confidence: None,
            bbox: None,
            candidates: vec![],
            failure_stage: RecognitionFailureStage::Assets,
            recognized_at: String::new(),
            subjects: vec![],
            ..Default::default()
        };
        assert_eq!(r.status, RecognitionStatus::NeedsReview);
        assert_eq!(r.failure_stage, RecognitionFailureStage::Assets);

        // 全部成功 → Confirmed(None)
        let r = Recognition {
            status: RecognitionStatus::Confirmed,
            taxon: Some(photo_domain::TaxonMatch {
                taxon_id: Some(1),
                cn_name: "乌鸫".into(),
                latin_name: "Turdus merula".into(),
                cn_level: photo_domain::CnLevel::Species,
                ranks: vec![],
            }),
            class_index: Some(100),
            confidence: Some(95.5),
            bbox: Some(BBox::new(0.1, 0.2, 0.5, 0.6)),
            candidates: vec![],
            failure_stage: RecognitionFailureStage::None,
            recognized_at: "2026-07-28T12:00:00+00:00".into(),
            subjects: vec![],
            ..Default::default()
        };
        assert_eq!(r.status, RecognitionStatus::Confirmed);
        assert_eq!(r.failure_stage, RecognitionFailureStage::None);
        assert!(r.taxon.is_some());
    }

    /// 输入源解析：标准 JPEG 直接解码路径
    #[test]
    fn test_resolve_source_jpeg() {
        // 创建临时 JPEG 文件
        let dir = tempfile::TempDir::new().unwrap();
        let img_path = dir.path().join("test.jpg");
        let img = image::RgbImage::from_pixel(100, 100, image::Rgb([128, 64, 32]));
        img.save(&img_path).unwrap();

        let capture = Capture {
            base_name: "test".into(),
            primary_index: 0,
            source_files: vec![SourceFile {
                path: img_path,
                format: ImageFormat::Jpeg,
                file_size: None,
            }],
        };

        let result = super::pipeline::resolve_input(RecognizeInput::Capture(&capture));
        assert!(result.is_ok(), "JPEG 应直接解码成功");
    }

    /// 输入源解析：CachedBytes 有效字节优先，损坏字节回退源文件，Decoded 零解码透传
    #[test]
    fn test_resolve_input_cached_bytes_and_decoded() {
        let dir = tempfile::TempDir::new().unwrap();
        let img_path = dir.path().join("fallback.jpg");
        let img = image::RgbImage::from_pixel(64, 48, image::Rgb([10, 20, 30]));
        img.save(&img_path).unwrap();
        let valid_bytes = std::fs::read(&img_path).unwrap();

        let capture = Capture {
            base_name: "fallback".into(),
            primary_index: 0,
            source_files: vec![SourceFile {
                path: img_path,
                format: ImageFormat::Jpeg,
                file_size: None,
            }],
        };

        // 有效缓存字节：即使不走磁盘也应成功
        let decoded_bytes = super::pipeline::resolve_input(RecognizeInput::CachedBytes {
            capture: &capture,
            bytes: &valid_bytes,
        })
        .expect("有效缓存字节应解码成功");
        assert_eq!((decoded_bytes.width(), decoded_bytes.height()), (64, 48));

        // 损坏缓存字节：自动回退源文件解码成功
        let fallback_img = super::pipeline::resolve_input(RecognizeInput::CachedBytes {
            capture: &capture,
            bytes: b"corrupted",
        })
        .expect("损坏缓存字节应安全回退源文件");
        assert_eq!((fallback_img.width(), fallback_img.height()), (64, 48));

        // Decoded 直接透传
        let pre = image::DynamicImage::ImageRgb8(image::RgbImage::new(32, 24));
        let passthrough = super::pipeline::resolve_input(RecognizeInput::Decoded {
            base_name: "pre",
            image: pre,
        })
        .expect("Decoded 应直接透传");
        assert_eq!((passthrough.width(), passthrough.height()), (32, 24));
    }

    /// 输入源解析：不存在的文件 → Assets 失败
    #[test]
    fn test_resolve_source_nonexistent() {
        let capture = Capture {
            base_name: "missing".into(),
            primary_index: 0,
            source_files: vec![SourceFile {
                path: PathBuf::from("/nonexistent/photo.jpg"),
                format: ImageFormat::Jpeg,
                file_size: None,
            }],
        };

        let result = super::pipeline::resolve_input(RecognizeInput::Capture(&capture));
        assert!(result.is_err());
        let (stage, _msg) = result.err().unwrap();
        assert_eq!(stage, RecognitionFailureStage::Assets);
    }

    /// 输入源解析：无法解码的文件 → Assets 失败
    #[test]
    fn test_resolve_source_unreadable() {
        let dir = tempfile::TempDir::new().unwrap();
        let bad_path = dir.path().join("bad.jpg");
        // 写入非图片数据
        std::fs::write(&bad_path, b"not an image").unwrap();

        let capture = Capture {
            base_name: "bad".into(),
            primary_index: 0,
            source_files: vec![SourceFile {
                path: bad_path,
                format: ImageFormat::Jpeg,
                file_size: None,
            }],
        };

        let result = super::pipeline::resolve_input(RecognizeInput::Capture(&capture));
        assert!(result.is_err());
        let (stage, _msg) = result.err().unwrap();
        assert_eq!(stage, RecognitionFailureStage::Assets);
    }

    /// 纯单元测试：各 RecognizeError 变体可创建
    #[test]
    fn test_recognize_error_variants() {
        let _ = RecognizeError::ModelLoad("test".into());
        let _ = RecognizeError::ClassificationOutputEmpty;
        let _ = RecognizeError::RawPreview("test".into());
    }

    /// 空目录 / 无外部插件子目录时 `Recognizer::new` 应报 ModelLoad 错误，并说明检测模型已迁为外部插件
    #[test]
    fn test_detector_model_missing_returns_modelload_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let models_dir = dir.path().join("models");
        std::fs::create_dir(&models_dir).unwrap();

        let db_path = dir.path().join("bird_catalog.db");
        let result = Recognizer::new(&models_dir, &db_path);

        match result {
            Err(RecognizeError::ModelLoad(msg)) => {
                assert!(
                    msg.contains("外部插件") || msg.contains("pitta.detector"),
                    "错误消息应提示检测模型已拆分为外部插件, got: {msg}"
                );
            }
            Err(e) => panic!("期望 ModelLoad 错误，但得到: {e:?}"),
            Ok(_) => panic!("应返回错误但成功创建了 Recognizer"),
        }
    }

    #[test]
    fn test_taxon_index_keeps_highest_priority_and_breaks() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("catalog.db");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute(
                "CREATE TABLE animal_info (id INTEGER PRIMARY KEY, latin_name TEXT, cn_name TEXT)",
                [],
            )
            .unwrap();
        }
        let plugins_dir = dir.path().join("plugins");
        let write_taxon = |id: &str, priority: i32, with_process: bool| {
            let pdir = plugins_dir.join(id);
            std::fs::create_dir_all(&pdir).unwrap();
            let proc_block = if with_process {
                "[process]\ncommand = \"plugin.py\"\ntimeout_ms = 3000\n"
            } else {
                ""
            };
            std::fs::write(
                pdir.join("plugin.toml"),
                format!(
                    r#"
schema = 1
id = "{id}"
name = "{id}"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

{proc_block}
[[extensions]]
point = "recognize.taxon_index"
driver = "process"
priority = {priority}
embed_space = "{id}"
"#
                ),
            )
            .unwrap();
        };

        // 两个有效 taxon_index 插件：高优先级（200）必须胜出且循环立即 break，不加载低优先级（50）。
        write_taxon("org.example.taxon-low", 50, true);
        write_taxon("org.example.taxon-high", 200, true);

        let mgr = photo_plugin::PluginManager::from_dirs(
            Some(plugins_dir.clone()),
            None,
            None,
            Default::default(),
            false,
        );
        let rec = Recognizer::from_registry(&mgr.registry, dir.path(), &db_path, "").unwrap();
        assert_eq!(
            rec.general_classifier.as_ref().map(|c| c.plugin_id()),
            Some("org.example.taxon-high"),
            "应装配最高优先级的 taxon_index 插件，不得被低优先级覆盖"
        );
        assert_eq!(
            rec.loaded_plugin_ids(),
            &["org.example.taxon-high".to_string()],
            "loaded_plugin_ids 不应包含被跳过的低优先级插件或重复项"
        );

        // 若更高优先级绑定装配失败（缺 [process]），应顺延装配次高优先级后 break。
        let plugins_dir2 = dir.path().join("plugins2");
        let write_taxon2 = |id: &str, priority: i32, with_process: bool| {
            let pdir = plugins_dir2.join(id);
            std::fs::create_dir_all(&pdir).unwrap();
            let proc_block = if with_process {
                "[process]\ncommand = \"plugin.py\"\ntimeout_ms = 3000\n"
            } else {
                ""
            };
            std::fs::write(
                pdir.join("plugin.toml"),
                format!(
                    r#"
schema = 1
id = "{id}"
name = "{id}"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

{proc_block}
[[extensions]]
point = "recognize.taxon_index"
driver = "process"
priority = {priority}
"#
                ),
            )
            .unwrap();
        };
        write_taxon2("org.example.taxon-broken", 300, false);
        write_taxon2("org.example.taxon-mid", 150, true);
        write_taxon2("org.example.taxon-low", 10, true);
        let mgr2 = photo_plugin::PluginManager::from_dirs(
            Some(plugins_dir2),
            None,
            None,
            Default::default(),
            false,
        );
        let rec2 = Recognizer::from_registry(&mgr2.registry, dir.path(), &db_path, "").unwrap();
        assert_eq!(
            rec2.general_classifier.as_ref().map(|c| c.plugin_id()),
            Some("org.example.taxon-mid")
        );
        assert_eq!(
            rec2.loaded_plugin_ids(),
            &["org.example.taxon-mid".to_string()]
        );
    }

    #[test]
    fn test_bird_detector_active_uses_capability_not_hardcoded_plugin_id() {
        struct StubDetector {
            caps: DetectorCaps,
            bird_specialist: bool,
        }
        impl Detector for StubDetector {
            fn caps(&self) -> &DetectorCaps {
                &self.caps
            }
            fn detect_letterbox(
                &mut self,
                _tensor: &[f32],
                _meta: LetterBoxMeta,
                _score_floor: f32,
            ) -> Result<Vec<Candidate>, RecognizeError> {
                Ok(Vec::new())
            }
            fn is_bird_specialist_detector(&self) -> bool {
                self.bird_specialist
            }
        }

        let catalog = CatalogDb::open_in_memory().unwrap();
        let custom_bird = StubDetector {
            caps: DetectorCaps {
                plugin_id: "org.custom.avian-detector".into(),
                input_size: 640,
                provided_classes: std::sync::Arc::from(["bird".into()]),
                standalone_min_score: 0.45,
            },
            bird_specialist: true,
        };
        let rec = Recognizer::with_components(vec![Box::new(custom_bird)], None, vec![], catalog);
        assert!(rec.bird_detector_active());
        assert_eq!(rec.bird_detection_backend(), Some(Backend::Cpu));

        // 即使插件 ID 叫 pitta.detector.bird，若能力标志为 false 也不应误判为鸟类专精检测器。
        let catalog2 = CatalogDb::open_in_memory().unwrap();
        let non_specialist = StubDetector {
            caps: DetectorCaps {
                plugin_id: "pitta.detector.bird".into(),
                input_size: 640,
                provided_classes: std::sync::Arc::from(["animal".into()]),
                standalone_min_score: 0.25,
            },
            bird_specialist: false,
        };
        let rec2 =
            Recognizer::with_components(vec![Box::new(non_specialist)], None, vec![], catalog2);
        assert!(!rec2.bird_detector_active());
        assert_eq!(rec2.bird_detection_backend(), None);
    }

    #[test]
    fn test_recognizer_init_preserves_runtime_host_settings() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("catalog.db");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute(
                "CREATE TABLE animal_info (id INTEGER PRIMARY KEY, latin_name TEXT, cn_name TEXT)",
                [],
            )
            .unwrap();
        }
        let plugins_dir = dir.path().join("plugins");
        let pdir = plugins_dir.join("org.example.taxon-preserve");
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(
            pdir.join("plugin.toml"),
            r#"
schema = 1
id = "org.example.taxon-preserve"
name = "Settings Preserve Test"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "plugin.py"
timeout_ms = 3000

[[extensions]]
point = "recognize.taxon_index"
driver = "process"
priority = 100
"#,
        )
        .unwrap();

        photo_plugin::update_recognition_host_context(|ctx| {
            ctx.plugin_settings
                .entry("test.runtime.other.recognizer".to_string())
                .or_default()
                .insert("api_key".into(), toml::Value::String("live-secret".into()));
            ctx.plugin_settings
                .entry("org.example.taxon-preserve".to_string())
                .or_default()
                .insert("threshold".into(), toml::Value::Float(0.77));
        });

        let mgr = photo_plugin::PluginManager::from_dirs(
            Some(plugins_dir),
            None,
            None,
            Default::default(),
            false,
        );
        // 空 settings（from_registry）不得清空运行时设置。
        let _rec1 = Recognizer::from_registry(&mgr.registry, dir.path(), &db_path, "").unwrap();
        let ctx1 = photo_plugin::recognition_host_context();
        assert_eq!(
            ctx1.plugin_settings
                .get("test.runtime.other.recognizer")
                .and_then(|t| t.get("api_key"))
                .and_then(toml::Value::as_str),
            Some("live-secret")
        );
        assert_eq!(
            ctx1.plugin_settings
                .get("org.example.taxon-preserve")
                .and_then(|t| t.get("threshold"))
                .and_then(toml::Value::as_float),
            Some(0.77)
        );

        // 带旧快照 settings（from_registry_with_settings）不得覆盖已有运行时键，但可补入缺失键。
        let mut stale = std::collections::BTreeMap::new();
        let mut tbl = toml::Table::new();
        tbl.insert("threshold".into(), toml::Value::Float(0.25));
        tbl.insert("region_mode".into(), toml::Value::String("cn".into()));
        stale.insert("org.example.taxon-preserve".to_string(), tbl);

        let _rec2 = Recognizer::from_registry_with_settings(
            &mgr.registry,
            &stale,
            dir.path(),
            &db_path,
            "",
        )
        .unwrap();
        let ctx2 = photo_plugin::recognition_host_context();
        assert_eq!(
            ctx2.plugin_settings
                .get("test.runtime.other.recognizer")
                .and_then(|t| t.get("api_key"))
                .and_then(toml::Value::as_str),
            Some("live-secret")
        );
        assert_eq!(
            ctx2.plugin_settings
                .get("org.example.taxon-preserve")
                .and_then(|t| t.get("threshold"))
                .and_then(toml::Value::as_float),
            Some(0.77)
        );
        assert_eq!(
            ctx2.plugin_settings
                .get("org.example.taxon-preserve")
                .and_then(|t| t.get("region_mode"))
                .and_then(toml::Value::as_str),
            Some("cn")
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_multi_extension_plugin_shares_single_process_via_pool() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("catalog.db");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute(
                "CREATE TABLE animal_info (id INTEGER PRIMARY KEY, latin_name TEXT, cn_name TEXT)",
                [],
            )
            .unwrap();
        }
        let plugins_dir = dir.path().join("plugins");
        let plugin_id = "org.example.multi-ext-shared";
        let pdir = plugins_dir.join(plugin_id);
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(
            pdir.join("plugin.toml"),
            format!(
                r#"
schema = 1
id = "{plugin_id}"
name = "多扩展点共享进程测试插件"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "plugin.py"
timeout_ms = 5000

[[extensions]]
point = "recognize.detector"
driver = "process"
input_size = 32
provided_classes = ["bird"]
is_bird_specialist = true

[[extensions]]
point = "recognize.taxon_index"
driver = "process"
priority = 100
embed_space = "shared-test"

[[extensions]]
point = "recognize.image_tagger"
driver = "process"
namespace = "pose"
requires_image = false
"#
            ),
        )
        .unwrap();
        let pid_log = dir.path().join("pids.log");
        let script = format!(
            r#"#!/usr/bin/env python3
import socket, struct, json, os
with open({pid_log:?}, 'a') as f:
    f.write(str(os.getpid()) + '\n')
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
    method = req.get('method')
    if method == 'detect':
        result = {{'candidates': [{{'bbox': [4, 4, 28, 28], 'score': 0.9, 'class': 'bird'}}]}}
    elif method == 'classify':
        result = {{
            'taxon': {{
                'taxonId': None,
                'cnName': '麻雀',
                'latinName': 'Passer montanus',
                'cnLevel': 'species',
                'ranks': ['Animalia', 'Chordata', 'Aves'],
            }},
            'classIndex': 1,
            'confidence': 92.0,
            'candidates': [],
            'failure': 'none',
        }}
    elif method == 'tag':
        result = {{'tags': []}}
    else:
        result = {{}}
    write_msg({{'jsonrpc': '2.0', 'id': rid, 'result': result}})
"#,
            pid_log = pid_log.to_string_lossy().as_ref()
        );
        let script_path = pdir.join("plugin.py");
        std::fs::write(&script_path, script).unwrap();
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();

        let mgr = photo_plugin::PluginManager::from_dirs(
            Some(plugins_dir),
            None,
            None,
            Default::default(),
            false,
        );
        {
            let mut rec =
                Recognizer::from_registry(&mgr.registry, dir.path(), &db_path, "").unwrap();
            // 同一插件的 detector + taxon_index + image_tagger 三个扩展点共用一个进程池条目（3 个句柄）。
            assert_eq!(
                photo_plugin::global_process_pool().handle_count(plugin_id),
                3
            );
            let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(32, 32));
            let outcome = rec
                .recognize_input(
                    RecognizeInput::Decoded {
                        base_name: "shared",
                        image: img,
                    },
                    RecognizeMode::Auto {
                        focus_override: None,
                    },
                    None,
                )
                .unwrap();
            assert_eq!(outcome.status, RecognitionStatus::Confirmed);
            assert_eq!(rec.loaded_plugin_ids(), &[plugin_id.to_string()]);
        }
        // Recognizer 销毁后，所有共享句柄计数应归零并释放底层进程。
        assert_eq!(
            photo_plugin::global_process_pool().handle_count(plugin_id),
            0
        );
        let pids: Vec<String> = std::fs::read_to_string(&pid_log)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(
            pids.len(),
            1,
            "同一插件的多个扩展点应仅拉起 1 个 OS 进程，实际 PIDs: {pids:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_recognizer_loads_unified_recognize_classifier_extension_point() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("empty_catalog.db");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE taxa (id INTEGER PRIMARY KEY, latin_name TEXT NOT NULL, cn_name TEXT);",
            )
            .unwrap();
        }

        let plugins_dir = dir.path().join("plugins");
        let pdir = plugins_dir.join("org.example.unified-insect");
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(
            pdir.join("plugin.toml"),
            r#"
schema = 1
id = "org.example.unified-insect"
name = "昆虫统一分类器"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true
permissions = ["photo.read"]

[process]
command = "plugin.py"
timeout_ms = 5000

[[extensions]]
point = "recognize.classifier"
driver = "process"
priority = 180
domains = ["Insecta"]
trigger_classes = ["insect"]
"#,
        )
        .unwrap();

        let script = r#"#!/usr/bin/env python3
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
    method = req.get('method')
    if method == 'classify':
        result = {
            'taxon': {
                'taxonId': None,
                'cnName': '碧伟蜓',
                'latinName': 'Anax parthenope',
                'cnLevel': 'species',
                'ranks': ['Animalia', 'Arthropoda', 'Insecta'],
            },
            'classIndex': 7,
            'confidence': 94.5,
            'candidates': [],
            'failure': 'none',
        }
    else:
        result = {}
    write_msg({'jsonrpc': '2.0', 'id': rid, 'result': result})
"#;
        let script_path = pdir.join("plugin.py");
        std::fs::write(&script_path, script).unwrap();
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();

        let mgr = photo_plugin::PluginManager::from_dirs(
            Some(plugins_dir),
            None,
            None,
            Default::default(),
            false,
        );
        let mut rec = Recognizer::from_registry(&mgr.registry, dir.path(), &db_path, "").unwrap();
        assert_eq!(rec.loaded_classifier_ids(), &["org.example.unified-insect"]);
        assert!(rec.has_classifier("org.example.unified-insect"));
        assert_eq!(rec.specialist_count(), 1);

        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(64, 64));
        let outcome = rec
            .recognize_input_with_model(
                RecognizeInput::Decoded {
                    base_name: "dragonfly",
                    image: img,
                },
                RecognizeMode::Auto {
                    focus_override: None,
                },
                RecognizeOptions::default(),
                Some("org.example.unified-insect"),
                None,
            )
            .unwrap();
        assert_eq!(outcome.status, RecognitionStatus::Confirmed);
        assert_eq!(
            outcome.taxon.as_ref().map(|t| t.display_name()),
            Some("碧伟蜓".to_string())
        );
        assert_eq!(
            outcome.subjects[0].backend.as_deref(),
            Some("org.example.unified-insect")
        );
    }
}
