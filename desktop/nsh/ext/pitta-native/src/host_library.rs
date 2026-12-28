//! 宿主图库服务后端（`HostLibraryBackend`）实现与快照同步。
//!
//! 由于 `pitta-state` 的 `State` 绑定在引擎线程（含 `Cell`/`RefCell`），而 `photo-plugin`
//! 的 Socket 传输层会在独立工作线程并发调用 `HostLibraryBackend`，因此本模块采用
//! 无锁竞争的不可变快照（`Arc<LibrarySnapshot>`）模式：
//! - 引擎线程在插件初始化/目录变更/选择变更时调用 [`sync_snapshot_from_state`] 更新快照；
//! - 工作线程读取快照后立刻释放 `RwLock`，绝不在持锁期间访问 `StateStore` 或执行 IO；
//! - 变更类 RPC（如 `recognition_set_config` / `recognition_mutate_subject` / `ingest_open`）
//!   仅向互斥队列压入 [`PendingHostAction`]，由引擎线程按需 drain，彻底避免死锁。

use std::collections::{BTreeSet, HashMap};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Once, OnceLock, RwLock};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::ImageDecoder as _;
use photo_domain::{CaptureMeta, Flag, ImageFormat, Rating, RecognitionStatus};
use photo_plugin::host_services::{
    set_library_backend, validate_rel_path,
};
use photo_plugin::HostLibraryBackend;
use pitta_state::{Applied, RevisionDomain, State, StateStore};
use serde_json::{Value, json};

/// 插件通过宿主 RPC 或异步副作用发起、等待引擎线程应用的写操作。
#[derive(Debug, Clone)]
pub enum PendingHostAction {
    UpdateRecognitionConfig(Value),
    MutateSubject(Value),
    OpenImportWorkspace {
        source: Option<String>,
        #[allow(dead_code)]
        mode: String,
        #[allow(dead_code)]
        recursive: bool,
        #[allow(dead_code)]
        skip_duplicates: bool,
    },
    SetStatus {
        message: String,
    },
    DispatchSlotEvent {
        plugin_id: String,
        slot_id: String,
        event: photo_plugin::UiEvent,
    },
    FinishBackgroundJob {
        plugin_id: String,
        job_id: String,
        status_message: Option<String>,
        granted: Vec<photo_plugin::PluginPermission>,
        effects: Vec<photo_plugin::HostEffect>,
    },
    SyncPluginSettings,
}

/// 向宿主待处理队列压入一条引擎线程动作（线程安全，绝不持有 `StateStore` 锁）。
pub fn enqueue_host_action(action: PendingHostAction) {
    pending_actions_slot().lock().push(action);
}

#[derive(Clone)]
struct LibraryPhoto {
    rel_path: String,
    abs_path: PathBuf,
    base_name: String,
    is_image: bool,
    is_lifer: bool,
    location_name: Option<String>,
    province: Option<String>,
    capture: CaptureMeta,
}

impl LibraryPhoto {
    fn to_list_json(&self) -> Value {
        let subjects: Vec<Value> = self
            .capture
            .subjects
            .iter()
            .map(|s| json!({ "display_name": s.display_name, "latin_name": s.latin_name }))
            .collect();
        let is_bird = photo_engine::protection::ProtectionIndex::global()
            .lookup_capture(&self.capture)
            .is_some();
        json!({
            "rel_path": self.rel_path,
            "base_name": self.base_name,
            "is_image": self.is_image,
            "date_taken": self.capture.date_taken,
            "file_size": self.capture.file_size,
            "rating": rating_to_u8(self.capture.rating),
            "flag": self.capture.flag.map(flag_str),
            "taxon_name": self.capture.taxon_name,
            "subjects": subjects,
            "quality_score": self.capture.quality_score,
            "subject_sharpness": self.capture.subject_sharpness,
            "head_sharpness": self.capture.head_sharpness,
            "aesthetic_score": self.capture.aesthetic_score,
            "taxon_bbox": self.capture.taxon_bbox.map(|b| [b.x1, b.y1, b.x2, b.y2]),
            "is_bird": is_bird,
            "has_gps": pitta_model::has_valid_gps(&self.capture),
            "gps_lat": self.capture.gps_lat,
            "gps_lon": self.capture.gps_lon,
        })
    }

