//! 官方 21 插件静态目录、内置鸟种名录与通用校验/映射辅助函数。

use nsh_core::JsonValue;
use photo_plugin::PluginPermission;

/// 存储键最大长度。
const MAX_STORAGE_KEY_LEN: usize = 128;

/// 静态官方插件元数据描述。
#[derive(Debug, Clone, Copy)]
pub struct PluginSpec {
    /// 对外主 ID：扩展/协同插件为 `com.pitta.ext.<slug>`，纯进程模型插件为 `pitta.*`。
    pub id: &'static str,
    /// 旧清单 `plugin.toml` ID（设置与存储命名空间键）。
    pub legacy_id: &'static str,
    /// nsh 扩展包 ID；纯进程插件为 `None`。
    pub extension_id: Option<&'static str>,
    /// 显示名。
    pub name: &'static str,
    /// 版本号。
    pub version: &'static str,
    /// 形态：`extension` | `extension_worker` | `process`。
    pub kind: &'static str,
    /// 分类。
    pub category: &'static str,
    /// 简介。
    pub summary: &'static str,
    /// 授权权限列表。
    pub permissions: &'static [&'static str],
    /// 声明的 UI 槽位 / 视图 / 筛选 / 模板 ID。
    pub slots: &'static [&'static str],
    /// 默认是否启用。
    pub default_enabled: bool,
}

