//! 通用宿主图库服务后端：向进程插件暴露当前目录照片清单与缩略图。
//!
//! 插件通过 `host.library.list` 与 `host.asset.thumbnail` 读取数据；宿主侧不感知具体插件逻辑。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use photo_domain::{
    AdjustParams, CaptureMeta, Flag, ImageFormat, Rating, RecognitionStatus, SourceFile,
    dms_to_decimal,
};
use photo_plugin::{HostLibraryBackend, PluginRegistry};
use serde_json::{Value, json};

use photo_engine::global_db::GlobalDb;

use super::app_state::{AppState, SharedRecognizer, data_root};
use super::engine_ops::plugins::{
    PendingHostAction, PluginLifecycleGate, SharedAudioRecognizer, SubjectMutationRequest,
};
use super::engine_ops::recognize::{
    PendingPersist, persist_recognitions, resolve_with_existing_recognition,
};
use super::engine_ops::rel_path_for_capture;
use super::engine_ops::{QuickIdentifyRequest, run_quick_identify_blocking};

fn normalize_rel_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_string();
    }
    s
}

fn validate_rel_path(raw: &str) -> Result<(), String> {
    photo_plugin::host_services::validate_rel_path(raw)
}

#[derive(Clone)]
struct LibraryPhoto {
    rel_path: String,
    abs_path: PathBuf,
    base_name: String,
    format: ImageFormat,
    is_image: bool,
    date_taken: Option<String>,
    file_size: Option<u64>,
    rating: Rating,
    flag: Option<Flag>,
    taxon_name: Option<String>,
    subjects: Vec<(String, String)>,
    quality_score: Option<f32>,
    subject_sharpness: Option<f32>,
    head_sharpness: Option<f32>,
    aesthetic_score: Option<f32>,
    taxon_bbox: Option<[f32; 4]>,
    is_bird: bool,
    capture: CaptureMeta,
}

impl LibraryPhoto {
    fn to_json(&self) -> Value {
        let subjects: Vec<Value> = self
            .subjects
            .iter()
            .map(|(cn, latin)| json!({ "display_name": cn, "latin_name": latin }))
            .collect();
        json!({
            "rel_path": self.rel_path,
            "base_name": self.base_name,
            "is_image": self.is_image,
            "date_taken": self.date_taken,
            "file_size": self.file_size,
            "rating": rating_to_u8(self.rating),
            "flag": self.flag.map(|f| match f {
                Flag::Pick => "pick",
                Flag::Reject => "reject",
            }),
            "taxon_name": self.taxon_name,
            "subjects": subjects,
            "quality_score": self.quality_score,
            "subject_sharpness": self.subject_sharpness,
            "head_sharpness": self.head_sharpness,
            "aesthetic_score": self.aesthetic_score,
            "taxon_bbox": self.taxon_bbox,
            "is_bird": self.is_bird,
        })
    }

    /// 按需构造单张照片的完整元数据 JSON（不进入每帧快照构建热路径）。
    fn metadata_json(&self, snap: &LibrarySnapshot) -> Value {
        let m = &self.capture;
        let norm_rel = normalize_rel_path(&self.rel_path);
        let adj = snap.folder_db.as_ref().and_then(|db| {
            db.get_adjustments(&norm_rel).ok().flatten().or_else(|| {
                if self.rel_path == norm_rel {
                    None
                } else {
                    db.get_adjustments(&self.rel_path).ok().flatten()
                }
            })
        });
        let xmp = snap
            .folder_db
            .as_ref()
            .and_then(|db| db.get_xmp(&self.abs_path).ok().flatten());
        let rec = snap.folder_db.as_ref().and_then(|db| {
            db.get_recognition(&norm_rel).ok().flatten().or_else(|| {
                if self.rel_path == norm_rel {
                    None
                } else {
                    db.get_recognition(&self.rel_path).ok().flatten()
                }
            })
        });
        let mut rec_by_index: HashMap<u32, &photo_domain::SubjectRecognition> = HashMap::new();
        if let Some(rec) = rec.as_ref() {
            for s in &rec.subjects {
                rec_by_index.insert(s.index, s);
            }
        }
        let subjects: Vec<Value> = m
            .subjects
            .iter()
            .map(|s| {
                let mut obj = serde_json::Map::new();
                obj.insert("display_name".to_string(), json!(s.display_name));
                obj.insert("latin_name".to_string(), json!(s.latin_name));
                let taxon = rec_by_index.get(&s.index).and_then(|rs| rs.taxon.as_ref());
                obj.insert(
                    "ranks".to_string(),
                    json!(taxon.map(|t| t.ranks.clone()).unwrap_or_default()),
                );
                obj.insert(
                    "taxon_id".to_string(),
                    json!(taxon.and_then(|t| t.taxon_id)),
                );
                Value::Object(obj)
            })
            .collect();
        let color_label = match m.color_label {
            photo_domain::ColorLabel::None => None,
            photo_domain::ColorLabel::Red => Some("red"),
            photo_domain::ColorLabel::Yellow => Some("yellow"),
            photo_domain::ColorLabel::Green => Some("green"),
            photo_domain::ColorLabel::Blue => Some("blue"),
            photo_domain::ColorLabel::Purple => Some("purple"),
        };
        let flag = m.flag.map(|f| match f {
            Flag::Pick => "pick",
            Flag::Reject => "reject",
        });
        let gps = m.gps_lat.zip(m.gps_lon);
        let location = gps.and_then(|(lat, lon)| location_text(lat, lon));
        let province = gps.and_then(|(lat, lon)| province_text(lat, lon));
        let is_lifer = snap.lifer_paths.contains(&m.primary_path)
            || snap
                .lifer_paths
                .contains(&self.abs_path.to_string_lossy().to_string())
            || snap.lifer_paths.contains(&self.rel_path);
        json!({
            "folder": snap.folder.as_ref().map(|p| p.to_string_lossy().to_string()),
            "rel_path": self.rel_path,
            "primary_path": m.primary_path,
            "file_name": self
                .abs_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(""),
            "file_size": m.file_size,
            "date_taken": m.date_taken,
            "width": m.image_width,
            "height": m.image_height,
            "camera_make": m.camera_make,
            "camera_model": m.camera_model,
            "lens": m.lens,
            "iso": m.iso,
            "f_number": m.f_number,
            "exposure_time": m.exposure_time,
            "focal_length": m.focal_length,
            "gps": gps,
            "location": location,
            "province": province,
            "is_bird": self.is_bird,
            "is_lifer": is_lifer,
            "rating": rating_to_u8(m.rating),
            "flag": flag,
            "color_label": color_label,
            "keywords": m.keywords,
            "taxon_name": m.taxon_name,
            "species_latin": m
                .subjects
                .first()
                .map(|s| s.latin_name.clone())
                .filter(|s| !s.is_empty()),
            "subjects": subjects,
            "tags": m
                .active_auto_tags()
                .map(|t| t.label.clone())
                .collect::<Vec<String>>(),
            "adjustments": adj,
            "crop": adj.as_ref().map(|a| a.crop),
            "xmp": xmp,
            "quality_score": m.quality_score,
            "subject_sharpness": m.subject_sharpness,
            "head_sharpness": m.head_sharpness,
            "aesthetic_score": m.aesthetic_score,
        })
    }

    fn from_capture(
        meta: &CaptureMeta,
        rel_path: String,
        abs_path: PathBuf,
        format: ImageFormat,
    ) -> Self {
        Self {
            rel_path,
            abs_path,
            base_name: meta.base_name.clone(),
            format,
            is_image: meta.is_image(),
            date_taken: meta.date_taken.clone(),
            file_size: meta.file_size,
            rating: meta.rating,
            flag: meta.flag,
            taxon_name: meta.taxon_name.clone(),
            subjects: meta
                .subjects
                .iter()
                .map(|s| (s.display_name.clone(), s.latin_name.clone()))
                .collect(),
            quality_score: meta.quality_score,
            subject_sharpness: meta.subject_sharpness,
            head_sharpness: meta.head_sharpness,
            aesthetic_score: meta.aesthetic_score,
            taxon_bbox: meta.taxon_bbox.map(|b| [b.x1, b.y1, b.x2, b.y2]),
            is_bird: crate::model::sort::iucn_rank_for_capture(meta).is_some()
                || photo_engine::protection::ProtectionIndex::global()
                    .lookup_capture(meta)
                    .is_some(),
            capture: meta.clone(),
        }
    }
}

fn rating_to_u8(rating: Rating) -> u8 {
    match rating {
        Rating::None => 0,
        Rating::One => 1,
        Rating::Two => 2,
        Rating::Three => 3,
        Rating::Four => 4,
        Rating::Five => 5,
    }
}

fn location_text(lat: f64, lon: f64) -> Option<String> {
    if !is_valid_coord(lat, lon) {
        return None;
    }
    let cache_file = photo_config::config_dir()
        .ok()
        .map(|d| d.join("geo_cache.json"));
    if let Some(place) = photo_engine::geo::lookup_cached(lat, lon, cache_file.as_deref()) {
        if !place.display_name.trim().is_empty() {
            return Some(place.display_name);
        }
        if let Some(name) = place
            .province
            .as_deref()
            .or(place.city.as_deref())
            .or(place.locality.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(name.to_string());
        }
    }
    photo_engine::geo::offline_province_for_coord(lat, lon).map(|p| p.name.to_string())
}

fn province_text(lat: f64, lon: f64) -> Option<String> {
    if !is_valid_coord(lat, lon) {
        return None;
    }
    let cache_file = photo_config::config_dir()
        .ok()
        .map(|d| d.join("geo_cache.json"));
    if let Some(place) = photo_engine::geo::lookup_cached(lat, lon, cache_file.as_deref())
        && let Some(prov) = place
            .province
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Some(prov.to_string());
    }
    photo_engine::geo::offline_province_for_coord(lat, lon).map(|p| p.name.to_string())
}

fn is_valid_coord(lat: f64, lon: f64) -> bool {
    lat.is_finite()
        && lon.is_finite()
        && (-90.0..=90.0).contains(&lat)
        && (-180.0..=180.0).contains(&lon)
}

