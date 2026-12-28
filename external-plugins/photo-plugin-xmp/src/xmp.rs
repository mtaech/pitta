//! XMP 旁车导出/合并与外部编辑器启动（自 photo-engine::xmp_export 迁移）。
//!
//! 遵循 ADR 0004：不在编辑时自动同步 `.xmp`；仅在用户显式触发导出时将评分、色标、旗标、
//! 关键词、物种层级与可选参数化调整/裁切写出或安全合并到 `<stem>.xmp`，绝不修改 RAW/原图文件。

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use photo_domain::{
    AdjustParams, ColorLabel, CropParams, Flag, MediaKind, Rating, Recognition,
    RecognitionFailureStage, TaxonMatch,
};

/// 单次在外部编辑器中最多同时打开的照片数量上限，避免误选整目录导致进程风暴。
pub const MAX_OPEN_EDITOR_FILES: usize = 16;

const NS_X: &str = "adobe:ns:meta/";
const NS_RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const NS_XMP: &str = "http://ns.adobe.com/xap/1.0/";
const NS_XMP_DM: &str = "http://ns.adobe.com/xmp/1.0/DynamicMedia/";
const NS_DC: &str = "http://purl.org/dc/elements/1.1/";
const NS_LR: &str = "http://ns.adobe.com/lightroom/1.0/";
const NS_CRS: &str = "http://ns.adobe.com/camera-raw-settings/1.0/";

const XPACKET_BEGIN: &str = "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>";
const XPACKET_END: &str = "<?xpacket end=\"w\"?>";

#[derive(Debug)]
pub enum XmpExportError {
    Io(std::io::Error),
    SourceNotFound(PathBuf),
    InvalidPhotoPath(PathBuf),
    InvalidExistingXmp { path: PathBuf, reason: String },
    NoFilesToOpen,
    TooManyFiles { count: usize, max: usize },
    LaunchFailed { program: String, message: String },
}

impl std::fmt::Display for XmpExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(err) => write!(f, "IO 错误: {err}"),
            Self::SourceNotFound(path) => write!(f, "源文件不存在: {}", path.display()),
            Self::InvalidPhotoPath(path) => {
                write!(f, "无法为该路径生成 XMP 旁车: {}", path.display())
            }
            Self::InvalidExistingXmp { path, reason } => write!(
                f,
                "已有 XMP 文件结构无效，已跳过以保护原文件 ({}): {reason}",
                path.display()
            ),
            Self::NoFilesToOpen => write!(f, "没有可打开的照片文件"),
            Self::TooManyFiles { count, max } => {
                write!(
                    f,
                    "一次最多在外部编辑器中打开 {max} 张照片（当前选择了 {count} 张）"
                )
            }
            Self::LaunchFailed { program, message } => {
                write!(f, "无法启动外部编辑器 {program}: {message}")
            }
        }
    }
}

impl std::error::Error for XmpExportError {}

impl From<std::io::Error> for XmpExportError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

/// XMP 导出选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XmpExportOptions {
    /// 是否包含参数化调整与裁切（`crs:*`）。默认开启。
    pub include_adjustments: bool,
    /// 是否将未否决的 AI 自动标签一并写入 `dc:subject`。默认关闭（防止误判污染外部库）。
    pub include_ai_tags: bool,
}

impl Default for XmpExportOptions {
    fn default() -> Self {
        Self {
            include_adjustments: true,
            include_ai_tags: false,
        }
    }
}

/// 单张照片的 XMP 导出输入。
#[derive(Debug, Clone)]
pub struct XmpExportItem {
    pub photo_path: PathBuf,
    pub rating: Rating,
    pub color_label: ColorLabel,
    pub flag: Option<Flag>,
    pub keywords: Vec<String>,
    /// 未否决的 AI 自动标签展示名（仅当 `options.include_ai_tags == true` 时写入 `dc:subject`）。
    pub auto_tags: Vec<String>,
    pub recognition: Option<Recognition>,
    pub adjustments: Option<AdjustParams>,
}

impl Default for XmpExportItem {
    fn default() -> Self {
        Self {
            photo_path: PathBuf::new(),
            rating: Rating::None,
            color_label: ColorLabel::None,
            flag: None,
            keywords: Vec::new(),
            auto_tags: Vec::new(),
            recognition: None,
            adjustments: None,
        }
    }
}

impl XmpExportItem {
    /// 是否包含任何可写出的元数据；全空时导出直接跳过，避免生成空白 `.xmp` 垃圾文件。
    pub fn has_exportable_metadata(&self, options: XmpExportOptions) -> bool {
        if self.rating != Rating::None
            || self.color_label != ColorLabel::None
            || self.flag.is_some()
        {
            return true;
        }
        let (dc, lr) = collect_subjects(self, options);
        if !dc.is_empty() || !lr.is_empty() {
            return true;
        }
        options.include_adjustments
            && self
                .adjustments
                .as_ref()
                .is_some_and(has_exportable_crs_adjustments)
    }
}

/// 判断裁切参数是否包含可映射到 Camera Raw `crs:Crop*` 的几何裁切或拉直角度。
///
/// 仅 90° 旋转（`quarter_turns`）或镜像翻转（`flip_h`/`flip_v`）在 `crs:Crop*` 中无法表达，
/// 不应写出全画幅 `crs:HasCrop="True"`。
fn has_crs_crop_geometry(crop: &CropParams) -> bool {
    let c = crop.sanitized();
    c.left.abs() >= 1e-4
        || c.top.abs() >= 1e-4
        || (c.right - 1.0).abs() >= 1e-4
        || (c.bottom - 1.0).abs() >= 1e-4
        || c.angle.abs() >= 1e-3
}

/// 判断调整参数是否包含任意可写出为 `crs:*` 的色调或裁切项。
fn has_exportable_crs_adjustments(adj: &AdjustParams) -> bool {
    (adj.exposure.is_finite() && adj.exposure.abs() >= 1e-4)
        || adj.contrast != 0
        || adj.saturation != 0
        || adj.highlights != 0
        || adj.shadows != 0
        || adj.temperature != 0
        || adj.tint != 0
        || has_crs_crop_geometry(&adj.crop)
}

/// 单张照片导出结果分类。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XmpFileOutcome {
    /// 新建了 `.xmp` 旁车文件。
    Written(PathBuf),
    /// 合并更新了已有 `.xmp` 旁车文件。
    Updated(PathBuf),
    /// 无需写入（无导出元数据，或已有 `.xmp` 内容完全一致）。
    Skipped(PathBuf),
}

impl XmpFileOutcome {
    #[allow(dead_code)]
    pub fn path(&self) -> &Path {
        match self {
            Self::Written(p) | Self::Updated(p) | Self::Skipped(p) => p.as_path(),
        }
    }
}

/// 批量导出进度快照。
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct XmpExportProgress {
    pub done: usize,
    pub total: usize,
    pub current_path: PathBuf,
}

/// 批量导出汇总统计。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XmpBatchSummary {
    pub written: usize,
    pub updated: usize,
    pub skipped: usize,
    pub failed: usize,
    pub errors: Vec<(PathBuf, String)>,
}

impl XmpBatchSummary {
    pub fn total(&self) -> usize {
        self.written + self.updated + self.skipped + self.failed
    }
}

/// 计算标准 `<stem>.xmp` 旁车路径（纯路径变换，不触碰磁盘）。
pub fn sidecar_path_for(photo: &Path) -> PathBuf {
    photo.with_extension("xmp")
}

/// 解析目标旁车路径：优先复用同目录已存在的 `<stem>.xmp` 或 `<stem>.XMP`，否则返回 `<stem>.xmp`。
pub fn resolve_sidecar_path(photo: &Path) -> Result<PathBuf, XmpExportError> {
    if photo.file_name().is_none() {
        return Err(XmpExportError::InvalidPhotoPath(photo.to_path_buf()));
    }
    if photo
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("xmp"))
    {
        return Err(XmpExportError::InvalidPhotoPath(photo.to_path_buf()));
    }
    let lower = sidecar_path_for(photo);
    if lower == photo {
        return Err(XmpExportError::InvalidPhotoPath(photo.to_path_buf()));
    }
    if lower.is_file() {
        return Ok(lower);
    }
    let upper = photo.with_extension("XMP");
    if upper != photo && upper.is_file() {
        return Ok(upper);
    }
    Ok(lower)
}
/// 导出单张照片的 `.xmp` 旁车（绝不修改源照片文件；原子替换落盘）。
pub fn export_xmp_for_item(
    item: &XmpExportItem,
    options: XmpExportOptions,
) -> Result<XmpFileOutcome, XmpExportError> {
    if !item.photo_path.is_file() {
        return Err(XmpExportError::SourceNotFound(item.photo_path.clone()));
    }
    let sidecar_path = resolve_sidecar_path(&item.photo_path)?;
    // 非图片媒体（视频 / 鸟声录音）不写出 Adobe 摄影 XMP 旁车，安全跳过不报错
    if MediaKind::from_path(&item.photo_path).is_non_image() {
        return Ok(XmpFileOutcome::Skipped(sidecar_path));
    }
    // 强守卫：永远不写入非 .xmp 文件或源文件本身
    debug_assert_ne!(sidecar_path, item.photo_path);
    if !sidecar_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("xmp"))
    {
        return Err(XmpExportError::InvalidPhotoPath(item.photo_path.clone()));
    }

    let existed = sidecar_path.is_file();
    let can_clear_existing_crs =
        existed && options.include_adjustments && item.adjustments.is_some();
    if !item.has_exportable_metadata(options) && !can_clear_existing_crs {
        return Ok(XmpFileOutcome::Skipped(sidecar_path));
    }

    let new_xml = if existed {
        let existing = read_xmp_text(&sidecar_path)?;
        let merged = merge_xmp_xml(&existing, item, options).map_err(|reason| {
            XmpExportError::InvalidExistingXmp {
                path: sidecar_path.clone(),
                reason,
            }
        })?;
        if merged == existing {
            return Ok(XmpFileOutcome::Skipped(sidecar_path));
        }
        merged
    } else {
        build_xmp_xml(item, options)
    };

    atomic_write_utf8(&sidecar_path, &new_xml)?;
    if existed {
        Ok(XmpFileOutcome::Updated(sidecar_path))
    } else {
        Ok(XmpFileOutcome::Written(sidecar_path))
    }
}

/// 批量导出 `.xmp` 旁车（按输入顺序逐张导出，通过 `on_progress` 汇报进度）。
#[allow(dead_code)]
pub fn export_xmp_batch<F>(
    items: &[XmpExportItem],
    options: XmpExportOptions,
    mut on_progress: F,
) -> XmpBatchSummary
where
    F: FnMut(XmpExportProgress),
{
    let total = items.len();
    let mut summary = XmpBatchSummary::default();
    for (idx, item) in items.iter().enumerate() {
        match export_xmp_for_item(item, options) {
            Ok(XmpFileOutcome::Written(_)) => summary.written += 1,
            Ok(XmpFileOutcome::Updated(_)) => summary.updated += 1,
            Ok(XmpFileOutcome::Skipped(_)) => summary.skipped += 1,
            Err(err) => {
                summary.failed += 1;
                summary
                    .errors
                    .push((item.photo_path.clone(), err.to_string()));
            }
        }
        on_progress(XmpExportProgress {
            done: idx + 1,
            total,
            current_path: item.photo_path.clone(),
        });
    }
    summary
}