/// 官方 21 插件清单（6 纯 UI 扩展 + 10 扩展/Rust Worker + 5 模型/增强进程插件）。
pub const OFFICIAL_PLUGINS: &[PluginSpec] = &[
    // ── 6 纯 UI 扩展（kind: "extension"）──
    PluginSpec {
        id: "com.pitta.ext.recognition-workbench",
        legacy_id: "pitta.recognition.workbench",
        extension_id: Some("com.pitta.ext.recognition-workbench"),
        name: "AI 识别工作台",
        version: "1.1.0",
        kind: "extension",
        category: "recognition",
        summary: "轻量化无权重 AI 识别交互工作台（识别浮层、主体校核、物种卡片、设置页、快速识图与物种修正）",
        permissions: &["photo.read", "photo.write_metadata"],
        slots: &[
            "recognize_options",
            "subject_review",
            "recognition_card",
            "recognition_settings",
            "recognition_status",
            "quick_identify",
            "species_correct",
            "needs_review",
            "unrecognized",
        ],
        default_enabled: true,
    },
    PluginSpec {
        id: "com.pitta.ext.multimodal-media",
        legacy_id: "pitta.bundled.multimodal-media",
        extension_id: Some("com.pitta.ext.multimodal-media"),
        name: "视频与鸟鸣录音预览",
        version: "0.3.3",
        kind: "extension",
        category: "view",
        summary: "视频元数据卡片与底部宽幅声纹频谱预览抽屉",
        permissions: &["ui.panel", "photo.read", "photo.write_metadata"],
        slots: &["media_info", "audio_spectrogram"],
        default_enabled: true,
    },
    PluginSpec {
        id: "com.pitta.ext.birding-atlas",
        legacy_id: "pitta.bundled.birding-atlas",
        extension_id: Some("com.pitta.ext.birding-atlas"),
        name: "观鸟名录与新种保护体系",
        version: "0.3.3",
        kind: "extension",
        category: "view",
        summary: "鸟种名录视图、个人新种 Lifer 统计与国家重点保护名录叠加标注",
        permissions: &["ui.panel", "photo.read"],
        slots: &["species_atlas"],
        default_enabled: true,
    },
    PluginSpec {
        id: "com.pitta.ext.footprint-map",
        legacy_id: "pitta.bundled.footprint-map",
        extension_id: Some("com.pitta.ext.footprint-map"),
        name: "离线足迹地图",
        version: "0.3.3",
        kind: "extension",
        category: "view",
        summary: "离线省界底图、GPS 足迹点位聚类与拍摄地点探索",
        permissions: &["ui.panel", "photo.read"],
        slots: &["map"],
        default_enabled: true,
    },
    PluginSpec {
        id: "com.pitta.ext.semantic-vlm",
        legacy_id: "pitta.bundled.semantic-vlm",
        extension_id: Some("com.pitta.ext.semantic-vlm"),
        name: "轻量多语语义检索引擎 (SigLIP 2)",
        version: "0.3.3",
        kind: "extension",
        category: "recognition",
        summary: "独立于 BioCLIP 的低内存多语场景/姿态/生境语义向量检索，支持魔搭与 HuggingFace 按需下载模型",
        permissions: &["ui.panel", "photo.read", "network"],
        slots: &["semantic_vlm_manager", "settings"],
        default_enabled: true,
    },
    PluginSpec {
        id: "com.pitta.ext.denoise-studio",
        legacy_id: "pitta.bundled.denoise-studio",
        extension_id: Some("com.pitta.ext.denoise-studio"),
        name: "DeepPRIME 观鸟降噪工作台",
        version: "0.3.3",
        kind: "extension",
        category: "enhance",
        summary: "观鸟专用光学羽丝保护与 SCUNet PSNR/GAN 双引擎非破坏降噪工作台（1:1 鸟眼放大镜、主体羽化蒙版与分屏卷帘）",
        permissions: &["ui.panel", "photo.read", "network", "fs.export"],
        slots: &["denoise", "denoise_model_manager", "settings"],
        default_enabled: true,
    },
    PluginSpec {
        id: "com.pitta.ext.trip-checklist",
        legacy_id: "pitta.bundled.trip-checklist",
        extension_id: Some("com.pitta.ext.trip-checklist"),
        name: "单日观鸟行程与地区少见度",
        version: "0.3.6",
        kind: "extension",
        category: "interop",
        summary: "按日汇总识别鸟种、融合县级观鸟记录中心名录分级核对（珍稀/地区少见优先，高置信常见默认采纳），一键导出 eBird / 记录中心行程单并支持名录包热更新与第三方 taxonomy.rarity_provider 扩展",
        permissions: &["ui.panel", "photo.read", "photo.write_metadata", "fs.export", "network"],
        slots: &["trip_checklist", "trip_rarity_manager"],
        default_enabled: true,
    },
    // ── 10 UI 扩展 + Rust Worker 协同插件（kind: "extension_worker"）──
    PluginSpec {
        id: "com.pitta.ext.archive-ingest",
        legacy_id: "pitta.bundled.archive-ingest",
        extension_id: Some("com.pitta.ext.archive-ingest"),
        name: "存储卡增量导入与模板归档",
        version: "0.3.3",
        kind: "extension_worker",
        category: "interop",
        summary: "存储卡去重增量导入与按物种/日期命名模板归档",
        permissions: &["ui.panel", "photo.read", "fs.export"],
        slots: &["archive.dialog", "ingest.dialog"],
        default_enabled: true,
    },
    PluginSpec {
        id: "com.pitta.ext.birding-records",
        legacy_id: "pitta.bundled.birding-records",
        extension_id: Some("com.pitta.ext.birding-records"),
        name: "观鸟记录互通",
        version: "0.3.3",
        kind: "extension_worker",
        category: "interop",
        summary: "eBird CSV 与中国观鸟记录中心台账导出及历史观测记录导入",
        permissions: &["ui.panel", "photo.read", "photo.write_metadata", "fs.export"],
        slots: &["records.export.dialog", "records.import.dialog"],
        default_enabled: true,
    },
    PluginSpec {
        id: "com.pitta.ext.export-studio",
        legacy_id: "pitta.bundled.export-studio",
        extension_id: Some("com.pitta.ext.export-studio"),
        name: "出图工坊",
        version: "0.3.3",
        kind: "extension_worker",
        category: "studio",
        summary: "EXIF 边框水印、物种名片与多图拼图卡排版导出",
        permissions: &["ui.panel", "photo.read", "fs.export"],
        slots: &[
            "export_studio.dialog",
            "classic_bottom",
            "minimal_polaroid",
            "darkroom_gallery",
            "corner_watermark",
        ],
        default_enabled: true,
    },
    PluginSpec {
        id: "com.pitta.ext.xmp-interop",
        legacy_id: "pitta.bundled.xmp-interop",
        extension_id: Some("com.pitta.ext.xmp-interop"),
        name: "XMP 旁车与外部编辑器",
        version: "0.3.3",
        kind: "extension_worker",
        category: "interop",
        summary: "Adobe XMP 旁车无损读写互通与外部修图软件调起",
        permissions: &["ui.panel", "photo.read", "fs.export"],
        slots: &["xmp.dialog"],
        default_enabled: true,
    },
    PluginSpec {
        id: "com.pitta.ext.duplicates",
        legacy_id: "pitta.bundled.duplicates",
        extension_id: Some("com.pitta.ext.duplicates"),
        name: "近重复照片检测",
        version: "0.3.3",
        kind: "extension_worker",
        category: "culling",
        summary: "基于 dHash 感知哈希的连拍/同景近重复照片聚类与清理助手",
        permissions: &["ui.panel", "photo.read", "photo.delete"],
        slots: &["duplicates.dialog"],
        default_enabled: true,
    },
    PluginSpec {
        id: "com.pitta.ext.nest-sync",
        legacy_id: "pitta.bundled.nest-sync",
        extension_id: Some("com.pitta.ext.nest-sync"),
        name: "Nest 四端个人记录同步",
        version: "0.3.3",
        kind: "extension_worker",
        category: "sync",
        summary: "同步观测物种名录、个人新种与精选照片元数据至 Nest 服务端",
        permissions: &["ui.panel", "photo.read", "network"],
        slots: &["nest.dialog"],
        default_enabled: true,
    },
    PluginSpec {
        id: "com.pitta.ext.ebird-sync",
        legacy_id: "pitta.bundled.ebird-sync",
        extension_id: Some("com.pitta.ext.ebird-sync"),
        name: "eBird 观鸟记录",
        version: "0.3.3",
        kind: "extension_worker",
        category: "sync",
        summary: "同步 eBird 个人观鸟清单并与本地照片双向绑定",
        permissions: &["ui.panel", "photo.read", "photo.write_metadata", "network"],
        slots: &["ebird", "ebird_links", "ebird.bind"],
        default_enabled: true,
    },
    PluginSpec {
        id: "com.pitta.ext.birdreport-sync",
        legacy_id: "pitta.bundled.birdreport-sync",
        extension_id: Some("com.pitta.ext.birdreport-sync"),
        name: "观鸟记录中心",
        version: "0.3.3",
        kind: "extension_worker",
        category: "sync",
        summary: "同步中国观鸟记录中心个人观鸟报告与记录并与本地照片双向绑定",
        permissions: &["ui.panel", "photo.read", "photo.write_metadata", "network"],
        slots: &["birdreport", "birdreport_links", "birdreport.bind"],
        default_enabled: true,
    },
    PluginSpec {
        id: "com.pitta.ext.smart-cull",
        legacy_id: "pitta.bundled.smart-cull",
        extension_id: Some("com.pitta.ext.smart-cull"),
        name: "AI 画质评分与连拍初筛",
        version: "0.3.3",
        kind: "extension_worker",
        category: "culling",
        summary: "主体锐度/鸟眼锐度评分与三档连拍自动选优",
        permissions: &["ui.panel", "photo.read", "photo.write_metadata"],
        slots: &["cull.dialog"],
        default_enabled: true,
    },
    PluginSpec {
        id: "com.pitta.ext.bird-pose-tagger",
        legacy_id: "pitta.bundled.bird-pose-tagger",
        extension_id: Some("com.pitta.ext.bird-pose-tagger"),
        name: "鸟类姿态标签（飞版）",
        version: "0.3.3",
        kind: "extension_worker",
        category: "tagging",
        summary: "基于视觉几何与可选语义原型的鸟类飞行姿态（飞版）自动打标",
        permissions: &["photo.read"],
        slots: &["pose_in_flight"],
        default_enabled: true,
    },
    // ── 5 模型/增强进程插件（kind: "process"）──
    PluginSpec {
        id: "pitta.detector.general",
        legacy_id: "pitta.detector.general",
        extension_id: None,
        name: "通用生物主体检测器（YOLOv8s-OIV7）",
        version: "1.0.0",
        kind: "process",
        category: "recognition",
        summary: "YOLOv8s-OIV7 通用生物与主体检测外部可升级插件",
        permissions: &["photo.read"],
        slots: &[],
        default_enabled: true,
    },
    PluginSpec {
        id: "pitta.detector.bird",
        legacy_id: "pitta.detector.bird",
        extension_id: None,
        name: "专职鸟类高召回检测器（YOLO11s）",
        version: "1.0.0",
        kind: "process",
        category: "recognition",
        summary: "YOLO11s 专职鸟类与哺乳类高召回外部可升级检测插件",
        permissions: &["photo.read"],
        slots: &[],
        default_enabled: true,
    },
    PluginSpec {
        id: "pitta.classifier.bioclip25",
        legacy_id: "pitta.classifier.bioclip25",
        extension_id: None,
        name: "BioCLIP 2.5 全物种识别（进程插件）",
        version: "2026.12.0",
        kind: "process",
        category: "recognition",
        summary: "通过宿主推理服务完成视觉塔与文本向量矩阵的分类与向量提取",
        permissions: &["photo.read"],
        slots: &[],
        default_enabled: true,
    },
    PluginSpec {
        id: "pitta.classifier.birdtrace",
        legacy_id: "pitta.classifier.birdtrace",
        extension_id: None,
        name: "BirdTrace 鸟类专精识别（进程插件）",
        version: "1.0.0",
        kind: "process",
        category: "recognition",
        summary: "通过宿主推理服务完成 BirdTrace 模型鸟类专精分类",
        permissions: &["photo.read"],
        slots: &[],
        default_enabled: true,
    },
    PluginSpec {
        id: "pitta.enhance.scunet-psnr",
        legacy_id: "pitta.enhance.scunet-psnr",
        extension_id: None,
        name: "SCUNet 高感图像降噪 (PSNR)",
        version: "1.0.0",
        kind: "process",
        category: "enhance",
        summary: "高 ISO 飞羽/暗光实拍降噪，100% 还原细节质感",
        permissions: &["photo.read"],
        slots: &[],
        default_enabled: true,
    },
];

