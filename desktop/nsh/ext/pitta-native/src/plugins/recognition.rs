//! 识别状态快照、鸟种名录搜索、主体校核变更与快速识图桥接。

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use nsh_core::JsonValue;
use photo_recognize::{CatalogDb, ClassifierMode};
use pitta_state::{Applied, RevisionDomain, State, StateStore, ToastKind};

use super::catalog::{BUILTIN_CATALOG, OFFICIAL_PLUGINS, PluginSpec};
use super::runtime_state::with_plugin_state;

fn recent_subject_backends() -> &'static parking_lot::Mutex<HashMap<String, HashMap<u32, String>>> {
    static BACKENDS: OnceLock<parking_lot::Mutex<HashMap<String, HashMap<u32, String>>>> =
        OnceLock::new();
    BACKENDS.get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
}

fn record_subject_backends(primary_path: &str, rec: &photo_domain::Recognition) {
    let mut map = HashMap::new();
    for s in &rec.subjects {
        if let Some(ref b) = s.backend
            && !b.trim().is_empty()
        {
            map.insert(s.index, b.clone());
        }
    }
    let mut guard = recent_subject_backends().lock();
    if map.is_empty() {
        guard.remove(primary_path);
    } else {
        guard.insert(primary_path.to_owned(), map);
    }
}

/// 计算插件目录的磁盘字节数（限深度 3，避免阻塞 UI 线程）。
fn shallow_dir_bytes(dir: &Path, depth: u8) -> u64 {
    if depth > 3 {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.file_type().is_file() {
            total = total.saturating_add(meta.len());
        } else if meta.file_type().is_dir() {
            total = total.saturating_add(shallow_dir_bytes(&entry.path(), depth + 1));
        }
    }
    total
}

type ShallowDirBytesCache = HashMap<PathBuf, (Option<SystemTime>, u64)>;

fn shallow_dir_bytes_cache() -> &'static parking_lot::Mutex<ShallowDirBytesCache> {
    static CACHE: OnceLock<parking_lot::Mutex<ShallowDirBytesCache>> = OnceLock::new();
    CACHE.get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
}

#[allow(dead_code)]
pub(crate) fn clear_shallow_dir_bytes_cache() {
    shallow_dir_bytes_cache().lock().clear();
}

/// 按插件安装目录与目录本身 `mtime` 缓存磁盘体积：目录未变时仅做单次 `stat` 跳过 3 层 `read_dir`。
fn cached_shallow_dir_bytes(dir: &Path) -> u64 {
    let Ok(meta) = std::fs::metadata(dir) else {
        shallow_dir_bytes_cache().lock().remove(dir);
        return 0;
    };
    let mtime = meta.modified().ok();
    if let Some(&(cached_mtime, cached_bytes)) = shallow_dir_bytes_cache().lock().get(dir)
        && mtime.is_some()
        && cached_mtime == mtime
    {
        return cached_bytes;
    }
    let bytes = shallow_dir_bytes(dir, 0);
    shallow_dir_bytes_cache()
        .lock()
        .insert(dir.to_path_buf(), (mtime, bytes));
    bytes
}

#[derive(Clone, PartialEq, Eq)]
struct DirectoryRecognitionCacheKey {
    current_dir: Option<PathBuf>,
    items_len: usize,
    display_order_len: usize,
    threshold_bits: u32,
    gap_threshold_bits: u32,
    metadata_fingerprint: u64,
}

#[derive(Clone)]
struct DirectoryRecognitionSummary {
    key: DirectoryRecognitionCacheKey,
    needs_review_count: usize,
    needs_review_photo_count: usize,
    review_pos_by_idx: HashMap<usize, usize>,
    directory_species: Vec<JsonValue>,
}

fn directory_recognition_cache() -> &'static parking_lot::Mutex<Vec<DirectoryRecognitionSummary>> {
    static CACHE: OnceLock<parking_lot::Mutex<Vec<DirectoryRecognitionSummary>>> = OnceLock::new();
    CACHE.get_or_init(|| parking_lot::Mutex::new(Vec::with_capacity(4)))
}

fn compute_directory_metadata_fingerprint(state: &State) -> u64 {
    let mut hasher = DefaultHasher::new();
    state.display_order.hash(&mut hasher);
    for meta in &state.items {
        meta.taxon_name.as_deref().hash(&mut hasher);
        meta.human_verified.hash(&mut hasher);
        std::mem::discriminant(&meta.recognition_status).hash(&mut hasher);
        meta.subjects.len().hash(&mut hasher);
        for s in &meta.subjects {
            s.display_name.hash(&mut hasher);
            s.latin_name.hash(&mut hasher);
            s.verified.hash(&mut hasher);
            std::mem::discriminant(&s.failure).hash(&mut hasher);
            s.confidence.map(f32::to_bits).hash(&mut hasher);
            s.gap_to_runner_up.map(f32::to_bits).hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn cached_directory_recognition_summary(
    state: &State,
    threshold: f32,
    gap_threshold: f32,
) -> DirectoryRecognitionSummary {
    let key = DirectoryRecognitionCacheKey {
        current_dir: state.current_dir.clone(),
        items_len: state.items.len(),
        display_order_len: state.display_order.len(),
        threshold_bits: threshold.to_bits(),
        gap_threshold_bits: gap_threshold.to_bits(),
        metadata_fingerprint: compute_directory_metadata_fingerprint(state),
    };
    if let Some(hit) = directory_recognition_cache()
        .lock()
        .iter()
        .find(|entry| entry.key == key)
        .cloned()
    {
        return hit;
    }

    let needs_review_count: usize = state
        .items
        .iter()
        .map(|meta| meta.needs_review_count(threshold, gap_threshold))
        .sum();
    let mut needs_review_photo_count = 0usize;
    let mut review_pos_by_idx: HashMap<usize, usize> = HashMap::new();
    for &idx in &state.display_order {
        if let Some(meta) = state.items.get(idx)
            && meta.needs_review_count(threshold, gap_threshold) > 0
        {
            needs_review_photo_count += 1;
            review_pos_by_idx.insert(idx, needs_review_photo_count);
        }
    }

    // 聚合当前目录已识别物种 Top 24（供内联搜种空查询/前缀匹配置顶）。
    let mut species_counts: HashMap<String, (String, usize)> = HashMap::new();
    for meta in &state.items {
        if meta.subjects.is_empty() {
            if let Some(tn) = meta.taxon_name.as_deref() {
                let cn = tn.trim();
                if !cn.is_empty() && cn != "<未识别>" {
                    let entry = species_counts
                        .entry(cn.to_owned())
                        .or_insert_with(|| (String::new(), 0));
                    entry.1 += 1;
                }
            }
        } else {
            for s in &meta.subjects {
                let cn = s.display_name.trim();
                if !cn.is_empty() && cn != "<未识别>" {
                    let entry = species_counts
                        .entry(cn.to_owned())
                        .or_insert_with(|| (s.latin_name.trim().to_owned(), 0));
                    if entry.0.is_empty() && !s.latin_name.trim().is_empty() {
                        entry.0 = s.latin_name.trim().to_owned();
                    }
                    entry.1 += 1;
                }
            }
        }
    }
    let mut dir_species_vec: Vec<(String, String, usize)> = species_counts
        .into_iter()
        .map(|(cn, (latin, count))| (cn, latin, count))
        .collect();
    dir_species_vec.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    dir_species_vec.truncate(24);
    let directory_species: Vec<JsonValue> = dir_species_vec
        .into_iter()
        .map(|(cn, latin, count)| {
            let mut row = serde_json::Map::new();
            row.insert("cnName".into(), JsonValue::from(cn));
            row.insert("latinName".into(), JsonValue::from(latin));
            row.insert("count".into(), JsonValue::from(count as u64));
            JsonValue::Object(row)
        })
        .collect();

    let summary = DirectoryRecognitionSummary {
        key,
        needs_review_count,
        needs_review_photo_count,
        review_pos_by_idx,
        directory_species,
    };
    let mut guard = directory_recognition_cache().lock();
    if let Some(pos) = guard.iter().position(|e| e.key.current_dir == summary.key.current_dir) {
        guard[pos] = summary.clone();
    } else {
        if guard.len() >= 4 {
            guard.remove(0);
        }
        guard.push(summary.clone());
    }
    summary
}

fn format_model_size(bytes: u64) -> Option<String> {
    if bytes == 0 {
        return None;
    }
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        Some(format!("{:.1}GB", b / GB))
    } else if b >= MB {
        Some(format!("{:.0}MB", b / MB))
    } else {
        Some(format!("{:.0}KB", (b / 1024.0).max(1.0)))
    }
}

fn short_model_label(spec: &PluginSpec) -> &'static str {
    match spec.legacy_id {
        "pitta.classifier.birdtrace" => "BirdTrace",
        "pitta.classifier.bioclip25" => "BioCLIP 2.5",
        "pitta.detector.bird" => "YOLO11s 鸟类",
        "pitta.detector.general" => "YOLOv8s 通用",
        _ => spec.name,
    }
}

fn official_classifier_scope_label(spec: &PluginSpec) -> &'static str {
    match spec.legacy_id {
        "pitta.classifier.birdtrace" => "鸟类",
        "pitta.classifier.bioclip25" => "全物种",
        _ => "全物种",
    }
}

