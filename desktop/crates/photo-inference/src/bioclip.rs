//! BioCLIP 2.5（ViT-H/14）后端：图像塔（int8 ONNX）→ 余弦检索预先算好的文本 embedding → 物种。
//!
//! **标签本身就是学名**，不需要类别号→名录的映射表：覆盖中国包 9.3 万类群，
//! 本地名录只用来补中文名与名录主键（taxon_id）。
//!
//! 外部插件资产布局（`<user_plugins_dir>/pitta.classifier.bioclip25/` + 宿主 `data/` 回退）：
//!
//! ```text
//! <plugin>/bioclip25h_visual_int8.onnx   图像塔：image [B,3,224,224] f32 → image_features [B,1024]
//! <plugin>/txt_emb_bioclip-2.5.npy       [1024, K] <f4 C 序，列已 L2 归一化（名录子集）
//! <plugin>/txt_emb_bioclip-2.5.json      [[七级路径, 常用名], ...]，与 npy 列一一对应
//! <plugin>/VERSION                       资产版本（记进结果诊断）
//! data/taxon/zh_names.json               {拉丁名(种/属/科): 中文名}（宿主内置回退）
//! ```
//!
//! 预处理按 pybioclip 对 TreeOfLife 系列的做法：**直接 squash 到 224×224**（不保持长宽比、
//! 不中心裁剪）+ Lanczos3 + CLIP 归一化。

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use image::{DynamicImage, GenericImageView, RgbImage, imageops::FilterType};
use ort::session::Session;
use ort::value::Tensor;
use photo_domain::{BBox, CnLevel, RecognitionFailureStage, TaxonCandidate, TaxonMatch};

use crate::catalog::CatalogDb;
use crate::classifier::{
    Classified, Classifier, ClassifierCapabilities, ClassifierKind, StandaloneGuardConfig,
};
use crate::model::ort_error;
use crate::region::{
    BIRD_COUNTRIES_JSON, CHINA_COUNTRY_CODE, RegionSelection, load_bird_countries_from_file,
    parse_region_spec,
};
use photo_recognize::RecognizeError;
pub use photo_recognize::{
    BifPrototypes, DEFAULT_CONTEXT_PAD_RATIO, DEFAULT_MIN_CROP_SHORT_SIDE,
    expand_bbox_with_context, score_bif_embedding_margin,
};

/// 图像塔输入边长
pub(crate) const SZ: usize = 224;
/// 图像塔输出维度（BioCLIP 2.5 ViT-H/14 为 1024；推理时按资产 `dim` 动态校验）
pub(crate) const DIM: usize = 1024;
/// 保留的 top-k
const TOPK: usize = 5;
/// 文本类分块，控制中间分数矩阵大小
const CLASS_CHUNK: usize = 32768;

/// open_clip_config.json 的 preprocess_cfg（CLIP 归一化，不是 ImageNet）
const MEAN: [f32; 3] = [0.48145466, 0.4578275, 0.40821073];
const STD: [f32; 3] = [0.26862954, 0.26130258, 0.27577711];

/// 模型文件名与资产文件名
pub const MODEL_FILE: &str = "bioclip25h_visual_int8.onnx";
const EMB_NPY: &str = "txt_emb_bioclip-2.5.npy";
const EMB_JSON: &str = "txt_emb_bioclip-2.5.json";
const ZH_JSON: &str = "zh_names.json";
const VERSION_FILE: &str = "VERSION";
/// 省级分布（可选资产：缺省 = 地区过滤关闭）
const REGION_JSON: &str = "bird_regions.json";
/// 飞版（BIF）vs 停栖（Perched）文本原型向量（可选资产，缺省退化为纯几何+视觉飞版判定）
const BIF_PROTOTYPES_JSON: &str = "bif_prototypes.json";
/// 国家级软先验对非目标国家鸟种的余弦分数惩罚（温和降权，不硬杀迷鸟/动物园鸟）
pub const BIOCLIP_COUNTRY_SOFT_PENALTY: f32 = 0.04;

/// 名录子集资产（embedding 矩阵 + 标签 + 中文名）。
pub struct BioClipAssets {
    dim: usize,
    cols: usize,
    /// [dim, cols] 行优先；列已 L2 归一化
    emb: Vec<f32>,
    /// 每条 = (七级分类路径, 常用名)
    labels: Vec<(Vec<String>, String)>,
    /// 拉丁名（种/属/科）→ 中文名
    zh: HashMap<String, String>,
    version: Option<String>,
    /// 鸟种 → {省份: 出现记录数}（GBIF 中国坐标记录聚合；缺省 = 空，地区过滤关闭）
    bird_regions: HashMap<String, HashMap<String, u32>>,
    /// 鸟种 → 出现国家 ISO 两位代码集合（GBIF 全球聚合；缺省 = 空）
    bird_countries: HashMap<String, HashSet<String>>,
    /// 可选：飞版 vs 停栖文本原型向量（存在 `data/taxon/bif_prototypes.json` 时启用）
    bif_prototypes: Option<BifPrototypes>,
}

pub(crate) fn resolve_aux_asset(
    plugin_dir: &Path,
    builtin_data_dir: &Path,
    file_name: &str,
) -> Option<PathBuf> {
    let primary = plugin_dir.join(file_name);
    if primary.is_file() {
        return Some(primary);
    }
    let direct_fallback = builtin_data_dir.join(file_name);
    if direct_fallback.is_file() {
        return Some(direct_fallback);
    }
    let taxon_fallback = builtin_data_dir.join("taxon").join(file_name);
    if taxon_fallback.is_file() {
        return Some(taxon_fallback);
    }
    None
}

impl BioClipAssets {
    /// 从资产目录加载（兼容既有接口，主目录与回退目录均为 `taxon_dir`）。
    pub fn load(taxon_dir: &Path) -> Result<Self, RecognizeError> {
        Self::load_with_fallback(taxon_dir, taxon_dir)
    }

    /// 双目录资产解析：`txt_emb_bioclip-2.5.{npy,json}` 从 `plugin_dir` 加载；
    /// `zh_names.json` / `bird_regions.json` / `bird_countries.json` / `bif_prototypes.json` / `VERSION`
    /// 优先查 `plugin_dir`，缺省回退读取宿主 `builtin_data_dir`（或其 `taxon/` 子目录）。
    pub fn load_with_fallback(
        plugin_dir: &Path,
        builtin_data_dir: &Path,
    ) -> Result<Self, RecognizeError> {
        let npy = plugin_dir.join(EMB_NPY);
        let json = plugin_dir.join(EMB_JSON);
        Self::load_with_files_and_fallback(&npy, &json, plugin_dir, builtin_data_dir)
    }