    fn to_metadata_json(&self, folder: Option<&Path>) -> Value {
        let m = &self.capture;
        let subjects: Vec<Value> = m
            .subjects
            .iter()
            .map(|s| {
                json!({
                    "index": s.index,
                    "display_name": s.display_name,
                    "latin_name": s.latin_name,
                    "confidence": s.confidence,
                    "verified": s.verified,
                    "bbox": [s.bbox.x1, s.bbox.y1, s.bbox.x2, s.bbox.y2],
                })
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
        let gps = m.gps_lat.zip(m.gps_lon);
        json!({
            "folder": folder.map(|p| p.to_string_lossy().to_string()),
            "rel_path": self.rel_path,
            "primary_path": m.primary_path,
            "file_name": self.abs_path.file_name().and_then(|n| n.to_str()).unwrap_or(""),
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
            "has_gps": pitta_model::has_valid_gps(m),
            "gps_lat": m.gps_lat,
            "gps_lon": m.gps_lon,
            "gps": gps,
            "location": self.location_name,
            "province": self.province,
            "is_lifer": self.is_lifer,
            "rating": rating_to_u8(m.rating),
            "flag": m.flag.map(flag_str),
            "color_label": color_label,
            "keywords": m.keywords,
            "taxon_name": m.taxon_name,
            "species_latin": m.subjects.first().map(|s| s.latin_name.clone()).filter(|s| !s.is_empty()),
            "subjects": subjects,
            "quality_score": m.quality_score,
            "subject_sharpness": m.subject_sharpness,
            "head_sharpness": m.head_sharpness,
            "aesthetic_score": m.aesthetic_score,
        })
    }
}

#[derive(Clone)]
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

impl Default for RecognitionConfigSnapshot {
    fn default() -> Self {
        Self {
            detection_source: "yolo",
            recognition_country: "CN".to_owned(),
            recognition_region: String::new(),
            recognition_classifier_mode: "auto",
            tile_detection: "auto",
            recognition_max_subjects: 5,
            recognition_review_threshold: 50.0,
            recognition_review_gap_threshold: 3.0,
            recognizer_idle_unload_minutes: 10,
            force_overwrite: false,
        }
    }
}

#[derive(Clone)]
struct LibrarySnapshot {
    initialized: bool,
    folder: Option<PathBuf>,
    photos: Vec<LibraryPhoto>,
    photo_index: HashMap<String, usize>,
    folder_db: Option<photo_engine::folder_db::FolderDb>,
    global_db: Option<photo_engine::global_db::GlobalDb>,
    recognizer_resident: bool,
    recognition_config: RecognitionConfigSnapshot,
    active_photo_rel_path: Option<String>,
    selected_subject_index: Option<u32>,
    cluster_species: Option<String>,
    review_queue: (usize, usize),
    providers_json: Value,
    snapshot_key: u64,
}

impl Default for LibrarySnapshot {
    fn default() -> Self {
        Self {
            initialized: false,
            folder: None,
            photos: Vec::new(),
            photo_index: HashMap::new(),
            folder_db: None,
            global_db: None,
            recognizer_resident: false,
            recognition_config: RecognitionConfigSnapshot::default(),
            active_photo_rel_path: None,
            selected_subject_index: None,
            cluster_species: None,
            review_queue: (0, 0),
            providers_json: json!({
                "detectors": [],
                "embedders": [],
                "taxon_indices": [],
                "specialists": [],
                "catalog_available": false,
            }),
            snapshot_key: 0,
        }
    }
}

impl LibrarySnapshot {
    fn find_photo(&self, rel_path: &str) -> Option<&LibraryPhoto> {
        let key = normalize_rel_path(rel_path);
        self.photo_index.get(&key).and_then(|&idx| self.photos.get(idx))
    }
}

fn snapshot_slot() -> &'static RwLock<Arc<LibrarySnapshot>> {
    static SNAPSHOT: OnceLock<RwLock<Arc<LibrarySnapshot>>> = OnceLock::new();
    SNAPSHOT.get_or_init(|| RwLock::new(Arc::new(LibrarySnapshot::default())))
}

#[cfg(test)]
thread_local! {
    static TEST_SNAPSHOT_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_SNAPSHOT_OVERRIDE: std::cell::RefCell<Option<Arc<LibrarySnapshot>>> =
        const { std::cell::RefCell::new(None) };
}

fn current_snapshot() -> Arc<LibrarySnapshot> {
    #[cfg(test)]
    if let Some(local) = TEST_SNAPSHOT_OVERRIDE.with(|slot| slot.borrow().clone()) {
        return local;
    }
    snapshot_slot()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// 返回待消费的宿主写操作队列。
/// - 生产环境为进程全局队列（Socket 工作线程入队，引擎线程 drain）；
/// - 单元测试环境下按线程隔离，避免并发测试线程互相抢走彼此入队的 `PendingHostAction`。
#[cfg(not(test))]
fn pending_actions_slot() -> Arc<parking_lot::Mutex<Vec<PendingHostAction>>> {
    static ACTIONS: OnceLock<Arc<parking_lot::Mutex<Vec<PendingHostAction>>>> = OnceLock::new();
    Arc::clone(ACTIONS.get_or_init(|| Arc::new(parking_lot::Mutex::new(Vec::new()))))
}

#[cfg(test)]
fn pending_actions_slot() -> Arc<parking_lot::Mutex<Vec<PendingHostAction>>> {
    thread_local! {
        static TEST_ACTIONS: Arc<parking_lot::Mutex<Vec<PendingHostAction>>> =
            Arc::new(parking_lot::Mutex::new(Vec::new()));
    }
    TEST_ACTIONS.with(Arc::clone)
}

fn normalize_rel_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_owned();
    }
    s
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

fn flag_str(flag: Flag) -> &'static str {
    match flag {
        Flag::Pick => "pick",
        Flag::Reject => "reject",
    }
}

fn is_valid_coord(lat: f64, lon: f64) -> bool {
    lat.is_finite()
        && lon.is_finite()
        && (-90.0..=90.0).contains(&lat)
        && (-180.0..=180.0).contains(&lon)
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

fn parse_detection_source_code(raw: &str) -> Option<photo_config::DetectionSource> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "yolo" | "auto" => Some(photo_config::DetectionSource::Yolo),
        "focus" | "af" => Some(photo_config::DetectionSource::Focus),
        _ => None,
    }
}

fn parse_classifier_mode_code(raw: &str) -> Option<photo_config::RecognitionClassifierMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Some(photo_config::RecognitionClassifierMode::Auto),
        "birdtrace" | "birdtrace_only" => {
            Some(photo_config::RecognitionClassifierMode::BirdTraceOnly)
        }
        "bioclip" | "bioclip_only" => Some(photo_config::RecognitionClassifierMode::BioClipOnly),
        _ => None,
    }
}

fn parse_tile_detection_code(raw: &str) -> Option<photo_config::TileDetectionMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Some(photo_config::TileDetectionMode::Auto),
        "always" | "on" => Some(photo_config::TileDetectionMode::Always),
        "off" | "disabled" => Some(photo_config::TileDetectionMode::Off),
        _ => None,
    }
}

fn state_fingerprint(state: &State) -> u64 {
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
    state.items.len().hash(&mut h);
    state.lifer_paths.len().hash(&mut h);
    state.selected_indices.hash(&mut h);
    state.selected_subject_index.hash(&mut h);
    state.subject_cluster_species.hash(&mut h);
    state.recognize_force_overwrite.hash(&mut h);
    state.recognizer_resident.load(Ordering::Relaxed).hash(&mut h);
    detection_source_code(state.app_config.detection_source).hash(&mut h);
    state.app_config.recognition_country.hash(&mut h);
    state.app_config.recognition_region.hash(&mut h);
    classifier_mode_code(state.app_config.recognition_classifier_mode).hash(&mut h);
    tile_detection_code(state.app_config.tile_detection).hash(&mut h);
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
    state
        .app_config
        .recognizer_idle_unload_minutes
        .hash(&mut h);
    state.app_config.plugins.disabled.len().hash(&mut h);
    h.finish()
}

