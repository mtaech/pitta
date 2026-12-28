//! 物种识别后台任务封装（可取消、支持 `PluginManager` 装配、`FolderDb` 持久化）。
//!
//! 当磁盘上未安装任何检测器/分类器 ONNX 插件时，[`try_build_recognizer`] 会返回
//! 明确的中文错误说明，绝不 panic 或拉起损坏的推理管线。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use photo_config::AppConfig;
use photo_domain::{Capture, Recognition};
use photo_engine::folder_db::FolderDb;
use photo_plugin::PluginManager;
use photo_recognize::{RecognizeInput, RecognizeMode, RecognizeOptions, Recognizer};

/// 待识别的单张照片输入。
#[derive(Debug, Clone)]
pub struct RecognizeTarget {
    /// `state.items` 中的下标。
    pub index: usize,
    /// `FolderDb` 使用的相对路径键。
    pub rel_path: String,
    /// 照片拍摄组（含主文件与伴生文件）。
    pub capture: Capture,
    /// 是否已完成识别（`force == false` 时跳过）。
    pub already_recognized: bool,
    /// 是否已人工核实（`force == false` 时始终受保护不覆盖）。
    pub human_verified: bool,
    /// 相机记录的对焦点（若存在）。
    pub focus_point: Option<photo_domain::FocusPoint>,
}

/// 批量识别执行摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecognizeSummary {
    pub total: usize,
    pub recognized: usize,
    pub skipped: usize,
    pub failed: usize,
    pub cancelled: bool,
    pub no_model: bool,
    pub first_error: Option<String>,
    pub message: String,
}

fn format_recognize_summary_message(
    recognized: usize,
    skipped: usize,
    failed: usize,
    cancelled: bool,
    first_error: Option<&str>,
) -> String {
    if cancelled {
        format!("识别已取消（已完成 {recognized}，跳过 {skipped}，失败 {failed}）")
    } else if failed > 0 {
        match first_error.map(str::trim).filter(|s| !s.is_empty()) {
            Some(err) => {
                format!("识别完成：成功 {recognized}，跳过 {skipped}，失败 {failed}（{err}）")
            }
            None => format!("识别完成：成功 {recognized}，跳过 {skipped}，失败 {failed}"),
        }
    } else if recognized == 0 && skipped > 0 {
        format!("当前范围 {skipped} 张照片均已识别，如需重认请开启「强制重认」")
    } else {
        format!("识别完成：成功 {recognized}，跳过 {skipped}")
    }
}