#[cfg(windows)]
fn replace_file_atomic(staging: &Path, target: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x0000_0008;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(
            lp_existing_file_name: *const u16,
            lp_new_file_name: *const u16,
            dw_flags: u32,
        ) -> i32;
    }
    let src: Vec<u16> = staging.as_os_str().encode_wide().chain(Some(0)).collect();
    let dst: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: src 与 dst 均为以 0 结尾的有效 UTF-16 路径指针，不删除目标文件即可原子替换。
    let ok = unsafe {
        MoveFileExW(
            src.as_ptr(),
            dst.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_file_atomic(staging: &Path, target: &Path) -> std::io::Result<()> {
    std::fs::rename(staging, target)
}

fn atomic_write_utf8(path: &Path, content: &str) -> Result<(), std::io::Error> {
    atomic_write_utf8_with(path, content, replace_file_atomic)
}

fn atomic_write_utf8_with<F>(path: &Path, content: &str, commit: F) -> Result<(), std::io::Error>
where
    F: FnOnce(&Path, &Path) -> Result<(), std::io::Error>,
{
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "sidecar.xmp".to_string());
    let pid = std::process::id();
    let mut last_err: Option<std::io::Error> = None;
    let mut commit = Some(commit);
    for attempt in 0..32u32 {
        let staging = parent.join(format!(".{file_name}.tmp.{pid}.{attempt}"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)
        {
            Ok(mut file) => {
                let commit_fn = commit.take().expect("commit closure consumed once");
                let result = (|| -> Result<(), std::io::Error> {
                    file.write_all(content.as_bytes())?;
                    file.sync_all()?;
                    drop(file);
                    commit_fn(&staging, path)
                })();
                if result.is_err() {
                    let _ = std::fs::remove_file(&staging);
                }
                return result;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                last_err = Some(err);
            }
            Err(err) => {
                last_err = Some(err);
                break;
            }
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("无法在旁车目录创建临时文件")))
}

/// 将 XML 声明头中的 `encoding="UTF-16..."`（大小写不敏感）改写为 `UTF-8`，
/// 避免 UTF-16 旁车解码合并后以 UTF-8 落盘却保留错误的 UTF-16 声明。
fn rewrite_xml_decl_utf16_to_utf8(xml: &str) -> String {
    let stripped_bom = xml.strip_prefix('\u{FEFF}').unwrap_or(xml);
    let prefix_len = xml.len() - stripped_bom.len();
    let ws_len = stripped_bom
        .bytes()
        .take_while(|b| b.is_ascii_whitespace())
        .count();
    let decl_start = prefix_len + ws_len;
    let rest = &xml[decl_start..];
    if !rest.starts_with("<?xml") {
        return xml.to_string();
    }
    let after_xml = rest.as_bytes().get(5).copied();
    if !after_xml.is_some_and(|b| b.is_ascii_whitespace()) {
        return xml.to_string();
    }
    let Some(close_rel) = rest.find("?>") else {
        return xml.to_string();
    };
    let decl = &rest[..close_rel + 2];
    let decl_bytes = decl.as_bytes();
    let mut i = 5usize;
    while i < close_rel {
        while i < close_rel && decl_bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < close_rel
            && !decl_bytes[i].is_ascii_whitespace()
            && decl_bytes[i] != b'='
            && decl_bytes[i] != b'?'
        {
            i += 1;
        }
        let name = &decl[name_start..i];
        while i < close_rel && decl_bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= close_rel || decl_bytes[i] != b'=' {
            i += 1;
            continue;
        }
        i += 1;
        while i < close_rel && decl_bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= close_rel || (decl_bytes[i] != b'"' && decl_bytes[i] != b'\'') {
            continue;
        }
        let quote = decl_bytes[i];
        i += 1;
        let val_start = i;
        while i < close_rel && decl_bytes[i] != quote {
            i += 1;
        }
        if i >= close_rel {
            break;
        }
        let val_end = i;
        i += 1;
        if name.eq_ignore_ascii_case("encoding") {
            let enc = decl[val_start..val_end].trim().to_ascii_lowercase();
            if enc.starts_with("utf-16") {
                let mut out = String::with_capacity(xml.len());
                out.push_str(&xml[..decl_start + val_start]);
                out.push_str("UTF-8");
                out.push_str(&xml[decl_start + val_end..]);
                return out;
            }
            break;
        }
    }
    xml.to_string()
}

/// 读取已有 `.xmp` 文本，兼容 UTF-8（含 BOM）与 UTF-16 LE/BE（含 BOM 或无 BOM 启发式）。
fn read_xmp_text(path: &Path) -> Result<String, std::io::Error> {
    let bytes = std::fs::read(path)?;
    Ok(decode_xmp_bytes(&bytes))
}

fn decode_utf16_bytes(bytes: &[u8], little_endian: bool) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        let unit = if little_endian {
            u16::from_le_bytes([bytes[i], bytes[i + 1]])
        } else {
            u16::from_be_bytes([bytes[i], bytes[i + 1]])
        };
        units.push(unit);
        i += 2;
    }
    String::from_utf16_lossy(&units)
}

fn decode_xmp_bytes(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return rewrite_xml_decl_utf16_to_utf8(&decode_utf16_bytes(rest, true));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return rewrite_xml_decl_utf16_to_utf8(&decode_utf16_bytes(rest, false));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    // 无 BOM 的 UTF-16 启发式：ASCII 为主的 XML 在奇偶字节位置会出现规律性 0x00。
    if bytes.len() >= 4 && bytes.len() % 2 == 0 {
        let sample = &bytes[..bytes.len().min(512)];
        let even_nul = sample.iter().step_by(2).filter(|&&b| b == 0).count();
        let odd_nul = sample
            .iter()
            .skip(1)
            .step_by(2)
            .filter(|&&b| b == 0)
            .count();
        let half = sample.len() / 2;
        if odd_nul > half / 4 && even_nul == 0 {
            return rewrite_xml_decl_utf16_to_utf8(&decode_utf16_bytes(bytes, true));
        }
        if even_nul > half / 4 && odd_nul == 0 {
            return rewrite_xml_decl_utf16_to_utf8(&decode_utf16_bytes(bytes, false));
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

// ============================================================================
// 元数据提取与分类学层级构建
// ============================================================================

/// 依据 `TaxonMatch.ranks`（七级分类 `[界, 门, 纲, 目, 科, 属, 种]`）推断 `lr:hierarchicalSubject` 根节点。
pub fn taxonomy_root(taxon: &TaxonMatch) -> &'static str {
    let class = taxon
        .ranks
        .get(2)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    match class.as_str() {
        "aves" => return "Bird",
        "mammalia" => return "Mammal",
        "insecta" => return "Insect",
        "reptilia" => return "Reptile",
        "amphibia" => return "Amphibian",
        "arachnida" => return "Arachnid",
        "actinopterygii" | "chondrichthyes" => return "Fish",
        _ => {}
    }

    let kingdom = taxon
        .ranks
        .first()
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    match kingdom.as_str() {
        "plantae" => return "Plant",
        "fungi" => return "Fungi",
        "animalia" => return "Animal",
        _ => {}
    }

    // 离线名录 `bird_catalog.db` 主键仅收录鸟类；其余无分类路径物种回退通用的 Wildlife
    if taxon.taxon_id.is_some() {
        "Bird"
    } else {
        "Wildlife"
    }
}

fn sanitize_hierarchy_segment(seg: &str) -> String {
    seg.trim().replace('|', "/")
}

/// 从 `Recognition` 收集去重后的有效物种列表（多主体优先以保留 JSON 中的 `ranks`）。
fn extract_taxa<'a>(rec: &'a Recognition) -> Vec<&'a TaxonMatch> {
    let mut out: Vec<&'a TaxonMatch> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();

    let mut push_taxon = |t: &'a TaxonMatch| {
        let cn = t.cn_name.trim();
        let latin = t.latin_name.trim();
        if cn.is_empty() && latin.is_empty() {
            return;
        }
        let key = (cn.to_string(), latin.to_string());
        if seen.insert(key) {
            out.push(t);
        }
    };

    for subj in &rec.subjects {
        if subj.failure == RecognitionFailureStage::None
            && let Some(taxon) = subj.taxon.as_ref()
        {
            push_taxon(taxon);
        }
    }
    if let Some(taxon) = rec.taxon.as_ref() {
        push_taxon(taxon);
    }
    out
}

/// 构建 `dc:subject`（扁平关键词）与 `lr:hierarchicalSubject`（`|` 分隔层级关键词）。
fn collect_subjects(item: &XmpExportItem, options: XmpExportOptions) -> (Vec<String>, Vec<String>) {
    let mut dc: Vec<String> = Vec::new();
    let mut dc_seen: HashSet<String> = HashSet::new();
    let mut lr: Vec<String> = Vec::new();
    let mut lr_seen: HashSet<String> = HashSet::new();

    let mut push_dc = |value: &str| {
        let trimmed = value.trim();
        if !trimmed.is_empty() && dc_seen.insert(trimmed.to_string()) {
            dc.push(trimmed.to_string());
        }
    };
    let mut push_lr = |value: String| {
        let trimmed = value.trim().to_string();
        if !trimmed.is_empty() && lr_seen.insert(trimmed.clone()) {
            lr.push(trimmed);
        }
    };

    if let Some(rec) = item.recognition.as_ref() {
        for taxon in extract_taxa(rec) {
            let cn = taxon.cn_name.trim();
            let latin = taxon.latin_name.trim();
            if !cn.is_empty() {
                push_dc(cn);
            }
            if !latin.is_empty() {
                push_dc(latin);
            }
            let root = taxonomy_root(taxon);
            let cn_seg = sanitize_hierarchy_segment(cn);
            let latin_seg = sanitize_hierarchy_segment(latin);
            match (!cn_seg.is_empty(), !latin_seg.is_empty()) {
                (true, true) if cn_seg != latin_seg => {
                    push_lr(format!("{root}|{cn_seg}|{latin_seg}"));
                }
                (true, _) => push_lr(format!("{root}|{cn_seg}")),
                (false, true) => push_lr(format!("{root}|{latin_seg}")),
                (false, false) => {}
            }
        }
    }

    for kw in &item.keywords {
        let trimmed = kw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.contains('|') {
            push_lr(trimmed.to_string());
            if let Some(leaf) = trimmed.rsplit('|').next() {
                push_dc(leaf);
            }
        } else {
            push_dc(trimmed);
        }
    }

    if options.include_ai_tags {
        for tag in &item.auto_tags {
            let trimmed = tag.trim();
            if !trimmed.is_empty() {
                push_dc(trimmed);
            }
        }
    }

    (dc, lr)
}

fn color_label_to_xmp(label: ColorLabel) -> Option<&'static str> {
    match label {
        ColorLabel::None => None,
        ColorLabel::Red => Some("Red"),
        ColorLabel::Yellow => Some("Yellow"),
        ColorLabel::Green => Some("Green"),
        ColorLabel::Blue => Some("Blue"),
        ColorLabel::Purple => Some("Purple"),
    }
}

/// 根据 `XmpExportItem` 与选项生成所有需要写入的标量属性及需要清理的互斥/已复位旧属性。
struct ManagedXmpFields {
    /// 需要写入/覆盖的属性（保持稳定顺序）
    attrs: Vec<(&'static str, String)>,
    /// 需要从已有 `<rdf:Description>` 中清除的受管属性（例如用户复位了曝光或裁切）
    remove_attrs: Vec<&'static str>,
    /// 若已有 XMP 中 `xmp:Rating == "-1"`（曾标 Reject）而现在改为 Pick 且无星级，需要清除该 `-1`
    clear_reject_rating: bool,
    dc_subjects: Vec<String>,
    lr_hierarchical_subjects: Vec<String>,
    need_xmp: bool,
    need_xmp_dm: bool,
    need_dc: bool,
    need_lr: bool,
    need_crs: bool,
}

const MANAGED_CROP_CRS_ATTRS: [&str; 7] = [
    "crs:HasCrop",
    "crs:CropLeft",
    "crs:CropTop",
    "crs:CropRight",
    "crs:CropBottom",
    "crs:CropAngle",
    "crs:CropConstrainToWarp",
];

fn collect_managed_fields(item: &XmpExportItem, options: XmpExportOptions) -> ManagedXmpFields {
    let mut attrs: Vec<(&'static str, String)> = Vec::new();
    let mut remove_attrs: Vec<&'static str> = Vec::new();
    let mut need_xmp = false;
    let mut need_xmp_dm = false;
    let mut need_crs = false;
    let mut clear_reject_rating = false;

    // 1. 评分（1..=5；未评星且 Reject 时按 Adobe/darktable 惯例写 -1）
    if item.rating != Rating::None {
        attrs.push(("xmp:Rating", (item.rating as u8).to_string()));
        need_xmp = true;
    } else if item.flag == Some(Flag::Reject) {
        attrs.push(("xmp:Rating", "-1".to_string()));
        need_xmp = true;
    } else if item.flag == Some(Flag::Pick) {
        clear_reject_rating = true;
    }

    // 2. 色标（Lightroom 标准英文名）
    if let Some(label) = color_label_to_xmp(item.color_label) {
        attrs.push(("xmp:Label", label.to_string()));
        need_xmp = true;
    }

    // 3. Pick / Reject 旗标（Adobe Dynamic Media 互操作属性）
    match item.flag {
        Some(Flag::Pick) => {
            attrs.push(("xmpDM:pick", "1".to_string()));
            attrs.push(("xmpDM:good", "True".to_string()));
            need_xmp_dm = true;
        }
        Some(Flag::Reject) => {
            attrs.push(("xmpDM:pick", "-1".to_string()));
            attrs.push(("xmpDM:good", "False".to_string()));
            need_xmp_dm = true;
        }
        None => {}
    }

    // 4. 参数化调整与裁切（Camera Raw `crs:*`）：
    //    - `item.adjustments == None` 表示从未在本应用调色，不触碰已有 Lightroom/ACR 参数；
    //    - `item.adjustments == Some(adj)` 时，非零/非恒等项写入，已复位为中性/恒等的受管项
    //      记入 `remove_attrs` 以清除旧导出残留（绝不触碰未管理的 `crs:Clarity2012` 等标签）。
    if options.include_adjustments
        && let Some(adj) = item.adjustments.as_ref()
    {
        if has_exportable_crs_adjustments(adj) {
            need_crs = true;
            attrs.push(("crs:ProcessVersion", "11.0".to_string()));
            attrs.push(("crs:HasSettings", "True".to_string()));
        }

        if adj.exposure.is_finite() && adj.exposure.abs() >= 1e-4 {
            attrs.push(("crs:Exposure2012", format!("{:+.2}", adj.exposure)));
        } else {
            remove_attrs.push("crs:Exposure2012");
        }
        if adj.contrast != 0 {
            attrs.push(("crs:Contrast2012", format!("{:+}", adj.contrast)));
        } else {
            remove_attrs.push("crs:Contrast2012");
        }
        if adj.saturation != 0 {
            attrs.push(("crs:Saturation", format!("{:+}", adj.saturation)));
        } else {
            remove_attrs.push("crs:Saturation");
        }
        if adj.highlights != 0 {
            attrs.push(("crs:Highlights2012", format!("{:+}", adj.highlights)));
        } else {
            remove_attrs.push("crs:Highlights2012");
        }
        if adj.shadows != 0 {
            attrs.push(("crs:Shadows2012", format!("{:+}", adj.shadows)));
        } else {
            remove_attrs.push("crs:Shadows2012");
        }
        if adj.temperature != 0 {
            attrs.push((
                "crs:IncrementalTemperature",
                format!("{:+}", adj.temperature),
            ));
        } else {
            remove_attrs.push("crs:IncrementalTemperature");
        }
        if adj.tint != 0 {
            attrs.push(("crs:IncrementalTint", format!("{:+}", adj.tint)));
        } else {
            remove_attrs.push("crs:IncrementalTint");
        }

        if has_crs_crop_geometry(&adj.crop) {
            let c = adj.crop.sanitized();
            let norm = |v: f32| if v.abs() < 1e-6 { 0.0 } else { v };
            attrs.push(("crs:HasCrop", "True".to_string()));
            attrs.push(("crs:CropLeft", format!("{:.6}", norm(c.left))));
            attrs.push(("crs:CropTop", format!("{:.6}", norm(c.top))));
            attrs.push(("crs:CropRight", format!("{:.6}", norm(c.right))));
            attrs.push(("crs:CropBottom", format!("{:.6}", norm(c.bottom))));
            attrs.push(("crs:CropAngle", format!("{:.6}", norm(c.angle))));
            attrs.push(("crs:CropConstrainToWarp", "0".to_string()));
        } else {
            remove_attrs.extend_from_slice(&MANAGED_CROP_CRS_ATTRS);
        }
    }

    let (dc_subjects, lr_hierarchical_subjects) = collect_subjects(item, options);
    let need_dc = !dc_subjects.is_empty();
    let need_lr = !lr_hierarchical_subjects.is_empty();

    ManagedXmpFields {
        attrs,
        remove_attrs,
        clear_reject_rating,
        dc_subjects,
        lr_hierarchical_subjects,
        need_xmp,
        need_xmp_dm,
        need_dc,
        need_lr,
        need_crs,
    }
}

// ============================================================================
// 纯 Rust XML 转义、生成与无损合并
// ============================================================================

/// 过滤 XML 1.0 禁止的控制字符，并对文本节点做标准实体转义。
pub fn xml_escape_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c if is_valid_xml_char(c) => out.push(c),
            _ => {}
        }
    }
    out
}