#[derive(Clone, Default)]
struct RecognitionConfigSnapshot {
    detection_source: &'static str,
    recognition_country: String,
    recognition_region: String,
    recognition_classifier_mode: &'static str,
    tile_detection: &'static str,
    recognition_max_subjects: usize,
    recognition_review_threshold: f32,
    recognition_review_gap_threshold: f32,
    recognizer_idle_unload_minutes: u32,
    force_overwrite: bool,
}

#[derive(Clone)]
struct LibrarySnapshot {
    folder: Option<PathBuf>,
    photos: Vec<LibraryPhoto>,
    photo_index: HashMap<String, usize>,
    folder_db: Option<photo_engine::folder_db::FolderDb>,
    global_db: Option<GlobalDb>,
    registry: Option<PluginRegistry>,
    plugins_config: photo_config::PluginsConfig,
    plugin_lifecycle_gate: PluginLifecycleGate,
    recognizer: SharedRecognizer,
    recognizer_resident: bool,
    quick_identify_active: Arc<AtomicUsize>,
    image_manager: Option<crate::image::ImageManager>,
    audio_recognizer: SharedAudioRecognizer,
    audio_recognize_active: Arc<AtomicUsize>,
    date_taken: HashMap<String, Option<String>>,
    lifer_paths: HashSet<String>,
    pending_host_actions: Arc<parking_lot::Mutex<Vec<PendingHostAction>>>,
    recognition_config: RecognitionConfigSnapshot,
    model_ram_mb: u32,
    model_ram_label: Option<String>,
    providers_json: Value,
    active_photo_rel_path: Option<String>,
    selected_subject_index: Option<u32>,
    cluster_species: Option<String>,
    active_photo_highlight: Option<Value>,
    active_photo_backend: Option<String>,
    review_queue: (usize, usize),
    snapshot_key: u64,
    initialized: bool,
}

impl Default for LibrarySnapshot {
    fn default() -> Self {
        Self {
            folder: None,
            photos: Vec::new(),
            photo_index: HashMap::new(),
            folder_db: None,
            global_db: None,
            registry: None,
            plugins_config: photo_config::PluginsConfig::default(),
            plugin_lifecycle_gate: PluginLifecycleGate::default(),
            recognizer: Arc::new(parking_lot::Mutex::new(None)),
            recognizer_resident: false,
            quick_identify_active: Arc::new(AtomicUsize::new(0)),
            image_manager: None,
            audio_recognizer: Arc::new(parking_lot::Mutex::new(None)),
            audio_recognize_active: Arc::new(AtomicUsize::new(0)),
            date_taken: HashMap::new(),
            lifer_paths: HashSet::new(),
            pending_host_actions: Arc::new(parking_lot::Mutex::new(Vec::new())),
            recognition_config: RecognitionConfigSnapshot::default(),
            model_ram_mb: 0,
            model_ram_label: None,
            providers_json: Value::Null,
            active_photo_rel_path: None,
            selected_subject_index: None,
            cluster_species: None,
            active_photo_highlight: None,
            active_photo_backend: None,
            review_queue: (0, 0),
            snapshot_key: 0,
            initialized: false,
        }
    }
}

struct ActiveAudioGuard(Arc<AtomicUsize>);

impl ActiveAudioGuard {
    fn enter(counter: Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(counter)
    }
}

impl Drop for ActiveAudioGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl LibrarySnapshot {
    fn find_photo(&self, rel_path: &str) -> Option<&LibraryPhoto> {
        let key = normalize_rel_path(rel_path);
        self.photo_index
            .get(&key)
            .and_then(|&idx| self.photos.get(idx))
    }
}

fn snapshot_slot() -> &'static RwLock<Arc<LibrarySnapshot>> {
    static SNAPSHOT: OnceLock<RwLock<Arc<LibrarySnapshot>>> = OnceLock::new();
    SNAPSHOT.get_or_init(|| RwLock::new(Arc::new(LibrarySnapshot::default())))
}

fn current_snapshot() -> Arc<LibrarySnapshot> {
    snapshot_slot()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn state_snapshot_key(state: &AppState) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    state
        .current_dir
        .as_ref()
        .map(|p| p.to_string_lossy().to_string())
        .hash(&mut h);
    state.scan_generation.hash(&mut h);
    state.library_content_revision.hash(&mut h);
    state.lifer_revision.hash(&mut h);
    state.plugin_generation.hash(&mut h);
    state
        .folder_db
        .as_ref()
        .map(|db| db.root().to_string_lossy().to_string())
        .hash(&mut h);
    state.global_db.is_some().hash(&mut h);
    (Arc::as_ptr(&state.pending_host_actions) as usize).hash(&mut h);
    (Arc::as_ptr(&state.audio_recognize_active) as usize).hash(&mut h);
    state.items.len().hash(&mut h);
    state.lifer_paths.len().hash(&mut h);
    state.selected_indices.hash(&mut h);
    state.anchor_index.hash(&mut h);
    state.selected_subject_index.hash(&mut h);
    state.subject_cluster_species.hash(&mut h);
    state.recognize_force_overwrite.hash(&mut h);
    state.is_recognizer_resident().hash(&mut h);
    std::mem::discriminant(&state.app_config.detection_source).hash(&mut h);
    state.app_config.recognition_country.hash(&mut h);
    state.app_config.recognition_region.hash(&mut h);
    std::mem::discriminant(&state.app_config.recognition_classifier_mode).hash(&mut h);
    std::mem::discriminant(&state.app_config.tile_detection).hash(&mut h);
    state.app_config.recognition_max_subjects.hash(&mut h);
    state
        .app_config
        .recognition_review_threshold
        .to_bits()
        .hash(&mut h);
    state
        .app_config
        .recognition_review_gap_threshold
        .to_bits()
        .hash(&mut h);
    state.app_config.recognizer_idle_unload_minutes.hash(&mut h);
    h.finish()
}

fn detection_source_code(src: photo_config::DetectionSource) -> &'static str {
    match src {
        photo_config::DetectionSource::Yolo => "yolo",
        photo_config::DetectionSource::Focus => "focus",
    }
}

fn classifier_mode_code(mode: photo_config::RecognitionClassifierMode) -> &'static str {
    match mode {
        photo_config::RecognitionClassifierMode::Auto => "auto",
        photo_config::RecognitionClassifierMode::BirdTraceOnly => "birdtrace",
        photo_config::RecognitionClassifierMode::BioClipOnly => "bioclip",
    }
}

fn tile_detection_code(mode: photo_config::TileDetectionMode) -> &'static str {
    match mode {
        photo_config::TileDetectionMode::Auto => "auto",
        photo_config::TileDetectionMode::Always => "always",
        photo_config::TileDetectionMode::Off => "off",
    }
}

fn build_providers_json(state: &AppState) -> Value {
    use photo_plugin::ExtensionPointId;
    let collect_point = |point: ExtensionPointId| -> Vec<Value> {
        state
            .plugin_manager
            .registry
            .plugins
            .values()
            .filter(|p| p.manifest.extensions.iter().any(|e| e.point == point))
            .map(|p| {
                json!({
                    "id": p.manifest.id,
                    "name": p.manifest.name,
                    "enabled": p.is_enabled(),
                })
            })
            .collect()
    };
    let catalog_available = data_root()
        .map(|r| r.join("data/bird_catalog.db").is_file())
        .unwrap_or(false);
    json!({
        "detectors": collect_point(ExtensionPointId::RecognizeDetector),
        "embedders": collect_point(ExtensionPointId::RecognizeVisualEmbedder),
        "taxon_indices": collect_point(ExtensionPointId::RecognizeTaxonIndex),
        "specialists": collect_point(ExtensionPointId::RecognizeSpecialist),
        "catalog_available": catalog_available,
    })
}