pub(crate) fn classifier_scope_label_for_manifest(manifest: &photo_plugin::PluginManifest) -> String {
    let Some(ext) = manifest
        .extensions
        .iter()
        .find(|e| e.point.is_classifier())
    else {
        return "全物种".to_owned();
    };
    if let Some(explicit) = ext
        .get_str("scope_label")
        .or_else(|| ext.get_str("scope"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return explicit.to_owned();
    }
    let domains = ext.domains();
    let triggers = ext.trigger_classes();
    let has_token = |tok: &str| -> bool {
        domains.iter().any(|d| d.eq_ignore_ascii_case(tok))
            || triggers.iter().any(|t| t.eq_ignore_ascii_case(tok))
    };
    if has_token("Aves") || has_token("bird") {
        "鸟类".to_owned()
    } else if has_token("Insecta") || has_token("insect") || has_token("butterfly") {
        "昆虫".to_owned()
    } else if has_token("Plantae") || has_token("plant") || has_token("flower") {
        "植物".to_owned()
    } else if has_token("Mammalia") || has_token("mammal") {
        "兽类".to_owned()
    } else if has_token("Fungi") || has_token("fungus") || has_token("mushroom") {
        "真菌".to_owned()
    } else if has_token("Amphibia") || has_token("amphibian") {
        "两栖".to_owned()
    } else if has_token("Reptilia") || has_token("reptile") {
        "爬行".to_owned()
    } else if has_token("Actinopterygii") || has_token("Pisces") || has_token("fish") {
        "鱼类".to_owned()
    } else if let Some(first_domain) = domains.first() {
        first_domain.clone()
    } else if let Some(first_trigger) = triggers.first() {
        first_trigger.clone()
    } else {
        "全物种".to_owned()
    }
}

fn plugin_size_bytes_and_label(inst: &photo_plugin::InstalledPlugin) -> (u64, Option<String>) {
    let manifest_bytes: u64 = inst.manifest.files.iter().map(|f| f.size_bytes).sum();
    let bytes = if manifest_bytes > 0 {
        manifest_bytes
    } else {
        inst.install_dir
            .as_deref()
            .map(cached_shallow_dir_bytes)
            .unwrap_or(0)
    };
    (bytes, format_model_size(bytes))
}

/// 读取识别与主体校核状态快照。
pub fn recognition_state_of(state: &State) -> JsonValue {
    let threshold = state.app_config.recognition_review_threshold;
    let gap_threshold = state.app_config.recognition_review_gap_threshold;
    let active_idx = state
        .selected_indices
        .first()
        .copied()
        .or_else(|| state.primary_selected_index())
        .or_else(|| state.display_order.first().copied());
    let active_meta = active_idx.and_then(|i| state.items.get(i));
    let active_photo = active_meta.map(|meta| {
        let name = std::path::Path::new(&meta.primary_path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| meta.base_name.clone());
        let first_latin = meta
            .subjects
            .iter()
            .map(|s| s.latin_name.trim())
            .find(|l| !l.is_empty());
        let prot_level = photo_engine::protection::ProtectionIndex::global()
            .lookup(meta.taxon_name.as_deref(), first_latin)
            .map(|lv| match lv {
                photo_engine::protection::ProtectionLevel::Class1 => "class1",
                photo_engine::protection::ProtectionLevel::Class2 => "class2",
                photo_engine::protection::ProtectionLevel::SanYou => "sanyou",
            });
        let is_lifer = state.lifer_paths.contains(&meta.primary_path);
        let thumb_path = state
            .cached_thumb_path(
                &meta.primary_path,
                meta.file_size,
                pitta_imaging::THUMB_SIZE_GRID,
            )
            .filter(|p| p.is_file())
            .map(|p| p.to_string_lossy().to_string());
        let mut obj = serde_json::Map::new();
        obj.insert("name".into(), JsonValue::from(name));
        obj.insert("path".into(), JsonValue::from(meta.primary_path.as_str()));
        obj.insert(
            "thumb".into(),
            match thumb_path {
                Some(t) => JsonValue::from(t),
                None => JsonValue::Null,
            },
        );
        obj.insert(
            "width".into(),
            match meta.image_width {
                Some(w) if w > 0 => JsonValue::from(w as u64),
                _ => JsonValue::Null,
            },
        );
        obj.insert(
            "height".into(),
            match meta.image_height {
                Some(h) if h > 0 => JsonValue::from(h as u64),
                _ => JsonValue::Null,
            },
        );
        obj.insert(
            "taxonName".into(),
            match &meta.taxon_name {
                Some(t) => JsonValue::from(t.as_str()),
                None => JsonValue::Null,
            },
        );
        obj.insert("humanVerified".into(), JsonValue::from(meta.human_verified));
        obj.insert(
            "recognitionStatus".into(),
            match meta.recognition_status {
                Some(s) => JsonValue::from(format!("{s:?}")),
                None => JsonValue::Null,
            },
        );
        obj.insert("isLifer".into(), JsonValue::from(is_lifer));
        obj.insert(
            "protection".into(),
            match prot_level {
                Some(p) => JsonValue::from(p),
                None => JsonValue::Null,
            },
        );
        JsonValue::Object(obj)
    });
    let persisted_rec = active_meta.and_then(|meta| {
        let rel_path = pitta_state::state::rel_path_for_capture(
            state.current_dir.as_deref(),
            &meta.primary_path,
        );
        state
            .folder_db
            .as_ref()
            .and_then(|db| db.get_recognition(&rel_path).ok().flatten())
    });
    let cached_backends = active_meta.and_then(|meta| {
        recent_subject_backends()
            .lock()
            .get(&meta.primary_path)
            .cloned()
    });
    let subjects: Vec<JsonValue> = active_meta
        .map(|meta| {
            meta.subjects
                .iter()
                .map(|s| {
                    let backend_str: Option<&str> = if s.source == photo_domain::SubjectSource::Manual
                    {
                        None
                    } else {
                        persisted_rec
                            .as_ref()
                            .and_then(|r| {
                                r.subjects
                                    .iter()
                                    .find(|rs| rs.index == s.index)
                                    .and_then(|rs| rs.backend.as_deref())
                            })
                            .or_else(|| {
                                cached_backends
                                    .as_ref()
                                    .and_then(|m| m.get(&s.index).map(String::as_str))
                            })
                            .filter(|b| !b.trim().is_empty())
                    };
                    let candidates: Vec<JsonValue> = s
                        .candidates
                        .iter()
                        .map(|c| {
                            let mut cand = serde_json::Map::new();
                            cand.insert("displayName".into(), JsonValue::from(c.display_name.as_str()));
                            cand.insert("latinName".into(), JsonValue::from(c.latin_name.as_str()));
                            cand.insert(
                                "confidence".into(),
                                match c.confidence {
                                    Some(v) => JsonValue::from(v as f64),
                                    None => JsonValue::Null,
                                },
                            );
                            JsonValue::Object(cand)
                        })
                        .collect();
                    let mut bbox_obj = serde_json::Map::new();
                    bbox_obj.insert("x1".into(), JsonValue::from(s.bbox.x1 as f64));
                    bbox_obj.insert("y1".into(), JsonValue::from(s.bbox.y1 as f64));
                    bbox_obj.insert("x2".into(), JsonValue::from(s.bbox.x2 as f64));
                    bbox_obj.insert("y2".into(), JsonValue::from(s.bbox.y2 as f64));
                    let mut row = serde_json::Map::new();
                    row.insert("index".into(), JsonValue::from(s.index));
                    row.insert("displayName".into(), JsonValue::from(s.display_name.as_str()));
                    row.insert("latinName".into(), JsonValue::from(s.latin_name.as_str()));
                    row.insert("bbox".into(), JsonValue::Object(bbox_obj));
                    row.insert(
                        "confidence".into(),
                        match s.confidence {
                            Some(c) => JsonValue::from(c as f64),
                            None => JsonValue::Null,
                        },
                    );
                    row.insert(
                        "gapToRunnerUp".into(),
                        match s.gap_to_runner_up {
                            Some(g) => JsonValue::from(g as f64),
                            None => JsonValue::Null,
                        },
                    );
                    row.insert("candidates".into(), JsonValue::Array(candidates));
                    row.insert("verified".into(), JsonValue::from(s.verified));
                    row.insert("source".into(), JsonValue::from(format!("{:?}", s.source)));
                    row.insert(
                        "backend".into(),
                        match backend_str {
                            Some(b) => JsonValue::from(b),
                            None => JsonValue::Null,
                        },
                    );
                    row.insert(
                        "needsReview".into(),
                        JsonValue::from(s.needs_review(threshold, gap_threshold)),
                    );
                    JsonValue::Object(row)
                })
                .collect()
        })
        .unwrap_or_default();
    let subject_count = subjects.len();
    let dir_summary = cached_directory_recognition_summary(state, threshold, gap_threshold);
    let needs_review_count = dir_summary.needs_review_count;
    let needs_review_photo_count = dir_summary.needs_review_photo_count;
    let current_review_photo_pos =
        active_idx.and_then(|idx| dir_summary.review_pos_by_idx.get(&idx).copied());
    let directory_species = dir_summary.directory_species;
    let (
        providers,
        installed_models,
        model_summary,
        has_bird_trace,
        has_bio_clip,
        classifier_models,
    ) = with_plugin_state(|st| {
        let mut providers = Vec::new();
        let mut installed_rows: Vec<(String, u64, Option<String>, JsonValue)> = Vec::new();
        for p in OFFICIAL_PLUGINS
            .iter()
            .filter(|p| p.category == "recognition" && p.kind == "process")
        {
            let enabled = st.is_enabled(p);
            if enabled {
                providers.push(JsonValue::from(p.legacy_id));
            }
            if let Some(inst) = st.installed_for(p)
                && inst.install_dir.is_some()
                && inst.is_enabled()
                && enabled
            {
                let (bytes, size_label) = plugin_size_bytes_and_label(&inst);
                let mut row = serde_json::Map::new();
                row.insert("id".into(), JsonValue::from(p.id));
                row.insert("legacyId".into(), JsonValue::from(p.legacy_id));
                row.insert("name".into(), JsonValue::from(short_model_label(p)));
                row.insert("version".into(), JsonValue::from(inst.manifest.version.as_str()));
                row.insert("sizeBytes".into(), JsonValue::from(bytes));
                row.insert(
                    "sizeLabel".into(),
                    match &size_label {
                        Some(s) => JsonValue::from(s.as_str()),
                        None => JsonValue::Null,
                    },
                );
                installed_rows.push((
                    short_model_label(p).to_owned(),
                    bytes,
                    size_label,
                    JsonValue::Object(row),
                ));
            }
        }

        let mut external_plugins = st.external_plugins_not_in_official();
        external_plugins.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
        for ext_inst in &external_plugins {
            let is_rec_model = ext_inst.manifest.extensions.iter().any(|e| {
                e.point.is_classifier()
                    || e.point == photo_plugin::ExtensionPointId::RecognizeDetector
            });
            if !is_rec_model {
                continue;
            }
            let pid = ext_inst.manifest.id.as_str();
            let enabled = ext_inst.is_enabled() && st.is_enabled_id(pid, true);
            if enabled {
                providers.push(JsonValue::from(pid));
                let display = if ext_inst.manifest.name.trim().is_empty() {
                    pid.to_owned()
                } else {
                    ext_inst.manifest.name.trim().to_owned()
                };
                let (bytes, size_label) = plugin_size_bytes_and_label(ext_inst);
                let mut row = serde_json::Map::new();
                row.insert("id".into(), JsonValue::from(pid));
                row.insert("legacyId".into(), JsonValue::from(pid));
                row.insert("name".into(), JsonValue::from(display.as_str()));
                row.insert(
                    "version".into(),
                    JsonValue::from(ext_inst.manifest.version.as_str()),
                );
                row.insert("sizeBytes".into(), JsonValue::from(bytes));
                row.insert(
                    "sizeLabel".into(),
                    match &size_label {
                        Some(s) => JsonValue::from(s.as_str()),
                        None => JsonValue::Null,
                    },
                );
                installed_rows.push((display, bytes, size_label, JsonValue::Object(row)));
            }
        }

        let caps = st.ensure_manager().capabilities();
        let has_bt = installed_rows.iter().any(|(_, _, _, j)| {
            j.get("legacyId").and_then(JsonValue::as_str) == Some("pitta.classifier.birdtrace")
        }) || caps.bindings.iter().any(|b| {
            (b.plugin_id == "pitta.classifier.birdtrace"
                || b.decl.point == photo_plugin::ExtensionPointId::RecognizeSpecialist)
                && st.is_enabled_id(&b.plugin_id, true)
        });
        let has_bc = installed_rows.iter().any(|(_, _, _, j)| {
            j.get("legacyId").and_then(JsonValue::as_str) == Some("pitta.classifier.bioclip25")
        }) || caps.bindings.iter().any(|b| {
            (b.plugin_id == "pitta.classifier.bioclip25"
                || b.decl.point == photo_plugin::ExtensionPointId::RecognizeTaxonIndex)
                && st.is_enabled_id(&b.plugin_id, true)
        });
        let summary = if installed_rows.is_empty() {
            None
        } else {
            let primary = installed_rows
                .iter()
                .find(|(_, _, _, j)| {
                    j.get("legacyId").and_then(JsonValue::as_str)
                        == Some("pitta.classifier.birdtrace")
                })
                .or_else(|| {
                    installed_rows.iter().find(|(_, _, _, j)| {
                        j.get("legacyId").and_then(JsonValue::as_str)
                            == Some("pitta.classifier.bioclip25")
                    })
                })
                .unwrap_or(&installed_rows[0]);
            let head = match &primary.2 {
                Some(sz) => format!("{} {sz}", primary.0),
                None => primary.0.clone(),
            };
            if installed_rows.len() == 1 {
                Some(format!("{head} 就绪"))
            } else {
                Some(format!("{head} 等 {} 项就绪", installed_rows.len()))
            }
        };

        let models_installed_now = !installed_rows.is_empty();
        let mut seen_clf_ids: HashSet<String> = HashSet::new();
        let mut clf_models: Vec<JsonValue> = Vec::new();
        seen_clf_ids.insert("auto".to_owned());
        clf_models.push(serde_json::json!({
            "id": "auto",
            "name": "自动优选",
            "scopeLabel": "智能优选",
            "installed": models_installed_now,
            "enabled": true,
        }));

        // 官方分类器模型（固定顺序：BirdTrace 优先，随后 BioCLIP 2.5，再兜底其余 pitta.classifier.*）
        let mut official_clfs: Vec<&'static PluginSpec> = Vec::new();
        for preferred_id in ["pitta.classifier.birdtrace", "pitta.classifier.bioclip25"] {
            if let Some(spec) = OFFICIAL_PLUGINS
                .iter()
                .find(|p| p.legacy_id == preferred_id)
            {
                official_clfs.push(spec);
            }
        }
        for spec in OFFICIAL_PLUGINS.iter().filter(|p| {
            p.category == "recognition"
                && p.kind == "process"
                && p.legacy_id.starts_with("pitta.classifier.")
        }) {
            if !official_clfs.iter().any(|o| o.legacy_id == spec.legacy_id) {
                official_clfs.push(spec);
            }
        }

        for spec in official_clfs {
            if !seen_clf_ids.insert(spec.legacy_id.to_owned()) {
                continue;
            }
            if spec.id != spec.legacy_id {
                seen_clf_ids.insert(spec.id.to_owned());
            }
            let inst = st.installed_for(spec);
            let is_installed = inst.as_ref().is_some_and(|i| i.install_dir.is_some());
            let is_enabled =
                st.is_enabled(spec) && inst.as_ref().is_none_or(|i| i.is_enabled());
            let size_label = inst
                .as_ref()
                .filter(|i| i.install_dir.is_some())
                .and_then(|i| plugin_size_bytes_and_label(i).1);
            let mut row = serde_json::Map::new();
            row.insert("id".into(), JsonValue::from(spec.legacy_id));
            row.insert("name".into(), JsonValue::from(short_model_label(spec)));
            row.insert(
                "scopeLabel".into(),
                JsonValue::from(official_classifier_scope_label(spec)),
            );
            row.insert("installed".into(), JsonValue::from(is_installed));
            row.insert("enabled".into(), JsonValue::from(is_enabled));
            row.insert(
                "sizeLabel".into(),
                match &size_label {
                    Some(s) => JsonValue::from(s.as_str()),
                    None => JsonValue::Null,
                },
            );
            clf_models.push(JsonValue::Object(row));
        }

        // 第三方已安装分类器插件（声明 `recognize.classifier` / `recognize.specialist` / `recognize.taxon_index`）
        let all_reg_plugins: Vec<photo_plugin::InstalledPlugin> = {
            let mut v: Vec<photo_plugin::InstalledPlugin> =
                st.ensure_manager().registry.all().cloned().collect();
            v.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
            v
        };
        for inst in all_reg_plugins {
            if !inst
                .manifest
                .extensions
                .iter()
                .any(|e| e.point.is_classifier())
            {
                continue;
            }
            let pid = inst.manifest.id.clone();
            if !seen_clf_ids.insert(pid.clone()) {
                continue;
            }
            let display_name = if inst.manifest.name.trim().is_empty() {
                pid.clone()
            } else {
                inst.manifest.name.trim().to_owned()
            };
            let scope_label = classifier_scope_label_for_manifest(&inst.manifest);
            let is_enabled = inst.is_enabled() && st.is_enabled_id(&pid, true);
            let (_, size_label) = plugin_size_bytes_and_label(&inst);
            let mut row = serde_json::Map::new();
            row.insert("id".into(), JsonValue::from(pid.as_str()));
            row.insert("name".into(), JsonValue::from(display_name.as_str()));
            row.insert("scopeLabel".into(), JsonValue::from(scope_label.as_str()));
            row.insert("installed".into(), JsonValue::from(true));
            row.insert("enabled".into(), JsonValue::from(is_enabled));
            row.insert(
                "sizeLabel".into(),
                match &size_label {
                    Some(s) => JsonValue::from(s.as_str()),
                    None => JsonValue::Null,
                },
            );
            clf_models.push(JsonValue::Object(row));
        }

        let models_json: Vec<JsonValue> =
            installed_rows.into_iter().map(|(_, _, _, j)| j).collect();
        (
            providers,
            models_json,
            summary,
            has_bt,
            has_bc,
            clf_models,
        )
    });
    let models_installed_count = installed_models.len();
    let models_installed = models_installed_count > 0;
    let models_loaded = state.recognizer_resident.load(Ordering::Relaxed);
    let mut out = serde_json::Map::new();
    out.insert(
        "activePhoto".into(),
        active_photo.unwrap_or(JsonValue::Null),
    );
    out.insert(
        "selectedSubjectIndex".into(),
        match state.selected_subject_index {
            Some(i) => JsonValue::from(i as u64),
            None => JsonValue::Null,
        },
    );
    out.insert("subjectCount".into(), JsonValue::from(subject_count as u64));
    out.insert("subjects".into(), JsonValue::Array(subjects));
    out.insert("providers".into(), JsonValue::Array(providers));
    out.insert("modelsLoaded".into(), JsonValue::from(models_loaded));
    out.insert("modelsInstalled".into(), JsonValue::from(models_installed));
    out.insert("hasBirdTrace".into(), JsonValue::from(has_bird_trace));
    out.insert("hasBioClip".into(), JsonValue::from(has_bio_clip));
    out.insert(
        "modelsInstalledCount".into(),
        JsonValue::from(models_installed_count as u64),
    );
    out.insert("installedModels".into(), JsonValue::Array(installed_models));
    out.insert(
        "selectedClassifierModel".into(),
        JsonValue::from(state.app_config.effective_classifier_model()),
    );
    out.insert(
        "classifierModels".into(),
        JsonValue::Array(classifier_models),
    );
    out.insert(
        "modelSummary".into(),
        match model_summary {
            Some(s) => JsonValue::from(s),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "needsReviewCount".into(),
        JsonValue::from(needs_review_count as u64),
    );
    out.insert(
        "needsReviewPhotoCount".into(),
        JsonValue::from(needs_review_photo_count as u64),
    );
    out.insert(
        "currentReviewPhotoPos".into(),
        match current_review_photo_pos {
            Some(pos) => JsonValue::from(pos as u64),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "directorySpecies".into(),
        JsonValue::Array(directory_species),
    );
    JsonValue::Object(out)
}

/// 按中文名或拉丁学名查询内置名录的科名（供 `StateApi.species()` 增强元数据）。
pub(crate) fn lookup_builtin_family(cn_name: &str, latin_name: Option<&str>) -> Option<&'static str> {
    let cn = cn_name.trim();
    let latin = latin_name.map(|s| s.trim().to_ascii_lowercase());
    BUILTIN_CATALOG
        .iter()
        .find(|e| {
            e.cn_name == cn
                || latin
                    .as_deref()
                    .is_some_and(|l| !l.is_empty() && e.latin_name.to_ascii_lowercase() == l)
        })
        .map(|e| e.family)
}

/// 进程级惰性 `bird_catalog.db` 只读连接（不存在时为 `None`，自动回退内置名录）。
static CATALOG_DB: OnceLock<Option<parking_lot::Mutex<CatalogDb>>> = OnceLock::new();

fn global_catalog_db() -> Option<&'static parking_lot::Mutex<CatalogDb>> {
    CATALOG_DB
        .get_or_init(|| {
            let path = pitta_tasks::default_catalog_path()
                .or_else(|| photo_config::data_root().map(|r| r.join("data").join("bird_catalog.db")))?;
            if !path.is_file() {
                return None;
            }
            match CatalogDb::open(&path) {
                Ok(db) => Some(parking_lot::Mutex::new(db)),
                Err(err) => {
                    eprintln!("打开 bird_catalog.db 失败 ({}): {err}", path.display());
                    None
                }
            }
        })
        .as_ref()
}

fn protection_badge(cn_name: &str, latin_name: &str) -> Option<&'static str> {
    use photo_engine::protection::{ProtectionIndex, ProtectionLevel};
    match ProtectionIndex::global().lookup(Some(cn_name), Some(latin_name))? {
        ProtectionLevel::Class1 => Some("I"),
        ProtectionLevel::Class2 => Some("II"),
        ProtectionLevel::SanYou => Some("三有"),
    }
}