/// 内置轻量鸟种名录条目（当外部 `bird_catalog.db` 缺席时兜底）。
pub(super) struct CatalogEntry {
    pub(super) cn_name: &'static str,
    pub(super) latin_name: &'static str,
    pub(super) family: &'static str,
    pub(super) protection: Option<&'static str>,
}

pub(super) const BUILTIN_CATALOG: &[CatalogEntry] = &[
    CatalogEntry { cn_name: "白鹭", latin_name: "Egretta garzetta", family: "鹭科", protection: None },
    CatalogEntry { cn_name: "大白鹭", latin_name: "Ardea alba", family: "鹭科", protection: None },
    CatalogEntry { cn_name: "苍鹭", latin_name: "Ardea cinerea", family: "鹭科", protection: None },
    CatalogEntry { cn_name: "夜鹭", latin_name: "Nycticorax nycticorax", family: "鹭科", protection: None },
    CatalogEntry { cn_name: "池鹭", latin_name: "Ardeola bacchus", family: "鹭科", protection: None },
    CatalogEntry { cn_name: "普通翠鸟", latin_name: "Alcedo atthis", family: "翠鸟科", protection: None },
    CatalogEntry { cn_name: "白胸翡翠", latin_name: "Halcyon smyrnensis", family: "翠鸟科", protection: None },
    CatalogEntry { cn_name: "树麻雀", latin_name: "Passer montanus", family: "雀科", protection: None },
    CatalogEntry { cn_name: "喜鹊", latin_name: "Pica serica", family: "鸦科", protection: None },
    CatalogEntry { cn_name: "红嘴蓝鹊", latin_name: "Urocissa erythroryncha", family: "鸦科", protection: None },
    CatalogEntry { cn_name: "大山雀", latin_name: "Parus minor", family: "山雀科", protection: None },
    CatalogEntry { cn_name: "白头鹎", latin_name: "Pycnonotus sinensis", family: "鹎科", protection: None },
    CatalogEntry { cn_name: "乌鸫", latin_name: "Turdus mandarinus", family: "鸫科", protection: None },
    CatalogEntry { cn_name: "八哥", latin_name: "Acridotheres cristatellus", family: "椋鸟科", protection: None },
    CatalogEntry { cn_name: "家燕", latin_name: "Hirundo rustica", family: "燕科", protection: None },
    CatalogEntry { cn_name: "金腰燕", latin_name: "Cecropis daurica", family: "燕科", protection: None },
    CatalogEntry { cn_name: "黑水鸡", latin_name: "Gallinula chloropus", family: "秧鸡科", protection: None },
    CatalogEntry { cn_name: "绿头鸭", latin_name: "Anas platyrhynchos", family: "鸭科", protection: None },
    CatalogEntry { cn_name: "鸳鸯", latin_name: "Aix galericulata", family: "鸭科", protection: Some("II") },
    CatalogEntry { cn_name: "丹顶鹤", latin_name: "Grus japonensis", family: "鹤科", protection: Some("I") },
    CatalogEntry { cn_name: "朱鹮", latin_name: "Nipponia nippon", family: "鹮科", protection: Some("I") },
    CatalogEntry { cn_name: "黑脸琵鹭", latin_name: "Platalea minor", family: "鹮科", protection: Some("I") },
    CatalogEntry { cn_name: "白枕鹤", latin_name: "Antigone vipio", family: "鹤科", protection: Some("I") },
    CatalogEntry { cn_name: "黑鹳", latin_name: "Ciconia nigra", family: "鹳科", protection: Some("I") },
    CatalogEntry { cn_name: "游隼", latin_name: "Falco peregrinus", family: "隼科", protection: Some("II") },
    CatalogEntry { cn_name: "红隼", latin_name: "Falco tinnunculus", family: "隼科", protection: Some("II") },
    CatalogEntry { cn_name: "黑鸢", latin_name: "Milvus migrans", family: "鹰科", protection: Some("II") },
    CatalogEntry { cn_name: "雀鹰", latin_name: "Accipiter nisus", family: "鹰科", protection: Some("II") },
    CatalogEntry { cn_name: "画眉", latin_name: "Garrulax canorus", family: "噪鹛科", protection: Some("II") },
    CatalogEntry { cn_name: "红嘴相思鸟", latin_name: "Leiothrix lutea", family: "噪鹛科", protection: Some("II") },
    CatalogEntry { cn_name: "棕背伯劳", latin_name: "Lanius schach", family: "伯劳科", protection: None },
    CatalogEntry { cn_name: "大斑啄木鸟", latin_name: "Dendrocopos major", family: "啄木鸟科", protection: None },
];