/// 将当前引擎线程的 `State` 轻量同步到线程安全的 [`LibrarySnapshot`]。
pub fn sync_snapshot_from_state(state: &State) {
    if state.persist_config && !cfg!(test) && !state.app_config.plugins.settings.is_empty() {
        photo_plugin::host_services::merge_missing_plugin_settings(
            state.app_config.plugins.settings.clone(),
        );
    }
    let key = state_fingerprint(state);
    {
        let guard = snapshot_slot().read().unwrap_or_else(|e| e.into_inner());
        if guard.initialized && guard.snapshot_key == key {
            return;
        }
    }
    let folder = state.current_dir.clone();
    let mut photos = Vec::with_capacity(state.items.len());
    let mut photo_index = HashMap::with_capacity(state.items.len());
    let rt = state.app_config.recognition_review_threshold;
    let rg = state.app_config.recognition_review_gap_threshold;
    let mut review_photos = 0usize;
    let mut review_subjects = 0usize;
    for meta in &state.items {
        let abs_path = PathBuf::from(&meta.primary_path);
        let rel_path = pitta_state::state::rel_path_for_capture(folder.as_deref(), &meta.primary_path);
        let norm_rel = normalize_rel_path(&rel_path);
        if !photo_index.contains_key(&norm_rel) {
            photo_index.insert(norm_rel, photos.len());
        }
        let is_lifer = state.lifer_paths.contains(&meta.primary_path);
        let location_name = state.location_label_for_item(meta);
        let province = meta
            .gps_lat
            .zip(meta.gps_lon)
            .filter(|&(lat, lon)| is_valid_coord(lat, lon))
            .and_then(|(lat, lon)| {
                photo_engine::geo::offline_province_for_coord(lat, lon).map(|p| p.name.to_owned())
            });
        let nr = meta.needs_review_count(rt, rg);
        if nr > 0 {
            review_photos += 1;
            review_subjects += nr;
        }
        photos.push(LibraryPhoto {
            rel_path,
            abs_path,
            base_name: meta.base_name.clone(),
            is_image: meta.is_image(),
            is_lifer,
            location_name,
            province,
            capture: meta.clone(),
        });
    }
    let active_photo_rel_path = state
        .selected_indices
        .first()
        .and_then(|&i| state.items.get(i))
        .map(|m| {
            normalize_rel_path(&pitta_state::state::rel_path_for_capture(
                folder.as_deref(),
                &m.primary_path,
            ))
        });
    let catalog_available = pitta_tasks::default_catalog_path().is_some_and(|p| p.is_file())
        || photo_config::data_root()
            .map(|r| r.join("data").join("bird_catalog.db").is_file())
            .unwrap_or(false);
    let is_provider_enabled = |id: &str| !state.app_config.plugins.disabled.contains(id);
    let providers_json = json!({
        "detectors": [
            { "id": "pitta.detector.bird", "name": "专职鸟类高召回检测器（YOLO11s）", "enabled": is_provider_enabled("pitta.detector.bird") },
            { "id": "pitta.detector.general", "name": "通用生物主体检测器（YOLOv8s-OIV7）", "enabled": is_provider_enabled("pitta.detector.general") },
        ],
        "embedders": [
            { "id": "pitta.classifier.bioclip25", "name": "BioCLIP 2.5 全物种识别", "enabled": is_provider_enabled("pitta.classifier.bioclip25") },
        ],
        "taxon_indices": [],
        "specialists": [
            { "id": "pitta.classifier.birdtrace", "name": "BirdTrace 鸟类专精识别", "enabled": is_provider_enabled("pitta.classifier.birdtrace") },
        ],
        "catalog_available": catalog_available,
    });
    let next = LibrarySnapshot {
        initialized: true,
        folder,
        photos,
        photo_index,
        folder_db: state.folder_db.clone(),
        global_db: state.global_db.clone(),
        recognizer_resident: state.recognizer_resident.load(Ordering::Relaxed),
        recognition_config: RecognitionConfigSnapshot {
            detection_source: detection_source_code(state.app_config.detection_source),
            recognition_country: state.app_config.recognition_country.clone(),
            recognition_region: state.app_config.recognition_region.clone(),
            recognition_classifier_mode: classifier_mode_code(
                state.app_config.recognition_classifier_mode,
            ),
            tile_detection: tile_detection_code(state.app_config.tile_detection),
            recognition_max_subjects: state.app_config.recognition_max_subjects,
            recognition_review_threshold: rt,
            recognition_review_gap_threshold: rg,
            recognizer_idle_unload_minutes: state.app_config.recognizer_idle_unload_minutes,
            force_overwrite: state.recognize_force_overwrite,
        },
        active_photo_rel_path,
        selected_subject_index: state.selected_subject_index,
        cluster_species: state.subject_cluster_species.clone(),
        review_queue: (review_photos, review_subjects),
        providers_json,
        snapshot_key: key,
    };
    let arc = Arc::new(next);
    #[cfg(test)]
    TEST_SNAPSHOT_ACTIVE.with(|active| {
        if active.get() {
            TEST_SNAPSHOT_OVERRIDE.with(|slot| {
                *slot.borrow_mut() = Some(Arc::clone(&arc));
            });
        }
    });
    *snapshot_slot().write().unwrap_or_else(|e| e.into_inner()) = arc;
}

/// 取出并清空等待引擎线程消费的宿主写操作。
pub fn take_pending_host_actions() -> Vec<PendingHostAction> {
    std::mem::take(&mut *pending_actions_slot().lock())
}

/// 在引擎线程上应用由插件 RPC 入队的写操作（返回应用条数）。
pub fn drain_pending_host_actions(store: &StateStore) -> usize {
    let actions = take_pending_host_actions();
    let count = actions.len();
    for action in actions {
        match action {
            PendingHostAction::UpdateRecognitionConfig(params) => {
                let recognizer_arc = store.apply(|state| {
                    if let Some(src) = params
                        .get("detection_source")
                        .and_then(Value::as_str)
                        .and_then(parse_detection_source_code)
                    {
                        state.app_config.detection_source = src;
                    }
                    if let Some(country) = params.get("recognition_country").and_then(Value::as_str)
                    {
                        state.app_config.recognition_country = country.trim().to_owned();
                    }
                    if let Some(region) = params.get("recognition_region").and_then(Value::as_str) {
                        state.app_config.recognition_region = region.trim().to_owned();
                    }
                    if let Some(mode) = params
                        .get("recognition_classifier_mode")
                        .and_then(Value::as_str)
                        .and_then(parse_classifier_mode_code)
                    {
                        state.app_config.recognition_classifier_mode = mode;
                    }
                    if let Some(tile) = params
                        .get("tile_detection")
                        .and_then(Value::as_str)
                        .and_then(parse_tile_detection_code)
                    {
                        state.app_config.tile_detection = tile;
                    }
                    if let Some(th) = params
                        .get("recognition_review_threshold")
                        .and_then(Value::as_f64)
                        && th.is_finite()
                    {
                        state.app_config.recognition_review_threshold = (th as f32).clamp(1.0, 99.0);
                    }
                    if let Some(gap) = params
                        .get("recognition_review_gap_threshold")
                        .and_then(Value::as_f64)
                        && gap.is_finite()
                    {
                        state.app_config.recognition_review_gap_threshold =
                            (gap as f32).clamp(0.0, 50.0);
                    }
                    if let Some(idle_min) = params
                        .get("recognizer_idle_unload_minutes")
                        .and_then(Value::as_u64)
                    {
                        state.app_config.recognizer_idle_unload_minutes =
                            (idle_min.min(u32::MAX as u64)) as u32;
                    }
                    if let Some(force) = params.get("force_overwrite").and_then(Value::as_bool) {
                        state.recognize_force_overwrite = force;
                    }
                    if let Some(max_sub) =
                        params.get("recognition_max_subjects").and_then(Value::as_u64)
                    {
                        state.app_config.recognition_max_subjects = (max_sub as usize).clamp(1, 64);
                    }
                    if state.persist_config && !cfg!(test) {
                        state.save_config();
                    }
                    sync_snapshot_from_state(state);
                    let region_spec = photo_recognize::format_region_spec(
                        &state.app_config.recognition_country,
                        &state.app_config.recognition_region,
                    );
                    (
                        (Arc::clone(&state.recognizer), region_spec),
                        Applied::domain(RevisionDomain::Config),
                    )
                });
                // 在 StateStore 锁外非阻塞同步常驻识别器地区过滤，绝不反向等待造成死锁
                let (rec_slot, region_spec) = recognizer_arc;
                if let Some(mut guard) = rec_slot.try_lock()
                    && let Some(rec) = guard.as_mut()
                {
                    rec.set_region(&region_spec);
                }
            }
            PendingHostAction::MutateSubject(params) => {
                let req_str = params.to_string();
                let _ = crate::plugins::mutate_subject_on(store, &req_str);
            }
            PendingHostAction::SyncPluginSettings => {
                store.apply(|state| {
                    let merged = photo_plugin::host_services::recognition_host_context().plugin_settings;
                    for (ns, table) in merged {
                        let dst = state.app_config.plugins.settings.entry(ns).or_default();
                        for (k, v) in table {
                            dst.insert(k, v);
                        }
                    }
                    if state.persist_config && !cfg!(test) {
                        state.save_config();
                    }
                    ((), Applied::domain(RevisionDomain::Config))
                });
            }
            PendingHostAction::OpenImportWorkspace { source, .. } => {
                store.apply(|state| {
                    state.try_open_dialog(pitta_state::ActiveDialog::Import);
                    if let Some(src) = source {
                        state.set_status_message(format!("已打开导入工作区：{src}"));
                    }
                    ((), Applied::domain(RevisionDomain::View))
                });
            }
            PendingHostAction::SetStatus { message } => {
                store.apply(|state| {
                    state.set_status_message(message);
                    ((), Applied::domain(RevisionDomain::View))
                });
            }
            PendingHostAction::DispatchSlotEvent {
                plugin_id,
                slot_id,
                event,
            } => {
                if let Ok(event_json) = serde_json::to_string(&event) {
                    let _ = crate::plugins::dispatch_event_json(&plugin_id, &slot_id, &event_json);
                }
            }
            PendingHostAction::FinishBackgroundJob {
                plugin_id,
                job_id,
                status_message,
                granted,
                effects,
            } => {
                store.apply(|state| {
                    state
                        .active_plugin_jobs
                        .retain(|j| !(j.plugin_id == plugin_id && j.id == job_id));
                    if let Some(msg) = status_message {
                        state.set_status_message(msg);
                    }
                    let mut applied = Applied::domain(RevisionDomain::Tasks);
                    applied.insert(RevisionDomain::View);
                    ((), applied)
                });
                if !effects.is_empty() {
                    let _ = crate::plugins::apply_checked_effects(
                        &plugin_id,
                        &granted,
                        &effects,
                        store,
                    );
                }
            }
        }
    }
    count
}