/// 把当前 AppState 的目录与照片清单同步给宿主图库服务（轻量指纹命中去重，无 SQLite 查询）。
pub fn sync_plugin_library_snapshot(state: &AppState) {
    let key = state_snapshot_key(state);
    {
        let guard = snapshot_slot().read().unwrap_or_else(|e| e.into_inner());
        if guard.initialized && guard.snapshot_key == key {
            return;
        }
    }
    let folder = state.current_dir.clone();
    let mut photos = Vec::with_capacity(state.items.len());
    let mut photo_index = HashMap::with_capacity(state.items.len());
    let mut date_taken = HashMap::with_capacity(state.items.len());
    for m in &state.items {
        let abs_path = PathBuf::from(&m.primary_path);
        let format = abs_path
            .extension()
            .and_then(|e| e.to_str())
            .and_then(ImageFormat::from_extension)
            .unwrap_or(ImageFormat::Other);
        let rel_path = rel_path_for_capture(folder.as_deref(), &m.primary_path);
        let norm_rel = normalize_rel_path(&rel_path);
        if !photo_index.contains_key(&norm_rel) {
            photo_index.insert(norm_rel.clone(), photos.len());
        }
        date_taken.insert(rel_path.clone(), m.date_taken.clone());
        if norm_rel != rel_path {
            date_taken.insert(norm_rel, m.date_taken.clone());
        }
        photos.push(LibraryPhoto::from_capture(m, rel_path, abs_path, format));
    }
    let ram_badge = state.active_model_memory_badge();
    let model_ram_mb = state.plugin_manager.total_estimated_ram_mb();
    let model_ram_label = ram_badge.map(|(lbl, _)| lbl);
    let active_meta = state.primary_selected_meta();
    let active_photo_rel_path = active_meta
        .map(|m| normalize_rel_path(&rel_path_for_capture(folder.as_deref(), &m.primary_path)));
    let active_photo_highlight = active_meta.map(|m| {
        let highlight = state.highlight_for(&m.primary_path);
        let is_lifer = highlight.is_some_and(|h| h.is_lifer);
        let first_seen = highlight.and_then(|h| h.first_seen_display());
        let prot = highlight.and_then(|h| h.protection.as_ref());
        let cn_level = prot.and_then(|p| p.cn_level).map(|lv| lv.full_label());
        let iucn = prot.and_then(|p| p.iucn);
        json!({
            "is_lifer": is_lifer,
            "first_seen": first_seen,
            "cn_level": cn_level,
            "iucn_code": iucn.map(|c| c.code()),
            "iucn_label": iucn.map(|c| c.zh_label()),
            "iucn_threatened": iucn.is_some_and(|c| c.is_threatened()),
        })
    });
    let active_photo_backend = active_meta.and_then(|m| {
        (!m.human_verified && m.recognition_status.is_some())
            .then(|| model_ram_label.clone())
            .flatten()
    });
    let review_queue = crate::model::filter::review_queue_summary(
        &state.items,
        state.app_config.recognition_review_threshold,
        state.app_config.recognition_review_gap_threshold,
    );
    let next = LibrarySnapshot {
        folder,
        photos,
        photo_index,
        folder_db: state.folder_db.clone(),
        global_db: state.global_db.clone(),
        registry: Some(state.plugin_manager.registry.clone()),
        plugins_config: state.app_config.plugins.clone(),
        plugin_lifecycle_gate: state.plugin_lifecycle_gate.clone(),
        recognizer: state.recognizer.clone(),
        recognizer_resident: state.is_recognizer_resident(),
        quick_identify_active: state.quick_identify_active.clone(),
        image_manager: Some(state.image_manager.clone()),
        audio_recognizer: state.audio_recognizer.clone(),
        audio_recognize_active: state.audio_recognize_active.clone(),
        date_taken,
        lifer_paths: state.lifer_paths.clone(),
        pending_host_actions: state.pending_host_actions.clone(),
        recognition_config: RecognitionConfigSnapshot {
            detection_source: detection_source_code(state.app_config.detection_source),
            recognition_country: state.app_config.recognition_country.clone(),
            recognition_region: state.app_config.recognition_region.clone(),
            recognition_classifier_mode: classifier_mode_code(
                state.app_config.recognition_classifier_mode,
            ),
            tile_detection: tile_detection_code(state.app_config.tile_detection),
            recognition_max_subjects: state.app_config.recognition_max_subjects,
            recognition_review_threshold: state.app_config.recognition_review_threshold,
            recognition_review_gap_threshold: state.app_config.recognition_review_gap_threshold,
            recognizer_idle_unload_minutes: state.app_config.recognizer_idle_unload_minutes,
            force_overwrite: state.recognize_force_overwrite,
        },
        model_ram_mb,
        model_ram_label,
        providers_json: build_providers_json(state),
        active_photo_rel_path,
        selected_subject_index: state.selected_subject_index,
        cluster_species: state.subject_cluster_species.clone(),
        active_photo_highlight,
        active_photo_backend,
        review_queue,
        snapshot_key: key,
        initialized: true,
    };
    *snapshot_slot().write().unwrap_or_else(|e| e.into_inner()) = Arc::new(next);
}

struct UiLibraryBackend;

impl HostLibraryBackend for UiLibraryBackend {
    fn list(&self) -> Result<Value, String> {
        let snap = current_snapshot();
        let photos: Vec<Value> = snap.photos.iter().map(LibraryPhoto::to_json).collect();
        Ok(json!({
            "folder": snap.folder.as_ref().map(|p| p.to_string_lossy().to_string()),
            "photos": photos,
        }))
    }

    fn thumbnail(&self, rel_path: &str, max_side: u32) -> Result<Value, String> {
        validate_rel_path(rel_path)?;
        let snap = current_snapshot();
        let photo = snap
            .find_photo(rel_path)
            .ok_or_else(|| format!("当前目录未找到照片：{rel_path}"))?;
        decoded_png_response(photo, rel_path, max_side)
    }

    fn observations(&self) -> Result<Value, String> {
        let snap = current_snapshot();
        let (Some(db), Some(dir)) = (snap.folder_db.as_ref(), snap.folder.as_ref()) else {
            return Ok(json!({ "observations": [] }));
        };
        let recs = db
            .all_recognitions()
            .map_err(|e| format!("读取识别记录失败：{e}"))?;
        let exif_map = db
            .all_exif()
            .map_err(|e| format!("读取 EXIF 缓存失败：{e}"))?;
        let folder_str = dir.to_string_lossy().to_string();
        let mut out: Vec<Value> = Vec::new();
        for (rel_path, rec) in recs {
            let needs_review = match rec.status {
                RecognitionStatus::Confirmed => false,
                RecognitionStatus::NeedsReview => true,
                RecognitionStatus::Unrecognized => continue,
            };
            let norm_rel = rel_path.replace('\\', "/");
            let exif = exif_map.get(&rel_path).or_else(|| exif_map.get(&norm_rel));
            let observed_at = exif.and_then(|e| e.exif.date_time_original.clone());
            let (lat, lng) = exif
                .map(|e| {
                    (
                        e.exif.gps.latitude.map(|(d, m, s)| dms_to_decimal(d, m, s)),
                        e.exif
                            .gps
                            .longitude
                            .map(|(d, m, s)| dms_to_decimal(d, m, s)),
                    )
                })
                .unwrap_or((None, None));
            let mut push = |subject_index: usize, sci: &str, zh: &str| {
                if sci.trim().is_empty() {
                    return;
                }
                out.push(json!({
                    "folder": folder_str,
                    "rel_path": norm_rel,
                    "subject_index": subject_index,
                    "sci_name": sci,
                    "zh_name": zh,
                    "observed_at": observed_at,
                    "lat": lat,
                    "lng": lng,
                    "location_name": Value::Null,
                    "notes": if needs_review { Some("待确认") } else { None },
                }));
            };
            if !rec.subjects.is_empty() {
                for (idx, sub) in rec.subjects.iter().enumerate() {
                    if let Some(taxon) = sub.taxon.as_ref() {
                        push(idx, &taxon.latin_name, &taxon.cn_name);
                    }
                }
            } else if let Some(taxon) = rec.taxon.as_ref() {
                push(0, &taxon.latin_name, &taxon.cn_name);
            }
        }
        Ok(json!({ "observations": out }))
    }