/// 解析 `major.minor.patch` 版本三元组（忽略预发布后缀），供内置插件与外部覆盖版比较新旧。
pub(super) fn parse_version_triple(raw: &str) -> Option<(u64, u64, u64)> {
    let core = raw
        .trim()
        .trim_start_matches('v')
        .split(['-', '+'])
        .next()?
        .trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

/// 按主 ID、旧 ID 或扩展 ID 查找插件元数据。
pub fn find_plugin(id: &str) -> Option<&'static PluginSpec> {
    OFFICIAL_PLUGINS.iter().find(|spec| {
        spec.id == id || spec.legacy_id == id || spec.extension_id == Some(id)
    })
}

/// 把插件 ID 归一化为设置/存储隔离命名空间（优先使用 `legacyId`）。
pub(super) fn canonical_namespace(plugin_id: &str) -> String {
    find_plugin(plugin_id)
        .map(|s| s.legacy_id.to_owned())
        .unwrap_or_else(|| plugin_id.to_owned())
}

/// 校验存储键：仅允许 `[A-Za-z0-9._-/]`，禁止前导/尾随 `/`、`//`、`..` 与反斜杠。
pub fn validate_storage_key(key: &str) -> Result<(), String> {
    if key.is_empty() {
        return Err("存储键不能为空".to_owned());
    }
    if key.len() > MAX_STORAGE_KEY_LEN {
        return Err("存储键过长（超过 128 字符）".to_owned());
    }
    if key.starts_with('/') || key.ends_with('/') {
        return Err("存储键不能以 / 开头或结尾".to_owned());
    }
    if key.contains('\\') {
        return Err("存储键不能包含反斜杠".to_owned());
    }
    if key.contains("..") {
        return Err("存储键不能包含 ..".to_owned());
    }
    if key.contains("//") {
        return Err("存储键不能包含连续斜杠".to_owned());
    }
    if !key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
    {
        return Err("存储键仅允许字母、数字、点、下划线、连字符和斜杠".to_owned());
    }
    Ok(())
}