fn decode_oriented_image(path: &Path) -> Result<image::DynamicImage, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("读取图片失败：{e}"))?;
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("识别图片格式失败：{e}"))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| format!("创建图片解码器失败：{e}"))?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img =
        image::DynamicImage::from_decoder(decoder).map_err(|e| format!("解码图片失败：{e}"))?;
    img.apply_orientation(orientation);
    Ok(img)
}

fn encode_png_response(img: &image::DynamicImage, max_side: u32) -> Result<Value, String> {
    let side = max_side.max(32);
    let resized = if img.width().max(img.height()) > side {
        img.resize(side, side, image::imageops::FilterType::Triangle)
    } else {
        img.clone()
    };
    let mut buf = Cursor::new(Vec::new());
    resized
        .write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|e| format!("编码 PNG 失败：{e}"))?;
    let b64 = BASE64.encode(buf.into_inner());
    Ok(json!({
        "image_png_b64": b64,
        "width": resized.width(),
        "height": resized.height(),
    }))
}

fn decode_photo_png(photo: &LibraryPhoto, rel_path: &str, max_side: u32) -> Result<Value, String> {
    let format = photo
        .abs_path
        .extension()
        .and_then(|e| e.to_str())
        .and_then(ImageFormat::from_extension)
        .unwrap_or(ImageFormat::Other);
    if matches!(format, ImageFormat::Raw(_)) {
        let jpeg = photo_engine::thumbnail::extract_raw_embedded_jpeg(&photo.abs_path)
            .or_else(|_| photo_engine::thumbnail::decode_raw_preview(&photo.abs_path, max_side))
            .map_err(|e| format!("解码 RAW 预览失败 ({rel_path})：{e}"))?;
        let img = image::load_from_memory(&jpeg)
            .map_err(|e| format!("解析 RAW 预览字节失败 ({rel_path})：{e}"))?;
        return encode_png_response(&img, max_side);
    }
    let img = decode_oriented_image(&photo.abs_path)
        .map_err(|e| format!("解码照片失败 ({rel_path})：{e}"))?;
    encode_png_response(&img, max_side)
}

fn build_active_photo_recognition_json(photo: &LibraryPhoto, snap: &LibrarySnapshot) -> Value {
    let rt = snap.recognition_config.recognition_review_threshold;
    let rg = snap.recognition_config.recognition_review_gap_threshold;
    let subjects: Vec<Value> = photo
        .capture
        .subjects
        .iter()
        .map(|s| {
            let candidates: Vec<Value> = s
                .candidates
                .iter()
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
                "verified": s.verified,
                "source": format!("{:?}", s.source).to_ascii_lowercase(),
                "needs_review": s.needs_review(rt, rg),
                "bbox": [s.bbox.x1, s.bbox.y1, s.bbox.x2, s.bbox.y2],
                "candidates": candidates,
            })
        })
        .collect();
    json!({
        "rel_path": photo.rel_path,
        "base_name": photo.base_name,
        "taxon_name": photo.capture.taxon_name,
        "human_verified": photo.capture.human_verified,
        "status": photo.capture.recognition_status.map(|s| s.as_str()),
        "subjects": subjects,
    })
}

/// 实现 `photo_plugin::HostLibraryBackend` 的 nsh 宿主图库后端。
pub struct NativeLibraryBackend;

impl HostLibraryBackend for NativeLibraryBackend {
    fn list(&self) -> Result<Value, String> {
        let snap = current_snapshot();
        let photos: Vec<Value> = snap.photos.iter().map(LibraryPhoto::to_list_json).collect();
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
        decode_photo_png(photo, rel_path, max_side)
    }