    /// 指定 `.npy` 与 `.json` 路径的双目录资产加载（支持 `plugin.toml` 自定义文件名）。
    pub fn load_with_files_and_fallback(
        npy: &Path,
        json: &Path,
        plugin_dir: &Path,
        builtin_data_dir: &Path,
    ) -> Result<Self, RecognizeError> {
        if !npy.exists() || !json.exists() {
            return Err(RecognizeError::ModelLoad(format!(
                "BioCLIP 资产缺失: {} 或 {}（跑一次 bioclip_demo/data/build_taxon_pack.py 生成名录子集包）",
                npy.display(),
                json.display()
            )));
        }
        let (dim, cols, emb) = load_npy(npy)?;
        if dim != DIM {
            return Err(RecognizeError::ModelLoad(format!(
                "文本 embedding 维度应为 {DIM}，实际 {dim}（{}）",
                npy.display()
            )));
        }
        let labels: Vec<(Vec<String>, String)> = serde_json::from_slice(&std::fs::read(json)?)?;
        if labels.len() != cols {
            return Err(RecognizeError::ModelLoad(format!(
                "标签数与 npy 列数不一致: {} vs {cols}（{}）",
                labels.len(),
                json.display()
            )));
        }
        let zh = match resolve_aux_asset(plugin_dir, builtin_data_dir, ZH_JSON) {
            Some(path) => serde_json::from_slice(&std::fs::read(path)?)?,
            None => {
                tracing::warn!(
                    "没有 {}（plugin_dir={} / builtin={}），中文名会留空",
                    ZH_JSON,
                    plugin_dir.display(),
                    builtin_data_dir.display()
                );
                HashMap::new()
            }
        };
        let version = resolve_aux_asset(plugin_dir, builtin_data_dir, VERSION_FILE)
            .and_then(|p| parse_version(&p));
        // 省级分布是可选资产：自动应用 TaxonSynonymTable 同物异名双向展开，缺失或解析失败只关掉地区过滤
        let bird_regions = match resolve_aux_asset(plugin_dir, builtin_data_dir, REGION_JSON) {
            Some(path) => photo_recognize::region::load_bird_regions_from_file(&path),
            None => {
                tracing::info!(
                    "没有 {}，地区过滤关闭（识别候选为中国包全量）",
                    plugin_dir.join(REGION_JSON).display()
                );
                HashMap::new()
            }
        };
        let bird_countries = resolve_aux_asset(plugin_dir, builtin_data_dir, BIRD_COUNTRIES_JSON)
            .map(|p| load_bird_countries_from_file(&p))
            .unwrap_or_default();
        let bif_prototypes = resolve_aux_asset(plugin_dir, builtin_data_dir, BIF_PROTOTYPES_JSON)
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice::<BifPrototypes>(&bytes).ok())
            .filter(|p| p.in_flight.len() == dim && p.perched.len() == dim)
            .map(|p| BifPrototypes {
                in_flight: l2_normalize(&p.in_flight),
                perched: l2_normalize(&p.perched),
            });
        Ok(Self {
            dim,
            cols,
            emb,
            labels,
            zh,
            version,
            bird_regions,
            bird_countries,
            bif_prototypes,
        })
    }

    /// 若主标签包未带飞版原型，可补充尝试从视觉编码器插件目录加载 `bif_prototypes.json`。
    pub fn try_attach_bif_prototypes(&mut self, dir: &Path) {
        if self.bif_prototypes.is_some() {
            return;
        }
        let dim = self.dim;
        self.bif_prototypes = std::fs::read(dir.join(BIF_PROTOTYPES_JSON))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<BifPrototypes>(&bytes).ok())
            .filter(|p| p.in_flight.len() == dim && p.perched.len() == dim)
            .map(|p| BifPrototypes {
                in_flight: l2_normalize(&p.in_flight),
                perched: l2_normalize(&p.perched),
            });
    }

    /// 标签总数（枚举类数，诊断用）
    pub fn label_count(&self) -> usize {
        self.cols
    }
}

/// 地区过滤：轻量布尔掩码（长度 = `full_cols`，约 91KB），替代整矩阵子集拷贝（省 ~272MB）。
///
/// `rank()` 直接在原始 `assets.emb` 上做 `sgemm`，仅在 top-k 筛选内层跳过 `!allowed[col]`：
/// 零额外矩阵内存、原始列号天然不变、切换地区 <1ms 原地生效。
///
/// 允许规则（对每个标签列）：
/// - 空地区（全国）→ 无过滤（`None`）
/// - 非鸟标签（`path[2] != "Aves"`）→ 恒允许
/// - 鸟种在 `bird_regions` 里**没有任何中国记录** → 放行（数据盲区不当证据）
/// - 鸟种有数据且目标省记录数 ≥ 1 → 允许
/// - 其余（有数据但目标省无记录）→ 排除
#[derive(Debug, Clone, PartialEq)]
pub struct RegionFilter {
    /// 允许/本地列掩码（长度 = 原始矩阵列数，`true` = 允许或无惩罚）
    pub allowed: Vec<bool>,
    /// 允许/无惩罚列数
    active_cols: usize,
    /// `None` = 硬过滤（省级模式，直接跳过 `!allowed[col]`）；
    /// `Some(penalty)` = 软先验（非中国国家模式，对 `!allowed[col]` 扣减余弦分）
    pub soft_penalty: Option<f32>,
}

impl RegionFilter {
    pub fn active_cols(&self) -> usize {
        self.active_cols
    }

    pub fn is_soft(&self) -> bool {
        self.soft_penalty.is_some()
    }
}

/// 纯逻辑：地区 → 轻量列掩码（仅中国省级兼容入口，可单测）。
pub fn build_region_filter(
    region: &str,
    labels: &[(Vec<String>, String)],
    bird_regions: &HashMap<String, HashMap<String, u32>>,
) -> Option<RegionFilter> {
    build_region_filter_with_countries(region, labels, bird_regions, &HashMap::new())
}

/// 纯逻辑：地区（全球 / 国家 / 中国省级）→ 轻量列掩码。
///
/// - `GLOBAL` / `""` / `CN` → `None`（BioCLIP 无过滤，保持中国包与全球一致基线）
/// - 其他国家码（如 `JP`, `US`）→ 软先验掩码（非目标国家鸟种扣减 `BIOCLIP_COUNTRY_SOFT_PENALTY`，
///   非鸟标签与无国家数据的鸟种恒不扣减）
/// - 中国省级名（如 `浙江省`）→ 硬过滤掩码（仅保留该省有记录或无中国数据的盲区鸟种）
pub fn build_region_filter_with_countries(
    region: &str,
    labels: &[(Vec<String>, String)],
    bird_regions: &HashMap<String, HashMap<String, u32>>,
    bird_countries: &HashMap<String, HashSet<String>>,
) -> Option<RegionFilter> {
    match parse_region_spec(region) {
        RegionSelection::Global => None,
        RegionSelection::Country(code) if code == CHINA_COUNTRY_CODE => None,
        RegionSelection::Country(code) => {
            if bird_countries.is_empty() {
                return None;
            }
            let full_cols = labels.len();
            let mut allowed = Vec::with_capacity(full_cols);
            let mut active_cols = 0usize;
            for (path, _common) in labels {
                let is_bird = path.get(2).is_some_and(|c| c == "Aves");
                let keep = if !is_bird {
                    true
                } else {
                    let sci = species_of(path);
                    photo_recognize::region::is_species_in_country(
                        bird_countries,
                        &sci,
                        None,
                        &code,
                    )
                    .unwrap_or(true) // 数据盲区不施加惩罚
                };
                if keep {
                    active_cols += 1;
                }
                allowed.push(keep);
            }
            if active_cols == full_cols || active_cols == 0 {
                return None;
            }
            Some(RegionFilter {
                allowed,
                active_cols,
                soft_penalty: Some(BIOCLIP_COUNTRY_SOFT_PENALTY),
            })
        }
        RegionSelection::ChinaProvince(prov) => {
            if bird_regions.is_empty() {
                return None;
            }
            if !photo_recognize::region::CHINA_PROVINCES.contains(&prov.as_str())
                && !bird_regions.values().any(|m| m.contains_key(prov.as_str()))
            {
                return None;
            }
            let full_cols = labels.len();
            let mut allowed = Vec::with_capacity(full_cols);
            let mut active_cols = 0usize;
            let mut has_any_bird = false;
            let mut active_bird_cols = 0usize;
            for (path, _common) in labels {
                let is_bird = path.get(2).is_some_and(|c| c == "Aves");
                let keep = if !is_bird {
                    true
                } else {
                    has_any_bird = true;
                    let sci = species_of(path);
                    let ok = photo_recognize::region::is_species_allowed_in_province(
                        bird_regions,
                        &sci,
                        None,
                        &prov,
                    );
                    if ok {
                        active_bird_cols += 1;
                    }
                    ok
                };
                if keep {
                    active_cols += 1;
                }
                allowed.push(keep);
            }
            // 全允许 → 过滤无意义；全排除（或未知省份令鸟类候选全空）→ 宁可不过滤也不给空候选
            if (has_any_bird && active_bird_cols == 0)
                || active_cols == full_cols
                || active_cols == 0
            {
                return None;
            }
            Some(RegionFilter {
                allowed,
                active_cols,
                soft_penalty: None,
            })
        }
    }
}