    fn global_stats(&self, params: &Value) -> Result<Value, String> {
        let snap = current_snapshot();
        let source_filter = params
            .get("source_filter")
            .and_then(Value::as_str)
            .unwrap_or("all");
        let include_photos = source_filter != "imported";
        let include_imported = source_filter != "photos";
        let protection = photo_engine::protection::ProtectionIndex::global();
        let mut points: Vec<Value> = Vec::new();
        let mut aggregator = SpeciesAccumulator::new();
        let mut provinces_acc = ProvinceAccumulator::new();
        let mut folders: HashSet<String> = HashSet::new();
        let mut photo_points = 0u64;
        let mut imported_points = 0u64;

        if include_photos && let Some(db) = snap.global_db.as_ref() {
            let geo_records = db.all_geo_photo_records().unwrap_or_default();
            let mut geo_index: HashMap<(String, String), usize> =
                HashMap::with_capacity(geo_records.len());
            for (idx, rec) in geo_records.iter().enumerate() {
                geo_index
                    .entry((rec.folder.clone(), rec.rel_path.clone()))
                    .or_insert(idx);
            }
            // 为无 GPS 的照片补全来自已绑定观鸟报告的省份归属（用于省份统计，绝不伪造 GPS 点位）。
            let mut linked_photo_provinces: HashMap<(String, String), String> = HashMap::new();
            if let Ok(reports) = db.list_birdreport_reports() {
                for rep in reports {
                    let prov = rep.province.trim();
                    if prov.is_empty() {
                        continue;
                    }
                    if let Ok(links) = db.links_for_report(&rep.report_key) {
                        for link in links {
                            linked_photo_provinces
                                .entry((link.folder, link.rel_path))
                                .or_insert_with(|| prov.to_string());
                        }
                    }
                }
            }

            let briefs = db.all_photo_sighting_briefs().unwrap_or_default();
            for brief in briefs {
                let (zh, latin) = resolve_species_display(&brief.species_name, "");
                folders.insert(brief.folder.clone());
                photo_points += 1;
                let photo_key = (brief.folder.clone(), brief.rel_path.clone());
                let geo = geo_index
                    .get(&photo_key)
                    .and_then(|&idx| geo_records.get(idx));
                if geo.is_none()
                    && let Some(prov) = linked_photo_provinces.get(&photo_key)
                {
                    provinces_acc.record(prov, &zh, false, false);
                }
                let entry = aggregator.entry_for(&zh, &latin);
                entry.record_photo(brief.date_ymd.as_deref());
                entry.photos.push(json!({
                    "folder": brief.folder,
                    "rel_path": brief.rel_path,
                    "base_name": std::path::Path::new(&brief.rel_path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(""),
                    "observed_at": geo
                        .and_then(|g| g.date_taken.clone())
                        .or_else(|| brief.date_ymd.clone()),
                    "location_name": geo.and_then(|g| g.location_name.clone()),
                    "lat": geo.map(|g| g.gps_lat),
                    "lng": geo.map(|g| g.gps_lon),
                }));
            }
            for rec in geo_records {
                let valid = is_valid_coord(rec.gps_lat, rec.gps_lon);
                let (zh, latin) = resolve_species_display(&rec.species_name, "");
                let province = rec
                    .province
                    .as_deref()
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(str::to_string)
                    .or_else(|| {
                        valid
                            .then(|| {
                                photo_engine::geo::offline_province_for_coord(
                                    rec.gps_lat,
                                    rec.gps_lon,
                                )
                                .map(|p| p.name.to_string())
                            })
                            .flatten()
                    });
                if let Some(ref prov) = province {
                    provinces_acc.record(prov, &zh, false, valid);
                }
                if valid {
                    points.push(json!({
                        "lat": rec.gps_lat,
                        "lng": rec.gps_lon,
                        "lon": rec.gps_lon,
                        "count": 1,
                        "species": zh,
                        "species_name": zh,
                        "latin_name": latin,
                        "date": rec.date_taken,
                        "observed_at": rec.date_taken,
                        "location_name": rec.location_name,
                        "province": province,
                        "folder": rec.folder,
                        "rel_path": rec.rel_path,
                        "source": "photo",
                    }));
                }
            }
        }
        if include_imported {
            let imported = snap
                .global_db
                .as_ref()
                .and_then(|db| db.all_imported_sightings().ok())
                .unwrap_or_default();
            for s in imported {
                imported_points += 1;
                let (zh, latin) = resolve_species_display(&s.species_cn, &s.latin_name);
                aggregator
                    .entry_for(&zh, &latin)
                    .record_imported(Some(s.obs_date.as_str()));
                let valid_coord = s
                    .lat
                    .zip(s.lon)
                    .filter(|&(lat, lon)| is_valid_coord(lat, lon));
                let province = (!s.province.trim().is_empty())
                    .then(|| s.province.trim().to_string())
                    .or_else(|| {
                        valid_coord.and_then(|(lat, lon)| {
                            photo_engine::geo::offline_province_for_coord(lat, lon)
                                .map(|p| p.name.to_string())
                        })
                    });
                if let Some(ref prov) = province {
                    provinces_acc.record(prov, &zh, true, valid_coord.is_some());
                }
                if let Some((lat, lon)) = valid_coord {
                    points.push(json!({
                        "lat": lat,
                        "lng": lon,
                        "lon": lon,
                        "count": s.count,
                        "species": zh,
                        "species_name": zh,
                        "latin_name": latin,
                        "date": s.obs_date,
                        "observed_at": s.obs_date,
                        "location_name": s.location_name,
                        "province": province,
                        "folder": Value::Null,
                        "rel_path": Value::Null,
                        "source": "imported",
                    }));
                }
            }
        }
        let (species_json, lifer_json) = aggregator.finish(&protection);
        let provinces_json = provinces_acc.finish();
        Ok(json!({
            "total_photos": photo_points,
            "total_imported": imported_points,
            "folder_count": folders.len(),
            "points": points,
            "species": species_json,
            "lifer": lifer_json,
            "provinces": provinces_json,
        }))
    }

    fn import_records(&self, params: &Value) -> Result<Value, String> {
        let snap = current_snapshot();
        let db = snap
            .global_db
            .as_ref()
            .ok_or_else(|| "全局索引库未就绪".to_string())?;
        let dedup_photos = params
            .get("deduplicate_against_photos")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let dry_run = params
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let records = params
            .get("records")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut sightings = Vec::with_capacity(records.len());
        for rec in &records {
            let source = match rec.get("source").and_then(Value::as_str) {
                Some("birdreport") => photo_engine::import_records::ChecklistSource::BirdReport,
                _ => photo_engine::import_records::ChecklistSource::Ebird,
            };
            let latin_name = rec
                .get("sci_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let species_cn = rec
                .get("zh_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let obs_date = rec
                .get("observed_at")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(10)
                .collect::<String>();
            let count = rec.get("count").and_then(Value::as_u64).unwrap_or(1) as u32;
            let dedup_key = rec
                .get("dedup_key")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("{species_cn}|{latin_name}|{obs_date}|{}", count));
            sightings.push(photo_engine::import_records::ParsedSighting {
                source,
                dedup_key,
                species_cn,
                latin_name,
                en_name: rec
                    .get("en_name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                raw_species: String::new(),
                normalized: true,
                obs_date,
                count,
                province: rec
                    .get("province")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                location_name: rec
                    .get("location_name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                lat: rec.get("lat").and_then(Value::as_f64),
                lon: rec.get("lng").and_then(Value::as_f64),
                used_province_centroid: false,
                submission_id: rec
                    .get("submission_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                note: rec
                    .get("notes")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            });
        }
        let source = sightings
            .first()
            .map(|s| s.source)
            .unwrap_or(photo_engine::import_records::ChecklistSource::Ebird);
        let unique_species = sightings
            .iter()
            .filter(|s| !s.species_cn.is_empty() || !s.latin_name.is_empty())
            .map(|s| {
                if !s.latin_name.is_empty() {
                    s.latin_name.to_lowercase()
                } else {
                    s.species_cn.clone()
                }
            })
            .collect::<std::collections::HashSet<_>>()
            .len();
        let total = sightings.len();
        let parsed = photo_engine::import_records::ParsedChecklist {
            source,
            file_name: String::new(),
            total_rows_read: total,
            invalid_rows: 0,
            sightings,
            matched_species_rows: total,
            unmatched_species_rows: 0,
            unique_species,
            warnings: Vec::new(),
        };
        if dry_run {
            let preview =
                photo_engine::import_records::preview_import_against_db(&parsed, db, dedup_photos)
                    .map_err(|e| e.to_string())?;
            let rows: Vec<Value> = preview
                .sample_rows
                .iter()
                .map(|(s, status)| {
                    let status = match status {
                        photo_engine::import_records::ImportRowStatus::New => "new",
                        photo_engine::import_records::ImportRowStatus::DuplicateImported => {
                            "duplicate_imported"
                        }
                        photo_engine::import_records::ImportRowStatus::CoveredByPhoto => {
                            "covered_by_photo"
                        }
                    };
                    json!({ "dedup_key": s.dedup_key, "status": status })
                })
                .collect();
            Ok(json!({
                "total": preview.total_parsed,
                "new_count": preview.new_count,
                "duplicate_imported_count": preview.duplicate_imported_count,
                "photo_overlap_count": preview.photo_overlap_count,
                "imported": 0,
                "skipped": 0,
                "rows": rows,
            }))
        } else {
            let stats =
                photo_engine::import_records::commit_import_to_db(&parsed, db, dedup_photos)
                    .map_err(|e| e.to_string())?;
            Ok(json!({
                "total": total,
                "imported": stats.inserted,
                "skipped": stats.skipped_duplicate + stats.skipped_photo_overlap,
                "rows": [],
            }))
        }
    }

    fn metadata(&self, params: &Value) -> Result<Value, String> {
        let rel_path = params
            .get("rel_path")
            .and_then(Value::as_str)
            .ok_or_else(|| "host.library.metadata 缺少 rel_path".to_string())?;
        validate_rel_path(rel_path)?;
        let snap = current_snapshot();
        let photo = snap
            .find_photo(rel_path)
            .ok_or_else(|| format!("当前目录未找到照片：{rel_path}"))?;
        Ok(photo.metadata_json(&snap))
    }

    fn recognize_audio(&self, params: &Value) -> Result<Value, String> {
        let rel_path_raw = params
            .get("rel_path")
            .and_then(Value::as_str)
            .ok_or_else(|| "host.audio.recognize 缺少 rel_path".to_string())?;
        validate_rel_path(rel_path_raw)?;
        let snap = current_snapshot();
        let dir = snap
            .folder
            .clone()
            .ok_or_else(|| "当前未打开目录".to_string())?;
        let photo = snap
            .find_photo(rel_path_raw)
            .ok_or_else(|| format!("当前目录未找到音频：{rel_path_raw}"))?;
        let norm_rel = normalize_rel_path(&photo.rel_path);
        let path = photo.abs_path.clone();
        let registry = snap
            .registry
            .clone()
            .ok_or_else(|| "插件注册表未就绪".to_string())?;
        let _busy_guard = ActiveAudioGuard::enter(snap.audio_recognize_active.clone());
        let catalog_db = super::app_state::data_root()
            .map(|r| r.join("data/bird_catalog.db"))
            .filter(|p| p.is_file());
        let mut guard = snap.audio_recognizer.lock();
        if guard.is_none() {
            *guard = Some(photo_recognize::load_audio_recognizer_from_registry(
                &registry,
                catalog_db.as_deref(),
            ));
        }
        let Some(recognizer) = guard.as_ref() else {
            return Err("声纹模型未就绪".to_string());
        };
        if !recognizer.is_available() {
            return Err("未检测到可用的 BirdNET ONNX 权重，请安装 BirdNET 声纹插件".to_string());
        }
        let input = photo_recognize::AudioPredictInput::from_path(&path);
        let preds = recognizer.predict(&input).map_err(|e| e.to_string())?;
        let mut recognition_json = Value::Null;
        if !preds.is_empty() {
            let new_rec = photo_recognize::AudioPrediction::to_recognition(&preds);
            let resolved = resolve_with_existing_recognition(
                snap.folder_db.as_ref(),
                &norm_rel,
                new_rec,
                false,
            );
            let date_taken = snap
                .date_taken
                .get(&norm_rel)
                .or_else(|| snap.date_taken.get(&photo.rel_path))
                .cloned()
                .flatten();
            persist_recognitions(
                snap.folder_db.as_ref(),
                snap.global_db.as_ref(),
                &dir,
                &[PendingPersist {
                    rel_path: norm_rel.clone(),
                    recognition: resolved.clone(),
                    embedding: None,
                    tags_by_plugin: Vec::new(),
                    date_taken,
                }],
            );
            // 同步更新主线程 `AppState.items` 内存态，避免 UI 继续显示未识别。
            snap.pending_host_actions
                .lock()
                .push(PendingHostAction::ApplyAudioRecognition {
                    rel_path: norm_rel,
                    recognition: resolved.clone(),
                });
            recognition_json = serde_json::to_value(&resolved).map_err(|e| e.to_string())?;
        }
        Ok(json!({ "predictions": preds, "recognition": recognition_json }))
    }

    fn protection(&self, params: &Value) -> Result<Value, String> {
        let index = photo_engine::protection::ProtectionIndex::global();
        let cn = params.get("cn_name").and_then(Value::as_str);
        let latin = params.get("latin_name").and_then(Value::as_str);
        let detail = index.lookup_detail(cn, latin);
        let cn_level = detail.cn_level.map(|l| match l {
            photo_engine::protection::ProtectionLevel::Class1 => "class1",
            photo_engine::protection::ProtectionLevel::Class2 => "class2",
            photo_engine::protection::ProtectionLevel::SanYou => "sanyou",
        });
        let iucn = detail.iucn.map(|c| c.code());
        let resolved_latin = latin
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .or_else(|| cn.and_then(|name| index.latin_for_cn(name).map(str::to_string)));
        Ok(json!({ "cn_level": cn_level, "iucn": iucn, "latin_name": resolved_latin }))
    }
    fn ingest_open(&self, params: &Value) -> Result<Value, String> {
        let snap = current_snapshot();
        if !snap.initialized {
            return Err("宿主图库尚未就绪".to_string());
        }
        let source = params
            .get("source")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if let Some(ref src) = source
            && !Path::new(src).is_dir()
        {
            return Err(format!("导入来源目录不存在或不是目录：{src}"));
        }
        let mode = params
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("copy")
            .trim()
            .to_ascii_lowercase();
        let recursive = params
            .get("recursive")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let skip_duplicates = params
            .get("skip_duplicates")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        snap.pending_host_actions
            .lock()
            .push(PendingHostAction::OpenImportWorkspace {
                source,
                mode,
                recursive,
                skip_duplicates,
            });
        Ok(json!({ "opened": true }))
    }

    fn render_asset(&self, rel_path: &str, max_side: u32) -> Result<Value, String> {
        validate_rel_path(rel_path)?;
        let snap = current_snapshot();
        let photo = snap
            .find_photo(rel_path)
            .ok_or_else(|| format!("当前目录未找到照片：{rel_path}"))?;
        rendered_png_response(photo, &snap, rel_path, max_side)
    }

    fn recognition_state(&self) -> Result<Value, String> {
        let snap = current_snapshot();
        let cfg = &snap.recognition_config;
        let countries: Vec<Value> = photo_recognize::COUNTRY_OPTIONS
            .iter()
            .map(|c| {
                json!({
                    "code": c.code,
                    "zh": c.zh,
                    "en": c.en,
                    "label": c.display_label(),
                })
            })
            .collect();
        let active_photo = snap
            .active_photo_rel_path
            .as_deref()
            .and_then(|rp| snap.find_photo(rp))
            .map(|photo| build_active_photo_recognition_json(photo, &snap));
        Ok(json!({
            "config": {
                "detection_source": cfg.detection_source,
                "recognition_country": cfg.recognition_country,
                "recognition_region": cfg.recognition_region,
                "recognition_classifier_mode": cfg.recognition_classifier_mode,
                "tile_detection": cfg.tile_detection,
                "recognition_max_subjects": cfg.recognition_max_subjects,
                "recognition_review_threshold": cfg.recognition_review_threshold,
                "recognition_review_gap_threshold": cfg.recognition_review_gap_threshold,
                "recognizer_idle_unload_minutes": cfg.recognizer_idle_unload_minutes,
                "force_overwrite": cfg.force_overwrite,
            },
            "region_display": photo_recognize::format_region_display(
                &cfg.recognition_country,
                &cfg.recognition_region,
            ),
            "is_default_region": photo_recognize::is_default_china_national(
                &cfg.recognition_country,
                &cfg.recognition_region,
            ),
            "countries": countries,
            "china_provinces": photo_recognize::CHINA_PROVINCES,
            "resident": snap.recognizer_resident,
            "ram_mb": snap.model_ram_mb,
            "ram_label": snap.model_ram_label,
            "providers": snap.providers_json,
            "review_queue": {
                "photos": snap.review_queue.0,
                "subjects": snap.review_queue.1,
            },
            "cluster_species": snap.cluster_species,
            "selected_subject_index": snap.selected_subject_index,
            "active_photo": active_photo,
        }))
    }

    fn recognition_set_config(&self, params: &Value) -> Result<Value, String> {
        let snap = current_snapshot();
        if !params.is_object() {
            return Err("host.recognition.set_config 参数必须为 JSON 对象".to_string());
        }
        snap.pending_host_actions
            .lock()
            .push(PendingHostAction::UpdateRecognitionConfig(params.clone()));
        Ok(json!({ "ok": true }))
    }

    fn recognition_subject_crop(&self, params: &Value) -> Result<Value, String> {
        let snap = current_snapshot();
        let rel_path = params
            .get("rel_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| snap.active_photo_rel_path.clone())
            .ok_or_else(|| "缺少 rel_path 且当前无选中照片".to_string())?;
        validate_rel_path(&rel_path)?;
        let subject_index = params
            .get("subject_index")
            .and_then(Value::as_u64)
            .ok_or_else(|| "host.recognition.subject_crop 缺少 subject_index".to_string())?
            as u32;
        let max_edge = params
            .get("max_edge")
            .and_then(Value::as_u64)
            .unwrap_or(256)
            .clamp(64, 640) as u32;
        let photo = snap
            .find_photo(&rel_path)
            .ok_or_else(|| format!("当前目录未找到照片：{rel_path}"))?;
        let subj = photo
            .capture
            .subjects
            .iter()
            .find(|s| s.index == subject_index)
            .ok_or_else(|| format!("未找到主体 #{subject_index}"))?;
        subject_crop_png_response(photo, subj.bbox, snap.image_manager.as_ref(), max_edge)
    }

    fn recognition_mutate_subject(&self, params: &Value) -> Result<Value, String> {
        let snap = current_snapshot();
        let op = params
            .get("op")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "host.recognition.mutate_subject 缺少 op".to_string())?
            .to_string();
        let req = SubjectMutationRequest {
            op,
            subject_index: params
                .get("subject_index")
                .and_then(Value::as_u64)
                .map(|n| n as u32),
            candidate_index: params
                .get("candidate_index")
                .and_then(Value::as_u64)
                .map(|n| n as usize),
            delta: params
                .get("delta")
                .and_then(Value::as_i64)
                .map(|n| n as isize),
            species_name: params
                .get("species_name")
                .and_then(Value::as_str)
                .map(str::to_string),
            query: params
                .get("query")
                .and_then(Value::as_str)
                .map(str::to_string),
            latin_name: params
                .get("latin_name")
                .and_then(Value::as_str)
                .map(str::to_string),
            taxon_id: params.get("taxon_id").and_then(Value::as_i64),
            cn_level: params
                .get("cn_level")
                .and_then(Value::as_str)
                .map(str::to_string),
            ranks: params
                .get("ranks")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
        };
        snap.pending_host_actions
            .lock()
            .push(PendingHostAction::MutateSubject(req));
        Ok(json!({ "ok": true }))
    }

    fn recognition_quick_identify(&self, params: &Value) -> Result<Value, String> {
        let snap = current_snapshot();
        let req: QuickIdentifyRequest =
            serde_json::from_value(params.clone()).map_err(|e| format!("快速识图参数无效：{e}"))?;
        let registry = snap
            .registry
            .as_ref()
            .ok_or_else(|| "插件注册表未就绪".to_string())?;
        let default_mode = match snap.recognition_config.recognition_classifier_mode {
            "birdtrace" => photo_recognize::ClassifierMode::BirdTraceOnly,
            "bioclip" => photo_recognize::ClassifierMode::BioClipOnly,
            _ => photo_recognize::ClassifierMode::Auto,
        };
        let tile_detection = match snap.recognition_config.tile_detection {
            "always" => photo_recognize::TileDetectionMode::Always,
            "off" => photo_recognize::TileDetectionMode::Off,
            _ => photo_recognize::TileDetectionMode::Auto,
        };
        run_quick_identify_blocking(
            req,
            &snap.recognizer,
            &snap.plugin_lifecycle_gate,
            registry,
            &snap.plugins_config,
            data_root().as_deref(),
            &snap.quick_identify_active,
            &snap.recognition_config.recognition_country,
            &snap.recognition_config.recognition_region,
            default_mode,
            tile_detection,
            snap.recognition_config.recognition_max_subjects,
        )
    }

    fn catalog_search(&self, params: &Value) -> Result<Value, String> {
        let query = params
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let limit = params
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(24)
            .clamp(1, 50) as usize;
        let hits = crate::state::review_ops::search_catalog_sync(query, limit);
        let results: Vec<Value> = hits
            .into_iter()
            .map(|t| {
                json!({
                    "taxon_id": t.taxon_id,
                    "display_name": t.display_name(),
                    "cn_name": t.cn_name,
                    "latin_name": t.latin_name,
                    "cn_level": format!("{:?}", t.cn_level),
                    "ranks": t.ranks,
                })
            })
            .collect();
        Ok(json!({ "results": results }))
    }
}

fn subject_source_code(src: photo_domain::SubjectSource) -> &'static str {
    match src {
        photo_domain::SubjectSource::Auto => "auto",
        photo_domain::SubjectSource::ManualRegion => "manual_region",
        photo_domain::SubjectSource::Picked => "picked",
        photo_domain::SubjectSource::Manual => "manual",
    }
}

fn build_active_photo_recognition_json(photo: &LibraryPhoto, snap: &LibrarySnapshot) -> Value {
    let m = &photo.capture;
    let status = m.recognition_status.map(|s| match s {
        RecognitionStatus::Confirmed => "confirmed",
        RecognitionStatus::NeedsReview => "needs_review",
        RecognitionStatus::Unrecognized => "unrecognized",
    });
    let failure_stage = m
        .failure_stage
        .filter(|&s| s != photo_domain::RecognitionFailureStage::None)
        .map(|s| s.user_message());
    let primary_latin = snap
        .selected_subject_index
        .and_then(|idx| m.subjects.iter().find(|s| s.index == idx))
        .or_else(|| m.subjects.first())
        .map(|s| s.latin_name.trim())
        .filter(|s| !s.is_empty() && Some(*s) != m.taxon_name.as_deref().map(str::trim));
    let th = snap.recognition_config.recognition_review_threshold;
    let gap_th = snap.recognition_config.recognition_review_gap_threshold;
    let subjects: Vec<Value> = m
        .subjects
        .iter()
        .map(|s| {
            let gap = if s.candidates.len() >= 2 {
                s.candidates[0]
                    .confidence
                    .zip(s.candidates[1].confidence)
                    .map(|(a, b)| a - b)
            } else {
                None
            };
            let candidates: Vec<Value> = s
                .candidates
                .iter()
                .take(5)
                .map(|c| {
                    json!({
                        "display_name": c.display_name,
                        "latin_name": c.latin_name,
                        "confidence": c.confidence,
                    })
                })
                .collect();
            json!({
                "index": s.index,
                "display_name": s.display_name,
                "latin_name": s.latin_name,
                "confidence": s.confidence,
                "gap": gap,
                "bbox": [s.bbox.x1, s.bbox.y1, s.bbox.x2, s.bbox.y2],
                "source": subject_source_code(s.source),
                "verified": s.verified,
                "needs_review": s.needs_review(th, gap_th),
                "backend": snap.active_photo_backend,
                "candidates": candidates,
            })
        })
        .collect();
    let clusters: Vec<Value> =
        crate::model::subject_review::aggregate_subjects_by_species(&m.subjects)
            .into_iter()
            .map(|c| {
                json!({
                    "species": c.display_name,
                    "indices": c.subject_indices,
                })
            })
            .collect();
    let top_candidates: Vec<Value> = m
        .candidates
        .iter()
        .take(5)
        .map(|c| {
            json!({
                "display_name": c.display_name,
                "latin_name": c.latin_name,
                "confidence": c.confidence,
            })
        })
        .collect();
    json!({
        "rel_path": photo.rel_path,
        "base_name": photo.base_name,
        "is_image": photo.is_image,
        "is_non_image": m.is_non_image(),
        "recognition_status": status,
        "taxon_name": m.taxon_name,
        "latin_name": primary_latin,
        "taxon_confidence": m.taxon_confidence,
        "taxon_gap": m.taxon_gap,
        "human_verified": m.human_verified,
        "failure_stage": failure_stage,
        "backend_label": snap.active_photo_backend,
        "candidates": top_candidates,
        "highlights": snap.active_photo_highlight,
        "subjects": subjects,
        "clusters": clusters,
    })
}

fn subject_crop_png_response(
    photo: &LibraryPhoto,
    bbox: photo_domain::BBox,
    image_manager: Option<&crate::image::ImageManager>,
    max_edge: u32,
) -> Result<Value, String> {
    if !photo.is_image {
        return Err(format!("该文件不是图片：{}", photo.rel_path));
    }
    if let Some(manager) = image_manager {
        let source = SourceFile {
            path: photo.abs_path.clone(),
            format: photo.format.clone(),
            file_size: photo.file_size,
        };
        if let Ok(crop) = manager.load_subject_crop(&source, bbox, max_edge)
            && let Ok(img) = image::load_from_memory(crop.image.bytes())
        {
            let mut png = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .map_err(|e| format!("编码主体裁片 PNG 失败：{e}"))?;
            return Ok(json!({
                "image_png_b64": BASE64.encode(&png),
                "width": crop.width,
                "height": crop.height,
            }));
        }
    }
    let decoded =
        photo_engine::thumbnail::decode_image_for_recognition(&photo.abs_path, &photo.format, 2560)
            .map_err(|e| format!("解码主体原图失败：{e}"))?;
    let rgb = decoded.to_rgb8();
    let rect = crate::model::subject_review::crop_pixel_rect(
        bbox,
        rgb.width(),
        rgb.height(),
        crate::model::subject_review::CROP_PADDING_RATIO,
    )
    .ok_or_else(|| "主体框尺寸无效，无法裁剪".to_string())?;
    let mut cropped =
        image::imageops::crop_imm(&rgb, rect.x, rect.y, rect.width, rect.height).to_image();
    let long_edge = cropped.width().max(cropped.height());
    if max_edge > 0 && long_edge > max_edge {
        let scale = max_edge as f32 / long_edge as f32;
        let new_w = ((cropped.width() as f32 * scale).round() as u32).max(1);
        let new_h = ((cropped.height() as f32 * scale).round() as u32).max(1);
        cropped = image::imageops::resize(
            &cropped,
            new_w,
            new_h,
            image::imageops::FilterType::Triangle,
        );
    }
    let (w, h) = (cropped.width(), cropped.height());
    let dyn_img = image::DynamicImage::ImageRgb8(cropped);
    let mut png = Vec::new();
    dyn_img
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| format!("编码主体裁片 PNG 失败：{e}"))?;
    Ok(json!({
        "image_png_b64": BASE64.encode(&png),
        "width": w,
        "height": h,
    }))
}

fn decoded_png_response(
    photo: &LibraryPhoto,
    rel_path: &str,
    max_side: u32,
) -> Result<Value, String> {
    if !photo.is_image {
        return Err(format!("该文件不是图片：{rel_path}"));
    }
    let max_side = max_side.clamp(1, 4096);
    let img = photo_engine::thumbnail::decode_image_for_recognition(
        &photo.abs_path,
        &photo.format,
        max_side,
    )
    .map_err(|e| format!("解码照片失败（{rel_path}）：{e}"))?;
    let (width, height) = (img.width(), img.height());
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| format!("编码 PNG 失败（{rel_path}）：{e}"))?;
    Ok(json!({
        "image_png_b64": BASE64.encode(&png),
        "width": width,
        "height": height,
    }))
}

/// 高分辨率导出渲染路径（`host.asset.render`）：走 `photo_engine::convert::bake_rgb8` 全尺寸解码，
/// 完整烘焙非破坏性调色与几何裁切，最高支持 7680px，绝不走识别缩略图快径。
fn rendered_png_response(
    photo: &LibraryPhoto,
    snap: &LibrarySnapshot,
    rel_path: &str,
    max_side: u32,
) -> Result<Value, String> {
    if !photo.is_image {
        return Err(format!("该文件不是图片：{rel_path}"));
    }
    let max_side = max_side.clamp(1, 7680);
    let norm_rel = normalize_rel_path(&photo.rel_path);
    let adjust = snap
        .folder_db
        .as_ref()
        .and_then(|db| {
            db.get_adjustments(&norm_rel).ok().flatten().or_else(|| {
                if photo.rel_path == norm_rel {
                    None
                } else {
                    db.get_adjustments(&photo.rel_path).ok().flatten()
                }
            })
        })
        .unwrap_or_else(AdjustParams::default);
    let source = SourceFile {
        path: photo.abs_path.clone(),
        format: photo.format.clone(),
        file_size: photo.file_size,
    };
    let rgb8 = photo_engine::convert::bake_rgb8(&source, &adjust, Some(max_side))
        .map_err(|e| format!("全分辨率渲染照片失败（{rel_path}）：{e}"))?;
    let (width, height) = (rgb8.width(), rgb8.height());
    let mut png = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut png);
    image::ImageEncoder::write_image(
        encoder,
        rgb8.as_raw(),
        width,
        height,
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|e| format!("编码 PNG 失败（{rel_path}）：{e}"))?;
    Ok(json!({
        "image_png_b64": BASE64.encode(&png),
        "width": width,
        "height": height,
    }))
}

fn cn_level_code(level: photo_engine::protection::ProtectionLevel) -> &'static str {
    use photo_engine::protection::ProtectionLevel;
    match level {
        ProtectionLevel::Class1 => "class1",
        ProtectionLevel::Class2 => "class2",
        ProtectionLevel::SanYou => "sanyou",
    }
}