struct ZhTaxonEntry {
    cn_name: String,
    cn_lower: String,
    latin_name: String,
    latin_lower: String,
    pinyin_initials: String,
    family: &'static str,
    aliases: &'static [&'static str],
    is_binomial: bool,
}

struct CommonMultiKingdomSeed {
    cn_name: &'static str,
    latin_name: &'static str,
    family: &'static str,
    aliases: &'static [&'static str],
}

/// 跨界常见物种与俗名别名种子（覆盖昆虫、鱼类、植物、两栖、爬行、哺乳、真菌的高频俗名检索）。
const MULTI_KINGDOM_COMMON_TAXA: &[CommonMultiKingdomSeed] = &[
    // 昆虫（蜻蜓 / 蝴蝶 / 螳螂 / 天牛 / 瓢虫 / 蜜蜂 / 蝉）
    CommonMultiKingdomSeed { cn_name: "碧伟蜓", latin_name: "Anax parthenope", family: "蜓科", aliases: &["蜻蜓"] },
    CommonMultiKingdomSeed { cn_name: "黄蜻", latin_name: "Pantala flavescens", family: "蜻科", aliases: &["蜻蜓"] },
    CommonMultiKingdomSeed { cn_name: "红蜻", latin_name: "Crocothemis servilia", family: "蜻科", aliases: &["蜻蜓", "红蜻蜓"] },
    CommonMultiKingdomSeed { cn_name: "白尾灰蜻", latin_name: "Orthetrum albistylum", family: "蜻科", aliases: &["蜻蜓"] },
    CommonMultiKingdomSeed { cn_name: "柑橘凤蝶", latin_name: "Papilio xuthus", family: "凤蝶科", aliases: &["蝴蝶"] },
    CommonMultiKingdomSeed { cn_name: "玉带凤蝶", latin_name: "Papilio polytes", family: "凤蝶科", aliases: &["蝴蝶"] },
    CommonMultiKingdomSeed { cn_name: "菜粉蝶", latin_name: "Pieris rapae", family: "粉蝶科", aliases: &["蝴蝶", "白粉蝶"] },
    CommonMultiKingdomSeed { cn_name: "金斑喙凤蝶", latin_name: "Teinopalpus imperialis", family: "凤蝶科", aliases: &["蝴蝶"] },
    CommonMultiKingdomSeed { cn_name: "中华大刀螳", latin_name: "Tenodera sinensis", family: "螳科", aliases: &["螳螂"] },
    CommonMultiKingdomSeed { cn_name: "薄翅螳", latin_name: "Mantis religiosa", family: "螳科", aliases: &["螳螂"] },
    CommonMultiKingdomSeed { cn_name: "广腹螳", latin_name: "Hierodula patellifera", family: "螳科", aliases: &["螳螂"] },
    CommonMultiKingdomSeed { cn_name: "星天牛", latin_name: "Anoplophora chinensis", family: "天牛科", aliases: &["天牛"] },
    CommonMultiKingdomSeed { cn_name: "桑天牛", latin_name: "Apriona germari", family: "天牛科", aliases: &["天牛"] },
    CommonMultiKingdomSeed { cn_name: "七星瓢虫", latin_name: "Coccinella septempunctata", family: "瓢虫科", aliases: &["瓢虫"] },
    CommonMultiKingdomSeed { cn_name: "中华蜜蜂", latin_name: "Apis cerana", family: "蜜蜂科", aliases: &["蜜蜂"] },
    // 植物（银杏 / 荷花 / 睡莲 / 兰 / 樱花 / 梅）
    CommonMultiKingdomSeed { cn_name: "银杏", latin_name: "Ginkgo biloba", family: "银杏科", aliases: &["白果"] },
    CommonMultiKingdomSeed { cn_name: "莲", latin_name: "Nelumbo nucifera", family: "莲科", aliases: &["荷花", "莲花"] },
    CommonMultiKingdomSeed { cn_name: "睡莲", latin_name: "Nymphaea tetragona", family: "睡莲科", aliases: &["子午莲"] },
    CommonMultiKingdomSeed { cn_name: "春兰", latin_name: "Cymbidium goeringii", family: "兰科", aliases: &["兰花"] },
    CommonMultiKingdomSeed { cn_name: "向日葵", latin_name: "Helianthus annuus", family: "菊科", aliases: &[] },
    // 鱼类（锦鲤 / 鲤 / 金鱼 / 蝴蝶鱼 / 鲟）
    CommonMultiKingdomSeed { cn_name: "锦鲤", latin_name: "Cyprinus rubrofuscus", family: "鲤科", aliases: &["鲤鱼"] },
    CommonMultiKingdomSeed { cn_name: "鲤", latin_name: "Cyprinus carpio", family: "鲤科", aliases: &["鲤鱼", "锦鲤"] },
    CommonMultiKingdomSeed { cn_name: "金鱼", latin_name: "Carassius auratus", family: "鲤科", aliases: &["鲫"] },
    CommonMultiKingdomSeed { cn_name: "项斑蝴蝶鱼", latin_name: "Chaetodon adiergastos", family: "蝴蝶鱼科", aliases: &["蝴蝶鱼"] },
    CommonMultiKingdomSeed { cn_name: "中华鲟", latin_name: "Acipenser sinensis", family: "鲟科", aliases: &["鲟"] },
    // 两栖 / 爬行 / 哺乳 / 真菌
    CommonMultiKingdomSeed { cn_name: "黑斑侧褶蛙", latin_name: "Pelophylax nigromaculatus", family: "蛙科", aliases: &["青蛙", "田鸡"] },
    CommonMultiKingdomSeed { cn_name: "泽陆蛙", latin_name: "Fejervarya multistriata", family: "叉舌蛙科", aliases: &["青蛙"] },
    CommonMultiKingdomSeed { cn_name: "中华蟾蜍", latin_name: "Bufo gargarizans", family: "蟾蜍科", aliases: &["癞蛤蟆"] },
    CommonMultiKingdomSeed { cn_name: "中华草龟", latin_name: "Mauremys reevesii", family: "地龟科", aliases: &["乌龟", "草龟"] },
    CommonMultiKingdomSeed { cn_name: "赤腹松鼠", latin_name: "Callosciurus erythraeus", family: "松鼠科", aliases: &["松鼠"] },
    CommonMultiKingdomSeed { cn_name: "毒蝇鹅膏", latin_name: "Amanita muscaria", family: "鹅膏菌科", aliases: &["蘑菇", "毒蘑菇"] },
];