/// 定位真正包含 `bird_catalog.db` 的内置 `data` 目录。
///
/// 避免仓库根目录因存在 `models/` 被 `photo_config::data_root()` 优先命中后遮蔽
/// `<repo>/desktop/data/bird_catalog.db`。
pub fn resolve_builtin_data_dir() -> Option<PathBuf> {
    if let Some(root) = photo_config::data_root() {
        let candidate = root.join("data");
        if candidate.join("bird_catalog.db").is_file() {
            return Some(candidate);
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        let beside = exe_dir.join("data");
        if beside.join("bird_catalog.db").is_file() {
            return Some(beside);
        }
        if let Some(prefix) = exe_dir.parent() {
            for app_dir in ["pitta", "ftpt"] {
                let share = prefix.join("share").join(app_dir).join("data");
                if share.join("bird_catalog.db").is_file() {
                    return Some(share);
                }
            }
            let resources = prefix.join("Resources").join("data");
            if resources.join("bird_catalog.db").is_file() {
                return Some(resources);
            }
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
            let direct = d.join("data");
            if direct.join("bird_catalog.db").is_file() {
                return Some(direct);
            }
            let desktop_data = d.join("desktop").join("data");
            if desktop_data.join("bird_catalog.db").is_file() {
                return Some(desktop_data);
            }
            dir = d.parent().map(|p| p.to_path_buf());
        }
    }
    None
}

/// 识别器默认名录库路径（优先命中实际包含 `bird_catalog.db` 的目录）。
pub fn default_catalog_path() -> Option<PathBuf> {
    resolve_builtin_data_dir().map(|d| d.join("bird_catalog.db"))
}

/// 将用户 [`AppConfig`] 映射为识别管线 [`RecognizeOptions`]。
pub fn recognize_options_from_config(config: &AppConfig) -> RecognizeOptions {
    let tile_detection = match config.tile_detection {
        photo_config::TileDetectionMode::Auto => photo_recognize::TileDetectionMode::Auto,
        photo_config::TileDetectionMode::Always => photo_recognize::TileDetectionMode::Always,
        photo_config::TileDetectionMode::Off => photo_recognize::TileDetectionMode::Off,
    };
    let classifier_mode = match config.recognition_classifier_mode {
        photo_config::RecognitionClassifierMode::Auto => photo_recognize::ClassifierMode::Auto,
        photo_config::RecognitionClassifierMode::BirdTraceOnly => {
            photo_recognize::ClassifierMode::BirdTraceOnly
        }
        photo_config::RecognitionClassifierMode::BioClipOnly => {
            photo_recognize::ClassifierMode::BioClipOnly
        }
    };
    RecognizeOptions {
        tile_detection,
        max_subjects: config.recognition_max_subjects.clamp(1, 64),
        classifier_mode,
        ..RecognizeOptions::default()
    }
}

fn parse_version_triple(raw: &str) -> Option<(u64, u64, u64)> {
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

fn discover_recognition_manager(
    plugins_cfg: &photo_config::PluginsConfig,
    has_global_history: bool,
) -> PluginManager {
    let mut manager = PluginManager::discover(plugins_cfg, has_global_history);
    // 过滤用户目录中遗留的 GPUI 0.2.0 时代旧版外部内置插件（如 bird-pose-tagger 0.2.0 / workbench 1.0.0），
    // 避免批量识鸟管线拉起过期的旧进程副本；新于内置基线的外部覆盖版仍正常保留。
    let mut stale_ids: Vec<String> = Vec::new();
    for (legacy_id, min_exclusive) in [
        ("pitta.bundled.bird-pose-tagger", (0, 3, 0)),
        ("pitta.recognition.workbench", (1, 1, 0)),
    ] {
        if let Some(inst) = manager.registry.get(legacy_id)
            && inst.is_enabled()
            && parse_version_triple(&inst.manifest.version)
                .map(|v| v <= min_exclusive)
                .unwrap_or(true)
        {
            stale_ids.push(legacy_id.to_owned());
        }
    }
    if !stale_ids.is_empty() {
        let mut patched = plugins_cfg.clone();
        for id in stale_ids {
            patched.disabled.insert(id);
        }
        manager.reload(patched, has_global_history);
    }
    manager
}

/// 根据当前配置与已安装插件尝试装配 [`Recognizer`]。
///
/// 若当前没有任何启用的识别类插件（`!has_any_recognition`）或缺少模型资产，
/// 返回明确的用户可读说明字符串（绝不 panic）。
pub fn try_build_recognizer(
    config: &AppConfig,
    has_global_history: bool,
) -> Result<Recognizer, String> {
    let manager = discover_recognition_manager(&config.plugins, has_global_history);
    if !manager.capabilities().has_any_recognition {
        return Err(
            "未检测到已启用的识别模型插件（检测器/分类器），请先在插件中心安装并启用识别插件"
                .to_owned(),
        );
    }
    let builtin_data_dir = resolve_builtin_data_dir()
        .or_else(|| photo_config::data_root().map(|r| r.join("data")))
        .unwrap_or_else(|| PathBuf::from("data"));
    let catalog_db = builtin_data_dir.join("bird_catalog.db");
    if !catalog_db.is_file() {
        tracing::warn!(
            "未找到鸟种名录库 {}，将以内存空库降级装配识别器（使用分类模型内置映射表）",
            catalog_db.display()
        );
    }
    let region = photo_recognize::format_region_spec(
        &config.recognition_country,
        &config.recognition_region,
    );
    Recognizer::from_registry_with_settings(
        &manager.registry,
        &config.plugins.settings,
        &builtin_data_dir,
        &catalog_db,
        &region,
    )
    .map_err(|e| format!("初始化识别模型失败：{e}"))
}

/// 检查当前环境是否至少存在一个可执行的识别模型插件。
pub fn has_installed_recognition_plugin(config: &AppConfig, has_global_history: bool) -> bool {
    let manager = discover_recognition_manager(&config.plugins, has_global_history);
    manager.capabilities().has_any_recognition
}

/// 批量执行可取消的物种识别，并通过回调回传每张照片的识别结果与进度（使用默认选项）。
pub fn run_recognition_batch<FRes, FProg>(
    recognizer: &mut Recognizer,
    targets: &[RecognizeTarget],
    force: bool,
    folder_db_dir: Option<&Path>,
    cancel: &Arc<AtomicBool>,
    on_result: FRes,
    on_progress: FProg,
) -> RecognizeSummary
where
    FRes: FnMut(usize, Recognition),
    FProg: FnMut(u64, u64, &str),
{
    run_recognition_batch_with_options(
        recognizer,
        targets,
        force,
        RecognizeOptions::default(),
        folder_db_dir,
        cancel,
        on_result,
        on_progress,
    )
}

/// 批量执行可取消的物种识别，支持传入自定义 [`RecognizeOptions`]。
///
/// - `on_result(index, recognition)`：每张成功识别并合并历史人工信息后的结果；
/// - `on_progress(done, total, current_name)`：进度汇报；
/// - `folder_db_dir`：若提供 `Some(current_dir)`，同步写入 `.pt/meta.db` 的 `recognition` 表。
#[allow(clippy::too_many_arguments)]
pub fn run_recognition_batch_with_options<FRes, FProg>(
    recognizer: &mut Recognizer,
    targets: &[RecognizeTarget],
    force: bool,
    options: RecognizeOptions,
    folder_db_dir: Option<&Path>,
    cancel: &Arc<AtomicBool>,
    mut on_result: FRes,
    mut on_progress: FProg,
) -> RecognizeSummary
where
    FRes: FnMut(usize, Recognition),
    FProg: FnMut(u64, u64, &str),
{
    let total = targets.len();
    let folder_db = folder_db_dir.and_then(|dir| FolderDb::open_in_dir(dir).ok());
    let mut recognized = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let mut cancelled = false;
    let mut first_error: Option<String> = None;
    let mut batch_recs: Vec<Option<Recognition>> = vec![None; total];

    for (pos, target) in targets.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            cancelled = true;
            break;
        }
        on_progress(pos as u64, total as u64, &target.capture.base_name);

        if !force && (target.human_verified || target.already_recognized) {
            if let Some(db) = folder_db.as_ref() {
                batch_recs[pos] = db.get_recognition(&target.rel_path).ok().flatten();
            }
            skipped += 1;
            continue;
        }
        let mode = RecognizeMode::Auto {
            focus_override: target.focus_point,
        };
        match recognizer.recognize_input_with_options(
            RecognizeInput::Capture(&target.capture),
            mode,
            options,
            None,
        ) {
            Ok(rec) => {
                let merged = if let Some(db) = folder_db.as_ref() {
                    let old = db.get_recognition(&target.rel_path).ok().flatten();
                    let m = photo_domain::merge_recognition(old.as_ref(), rec);
                    if let Err(err) = db.upsert_recognition(&target.rel_path, &m) {
                        tracing::warn!("写入识别结果失败 {}: {err}", target.rel_path);
                    }
                    m
                } else {
                    rec
                };
                batch_recs[pos] = Some(merged.clone());
                recognized += 1;
                on_result(target.index, merged);
            }
            Err(err) => {
                let err_text = err.to_string();
                tracing::warn!("识别失败 {}: {err_text}", target.capture.base_name);
                if first_error.is_none() {
                    first_error = Some(err_text);
                }
                failed += 1;
            }
        }
    }

    // 批尾连拍鸟种自动统一：基于 EXIF 拍摄时间窗（<= 2000ms 且同父目录）聚合连拍组，
    // 由高置信主导帧统一同组转头/遮挡/漏检帧（默认保护已人工核实帧不覆写）。
    if !cancelled && recognized > 0 && total >= 2 {
        let timestamps: Vec<Option<i64>> = targets
            .iter()
            .map(|t| resolve_target_capture_time_ms(t, folder_db.as_ref()))
            .collect();
        let unified_updates = unify_batch_burst_recognitions(targets, &timestamps, &batch_recs);
        for (pos, unified_rec) in unified_updates {
            if cancel.load(Ordering::Acquire) {
                break;
            }
            let target = &targets[pos];
            if let Some(db) = folder_db.as_ref()
                && let Err(err) = db.upsert_recognition(&target.rel_path, &unified_rec)
            {
                tracing::warn!("写入连拍统一识别结果失败 {}: {err}", target.rel_path);
            }
            on_result(target.index, unified_rec);
        }
    }

    on_progress((recognized + skipped + failed) as u64, total as u64, "");
    let message = format_recognize_summary_message(
        recognized,
        skipped,
        failed,
        cancelled,
        first_error.as_deref(),
    );
    RecognizeSummary {
        total,
        recognized,
        skipped,
        failed,
        cancelled,
        no_model: false,
        first_error,
        message,
    }
}