/// 从 VERSION（build_taxon_pack.py 写出的 JSON）里抠一个短版本串。
/// 读不到就返回 None —— 只影响诊断，不影响识别。
fn parse_version(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let match_rule = v.get("match")?.as_str()?;
    let labels = v.get("labels")?.as_u64()?;
    Some(format!("{match_rule}:{labels}"))
}

/// BioCLIP 后端：图像塔推理 + 余弦检索 + 名录补充。
pub struct BioClipClassifier {
    session: Session,
    backend: photo_recognize::Backend,
    fallback_model_path: Option<std::path::PathBuf>,
    assets: BioClipAssets,
    plugin_id: String,
    embed_space: String,
    can_verify_coarse: bool,
    /// 当前配置的地区名（已 trim；空串 = 全国），用于 `set_region` 幂等短路
    region_name: String,
    /// 地区过滤轻量掩码（None = 全国/无过滤），支持 <1ms 原地热切换
    region: Option<RegionFilter>,
    /// 模型是否支持动态 batch（静态 batch=1 模型首次批量探测失败后自动置 false，避免重复分配与刷 warn）
    supports_dynamic_batch: bool,
    /// 最近一次 `classify_batch` 计算得到的各主体框飞版余弦差值缓存（零额外推理开销）
    last_bif_margins: Vec<(BBox, f32)>,
    /// 最近一次 `classify_batch` 计算得到的各主体框 L2 归一化视觉特征向量缓存（零额外推理开销）
    last_embeddings: Vec<(BBox, Vec<f32>)>,
}

impl BioClipClassifier {
    pub fn new(session: Session, assets: BioClipAssets) -> Self {
        Self::from_assets_and_session(session, assets, "", "pitta.classifier.bioclip25")
    }

    /// 带地区过滤的装配。`region_name` 为空串 = 全国（不过滤）。
    pub fn with_region(session: Session, assets: BioClipAssets, region_name: &str) -> Self {
        Self::from_assets_and_session(session, assets, region_name, "pitta.classifier.bioclip25")
    }

    /// 从已加载的 ONNX Session、双目录资产、地区编码与插件 ID 装配 BioCLIP 分类器。
    pub fn from_assets_and_session(
        session: Session,
        assets: BioClipAssets,
        region_name: &str,
        plugin_id: impl Into<String>,
    ) -> Self {
        let mut this = Self {
            session,
            backend: photo_recognize::Backend::Cpu,
            fallback_model_path: None,
            assets,
            plugin_id: plugin_id.into(),
            embed_space: "bioclip-2.5-vit-h-14".to_string(),
            can_verify_coarse: true,
            region_name: String::new(),
            region: None,
            supports_dynamic_batch: true,
            last_bif_margins: Vec::new(),
            last_embeddings: Vec::new(),
        };
        if !region_name.trim().is_empty() {
            this.set_region(region_name);
        }
        this
    }

    pub fn with_fallback_model_path(
        mut self,
        model_path: impl Into<std::path::PathBuf>,
        backend: photo_recognize::Backend,
    ) -> Self {
        self.fallback_model_path = Some(model_path.into());
        self.backend = backend;
        self
    }

    pub fn with_embed_metadata(
        mut self,
        embed_space: impl Into<String>,
        can_verify_coarse: bool,
    ) -> Self {
        self.embed_space = embed_space.into();
        self.can_verify_coarse = can_verify_coarse;
        self
    }

    /// 原地热切换地区过滤（空串切回全国 = `None`），无需重载 ONNX Session 或 npy。
    ///
    /// 返回切换后地区过滤是否处于激活状态（与 [`Self::region_filter_active`] 一致）。
    /// 重复传入相同地区名时直接短路返回，零分配零日志噪音。
    pub fn set_region(&mut self, region: &str) -> bool {
        let canonical = parse_region_spec(region).canonical_spec();
        if self.region_name == canonical {
            return self.region.is_some();
        }
        self.region = build_region_filter_with_countries(
            &canonical,
            &self.assets.labels,
            &self.assets.bird_regions,
            &self.assets.bird_countries,
        );
        self.region_name = canonical.clone();
        match &self.region {
            Some(f) if f.is_soft() => tracing::info!(
                "地区软先验生效：{}，本地/盲区 {}/{} 列（非当地 -{:.2}）",
                canonical,
                f.active_cols(),
                self.assets.cols,
                f.soft_penalty.unwrap_or(0.0)
            ),
            Some(f) => tracing::info!(
                "地区过滤生效：{}，允许 {}/{} 列",
                canonical,
                f.active_cols(),
                self.assets.cols
            ),
            None if !canonical.is_empty() && canonical != crate::region::GLOBAL_COUNTRY_CODE => {
                tracing::info!(
                    "地区 {} 无过滤数据（缺分布数据或全为数据盲区），识别候选保持全量",
                    canonical
                )
            }
            None => tracing::info!(
                "地区过滤已关闭（{}）",
                if canonical.is_empty() {
                    "全国"
                } else {
                    &canonical
                }
            ),
        }
        self.region.is_some()
    }

    /// 当前是否启用了地区过滤（诊断/冒烟用）
    pub fn region_filter_active(&self) -> bool {
        self.region.is_some()
    }
}

impl Classifier for BioClipClassifier {
    fn classify(
        &mut self,
        catalog: &CatalogDb,
        img: &DynamicImage,
        bbox: BBox,
    ) -> Result<Classified, RecognizeError> {
        let mut results = self.classify_batch(catalog, img, &[bbox]);
        results
            .pop()
            .unwrap_or(Err(RecognizeError::ClassificationOutputEmpty))
    }

    fn classify_batch(
        &mut self,
        catalog: &CatalogDb,
        img: &DynamicImage,
        bboxes: &[BBox],
    ) -> Vec<Result<Classified, RecognizeError>> {
        if bboxes.is_empty() {
            return Vec::new();
        }
        self.last_bif_margins.clear();
        self.last_embeddings.clear();
        let embedded = self.embed_batch(img, bboxes);
        let dim = self.assets.dim;
        let mut ok_indices = Vec::with_capacity(bboxes.len());
        let mut feats_all = Vec::with_capacity(bboxes.len() * dim);
        let mut out: Vec<Option<Result<Classified, RecognizeError>>> =
            (0..bboxes.len()).map(|_| None).collect();

        for (i, res) in embedded.into_iter().enumerate() {
            match res {
                Ok(feat) => {
                    if let Some(proto) = self.assets.bif_prototypes.as_ref()
                        && let Some(margin) = proto.score_margin(&feat)
                    {
                        self.last_bif_margins.push((bboxes[i], margin));
                    }
                    self.last_embeddings.push((bboxes[i], feat.clone()));
                    ok_indices.push(i);
                    feats_all.extend_from_slice(&feat);
                }
                Err(e) => {
                    out[i] = Some(Err(e));
                }
            }
        }

        if !ok_indices.is_empty() {
            let ranked = rank(
                &feats_all,
                &self.assets.emb,
                self.assets.dim,
                self.assets.cols,
                TOPK,
                self.region.as_ref(),
            );
            for (slot, scores) in ok_indices.into_iter().zip(ranked.into_iter()) {
                out[slot] = Some(self.scores_to_classified(catalog, &scores));
            }
        }

        out.into_iter()
            .map(|item| item.unwrap_or(Err(RecognizeError::ClassificationOutputEmpty)))
            .collect()
    }