/// 字符安全提取 YYYY-MM 中的月份（0-based），不依赖字节切片，非 ASCII 不 panic。
fn month_index_from_date(date: &str) -> Option<usize> {
    let trimmed = date.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() < 7 || chars[4] != '-' {
        return None;
    }
    if !chars[..4].iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if !chars[5..7].iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let month: usize = chars[5..7].iter().collect::<String>().parse().ok()?;
    (1..=12).contains(&month).then_some(month - 1)
}

fn normalized_date(date: &str) -> Option<String> {
    let trimmed = date.trim();
    if trimmed.is_empty() {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() >= 10
        && chars[4] == '-'
        && chars[7] == '-'
        && chars[..4].iter().all(|c| c.is_ascii_digit())
        && chars[5..7].iter().all(|c| c.is_ascii_digit())
        && chars[8..10].iter().all(|c| c.is_ascii_digit())
    {
        Some(chars[..10].iter().collect())
    } else {
        Some(trimmed.to_string())
    }
}

fn resolve_species_display(zh_raw: &str, latin_raw: &str) -> (String, String) {
    let protection = photo_engine::protection::ProtectionIndex::global();
    let mut zh = zh_raw.trim().to_string();
    let mut latin = latin_raw.trim().to_string();
    if latin.is_empty() && !zh.is_empty() {
        if let Some(l) = protection.latin_for_cn(&zh) {
            latin = l.to_string();
        } else if let Some(cn) = protection.cn_for_latin(&zh) {
            latin = zh.clone();
            zh = cn.to_string();
        } else if zh.chars().all(|c| c.is_ascii()) {
            // 未收录的纯拉丁名：保留展示名并回填 latin_name 供跨照片/导入记录归并
            latin = zh.clone();
        }
    } else if zh.is_empty() && !latin.is_empty() {
        if let Some(cn) = protection.cn_for_latin(&latin) {
            zh = cn.to_string();
        } else {
            zh = latin.clone();
        }
    }
    if zh.is_empty() {
        zh = if latin.is_empty() {
            "未识别".to_string()
        } else {
            latin.clone()
        };
    }
    (zh, latin)
}

/// Lifer 口径：照片库存在该物种，且没有更早（或同日）的历史导入记录。
fn is_lifer_species(
    photo_count: u64,
    imported_count: u64,
    photo_first_date: Option<&str>,
    imported_first_date: Option<&str>,
) -> bool {
    if photo_count == 0 {
        return false;
    }
    if imported_count == 0 {
        return true;
    }
    match (photo_first_date, imported_first_date) {
        (Some(p), Some(i)) => p <= i,
        _ => false,
    }
}

struct SpeciesAccum {
    zh: String,
    latin: String,
    photo_count: u64,
    imported_count: u64,
    first_date: Option<String>,
    last_date: Option<String>,
    photo_first_date: Option<String>,
    imported_first_date: Option<String>,
    monthly: [u64; 12],
    photos: Vec<Value>,
}

impl SpeciesAccum {
    fn new(zh: String, latin: String) -> Self {
        Self {
            zh,
            latin,
            photo_count: 0,
            imported_count: 0,
            first_date: None,
            last_date: None,
            photo_first_date: None,
            imported_first_date: None,
            monthly: [0; 12],
            photos: Vec::new(),
        }
    }

    fn apply_date(&mut self, date: Option<&str>) -> Option<String> {
        let d = date.and_then(normalized_date)?;
        if self.first_date.as_deref().is_none_or(|c| d.as_str() < c) {
            self.first_date = Some(d.clone());
        }
        if self.last_date.as_deref().is_none_or(|c| d.as_str() > c) {
            self.last_date = Some(d.clone());
        }
        if let Some(m) = month_index_from_date(&d) {
            self.monthly[m] += 1;
        }
        Some(d)
    }

    fn record_photo(&mut self, date: Option<&str>) {
        self.photo_count += 1;
        if let Some(d) = self.apply_date(date)
            && self
                .photo_first_date
                .as_deref()
                .is_none_or(|c| d.as_str() < c)
        {
            self.photo_first_date = Some(d);
        }
    }

    fn record_imported(&mut self, date: Option<&str>) {
        self.imported_count += 1;
        if let Some(d) = self.apply_date(date)
            && self
                .imported_first_date
                .as_deref()
                .is_none_or(|c| d.as_str() < c)
        {
            self.imported_first_date = Some(d);
        }
    }
    fn merge_from(&mut self, other: SpeciesAccum) {
        self.photo_count += other.photo_count;
        self.imported_count += other.imported_count;
        if let Some(d) = other.first_date
            && self.first_date.as_deref().is_none_or(|c| d.as_str() < c)
        {
            self.first_date = Some(d);
        }
        if let Some(d) = other.last_date
            && self.last_date.as_deref().is_none_or(|c| d.as_str() > c)
        {
            self.last_date = Some(d);
        }
        if let Some(d) = other.photo_first_date
            && self
                .photo_first_date
                .as_deref()
                .is_none_or(|c| d.as_str() < c)
        {
            self.photo_first_date = Some(d);
        }
        if let Some(d) = other.imported_first_date
            && self
                .imported_first_date
                .as_deref()
                .is_none_or(|c| d.as_str() < c)
        {
            self.imported_first_date = Some(d);
        }
        for i in 0..12 {
            self.monthly[i] += other.monthly[i];
        }
        self.photos.extend(other.photos);
        if self.latin.is_empty() && !other.latin.is_empty() {
            self.latin = other.latin;
        }
        let self_zh_weak =
            self.zh.is_empty() || self.zh == "未识别" || self.zh.chars().all(|c| c.is_ascii());
        let other_zh_better = !other.zh.is_empty()
            && other.zh != "未识别"
            && (!other.zh.chars().all(|c| c.is_ascii())
                || self.zh.is_empty()
                || self.zh == "未识别");
        if self_zh_weak && other_zh_better {
            self.zh = other.zh;
        }
    }
}

struct ProvinceAccum {
    point_count: u64,
    photo_count: u64,
    imported_count: u64,
    species: BTreeSet<String>,
}

struct ProvinceAccumulator {
    entries: BTreeMap<String, ProvinceAccum>,
}

impl ProvinceAccumulator {
    fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    fn record(&mut self, province: &str, species_zh: &str, is_imported: bool, has_gps: bool) {
        let name = province.trim();
        if name.is_empty() {
            return;
        }
        let entry = self
            .entries
            .entry(name.to_string())
            .or_insert_with(|| ProvinceAccum {
                point_count: 0,
                photo_count: 0,
                imported_count: 0,
                species: BTreeSet::new(),
            });
        if !species_zh.is_empty() && species_zh != "未识别" && species_zh != "<未识别>" {
            entry.species.insert(species_zh.to_string());
        }
        if has_gps {
            entry.point_count += 1;
        }
        if is_imported {
            entry.imported_count += 1;
        } else {
            entry.photo_count += 1;
        }
    }

    fn finish(self) -> Vec<Value> {
        self.entries
            .into_iter()
            .map(|(name, acc)| {
                let code = photo_engine::geo::ebird_state_code(&name).unwrap_or("");
                json!({
                    "code": code,
                    "name": name,
                    "species_count": acc.species.len(),
                    "point_count": acc.point_count,
                    "photo_count": acc.photo_count,
                    "imported_count": acc.imported_count,
                })
            })
            .collect()
    }
}

struct SpeciesAccumulator {
    entries: BTreeMap<String, SpeciesAccum>,
    by_latin: HashMap<String, String>,
    by_zh: HashMap<String, String>,
}

impl SpeciesAccumulator {
    fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            by_latin: HashMap::new(),
            by_zh: HashMap::new(),
        }
    }

    fn entry_for(&mut self, zh: &str, latin: &str) -> &mut SpeciesAccum {
        let (zh, latin) = resolve_species_display(zh, latin);
        let zh_key = zh.trim().to_lowercase();
        let latin_key = latin.trim().to_lowercase();
        let latin_bucket = (!latin_key.is_empty())
            .then(|| self.by_latin.get(&latin_key).cloned())
            .flatten();
        let zh_bucket = (!zh_key.is_empty())
            .then(|| self.by_zh.get(&zh_key).cloned())
            .flatten();

        // 当新记录同时命中不同的 latin 桶与 zh 桶时，将孤儿桶合并进主桶并删除孤儿桶。
        let key = match (latin_bucket, zh_bucket) {
            (Some(l_key), Some(z_key)) if l_key != z_key => {
                if let Some(orphan) = self.entries.remove(&z_key)
                    && let Some(kept) = self.entries.get_mut(&l_key)
                {
                    kept.merge_from(orphan);
                }
                for v in self.by_latin.values_mut() {
                    if *v == z_key {
                        *v = l_key.clone();
                    }
                }
                for v in self.by_zh.values_mut() {
                    if *v == z_key {
                        *v = l_key.clone();
                    }
                }
                l_key
            }
            (Some(k), _) | (None, Some(k)) => k,
            (None, None) => {
                if !latin_key.is_empty() {
                    format!("latin:{latin_key}")
                } else {
                    format!("zh:{zh_key}")
                }
            }
        };

        if !self.entries.contains_key(&key) {
            self.entries
                .insert(key.clone(), SpeciesAccum::new(zh.clone(), latin.clone()));
        }
        if let Some(entry) = self.entries.get_mut(&key) {
            if entry.latin.is_empty() && !latin.is_empty() {
                entry.latin = latin.clone();
            }
            let entry_zh_weak = entry.zh.is_empty()
                || entry.zh == "未识别"
                || entry.zh.chars().all(|c| c.is_ascii());
            let incoming_zh_better = !zh.is_empty()
                && zh != "未识别"
                && (!zh.chars().all(|c| c.is_ascii())
                    || entry.zh.is_empty()
                    || entry.zh == "未识别");
            if entry_zh_weak && incoming_zh_better {
                entry.zh = zh.clone();
            }
        }
        if !latin_key.is_empty() {
            self.by_latin.insert(latin_key, key.clone());
        }
        if !zh_key.is_empty() {
            self.by_zh.insert(zh_key, key.clone());
        }
        self.entries.get_mut(&key).expect("species entry exists")
    }

    fn finish(
        self,
        protection: &photo_engine::protection::ProtectionIndex,
    ) -> (Vec<Value>, Vec<Value>) {
        let mut species_json: Vec<Value> = Vec::new();
        let mut lifer_json: Vec<Value> = Vec::new();
        for (_, acc) in self.entries {
            let detail = protection.lookup_detail(
                Some(acc.zh.as_str()),
                (!acc.latin.is_empty()).then_some(acc.latin.as_str()),
            );
            let cn_level = detail.cn_level.map(cn_level_code);
            let cn_level_label = detail.cn_level.map(|lv| lv.label());
            let iucn = detail.iucn.map(|c| c.code());
            let lifer = is_lifer_species(
                acc.photo_count,
                acc.imported_count,
                acc.photo_first_date.as_deref(),
                acc.imported_first_date.as_deref(),
            );
            let monthly_vec = acc.monthly.to_vec();
            if lifer {
                // `lifer` 仅承载物种摘要字段，不重复复制完整的 `photos` 明细数组（兼容 atlas/footprint）。
                lifer_json.push(json!({
                    "zh_name": acc.zh,
                    "cn_name": acc.zh,
                    "species_name": acc.zh,
                    "sci_name": acc.latin,
                    "latin_name": acc.latin,
                    "photo_count": acc.photo_count,
                    "imported_count": acc.imported_count,
                    "count": acc.photo_count + acc.imported_count,
                    "first_seen": acc.first_date,
                    "last_seen": acc.last_date,
                    "first_date": acc.first_date,
                    "last_date": acc.last_date,
                    "monthly_counts": monthly_vec,
                    "cn_level": cn_level,
                    "cn_level_label": cn_level_label,
                    "iucn": iucn,
                    "lifer": true,
                }));
            }
            species_json.push(json!({
                "zh_name": acc.zh,
                "cn_name": acc.zh,
                "species_name": acc.zh,
                "sci_name": acc.latin,
                "latin_name": acc.latin,
                "photo_count": acc.photo_count,
                "imported_count": acc.imported_count,
                "count": acc.photo_count + acc.imported_count,
                "first_seen": acc.first_date,
                "last_seen": acc.last_date,
                "first_date": acc.first_date,
                "last_date": acc.last_date,
                "monthly_counts": monthly_vec,
                "cn_level": cn_level,
                "cn_level_label": cn_level_label,
                "iucn": iucn,
                "lifer": lifer,
                "photos": acc.photos,
            }));
        }
        (species_json, lifer_json)
    }
}