/// 过滤 XML 1.0 禁止的控制字符，并对双引号属性值做标准实体转义。
pub fn xml_escape_attr(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            '\t' => out.push_str("&#x9;"),
            c if is_valid_xml_char(c) => out.push(c),
            _ => {}
        }
    }
    out
}

fn is_valid_xml_char(c: char) -> bool {
    let n = c as u32;
    matches!(
        n,
        0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
    )
}

/// 反转义 XML 文本/属性值中的预定义实体与数字字符引用。
pub fn xml_unescape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semi) = rest.find(';') else {
            out.push_str(rest);
            return out;
        };
        let entity = &rest[1..semi];
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            s if s.starts_with("#x") || s.starts_with("#X") => {
                if let Ok(code) = u32::from_str_radix(&s[2..], 16)
                    && let Some(ch) = char::from_u32(code)
                {
                    out.push(ch);
                } else {
                    out.push_str(&rest[..=semi]);
                }
            }
            s if s.starts_with('#') => {
                if let Ok(code) = s[1..].parse::<u32>()
                    && let Some(ch) = char::from_u32(code)
                {
                    out.push(ch);
                } else {
                    out.push_str(&rest[..=semi]);
                }
            }
            _ => out.push_str(&rest[..=semi]),
        }
        rest = &rest[semi + 1..];
    }
    out.push_str(rest);
    out
}

fn format_rdf_bag_element(tag: &str, items: &[String]) -> String {
    let mut s = String::new();
    s.push_str("   <");
    s.push_str(tag);
    s.push_str(">\n    <rdf:Bag>\n");
    for item in items {
        s.push_str("     <rdf:li>");
        s.push_str(&xml_escape_text(item));
        s.push_str("</rdf:li>\n");
    }
    s.push_str("    </rdf:Bag>\n   </");
    s.push_str(tag);
    s.push_str(">\n");
    s
}

/// 生成全新标准 Adobe XMP 旁车 UTF-8 XML 字符串。
pub fn build_xmp_xml(item: &XmpExportItem, options: XmpExportOptions) -> String {
    let fields = collect_managed_fields(item, options);
    let mut out = String::with_capacity(1024);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str(XPACKET_BEGIN);
    out.push('\n');
    out.push_str("<x:xmpmeta xmlns:x=\"");
    out.push_str(NS_X);
    out.push_str("\" x:xmptk=\"Photo Tool\">\n");
    out.push_str(" <rdf:RDF xmlns:rdf=\"");
    out.push_str(NS_RDF);
    out.push_str("\">\n");
    out.push_str("  <rdf:Description rdf:about=\"\"");

    if fields.need_xmp {
        out.push_str("\n    xmlns:xmp=\"");
        out.push_str(NS_XMP);
        out.push('"');
    }
    if fields.need_xmp_dm {
        out.push_str("\n    xmlns:xmpDM=\"");
        out.push_str(NS_XMP_DM);
        out.push('"');
    }
    if fields.need_dc {
        out.push_str("\n    xmlns:dc=\"");
        out.push_str(NS_DC);
        out.push('"');
    }
    if fields.need_lr {
        out.push_str("\n    xmlns:lr=\"");
        out.push_str(NS_LR);
        out.push('"');
    }
    if fields.need_crs {
        out.push_str("\n    xmlns:crs=\"");
        out.push_str(NS_CRS);
        out.push('"');
    }

    for (name, val) in &fields.attrs {
        out.push_str("\n    ");
        out.push_str(name);
        out.push_str("=\"");
        out.push_str(&xml_escape_attr(val));
        out.push('"');
    }

    if fields.dc_subjects.is_empty() && fields.lr_hierarchical_subjects.is_empty() {
        out.push_str("/>\n");
    } else {
        out.push_str(">\n");
        if !fields.dc_subjects.is_empty() {
            out.push_str(&format_rdf_bag_element("dc:subject", &fields.dc_subjects));
        }
        if !fields.lr_hierarchical_subjects.is_empty() {
            out.push_str(&format_rdf_bag_element(
                "lr:hierarchicalSubject",
                &fields.lr_hierarchical_subjects,
            ));
        }
        out.push_str("  </rdf:Description>\n");
    }

    out.push_str(" </rdf:RDF>\n");
    out.push_str("</x:xmpmeta>\n");
    out.push_str(XPACKET_END);
    out.push('\n');
    out
}

/// 将受管字段安全合并到已有 `.xmp` XML 中：
/// - 完整保留全部未管理的命名空间声明、属性、注释、其他 `<rdf:Description>` 与子元素
///   （例如 Lightroom `crs:ToneCurvePV2012` / `crs:Clarity2012`、darktable `darktable:history`、
///   `photoshop:*`、`Iptc4xmpCore:*`、`aux:*` 等）；
/// - 合并 `dc:subject` 与 `lr:hierarchicalSubject` 时对已有 `<rdf:li>` 做保序并集去重，不丢失原有标签；
/// - 正确处理自闭合 `<rdf:Description .../>`、单/双引号属性以及子元素形式的旧标量属性（如 `<xmp:Rating>3</xmp:Rating>`）。
pub fn merge_xmp_xml(
    existing_xml: &str,
    item: &XmpExportItem,
    options: XmpExportOptions,
) -> Result<String, String> {
    if has_unclosed_comment(existing_xml) {
        return Err("XML 注释未闭合".to_string());
    }
    let fields = collect_managed_fields(item, options);
    let descs = locate_rdf_descriptions(existing_xml)?;

    // 计算每个 Description 真正可见的开放祖先 xmlns（通过标签栈排除已闭合的同级节点）
    let ancestor_xmlns_per_desc: Vec<HashSet<String>> = descs
        .iter()
        .map(|desc| collect_declared_xmlns_in_region(&existing_xml[..desc.open_start]))
        .collect();

    // 1. 解析全部 <rdf:Description> 属性（XMP 允许同一 subject 分散在多个节点）
    let mut attr_lists: Vec<Vec<(String, String)>> = Vec::with_capacity(descs.len());
    for desc in &descs {
        attr_lists.push(parse_tag_attributes(
            &existing_xml[desc.open_start..desc.open_end],
        )?);
    }
    let original_attr_lists = attr_lists.clone();

    let remove_set: HashSet<&str> = fields.remove_attrs.iter().copied().collect();
    for attrs in &mut attr_lists {
        if fields.clear_reject_rating {
            attrs.retain(|(k, v)| !(k == "xmp:Rating" && v.trim() == "-1"));
        }
        if !remove_set.is_empty() {
            attrs.retain(|(k, _)| !remove_set.contains(k.as_str()));
        }
    }

    // 受管标量：原地更新首次出现的节点，清除其他节点中的重复项；不存在时写入第一个节点
    for (name, val) in &fields.attrs {
        if let Some(idx) = attr_lists
            .iter()
            .position(|attrs| attrs.iter().any(|(k, _)| k == name))
        {
            if let Some((_, existing_val)) = attr_lists[idx].iter_mut().find(|(k, _)| k == name) {
                *existing_val = val.clone();
            }
            for (j, attrs) in attr_lists.iter_mut().enumerate() {
                if j != idx {
                    attrs.retain(|(k, _)| k != name);
                }
            }
        } else {
            attr_lists[0].push(((*name).to_string(), val.clone()));
        }
    }

    let ensure_xmlns =
        |attrs: &mut Vec<(String, String)>, ancestor: &HashSet<String>, prefix: &str, uri: &str| {
            let attr_name = format!("xmlns:{prefix}");
            if ancestor.contains(prefix) || attrs.iter().any(|(k, _)| k == &attr_name) {
                return;
            }
            // 插在所有 xmlns:* 声明末尾、普通属性之前
            let insert_pos = attrs
                .iter()
                .rposition(|(k, _)| k == "rdf:about" || k.starts_with("xmlns:"))
                .map(|i| i + 1)
                .unwrap_or(0);
            attrs.insert(insert_pos, (attr_name, uri.to_string()));
        };

    for (idx, attrs) in attr_lists.iter_mut().enumerate() {
        let ancestor = &ancestor_xmlns_per_desc[idx];
        let used_xmp = attrs.iter().any(|(k, _)| k.starts_with("xmp:"));
        let used_xmp_dm = attrs.iter().any(|(k, _)| k.starts_with("xmpDM:"));
        let used_dc = attrs.iter().any(|(k, _)| k.starts_with("dc:"));
        let used_lr = attrs.iter().any(|(k, _)| k.starts_with("lr:"));
        let used_crs = attrs.iter().any(|(k, _)| k.starts_with("crs:"));
        if (idx == 0 && fields.need_xmp) || used_xmp {
            ensure_xmlns(attrs, ancestor, "xmp", NS_XMP);
        }
        if (idx == 0 && fields.need_xmp_dm) || used_xmp_dm {
            ensure_xmlns(attrs, ancestor, "xmpDM", NS_XMP_DM);
        }
        if (idx == 0 && fields.need_dc) || used_dc {
            ensure_xmlns(attrs, ancestor, "dc", NS_DC);
        }
        if (idx == 0 && fields.need_lr) || used_lr {
            ensure_xmlns(attrs, ancestor, "lr", NS_LR);
        }
        if (idx == 0 && fields.need_crs) || used_crs {
            ensure_xmlns(attrs, ancestor, "crs", NS_CRS);
        }
    }

    // 2. 扫描每个 body 内的顶层子元素：
    //    - 合并全部节点的 <dc:subject> / <lr:hierarchicalSubject>
    //    - 清理与本次写入或清除属性冲突的旧子元素形式标量（避免属性 + 子元素双份冲突）
    //    - 其余子元素、注释、文本原样逐字节保留
    let managed_scalar_names: HashSet<&str> = fields
        .attrs
        .iter()
        .map(|(k, _)| *k)
        .chain(fields.remove_attrs.iter().copied())
        .collect();
    let mut existing_dc: Vec<String> = Vec::new();
    let mut existing_lr: Vec<String> = Vec::new();
    let mut body_infos: Vec<(String, bool)> = Vec::with_capacity(descs.len());

    for desc in &descs {
        let mut preserved_body = String::new();
        let mut removed_any = false;
        if let Some((body_start, body_end)) = desc.body_span {
            let body = &existing_xml[body_start..body_end];
            let children = scan_top_level_elements(body);
            let mut cursor = 0usize;
            for child in children {
                let is_dc = child.name == "dc:subject" && !fields.dc_subjects.is_empty();
                let is_lr = child.name == "lr:hierarchicalSubject"
                    && !fields.lr_hierarchical_subjects.is_empty();
                let is_replaced_scalar = managed_scalar_names.contains(child.name.as_str())
                    || (fields.clear_reject_rating
                        && child.name == "xmp:Rating"
                        && extract_inner_text(&body[child.start..child.end]).trim() == "-1");

                if is_dc || is_lr || is_replaced_scalar {
                    removed_any = true;
                    // 吞掉前导空白行（最多回退到上一个换行符之后），避免留下多余空行
                    let keep_end = trim_trailing_indent(&body[cursor..child.start]);
                    preserved_body.push_str(&body[cursor..cursor + keep_end]);
                    if is_dc {
                        extract_rdf_li_values(&body[child.start..child.end], &mut existing_dc);
                    } else if is_lr {
                        extract_rdf_li_values(&body[child.start..child.end], &mut existing_lr);
                    }
                    cursor = skip_one_newline(body, child.end);
                }
            }
            preserved_body.push_str(&body[cursor..]);
        }
        body_infos.push((preserved_body, removed_any));
    }

    let merged_dc = union_preserving_order(existing_dc, &fields.dc_subjects);
    let merged_lr = union_preserving_order(existing_lr, &fields.lr_hierarchical_subjects);

    // 3. 逐个重建 <rdf:Description>：未变化的后续节点逐字节保留，合并后的关键词袋写入第一个节点
    let mut rebuilt = String::with_capacity(existing_xml.len() + 512);
    let mut cursor = 0usize;
    for (idx, desc) in descs.iter().enumerate() {
        rebuilt.push_str(&existing_xml[cursor..desc.open_start]);
        let (preserved_body, removed_any) = &body_infos[idx];
        let is_first = idx == 0;
        let attrs_changed = attr_lists[idx] != original_attr_lists[idx];
        if !is_first && !attrs_changed && !*removed_any {
            rebuilt.push_str(&existing_xml[desc.open_start..desc.close_end]);
            cursor = desc.close_end;
            continue;
        }

        let mut node = String::new();
        node.push_str("<rdf:Description");
        for (attr_idx, (k, v)) in attr_lists[idx].iter().enumerate() {
            if attr_idx == 0 && k == "rdf:about" {
                node.push(' ');
            } else {
                node.push_str("\n    ");
            }
            node.push_str(k);
            node.push_str("=\"");
            node.push_str(&xml_escape_attr(v));
            node.push('"');
        }

        let has_preserved_content = !preserved_body.trim().is_empty();
        let has_bags = is_first && (!merged_dc.is_empty() || !merged_lr.is_empty());

        if !has_preserved_content && !has_bags {
            node.push_str("/>");
        } else {
            node.push_str(">\n");
            if has_preserved_content {
                let trimmed = preserved_body
                    .trim_start_matches(['\r', '\n'])
                    .trim_end_matches([' ', '\t', '\r', '\n']);
                node.push_str(trimmed);
                node.push('\n');
            }
            if has_bags {
                if !merged_dc.is_empty() {
                    node.push_str(&format_rdf_bag_element("dc:subject", &merged_dc));
                }
                if !merged_lr.is_empty() {
                    node.push_str(&format_rdf_bag_element(
                        "lr:hierarchicalSubject",
                        &merged_lr,
                    ));
                }
            }
            node.push_str("  </rdf:Description>");
        }
        rebuilt.push_str(&node);
        cursor = desc.close_end;
    }
    rebuilt.push_str(&existing_xml[cursor..]);
    Ok(rewrite_xml_decl_utf16_to_utf8(&rebuilt))
}