    fn observations(&self) -> Result<Value, String> {
        let snap = current_snapshot();
        let folder_str = snap
            .folder
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut out: Vec<Value> = Vec::new();
        for photo in &snap.photos {
            let m = &photo.capture;
            if m.recognition_status == Some(RecognitionStatus::Unrecognized) {
                continue;
            }
            let needs_review = m.recognition_status == Some(RecognitionStatus::NeedsReview);
            let (lat, lng) = m.gps_lat.zip(m.gps_lon).map(|(a, b)| (Some(a), Some(b))).unwrap_or((None, None));
            if !m.subjects.is_empty() {
                for s in &m.subjects {
                    if s.latin_name.trim().is_empty() && s.display_name.trim().is_empty() {
                        continue;
                    }
                    out.push(json!({
                        "folder": folder_str,
                        "rel_path": photo.rel_path,
                        "subject_index": s.index,
                        "sci_name": s.latin_name,
                        "zh_name": s.display_name,
                        "observed_at": m.date_taken,
                        "lat": lat,
                        "lng": lng,
                        "location_name": photo.location_name,
                        "notes": if needs_review { Some("待确认") } else { None },
                    }));
                }
            } else if let Some(ref taxon) = m.taxon_name
                && !taxon.trim().is_empty()
            {
                let latin = photo_engine::protection::ProtectionIndex::global()
                    .latin_for_cn(taxon)
                    .unwrap_or("");
                out.push(json!({
                    "folder": folder_str,
                    "rel_path": photo.rel_path,
                    "subject_index": 0,
                    "sci_name": latin,
                    "zh_name": taxon,
                    "observed_at": m.date_taken,
                    "lat": lat,
                    "lng": lng,
                    "location_name": photo.location_name,
                    "notes": if needs_review { Some("待确认") } else { None },
                }));
            }
        }
        Ok(json!({ "observations": out }))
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
            .map(str::to_owned)
            .or_else(|| cn.and_then(|name| index.latin_for_cn(name).map(str::to_owned)));
        Ok(json!({ "cn_level": cn_level, "iucn": iucn, "latin_name": resolved_latin }))
    }

    fn recognize_audio(&self, _params: &Value) -> Result<Value, String> {
        Err("nsh 宿主当前未加载声纹识别模型".to_owned())
    }

    fn metadata(&self, params: &Value) -> Result<Value, String> {
        let rel_path = params
            .get("rel_path")
            .and_then(Value::as_str)
            .ok_or_else(|| "host.library.metadata 缺少 rel_path".to_owned())?;
        validate_rel_path(rel_path)?;
        let snap = current_snapshot();
        let photo = snap
            .find_photo(rel_path)
            .ok_or_else(|| format!("当前目录未找到照片：{rel_path}"))?;
        Ok(photo.to_metadata_json(snap.folder.as_deref()))
    }