    fn backend(&self) -> &'static str {
        "bioclip"
    }

    fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    fn capabilities(&self) -> ClassifierCapabilities {
        ClassifierCapabilities {
            plugin_id: self.plugin_id.clone(),
            backend_id: "bioclip".to_string(),
            kind: ClassifierKind::GeneralOpenSet {
                embed_space: self.embed_space.clone(),
            },
            can_verify_coarse: self.can_verify_coarse,
            guard: StandaloneGuardConfig {
                min_det_score: 0.25,
                min_confidence: 0.0,
                allow_whole_image_fallback: true,
            },
        }
    }

    fn asset_version(&self) -> Option<String> {
        self.assets.version.clone()
    }

    fn region_filter_active(&self) -> bool {
        self.region.is_some()
    }

    fn set_region(&mut self, region: &str) -> bool {
        BioClipClassifier::set_region(self, region)
    }

    fn last_bif_margin_for(&self, bbox: BBox) -> Option<f32> {
        self.last_bif_margins.iter().find_map(|&(b, margin)| {
            let close = (b.x1 - bbox.x1).abs() < 1e-4
                && (b.y1 - bbox.y1).abs() < 1e-4
                && (b.x2 - bbox.x2).abs() < 1e-4
                && (b.y2 - bbox.y2).abs() < 1e-4;
            close.then_some(margin)
        })
    }

    fn last_embedding_for(&self, bbox: BBox) -> Option<Vec<f32>> {
        self.last_embeddings.iter().find_map(|(b, feat)| {
            let close = (b.x1 - bbox.x1).abs() < 1e-4
                && (b.y1 - bbox.y1).abs() < 1e-4
                && (b.x2 - bbox.x2).abs() < 1e-4
                && (b.y2 - bbox.y2).abs() < 1e-4;
            close.then(|| feat.clone())
        })
    }

    fn embed_region(
        &mut self,
        img: &DynamicImage,
        bbox: BBox,
    ) -> Result<Option<Vec<f32>>, RecognizeError> {
        let feat = self.embed(img, bbox)?;
        Ok(Some(feat))
    }

    fn score_bif_margin_of(&self, embedding: &[f32]) -> Option<f32> {
        self.assets
            .bif_prototypes
            .as_ref()
            .and_then(|proto| proto.score_margin(embedding))
    }
}

impl BioClipClassifier {
    /// 批量裁切 → squash 224 → CLIP 归一化 → 图像塔 → 逐行 L2 归一化。
    ///
    /// 实测 `bioclip2_model_int8.onnx` 支持动态 batch `[N, 3, 224, 224]`（B=3 预热后 450ms
    /// vs 3×B=1 472ms，单框与批量特征余弦相似度 ≥0.996），优先单次批量 `session.run`；
    /// 若批量推理发生异常，安全回退到逐框 `embed()`，确保单框异常不拖垮同一张图里的其余主体。
    fn embed_batch(
        &mut self,
        img: &DynamicImage,
        bboxes: &[BBox],
    ) -> Vec<Result<Vec<f32>, RecognizeError>> {
        let n = bboxes.len();
        if n == 0 {
            return Vec::new();
        }
        if n == 1 || !self.supports_dynamic_batch {
            return bboxes.iter().map(|&bbox| self.embed(img, bbox)).collect();
        }

        let single_len = 3 * SZ * SZ;
        let mut batch_data = Vec::with_capacity(n * single_len);
        for &bbox in bboxes {
            preprocess_into(img, bbox, &mut batch_data);
        }

        match self.run_embed_batch(n, batch_data) {
            Ok(rows) => rows.into_iter().map(Ok).collect(),
            Err(e) => {
                tracing::info!(
                    "[识别] BioCLIP 模型不支持动态 batch (batch={n})，后续切为逐框推理: {e}"
                );
                self.supports_dynamic_batch = false;
                bboxes.iter().map(|&bbox| self.embed(img, bbox)).collect()
            }
        }
    }

    fn run_embed_batch(
        &mut self,
        batch_size: usize,
        batch_data: Vec<f32>,
    ) -> Result<Vec<Vec<f32>>, RecognizeError> {
        let dim = self.assets.dim;
        let expected = batch_size * dim;
        let input = Tensor::from_array((
            [batch_size, 3, SZ, SZ],
            batch_data.clone().into_boxed_slice(),
        ))
        .map_err(ort_error)?;
        let first_attempt: Result<Option<Vec<f32>>, ort::Error> = {
            let outputs = self.session.run(ort::inputs![input]);
            match outputs {
                Ok(out) => {
                    if out.len() == 0 {
                        Ok(None)
                    } else {
                        out[0]
                            .try_extract_tensor::<f32>()
                            .map(|(_, f)| Some(f.to_vec()))
                    }
                }
                Err(e) => Err(e),
            }
        };
        let flat_vec = match first_attempt {
            Ok(Some(v)) => v,
            Ok(None) => return Err(RecognizeError::ClassificationOutputEmpty),
            Err(e) => {
                let path_clone = self.fallback_model_path.clone();
                if crate::model::try_fallback_session_to_cpu(
                    &mut self.session,
                    &mut self.backend,
                    path_clone.as_deref(),
                    &e,
                ) {
                    let retry_input = Tensor::from_array((
                        [batch_size, 3, SZ, SZ],
                        batch_data.into_boxed_slice(),
                    ))
                    .map_err(ort_error)?;
                    let outputs = self
                        .session
                        .run(ort::inputs![retry_input])
                        .map_err(ort_error)?;
                    if outputs.len() == 0 {
                        return Err(RecognizeError::ClassificationOutputEmpty);
                    }
                    let (_shape, flat) =
                        outputs[0].try_extract_tensor::<f32>().map_err(ort_error)?;
                    flat.to_vec()
                } else {
                    return Err(ort_error(e));
                }
            }
        };
        if flat_vec.len() != expected {
            return Err(RecognizeError::ModelLoad(format!(
                "图像塔批量输出长度应为 {expected} ({batch_size}×{dim})，实际 {}",
                flat_vec.len()
            )));
        }
        Ok(flat_vec.chunks_exact(dim).map(l2_normalize).collect())
    }

    /// 裁切 → squash 224 → CLIP 归一化 → 图像塔 → L2 归一化（单框路径）
    fn embed(&mut self, img: &DynamicImage, bbox: BBox) -> Result<Vec<f32>, RecognizeError> {
        let mut data = Vec::with_capacity(3 * SZ * SZ);
        preprocess_into(img, bbox, &mut data);
        let dim = self.assets.dim;
        let input = Tensor::from_array(([1usize, 3, SZ, SZ], data.clone().into_boxed_slice()))
            .map_err(ort_error)?;
        let first_attempt: Result<Option<Vec<f32>>, ort::Error> = {
            let outputs = self.session.run(ort::inputs![input]);
            match outputs {
                Ok(out) => {
                    if out.len() == 0 {
                        Ok(None)
                    } else {
                        out[0]
                            .try_extract_tensor::<f32>()
                            .map(|(_, f)| Some(f.to_vec()))
                    }
                }
                Err(e) => Err(e),
            }
        };
        let flat_vec = match first_attempt {
            Ok(Some(v)) => v,
            Ok(None) => return Err(RecognizeError::ClassificationOutputEmpty),
            Err(e) => {
                let path_clone = self.fallback_model_path.clone();
                if crate::model::try_fallback_session_to_cpu(
                    &mut self.session,
                    &mut self.backend,
                    path_clone.as_deref(),
                    &e,
                ) {
                    let retry_input =
                        Tensor::from_array(([1usize, 3, SZ, SZ], data.into_boxed_slice()))
                            .map_err(ort_error)?;
                    let outputs = self
                        .session
                        .run(ort::inputs![retry_input])
                        .map_err(ort_error)?;
                    if outputs.len() == 0 {
                        return Err(RecognizeError::ClassificationOutputEmpty);
                    }
                    let (_shape, flat) =
                        outputs[0].try_extract_tensor::<f32>().map_err(ort_error)?;
                    flat.to_vec()
                } else {
                    return Err(ort_error(e));
                }
            }
        };
        if flat_vec.len() != dim {
            return Err(RecognizeError::ModelLoad(format!(
                "图像塔输出维度应为 {dim}，实际 {}",
                flat_vec.len()
            )));
        }
        Ok(l2_normalize(&flat_vec))
    }

    fn scores_to_classified(
        &self,
        catalog: &CatalogDb,
        scores: &[(f32, u32)],
    ) -> Result<Classified, RecognizeError> {
        let (top_score, top_idx) = *scores
            .last()
            .ok_or(RecognizeError::ClassificationOutputEmpty)?;
        let taxon = self.build_taxon(catalog, top_idx as usize);
        let candidates = scores
            .iter()
            .rev()
            .skip(1)
            .map(|&(score, idx)| TaxonCandidate {
                class_index: idx,
                // 与 Top-1 同一标度：余弦 × 100（不是 softmax 概率，见 ADR 0008 未决项）
                confidence: score * 100.0,
                taxon: self.build_taxon(catalog, idx as usize),
            })
            .collect();
        Ok(Classified {
            taxon,
            class_index: Some(top_idx),
            confidence: Some(top_score * 100.0),
            candidates,
            // 标签本身就是物种结论 → 只要检索出了结果就算有结论
            failure: RecognitionFailureStage::None,
            backend_plugin_id: Some(self.plugin_id.clone()),
        })
    }