fn resolve_target_capture_time_ms(
    target: &RecognizeTarget,
    folder_db: Option<&FolderDb>,
) -> Option<i64> {
    let primary = target.capture.primary_source()?;
    if let Some(db) = folder_db
        && let Ok(Some(ex)) = db.get_exif(&primary.path)
        && let Some(ms) = pitta_model::stacks::parse_exif_date(ex.date_time_original.as_deref())
    {
        return Some(ms);
    }
    photo_engine::exif::extract_exif(&primary.path, &primary.format)
        .ok()
        .and_then(|ex| pitta_model::stacks::parse_exif_date(ex.date_time_original.as_deref()))
}

fn parent_dir_key(rel_path: &str) -> String {
    let norm = rel_path.replace('\\', "/");
    match norm.rfind('/') {
        Some(idx) => norm[..idx].to_owned(),
        None => String::new(),
    }
}

/// 按同父目录 + EXIF 时间间隔 `<= STACK_TIME_GAP_MS` 聚类连拍组并执行 [`photo_recognize::unify_burst_groups_species`]，
/// 返回实际发生物种更新的 `(pos, Recognition)` 列表。
fn unify_batch_burst_recognitions(
    targets: &[RecognizeTarget],
    timestamps_ms: &[Option<i64>],
    recognitions: &[Option<Recognition>],
) -> Vec<(usize, Recognition)> {
    let n = targets.len();
    if n < 2 || timestamps_ms.len() != n || recognitions.len() != n {
        return Vec::new();
    }

    // 收集带有效时间戳与识别记录的帧，按 (父目录, 拍摄时间, 文件名, 下标) 排序聚类
    let mut timed: Vec<(String, i64, String, usize)> = Vec::new();
    for pos in 0..n {
        let (Some(ts), Some(_)) = (timestamps_ms[pos], recognitions[pos].as_ref()) else {
            continue;
        };
        let sort_key = targets[pos]
            .capture
            .primary_source()
            .and_then(|src| src.path.file_name())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| targets[pos].capture.base_name.clone());
        timed.push((parent_dir_key(&targets[pos].rel_path), ts, sort_key, pos));
    }
    if timed.len() < 2 {
        return Vec::new();
    }
    timed.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
    });

    let mut group_id_by_pos: Vec<Option<String>> = vec![None; n];
    let mut cluster: Vec<usize> = Vec::new();
    let mut cluster_dir = String::new();
    let mut cluster_t0 = 0i64;
    let mut prev_t = 0i64;
    let mut seq = 0usize;

    let flush_cluster =
        |members: &mut Vec<usize>, seq_no: &mut usize, t0: i64, out: &mut [Option<String>]| {
            if members.len() >= 2 {
                let gid = format!("burst-{}-{t0}", *seq_no);
                *seq_no += 1;
                for &m in members.iter() {
                    out[m] = Some(gid.clone());
                }
            }
            members.clear();
        };

    for (dir, ts, _sk, pos) in timed {
        if !cluster.is_empty()
            && (dir != cluster_dir || ts - prev_t > pitta_model::stacks::STACK_TIME_GAP_MS)
        {
            flush_cluster(&mut cluster, &mut seq, cluster_t0, &mut group_id_by_pos);
        }
        if cluster.is_empty() {
            cluster_dir = dir;
            cluster_t0 = ts;
        }
        cluster.push(pos);
        prev_t = ts;
    }
    flush_cluster(&mut cluster, &mut seq, cluster_t0, &mut group_id_by_pos);

    if !group_id_by_pos.iter().any(Option::is_some) {
        return Vec::new();
    }

    let mut frames = Vec::new();
    let mut pos_by_photo_id = std::collections::HashMap::new();
    for pos in 0..n {
        let (Some(gid), Some(rec)) = (group_id_by_pos[pos].clone(), recognitions[pos].clone())
        else {
            continue;
        };
        let photo_id = format!("{pos}:{}", targets[pos].rel_path);
        let sort_key = targets[pos]
            .capture
            .primary_source()
            .and_then(|src| src.path.file_name())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| targets[pos].capture.base_name.clone());
        pos_by_photo_id.insert(photo_id.clone(), pos);
        frames.push(photo_recognize::BurstFrame {
            photo_id,
            sort_key,
            burst_group_id: Some(gid),
            recognition: rec,
        });
    }

    let (unified_frames, reports) = photo_recognize::unify_burst_groups_species(
        &frames,
        photo_recognize::BurstUnifyConfig::default(),
    );
    let updated_ids: std::collections::HashSet<String> = reports
        .into_iter()
        .flat_map(|r| r.updated_photo_ids)
        .collect();
    if updated_ids.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    for f in unified_frames {
        if updated_ids.contains(&f.photo_id)
            && let Some(&pos) = pos_by_photo_id.get(&f.photo_id)
        {
            out.push((pos, f.recognition));
        }
    }
    out.sort_by_key(|(pos, _)| *pos);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_try_build_recognizer_reports_missing_plugins_gracefully() {
        let mut cfg = AppConfig::default();
        // 禁用所有可能发现的插件（确保无模型错误路径不 panic 且返回清晰中文提示）。
        cfg.plugins.disabled.insert("pitta.detector.bird".into());
        cfg.plugins.disabled.insert("pitta.classifier.bird".into());
        cfg.plugins
            .disabled
            .insert("pitta.classifier.birdtrace".into());
        cfg.plugins
            .disabled
            .insert("pitta.classifier.general".into());
        cfg.plugins
            .disabled
            .insert("pitta.classifier.bioclip25".into());
        let res = try_build_recognizer(&cfg, false);
        if let Err(msg) = res {
            assert!(!msg.trim().is_empty(), "error message must be non-empty");
        }
    }

    #[test]
    fn test_repo_builtin_bird_models_enable_recognition_out_of_box() {
        let Some(data_dir) = resolve_builtin_data_dir() else {
            return;
        };
        let Some(desktop_dir) = data_dir.parent() else {
            return;
        };
        let repo_models = desktop_dir.parent().map(|r| r.join("models"));
        let has_models = repo_models.as_ref().is_some_and(|m| {
            m.join("bird_det.onnx").is_file() && m.join("birdtrace.onnx").is_file()
        });
        if !has_models {
            return;
        }
        let cfg = AppConfig::default();
        assert!(
            has_installed_recognition_plugin(&cfg, false),
            "仓库 models/ 存在 bird_det.onnx + birdtrace.onnx 时应开箱启用识别能力"
        );
        let mut recognizer = try_build_recognizer(&cfg, false)
            .expect("仓库自带 bird_det.onnx + birdtrace.onnx 时应成功装配 Recognizer");
        assert!(recognizer.bird_detector_active(), "应装配内置鸟类检测器");
        assert!(
            recognizer.bird_classifier_active(),
            "应装配内置 BirdTrace 分类器"
        );
        assert!(
            recognizer
                .loaded_plugin_ids()
                .iter()
                .any(|id| id == "pitta.detector.bird"),
            "loaded_plugin_ids 应包含 pitta.detector.bird: {:?}",
            recognizer.loaded_plugin_ids()
        );
        assert!(
            recognizer
                .loaded_plugin_ids()
                .iter()
                .any(|id| id == "pitta.classifier.birdtrace"),
            "loaded_plugin_ids 应包含 pitta.classifier.birdtrace: {:?}",
            recognizer.loaded_plugin_ids()
        );

        // 若本机已构建 photo-inference-broker 二进制，同步验证完整端到端检测 + BirdTrace 分类推理链路
        if photo_plugin::resolve_inference_broker_binary().is_some_and(|p| p.is_file()) {
            let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(640, 480, |x, y| {
                image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
            }));
            let auto_res = recognizer.recognize_input(
                RecognizeInput::Decoded {
                    base_name: "e2e_probe.jpg",
                    image: img.clone(),
                },
                RecognizeMode::Auto {
                    focus_override: None,
                },
                None,
            );
            assert!(
                auto_res.is_ok(),
                "内置检测 + 分类端到端自动识别应成功执行，实际失败: {:?}",
                auto_res.err()
            );
            let region_res = recognizer.recognize_input(
                RecognizeInput::Decoded {
                    base_name: "e2e_probe.jpg",
                    image: img,
                },
                RecognizeMode::Region(photo_domain::BBox::full()),
                None,
            );
            assert!(
                region_res.is_ok(),
                "内置 BirdTrace 区域分类端到端推理应成功执行，实际失败: {:?}",
                region_res.err()
            );
            photo_plugin::broker::shutdown_broker();
        }
    }

    #[test]
    fn test_default_catalog_path_has_expected_suffix() {
        if let Some(path) = default_catalog_path() {
            assert!(
                path.ends_with("data/bird_catalog.db"),
                "got {}",
                path.display()
            );
            assert!(
                path.is_file(),
                "catalog db should exist at {}",
                path.display()
            );
        }
    }

    #[test]
    fn test_resolve_builtin_data_dir_finds_bird_catalog() {
        let dir = resolve_builtin_data_dir().expect("repo desktop/data should be found");
        assert!(dir.join("bird_catalog.db").is_file());
    }

    #[test]
    fn test_format_recognize_summary_message_covers_errors_and_all_skipped() {
        assert_eq!(
            format_recognize_summary_message(0, 4, 0, false, None),
            "当前范围 4 张照片均已识别，如需重认请开启「强制重认」"
        );
        assert_eq!(
            format_recognize_summary_message(0, 0, 2, false, Some("未找到推理服务")),
            "识别完成：成功 0，跳过 0，失败 2（未找到推理服务）"
        );
        assert_eq!(
            format_recognize_summary_message(1, 0, 1, false, Some("   ")),
            "识别完成：成功 1，跳过 0，失败 1"
        );
        assert_eq!(
            format_recognize_summary_message(3, 1, 0, false, None),
            "识别完成：成功 3，跳过 1"
        );
    }

    #[test]
    fn test_recognize_options_from_config_maps_fields() {
        let mut cfg = AppConfig::default();
        cfg.tile_detection = photo_config::TileDetectionMode::Always;
        cfg.recognition_max_subjects = 99;
        cfg.recognition_classifier_mode = photo_config::RecognitionClassifierMode::BirdTraceOnly;
        let opts = recognize_options_from_config(&cfg);
        assert_eq!(
            opts.tile_detection,
            photo_recognize::TileDetectionMode::Always
        );
        assert_eq!(opts.max_subjects, 64);
        assert_eq!(
            opts.classifier_mode,
            photo_recognize::ClassifierMode::BirdTraceOnly
        );

        cfg.tile_detection = photo_config::TileDetectionMode::Off;
        cfg.recognition_max_subjects = 0;
        cfg.recognition_classifier_mode = photo_config::RecognitionClassifierMode::BioClipOnly;
        let opts2 = recognize_options_from_config(&cfg);
        assert_eq!(
            opts2.tile_detection,
            photo_recognize::TileDetectionMode::Off
        );
        assert_eq!(opts2.max_subjects, 1);
        assert_eq!(
            opts2.classifier_mode,
            photo_recognize::ClassifierMode::BioClipOnly
        );
    }

    #[test]
    fn test_unify_batch_burst_recognitions_unifies_2s_cluster_and_isolates_far_frames() {
        let make_target = |index: usize, name: &str| RecognizeTarget {
            index,
            rel_path: name.to_owned(),
            capture: Capture {
                base_name: name.trim_end_matches(".jpg").to_owned(),
                source_files: vec![photo_domain::SourceFile {
                    path: PathBuf::from(format!("/tmp/{name}")),
                    format: photo_domain::ImageFormat::Jpeg,
                    file_size: Some(100),
                }],
                primary_index: 0,
            },
            already_recognized: false,
            human_verified: false,
            focus_point: None,
        };
        let targets = vec![
            make_target(0, "DSC_0001.jpg"),
            make_target(1, "DSC_0002.jpg"),
            make_target(2, "DSC_0003.jpg"),
        ];
        // #0 与 #1 间隔 400ms 属同一连拍组；#2 在 10 秒后属独立拍摄
        let timestamps = vec![Some(1_000_000), Some(1_000_400), Some(1_010_500)];

        let winner_taxon =
            photo_domain::TaxonMatch::custom("普通翠鸟", Some("Alcedo atthis")).unwrap();
        let b0 = photo_domain::BBox::new(0.1, 0.2, 0.4, 0.5);
        let b1 = photo_domain::BBox::new(0.15, 0.22, 0.45, 0.52);
        let rec0 = Recognition {
            status: photo_domain::RecognitionStatus::Confirmed,
            taxon: Some(winner_taxon.clone()),
            confidence: Some(92.0),
            bbox: Some(b0),
            subjects: vec![photo_domain::SubjectRecognition {
                index: 0,
                bbox: b0,
                taxon: Some(winner_taxon.clone()),
                class_index: None,
                confidence: Some(92.0),
                candidates: vec![],
                failure: photo_domain::RecognitionFailureStage::None,
                source: photo_domain::SubjectSource::Auto,
                verified: false,
                backend: Some("birdtrace".into()),
            }],
            ..Default::default()
        };
        // #1 连拍转头导致低置信/未确认，但有检测框 b1
        let rec1 = Recognition {
            status: photo_domain::RecognitionStatus::Unrecognized,
            bbox: Some(b1),
            subjects: vec![photo_domain::SubjectRecognition {
                index: 0,
                bbox: b1,
                taxon: None,
                class_index: None,
                confidence: None,
                candidates: vec![],
                failure: photo_domain::RecognitionFailureStage::Classification,
                source: photo_domain::SubjectSource::Auto,
                verified: false,
                backend: None,
            }],
            ..Default::default()
        };
        // #2 独立拍摄未识别，不应被 10 秒前的连拍污染
        let rec2 = Recognition::default();

        let updates = unify_batch_burst_recognitions(
            &targets,
            &timestamps,
            &[Some(rec0), Some(rec1), Some(rec2)],
        );
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].0, 1);
        assert_eq!(updates[0].1.taxon.as_ref(), Some(&winner_taxon));
        assert_eq!(updates[0].1.bbox, Some(b1), "必须保留各帧自有检测框");
        assert_eq!(updates[0].1.subjects[0].bbox, b1);
    }
}