    fn import_records(&self, params: &Value) -> Result<Value, String> {
        let snap = current_snapshot();
        let db = snap
            .global_db
            .as_ref()
            .ok_or_else(|| "全局观鸟数据库未就绪，无法导入历史记录".to_owned())?;
        let records = params
            .get("records")
            .and_then(Value::as_array)
            .ok_or_else(|| "host.records.import 缺少 records 数组".to_owned())?;
        let dedup_photos = params
            .get("deduplicate_against_photos")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let dry_run = params
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let now = {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            format!("{secs}")
        };
        let mut sightings = Vec::with_capacity(records.len());
        for rec in records {
            let source = rec
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("ebird")
                .trim()
                .to_owned();
            let species_cn = rec
                .get("zh_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let latin_name = rec
                .get("sci_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let en_name = rec
                .get("en_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let obs_date = rec
                .get("observed_at")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if (species_cn.is_empty() && latin_name.is_empty()) || obs_date.is_empty() {
                continue;
            }
            let count = rec
                .get("count")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .max(1) as u32;
            let province = rec
                .get("province")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let location_name = rec
                .get("location_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let lat = rec.get("lat").and_then(Value::as_f64);
            let lon = rec.get("lng").and_then(Value::as_f64);
            let submission_id = rec
                .get("submission_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let note = rec
                .get("notes")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let dedup_key = rec
                .get("dedup_key")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    let sp = if !latin_name.is_empty() {
                        latin_name.to_ascii_lowercase()
                    } else {
                        species_cn.to_lowercase()
                    };
                    format!("{source}|{sp}|{obs_date}|{}", location_name.to_lowercase())
                });
            sightings.push(photo_engine::global_db::ImportedSighting {
                id: 0,
                source,
                dedup_key,
                species_cn: if !species_cn.is_empty() {
                    species_cn
                } else {
                    latin_name.clone()
                },
                latin_name,
                en_name,
                obs_date,
                count,
                province,
                location_name,
                lat,
                lon,
                submission_id,
                note,
                imported_at: now.clone(),
            });
        }
        if dry_run {
            let existing_keys = db
                .existing_import_dedup_keys()
                .map_err(|e| format!("读取已导入去重键失败：{e}"))?;
            let photo_keys = if dedup_photos {
                db.existing_photo_species_dates()
                    .map_err(|e| format!("读取照片观测索引失败：{e}"))?
            } else {
                std::collections::HashSet::new()
            };
            let mut batch_seen = std::collections::HashSet::new();
            let mut new_count = 0usize;
            let mut duplicate_imported_count = 0usize;
            let mut photo_overlap_count = 0usize;
            let mut rows_out = Vec::with_capacity(sightings.len());
            for s in &sightings {
                let status = if !batch_seen.insert(s.dedup_key.as_str())
                    || existing_keys.contains(&s.dedup_key)
                {
                    duplicate_imported_count += 1;
                    "duplicate_imported"
                } else if dedup_photos
                    && (photo_keys.contains(&(s.species_cn.clone(), s.obs_date.clone()))
                        || (!s.latin_name.is_empty()
                            && photo_keys.contains(&(s.latin_name.clone(), s.obs_date.clone()))))
                {
                    photo_overlap_count += 1;
                    "covered_by_photo"
                } else {
                    new_count += 1;
                    "new"
                };
                rows_out.push(json!({
                    "dedup_key": s.dedup_key,
                    "status": status,
                }));
            }
            Ok(json!({
                "total": sightings.len(),
                "new_count": new_count,
                "duplicate_imported_count": duplicate_imported_count,
                "photo_overlap_count": photo_overlap_count,
                "rows": rows_out,
            }))
        } else {
            let stats = db
                .insert_imported_sightings(&sightings, dedup_photos)
                .map_err(|e| format!("写入历史观鸟记录失败：{e}"))?;
            Ok(json!({
                "total": sightings.len(),
                "imported": stats.inserted,
                "skipped": stats.skipped_duplicate + stats.skipped_photo_overlap,
                "duplicate_imported_count": stats.skipped_duplicate,
                "photo_overlap_count": stats.skipped_photo_overlap,
            }))
        }
    }

    fn global_stats(&self, _params: &Value) -> Result<Value, String> {
        let snap = current_snapshot();
        let mut species_set: BTreeSet<String> = BTreeSet::new();
        let mut provinces_set: BTreeSet<String> = BTreeSet::new();
        let mut point_count = 0u64;
        let mut lifer_count = 0u64;
        let mut global_photo_keys: BTreeSet<(String, String)> = BTreeSet::new();

        // 优先从 GlobalDb 聚合跨目录与历史导入的全量观鸟统计
        if let Some(ref gdb) = snap.global_db {
            if let Ok(stats) = gdb.unified_species_stats() {
                for row in &stats {
                    let name = row.species_name.trim();
                    if !name.is_empty() {
                        species_set.insert(name.to_owned());
                    }
                }
            }
            if let Ok(briefs) = gdb.all_photo_sighting_briefs() {
                for b in briefs {
                    let name = b.species_name.trim();
                    if !name.is_empty() {
                        species_set.insert(name.to_owned());
                    }
                    global_photo_keys.insert((b.folder, b.rel_path));
                }
            }
            if let Ok(geo_rows) = gdb.all_geo_photo_records() {
                for g in geo_rows {
                    if is_valid_coord(g.gps_lat, g.gps_lon) {
                        point_count += 1;
                    }
                    if let Some(prov) = g.province.as_deref().map(str::trim).filter(|s| !s.is_empty())
                    {
                        provinces_set.insert(prov.to_owned());
                    } else if is_valid_coord(g.gps_lat, g.gps_lon)
                        && let Some(p) =
                            photo_engine::geo::offline_province_for_coord(g.gps_lat, g.gps_lon)
                    {
                        provinces_set.insert(p.name.to_owned());
                    }
                }
            }
            if let Ok(imported) = gdb.all_imported_sightings() {
                for imp in imported {
                    let prov = imp.province.trim();
                    if !prov.is_empty() {
                        provinces_set.insert(prov.to_owned());
                    }
                    if let Some((lat, lon)) = imp.lat.zip(imp.lon)
                        && is_valid_coord(lat, lon)
                    {
                        point_count += 1;
                    }
                }
            }
        }

        // 合并当前在线目录（补充尚未刷入 GlobalDb 的新扫/未识别照片及内存 Lifer 计数）
        let cur_folder = snap.folder.as_deref();
        let mut extra_current_photos = 0usize;
        for photo in &snap.photos {
            if let Some(ref name) = photo.capture.taxon_name
                && !name.trim().is_empty()
            {
                species_set.insert(name.trim().to_owned());
            }
            if photo.is_lifer {
                lifer_count += 1;
            }
            let already_in_global = cur_folder
                .map(|dir| {
                    let (f_str, f_rel) =
                        photo_engine::global_db::canonical_photo_key(dir, &photo.rel_path);
                    global_photo_keys.contains(&(f_str, f_rel))
                })
                .unwrap_or(false);
            if !already_in_global {
                extra_current_photos += 1;
                if let Some((lat, lon)) = photo.capture.gps_lat.zip(photo.capture.gps_lon)
                    && is_valid_coord(lat, lon)
                {
                    point_count += 1;
                }
                if let Some(ref prov) = photo.province {
                    provinces_set.insert(prov.clone());
                }
            }
        }

        // 生涯新种（Lifer）至少等于全库已记录独立鸟种总数（每记录到一个独立鸟种即有一次生涯首见）
        let effective_lifer_count = lifer_count.max(species_set.len() as u64);
        let total_photo_count = if global_photo_keys.is_empty() {
            snap.photos.len()
        } else {
            global_photo_keys.len() + extra_current_photos
        };

        Ok(json!({
            "species_count": species_set.len(),
            "province_count": provinces_set.len(),
            "point_count": point_count,
            "lifer_count": effective_lifer_count,
            "photo_count": total_photo_count,
            "folder_db_ready": snap.folder_db.is_some(),
            "global_db_ready": snap.global_db.is_some(),
        }))
    }

    fn ingest_open(&self, params: &Value) -> Result<Value, String> {
        let snap = current_snapshot();
        if !snap.initialized {
            return Err("宿主图库尚未就绪".to_owned());
        }
        let source = params
            .get("source")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_owned())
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
        pending_actions_slot()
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
        decode_photo_png(photo, rel_path, max_side)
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
        if !params.is_object() {
            return Err("host.recognition.set_config 参数必须为 JSON 对象".to_owned());
        }
        pending_actions_slot()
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
            .map(str::to_owned)
            .or_else(|| snap.active_photo_rel_path.clone())
            .ok_or_else(|| "缺少 rel_path 且当前无选中照片".to_owned())?;
        validate_rel_path(&rel_path)?;
        let subject_index = params
            .get("subject_index")
            .and_then(Value::as_u64)
            .ok_or_else(|| "host.recognition.subject_crop 缺少 subject_index".to_owned())?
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
        let img = decode_oriented_image(&photo.abs_path)?;
        let (w, h) = (img.width(), img.height());
        let x1 = (subj.bbox.x1.clamp(0.0, 1.0) * w as f32).floor() as u32;
        let y1 = (subj.bbox.y1.clamp(0.0, 1.0) * h as f32).floor() as u32;
        let x2 = (subj.bbox.x2.clamp(0.0, 1.0) * w as f32).ceil() as u32;
        let y2 = (subj.bbox.y2.clamp(0.0, 1.0) * h as f32).ceil() as u32;
        let cw = x2.saturating_sub(x1).max(1).min(w.saturating_sub(x1));
        let ch = y2.saturating_sub(y1).max(1).min(h.saturating_sub(y1));
        let cropped = img.crop_imm(x1, y1, cw, ch);
        encode_png_response(&cropped, max_edge)
    }

    fn recognition_mutate_subject(&self, params: &Value) -> Result<Value, String> {
        if !params.is_object() {
            return Err("host.recognition.mutate_subject 参数必须为 JSON 对象".to_owned());
        }
        pending_actions_slot()
            .lock()
            .push(PendingHostAction::MutateSubject(params.clone()));
        Ok(json!({ "ok": true, "queued": true }))
    }

    fn recognition_quick_identify(&self, _params: &Value) -> Result<Value, String> {
        let snap = current_snapshot();
        if !snap.recognizer_resident {
            return Ok(json!({
                "ok": true,
                "status": "no_model",
                "candidates": [],
                "message": "未检测到已加载的本地识别模型权重",
            }));
        }
        Ok(json!({
            "ok": true,
            "status": "ready",
            "candidates": [],
            "message": "请在预览或快速识图面板触发推理",
        }))
    }

    fn catalog_search(&self, params: &Value) -> Result<Value, String> {
        let query = params.get("query").and_then(Value::as_str).unwrap_or("");
        let limit = params.get("limit").and_then(Value::as_f64).unwrap_or(24.0);
        let res = crate::plugins::catalog_search_json(query, limit);
        let items = res
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let results: Vec<Value> = items
            .into_iter()
            .map(|row| {
                let cn = row.get("cnName").and_then(Value::as_str).unwrap_or("");
                let latin = row.get("latinName").and_then(Value::as_str).unwrap_or("");
                let prot = row.get("protection").cloned().unwrap_or(Value::Null);
                let display = if !latin.is_empty() {
                    format!("{cn} ({latin})")
                } else {
                    cn.to_owned()
                };
                json!({
                    "display_name": display,
                    "cn_name": cn,
                    "latin_name": latin,
                    "cn_level": prot,
                })
            })
            .collect();
        Ok(json!({ "results": results }))
    }
}

/// 按优先级解析 `photo-inference-broker` 二进制路径（开发态 `nsh dev` 下 `current_exe` 位于 `.nsh/` 目录内）。
fn resolve_dev_broker_binary() -> Option<PathBuf> {
    let bin_name = format!(
        "{}{}",
        photo_plugin::broker::BROKER_BINARY_NAME,
        std::env::consts::EXE_SUFFIX
    );
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(exe_dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        candidates.push(exe_dir.join(&bin_name));
    }
    if let Some(root) = photo_config::data_root() {
        candidates.push(root.join(&bin_name));
        candidates.push(root.join("target").join("release").join(&bin_name));
        candidates.push(root.join("target").join("debug").join(&bin_name));
        if let Some(parent) = root.parent() {
            candidates.push(parent.join("target").join("release").join(&bin_name));
            candidates.push(parent.join("target").join("debug").join(&bin_name));
        }
    }
    let mut starts: Vec<PathBuf> = Vec::new();
    if let Ok(manifest) = std::env::var("CARGO_MANIFEST_DIR") {
        starts.push(PathBuf::from(manifest));
    }
    if let Ok(cwd) = std::env::current_dir() {
        starts.push(cwd);
    }
    for start in starts {
        let mut dir = Some(start);
        for _ in 0..6 {
            let Some(d) = dir else { break };
            candidates.push(d.join("target").join("release").join(&bin_name));
            candidates.push(d.join("target").join("debug").join(&bin_name));
            candidates.push(d.join("desktop").join("target").join("release").join(&bin_name));
            candidates.push(d.join("desktop").join("target").join("debug").join(&bin_name));
            dir = d.parent().map(Path::to_path_buf);
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// 幂等注册宿主图库后端与识别上下文（供进程插件通过 Socket 调用 `host.library.*`）。
pub fn ensure_registered() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        set_library_backend(Arc::new(NativeLibraryBackend));
        let builtin_data_dir = pitta_tasks::resolve_builtin_data_dir()
            .or_else(|| photo_config::data_root().map(|r| r.join("data")));
        let catalog_db = builtin_data_dir
            .as_ref()
            .map(|d| d.join("bird_catalog.db"));
        photo_plugin::host_services::update_recognition_host_paths(builtin_data_dir, catalog_db);
        let env_unset = std::env::var_os("PITTA_INFERENCE_BROKER")
            .map(|v| v.is_empty())
            .unwrap_or(true);
        if env_unset
            && let Some(broker_bin) = resolve_dev_broker_binary()
        {
            photo_plugin::set_inference_broker_binary(broker_bin);
        }
    });
}

#[cfg(test)]
pub(crate) struct TestSnapshotGuard(#[allow(dead_code)] parking_lot::MutexGuard<'static, ()>);

#[cfg(test)]
impl Drop for TestSnapshotGuard {
    fn drop(&mut self) {
        TEST_SNAPSHOT_ACTIVE.with(|a| a.set(false));
        TEST_SNAPSHOT_OVERRIDE.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}

#[cfg(test)]
pub(crate) fn test_snapshot_lock() -> TestSnapshotGuard {
    static LOCK: OnceLock<parking_lot::Mutex<()>> = OnceLock::new();
    let guard = LOCK.get_or_init(|| parking_lot::Mutex::new(())).lock();
    TEST_SNAPSHOT_ACTIVE.with(|a| a.set(true));
    TestSnapshotGuard(guard)
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_domain::{BBox, Capture, CaptureMeta, ImageFormat, SourceFile, SubjectSource, SubjectSummary};
    use photo_plugin::host_services::dispatch_host_service;

    fn sample_state_with_photo(path: PathBuf) -> State {
        let mut state = State::new();
        state.persist_config = false;
        state.global_db = None;
        state.current_dir = path.parent().map(Path::to_path_buf);
        let mut meta = CaptureMeta::from_capture(
            &Capture {
                base_name: "crane".to_owned(),
                source_files: vec![SourceFile {
                    path: path.clone(),
                    format: ImageFormat::Png,
                    file_size: Some(64),
                }],
                primary_index: 0,
            },
            0,
        );
        meta.taxon_name = Some("丹顶鹤".to_owned());
        meta.gps_lat = Some(47.25);
        meta.gps_lon = Some(124.22);
        meta.subjects = vec![SubjectSummary {
            index: 0,
            display_name: "丹顶鹤".to_owned(),
            latin_name: "Grus japonensis".to_owned(),
            confidence: Some(92.0),
            bbox: BBox { x1: 0.1, y1: 0.1, x2: 0.9, y2: 0.9 },
            source: SubjectSource::Auto,
            verified: false,
            failure: photo_domain::RecognitionFailureStage::None,
            gap_to_runner_up: Some(15.0),
            candidates: Vec::new(),
        }];
        state.lifer_paths.insert(path.to_string_lossy().to_string());
        state.items = vec![meta];
        state.recompute_pipeline();
        state.select_single(0);
        state.selected_subject_index = Some(0);
        state
    }

    #[test]
    fn test_host_library_registered_and_rpc_calls_work() {
        let _guard = test_snapshot_lock();
        ensure_registered();
        let dir = std::env::temp_dir().join(format!("pitta-host-lib-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let img_path = dir.join("crane.png");
        image::RgbImage::from_pixel(16, 12, image::Rgb([80, 140, 200]))
            .save(&img_path)
            .unwrap();

        let state = sample_state_with_photo(img_path.clone());
        sync_snapshot_from_state(&state);

        let backend = NativeLibraryBackend;
        let list = backend.list().expect("list ok");
        let photos = list["photos"].as_array().unwrap();
        assert_eq!(photos.len(), 1);
        assert_eq!(photos[0]["taxon_name"].as_str(), Some("丹顶鹤"));

        let thumb = backend.thumbnail("crane.png", 64).expect("thumb ok");
        assert!(thumb["image_png_b64"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(thumb["width"].as_u64(), Some(16));

        assert!(backend.thumbnail("../secret.png", 64).is_err());

        let obs = backend.observations().expect("observations ok");
        assert_eq!(obs["observations"].as_array().unwrap().len(), 1);
        assert_eq!(obs["observations"][0]["sci_name"].as_str(), Some("Grus japonensis"));

        let prot = backend
            .protection(&json!({ "cn_name": "丹顶鹤" }))
            .expect("protection ok");
        assert_eq!(prot["cn_level"].as_str(), Some("class1"));

        let meta = backend
            .metadata(&json!({ "rel_path": "crane.png" }))
            .expect("metadata ok");
        assert_eq!(meta["is_lifer"].as_bool(), Some(true));

        let stats = backend.global_stats(&json!({})).expect("stats ok");
        assert_eq!(stats["species_count"].as_u64(), Some(1));
        assert_eq!(stats["lifer_count"].as_u64(), Some(1));

        let rec = backend.recognition_state().expect("recognition_state ok");
        assert!(rec["active_photo"].is_object());
        assert!(rec["countries"].as_array().is_some_and(|a| !a.is_empty()));

        let crop = backend
            .recognition_subject_crop(&json!({ "rel_path": "crane.png", "subject_index": 0, "max_edge": 64 }))
            .expect("subject_crop ok");
        assert!(crop["image_png_b64"].as_str().is_some_and(|s| !s.is_empty()));

        let cat = backend
            .catalog_search(&json!({ "query": "丹顶鹤", "limit": 5 }))
            .expect("catalog_search ok");
        assert!(cat["results"].as_array().is_some_and(|a| !a.is_empty()));

        // 验证通过 photo_plugin::dispatch_host_service 不再报“宿主图库服务尚未接入”
        let manifest_dir = dir.join("plugin");
        std::fs::create_dir_all(&manifest_dir).unwrap();
        std::fs::write(
            manifest_dir.join("plugin.toml"),
            r#"
schema = 1
id = "test.host.rpc"
name = "Test"
version = "1.0.0"
category = "view"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true
permissions = ["photo.read", "photo.write_metadata"]

[[extensions]]
point = "ui.tool_window"
driver = "declarative_ui"
"#,
        )
        .unwrap();
        let rpc_list = dispatch_host_service(
            "test.host.rpc",
            &manifest_dir,
            "host.library.list",
            json!({}),
        )
        .expect("host.library.list via dispatch_host_service");
        assert!(rpc_list["photos"].is_array());

        // 变更类 RPC 只入队，零死锁
        let store = StateStore::new(state);
        let _ = backend
            .recognition_set_config(&json!({ "recognition_country": "JP", "recognition_review_threshold": 65.0 }))
            .expect("set_config queued");
        let drained = drain_pending_host_actions(&store);
        assert!(drained >= 1);
        store.read(|s| {
            assert_eq!(s.app_config.recognition_country, "JP");
            assert_eq!(s.app_config.recognition_review_threshold, 65.0);
        });

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_host_library_concurrent_reads_no_deadlock() {
        ensure_registered();
        let handles: Vec<_> = (0..4)
            .map(|_| {
                std::thread::spawn(|| {
                    let backend = NativeLibraryBackend;
                    for _ in 0..10 {
                        let _ = backend.list().expect("concurrent list");
                        let _ = backend.recognition_state().expect("concurrent rec state");
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().expect("thread finished without deadlock");
        }
    }

    #[test]
    fn test_host_library_import_records_preview_and_commit() {
        let _guard = test_snapshot_lock();
        ensure_registered();
        let dir = std::env::temp_dir().join(format!(
            "pitta-import-rec-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = photo_engine::global_db::GlobalDb::open(&dir).expect("open temp global_db");

        let mut state = State::new();
        state.persist_config = false;
        state.current_dir = Some(dir.clone());
        state.global_db = Some(db);
        sync_snapshot_from_state(&state);

        let backend = NativeLibraryBackend;
        let payload = json!({
            "records": [{
                "source": "ebird",
                "zh_name": "普通翠鸟",
                "sci_name": "Alcedo atthis",
                "en_name": "Common Kingfisher",
                "count": 2,
                "observed_at": "2026-05-12",
                "lat": 32.06,
                "lng": 118.79,
                "province": "江苏省",
                "location_name": "紫金山",
                "dedup_key": "ebird|alcedo atthis|2026-05-12|紫金山",
            }],
            "deduplicate_against_photos": true,
            "dry_run": true,
        });
        let preview = backend.import_records(&payload).expect("dry_run ok");
        assert_eq!(preview["total"].as_u64(), Some(1));
        assert_eq!(preview["new_count"].as_u64(), Some(1));
        assert_eq!(preview["rows"][0]["status"].as_str(), Some("new"));

        let mut commit_payload = payload.clone();
        commit_payload["dry_run"] = json!(false);
        let committed = backend.import_records(&commit_payload).expect("commit ok");
        assert_eq!(committed["imported"].as_u64(), Some(1));
        assert_eq!(committed["skipped"].as_u64(), Some(0));

        let preview_dup = backend.import_records(&payload).expect("dup preview ok");
        assert_eq!(preview_dup["new_count"].as_u64(), Some(0));
        assert_eq!(preview_dup["duplicate_imported_count"].as_u64(), Some(1));
        assert_eq!(preview_dup["rows"][0]["status"].as_str(), Some("duplicate_imported"));

        // global_stats 跨目录聚合：即使当前目录 items 为空，也必须统计已导入台账的物种/省份/点位
        let gs = backend.global_stats(&json!({})).expect("global_stats ok");
        assert_eq!(gs["species_count"].as_u64(), Some(1));
        assert_eq!(gs["province_count"].as_u64(), Some(1));
        assert_eq!(gs["point_count"].as_u64(), Some(1));
        assert_eq!(gs["lifer_count"].as_u64(), Some(1));

        // UpdateRecognitionConfig 必须完整透传全部 10 个识别配置字段并更新快照
        let store = StateStore::new(state);
        backend
            .recognition_set_config(&json!({
                "detection_source": "focus",
                "recognition_country": "US",
                "recognition_region": "CA",
                "recognition_classifier_mode": "birdtrace",
                "tile_detection": "always",
                "recognition_max_subjects": 60,
                "recognition_review_threshold": 72.5,
                "recognition_review_gap_threshold": 18.0,
                "recognizer_idle_unload_minutes": 15,
                "force_overwrite": true,
            }))
            .expect("set full config");
        drain_pending_host_actions(&store);
        store.read(|s| {
            assert_eq!(s.app_config.detection_source, photo_config::DetectionSource::Focus);
            assert_eq!(s.app_config.recognition_country, "US");
            assert_eq!(s.app_config.recognition_region, "CA");
            assert_eq!(
                s.app_config.recognition_classifier_mode,
                photo_config::RecognitionClassifierMode::BirdTraceOnly
            );
            assert_eq!(s.app_config.tile_detection, photo_config::TileDetectionMode::Always);
            assert_eq!(s.app_config.recognition_max_subjects, 60);
            assert!((s.app_config.recognition_review_threshold - 72.5).abs() < 1e-4);
            assert!((s.app_config.recognition_review_gap_threshold - 18.0).abs() < 1e-4);
            assert_eq!(s.app_config.recognizer_idle_unload_minutes, 15);
            assert!(s.recognize_force_overwrite);
        });
        let snapped_cfg = backend.recognition_state().expect("rec state")["config"].clone();
        assert_eq!(snapped_cfg["detection_source"].as_str(), Some("focus"));
        assert_eq!(snapped_cfg["recognition_classifier_mode"].as_str(), Some("birdtrace"));
        assert_eq!(snapped_cfg["tile_detection"].as_str(), Some("always"));
        assert_eq!(snapped_cfg["recognition_max_subjects"].as_u64(), Some(60));
        assert_eq!(snapped_cfg["recognizer_idle_unload_minutes"].as_u64(), Some(15));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