fn is_higher_rank_mononomial(latin: &str, cn: &str) -> bool {
    if latin.contains(' ') {
        return false;
    }
    cn.ends_with('属')
        || cn.ends_with('科')
        || cn.ends_with('目')
        || cn.ends_with('纲')
        || cn.ends_with('门')
        || cn.ends_with("亚科")
        || cn.ends_with("亚目")
        || cn.ends_with("总科")
        || cn.ends_with('族')
}

fn resolve_zh_names_path() -> Option<std::path::PathBuf> {
    if let Some(p) = pitta_tasks::resolve_builtin_data_dir()
        .map(|d| d.join("taxon").join("zh_names.json"))
        .filter(|p| p.is_file())
    {
        return Some(p);
    }
    if let Some(p) = photo_config::data_root()
        .map(|r| r.join("data").join("taxon").join("zh_names.json"))
        .filter(|p| p.is_file())
    {
        return Some(p);
    }
    let manifest_rel = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../data/taxon/zh_names.json");
    if manifest_rel.is_file() {
        return Some(manifest_rel);
    }
    None
}

static ZH_TAXON_INDEX: OnceLock<Vec<ZhTaxonEntry>> = OnceLock::new();

fn global_zh_taxon_index() -> &'static [ZhTaxonEntry] {
    ZH_TAXON_INDEX.get_or_init(|| {
        let mut entries: Vec<ZhTaxonEntry> = Vec::new();
        let mut seen_latin: HashSet<String> = HashSet::new();
        let mut seen_cn: HashSet<String> = HashSet::new();

        let mut push_entry = |cn: String,
                              latin: String,
                              family: &'static str,
                              aliases: &'static [&'static str]| {
            let cn_t = cn.trim();
            let latin_t = latin.trim();
            if cn_t.is_empty() || latin_t.is_empty() {
                return;
            }
            if is_higher_rank_mononomial(latin_t, cn_t) {
                return;
            }
            let latin_lower = latin_t.to_ascii_lowercase();
            let cn_lower = cn_t.to_lowercase();
            if seen_latin.contains(&latin_lower) || seen_cn.contains(&cn_lower) {
                return;
            }
            seen_latin.insert(latin_lower.clone());
            seen_cn.insert(cn_lower.clone());
            let pinyin_initials = photo_recognize::pinyin_initials(cn_t);
            let is_binomial = latin_t.contains(' ');
            entries.push(ZhTaxonEntry {
                cn_name: cn_t.to_owned(),
                cn_lower,
                latin_name: latin_t.to_owned(),
                latin_lower,
                pinyin_initials,
                family,
                aliases,
                is_binomial,
            });
        };

        for b in BUILTIN_CATALOG {
            push_entry(
                b.cn_name.to_owned(),
                b.latin_name.to_owned(),
                b.family,
                &[],
            );
        }
        for seed in MULTI_KINGDOM_COMMON_TAXA {
            push_entry(
                seed.cn_name.to_owned(),
                seed.latin_name.to_owned(),
                seed.family,
                seed.aliases,
            );
        }

        if let Some(path) = resolve_zh_names_path()
            && let Ok(bytes) = std::fs::read(&path)
            && let Ok(raw_map) = serde_json::from_slice::<HashMap<String, String>>(&bytes)
        {
            let mut pairs: Vec<(String, String)> = raw_map.into_iter().collect();
            pairs.sort_by(|a, b| a.0.cmp(&b.0));
            for (latin, cn) in pairs {
                push_entry(cn, latin, "", &[]);
            }
        }
        entries
    })
}

fn score_multi_kingdom_match(
    cn_name: &str,
    cn_lower: &str,
    latin_lower: &str,
    pinyin_initials: &str,
    aliases: &[&str],
    q_trimmed: &str,
    q_lower: &str,
    is_ascii_alpha: bool,
) -> Option<u8> {
    if cn_name == q_trimmed || cn_lower == q_lower || (!latin_lower.is_empty() && latin_lower == q_lower) {
        return Some(0);
    }
    if aliases.iter().any(|a| a.eq_ignore_ascii_case(q_trimmed))
        || (is_ascii_alpha && !pinyin_initials.is_empty() && pinyin_initials == q_lower)
    {
        return Some(1);
    }
    if cn_name.starts_with(q_trimmed)
        || cn_lower.starts_with(q_lower)
        || (!latin_lower.is_empty() && latin_lower.starts_with(q_lower))
    {
        return Some(2);
    }
    if aliases.iter().any(|a| a.starts_with(q_trimmed))
        || (is_ascii_alpha && !pinyin_initials.is_empty() && pinyin_initials.starts_with(q_lower))
    {
        return Some(3);
    }
    if cn_name.contains(q_trimmed)
        || cn_lower.contains(q_lower)
        || (!latin_lower.is_empty() && latin_lower.contains(q_lower))
    {
        return Some(4);
    }
    if aliases.iter().any(|a| a.contains(q_trimmed))
        || (is_ascii_alpha && !pinyin_initials.is_empty() && pinyin_initials.contains(q_lower))
    {
        return Some(5);
    }
    None
}

/// 搜索全物种名录（`limit` 夹紧在 `1..=50`）：
/// 非空查询时合并去重 `bird_catalog.db`（56,542 动物）与 `taxon/zh_names.json`（87,969 跨界生物，覆盖鸟类、昆虫、鱼类、植物、两栖、爬行、哺乳、真菌）；
/// 空查询时返回内置常用名录示例。
pub fn catalog_search_with_db(db: Option<&CatalogDb>, query: &str, limit: f64) -> JsonValue {
    let clamped = if limit.is_finite() {
        limit.round().clamp(1.0, 50.0) as usize
    } else {
        20
    };
    let trimmed = query.trim();
    if trimmed.is_empty() {
        let items: Vec<JsonValue> = BUILTIN_CATALOG
            .iter()
            .take(clamped)
            .map(|entry| {
                let mut row = serde_json::Map::new();
                row.insert("cnName".into(), JsonValue::from(entry.cn_name));
                row.insert("latinName".into(), JsonValue::from(entry.latin_name));
                row.insert("family".into(), JsonValue::from(entry.family));
                row.insert(
                    "protection".into(),
                    match entry.protection {
                        Some(p) => JsonValue::from(p),
                        None => JsonValue::Null,
                    },
                );
                JsonValue::Object(row)
            })
            .collect();
        let mut out = serde_json::Map::new();
        out.insert("query".into(), JsonValue::from(query));
        out.insert("limit".into(), JsonValue::from(clamped as u64));
        out.insert("source".into(), JsonValue::from("builtin"));
        out.insert("items".into(), JsonValue::Array(items));
        return JsonValue::Object(out);
    }

    let q_lower = trimmed.to_lowercase();
    let is_ascii_alpha = trimmed.bytes().all(|b| b.is_ascii_alphabetic());

    struct RankedCandidate {
        score: u8,
        not_binomial: bool,
        cn_len: usize,
        source_order: u8,
        cn_name: String,
        cn_lower: String,
        latin_name: String,
        latin_lower: String,
        family: &'static str,
    }

    let mut candidates: Vec<RankedCandidate> = Vec::new();

    if let Some(catalog) = db {
        for m in catalog.search(trimmed, clamped) {
            let cn = m.cn_name.trim().to_owned();
            let latin = m.latin_name.trim().to_owned();
            if cn.is_empty() && latin.is_empty() {
                continue;
            }
            let cn_lower = cn.to_lowercase();
            let latin_lower = latin.to_ascii_lowercase();
            let initials = if is_ascii_alpha && !cn.is_empty() {
                photo_recognize::pinyin_initials(&cn)
            } else {
                String::new()
            };
            let score = score_multi_kingdom_match(
                &cn,
                &cn_lower,
                &latin_lower,
                &initials,
                &[],
                trimmed,
                &q_lower,
                is_ascii_alpha,
            )
            .unwrap_or(6);
            let family = lookup_builtin_family(&cn, Some(&latin)).unwrap_or("");
            candidates.push(RankedCandidate {
                score,
                not_binomial: !latin.contains(' '),
                cn_len: if cn.is_empty() { usize::MAX } else { cn.chars().count() },
                source_order: 0,
                cn_name: cn,
                cn_lower,
                latin_name: latin,
                latin_lower,
                family,
            });
        }
    }

    for entry in global_zh_taxon_index() {
        if let Some(score) = score_multi_kingdom_match(
            &entry.cn_name,
            &entry.cn_lower,
            &entry.latin_lower,
            &entry.pinyin_initials,
            entry.aliases,
            trimmed,
            &q_lower,
            is_ascii_alpha,
        ) {
            candidates.push(RankedCandidate {
                score,
                not_binomial: !entry.is_binomial,
                cn_len: entry.cn_name.chars().count(),
                source_order: 1,
                cn_name: entry.cn_name.clone(),
                cn_lower: entry.cn_lower.clone(),
                latin_name: entry.latin_name.clone(),
                latin_lower: entry.latin_lower.clone(),
                family: entry.family,
            });
        }
    }

    candidates.sort_by(|a, b| {
        a.score
            .cmp(&b.score)
            .then_with(|| a.not_binomial.cmp(&b.not_binomial))
            .then_with(|| a.cn_len.cmp(&b.cn_len))
            .then_with(|| a.source_order.cmp(&b.source_order))
            .then_with(|| a.latin_lower.cmp(&b.latin_lower))
    });

    let mut seen_latin: HashSet<String> = HashSet::new();
    let mut seen_cn: HashSet<String> = HashSet::new();
    let mut items: Vec<JsonValue> = Vec::with_capacity(clamped);

    for cand in candidates {
        if items.len() >= clamped {
            break;
        }
        if !cand.latin_lower.is_empty() && seen_latin.contains(&cand.latin_lower) {
            continue;
        }
        if !cand.cn_lower.is_empty() && seen_cn.contains(&cand.cn_lower) {
            continue;
        }
        if !cand.latin_lower.is_empty() {
            seen_latin.insert(cand.latin_lower);
        }
        if !cand.cn_lower.is_empty() {
            seen_cn.insert(cand.cn_lower);
        }
        let fam = if !cand.family.is_empty() {
            cand.family
        } else {
            lookup_builtin_family(&cand.cn_name, Some(&cand.latin_name)).unwrap_or("")
        };
        let mut row = serde_json::Map::new();
        row.insert("cnName".into(), JsonValue::from(cand.cn_name.as_str()));
        row.insert("latinName".into(), JsonValue::from(cand.latin_name.as_str()));
        row.insert("family".into(), JsonValue::from(fam));
        row.insert(
            "protection".into(),
            match protection_badge(&cand.cn_name, &cand.latin_name) {
                Some(p) => JsonValue::from(p),
                None => JsonValue::Null,
            },
        );
        items.push(JsonValue::Object(row));
    }

    let source = if db.is_some() { "catalog_db" } else { "builtin" };
    let mut out = serde_json::Map::new();
    out.insert("query".into(), JsonValue::from(query));
    out.insert("limit".into(), JsonValue::from(clamped as u64));
    out.insert("source".into(), JsonValue::from(source));
    out.insert("items".into(), JsonValue::Array(items));
    JsonValue::Object(out)
}