/// 注册宿主图库后端（进程启动后调用一次即可）。
pub fn ensure_backend() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        photo_plugin::set_library_backend(Arc::new(UiLibraryBackend));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_month_index_from_date_is_char_safe() {
        assert_eq!(month_index_from_date("2024-05-03"), Some(4));
        assert_eq!(month_index_from_date("2024-12"), Some(11));
        assert_eq!(month_index_from_date("2024-13"), None);
        assert_eq!(month_index_from_date("2024/05/03"), None);
        assert_eq!(month_index_from_date("中文2024-05-03"), None);
        assert_eq!(month_index_from_date(""), None);
    }

    #[test]
    fn test_normalized_date_is_char_safe() {
        assert_eq!(
            normalized_date("2024-05-03 12:30:00").as_deref(),
            Some("2024-05-03")
        );
        assert_eq!(normalized_date("   "), None);
        assert_eq!(normalized_date("中文日期").as_deref(), Some("中文日期"));
    }

    #[test]
    fn test_resolve_species_display_fills_latin_for_ascii_name() {
        let (zh, latin) = resolve_species_display("Testus avis", "");
        assert_eq!(zh, "Testus avis");
        assert_eq!(latin, "Testus avis");

        let (zh, latin) = resolve_species_display("", "Testus avis");
        assert_eq!(zh, "Testus avis");
        assert_eq!(latin, "Testus avis");

        let (zh, latin) = resolve_species_display("未收录中文鸟", "");
        assert_eq!(zh, "未收录中文鸟");
        assert_eq!(latin, "");
    }

    #[test]
    fn test_is_lifer_species_uses_earliest_observation() {
        assert!(is_lifer_species(1, 0, Some("2024-05-01"), None));
        assert!(is_lifer_species(3, 0, Some("2024-05-01"), None));
        assert!(!is_lifer_species(0, 2, None, Some("2024-05-01")));
        assert!(is_lifer_species(
            2,
            1,
            Some("2024-05-01"),
            Some("2024-06-01")
        ));
        assert!(!is_lifer_species(
            2,
            1,
            Some("2024-05-02"),
            Some("2024-05-01")
        ));
        assert!(!is_lifer_species(1, 1, None, Some("2024-05-01")));
    }

    #[test]
    fn test_species_accumulator_merges_by_name_and_fills_latin() {
        let mut acc = SpeciesAccumulator::new();
        acc.entry_for("测试鸟", "").record_photo(Some("2024-05-01"));
        acc.entry_for("测试鸟", "Testus avis")
            .record_imported(Some("2024-06-01"));
        let (species, lifer) = acc.finish(photo_engine::protection::ProtectionIndex::global());
        assert_eq!(species.len(), 1);
        let entry = &species[0];
        assert_eq!(entry["zh_name"], json!("测试鸟"));
        assert_eq!(entry["latin_name"], json!("Testus avis"));
        assert_eq!(entry["photo_count"], json!(1));
        assert_eq!(entry["imported_count"], json!(1));
        assert_eq!(entry["lifer"], json!(true));
        assert_eq!(entry["monthly_counts"][4], json!(1));
        assert_eq!(entry["monthly_counts"][5], json!(1));
        assert_eq!(lifer.len(), 1);
    }

    #[test]
    fn test_cn_level_codes() {
        use photo_engine::protection::ProtectionLevel;
        assert_eq!(cn_level_code(ProtectionLevel::Class1), "class1");
        assert_eq!(cn_level_code(ProtectionLevel::Class2), "class2");
        assert_eq!(cn_level_code(ProtectionLevel::SanYou), "sanyou");
    }

    #[test]
    fn test_validate_rel_path_rejects_traversal() {
        assert!(validate_rel_path("sub/a.jpg").is_ok());
        assert!(validate_rel_path("../a.jpg").is_err());
        assert!(validate_rel_path("/etc/passwd").is_err());
        assert!(validate_rel_path("").is_err());
    }

    #[test]
    fn test_species_accumulator_merges_distinct_latin_and_zh_buckets_and_omits_lifer_photos() {
        let mut acc = SpeciesAccumulator::new();
        {
            let e = acc.entry_for("测试翠鸟", "");
            e.record_photo(Some("2024-03-10"));
            e.photos.push(json!({ "rel_path": "a.jpg" }));
        }
        {
            let e = acc.entry_for("", "Testus alcedo");
            e.record_imported(Some("2024-05-20"));
        }
        // 第三条同时命中已存在的 latin 桶与 zh 桶，必须合并两桶并删除孤儿桶
        {
            let e = acc.entry_for("测试翠鸟", "Testus alcedo");
            e.record_photo(Some("2024-04-15"));
            e.photos.push(json!({ "rel_path": "b.jpg" }));
        }
        let (species, lifer) = acc.finish(photo_engine::protection::ProtectionIndex::global());
        assert_eq!(
            species.len(),
            1,
            "should merge distinct latin/zh buckets into 1"
        );
        let sp = &species[0];
        assert_eq!(sp["zh_name"], json!("测试翠鸟"));
        assert_eq!(sp["latin_name"], json!("Testus alcedo"));
        assert_eq!(sp["photo_count"], json!(2));
        assert_eq!(sp["imported_count"], json!(1));
        assert_eq!(sp["count"], json!(3));
        assert_eq!(sp["first_date"], json!("2024-03-10"));
        assert_eq!(sp["last_date"], json!("2024-05-20"));
        assert_eq!(sp["monthly_counts"][2], json!(1));
        assert_eq!(sp["monthly_counts"][3], json!(1));
        assert_eq!(sp["monthly_counts"][4], json!(1));
        assert_eq!(sp["photos"].as_array().unwrap().len(), 2);

        assert_eq!(lifer.len(), 1);
        assert_eq!(lifer[0]["zh_name"], json!("测试翠鸟"));
        assert!(
            lifer[0].get("photos").is_none(),
            "lifer summary must not duplicate full photos array"
        );
    }

    #[test]
    fn test_province_accumulator_includes_non_gps_and_ignores_empty() {
        let mut acc = ProvinceAccumulator::new();
        acc.record("江苏省", "普通翠鸟", false, true);
        acc.record("江苏省", "白鹭", false, false);
        acc.record("江苏省", "普通翠鸟", true, false);
        acc.record("   ", "麻雀", false, false);
        let list = acc.finish();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["name"], json!("江苏省"));
        assert_eq!(list[0]["code"], json!("CN-32"));
        assert_eq!(list[0]["species_count"], json!(2));
        assert_eq!(list[0]["point_count"], json!(1));
        assert_eq!(list[0]["photo_count"], json!(2));
        assert_eq!(list[0]["imported_count"], json!(1));
    }

    #[test]
    fn test_metadata_uses_active_auto_tags_and_includes_province_and_is_bird() {
        let mut meta = CaptureMeta::from_capture(
            &photo_domain::Capture {
                base_name: "bird".into(),
                source_files: vec![SourceFile {
                    path: PathBuf::from("/tmp/bird.jpg"),
                    format: ImageFormat::Jpeg,
                    file_size: Some(1234),
                }],
                primary_index: 0,
            },
            0,
        );
        meta.taxon_name = Some("丹顶鹤".into());
        meta.gps_lat = Some(32.0603);
        meta.gps_lon = Some(118.7969);
        meta.auto_tags = vec![
            photo_domain::PhotoTag {
                tag_key: "pose:in_flight".into(),
                label: "飞版".into(),
                namespace: "pose".into(),
                plugin_id: "pitta.bundled.bird-pose-tagger".into(),
                confidence: 0.9,
                status: photo_domain::TagStatus::Confirmed,
                show_badge: true,
                updated_at: String::new(),
            },
            photo_domain::PhotoTag {
                tag_key: "pose:perched".into(),
                label: "停栖".into(),
                namespace: "pose".into(),
                plugin_id: "pitta.bundled.bird-pose-tagger".into(),
                confidence: 0.6,
                status: photo_domain::TagStatus::Rejected,
                show_badge: false,
                updated_at: String::new(),
            },
        ];
        let photo = LibraryPhoto::from_capture(
            &meta,
            "bird.jpg".into(),
            PathBuf::from("/tmp/bird.jpg"),
            ImageFormat::Jpeg,
        );
        let snap = LibrarySnapshot::default();
        let md = photo.metadata_json(&snap);
        let tags: Vec<String> = md["tags"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        assert_eq!(tags, vec!["飞版".to_string()]);
        assert_eq!(md["is_bird"], json!(true));
        assert!(
            md["province"].as_str().is_some_and(|p| p.contains("江苏")),
            "expected Jiangsu province, got {:?}",
            md["province"]
        );
    }

    #[test]
    fn test_state_snapshot_key_decoupled_from_pipeline_version() {
        let mut state = AppState::new();
        let k1 = state_snapshot_key(&state);
        state.pipeline_version = state.pipeline_version.wrapping_add(42);
        let k2 = state_snapshot_key(&state);
        assert_eq!(
            k1, k2,
            "filtering/sorting pipeline_version must not invalidate snapshot"
        );

        state.bump_library_content_revision();
        let k3 = state_snapshot_key(&state);
        assert_ne!(k2, k3, "library content mutation must invalidate snapshot");

        state.bump_lifer_revision();
        let k4 = state_snapshot_key(&state);
        assert_ne!(k3, k4, "lifer revision must invalidate snapshot");
    }

    #[test]
    fn test_rendered_png_response_applies_crop_from_folder_db() {
        let root = std::env::temp_dir().join(format!(
            "pt_render_asset_crop_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let img_path = root.join("sample.png");
        let img = image::RgbImage::from_pixel(200, 100, image::Rgb([120, 180, 220]));
        img.save(&img_path).unwrap();

        let db = photo_engine::folder_db::FolderDb::open_in_dir(&root).unwrap();
        let mut adj = AdjustParams::default();
        adj.crop.left = 0.25;
        adj.crop.right = 0.75;
        adj.crop.top = 0.0;
        adj.crop.bottom = 1.0;
        db.put_adjustments("sample.png", &adj).unwrap();

        let meta = CaptureMeta::from_capture(
            &photo_domain::Capture {
                base_name: "sample".into(),
                source_files: vec![SourceFile {
                    path: img_path.clone(),
                    format: ImageFormat::Png,
                    file_size: Some(100),
                }],
                primary_index: 0,
            },
            0,
        );
        let photo =
            LibraryPhoto::from_capture(&meta, "sample.png".into(), img_path, ImageFormat::Png);
        let snap = LibrarySnapshot {
            folder: Some(root.clone()),
            folder_db: Some(db),
            initialized: true,
            ..LibrarySnapshot::default()
        };
        let out = rendered_png_response(&photo, &snap, "sample.png", 7680).unwrap();
        assert_eq!(out["width"], json!(100));
        assert_eq!(out["height"], json!(100));
        assert!(!out["image_png_b64"].as_str().unwrap_or("").is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_ingest_open_rejects_missing_or_file_source() {
        let state = AppState::new();
        sync_plugin_library_snapshot(&state);
        let backend = UiLibraryBackend;

        let missing = backend.ingest_open(&json!({
            "source": "/nonexistent/pitta-ingest-path-xyz-12345"
        }));
        assert!(missing.is_err());

        let tmp_file =
            std::env::temp_dir().join(format!("pt_ingest_not_dir_{}.txt", std::process::id()));
        std::fs::write(&tmp_file, b"hello").unwrap();
        let not_dir = backend.ingest_open(&json!({
            "source": tmp_file.to_string_lossy()
        }));
        let _ = std::fs::remove_file(&tmp_file);
        assert!(not_dir.is_err());
    }
}