/// 把权限字符串解析为 `PluginPermission`。
pub(super) fn parse_permissions(perms: &[&str]) -> Vec<PluginPermission> {
    perms
        .iter()
        .filter_map(|p| match *p {
            "ui.panel" => Some(PluginPermission::UiPanel),
            "photo.read" => Some(PluginPermission::PhotoRead),
            "photo.write_metadata" => Some(PluginPermission::PhotoWriteMetadata),
            "photo.delete" => Some(PluginPermission::PhotoDelete),
            "network" => Some(PluginPermission::Network),
            "fs.export" => Some(PluginPermission::FsExport),
            _ => None,
        })
        .collect()
}

pub(super) fn error_obj(error: impl Into<String>) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(false));
    out.insert("error".into(), JsonValue::from(error.into()));
    JsonValue::Object(out)
}

pub(super) fn plugin_origin_str(origin: photo_plugin::PluginOrigin) -> &'static str {
    match origin {
        photo_plugin::PluginOrigin::EnvOverride => "env_override",
        photo_plugin::PluginOrigin::UserDownloaded => "user_downloaded",
        photo_plugin::PluginOrigin::Preinstalled => "preinstalled",
        photo_plugin::PluginOrigin::LegacyMapped => "legacy_mapped",
    }
}

pub(super) fn permission_str(perm: &PluginPermission) -> &'static str {
    match perm {
        PluginPermission::UiPanel => "ui.panel",
        PluginPermission::PhotoRead => "photo.read",
        PluginPermission::PhotoWriteMetadata => "photo.write_metadata",
        PluginPermission::PhotoDelete => "photo.delete",
        PluginPermission::Network => "network",
        PluginPermission::FsExport => "fs.export",
    }
}