/// 搜索鸟种名录（`limit` 夹紧在 `1..=50`）。
pub fn catalog_search_json(query: &str, limit: f64) -> JsonValue {
    match global_catalog_db() {
        Some(mutex) => {
            let guard = mutex.lock();
            catalog_search_with_db(Some(&guard), query, limit)
        }
        None => catalog_search_with_db(None, query, limit),
    }
}

/// 在指定 `StateStore` 上执行主体校核变更（confirm / confirm_all / confirm_cluster / correct / delete）。
pub fn mutate_subject_on(store: &StateStore, request_json: &str) -> JsonValue {
    let req: JsonValue = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(err) => {
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(false));
            out.insert("action".into(), JsonValue::from(""));
            out.insert("message".into(), JsonValue::from(format!("请求 JSON 无效: {err}")));
            return JsonValue::Object(out);
        }
    };
    let action = req
        .get("action")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let subject_index = req
        .get("subjectIndex")
        .and_then(JsonValue::as_u64)
        .map(|v| v as u32);
    let subject_indices: Option<Vec<u32>> = req
        .get("subjectIndices")
        .and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(JsonValue::as_u64)
                .map(|v| v as u32)
                .collect()
        });
    let candidate_index = req
        .get("candidateIndex")
        .and_then(JsonValue::as_u64)
        .map(|v| v as usize);
    let species_cn = req
        .get("speciesCn")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let species_latin = req
        .get("speciesLatin")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let sync_burst = req
        .get("syncBurst")
        .and_then(JsonValue::as_bool)
        .unwrap_or(true);
    let advance_photo = req
        .get("advancePhoto")
        .and_then(JsonValue::as_bool)
        .unwrap_or(true);

    let (ok, message, burst_synced) = store.apply(|state| {
        let mut applied = pitta_state::Applied::domain(RevisionDomain::View);
        if let Some(idx) = subject_index {
            state.selected_subject_index = Some(idx);
        }
        let mut synced_count = 0usize;
        let outcome = match action.as_str() {
            "confirm" => {
                if !advance_photo && let Some(idx) = subject_index {
                    let (count, synced, advanced) =
                        state.review_confirm_subjects_with_options(&[idx], sync_burst, false);
                    synced_count = synced;
                    if count > 0 || synced > 0 {
                        applied.insert(RevisionDomain::Library);
                        applied.insert(RevisionDomain::Pipeline);
                        applied.insert(RevisionDomain::Preview);
                        if advanced || synced > 0 {
                            applied.insert(RevisionDomain::Selection);
                        }
                        let msg = if synced > 0 {
                            format!("已确认主体 #{}（同步连拍 {synced} 张）", idx + 1)
                        } else {
                            format!("已确认主体 #{}", idx + 1)
                        };
                        (true, msg)
                    } else {
                        (false, "该主体已确认".to_owned())
                    }
                } else {
                    match state.review_confirm_subject_with_options(sync_burst) {
                        Some((idx, synced, advanced)) => {
                            synced_count = synced;
                            applied.insert(RevisionDomain::Library);
                            applied.insert(RevisionDomain::Pipeline);
                            applied.insert(RevisionDomain::Preview);
                            if advanced || synced > 0 {
                                applied.insert(RevisionDomain::Selection);
                            }
                            let msg = if synced > 0 {
                                format!("已确认主体 #{}（同步连拍 {synced} 张）", idx + 1)
                            } else {
                                format!("已确认主体 #{}", idx + 1)
                            };
                            (true, msg)
                        }
                        None => (false, "当前没有可确认的主体".to_owned()),
                    }
                }
            }
            "confirm_all" => match state.review_confirm_all_subjects_with_options(sync_burst) {
                Some((count, synced, advanced)) => {
                    synced_count = synced;
                    if count > 0 || synced > 0 {
                        applied.insert(RevisionDomain::Library);
                        applied.insert(RevisionDomain::Pipeline);
                    }
                    applied.insert(RevisionDomain::Preview);
                    if advanced || synced > 0 {
                        applied.insert(RevisionDomain::Selection);
                    }
                    let msg = if count == 0 {
                        "本张主体已全部确认".to_owned()
                    } else if synced > 0 {
                        format!("已确认本张 {count} 只主体（同步连拍 {synced} 张）")
                    } else {
                        format!("已确认本张 {count} 只主体")
                    };
                    (true, msg)
                }
                None => (false, "当前没有可确认的主体".to_owned()),
            },
            "confirm_cluster" => {
                let target_species = req
                    .get("species")
                    .and_then(JsonValue::as_str)
                    .or(species_cn.as_deref())
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                let (count, synced, advanced) =
                    state.review_confirm_species_cluster_with_options(&target_species, sync_burst);
                synced_count = synced;
                if count > 0 || synced > 0 {
                    applied.insert(RevisionDomain::Library);
                    applied.insert(RevisionDomain::Pipeline);
                    applied.insert(RevisionDomain::Preview);
                    if advanced || synced > 0 {
                        applied.insert(RevisionDomain::Selection);
                    }
                    let label = if target_species.is_empty() {
                        "<未识别>"
                    } else {
                        target_species.as_str()
                    };
                    let msg = if synced > 0 {
                        format!("已确认 {label} {count} 只（同步连拍 {synced} 张）")
                    } else {
                        format!("已确认 {label} {count} 只")
                    };
                    (true, msg)
                } else {
                    (false, "该物种组没有待确认主体".to_owned())
                }
            }
            "confirm_batch" => {
                let targets = subject_indices.clone().unwrap_or_default();
                let (count, synced, advanced) =
                    state.review_confirm_subjects_with_options(&targets, sync_burst, advance_photo);
                synced_count = synced;
                if count > 0 || synced > 0 {
                    applied.insert(RevisionDomain::Library);
                    applied.insert(RevisionDomain::Pipeline);
                    applied.insert(RevisionDomain::Preview);
                    if advanced || synced > 0 {
                        applied.insert(RevisionDomain::Selection);
                    }
                    let msg = if synced > 0 {
                        format!("已确认 {count} 只（同步连拍 {synced} 张）")
                    } else {
                        format!("已确认 {count} 只")
                    };
                    (true, msg)
                } else {
                    (false, "所选范围内没有待确认主体".to_owned())
                }
            }
            "correct_batch" => {
                let targets = subject_indices.clone().unwrap_or_default();
                if let Some(cn) = species_cn.clone() {
                    match state.review_correct_subjects_with_options(
                        &targets,
                        cn.clone(),
                        species_latin.clone(),
                        sync_burst,
                        advance_photo,
                    ) {
                        Ok((count, synced, advanced)) => {
                            synced_count = synced;
                            applied.insert(RevisionDomain::Library);
                            applied.insert(RevisionDomain::Pipeline);
                            applied.insert(RevisionDomain::Preview);
                            if advanced || synced > 0 {
                                applied.insert(RevisionDomain::Selection);
                            }
                            let base = if count == 1 {
                                format!("已改为 {cn}")
                            } else {
                                format!("已将 {count} 只改为 {cn}")
                            };
                            let msg = if synced > 0 {
                                format!("{base}（同步连拍 {synced} 张）")
                            } else {
                                base
                            };
                            (true, msg)
                        }
                        Err(err) => (false, err),
                    }
                } else {
                    (false, "correct_batch 操作需要 speciesCn".to_owned())
                }
            }
            "delete_batch" => {
                let targets = subject_indices.clone().unwrap_or_default();
                let (removed, advanced) =
                    state.review_delete_subjects_with_options(&targets, advance_photo);
                if removed > 0 {
                    applied.insert(RevisionDomain::Library);
                    applied.insert(RevisionDomain::Pipeline);
                    applied.insert(RevisionDomain::Preview);
                    if advanced {
                        applied.insert(RevisionDomain::Selection);
                    }
                    let msg = state
                        .status_message
                        .as_ref()
                        .map(|(t, _)| t.clone())
                        .unwrap_or_else(|| format!("已删除 {removed} 个主体（Ctrl+Z 可撤销）"));
                    (true, msg)
                } else {
                    (false, "未找到可删除的主体".to_owned())
                }
            }
            "correct" => {
                if let Some(ref batch_targets) = subject_indices
                    && !batch_targets.is_empty()
                    && let Some(cn) = species_cn.clone()
                {
                    match state.review_correct_subjects_with_options(
                        batch_targets,
                        cn.clone(),
                        species_latin.clone(),
                        sync_burst,
                        advance_photo,
                    ) {
                        Ok((count, synced, advanced)) => {
                            synced_count = synced;
                            applied.insert(RevisionDomain::Library);
                            applied.insert(RevisionDomain::Pipeline);
                            applied.insert(RevisionDomain::Preview);
                            if advanced || synced > 0 {
                                applied.insert(RevisionDomain::Selection);
                            }
                            let base = if count == 1 {
                                format!("已改为 {cn}")
                            } else {
                                format!("已将 {count} 只改为 {cn}")
                            };
                            let msg = if synced > 0 {
                                format!("{base}（同步连拍 {synced} 张）")
                            } else {
                                base
                            };
                            (true, msg)
                        }
                        Err(err) => (false, err),
                    }
                } else if let Some(cand_idx) = candidate_index {
                    match state.review_pick_candidate_ex(cand_idx, sync_burst, advance_photo) {
                        Some((name, synced, advanced)) => {
                            synced_count = synced;
                            applied.insert(RevisionDomain::Library);
                            applied.insert(RevisionDomain::Pipeline);
                            applied.insert(RevisionDomain::Preview);
                            if advanced || synced > 0 {
                                applied.insert(RevisionDomain::Selection);
                            }
                            let msg = if synced > 0 {
                                format!("已改判为 {name}（同步连拍 {synced} 张）")
                            } else {
                                format!("已改判为 {name}")
                            };
                            (true, msg)
                        }
                        None => (false, "未找到对应候选物种".to_owned()),
                    }
                } else if let Some(cn) = species_cn {
                    if !advance_photo && let Some(idx) = subject_index {
                        match state.review_correct_subjects_with_options(
                            &[idx],
                            cn.clone(),
                            species_latin,
                            sync_burst,
                            false,
                        ) {
                            Ok((_, synced, advanced)) => {
                                synced_count = synced;
                                applied.insert(RevisionDomain::Library);
                                applied.insert(RevisionDomain::Pipeline);
                                applied.insert(RevisionDomain::Preview);
                                if advanced || synced > 0 {
                                    applied.insert(RevisionDomain::Selection);
                                }
                                let msg = if synced > 0 {
                                    format!("已改为 {cn}（同步连拍 {synced} 张）")
                                } else {
                                    format!("已改为 {cn}")
                                };
                                (true, msg)
                            }
                            Err(err) => (false, err),
                        }
                    } else {
                        match state.review_set_manual_species(cn.clone(), species_latin, sync_burst) {
                            Ok((_, synced, advanced)) => {
                                synced_count = synced;
                                applied.insert(RevisionDomain::Library);
                                applied.insert(RevisionDomain::Pipeline);
                                applied.insert(RevisionDomain::Preview);
                                if advanced || synced > 0 {
                                    applied.insert(RevisionDomain::Selection);
                                }
                                let msg = if synced > 0 {
                                    format!("已修正为 {cn}（同步连拍 {synced} 张）")
                                } else {
                                    format!("已修正为 {cn}")
                                };
                                (true, msg)
                            }
                            Err(err) => (false, err),
                        }
                    }
                } else {
                    (false, "correct 操作需要 candidateIndex 或 speciesCn".to_owned())
                }
            }
            "delete" => {
                if !advance_photo && let Some(idx) = subject_index {
                    let (removed, _) = state.review_delete_subjects_with_options(&[idx], false);
                    if removed > 0 {
                        applied.insert(RevisionDomain::Library);
                        applied.insert(RevisionDomain::Pipeline);
                        applied.insert(RevisionDomain::Selection);
                        applied.insert(RevisionDomain::Preview);
                        let msg = state
                            .status_message
                            .as_ref()
                            .map(|(t, _)| t.clone())
                            .unwrap_or_else(|| "已删除主体（Ctrl+Z 可撤销）".to_owned());
                        (true, msg)
                    } else {
                        (false, "当前没有可删除的主体".to_owned())
                    }
                } else {
                    match state.review_delete_subject() {
                        Some(true) => {
                            applied.insert(RevisionDomain::Library);
                            applied.insert(RevisionDomain::Pipeline);
                            applied.insert(RevisionDomain::Selection);
                            applied.insert(RevisionDomain::Preview);
                            let msg = state
                                .status_message
                                .as_ref()
                                .map(|(t, _)| t.clone())
                                .unwrap_or_else(|| "已删除主体（Ctrl+Z 可撤销）".to_owned());
                            (true, msg)
                        }
                        _ => (false, "当前没有可删除的主体".to_owned()),
                    }
                }
            }
            other => (false, format!("不支持的主体操作: {other}")),
        };
        if outcome.0 {
            state.refresh_lifer_highlights();
            applied.insert(RevisionDomain::Lifer);
            crate::host_library::sync_snapshot_from_state(state);
        } else if synced_count > 0 {
            crate::host_library::sync_snapshot_from_state(state);
        }
        if !outcome.1.is_empty() {
            state.set_status_message(outcome.1.clone());
            applied.push_notice(pitta_state::Notice::Status {
                text: outcome.1.clone(),
            });
        }
        ((outcome.0, outcome.1, synced_count), applied)
    });

    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(ok));
    out.insert("action".into(), JsonValue::from(action));
    out.insert("burstSyncedCount".into(), JsonValue::from(burst_synced as u64));
    out.insert("message".into(), JsonValue::from(message));
    JsonValue::Object(out)
}