fn union_preserving_order(mut base: Vec<String>, additions: &[String]) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for item in base.drain(..).chain(additions.iter().cloned()) {
        let trimmed = item.trim().to_string();
        if !trimmed.is_empty() && seen.insert(trimmed.clone()) {
            out.push(trimmed);
        }
    }
    out
}

fn trim_trailing_indent(slice: &str) -> usize {
    let bytes = slice.as_bytes();
    let mut end = bytes.len();
    while end > 0 && matches!(bytes[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    end
}

fn skip_one_newline(s: &str, mut pos: usize) -> usize {
    let bytes = s.as_bytes();
    if pos < bytes.len() && bytes[pos] == b'\r' {
        pos += 1;
    }
    if pos < bytes.len() && bytes[pos] == b'\n' {
        pos += 1;
    }
    pos
}

struct RdfDescriptionSpan {
    open_start: usize,
    open_end: usize,
    body_span: Option<(usize, usize)>,
    close_end: usize,
}

#[derive(Debug)]
struct ElementSpan {
    name: String,
    start: usize,
    end: usize,
}

/// 跳过 XML 注释、PI、CDATA；从 `<tag ...>` 的 `<` 起扫描到配对的 `>`（跳过引号内内容）。
fn find_tag_close(s: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = start + 1;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

fn skip_non_element_markup(s: &str, i: usize) -> Option<usize> {
    let rest = &s[i..];
    if rest.starts_with("<!--") {
        return Some(
            rest.find("-->")
                .map(|close| i + close + 3)
                .unwrap_or(s.len()),
        );
    }
    if rest.starts_with("<![CDATA[") {
        return Some(
            rest.find("]]>")
                .map(|close| i + close + 3)
                .unwrap_or(s.len()),
        );
    }
    if rest.starts_with("<?") {
        return Some(
            rest.find("?>")
                .map(|close| i + close + 2)
                .unwrap_or(s.len()),
        );
    }
    if rest.starts_with("<!") {
        return Some(find_tag_close(s, i).unwrap_or(s.len()));
    }
    None
}

/// 检查是否存在未闭合的 `<!-- ... -->` 注释，避免把注释内容误当作元素解析。
/// 正确跳过引号属性值、CDATA 与处理指令中的 `<!--` 字面量。
fn has_unclosed_comment(xml: &str) -> bool {
    let bytes = xml.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(rel_lt) = xml[i..].find('<') else {
            break;
        };
        i += rel_lt;
        let rest = &xml[i..];
        if rest.starts_with("<!--") {
            let Some(close) = rest[4..].find("-->") else {
                return true;
            };
            i += 4 + close + 3;
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            match rest[9..].find("]]>") {
                Some(close) => i += 9 + close + 3,
                None => break,
            }
            continue;
        }
        if rest.starts_with("<?") {
            match rest[2..].find("?>") {
                Some(close) => i += 2 + close + 2,
                None => break,
            }
            continue;
        }
        match find_tag_close(xml, i) {
            Some(end) => i = end,
            None => break,
        }
    }
    false
}

fn read_tag_name(s: &str, name_start: usize) -> (&str, usize) {
    let bytes = s.as_bytes();
    let mut end = name_start;
    while end < bytes.len()
        && !bytes[end].is_ascii_whitespace()
        && bytes[end] != b'>'
        && bytes[end] != b'/'
    {
        end += 1;
    }
    (&s[name_start..end], end)
}

fn is_self_closing_tag(tag_slice: &str) -> bool {
    tag_slice.trim_end().ends_with("/>")
}

fn locate_rdf_descriptions(xml: &str) -> Result<Vec<RdfDescriptionSpan>, String> {
    let bytes = xml.as_bytes();
    let mut i = 0usize;
    let mut out = Vec::new();
    while i < bytes.len() {
        let Some(rel_lt) = xml[i..].find('<') else {
            break;
        };
        i += rel_lt;
        if let Some(next) = skip_non_element_markup(xml, i) {
            i = next;
            continue;
        }
        if xml[i..].starts_with("</") {
            let Some(close) = find_tag_close(xml, i) else {
                return Err("未闭合的结束标签".to_string());
            };
            i = close;
            continue;
        }
        let (name, _) = read_tag_name(xml, i + 1);
        let Some(open_end) = find_tag_close(xml, i) else {
            return Err(format!("未闭合的标签 <{name}"));
        };
        if name == "rdf:Description" {
            if is_self_closing_tag(&xml[i..open_end]) {
                out.push(RdfDescriptionSpan {
                    open_start: i,
                    open_end,
                    body_span: None,
                    close_end: open_end,
                });
                i = open_end;
                continue;
            }
            // 找到匹配的 </rdf:Description>（支持嵌套）
            let mut depth = 1usize;
            let mut cur = open_end;
            let mut closed = false;
            while cur < bytes.len() {
                let Some(next_rel) = xml[cur..].find('<') else {
                    return Err("缺少 </rdf:Description> 结束标签".to_string());
                };
                cur += next_rel;
                if let Some(after) = skip_non_element_markup(xml, cur) {
                    cur = after;
                    continue;
                }
                if xml[cur..].starts_with("</") {
                    let (close_name, _) = read_tag_name(xml, cur + 2);
                    let Some(tag_end) = find_tag_close(xml, cur) else {
                        return Err("未闭合的结束标签".to_string());
                    };
                    if close_name == "rdf:Description" {
                        depth -= 1;
                        if depth == 0 {
                            out.push(RdfDescriptionSpan {
                                open_start: i,
                                open_end,
                                body_span: Some((open_end, cur)),
                                close_end: tag_end,
                            });
                            i = tag_end;
                            closed = true;
                            break;
                        }
                    }
                    cur = tag_end;
                } else {
                    let (inner_name, _) = read_tag_name(xml, cur + 1);
                    let Some(tag_end) = find_tag_close(xml, cur) else {
                        return Err(format!("未闭合的标签 <{inner_name}"));
                    };
                    if inner_name == "rdf:Description" && !is_self_closing_tag(&xml[cur..tag_end]) {
                        depth += 1;
                    }
                    cur = tag_end;
                }
            }
            if !closed {
                return Err("缺少 </rdf:Description> 结束标签".to_string());
            }
            continue;
        }
        i = open_end;
    }
    if out.is_empty() {
        Err("未找到 <rdf:Description> 节点".to_string())
    } else {
        Ok(out)
    }
}

/// 扫描 `region` 中在末尾仍处于打开状态的祖先标签，仅收集真正处于作用域内的 `xmlns:*` 前缀。
fn collect_declared_xmlns_in_region(region: &str) -> HashSet<String> {
    let mut stack: Vec<(String, Vec<String>)> = Vec::new();
    let bytes = region.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(rel_lt) = region[i..].find('<') else {
            break;
        };
        i += rel_lt;
        if let Some(next) = skip_non_element_markup(region, i) {
            i = next;
            continue;
        }
        let Some(end) = find_tag_close(region, i) else {
            break;
        };
        let tag_slice = &region[i..end];
        if tag_slice.starts_with("</") {
            let (close_name, _) = read_tag_name(region, i + 2);
            if let Some(pos) = stack.iter().rposition(|(name, _)| name == close_name) {
                stack.truncate(pos);
            }
        } else if !is_self_closing_tag(tag_slice) {
            let (open_name, _) = read_tag_name(region, i + 1);
            let mut prefixes = Vec::new();
            if let Ok(attrs) = parse_tag_attributes(tag_slice) {
                for (k, _) in attrs {
                    if let Some(prefix) = k.strip_prefix("xmlns:") {
                        prefixes.push(prefix.to_string());
                    }
                }
            }
            stack.push((open_name.to_string(), prefixes));
        }
        i = end;
    }
    let mut declared = HashSet::new();
    for (_, prefixes) in stack {
        declared.extend(prefixes);
    }
    declared
}

/// 解析 `<tagName attr1="v1" attr2='v2' ...>` 中的全部属性（保持原顺序并反转义值）。
fn parse_tag_attributes(open_tag: &str) -> Result<Vec<(String, String)>, String> {
    let inner = open_tag
        .strip_prefix('<')
        .ok_or_else(|| "标签未以 '<' 开头".to_string())?;
    let inner = inner
        .strip_suffix("/>")
        .or_else(|| inner.strip_suffix('>'))
        .ok_or_else(|| "标签未以 '>' 结束".to_string())?;

    let (_, mut i) = read_tag_name(inner, 0);
    let bytes = inner.as_bytes();
    let mut attrs = Vec::new();

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let name = inner[name_start..i].to_string();
        if name.is_empty() {
            return Err("属性名为空".to_string());
        }
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            return Err(format!("属性 {name} 缺少 '='"));
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || (bytes[i] != b'"' && bytes[i] != b'\'') {
            return Err(format!("属性 {name} 缺少引号"));
        }
        let quote = bytes[i];
        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        if i >= bytes.len() {
            return Err(format!("属性 {name} 引号未闭合"));
        }
        let val = xml_unescape(&inner[val_start..i]);
        i += 1;
        attrs.push((name, val));
    }

    Ok(attrs)
}

/// 扫描一段 XML 正文中的顶层子元素（跳过注释/PI/CDATA，正确跟踪嵌套深度）。
fn scan_top_level_elements(body: &str) -> Vec<ElementSpan> {
    let bytes = body.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        let Some(rel_lt) = body[i..].find('<') else {
            break;
        };
        i += rel_lt;
        if let Some(after) = skip_non_element_markup(body, i) {
            i = after;
            continue;
        }
        if body[i..].starts_with("</") {
            let Some(end) = find_tag_close(body, i) else {
                break;
            };
            i = end;
            continue;
        }
        let elem_start = i;
        let (name, _) = read_tag_name(body, i + 1);
        let Some(open_end) = find_tag_close(body, i) else {
            break;
        };
        if is_self_closing_tag(&body[elem_start..open_end]) {
            out.push(ElementSpan {
                name: name.to_string(),
                start: elem_start,
                end: open_end,
            });
            i = open_end;
            continue;
        }
        let mut depth = 1usize;
        let mut cur = open_end;
        let mut matched_end = None;
        while cur < bytes.len() {
            let Some(next_rel) = body[cur..].find('<') else {
                break;
            };
            cur += next_rel;
            if let Some(after) = skip_non_element_markup(body, cur) {
                cur = after;
                continue;
            }
            if body[cur..].starts_with("</") {
                let (close_name, _) = read_tag_name(body, cur + 2);
                let Some(tag_end) = find_tag_close(body, cur) else {
                    break;
                };
                if close_name == name {
                    depth -= 1;
                    if depth == 0 {
                        matched_end = Some(tag_end);
                        break;
                    }
                }
                cur = tag_end;
            } else {
                let (inner_name, _) = read_tag_name(body, cur + 1);
                let Some(tag_end) = find_tag_close(body, cur) else {
                    break;
                };
                if inner_name == name && !is_self_closing_tag(&body[cur..tag_end]) {
                    depth += 1;
                }
                cur = tag_end;
            }
        }
        if let Some(elem_end) = matched_end {
            out.push(ElementSpan {
                name: name.to_string(),
                start: elem_start,
                end: elem_end,
            });
            i = elem_end;
        } else {
            break;
        }
    }

    out
}