    /// 标签下标 → TaxonMatch：中文名优先用 zh_names（覆盖全部标签），名录只补主键与缺的中文名。
    fn build_taxon(&self, catalog: &CatalogDb, idx: usize) -> Option<TaxonMatch> {
        let (path, _common) = self.assets.labels.get(idx)?;
        let sci = species_of(path);
        let (cn, level) = zh_of(&self.assets.zh, path, &sci);
        let mut taxon = TaxonMatch {
            taxon_id: None,
            cn_name: cn,
            latin_name: sci,
            cn_level: level,
            ranks: path.clone(),
        };
        if let Some(from_catalog) = catalog.resolve_latin(&taxon.latin_name) {
            taxon.taxon_id = from_catalog.taxon_id;
            if taxon.cn_name.is_empty() {
                taxon.cn_name = from_catalog.cn_name;
                taxon.cn_level = CnLevel::Species;
            }
        }
        Some(taxon)
    }
}

pub(crate) fn l2_normalize(vec: &[f32]) -> Vec<f32> {
    let norm = vec
        .iter()
        .map(|x| x * x)
        .sum::<f32>()
        .sqrt()
        .max(f32::MIN_POSITIVE);
    vec.iter().map(|x| x / norm).collect()
}

/// 七级路径 → 学名。TreeOfLife 的 `species` 字段不一定是种加词（11317 条是
/// 「属名+种加词」或「种加词+命名人」），种加词一律小写，所以首词大写即属名。
/// 与 bioclip_demo/src/main.rs::species_of 及 build_taxon_pack.py 同一套规则。
pub(crate) fn species_of(path: &[String]) -> String {
    let genus = path.get(5).map_or("", String::as_str);
    let toks: Vec<&str> = path
        .get(6)
        .map_or("", String::as_str)
        .split_whitespace()
        .collect();
    if toks.len() >= 2 && toks[0].starts_with(char::is_uppercase) {
        format!("{} {}", toks[0], toks[1])
    } else if let Some(first) = toks.first() {
        format!("{genus} {first}").trim().to_string()
    } else {
        genus.to_string()
    }
}

/// 中文名三级回落：种 → 属 → 科 → 无。空串不算命中。
pub(crate) fn zh_of(zh: &HashMap<String, String>, path: &[String], sci: &str) -> (String, CnLevel) {
    let genus = path.get(5).map_or("", String::as_str);
    let family = path.get(4).map_or("", String::as_str);
    for (key, level) in [
        (sci, CnLevel::Species),
        (genus, CnLevel::Genus),
        (family, CnLevel::Family),
    ] {
        if let Some(v) = zh.get(key) {
            if !v.is_empty() {
                return (v.clone(), level);
            }
        }
    }
    (String::new(), CnLevel::Missing)
}

/// RGB 图 → 外扩 15% 上下文裁片 → 追加 `[3, 224, 224]` f32 到 `out`（squash + Lanczos3 + CLIP 归一化）。
pub(crate) fn preprocess_into(img: &DynamicImage, bbox: BBox, out: &mut Vec<f32>) {
    let (orig_w, orig_h) = img.dimensions();
    let expanded = expand_bbox_with_context(bbox, DEFAULT_CONTEXT_PAD_RATIO);
    let x1 = expanded.x1;
    let y1 = expanded.y1;
    let x2 = expanded.x2;
    let y2 = expanded.y2;
    let cx1 = ((x1 * orig_w as f32).floor() as u32).min(orig_w.saturating_sub(1));
    let cy1 = ((y1 * orig_h as f32).floor() as u32).min(orig_h.saturating_sub(1));
    let cx2 = ((x2 * orig_w as f32).ceil() as u32)
        .max(cx1 + 1)
        .min(orig_w.max(1));
    let cy2 = ((y2 * orig_h as f32).ceil() as u32)
        .max(cy1 + 1)
        .min(orig_h.max(1));
    let crop_w = (cx2 - cx1).clamp(1, orig_w.max(1));
    let crop_h = (cy2 - cy1).clamp(1, orig_h.max(1));
    let cropped: RgbImage = img.crop_imm(cx1, cy1, crop_w, crop_h).to_rgb8();
    let resized = image::imageops::resize(&cropped, SZ as u32, SZ as u32, FilterType::Lanczos3);

    let plane = SZ * SZ;
    let base = out.len();
    out.resize(base + 3 * plane, 0.0);
    for (i, px) in resized.pixels().enumerate() {
        for c in 0..3 {
            out[base + c * plane + i] = (px[c] as f32 / 255.0 - MEAN[c]) / STD[c];
        }
    }
}

/// 逐块 sgemm：feats [n, DIM] × emb [DIM, cols] → 每行 top-k 余弦，按分数升序（末尾最好）。
///
/// `allowed` 为可选地区过滤掩码（长度 = `cols`）：`Some` 时在 top-k 筛选内层直接跳过
/// `!mask[col]`，零矩阵拷贝、原始列号天然不变。
/// 检索是**内存带宽**瓶颈不是算力瓶颈（实测全量 851968 类 16ms/图，名录子集约 2ms/图）。
fn rank(
    feats: &[f32],
    emb: &[f32],
    dim: usize,
    cols: usize,
    topk: usize,
    region: Option<&RegionFilter>,
) -> Vec<Vec<(f32, u32)>> {
    assert_eq!(feats.len() % dim, 0, "特征数不是 DIM 的整数倍");
    if let Some(filter) = region {
        assert_eq!(filter.allowed.len(), cols, "地区过滤掩码长度与列数不一致");
    }
    let n = feats.len() / dim;
    let mut best: Vec<Vec<(f32, u32)>> = vec![Vec::with_capacity(topk + 1); n];
    let mut scores = vec![0f32; n * CLASS_CHUNK.min(cols)];
    for start in (0..cols).step_by(CLASS_CHUNK) {
        let cn = CLASS_CHUNK.min(cols - start);
        // SAFETY: feats 是 [n,dim] 行优先；emb 是 [dim,cols] 行优先，从第 start 列起，
        // 行跨 cols；scores 是 [n,cn] 行优先。dim/cols/cn 都由调用方与本函数保证一致。
        unsafe {
            matrixmultiply::sgemm(
                n,
                dim,
                cn,
                1.0,
                feats.as_ptr(),
                dim as isize,
                1,
                emb.as_ptr().add(start),
                cols as isize,
                1,
                0.0,
                scores.as_mut_ptr(),
                cn as isize,
                1,
            );
        }
        for (i, row) in best.iter_mut().enumerate() {
            let row_scores = &scores[i * cn..(i + 1) * cn];
            if let Some(filter) = region {
                let chunk_mask = &filter.allowed[start..start + cn];
                if let Some(penalty) = filter.soft_penalty {
                    for (j, (&raw_s, &ok)) in row_scores.iter().zip(chunk_mask.iter()).enumerate() {
                        let s = if ok { raw_s } else { raw_s - penalty };
                        if row.len() == topk && s <= row[0].0 {
                            continue;
                        }
                        let pos = row.partition_point(|&(v, _)| v < s);
                        row.insert(pos, (s, (start + j) as u32));
                        if row.len() > topk {
                            row.remove(0);
                        }
                    }
                } else {
                    for (j, (&s, &ok)) in row_scores.iter().zip(chunk_mask.iter()).enumerate() {
                        if !ok || (row.len() == topk && s <= row[0].0) {
                            continue;
                        }
                        let pos = row.partition_point(|&(v, _)| v < s);
                        row.insert(pos, (s, (start + j) as u32));
                        if row.len() > topk {
                            row.remove(0);
                        }
                    }
                }
            } else {
                for (j, &s) in row_scores.iter().enumerate() {
                    if row.len() == topk && s <= row[0].0 {
                        continue;
                    }
                    let pos = row.partition_point(|&(v, _)| v < s);
                    row.insert(pos, (s, (start + j) as u32));
                    if row.len() > topk {
                        row.remove(0);
                    }
                }
            }
        }
    }
    best
}