/// 快速识图入口：委托 `quick_identify::quick_identify_exec`，保留同步签名兼容既有测试。
pub fn quick_identify_on(state: &State, request_json: &str) -> JsonValue {
    let ctx = crate::quick_identify::QuickIdentifyCtx {
        config: state.config().clone(),
        has_global_history: state.global_db.is_some(),
        current_dir: state.current_dir.clone(),
        recognizer: Arc::clone(&state.recognizer),
        recognizer_resident: Arc::clone(&state.recognizer_resident),
    };
    crate::quick_identify::quick_identify_exec(ctx, request_json)
}

fn model_id_to_legacy_mode_pair(model_id: &str) -> (ClassifierMode, &'static str) {
    match model_id {
        photo_config::BIRDTRACE_CLASSIFIER_MODEL_ID => (ClassifierMode::BirdTraceOnly, "birds_only"),
        photo_config::BIOCLIP_CLASSIFIER_MODEL_ID => (ClassifierMode::BioClipOnly, "all_species"),
        _ => (ClassifierMode::Auto, "auto"),
    }
}

fn parse_re_recognize_model_and_mode(
    raw_model: Option<&str>,
    raw_mode: Option<&str>,
    cfg: &photo_config::AppConfig,
) -> Result<(String, ClassifierMode, &'static str), String> {
    if let Some(m) = raw_model.map(str::trim).filter(|s| !s.is_empty()) {
        let norm = photo_config::normalize_classifier_model_id(m);
        let (cm, label) = model_id_to_legacy_mode_pair(&norm);
        return Ok((norm, cm, label));
    }
    if let Some(mode_str) = raw_mode.map(str::trim).filter(|s| !s.is_empty()) {
        return match mode_str {
            "auto" => Ok(("auto".to_owned(), ClassifierMode::Auto, "auto")),
            "birds_only" | "birdtrace_only" | "bird_trace_only" | "pitta.classifier.birdtrace" => {
                Ok((
                    photo_config::BIRDTRACE_CLASSIFIER_MODEL_ID.to_owned(),
                    ClassifierMode::BirdTraceOnly,
                    "birds_only",
                ))
            }
            "all_species" | "bioclip_only" | "bio_clip_only" | "pitta.classifier.bioclip25" => {
                Ok((
                    photo_config::BIOCLIP_CLASSIFIER_MODEL_ID.to_owned(),
                    ClassifierMode::BioClipOnly,
                    "all_species",
                ))
            }
            other => Err(format!("不支持的 classifierMode: {other}")),
        };
    }
    let fallback_model = cfg.effective_classifier_model().to_owned();
    let (cm, label) = model_id_to_legacy_mode_pair(&fallback_model);
    Ok((fallback_model, cm, label))
}

fn notify_rerecog_status(
    store: &StateStore,
    ok: bool,
    started: bool,
    status: &str,
    message: impl Into<String>,
    effective_mode: &str,
    effective_model: &str,
) -> JsonValue {
    let msg = message.into();
    let toast_kind = if !ok || status == "no_broker" {
        Some((ToastKind::Error, 4500))
    } else if !started {
        Some((ToastKind::Warning, 4000))
    } else {
        None
    };
    store.apply_with_origin(pitta_state::ChangeOrigin::System, |state| {
        state.set_status_message(msg.clone());
        let mut applied = Applied::domain(RevisionDomain::View);
        applied.push_notice(pitta_state::Notice::Status { text: msg.clone() });
        if let Some((kind, ttl_ms)) = toast_kind {
            applied.push_notice(pitta_state::Notice::Toast {
                kind,
                text: msg.clone(),
                ttl_ms,
            });
        }
        ((), applied)
    });
    serde_json::json!({
        "ok": ok,
        "started": started,
        "status": status,
        "effectiveClassifierMode": effective_mode,
        "effectiveClassifierModel": effective_model,
        "message": msg,
    })
}