fn extract_inner_text(element_xml: &str) -> String {
    let Some(open_end) = find_tag_close(element_xml, 0) else {
        return String::new();
    };
    if is_self_closing_tag(&element_xml[..open_end]) {
        return String::new();
    }
    let Some(close_start) = element_xml.rfind("</") else {
        return String::new();
    };
    if close_start < open_end {
        return String::new();
    }
    xml_unescape(&element_xml[open_end..close_start])
}

/// 提取 `<dc:subject>` / `<lr:hierarchicalSubject>` 内部所有 `<rdf:li>...</rdf:li>` 的文本值。
fn extract_rdf_li_values(fragment: &str, out: &mut Vec<String>) {
    let bytes = fragment.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(rel_lt) = fragment[i..].find('<') else {
            break;
        };
        i += rel_lt;
        if let Some(after) = skip_non_element_markup(fragment, i) {
            i = after;
            continue;
        }
        if fragment[i..].starts_with("</") {
            let Some(end) = find_tag_close(fragment, i) else {
                break;
            };
            i = end;
            continue;
        }
        let (name, _) = read_tag_name(fragment, i + 1);
        let Some(open_end) = find_tag_close(fragment, i) else {
            break;
        };
        if name == "rdf:li" {
            if is_self_closing_tag(&fragment[i..open_end]) {
                i = open_end;
                continue;
            }
            if let Some(rel_close) = fragment[open_end..].find("</rdf:li>") {
                let text = xml_unescape(&fragment[open_end..open_end + rel_close]);
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_string());
                }
                i = open_end + rel_close + "</rdf:li>".len();
                continue;
            }
        }
        i = open_end;
    }
}

// ============================================================================
// 外部编辑器启动器（跨平台：自定义路径或系统默认打开）
// ============================================================================

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetOs {
    Linux,
    MacOs,
    Windows,
}