/// 读 npy：只支持 v1/v2、`<f4`、C 序、2 维。返回 (行, 列, 行优先数据)。
fn load_npy(path: &Path) -> Result<(usize, usize, Vec<f32>), RecognizeError> {
    let bad = |m: String| RecognizeError::ModelLoad(format!("{}: {m}", path.display()));
    let mut f = std::fs::File::open(path)?;
    let mut pre = [0u8; 12];
    f.read_exact(&mut pre)
        .map_err(|e| bad(format!("npy 文件太短: {e}")))?;
    if &pre[..6] != b"\x93NUMPY" {
        return Err(bad("不是 npy 文件".into()));
    }
    let (hlen, dict_off) = match pre[6] {
        1 => (u16::from_le_bytes([pre[8], pre[9]]) as usize, 10usize),
        2 => (
            u32::from_le_bytes(pre[8..12].try_into().unwrap()) as usize,
            12usize,
        ),
        v => return Err(bad(format!("不支持的 npy 版本 {v}"))),
    };
    let mut dict = pre[dict_off..12].to_vec();
    dict.resize(hlen, 0);
    f.read_exact(&mut dict[12 - dict_off..])
        .map_err(|e| bad(format!("npy header 不完整: {e}")))?;
    let header = String::from_utf8_lossy(&dict).into_owned();
    if !header.contains("<f4") {
        return Err(bad(format!("只支持 little-endian float32: {header}")));
    }
    if !header.contains("False") {
        return Err(bad(format!("只支持 C 序: {header}")));
    }
    let dims: Vec<usize> = header
        .split("'shape': (")
        .nth(1)
        .ok_or_else(|| bad("header 里没有 shape".into()))?
        .split(')')
        .next()
        .unwrap_or("")
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    if dims.len() != 2 {
        return Err(bad(format!("只支持 2 维 npy: {header}")));
    }
    let (rows, cols) = (dims[0], dims[1]);
    let n = rows
        .checked_mul(cols)
        .ok_or_else(|| bad("shape 溢出".into()))?;
    let mut data = vec![0f32; n];
    // SAFETY: f32 对齐 4；'<f4' 在小端平台与本机 f32 布局相同（x86_64/aarch64），
    // 缓冲区 n*4 字节由 vec![0f32; n] 保证。
    unsafe {
        let bytes = std::slice::from_raw_parts_mut(data.as_mut_ptr().cast::<u8>(), n * 4);
        f.read_exact(bytes)
            .map_err(|e| bad(format!("npy 数据段不完整: {e}")))?;
    }
    Ok((rows, cols, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn test_species_of_handles_messy_species_field() {
        assert_eq!(
            species_of(&p(&[
                "Animalia",
                "Chordata",
                "Aves",
                "Passeriformes",
                "Muscicapidae",
                "Tarsiger",
                "cyanurus"
            ])),
            "Tarsiger cyanurus"
        );
        // 种加词后跟命名人
        assert_eq!(
            species_of(&p(&[
                "Archaeplastida",
                "Tracheophyta",
                "",
                "Rosales",
                "Rosaceae",
                "Prunus",
                "triloba Lindl."
            ])),
            "Prunus triloba"
        );
        // species 自带属名且与 genus 列冲突 → 用 species 里的
        assert_eq!(
            species_of(&p(&[
                "Animalia",
                "",
                "",
                "",
                "",
                "Charis",
                "Sarota acanthoides"
            ])),
            "Sarota acanthoides"
        );
        // 亚种三名法只取到种
        assert_eq!(
            species_of(&p(&["Animalia", "", "", "", "", "Turdus", "merula merula"])),
            "Turdus merula"
        );
    }

    #[test]
    fn test_zh_of_three_level_fallback() {
        let path = p(&[
            "Animalia",
            "Chordata",
            "Aves",
            "Passeriformes",
            "Muscicapidae",
            "Tarsiger",
            "cyanurus",
        ]);
        let mut zh = HashMap::new();
        zh.insert("Muscicapidae".to_string(), "鸫科".to_string());
        assert_eq!(
            zh_of(&zh, &path, "Tarsiger cyanurus"),
            ("鸫科".to_string(), CnLevel::Family)
        );
        zh.insert("Tarsiger".to_string(), "林鸲属".to_string());
        assert_eq!(
            zh_of(&zh, &path, "Tarsiger cyanurus"),
            ("林鸲属".to_string(), CnLevel::Genus)
        );
        zh.insert("Tarsiger cyanurus".to_string(), "红胁蓝尾鸲".to_string());
        assert_eq!(
            zh_of(&zh, &path, "Tarsiger cyanurus"),
            ("红胁蓝尾鸲".to_string(), CnLevel::Species)
        );
        // 空串不算命中，继续回落
        zh.insert("Tarsiger cyanurus".to_string(), String::new());
        assert_eq!(
            zh_of(&zh, &path, "Tarsiger cyanurus"),
            ("林鸲属".to_string(), CnLevel::Genus)
        );
        // 三级都没有 → Missing，展示时会退到学名
        let empty = HashMap::new();
        assert_eq!(
            zh_of(&empty, &path, "Tarsiger cyanurus"),
            (String::new(), CnLevel::Missing)
        );
    }

    #[test]
    fn test_rank_picks_argmax_and_orders_ascending() {
        // 2 张图 × 4 类：图 0 命中列 2，图 1 命中列 3
        let dim = DIM;
        let mut feats = vec![0f32; 2 * dim];
        feats[0] = 1.0;
        feats[dim + 1] = 1.0;
        let mut emb = vec![0f32; dim * 4];
        emb[2] = 1.0;
        emb[7] = 1.0;

        let best = rank(&feats, &emb, dim, 4, TOPK, None);
        assert_eq!(best[0].len(), 4);
        assert_eq!(*best[0].last().unwrap(), (1.0, 2));
        assert_eq!(*best[1].last().unwrap(), (1.0, 3));
        assert!(best[0].windows(2).all(|w| w[0].0 <= w[1].0), "top-k 应升序");
    }

    #[test]
    fn test_rank_respects_allowed_mask_and_preserves_original_col_indices() {
        // 4 类：列 2 分数最高 (1.0)，列 1 次高 (0.8)，列 3 第三 (0.5)，列 0 最低 (0.1)
        let dim = DIM;
        let mut feats = vec![0f32; dim];
        feats[0] = 1.0;
        let mut emb = vec![0f32; dim * 4];
        emb[0] = 0.1;
        emb[1] = 0.8;
        emb[2] = 1.0;
        emb[3] = 0.5;

        // 屏蔽列 2（模拟外省鸟种被地区掩码排除）→ top-1 应落到原始列 1，且返回原始列号
        let filter = RegionFilter {
            allowed: vec![true, true, false, true],
            active_cols: 3,
            soft_penalty: None,
        };
        let best = rank(&feats, &emb, dim, 4, TOPK, Some(&filter));
        assert_eq!(best[0].len(), 3);
        assert_eq!(*best[0].last().unwrap(), (0.8, 1));
        assert_eq!(best[0][1], (0.5, 3));
        assert_eq!(best[0][0], (0.1, 0));

        // 软先验降权：列 2 原始 1.0 扣减 0.25 -> 0.75，应排在列 1 (0.8) 之后但仍保留在候选中
        let soft = RegionFilter {
            allowed: vec![true, true, false, true],
            active_cols: 3,
            soft_penalty: Some(0.25),
        };
        let best_soft = rank(&feats, &emb, dim, 4, TOPK, Some(&soft));
        assert_eq!(best_soft[0].len(), 4);
        assert_eq!(*best_soft[0].last().unwrap(), (0.8, 1));
        assert_eq!(best_soft[0][2].1, 2);
        assert!((best_soft[0][2].0 - 0.75).abs() < 1e-5);
    }

    #[test]
    fn test_rank_keeps_only_topk() {
        let dim = DIM;
        let mut feats = vec![0f32; dim];
        feats[0] = 1.0;
        let cols = TOPK * 3;
        let mut emb = vec![0f32; dim * cols];
        for c in 0..cols {
            emb[c] = 1.0;
        }
        let best = rank(&feats, &emb, dim, cols, TOPK, None);
        assert_eq!(best[0].len(), TOPK);
    }

    #[test]
    fn test_load_npy_reads_v1_float32() {
        // 手写一个最小的 npy v1（shape (2,3)，'<f4'，C 序），验证解析器
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("t.npy");
        let mut header = b"{'descr': '<f4', 'fortran_order': False, 'shape': (2, 3), }".to_vec();
        while (10 + header.len()) % 64 != 0 {
            header.push(b' ');
        }
        header.push(b'\n');
        let mut bytes = b"\x93NUMPY".to_vec();
        bytes.push(1);
        bytes.push(0);
        bytes.extend_from_slice(&(header.len() as u16).to_le_bytes());
        bytes.extend_from_slice(&header);
        for v in [1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        std::fs::write(&path, &bytes).unwrap();

        let (rows, cols, data) = load_npy(&path).unwrap();
        assert_eq!((rows, cols), (2, 3));
        assert_eq!(data, vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    }

    #[test]
    fn test_load_npy_rejects_non_npy() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("bad.npy");
        std::fs::write(&path, b"not an npy at all").unwrap();
        assert!(load_npy(&path).is_err());
    }

    #[test]
    fn test_build_region_filter_semantics() {
        let mk = |path: Vec<String>| (path, String::new());
        // 0: 鸟A 有数据且在本省 → 允许；1: 鸟B 有数据但不在本省 → 排除；
        // 2: 鸟C 无数据（盲区）→ 允许；3: 非鸟（植物）→ 恒允许
        let labels = vec![
            mk(p(&[
                "Animalia", "Chordata", "Aves", "Order", "Family", "GenusA", "spA",
            ])),
            mk(p(&[
                "Animalia", "Chordata", "Aves", "Order", "Family", "GenusB", "spB",
            ])),
            mk(p(&[
                "Animalia", "Chordata", "Aves", "Order", "Family", "GenusC", "spC",
            ])),
            mk(p(&[
                "Plantae",
                "Tracheophyta",
                "Magnoliopsida",
                "Order",
                "Family",
                "GenusD",
                "spD",
            ])),
        ];
        let mut regions: HashMap<String, HashMap<String, u32>> = HashMap::new();
        regions.insert(
            "GenusA spA".into(),
            HashMap::from([("浙江省".to_string(), 3u32)]),
        );
        regions.insert(
            "GenusB spB".into(),
            HashMap::from([("云南省".to_string(), 2u32)]),
        );

        // 浙江省：允许 0（A 在本省）/ 2（C 无数据）/ 3（非鸟），排除 1（B 不在本省）
        let f = build_region_filter("浙江省", &labels, &regions).unwrap();
        assert_eq!(f.allowed, vec![true, false, true, true]);
        assert_eq!(f.active_cols(), 3);

        // 空地区（全国）→ 无过滤
        assert!(build_region_filter("", &labels, &regions).is_none());
        assert!(build_region_filter("   ", &labels, &regions).is_none());

        // 地区数据全空（盲区）→ 全部允许 → None（回落无过滤，不给空候选）
        assert!(build_region_filter("浙江省", &labels, &HashMap::new()).is_none());

        // 有数据但目标省一个都不中，且还有非鸟列 → 仍产生过滤（只留非鸟与盲区）
        let f2 = build_region_filter("西藏自治区", &labels, &regions).unwrap();
        assert_eq!(f2.allowed, vec![false, false, true, true]);
        assert_eq!(f2.active_cols(), 2);
    }

    #[test]
    fn test_build_region_filter_species_of_alignment() {
        // 学名口径必须与 species_of 一致：鸟种键是「属名 种加词」
        let path = p(&[
            "Animalia",
            "Chordata",
            "Aves",
            "Passeriformes",
            "Corvidae",
            "Pica",
            "pica",
        ]);
        let labels = vec![(path, String::new())];
        let mut regions = HashMap::new();
        regions.insert(
            "Pica pica".to_string(),
            HashMap::from([("浙江省".to_string(), 1u32)]),
        );
        // 非鸟列不存在，只此一列是鸟且在本省 → 全部允许 → None
        assert!(build_region_filter("浙江省", &labels, &regions).is_none());
        // 同名键在别省 → 排除唯一一列 → 全排除 → None（保守回退）
        let mut regions2 = HashMap::new();
        regions2.insert(
            "Pica pica".to_string(),
            HashMap::from([("云南省".to_string(), 5u32)]),
        );
        assert!(build_region_filter("浙江省", &labels, &regions2).is_none());
    }

    #[test]
    fn test_preprocess_into_uses_context_expansion_and_keeps_224_shape() {
        // 构造中心 100×100 纯白、四周纯黑的 200×200 图；
        // 对中心白块 (0.25..0.75) 做预处理，因外扩 15% 会带入周边黑色像素，
        // 输出的归一化均值应显著低于纯白（证明单框与批量共用的 preprocess_into 已启用扩边）。
        let img = DynamicImage::ImageRgb8(RgbImage::from_fn(200, 200, |x, y| {
            if (50..150).contains(&x) && (50..150).contains(&y) {
                image::Rgb([255, 255, 255])
            } else {
                image::Rgb([0, 0, 0])
            }
        }));
        let mut out = Vec::new();
        preprocess_into(&img, BBox::new(0.25, 0.25, 0.75, 0.75), &mut out);
        assert_eq!(out.len(), 3 * SZ * SZ);
        // 纯白在 R 通道归一化值为 (1.0 - MEAN[0]) / STD[0] ≈ 1.93
        let white_r = (1.0 - MEAN[0]) / STD[0];
        let min_r = out[..SZ * SZ].iter().copied().fold(f32::INFINITY, f32::min);
        assert!(
            min_r < white_r - 1.0,
            "外扩 15% 上下文应带入周边黑色背景像素，实际 min_r={min_r}, white_r={white_r}"
        );
    }

    /// #[ignore] 实测外部插件 `pitta.classifier.bioclip25` 的批量推理（含静态 batch=1 自动回退）与数值一致性。
    #[test]
    #[ignore]
    fn test_real_bioclip_dynamic_batch() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
        let builtin_data_dir = workspace_root.join("data");
        let plugin_dir = std::env::var_os("PITTA_PLUGINS_DIR")
            .filter(|v| !v.is_empty())
            .map(|d| PathBuf::from(d).join("pitta.classifier.bioclip25"))
            .filter(|d| d.join(MODEL_FILE).is_file())
            .or_else(|| {
                let plugins_root = {
                    #[cfg(windows)]
                    {
                        std::env::var_os("LOCALAPPDATA")
                            .map(|d| PathBuf::from(d).join("pitta").join("plugins"))
                            .or_else(|| {
                                std::env::var_os("USERPROFILE").map(|h| {
                                    PathBuf::from(h)
                                        .join("AppData")
                                        .join("Local")
                                        .join("pitta")
                                        .join("plugins")
                                })
                            })
                    }
                    #[cfg(target_os = "macos")]
                    {
                        std::env::var_os("HOME").map(|h| {
                            PathBuf::from(h)
                                .join("Library")
                                .join("Application Support")
                                .join("pitta")
                                .join("plugins")
                        })
                    }
                    #[cfg(not(any(windows, target_os = "macos")))]
                    {
                        std::env::var_os("XDG_DATA_HOME")
                            .filter(|d| !d.is_empty())
                            .map(|d| PathBuf::from(d).join("pitta").join("plugins"))
                            .or_else(|| {
                                std::env::var_os("HOME")
                                    .map(|h| PathBuf::from(h).join(".local/share/pitta/plugins"))
                            })
                    }
                };
                plugins_root
                    .map(|d| d.join("pitta.classifier.bioclip25"))
                    .filter(|d| d.join(MODEL_FILE).is_file())
            });
        let Some(plugin_dir) = plugin_dir else {
            eprintln!("SKIP: 缺少外部插件 pitta.classifier.bioclip25");
            return;
        };
        let model = plugin_dir.join(MODEL_FILE);
        if !model.exists() || !plugin_dir.join(EMB_NPY).exists() {
            eprintln!("SKIP: 缺少 BioCLIP 外部插件资产");
            return;
        }
        let session = crate::load_cpu_model(&model).unwrap();
        let assets = BioClipAssets::load_with_fallback(&plugin_dir, &builtin_data_dir).unwrap();
        let mut clf = BioClipClassifier::new(session, assets);

        let img = DynamicImage::ImageRgb8(RgbImage::from_fn(400, 300, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
        }));
        let bboxes = [
            BBox::new(0.0, 0.0, 0.5, 0.5),
            BBox::new(0.25, 0.25, 0.75, 0.75),
            BBox::new(0.5, 0.5, 1.0, 1.0),
        ];

        // 先预热一次排除首次 ORT 内存池分配干扰
        let _ = clf.embed(&img, bboxes[0]).unwrap();

        let t0 = std::time::Instant::now();
        let batched: Vec<Vec<f32>> = clf
            .embed_batch(&img, &bboxes)
            .into_iter()
            .map(|r| r.expect("BioCLIP embed_batch 应成功"))
            .collect();
        let t_batch = t0.elapsed();
        eprintln!(
            "embed_batch(B=3) len={} dynamic={} elapsed={t_batch:?}",
            batched.len(),
            clf.supports_dynamic_batch
        );
        assert_eq!(batched.len(), 3);
        assert_eq!(batched[0].len(), DIM);

        // 与逐框 embed 对比数值一致性与耗时
        let t1 = std::time::Instant::now();
        let mut singles = Vec::new();
        for &b in &bboxes {
            singles.push(clf.embed(&img, b).unwrap());
        }
        let t_single = t1.elapsed();
        eprintln!("single loop (3x B=1) elapsed={t_single:?}");
        for i in 0..bboxes.len() {
            let max_diff = singles[i]
                .iter()
                .zip(batched[i].iter())
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            let cos: f32 = singles[i]
                .iter()
                .zip(batched[i].iter())
                .map(|(a, b)| a * b)
                .sum();
            eprintln!("  box {i}: max_abs_diff={max_diff:.6}, cos_sim={cos:.6}");
            assert!(cos > 0.99, "批量与单框特征余弦相似度过低: {cos}");
        }
    }

    fn write_test_npy(path: &Path, rows: usize, cols: usize, data: &[f32]) {
        let header_str =
            format!("{{'descr': '<f4', 'fortran_order': False, 'shape': ({rows}, {cols}), }}");
        let mut header = header_str.into_bytes();
        while (10 + header.len()) % 64 != 0 {
            header.push(b' ');
        }
        header.push(b'\n');
        let mut bytes = b"\x93NUMPY".to_vec();
        bytes.push(1);
        bytes.push(0);
        bytes.extend_from_slice(&(header.len() as u16).to_le_bytes());
        bytes.extend_from_slice(&header);
        for &v in data {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn test_load_with_fallback_prefers_plugin_dir_and_falls_back_to_builtin_data() {
        let tmp = tempfile::TempDir::new().unwrap();
        let plugin_dir = tmp.path().join("plugin");
        let builtin_dir = tmp.path().join("data");
        let builtin_taxon = builtin_dir.join("taxon");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::create_dir_all(&builtin_taxon).unwrap();

        // 主矩阵与标签从 plugin_dir 加载
        let emb = vec![0.0f32; DIM * 2];
        write_test_npy(&plugin_dir.join(EMB_NPY), DIM, 2, &emb);
        let labels = vec![
            (
                p(&[
                    "Animalia",
                    "Chordata",
                    "Aves",
                    "Passeriformes",
                    "Passeridae",
                    "Passer",
                    "montanus",
                ]),
                "Tree Sparrow".to_string(),
            ),
            (
                p(&[
                    "Animalia",
                    "Chordata",
                    "Aves",
                    "Anseriformes",
                    "Anatidae",
                    "Anser",
                    "anser",
                ]),
                "Greylag Goose".to_string(),
            ),
        ];
        std::fs::write(
            plugin_dir.join(EMB_JSON),
            serde_json::to_vec(&labels).unwrap(),
        )
        .unwrap();

        // 辅助资产仅放在 builtin_data_dir/taxon/ 中
        std::fs::write(
            builtin_taxon.join(ZH_JSON),
            r#"{"Passer montanus":"麻雀","Anser anser":"灰雁"}"#,
        )
        .unwrap();
        std::fs::write(
            builtin_taxon.join(REGION_JSON),
            r#"{"Passer montanus":{"浙江省":10}}"#,
        )
        .unwrap();
        std::fs::write(
            builtin_taxon.join(BIRD_COUNTRIES_JSON),
            r#"{"species":{"Passer montanus":["CN","JP"]}}"#,
        )
        .unwrap();
        std::fs::write(
            builtin_taxon.join(VERSION_FILE),
            r#"{"match":"cn","labels":2}"#,
        )
        .unwrap();

        let assets = BioClipAssets::load_with_fallback(&plugin_dir, &builtin_dir).unwrap();
        assert_eq!(assets.label_count(), 2);
        assert_eq!(
            assets.zh.get("Passer montanus").map(String::as_str),
            Some("麻雀")
        );
        assert!(assets.bird_regions.contains_key("Passer montanus"));
        assert!(
            assets
                .bird_countries
                .get("Passer montanus")
                .unwrap()
                .contains("CN")
        );
        assert_eq!(assets.version.as_deref(), Some("cn:2"));

        // 插件目录自带 zh_names.json 时应优先覆盖宿主默认名录
        std::fs::write(
            plugin_dir.join(ZH_JSON),
            r#"{"Passer montanus":"树麻雀（插件覆盖）"}"#,
        )
        .unwrap();
        let overridden = BioClipAssets::load_with_fallback(&plugin_dir, &builtin_dir).unwrap();
        assert_eq!(
            overridden.zh.get("Passer montanus").map(String::as_str),
            Some("树麻雀（插件覆盖）")
        );
    }

    #[test]
    fn test_bioclip_region_filter_preserves_genus_split_synonyms_in_province() {
        // 模型标签使用拆属新学名 Thinornis dubius（金眶鸻），省级分布表仍记录旧学名 Charadrius dubius
        let labels = vec![
            (
                vec![
                    "Animalia".into(),
                    "Chordata".into(),
                    "Aves".into(),
                    "Charadriiformes".into(),
                    "Charadriidae".into(),
                    "Thinornis".into(),
                    "dubius".into(),
                ],
                "Little Ringed Plover".into(),
            ),
            (
                vec![
                    "Animalia".into(),
                    "Chordata".into(),
                    "Aves".into(),
                    "Passeriformes".into(),
                    "Passeridae".into(),
                    "Passer".into(),
                    "montanus".into(),
                ],
                "Eurasian Tree Sparrow".into(),
            ),
        ];
        let mut regions: HashMap<String, HashMap<String, u32>> = HashMap::new();
        regions.insert(
            "Charadrius dubius".into(),
            HashMap::from([("浙江省".into(), 18u32)]),
        );
        regions.insert(
            "Passer montanus".into(),
            HashMap::from([("新疆维吾尔自治区".into(), 5u32)]),
        );

        let filter = build_region_filter("浙江省", &labels, &regions)
            .expect("浙江省过滤应激活且保留 Thinornis dubius");
        assert_eq!(filter.allowed, vec![true, false]);

        // 省份简称与未知省份回退校验
        let short_filter =
            build_region_filter("浙江", &labels, &regions).expect("简称『浙江』应等价于『浙江省』");
        assert_eq!(short_filter.allowed, vec![true, false]);
        assert!(build_region_filter("全国", &labels, &regions).is_none());
        assert!(build_region_filter("未知火星省", &labels, &regions).is_none());
    }
}