/// 对当前选中照片发起单张临时范围重认（`force = true`），不污染持久化的 `app_config`。
pub fn re_recognize_photo_on(
    store: &Arc<StateStore>,
    task_service: Option<&Arc<pitta_tasks::TaskService>>,
    wake_hub: Option<Arc<crate::state::EngineWakeHub>>,
    request_json: &str,
) -> JsonValue {
    let parsed: JsonValue = if request_json.trim().is_empty() {
        JsonValue::Object(serde_json::Map::new())
    } else {
        match serde_json::from_str::<JsonValue>(request_json) {
            Ok(v) => v,
            Err(err) => {
                return serde_json::json!({
                    "ok": false,
                    "started": false,
                    "status": "invalid_request",
                    "message": format!("请求 JSON 无效: {err}"),
                });
            }
        }
    };

    let raw_model = parsed
        .get("classifierModel")
        .or_else(|| parsed.get("classifierPluginId"))
        .and_then(JsonValue::as_str);
    let raw_mode = parsed.get("classifierMode").and_then(JsonValue::as_str);
    let explicit_country = parsed.get("country").and_then(JsonValue::as_str);
    let explicit_region = parsed.get("region").and_then(JsonValue::as_str);

    let snapshot = store.read(|s| {
        let base_cfg = s.config().clone();
        let active_idx = s
            .selected_indices
            .first()
            .copied()
            .or_else(|| s.primary_selected_index())
            .or_else(|| s.display_order.first().copied());
        let target_info = active_idx.and_then(|idx| {
            let meta = s.items.get(idx)?;
            let dir = s.current_dir.as_deref();
            let rel_path = pitta_state::state::rel_path_for_capture(dir, &meta.primary_path);
            let use_focus = base_cfg.detection_source == photo_config::DetectionSource::Focus;
            let target = pitta_tasks::RecognizeTarget {
                index: idx,
                rel_path: rel_path.clone(),
                capture: pitta_tasks::capture_of(meta),
                already_recognized: meta.recognition_status.is_some(),
                human_verified: meta.human_verified,
                focus_point: if use_focus { meta.focus_point } else { None },
            };
            Some((
                idx,
                meta.is_image(),
                meta.primary_path.clone(),
                rel_path,
                meta.date_taken.clone(),
                meta.gps_lat,
                meta.gps_lon,
                target,
            ))
        });
        (
            base_cfg,
            s.is_scanning,
            s.scan_generation,
            s.current_dir.clone(),
            s.global_db.is_some(),
            Arc::clone(&s.recognizer),
            Arc::clone(&s.recognizer_resident),
            target_info,
        )
    });

    let (
        base_cfg,
        is_scanning,
        scan_gen,
        current_dir,
        has_global_history,
        shared_recognizer,
        recognizer_resident,
        target_info,
    ) = snapshot;

    let (effective_model, classifier_mode, mode_label) =
        match parse_re_recognize_model_and_mode(raw_model, raw_mode, &base_cfg) {
            Ok(triple) => triple,
            Err(err) => {
                return notify_rerecog_status(
                    store,
                    false,
                    false,
                    "invalid_mode",
                    err,
                    "auto",
                    "auto",
                );
            }
        };

    if is_scanning {
        return notify_rerecog_status(
            store,
            false,
            false,
            "scanning",
            "目录扫描中，请稍后再试",
            mode_label,
            &effective_model,
        );
    }

    let Some((_idx, is_image, expected_path, rel_path, date_taken, lat, lon, target)) = target_info
    else {
        return notify_rerecog_status(
            store,
            true,
            false,
            "empty_selection",
            "请先选择要识别的照片",
            mode_label,
            &effective_model,
        );
    };
    if !is_image {
        return notify_rerecog_status(
            store,
            false,
            false,
            "unsupported_media",
            "视频与录音暂不支持画面物种重认",
            mode_label,
            &effective_model,
        );
    }

    crate::host_library::ensure_registered();
    let has_resident_recognizer = recognizer_resident.load(std::sync::atomic::Ordering::Acquire)
        || shared_recognizer.try_lock().is_some_and(|g| g.is_some());
    if !has_resident_recognizer {
        let caps = photo_plugin::PluginManager::discover(&base_cfg.plugins, has_global_history)
            .capabilities();
        if !caps.has_any_recognition {
            return notify_rerecog_status(
                store,
                true,
                false,
                "no_model",
                "未检测到已启用的识别模型插件（检测器/分类器），请先在插件中心安装并启用识别插件",
                mode_label,
                &effective_model,
            );
        }
        let has_bird_trace = caps.bindings.iter().any(|b| {
            b.plugin_id == "pitta.classifier.birdtrace"
                || b.decl.point == photo_plugin::ExtensionPointId::RecognizeSpecialist
        });
        let has_bio_clip = caps.bindings.iter().any(|b| {
            b.plugin_id == "pitta.classifier.bioclip25"
                || b.decl.point == photo_plugin::ExtensionPointId::RecognizeTaxonIndex
        });

        if effective_model == photo_config::BIOCLIP_CLASSIFIER_MODEL_ID && !has_bio_clip {
            return notify_rerecog_status(
                store,
                true,
                false,
                "no_bioclip",
                "需在插件管理安装 BioCLIP 2.5 全物种插件",
                mode_label,
                &effective_model,
            );
        }
        if effective_model == photo_config::BIRDTRACE_CLASSIFIER_MODEL_ID && !has_bird_trace {
            return notify_rerecog_status(
                store,
                true,
                false,
                "no_birdtrace",
                "需在插件管理安装 BirdTrace 鸟类专精识别插件",
                mode_label,
                &effective_model,
            );
        }
        if !photo_plugin::resolve_inference_broker_binary().is_some_and(|p| p.is_file()) {
            return notify_rerecog_status(
                store,
                true,
                false,
                "no_broker",
                "未找到推理服务 photo-inference-broker，请检查安装包或设置 PITTA_INFERENCE_BROKER",
                mode_label,
                &effective_model,
            );
        }
    }

    let saved_region_spec = photo_recognize::format_region_spec(
        &base_cfg.recognition_country,
        &base_cfg.recognition_region,
    );
    let override_region_spec = if explicit_country
        .is_some_and(|c| c.trim().eq_ignore_ascii_case("GLOBAL"))
        || explicit_region.is_some_and(|r| r.trim().eq_ignore_ascii_case("GLOBAL"))
    {
        "GLOBAL".to_owned()
    } else if explicit_country.is_some() || explicit_region.is_some() {
        let c = explicit_country
            .map(str::trim)
            .unwrap_or(base_cfg.recognition_country.as_str());
        let r = match explicit_region {
            Some(reg) => reg.trim(),
            None if explicit_country.is_some() => "",
            None => base_cfg.recognition_region.as_str(),
        };
        photo_recognize::format_region_spec(c, r)
    } else {
        saved_region_spec.clone()
    };

    let local_service: Option<Arc<pitta_tasks::TaskService>> = if task_service.is_none() {
        Some(pitta_tasks::TaskService::new(
            pitta_tasks::TaskBoard::new(),
            Arc::new(crate::tasks::NshRunner),
            Arc::clone(store),
        ))
    } else {
        None
    };
    let service = task_service
        .or(local_service.as_ref())
        .expect("task service available");
    let board = Arc::clone(service.board());

    let rec_job_guard = store.apply(|s| {
        s.touch_recognizer_used();
        (s.begin_recognizer_job(), Applied::none())
    });

    let start_msg: String = match effective_model.as_str() {
        "auto" => "正在重认当前照片（自动优选）…".to_owned(),
        photo_config::BIRDTRACE_CLASSIFIER_MODEL_ID => "正在重认当前照片（BirdTrace）…".to_owned(),
        photo_config::BIOCLIP_CLASSIFIER_MODEL_ID => "正在重认当前照片（BioCLIP 2.5）…".to_owned(),
        other => format!("正在重认当前照片（{other}）…"),
    };

    let task_key = pitta_tasks::TaskKey::PluginJob("rerecognize_photo".to_owned());
    let effective_model_for_job = effective_model.clone();
    let started = service.start_blocking(task_key.clone(), None, move |ctx| {
        let job_guard = rec_job_guard;
        job_guard.touch();
        let cancel_flag = Arc::new(AtomicBool::new(false));

        let mut guard = shared_recognizer.lock();
        if guard.is_none() {
            match pitta_tasks::try_build_recognizer(&base_cfg, has_global_history) {
                Ok(rec) => {
                    recognizer_resident.store(true, Ordering::Release);
                    *guard = Some(rec);
                }
                Err(msg) => {
                    ctx.commit_unconditional(move |state| {
                        state.set_status_message(msg.clone());
                        let mut applied = Applied::domain(RevisionDomain::View);
                        applied.insert(RevisionDomain::Tasks);
                        applied.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                        applied.push_notice(pitta_state::Notice::Toast {
                            kind: ToastKind::Error,
                            text: msg,
                            ttl_ms: 5000,
                        });
                        applied
                    });
                    let _ = board.finish(
                        ctx.task_key(),
                        ctx.generation_value(),
                        pitta_tasks::TaskState::Failed,
                        true,
                    );
                    if let Some(ref hub) = wake_hub {
                        hub.notify_commits();
                    }
                    return;
                }
            }
        }

        let mut latest_rec: Option<photo_domain::Recognition> = None;
        let summary = {
            let recognizer = guard.as_mut().expect("recognizer initialized");
            recognizer.set_region(&override_region_spec);
            recognizer.set_target_classifier(Some(effective_model_for_job.as_str()));
            let mut options = pitta_tasks::recognize_options_from_config(&base_cfg);
            options.classifier_mode = classifier_mode;
            let res = pitta_tasks::run_recognition_batch_with_options(
                recognizer,
                std::slice::from_ref(&target),
                true,
                options,
                current_dir.as_deref(),
                &cancel_flag,
                |_idx, rec| {
                    job_guard.touch();
                    latest_rec = Some(rec);
                },
                |_done, _total, _current| {},
            );
            recognizer.set_target_classifier(None);
            recognizer.set_region(&saved_region_spec);
            res
        };
        drop(guard);
        drop(job_guard);

        if let Some(ref rec) = latest_rec {
            record_subject_backends(&expected_path, rec);
        }

        let finish_dir = current_dir.clone();
        let succeeded = latest_rec.is_some();
        ctx.commit_unconditional(move |state| {
            state.touch_recognizer_used();
            if state.scan_generation != scan_gen
                || (finish_dir.is_some() && state.current_dir != finish_dir)
            {
                return Applied::none();
            }
            let mut applied = Applied::domain(RevisionDomain::View);
            applied.insert(RevisionDomain::Tasks);
            if let Some(rec) = latest_rec {
                if finish_dir.is_none()
                    && let Some(db) = state.folder_db.as_ref()
                {
                    let _ = db.upsert_recognition(&rel_path, &rec);
                }
                if let (Some(gdb), Some(dir)) = (state.global_db.as_ref(), state.current_dir.as_deref()) {
                    let (folder_str, file_rel) =
                        photo_engine::global_db::canonical_photo_key(dir, &rel_path);
                    let rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                        &folder_str,
                        &file_rel,
                        &rec,
                        date_taken.as_deref(),
                        lat,
                        lon,
                        None,
                        None,
                    );
                    let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
                }
                if let Some(meta) = state
                    .items
                    .iter_mut()
                    .find(|m| m.primary_path == expected_path)
                {
                    meta.enrich_with_recognition(&rec);
                }
                let species_label = rec
                    .taxon
                    .as_ref()
                    .map(|t| t.display_name())
                    .unwrap_or_else(|| "未检测到明确物种".to_owned());
                let msg = format!("已重认本图：{species_label}");
                state.refresh_lifer_highlights();
                state.bump_library_content_revision();
                state.recompute_pipeline();
                state.set_status_message(msg.clone());
                crate::host_library::sync_snapshot_from_state(state);
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
                applied.insert(RevisionDomain::Selection);
                applied.insert(RevisionDomain::Preview);
                applied.insert(RevisionDomain::Lifer);
                applied.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                applied.push_notice(pitta_state::Notice::Toast {
                    kind: ToastKind::Success,
                    text: msg,
                    ttl_ms: 3000,
                });
            } else {
                let msg = summary.message;
                state.set_status_message(msg.clone());
                applied.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                applied.push_notice(pitta_state::Notice::Toast {
                    kind: ToastKind::Error,
                    text: msg,
                    ttl_ms: 4500,
                });
            }
            applied
        });
        let _ = board.finish(
            ctx.task_key(),
            ctx.generation_value(),
            if succeeded {
                pitta_tasks::TaskState::Succeeded
            } else {
                pitta_tasks::TaskState::Failed
            },
            true,
        );
        if let Some(hub) = wake_hub {
            hub.notify_commits();
        }
    });

    match started.record() {
        Some(record) => {
            service.sync_generation(&task_key);
            store.apply_with_origin(pitta_state::ChangeOrigin::System, |state| {
                state.set_status_message(start_msg.clone());
                let mut applied = Applied::domain(RevisionDomain::View);
                applied.insert(RevisionDomain::Tasks);
                applied.push_notice(pitta_state::Notice::Status {
                    text: start_msg.clone(),
                });
                ((), applied)
            });
            serde_json::json!({
                "ok": true,
                "started": true,
                "status": "started",
                "generation": record.generation.get(),
                "effectiveClassifierMode": mode_label,
                "effectiveClassifierModel": effective_model,
                "message": start_msg,
            })
        }
            None => notify_rerecog_status(
            store,
            true,
            false,
            "deduped",
            "单图重认已在运行",
            mode_label,
            &effective_model,
        ),
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use photo_domain::{
        BBox, Capture, CaptureMeta, ImageFormat, RecognitionFailureStage, SourceFile,
        SubjectSource, SubjectSummary, TaxonCandidateSummary,
    };

    #[test]
    fn test_cached_shallow_dir_bytes_caches_and_invalidates_on_remove() {
        let tmp = std::env::temp_dir().join(format!(
            "pitta-dir-bytes-cache-{}",
            SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let sub = tmp.join("weights");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("model.onnx"), vec![7u8; 4096]).unwrap();

        let b1 = cached_shallow_dir_bytes(&tmp);
        assert_eq!(b1, 4096);
        let b2 = cached_shallow_dir_bytes(&tmp);
        assert_eq!(b2, 4096);
        assert!(shallow_dir_bytes_cache().lock().contains_key(&tmp));

        std::fs::remove_dir_all(&tmp).unwrap();
        assert_eq!(cached_shallow_dir_bytes(&tmp), 0);
        assert!(!shallow_dir_bytes_cache().lock().contains_key(&tmp));
    }

    #[test]
    fn test_directory_recognition_cache_hits_across_selection_and_invalidates_on_mutate() {
        let make_photo = |name: &str, species: &str, latin: &str| {
            let mut meta = CaptureMeta::from_capture(
                &Capture {
                    base_name: name.to_owned(),
                    source_files: vec![SourceFile {
                        path: PathBuf::from(format!("/tmp/{name}.jpg")),
                        format: ImageFormat::Jpeg,
                        file_size: Some(1024),
                    }],
                    primary_index: 0,
                },
                0,
            );
            meta.taxon_name = Some(species.to_owned());
            meta.subjects = vec![SubjectSummary {
                index: 0,
                display_name: species.to_owned(),
                latin_name: latin.to_owned(),
                confidence: Some(38.0),
                bbox: BBox::full(),
                source: SubjectSource::Auto,
                verified: false,
                failure: RecognitionFailureStage::None,
                gap_to_runner_up: Some(1.5),
                candidates: vec![
                    TaxonCandidateSummary {
                        display_name: species.to_owned(),
                        latin_name: latin.to_owned(),
                        confidence: Some(38.0),
                    },
                    TaxonCandidateSummary {
                        display_name: "苍鹭".to_owned(),
                        latin_name: "Ardea cinerea".to_owned(),
                        confidence: Some(36.5),
                    },
                ],
            }];
            meta
        };

        let mut st = State::new();
        st.persist_config = false;
        st.current_dir = Some(PathBuf::from("/tmp/pitta-rec-cache-suite"));
        st.items = vec![
            make_photo("p1", "白鹭", "Egretta garzetta"),
            make_photo("p2", "普通翠鸟", "Alcedo atthis"),
        ];
        st.recompute_pipeline();
        st.select_single(0);
        let store = StateStore::new(st);

        let snap0 = store.read(recognition_state_of);
        assert_eq!(snap0["needsReviewCount"].as_u64(), Some(2));
        assert_eq!(snap0["needsReviewPhotoCount"].as_u64(), Some(2));
        assert_eq!(snap0["currentReviewPhotoPos"].as_u64(), Some(1));
        assert_eq!(snap0["directorySpecies"].as_array().unwrap().len(), 2);

        // Pure selection switch hits cached directory summary while updating currentReviewPhotoPos
        store.apply(|s| {
            s.select_single(1);
            ((), Applied::domain(RevisionDomain::Selection))
        });
        let snap1 = store.read(recognition_state_of);
        assert_eq!(snap1["activePhoto"]["name"].as_str(), Some("p2.jpg"));
        assert_eq!(snap1["needsReviewCount"].as_u64(), Some(2));
        assert_eq!(snap1["currentReviewPhotoPos"].as_u64(), Some(2));

        // Subject mutation invalidates fingerprint immediately and refreshes needsReviewCount + directorySpecies
        let res = mutate_subject_on(&store, r#"{"action":"correct","candidateIndex":1,"advancePhoto":false}"#);
        assert_eq!(res["ok"].as_bool(), Some(true));
        let snap2 = store.read(recognition_state_of);
        assert_eq!(snap2["needsReviewCount"].as_u64(), Some(1));
        assert_eq!(snap2["needsReviewPhotoCount"].as_u64(), Some(1));
        assert!(snap2["currentReviewPhotoPos"].is_null());
        let sp_names: Vec<&str> = snap2["directorySpecies"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["cnName"].as_str())
            .collect();
        assert!(sp_names.contains(&"苍鹭"));
        assert!(!sp_names.contains(&"普通翠鸟"));
    }

    #[test]
    fn test_classifier_models_discovery_with_third_party_recognize_classifier() {
        assert!(photo_plugin::ExtensionPointId::RecognizeClassifier.is_classifier());

        let tmp = std::env::temp_dir().join(format!(
            "pitta-clf-discovery-{}",
            SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pdir = tmp.join("org.example.butterfly-pro");
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(
            pdir.join("plugin.toml"),
            r#"
schema = 1
id = "org.example.butterfly-pro"
name = "蝴蝶精认模型"
version = "1.2.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true
permissions = ["photo.read"]

[process]
command = "run.sh"

[[extensions]]
point = "recognize.classifier"
driver = "process"
priority = 175
domains = ["Insecta"]
trigger_classes = ["insect"]

[[files]]
path = "weights/butterfly.onnx"
size_bytes = 44040192
sha256 = "0000000000000000000000000000000000000000000000000000000000000000"
"#,
        )
        .unwrap();

        let mgr = photo_plugin::PluginManager::from_dirs(
            Some(tmp.clone()),
            None,
            None,
            Default::default(),
            false,
        );
        let prev_mgr = with_plugin_state(|st| std::mem::replace(&mut st.manager, Some(mgr)));

        let mut st = State::new();
        st.persist_config = false;
        let (changed, _) =
            st.set_setting("recognition_classifier_model", "org.example.butterfly-pro");
        assert!(changed);
        let store = StateStore::new(st);

        let snap = store.read(recognition_state_of);
        assert_eq!(
            snap["selectedClassifierModel"].as_str(),
            Some("org.example.butterfly-pro")
        );
        let models = snap["classifierModels"].as_array().expect("classifierModels array");
        assert!(models.len() >= 4, "expected auto + 2 official + 1 custom: {models:?}");
        assert_eq!(models[0]["id"].as_str(), Some("auto"));
        assert_eq!(models[0]["name"].as_str(), Some("自动优选"));
        assert_eq!(models[0]["scopeLabel"].as_str(), Some("智能优选"));
        assert_eq!(models[0]["enabled"].as_bool(), Some(true));
        assert_eq!(models[0]["installed"].as_bool(), Some(true));

        assert_eq!(models[1]["id"].as_str(), Some("pitta.classifier.birdtrace"));
        assert_eq!(models[1]["name"].as_str(), Some("BirdTrace"));
        assert_eq!(models[1]["scopeLabel"].as_str(), Some("鸟类"));

        assert_eq!(models[2]["id"].as_str(), Some("pitta.classifier.bioclip25"));
        assert_eq!(models[2]["name"].as_str(), Some("BioCLIP 2.5"));
        assert_eq!(models[2]["scopeLabel"].as_str(), Some("全物种"));

        let third_party = models
            .iter()
            .find(|m| m["id"].as_str() == Some("org.example.butterfly-pro"))
            .expect("3rd-party classifier model entry");
        assert_eq!(third_party["name"].as_str(), Some("蝴蝶精认模型"));
        assert_eq!(third_party["scopeLabel"].as_str(), Some("昆虫"));
        assert_eq!(third_party["installed"].as_bool(), Some(true));
        assert_eq!(third_party["enabled"].as_bool(), Some(true));
        assert_eq!(third_party["sizeLabel"].as_str(), Some("42MB"));

        with_plugin_state(|host| {
            host.manager = prev_mgr;
        });
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_quick_identify_and_re_recognize_explicit_classifier_model_routing() {
        use base64::Engine as _;
        use photo_recognize::{
            CatalogDb, Classified, Classifier, ClassifierCapabilities, ClassifierKind,
            RecognizeError, Recognizer, StandaloneGuardConfig,
        };

        struct StubModelClassifier {
            id: String,
            cn: String,
            latin: String,
            domain: String,
            open_set: bool,
        }
        impl Classifier for StubModelClassifier {
            fn classify(
                &mut self,
                _catalog: &CatalogDb,
                _img: &image::DynamicImage,
                _bbox: BBox,
            ) -> Result<Classified, RecognizeError> {
                Ok(Classified {
                    taxon: Some(photo_domain::TaxonMatch {
                        taxon_id: None,
                        cn_name: self.cn.clone(),
                        latin_name: self.latin.clone(),
                        cn_level: photo_domain::CnLevel::Species,
                        ranks: vec![
                            "Animalia".into(),
                            "Chordata".into(),
                            self.domain.clone(),
                        ],
                    }),
                    class_index: Some(1),
                    confidence: Some(91.0),
                    candidates: vec![],
                    failure: RecognitionFailureStage::None,
                    backend_plugin_id: Some(self.id.clone()),
                })
            }
            fn backend(&self) -> &'static str {
                "stub"
            }
            fn plugin_id(&self) -> &str {
                &self.id
            }
            fn capabilities(&self) -> ClassifierCapabilities {
                ClassifierCapabilities {
                    plugin_id: self.id.clone(),
                    backend_id: "stub".into(),
                    kind: if self.open_set {
                        ClassifierKind::GeneralOpenSet {
                            embed_space: "stub".into(),
                        }
                    } else {
                        ClassifierKind::DomainSpecialist {
                            domains: vec![self.domain.clone()],
                            trigger_classes: vec![],
                            priority: 150,
                        }
                    },
                    can_verify_coarse: self.open_set,
                    guard: StandaloneGuardConfig {
                        min_det_score: 0.3,
                        min_confidence: 0.0,
                        allow_whole_image_fallback: true,
                    },
                }
            }
        }

        let tmp = std::env::temp_dir().join(format!(
            "pitta-model-route-test-{}",
            SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let photo_path = tmp.join("sample.jpg");
        let rgb = image::RgbImage::from_pixel(64, 64, image::Rgb([80, 140, 90]));
        let mut jpg_bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg_bytes, 85)
            .encode(rgb.as_raw(), 64, 64, image::ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(&photo_path, &jpg_bytes).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&jpg_bytes);

        let catalog = CatalogDb::open_in_memory().unwrap();
        let rec = Recognizer::with_components(
            vec![],
            Some(Box::new(StubModelClassifier {
                id: "pitta.classifier.bioclip25".into(),
                cn: "苍鹭".into(),
                latin: "Ardea cinerea".into(),
                domain: "Aves".into(),
                open_set: true,
            })),
            vec![
                Box::new(StubModelClassifier {
                    id: "pitta.classifier.birdtrace".into(),
                    cn: "白鹭".into(),
                    latin: "Egretta garzetta".into(),
                    domain: "Aves".into(),
                    open_set: false,
                }),
                Box::new(StubModelClassifier {
                    id: "org.example.butterfly-pro".into(),
                    cn: "柑橘凤蝶".into(),
                    latin: "Papilio xuthus".into(),
                    domain: "Insecta".into(),
                    open_set: false,
                }),
            ],
            catalog,
        );

        let mut st = State::new();
        st.persist_config = false;
        st.current_dir = Some(tmp.clone());
        st.items = vec![CaptureMeta::from_capture(
            &Capture {
                base_name: "sample".into(),
                source_files: vec![SourceFile {
                    path: photo_path.clone(),
                    format: ImageFormat::Jpeg,
                    file_size: Some(jpg_bytes.len() as u64),
                }],
                primary_index: 0,
            },
            0,
        )];
        st.recompute_pipeline();
        st.select_single(0);
        *st.recognizer.lock() = Some(rec);
        st.recognizer_resident.store(true, Ordering::Release);

        // 1. Explicit 3rd-party classifierModel in quick_identify_on
        let qi_third = quick_identify_on(
            &st,
            &serde_json::json!({
                "bytesBase64": b64,
                "classifierModel": "org.example.butterfly-pro",
            })
            .to_string(),
        );
        assert_eq!(qi_third["ok"].as_bool(), Some(true), "{qi_third}");
        assert_eq!(qi_third["status"].as_str(), Some("ok"));
        assert_eq!(
            qi_third["effectiveClassifierModel"].as_str(),
            Some("org.example.butterfly-pro")
        );
        assert_eq!(qi_third["taxonName"].as_str(), Some("柑橘凤蝶"));
        assert_eq!(
            qi_third["subjects"][0]["backend"].as_str(),
            Some("org.example.butterfly-pro")
        );

        // 2. Explicit classifierPluginId alias routes directly to BirdTrace
        let qi_bt = quick_identify_on(
            &st,
            &serde_json::json!({
                "bytesBase64": b64,
                "classifierPluginId": "pitta.classifier.birdtrace",
            })
            .to_string(),
        );
        assert_eq!(
            qi_bt["effectiveClassifierModel"].as_str(),
            Some("pitta.classifier.birdtrace")
        );
        assert_eq!(qi_bt["taxonName"].as_str(), Some("白鹭"));

        // 3. Fallback to persisted recognition_classifier_model when request omits classifierModel
        st.set_setting("recognition_classifier_model", "pitta.classifier.bioclip25");
        let qi_cfg = quick_identify_on(
            &st,
            &serde_json::json!({ "bytesBase64": b64 }).to_string(),
        );
        assert_eq!(
            qi_cfg["effectiveClassifierModel"].as_str(),
            Some("pitta.classifier.bioclip25")
        );
        assert_eq!(qi_cfg["taxonName"].as_str(), Some("苍鹭"));

        // 4. re_recognize_photo_on echoes effectiveClassifierModel and routes without mutating app_config
        let store = Arc::new(StateStore::new(st));
        let rerec = re_recognize_photo_on(
            &store,
            None,
            None,
            r#"{"classifierModel":"org.example.butterfly-pro"}"#,
        );
        assert_eq!(rerec["ok"].as_bool(), Some(true), "{rerec}");
        assert_eq!(rerec["started"].as_bool(), Some(true));
        assert_eq!(
            rerec["effectiveClassifierModel"].as_str(),
            Some("org.example.butterfly-pro")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