impl TargetOs {
    fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
        {
            Self::Linux
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LaunchCommand {
    Spawn {
        program: OsString,
        args: Vec<OsString>,
    },
    /// Windows 默认关联程序：直接调用 ShellExecuteW，不经过 cmd/shell，避免路径与参数注入。
    WindowsShellOpen { path: PathBuf },
}

/// 去掉用户粘贴路径时可能附带的外层匹配引号（`"..."` 或 `'...'`）。
fn normalize_editor_path(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed)
        .trim();
    if unquoted.is_empty() {
        None
    } else {
        Some(unquoted.to_string())
    }
}

/// 构造跨平台外部编辑器启动命令序列（纯函数，支持在 Linux 单测中覆盖三大平台）。
fn plan_external_editor_launches(
    paths: &[PathBuf],
    configured_editor: Option<&str>,
    os: TargetOs,
) -> Vec<LaunchCommand> {
    if paths.is_empty() {
        return Vec::new();
    }
    match (normalize_editor_path(configured_editor), os) {
        // macOS `.app` 应用包必须通过 `open -a <App.app> <files...>` 启动
        (Some(editor), TargetOs::MacOs) if editor.to_ascii_lowercase().ends_with(".app") => {
            let mut args = vec![OsString::from("-a"), OsString::from(editor)];
            args.extend(paths.iter().map(|p| p.as_os_str().to_os_string()));
            vec![LaunchCommand::Spawn {
                program: OsString::from("open"),
                args,
            }]
        }
        // 自定义可执行文件路径：一次传入所有选中照片
        (Some(editor), _) => vec![LaunchCommand::Spawn {
            program: OsString::from(editor),
            args: paths.iter().map(|p| p.as_os_str().to_os_string()).collect(),
        }],
        // 系统默认应用：macOS `open` 支持多文件一次传入
        (None, TargetOs::MacOs) => vec![LaunchCommand::Spawn {
            program: OsString::from("open"),
            args: paths.iter().map(|p| p.as_os_str().to_os_string()).collect(),
        }],
        // 系统默认应用：Windows 逐文件走 ShellExecuteW 触发默认关联程序（不经过 cmd/shell）
        (None, TargetOs::Windows) => paths
            .iter()
            .map(|p| LaunchCommand::WindowsShellOpen { path: p.clone() })
            .collect(),
        // 系统默认应用：Linux `xdg-open` 仅接受单个路径参数，必须逐文件拉起
        (None, TargetOs::Linux) => paths
            .iter()
            .map(|p| LaunchCommand::Spawn {
                program: OsString::from("xdg-open"),
                args: vec![p.as_os_str().to_os_string()],
            })
            .collect(),
    }
}

/// 在外部编辑器中打开一张或多张照片（非阻塞拉起）。
///
/// - `configured_editor` 为非空路径时直接启动该程序（macOS `.app` 自动走 `open -a`）；
/// - `configured_editor` 为 `None` 或空白时回退操作系统默认应用打开（Linux `xdg-open` /
///   macOS `open` / Windows `ShellExecuteW`）。
pub fn open_in_external_editor(
    paths: &[PathBuf],
    configured_editor: Option<&str>,
) -> Result<(), XmpExportError> {
    if paths.is_empty() {
        return Err(XmpExportError::NoFilesToOpen);
    }
    if paths.len() > MAX_OPEN_EDITOR_FILES {
        return Err(XmpExportError::TooManyFiles {
            count: paths.len(),
            max: MAX_OPEN_EDITOR_FILES,
        });
    }
    for path in paths {
        if !path.is_file() {
            return Err(if path.exists() {
                XmpExportError::InvalidPhotoPath(path.clone())
            } else {
                XmpExportError::SourceNotFound(path.clone())
            });
        }
    }

    let commands = plan_external_editor_launches(paths, configured_editor, TargetOs::current());
    for launch in commands {
        match launch {
            LaunchCommand::Spawn { program, args } => {
                let mut cmd = Command::new(&program);
                cmd.args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let mut child = cmd.spawn().map_err(|err| XmpExportError::LaunchFailed {
                    program: program.to_string_lossy().to_string(),
                    message: err.to_string(),
                })?;
                // Unix 上由后台线程 wait 回收子进程，避免长时间运行的应用积累僵尸进程。
                #[cfg(unix)]
                {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                }
                #[cfg(not(unix))]
                {
                    let _ = &mut child;
                }
            }
            LaunchCommand::WindowsShellOpen { path } => {
                windows_shell_open(&path).map_err(|message| XmpExportError::LaunchFailed {
                    program: path.to_string_lossy().to_string(),
                    message,
                })?;
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn windows_shell_open(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut core::ffi::c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> *mut core::ffi::c_void;
    }
    let clean_path: PathBuf = {
        let raw = path.to_string_lossy();
        if let Some(rest) = raw
            .strip_prefix(r"\\?\UNC\")
            .or_else(|| raw.strip_prefix(r"\\?\unc\"))
        {
            PathBuf::from(format!(r"\\{rest}"))
        } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
            PathBuf::from(rest)
        } else {
            path.to_path_buf()
        }
    };
    let wide_path: Vec<u16> = clean_path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let operation: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
    // SW_SHOWNORMAL = 1
    let handle = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            wide_path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    } as isize;
    if handle <= 32 {
        Err(format!("ShellExecuteW 返回错误码 {handle}"))
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn windows_shell_open(_path: &Path) -> Result<(), String> {
    Err("ShellExecuteW 仅在 Windows 可用".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_domain::{
        BBox, CnLevel, CropParams, RecognitionStatus, SubjectRecognition, SubjectSource,
    };
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Result<Self, std::io::Error> {
            static SEQ: AtomicU64 = AtomicU64::new(1);
            let path = std::env::temp_dir().join(format!(
                "photo-plugin-xmp-test-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path)?;
            Ok(Self(path))
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    /// 严格校验 XML 1.0 基本良构性：标签严格配对、无重复属性、命名空间前缀均有声明、无未转义控制字符。
    fn assert_well_formed_xml(xml: &str) {
        assert!(xml.chars().all(is_valid_xml_char), "XML 包含非法控制字符");
        let bytes = xml.as_bytes();
        let mut i = 0usize;
        let mut stack: Vec<(String, HashSet<String>)> = Vec::new();
        let mut saw_root = false;

        while i < bytes.len() {
            let Some(rel_lt) = xml[i..].find('<') else {
                break;
            };
            // 检查文本节点中不存在裸 '&'（排除合法实体）或 '>'
            let text_chunk = &xml[i..i + rel_lt];
            assert_valid_entities(text_chunk);
            i += rel_lt;

            if let Some(after) = skip_non_element_markup(xml, i) {
                i = after;
                continue;
            }
            if xml[i..].starts_with("</") {
                let (close_name, _) = read_tag_name(xml, i + 2);
                let end = find_tag_close(xml, i).expect("结束标签未闭合");
                let (open_name, _) = stack.pop().expect("多余的结束标签");
                assert_eq!(open_name, close_name, "标签未正确配对");
                i = end;
                continue;
            }

            let (name, _) = read_tag_name(xml, i + 1);
            assert!(!name.is_empty(), "空标签名");
            let end = find_tag_close(xml, i).expect("开始标签未闭合");
            let tag_slice = &xml[i..end];
            let attrs = parse_tag_attributes(tag_slice).expect("标签属性语法错误");

            // 不允许同一元素出现重复属性
            let mut attr_names = HashSet::new();
            let mut ns_scope = stack.last().map(|(_, ns)| ns.clone()).unwrap_or_default();
            for (k, _) in &attrs {
                assert!(
                    attr_names.insert(k.clone()),
                    "元素 <{name}> 出现重复属性: {k}\n{xml}"
                );
                if let Some(prefix) = k.strip_prefix("xmlns:") {
                    ns_scope.insert(prefix.to_string());
                }
            }
            // 元素与属性的命名空间前缀必须已在当前或祖先作用域声明
            if let Some((prefix, _)) = name.split_once(':') {
                assert!(
                    prefix == "xml" || ns_scope.contains(prefix),
                    "元素 <{name}> 使用了未声明的命名空间前缀 {prefix}\n{xml}"
                );
            }
            for (k, _) in &attrs {
                if let Some((prefix, _)) = k.split_once(':') {
                    assert!(
                        prefix == "xmlns" || prefix == "xml" || ns_scope.contains(prefix),
                        "属性 {k} 使用了未声明的命名空间前缀 {prefix}\n{xml}"
                    );
                }
            }

            if stack.is_empty() {
                assert!(!saw_root, "存在多个根元素");
                saw_root = true;
            }
            if !is_self_closing_tag(tag_slice) {
                stack.push((name.to_string(), ns_scope));
            }
            i = end;
        }
        assert!(saw_root, "缺少根元素");
        assert!(stack.is_empty(), "存在未闭合标签: {stack:?}");
    }

    fn assert_valid_entities(text: &str) {
        let mut rest = text;
        while let Some(pos) = rest.find('&') {
            rest = &rest[pos + 1..];
            let semi = rest.find(';').expect("文本中出现未转义的 '&'");
            let ent = &rest[..semi];
            let ok = matches!(ent, "amp" | "lt" | "gt" | "quot" | "apos")
                || ent
                    .strip_prefix("#x")
                    .or_else(|| ent.strip_prefix("#X"))
                    .is_some_and(|h| u32::from_str_radix(h, 16).is_ok())
                || ent
                    .strip_prefix('#')
                    .is_some_and(|d| d.parse::<u32>().is_ok());
            assert!(ok, "非法 XML 实体 &{ent};");
            rest = &rest[semi + 1..];
        }
    }

    fn make_bird_recognition(cn: &str, latin: &str) -> Recognition {
        let taxon = TaxonMatch {
            taxon_id: Some(101),
            cn_name: cn.to_string(),
            latin_name: latin.to_string(),
            cn_level: CnLevel::Species,
            ranks: vec![
                "Animalia".into(),
                "Chordata".into(),
                "Aves".into(),
                "Coraciiformes".into(),
                "Alcedinidae".into(),
                "Alcedo".into(),
                latin.into(),
            ],
        };
        Recognition {
            status: RecognitionStatus::Confirmed,
            taxon: Some(taxon.clone()),
            class_index: Some(12),
            confidence: Some(92.4),
            bbox: Some(BBox::new(0.2, 0.2, 0.7, 0.8)),
            candidates: Vec::new(),
            failure_stage: RecognitionFailureStage::None,
            recognized_at: "2026-12-01T08:00:00Z".into(),
            subjects: vec![SubjectRecognition {
                index: 0,
                bbox: BBox::new(0.2, 0.2, 0.7, 0.8),
                taxon: Some(taxon),
                class_index: Some(12),
                confidence: Some(92.4),
                candidates: Vec::new(),
                failure: RecognitionFailureStage::None,
                source: SubjectSource::Auto,
                verified: true,
                backend: None,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn test_build_xmp_full_metadata_utf8_chinese_and_adjustments() {
        let item = XmpExportItem {
            photo_path: PathBuf::from("/photos/DSC_0001.NEF"),
            rating: Rating::Five,
            color_label: ColorLabel::Green,
            flag: Some(Flag::Pick),
            keywords: vec!["飞版".into(), "湿地".into()],
            auto_tags: vec!["AI觅食".into()],
            recognition: Some(make_bird_recognition("普通翠鸟", "Alcedo atthis")),
            adjustments: Some(AdjustParams {
                exposure: 0.6,
                contrast: 15,
                saturation: -10,
                shadows: 30,
                highlights: -25,
                temperature: 8,
                tint: -4,
                crop: CropParams {
                    left: 0.1,
                    top: 0.15,
                    right: 0.85,
                    bottom: 0.9,
                    angle: 1.5,
                    ..CropParams::default()
                },
            }),
        };

        let xml = build_xmp_xml(
            &item,
            XmpExportOptions {
                include_adjustments: true,
                include_ai_tags: false,
            },
        );
        assert_well_formed_xml(&xml);
        assert!(
            !xml.contains("AI觅食"),
            "默认关闭 include_ai_tags 时不得写出 AI 标签"
        );

        assert!(xml.contains("xmp:Rating=\"5\""));
        assert!(xml.contains("xmp:Label=\"Green\""));
        assert!(xml.contains("xmpDM:pick=\"1\""));
        assert!(xml.contains("xmpDM:good=\"True\""));
        assert!(xml.contains("<rdf:li>普通翠鸟</rdf:li>"));
        assert!(xml.contains("<rdf:li>Alcedo atthis</rdf:li>"));
        assert!(xml.contains("<rdf:li>飞版</rdf:li>"));
        assert!(xml.contains("<rdf:li>湿地</rdf:li>"));
        assert!(xml.contains("<rdf:li>Bird|普通翠鸟|Alcedo atthis</rdf:li>"));
        assert!(xml.contains("crs:ProcessVersion=\"11.0\""));
        assert!(xml.contains("crs:HasSettings=\"True\""));
        assert!(xml.contains("crs:Exposure2012=\"+0.60\""));
        assert!(xml.contains("crs:Contrast2012=\"+15\""));
        assert!(xml.contains("crs:Saturation=\"-10\""));
        assert!(xml.contains("crs:Shadows2012=\"+30\""));
        assert!(xml.contains("crs:Highlights2012=\"-25\""));
        assert!(xml.contains("crs:IncrementalTemperature=\"+8\""));
        assert!(xml.contains("crs:IncrementalTint=\"-4\""));
        assert!(xml.contains("crs:HasCrop=\"True\""));
        assert!(xml.contains("crs:CropLeft=\"0.100000\""));
        assert!(xml.contains("crs:CropTop=\"0.150000\""));
        assert!(xml.contains("crs:CropRight=\"0.850000\""));
        assert!(xml.contains("crs:CropBottom=\"0.900000\""));
        assert!(xml.contains("crs:CropAngle=\"1.500000\""));

        // 关闭 include_adjustments 后不得包含任何 crs:* 字段
        let no_adj = build_xmp_xml(
            &item,
            XmpExportOptions {
                include_adjustments: false,
                include_ai_tags: true,
            },
        );
        assert_well_formed_xml(&no_adj);
        assert!(
            no_adj.contains("<rdf:li>AI觅食</rdf:li>"),
            "开启 include_ai_tags 后应写入 dc:subject"
        );
        assert!(!no_adj.contains("xmlns:crs"));
        assert!(!no_adj.contains("crs:Exposure2012"));
        assert!(!no_adj.contains("crs:HasCrop"));
        assert!(no_adj.contains("xmp:Rating=\"5\""));
        assert!(no_adj.contains("<rdf:li>Bird|普通翠鸟|Alcedo atthis</rdf:li>"));
    }

    #[test]
    fn test_all_color_labels_and_reject_flag_semantics() {
        for (label, expected) in [
            (ColorLabel::Red, "Red"),
            (ColorLabel::Yellow, "Yellow"),
            (ColorLabel::Green, "Green"),
            (ColorLabel::Blue, "Blue"),
            (ColorLabel::Purple, "Purple"),
        ] {
            let item = XmpExportItem {
                color_label: label,
                ..Default::default()
            };
            let xml = build_xmp_xml(&item, XmpExportOptions::default());
            assert_well_formed_xml(&xml);
            assert!(xml.contains(&format!("xmp:Label=\"{expected}\"")));
        }

        // 未评星 + Reject → 同时写 xmp:Rating="-1" 与 xmpDM:pick="-1" / good="False"
        let reject_unrated = XmpExportItem {
            rating: Rating::None,
            flag: Some(Flag::Reject),
            ..Default::default()
        };
        let xml1 = build_xmp_xml(&reject_unrated, XmpExportOptions::default());
        assert_well_formed_xml(&xml1);
        assert!(xml1.contains("xmp:Rating=\"-1\""));
        assert!(xml1.contains("xmpDM:pick=\"-1\""));
        assert!(xml1.contains("xmpDM:good=\"False\""));

        // 已评 3 星 + Reject → 保留 3 星不被 -1 冲掉，同时写 Reject 旗标
        let reject_rated = XmpExportItem {
            rating: Rating::Three,
            flag: Some(Flag::Reject),
            ..Default::default()
        };
        let xml2 = build_xmp_xml(&reject_rated, XmpExportOptions::default());
        assert_well_formed_xml(&xml2);
        assert!(xml2.contains("xmp:Rating=\"3\""));
        assert!(!xml2.contains("xmp:Rating=\"-1\""));
        assert!(xml2.contains("xmpDM:pick=\"-1\""));
        assert!(xml2.contains("xmpDM:good=\"False\""));
    }

    #[test]
    fn test_xml_escaping_and_non_bird_taxonomy_roots() {
        let flower = TaxonMatch {
            taxon_id: None,
            cn_name: "白荷花 & <野莲> \"精品\"".into(),
            latin_name: "Nelumbo 'nucifera'".into(),
            cn_level: CnLevel::Species,
            ranks: vec![
                "Plantae".into(),
                "Tracheophyta".into(),
                "Magnoliopsida".into(),
            ],
        };
        let insect = TaxonMatch {
            taxon_id: None,
            cn_name: "红蜻|雄".into(),
            latin_name: "Crocothemis servilia".into(),
            cn_level: CnLevel::Species,
            ranks: vec!["Animalia".into(), "Arthropoda".into(), "Insecta".into()],
        };
        let rec = Recognition {
            status: RecognitionStatus::Confirmed,
            taxon: Some(flower.clone()),
            class_index: None,
            confidence: Some(80.0),
            bbox: None,
            candidates: Vec::new(),
            failure_stage: RecognitionFailureStage::None,
            recognized_at: String::new(),
            subjects: vec![
                SubjectRecognition {
                    index: 0,
                    bbox: BBox::full(),
                    taxon: Some(flower),
                    class_index: None,
                    confidence: Some(80.0),
                    candidates: Vec::new(),
                    failure: RecognitionFailureStage::None,
                    source: SubjectSource::Auto,
                    verified: false,
                    backend: None,
                },
                SubjectRecognition {
                    index: 1,
                    bbox: BBox::full(),
                    taxon: Some(insect),
                    class_index: None,
                    confidence: Some(75.0),
                    candidates: Vec::new(),
                    failure: RecognitionFailureStage::None,
                    source: SubjectSource::Auto,
                    verified: false,
                    backend: None,
                },
            ],
            ..Default::default()
        };
        let item = XmpExportItem {
            keywords: vec!["A & B <tag>\u{0000}\u{0007}".into()],
            recognition: Some(rec),
            ..Default::default()
        };

        let xml = build_xmp_xml(&item, XmpExportOptions::default());
        assert_well_formed_xml(&xml);
        assert!(xml.contains("白荷花 &amp; &lt;野莲&gt; \"精品\""));
        assert!(xml.contains("Plant|白荷花 &amp; &lt;野莲&gt; \"精品\"|Nelumbo 'nucifera'"));
        assert!(xml.contains("Insect|红蜻/雄|Crocothemis servilia"));
        assert!(xml.contains("<rdf:li>A &amp; B &lt;tag&gt;</rdf:li>"));

        // 校验其他非鸟根与空 ranks 兜底
        assert_eq!(
            taxonomy_root(&TaxonMatch {
                taxon_id: None,
                cn_name: "香菇".into(),
                latin_name: "Lentinula edodes".into(),
                cn_level: CnLevel::Species,
                ranks: vec![
                    "Fungi".into(),
                    "Basidiomycota".into(),
                    "Agaricomycetes".into()
                ],
            }),
            "Fungi"
        );
        assert_eq!(
            taxonomy_root(&TaxonMatch {
                taxon_id: Some(7),
                cn_name: "白鹭".into(),
                latin_name: "Egretta garzetta".into(),
                cn_level: CnLevel::Species,
                ranks: vec![],
            }),
            "Bird"
        );
        assert_eq!(
            taxonomy_root(&TaxonMatch {
                taxon_id: None,
                cn_name: "未知物种".into(),
                latin_name: "Unknown sp.".into(),
                cn_level: CnLevel::Species,
                ranks: vec![],
            }),
            "Wildlife"
        );
    }

    #[test]
    fn test_merge_existing_xmp_preserves_unknown_namespaces_tags_and_merges_keywords() {
        let existing = r#"<?xpacket begin="﻿" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Adobe XMP Core 7.0">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:darktable="http://darktable.sf.net/"
    xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/"
    xmp:Rating="2"
    xmp:CreatorTool="Lightroom Classic 13.5 > Custom"
    crs:Clarity2012="+20"
    crs:Exposure2012="-0.50"
    photoshop:Credit="Bird Photographer"
    darktable:xmp_version="5">
   <!-- 保留用户自定义注释 -->
   <crs:ToneCurvePV2012>
    <rdf:Seq>
     <rdf:li>0, 0</rdf:li>
     <rdf:li>255, 255</rdf:li>
    </rdf:Seq>
   </crs:ToneCurvePV2012>
   <darktable:history>
    <rdf:Seq>
     <rdf:li darktable:operation="filmicrgb"/>
    </rdf:Seq>
   </darktable:history>
   <dc:subject>
    <rdf:Bag>
     <rdf:li>杭州西溪</rdf:li>
     <rdf:li>A &amp; B</rdf:li>
    </rdf:Bag>
   </dc:subject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>
"#;

        let item = XmpExportItem {
            rating: Rating::Five,
            color_label: ColorLabel::Blue,
            flag: Some(Flag::Pick),
            keywords: vec!["A & B".into(), "清晨".into()],
            recognition: Some(make_bird_recognition("普通翠鸟", "Alcedo atthis")),
            adjustments: Some(AdjustParams {
                exposure: 0.9,
                contrast: 10,
                ..AdjustParams::default()
            }),
            ..Default::default()
        };

        let merged = merge_xmp_xml(existing, &item, XmpExportOptions::default()).unwrap();
        assert_well_formed_xml(&merged);

        // 1. 完整保留未管理的命名空间、属性、注释和子元素
        assert!(merged.contains("xmlns:darktable=\"http://darktable.sf.net/\""));
        assert!(merged.contains("xmlns:photoshop=\"http://ns.adobe.com/photoshop/1.0/\""));
        assert!(merged.contains("xmp:CreatorTool=\"Lightroom Classic 13.5 &gt; Custom\""));
        assert!(merged.contains("crs:Clarity2012=\"+20\""));
        assert!(merged.contains("photoshop:Credit=\"Bird Photographer\""));
        assert!(merged.contains("darktable:xmp_version=\"5\""));
        assert!(merged.contains("<!-- 保留用户自定义注释 -->"));
        assert!(merged.contains("<crs:ToneCurvePV2012>"));
        assert!(merged.contains("<rdf:li>255, 255</rdf:li>"));
        assert!(merged.contains("<darktable:history>"));
        assert!(merged.contains("darktable:operation=\"filmicrgb\""));

        // 2. 受管标量字段原地更新，不重复
        assert!(merged.contains("xmp:Rating=\"5\""));
        assert!(!merged.contains("xmp:Rating=\"2\""));
        assert!(merged.contains("xmp:Label=\"Blue\""));
        assert!(merged.contains("xmpDM:pick=\"1\""));
        assert!(merged.contains("xmpDM:good=\"True\""));
        assert!(merged.contains("crs:Exposure2012=\"+0.90\""));
        assert!(!merged.contains("crs:Exposure2012=\"-0.50\""));
        assert!(merged.contains("crs:Contrast2012=\"+10\""));

        // 3. dc:subject 并集去重合并，保留原有关键词且追加新关键词与物种
        assert!(merged.contains("<rdf:li>杭州西溪</rdf:li>"));
        assert_eq!(merged.matches("<rdf:li>A &amp; B</rdf:li>").count(), 1);
        assert!(merged.contains("<rdf:li>普通翠鸟</rdf:li>"));
        assert!(merged.contains("<rdf:li>Alcedo atthis</rdf:li>"));
        assert!(merged.contains("<rdf:li>清晨</rdf:li>"));
        assert!(merged.contains("<rdf:li>Bird|普通翠鸟|Alcedo atthis</rdf:li>"));

        // 4. 严格幂等性：对含保留子元素与注释的合并结果反复合并，字节必须完全一致、不增长空行
        let merged_again = merge_xmp_xml(&merged, &item, XmpExportOptions::default()).unwrap();
        assert_eq!(
            merged_again, merged,
            "二次合并必须字节级幂等，不得追加多余空行"
        );
        let merged_third =
            merge_xmp_xml(&merged_again, &item, XmpExportOptions::default()).unwrap();
        assert_eq!(merged_third, merged, "三次合并同样必须字节级幂等");
    }

    #[test]
    fn test_merge_clears_stale_managed_crs_on_partial_reset_and_crop_reset() {
        let dir = TempDir::new().unwrap();
        let photo = dir.path().join("DSC_0099.NEF");
        std::fs::write(&photo, b"raw-bytes").unwrap();
        let xmp_path = dir.path().join("DSC_0099.xmp");

        // 预置一个含 Lightroom 未管理标签（Clarity2012 + ToneCurvePV2012）的已有 XMP
        std::fs::write(
            &xmp_path,
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
    crs:Clarity2012="+25">
   <crs:ToneCurvePV2012>
    <rdf:Seq>
     <rdf:li>0, 0</rdf:li>
     <rdf:li>255, 255</rdf:li>
    </rdf:Seq>
   </crs:ToneCurvePV2012>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
"#,
        )
        .unwrap();

        // 第一次导出：带曝光 + 对比度 + 裁切
        let item_full = XmpExportItem {
            photo_path: photo.clone(),
            rating: Rating::Five,
            adjustments: Some(AdjustParams {
                exposure: 0.9,
                contrast: 15,
                crop: CropParams {
                    left: 0.1,
                    top: 0.1,
                    right: 0.9,
                    bottom: 0.9,
                    angle: 2.0,
                    ..CropParams::default()
                },
                ..AdjustParams::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            export_xmp_for_item(&item_full, XmpExportOptions::default()).unwrap(),
            XmpFileOutcome::Updated(xmp_path.clone())
        );
        // 紧接着幂等重导应直接 Skipped（即使有保留的 <crs:ToneCurvePV2012>）
        assert_eq!(
            export_xmp_for_item(&item_full, XmpExportOptions::default()).unwrap(),
            XmpFileOutcome::Skipped(xmp_path.clone())
        );

        // 第二次导出：将曝光复位为 0.0 且清空裁切，保留对比度 +15
        let item_partial_reset = XmpExportItem {
            photo_path: photo.clone(),
            rating: Rating::Five,
            adjustments: Some(AdjustParams {
                exposure: 0.0,
                contrast: 15,
                crop: CropParams::default(),
                ..AdjustParams::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            export_xmp_for_item(&item_partial_reset, XmpExportOptions::default()).unwrap(),
            XmpFileOutcome::Updated(xmp_path.clone())
        );
        let after_partial = std::fs::read_to_string(&xmp_path).unwrap();
        assert_well_formed_xml(&after_partial);
        assert!(
            !after_partial.contains("crs:Exposure2012"),
            "复位的曝光应清除"
        );
        assert!(!after_partial.contains("crs:HasCrop"), "复位的裁切应清除");
        assert!(
            !after_partial.contains("crs:CropLeft"),
            "复位的裁切矩形应清除"
        );
        assert!(
            !after_partial.contains("crs:CropAngle"),
            "复位的裁切角度应清除"
        );
        assert!(
            after_partial.contains("crs:Contrast2012=\"+15\""),
            "未复位对比度应保留"
        );
        assert!(
            after_partial.contains("crs:Clarity2012=\"+25\""),
            "Lightroom 未管理属性必须保留"
        );
        assert!(
            after_partial.contains("<crs:ToneCurvePV2012>"),
            "Lightroom 曲线子元素必须保留"
        );

        // 第三次导出：全部调整复位为中性（Some(AdjustParams::default())）→ 清除残留对比度，仍保留 LR 标签
        let item_all_reset = XmpExportItem {
            photo_path: photo,
            adjustments: Some(AdjustParams::default()),
            ..Default::default()
        };
        assert_eq!(
            export_xmp_for_item(&item_all_reset, XmpExportOptions::default()).unwrap(),
            XmpFileOutcome::Updated(xmp_path.clone())
        );
        let after_all = std::fs::read_to_string(&xmp_path).unwrap();
        assert_well_formed_xml(&after_all);
        assert!(
            !after_all.contains("crs:Contrast2012"),
            "全复位后残留对比度应清除"
        );
        assert!(
            after_all.contains("crs:Clarity2012=\"+25\""),
            "Lightroom 未管理属性仍保留"
        );
        assert!(
            after_all.contains("<crs:ToneCurvePV2012>"),
            "Lightroom 曲线子元素仍保留"
        );
        // 再导一次幂等跳过
        assert_eq!(
            export_xmp_for_item(&item_all_reset, XmpExportOptions::default()).unwrap(),
            XmpFileOutcome::Skipped(xmp_path)
        );
    }

    #[test]
    fn test_merge_self_closing_single_quoted_and_child_scalar_element() {
        // 自闭合 + 单引号 + 旧工具用子元素写 <xmp:Rating>-1</xmp:Rating>
        let self_closing = r#"<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><rdf:Description rdf:about='' xmlns:aux='http://ns.adobe.com/exif/1.0/aux/' aux:Lens='RF 100-500mm'/></rdf:RDF></x:xmpmeta>"#;
        let item = XmpExportItem {
            rating: Rating::Four,
            recognition: Some(make_bird_recognition("白鹭", "Egretta garzetta")),
            ..Default::default()
        };
        let merged = merge_xmp_xml(self_closing, &item, XmpExportOptions::default()).unwrap();
        assert_well_formed_xml(&merged);
        assert!(merged.contains("aux:Lens=\"RF 100-500mm\""));
        assert!(merged.contains("xmp:Rating=\"4\""));
        assert!(merged.contains("<rdf:li>Bird|白鹭|Egretta garzetta</rdf:li>"));

        // 旧 XMP 用子元素写 <xmp:Rating>-1</xmp:Rating>，改为 Pick 且无星级后应清除 -1
        let child_scalar = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:aux="http://ns.adobe.com/exif/1.0/aux/">
   <xmp:Rating>-1</xmp:Rating>
   <aux:SerialNumber>123456</aux:SerialNumber>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#;
        let pick_item = XmpExportItem {
            flag: Some(Flag::Pick),
            ..Default::default()
        };
        let merged2 = merge_xmp_xml(child_scalar, &pick_item, XmpExportOptions::default()).unwrap();
        assert_well_formed_xml(&merged2);
        assert!(!merged2.contains("<xmp:Rating>"));
        assert!(!merged2.contains("xmp:Rating=\"-1\""));
        assert!(merged2.contains("xmpDM:pick=\"1\""));
        assert!(merged2.contains("<aux:SerialNumber>123456</aux:SerialNumber>"));
    }

    #[test]
    fn test_export_never_modifies_raw_and_handles_corrupt_existing_xmp() {
        let dir = TempDir::new().unwrap();
        let raw_path = dir.path().join("DSC_0042.NEF");
        let raw_bytes = b"RAW_BINARY_HEADER_DO_NOT_TOUCH_0123456789";
        std::fs::write(&raw_path, raw_bytes).unwrap();

        let item = XmpExportItem {
            photo_path: raw_path.clone(),
            rating: Rating::Five,
            color_label: ColorLabel::Red,
            ..Default::default()
        };
        let first = export_xmp_for_item(&item, XmpExportOptions::default()).unwrap();
        let xmp_path = dir.path().join("DSC_0042.xmp");
        assert_eq!(first, XmpFileOutcome::Written(xmp_path.clone()));
        assert_eq!(std::fs::read(&raw_path).unwrap(), raw_bytes);

        // 幂等重导：内容未变应返回 Skipped
        let second = export_xmp_for_item(&item, XmpExportOptions::default()).unwrap();
        assert_eq!(second, XmpFileOutcome::Skipped(xmp_path.clone()));

        // 更新评分：返回 Updated
        let mut updated_item = item.clone();
        updated_item.rating = Rating::Four;
        let third = export_xmp_for_item(&updated_item, XmpExportOptions::default()).unwrap();
        assert_eq!(third, XmpFileOutcome::Updated(xmp_path.clone()));
        let content = std::fs::read_to_string(&xmp_path).unwrap();
        assert_well_formed_xml(&content);
        assert!(content.contains("xmp:Rating=\"4\""));

        // RAW 源文件字节始终完全未改动
        assert_eq!(std::fs::read(&raw_path).unwrap(), raw_bytes);

        // 损坏的非 XMP 旁车文件：拒绝覆盖并返回明确错误
        let broken = "NOT VALID XMP DATA";
        std::fs::write(&xmp_path, broken).unwrap();
        let err = export_xmp_for_item(&updated_item, XmpExportOptions::default()).unwrap_err();
        assert!(matches!(err, XmpExportError::InvalidExistingXmp { .. }));
        assert_eq!(std::fs::read_to_string(&xmp_path).unwrap(), broken);

        // 拒绝直接对 .xmp 文件自身调用导出
        let bad_item = XmpExportItem {
            photo_path: xmp_path,
            rating: Rating::Five,
            ..Default::default()
        };
        assert!(matches!(
            export_xmp_for_item(&bad_item, XmpExportOptions::default()),
            Err(XmpExportError::InvalidPhotoPath(_))
        ));
    }

    #[test]
    fn test_raw_jpeg_same_stem_siblings_merge_without_clobbering() {
        let dir = TempDir::new().unwrap();
        let jpg = dir.path().join("DSC_1000.JPG");
        let nef = dir.path().join("DSC_1000.NEF");
        std::fs::write(&jpg, b"jpg").unwrap();
        std::fs::write(&nef, b"nef").unwrap();

        let items = vec![
            XmpExportItem {
                photo_path: jpg,
                rating: Rating::Five,
                recognition: Some(make_bird_recognition("红嘴蓝鹊", "Urocissa erythroryncha")),
                ..Default::default()
            },
            // NEF 仅有曝光调整，无评分/物种 → 合并后应同时保留两者
            XmpExportItem {
                photo_path: nef,
                adjustments: Some(AdjustParams {
                    exposure: -0.6,
                    ..AdjustParams::default()
                }),
                ..Default::default()
            },
        ];

        let summary = export_xmp_batch(&items, XmpExportOptions::default(), |_| {});
        assert_eq!(summary.written, 1);
        assert_eq!(summary.updated, 1);
        assert_eq!(summary.failed, 0);

        let xml = std::fs::read_to_string(dir.path().join("DSC_1000.xmp")).unwrap();
        assert_well_formed_xml(&xml);
        assert!(xml.contains("xmp:Rating=\"5\""));
        assert!(xml.contains("<rdf:li>Bird|红嘴蓝鹊|Urocissa erythroryncha</rdf:li>"));
        assert!(xml.contains("crs:Exposure2012=\"-0.60\""));
    }

    #[test]
    fn test_merge_multiple_rdf_descriptions_and_idempotency() {
        let existing = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:aux="http://ns.adobe.com/exif/1.0/aux/"
    xmp:Rating="2"
    aux:Lens="RF 100-500mm">
   <dc:subject>
    <rdf:Bag>
     <rdf:li>杭州</rdf:li>
    </rdf:Bag>
   </dc:subject>
  </rdf:Description>
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:lr="http://ns.adobe.com/lightroom/1.0/"
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
    xmlns:aux="http://ns.adobe.com/exif/1.0/aux/"
    xmp:Rating="3"
    xmp:Label="Red"
    crs:Exposure2012="-0.50"
    aux:SerialNumber="123456">
   <dc:subject>
    <rdf:Bag>
     <rdf:li>旧标签</rdf:li>
    </rdf:Bag>
   </dc:subject>
   <lr:hierarchicalSubject>
    <rdf:Bag>
     <rdf:li>Bird|旧鸟</rdf:li>
    </rdf:Bag>
   </lr:hierarchicalSubject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#;
        let item = XmpExportItem {
            rating: Rating::Five,
            color_label: ColorLabel::Blue,
            flag: Some(Flag::Pick),
            keywords: vec!["清晨".into()],
            recognition: Some(make_bird_recognition("白鹭", "Egretta garzetta")),
            adjustments: Some(AdjustParams {
                exposure: 0.9,
                ..AdjustParams::default()
            }),
            ..Default::default()
        };
        let merged = merge_xmp_xml(existing, &item, XmpExportOptions::default()).unwrap();
        assert_well_formed_xml(&merged);
        assert_eq!(merged.matches("<rdf:Description").count(), 2);
        assert!(merged.contains("xmp:Rating=\"5\""));
        assert!(!merged.contains("xmp:Rating=\"2\""));
        assert!(!merged.contains("xmp:Rating=\"3\""));
        assert!(merged.contains("xmp:Label=\"Blue\""));
        assert!(!merged.contains("xmp:Label=\"Red\""));
        assert!(merged.contains("crs:Exposure2012=\"+0.90\""));
        assert!(!merged.contains("crs:Exposure2012=\"-0.50\""));
        assert!(merged.contains("aux:Lens=\"RF 100-500mm\""));
        assert!(merged.contains("aux:SerialNumber=\"123456\""));
        for value in [
            "杭州",
            "旧标签",
            "清晨",
            "白鹭",
            "Egretta garzetta",
            "Bird|旧鸟",
            "Bird|白鹭|Egretta garzetta",
        ] {
            let needle = format!("<rdf:li>{value}</rdf:li>");
            assert_eq!(
                merged.matches(&needle).count(),
                1,
                "关键词应只出现一次: {value}"
            );
        }
        let again = merge_xmp_xml(&merged, &item, XmpExportOptions::default()).unwrap();
        assert_eq!(again, merged, "多 Description 合并必须字节级幂等");
    }

    #[test]
    fn test_merge_rejects_unclosed_comment_and_reads_utf16_sidecar() {
        let item = XmpExportItem {
            rating: Rating::Five,
            ..Default::default()
        };
        let broken = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><!-- 未闭合注释 <rdf:RDF><rdf:Description rdf:about=""/></rdf:RDF>"#;
        let err = merge_xmp_xml(broken, &item, XmpExportOptions::default()).unwrap_err();
        assert!(err.contains("注释") || err.contains("缺少") || err.contains("未找到"));

        let dir = TempDir::new().unwrap();
        let photo = dir.path().join("DSC_2000.NEF");
        std::fs::write(&photo, b"raw").unwrap();
        let xmp_path = dir.path().join("DSC_2000.xmp");
        let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/" xmp:Rating="2">
   <dc:subject><rdf:Bag><rdf:li>杭州西溪</rdf:li></rdf:Bag></dc:subject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#;
        let mut le = vec![0xFFu8, 0xFE];
        for unit in xml.encode_utf16() {
            le.extend_from_slice(&unit.to_le_bytes());
        }
        std::fs::write(&xmp_path, &le).unwrap();
        let export_item = XmpExportItem {
            photo_path: photo,
            rating: Rating::Four,
            keywords: vec!["清晨".into()],
            ..Default::default()
        };
        assert_eq!(
            export_xmp_for_item(&export_item, XmpExportOptions::default()).unwrap(),
            XmpFileOutcome::Updated(xmp_path.clone())
        );
        let updated = std::fs::read_to_string(&xmp_path).unwrap();
        assert_well_formed_xml(&updated);
        assert!(updated.contains("xmp:Rating=\"4\""));
        assert!(updated.contains("<rdf:li>杭州西溪</rdf:li>"));
        assert!(updated.contains("<rdf:li>清晨</rdf:li>"));

        // 无 BOM UTF-16BE 也能解码
        let mut be = Vec::new();
        for unit in "<x/>".encode_utf16() {
            be.extend_from_slice(&unit.to_be_bytes());
        }
        assert_eq!(decode_xmp_bytes(&be), "<x/>");
    }

    #[test]
    fn test_plan_external_editor_launches_cross_platform() {
        fn spawn_parts(cmd: &LaunchCommand) -> (&OsString, &[OsString]) {
            match cmd {
                LaunchCommand::Spawn { program, args } => (program, args),
                other => panic!("期望直接拉起命令，实际为 {other:?}"),
            }
        }
        let paths = vec![PathBuf::from("/p/a.NEF"), PathBuf::from("/p/b.NEF")];

        // Linux: 默认走 xdg-open（逐文件），自定义编辑器一次传全部文件
        let linux_default = plan_external_editor_launches(&paths, None, TargetOs::Linux);
        assert_eq!(linux_default.len(), 2);
        let (program, args) = spawn_parts(&linux_default[0]);
        assert_eq!(program, "xdg-open");
        assert_eq!(args, &[OsString::from("/p/a.NEF")]);
        assert_eq!(
            spawn_parts(&linux_default[1]).1,
            &[OsString::from("/p/b.NEF")]
        );

        let linux_custom = plan_external_editor_launches(
            &paths,
            Some(" \"/usr/bin/darktable\" "),
            TargetOs::Linux,
        );
        assert_eq!(linux_custom.len(), 1);
        let (program, args) = spawn_parts(&linux_custom[0]);
        assert_eq!(program, "/usr/bin/darktable");
        assert_eq!(args.len(), 2);

        // macOS: `.app` 走 `open -a <App.app> <files...>`，普通二进制直接执行，默认走 `open`
        let mac_app = plan_external_editor_launches(
            &paths,
            Some("/Applications/Adobe Lightroom Classic.app"),
            TargetOs::MacOs,
        );
        assert_eq!(mac_app.len(), 1);
        let (program, args) = spawn_parts(&mac_app[0]);
        assert_eq!(program, "open");
        assert_eq!(
            args,
            [
                OsString::from("-a"),
                OsString::from("/Applications/Adobe Lightroom Classic.app"),
                OsString::from("/p/a.NEF"),
                OsString::from("/p/b.NEF"),
            ]
        );
        let mac_default = plan_external_editor_launches(&paths, Some("   "), TargetOs::MacOs);
        assert_eq!(mac_default.len(), 1);
        let (program, args) = spawn_parts(&mac_default[0]);
        assert_eq!(program, "open");
        assert_eq!(args.len(), 2);

        // Windows: 默认走 ShellExecuteW（不经过 cmd/shell），自定义 `.exe` 直接拉起
        let win_default = plan_external_editor_launches(&paths, None, TargetOs::Windows);
        assert_eq!(win_default.len(), 2);
        assert_eq!(
            win_default,
            vec![
                LaunchCommand::WindowsShellOpen {
                    path: PathBuf::from("/p/a.NEF"),
                },
                LaunchCommand::WindowsShellOpen {
                    path: PathBuf::from("/p/b.NEF"),
                },
            ]
        );
        assert!(
            win_default
                .iter()
                .all(|c| !matches!(c, LaunchCommand::Spawn { program, .. } if program == "cmd"))
        );
        let win_custom = plan_external_editor_launches(
            &paths,
            Some(r#""C:\Program Files\Topaz Photo AI\Topaz Photo AI.exe""#),
            TargetOs::Windows,
        );
        assert_eq!(win_custom.len(), 1);
        let (program, _) = spawn_parts(&win_custom[0]);
        assert_eq!(
            program,
            r"C:\Program Files\Topaz Photo AI\Topaz Photo AI.exe"
        );
    }

    #[test]
    fn test_open_in_external_editor_validation_and_spawn() {
        assert!(matches!(
            open_in_external_editor(&[], None),
            Err(XmpExportError::NoFilesToOpen)
        ));
        assert!(matches!(
            open_in_external_editor(&[PathBuf::from("/nonexistent_photo_12345.NEF")], None),
            Err(XmpExportError::SourceNotFound(_))
        ));

        #[cfg(unix)]
        {
            let dir = TempDir::new().unwrap();
            let photo = dir.path().join("sample.jpg");
            std::fs::write(&photo, b"jpg").unwrap();
            // 使用系统 `true` 验证真实进程拉起路径不阻塞、不报错
            let res = open_in_external_editor(&[photo.clone()], Some("true"));
            assert!(res.is_ok(), "期望拉起 `true` 成功: {res:?}");

            // 不存在的编辑器路径应返回 LaunchFailed
            let err =
                open_in_external_editor(&[photo], Some("/definitely_nonexistent_editor_bin_xyz"))
                    .unwrap_err();
            assert!(matches!(err, XmpExportError::LaunchFailed { .. }));
        }

        // 目录路径不得通过校验（必须 is_file）
        let dir = TempDir::new().unwrap();
        let dir_err =
            open_in_external_editor(&[dir.path().to_path_buf()], Some("true")).unwrap_err();
        assert!(matches!(dir_err, XmpExportError::InvalidPhotoPath(_)));

        // 超出批量上限应被拒绝
        let mut many = Vec::new();
        for idx in 0..=MAX_OPEN_EDITOR_FILES {
            let p = dir.path().join(format!("p_{idx}.jpg"));
            std::fs::write(&p, b"jpg").unwrap();
            many.push(p);
        }
        let cap_err = open_in_external_editor(&many, Some("true")).unwrap_err();
        assert!(matches!(
            cap_err,
            XmpExportError::TooManyFiles { count, max } if count == MAX_OPEN_EDITOR_FILES + 1 && max == MAX_OPEN_EDITOR_FILES
        ));
    }

    #[test]
    fn test_utf16_xml_decl_rewritten_to_utf8_on_export_and_merge() {
        let dir = TempDir::new().unwrap();
        let photo = dir.path().join("DSC_3000.NEF");
        std::fs::write(&photo, b"raw").unwrap();
        let xmp_path = dir.path().join("DSC_3000.xmp");
        let xml_utf16 = r#"<?xml version="1.0" encoding="UTF-16"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="2"/>
 </rdf:RDF>
</x:xmpmeta>"#;
        let mut le = vec![0xFFu8, 0xFE];
        for unit in xml_utf16.encode_utf16() {
            le.extend_from_slice(&unit.to_le_bytes());
        }
        std::fs::write(&xmp_path, &le).unwrap();

        let item = XmpExportItem {
            photo_path: photo,
            rating: Rating::Five,
            ..Default::default()
        };
        assert_eq!(
            export_xmp_for_item(&item, XmpExportOptions::default()).unwrap(),
            XmpFileOutcome::Updated(xmp_path.clone())
        );
        let raw_bytes = std::fs::read(&xmp_path).unwrap();
        let updated = String::from_utf8(raw_bytes).expect("落盘文件必须是有效 UTF-8");
        assert_well_formed_xml(&updated);
        assert!(
            updated.contains(r#"<?xml version="1.0" encoding="UTF-8"?>"#),
            "应将 encoding=\"UTF-16\" 改写为 encoding=\"UTF-8\"，实际：\n{updated}"
        );
        assert!(!updated.to_ascii_lowercase().contains("utf-16"));
        assert!(updated.contains("xmp:Rating=\"5\""));

        // 单引号 + 大小写混合 UTF-16BE 也正确改写
        let be_xml = "<?xml version='1.0' encoding='utf-16be'?><x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><rdf:Description rdf:about=''/></rdf:RDF></x:xmpmeta>";
        let mut be = vec![0xFEu8, 0xFF];
        for unit in be_xml.encode_utf16() {
            be.extend_from_slice(&unit.to_be_bytes());
        }
        let decoded_be = decode_xmp_bytes(&be);
        assert!(decoded_be.starts_with("<?xml version='1.0' encoding='UTF-8'?>"));
    }

    #[test]
    fn test_atomic_write_preserves_existing_file_and_propagates_error_on_commit_failure() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("keep.xmp");
        let original = "<original-xmp-content/>";
        std::fs::write(&target, original).unwrap();

        let err = atomic_write_utf8_with(&target, "<new-xmp-content/>", |_staging, _dst| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "simulated Windows sharing violation",
            ))
        })
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(
            err.to_string()
                .contains("simulated Windows sharing violation")
        );
        // 原始 .xmp 必须逐字节保留，且临时文件已清理
        assert_eq!(std::fs::read_to_string(&target).unwrap(), original);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(leftovers, vec!["keep.xmp"]);
    }

    #[test]
    fn test_has_unclosed_comment_ignores_quoted_attrs_and_cdata() {
        let attr_xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" dc:title="note <!-- not a comment"/>
 </rdf:RDF>
</x:xmpmeta>"#;
        assert!(!has_unclosed_comment(attr_xml));
        let item = XmpExportItem {
            rating: Rating::Four,
            ..Default::default()
        };
        let merged = merge_xmp_xml(attr_xml, &item, XmpExportOptions::default()).unwrap();
        assert!(merged.contains("xmp:Rating=\"4\""));

        let cdata_xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""><custom><![CDATA[ <!-- raw literal ]]></custom></rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#;
        assert!(!has_unclosed_comment(cdata_xml));
        let merged_cdata = merge_xmp_xml(cdata_xml, &item, XmpExportOptions::default()).unwrap();
        assert!(merged_cdata.contains("xmp:Rating=\"4\""));

        assert!(has_unclosed_comment("<x><!-- truly unclosed"));
    }

    #[test]
    fn test_collect_declared_xmlns_ignores_closed_sibling_elements() {
        let existing = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <other:meta xmlns:other="urn:other" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/">
  <other:empty xmlns:dc="http://purl.org/dc/elements/1.1/"/>
 </other:meta>
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""/>
 </rdf:RDF>
</x:xmpmeta>"#;
        let item = XmpExportItem {
            rating: Rating::Five,
            keywords: vec!["湿地".into()],
            adjustments: Some(AdjustParams {
                exposure: 0.5,
                ..AdjustParams::default()
            }),
            ..Default::default()
        };
        let merged = merge_xmp_xml(existing, &item, XmpExportOptions::default()).unwrap();
        assert_well_formed_xml(&merged);
        assert!(merged.contains("xmp:Rating=\"5\""));
        assert!(merged.contains("crs:Exposure2012=\"+0.50\""));
        assert!(merged.contains("<rdf:li>湿地</rdf:li>"));
    }

    #[test]
    fn test_rotation_and_flip_only_edits_do_not_write_full_frame_crop() {
        let rot_only = XmpExportItem {
            adjustments: Some(AdjustParams {
                crop: CropParams {
                    quarter_turns: 1,
                    flip_h: true,
                    ..CropParams::default()
                },
                ..AdjustParams::default()
            }),
            ..Default::default()
        };
        assert!(
            !rot_only.has_exportable_metadata(XmpExportOptions::default()),
            "仅 90° 旋转/镜像且无调色/裁切框时不应产生伪造的 crs 导出"
        );
        let with_rating = XmpExportItem {
            rating: Rating::Three,
            ..rot_only
        };
        let xml = build_xmp_xml(&with_rating, XmpExportOptions::default());
        assert_well_formed_xml(&xml);
        assert!(xml.contains("xmp:Rating=\"3\""));
        assert!(!xml.contains("crs:HasCrop"));
        assert!(!xml.contains("crs:CropLeft"));
        assert!(!xml.contains("crs:HasSettings"));
    }
}
