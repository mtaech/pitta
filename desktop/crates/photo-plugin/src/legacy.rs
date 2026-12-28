use crate::extension_points::ExtensionPointId;
use crate::manifest::{
    DependenciesDecl, ExtensionDecl, FileDecl, PluginManifest, SettingFieldKind, SettingFieldSchema,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 从旧散放 `models/` + `data/taxon/` 资产合成的虚拟插件。
#[derive(Debug, Clone)]
pub struct SynthesizedLegacyPlugin {
    pub manifest: PluginManifest,
    pub root_dir: PathBuf,
    pub asset_paths: BTreeMap<String, PathBuf>,
}

fn find_asset_file(dirs: &[PathBuf], file_name: &str) -> Option<PathBuf> {
    for dir in dirs {
        let candidate = dir.join(file_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn file_decl_from_path(rel_name: &str, path: &Path) -> FileDecl {
    let size_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    FileDecl {
        path: rel_name.to_string(),
        size_bytes,
        sha256: String::new(),
    }
}

const LEGACY_MODEL_VERSION: &str = "1.0.0";

fn make_legacy_manifest(
    id: &str,
    name: &str,
    version: &str,
    category: &str,
    license: &str,
    commercial_ok: bool,
    estimated_ram_mb: u32,
    onnx_opset: Option<u32>,
    dependencies: DependenciesDecl,
    extensions: Vec<ExtensionDecl>,
    files: Vec<FileDecl>,
    settings_schema: Vec<SettingFieldSchema>,
) -> PluginManifest {
    PluginManifest {
        schema: crate::HOST_MAX_SCHEMA,
        id: id.to_string(),
        name: name.to_string(),
        version: version.to_string(),
        category: category.to_string(),
        vendor: Some("Legacy Assets Bridge".to_string()),
        summary: Some(
            "内置本地 models/ 与 data/taxon/ 资产映射（经宿主独立推理服务执行，外部同名插件安装后自动覆盖）"
                .to_string(),
        ),
        pitta_version: Some(format!(">={}, <2.0.0", crate::HOST_VERSION_STR)),
        min_pitta_version: None,
        process: None,
        wit_world: None,
        onnx_opset,
        license: license.to_string(),
        commercial_ok,
        estimated_ram_mb: Some(estimated_ram_mb),
        targets: vec!["desktop".to_string()],
        permissions: Vec::new(),
        dependencies,
        extensions,
        menus: Vec::new(),
        actions: Vec::new(),
        files,
        settings_schema,
    }
}

/// 扫描 `<data_root>/models`、`<data_root>/../models` 与 `<data_root>/data/taxon`，
/// 将既有散放 ONNX / npy 模型资产映射为虚拟 `LegacyMapped` 插件。
pub fn synthesize_legacy_plugins(data_root: &Path) -> Vec<SynthesizedLegacyPlugin> {
    let mut model_dirs = Vec::new();
    let local_models = data_root.join("models");
    if local_models.is_dir() {
        model_dirs.push(local_models);
    }
    if let Some(parent) = data_root.parent() {
        let sibling_models = parent.join("models");
        if sibling_models.is_dir() && !model_dirs.iter().any(|d| d == &sibling_models) {
            model_dirs.push(sibling_models);
        }
    }

    let mut search_dirs = model_dirs.clone();
    for taxon_dir in [
        data_root.join("data").join("taxon"),
        data_root.join("desktop").join("data").join("taxon"),
    ] {
        if taxon_dir.is_dir() && !search_dirs.iter().any(|d| d == &taxon_dir) {
            search_dirs.push(taxon_dir);
        }
    }

    let mut out = Vec::new();

    // 0. 内置专职鸟类高召回检测器（bird_det.onnx，经宿主独立推理服务 builtin_broker 执行）
    if let Some(det_model) = find_asset_file(&model_dirs, "bird_det.onnx") {
        let mut params = toml::Table::new();
        params.insert(
            "model_file".into(),
            toml::Value::String("bird_det.onnx".into()),
        );
        params.insert(
            "output_layout".into(),
            toml::Value::String("ultralytics_transposed".into()),
        );
        params.insert("box_coords".into(), toml::Value::String("pixel".into()));
        params.insert("input_size".into(), toml::Value::Integer(640));
        params.insert(
            "provided_classes".into(),
            toml::Value::Array(vec![
                toml::Value::String("bird".into()),
                toml::Value::String("mammal".into()),
            ]),
        );
        params.insert("is_bird_specialist".into(), toml::Value::Boolean(true));
        params.insert("score_threshold".into(), toml::Value::Float(0.25));
        params.insert("standalone_min_score".into(), toml::Value::Float(0.45));
        params.insert("nms_iou".into(), toml::Value::Float(0.45));
        params.insert("non_bio_suppress_ratio".into(), toml::Value::Float(1.15));
        params.insert(
            "collapse_plant_hierarchy".into(),
            toml::Value::Boolean(false),
        );
        params.insert(
            "collapse_animal_hierarchy".into(),
            toml::Value::Boolean(false),
        );

        let mut assets = BTreeMap::new();
        assets.insert("bird_det.onnx".into(), det_model.clone());
        let files = vec![file_decl_from_path("bird_det.onnx", &det_model)];

        out.push(SynthesizedLegacyPlugin {
            manifest: make_legacy_manifest(
                "pitta.detector.bird",
                "专职鸟类高召回检测器（YOLO11s）",
                LEGACY_MODEL_VERSION,
                "recognition",
                "AGPL-3.0",
                false,
                100,
                Some(18),
                DependenciesDecl::default(),
                vec![ExtensionDecl {
                    point: ExtensionPointId::RecognizeDetector,
                    driver: Some("builtin_broker".into()),
                    priority: Some(100),
                    params,
                }],
                files,
                vec![
                    SettingFieldSchema {
                        key: "score_threshold".into(),
                        label: "协同模式检测分阈值".into(),
                        kind: SettingFieldKind::Slider {
                            min: 0.1,
                            max: 0.8,
                            step: 0.05,
                        },
                        default_value: Some(toml::Value::Float(0.25)),
                        description: None,
                    },
                    SettingFieldSchema {
                        key: "standalone_min_score".into(),
                        label: "独立模式最低检测分门槛".into(),
                        kind: SettingFieldKind::Slider {
                            min: 0.2,
                            max: 0.9,
                            step: 0.05,
                        },
                        default_value: Some(toml::Value::Float(0.45)),
                        description: None,
                    },
                    SettingFieldSchema {
                        key: "nms_iou".into(),
                        label: "同类 NMS IoU 阈值".into(),
                        kind: SettingFieldKind::Slider {
                            min: 0.2,
                            max: 0.8,
                            step: 0.05,
                        },
                        default_value: Some(toml::Value::Float(0.45)),
                        description: None,
                    },
                ],
            ),
            root_dir: det_model.parent().unwrap_or(data_root).to_path_buf(),
            asset_paths: assets,
        });
    }

    // 1. BirdTrace 鸟类专精识别 (birdtrace.onnx + birdtrace_map.json，经宿主独立推理服务 builtin_broker 执行)
    if let (Some(model), Some(map)) = (
        find_asset_file(&model_dirs, "birdtrace.onnx"),
        find_asset_file(&search_dirs, "birdtrace_map.json"),
    ) {
        let mut preprocess = toml::Table::new();
        preprocess.insert("input_size".into(), toml::Value::Integer(384));
        preprocess.insert(
            "crop_mode".into(),
            toml::Value::String("square_context".into()),
        );
        preprocess.insert("pad_scale".into(), toml::Value::Float(1.30));
        preprocess.insert("normalize".into(), toml::Value::String("unit_0_1".into()));

        let mut routing = toml::Table::new();
        routing.insert("direct_min_det_score".into(), toml::Value::Float(0.60));
        routing.insert("verify_below_confidence".into(), toml::Value::Float(85.0));
        routing.insert("standalone_min_det_score".into(), toml::Value::Float(0.45));
        routing.insert("standalone_min_confidence".into(), toml::Value::Float(55.0));
        routing.insert(
            "standalone_allow_whole_image".into(),
            toml::Value::Boolean(false),
        );

        let mut params = toml::Table::new();
        params.insert(
            "domains".into(),
            toml::Value::Array(vec![toml::Value::String("Aves".into())]),
        );
        params.insert(
            "trigger_classes".into(),
            toml::Value::Array(vec![toml::Value::String("bird".into())]),
        );
        params.insert(
            "model_file".into(),
            toml::Value::String("birdtrace.onnx".into()),
        );
        params.insert(
            "map_file".into(),
            toml::Value::String("birdtrace_map.json".into()),
        );
        params.insert(
            "region_filter".into(),
            toml::Value::String("bird_regions_and_countries".into()),
        );
        params.insert("preprocess".into(), toml::Value::Table(preprocess));
        params.insert("routing".into(), toml::Value::Table(routing));

        let mut assets = BTreeMap::new();
        assets.insert("birdtrace.onnx".into(), model.clone());
        assets.insert("birdtrace_map.json".into(), map.clone());
        let files = vec![
            file_decl_from_path("birdtrace.onnx", &model),
            file_decl_from_path("birdtrace_map.json", &map),
        ];

        out.push(SynthesizedLegacyPlugin {
            manifest: make_legacy_manifest(
                "pitta.classifier.birdtrace",
                "BirdTrace 鸟类专精识别",
                LEGACY_MODEL_VERSION,
                "recognition",
                "CC-BY-NC-4.0",
                false,
                280,
                Some(18),
                DependenciesDecl {
                    requires: vec![],
                    recommends: vec!["pitta.detector.bird@^1.0".into()],
                    enhances: vec![
                        "extension:recognize.taxon_index(can_verify_coarse=true)".into(),
                    ],
                },
                vec![ExtensionDecl {
                    point: ExtensionPointId::RecognizeSpecialist,
                    driver: Some("builtin_broker".into()),
                    priority: Some(100),
                    params,
                }],
                files,
                vec![SettingFieldSchema {
                    key: "standalone_min_det_score".into(),
                    label: "无核验器最低检测分门槛".into(),
                    kind: SettingFieldKind::Slider {
                        min: 0.2,
                        max: 0.9,
                        step: 0.05,
                    },
                    default_value: Some(toml::Value::Float(0.45)),
                    description: None,
                }],
            ),
            root_dir: model.parent().unwrap_or(data_root).to_path_buf(),
            asset_paths: assets,
        });
    }

    // 2. BirdNET v2.4 鸟声声纹模型 (birdnet_v24.onnx)
    if let Some(birdnet) = find_asset_file(&model_dirs, "birdnet_v24.onnx") {
        let mut params = toml::Table::new();
        params.insert(
            "model_file".into(),
            toml::Value::String("birdnet_v24.onnx".into()),
        );
        let mut assets = BTreeMap::new();
        assets.insert("birdnet_v24.onnx".into(), birdnet.clone());
        let files = vec![file_decl_from_path("birdnet_v24.onnx", &birdnet)];
        out.push(SynthesizedLegacyPlugin {
            manifest: make_legacy_manifest(
                "pitta.audio.birdnet-v24",
                "BirdNET v2.4 鸟声声纹识别",
                LEGACY_MODEL_VERSION,
                "recognition",
                "CC-BY-NC-4.0",
                false,
                150,
                Some(18),
                DependenciesDecl::default(),
                // 显式资产规则要求声纹驱动声明 labels_json / labels_file；
                // 仓库与 data/taxon/ 未提供真实 BirdNET 标签文件，这里不编造路径，
                // 保持装配阶段跳过并回退占位识别器的既有行为，待拿到标签文件后再补齐。
                vec![ExtensionDecl {
                    point: ExtensionPointId::RecognizeAudioClassifier,
                    driver: Some("onnx_birdnet_v24".into()),
                    priority: Some(100),
                    params,
                }],
                files,
                vec![],
            ),
            root_dir: birdnet.parent().unwrap_or(data_root).to_path_buf(),
            asset_paths: assets,
        });
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_synthesize_legacy_plugins_empty_core_vs_full() {
        let tmp = TempDir::new().unwrap();
        // --profile core: 无 models 与 taxon 权重 -> 返回空
        assert!(synthesize_legacy_plugins(tmp.path()).is_empty());

        // 模拟 dev layout: <root>/models + <root>/desktop/data/taxon
        let models = tmp.path().join("models");
        let desktop = tmp.path().join("desktop");
        let taxon = desktop.join("data").join("taxon");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::create_dir_all(&taxon).unwrap();

        std::fs::write(models.join("org_det.onnx"), b"org").unwrap();
        std::fs::write(models.join("bird_det.onnx"), b"bird").unwrap();
        std::fs::write(models.join("birdtrace.onnx"), b"bt").unwrap();
        std::fs::write(models.join("bioclip25h_visual_int8.onnx"), b"bio").unwrap();
        std::fs::write(models.join("bioclip25h_text.onnx"), b"txt").unwrap();
        std::fs::write(models.join("birdnet_v24.onnx"), b"bn").unwrap();
        std::fs::write(taxon.join("birdtrace_map.json"), b"{}").unwrap();
        std::fs::write(taxon.join("txt_emb_bioclip-2.5.npy"), b"npy").unwrap();
        std::fs::write(taxon.join("txt_emb_bioclip-2.5.json"), b"[]").unwrap();

        let synthesized = synthesize_legacy_plugins(&desktop);
        let ids: Vec<&str> = synthesized.iter().map(|p| p.manifest.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "pitta.detector.bird",
                "pitta.classifier.birdtrace",
                "pitta.audio.birdnet-v24",
            ]
        );
        let det = synthesized
            .iter()
            .find(|p| p.manifest.id == "pitta.detector.bird")
            .unwrap();
        assert_eq!(
            det.manifest.extensions[0].driver.as_deref(),
            Some("builtin_broker")
        );
        let bt = synthesized
            .iter()
            .find(|p| p.manifest.id == "pitta.classifier.birdtrace")
            .unwrap();
        assert_eq!(
            bt.manifest.extensions[0].driver.as_deref(),
            Some("builtin_broker")
        );
        assert_eq!(
            bt.asset_paths.get("birdtrace_map.json").unwrap(),
            &taxon.join("birdtrace_map.json")
        );
    }

    #[test]
    fn test_legacy_plugins_align_with_builtin_registry_no_false_updates() {
        let tmp = TempDir::new().unwrap();
        let models = tmp.path().join("models");
        let desktop = tmp.path().join("desktop");
        let taxon = desktop.join("data").join("taxon");
        let user_dir = tmp.path().join("user_plugins");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::create_dir_all(&taxon).unwrap();
        std::fs::create_dir_all(&user_dir).unwrap();

        std::fs::write(models.join("org_det.onnx"), b"org").unwrap();
        std::fs::write(models.join("bird_det.onnx"), b"bird").unwrap();
        std::fs::write(models.join("birdtrace.onnx"), b"bt").unwrap();
        std::fs::write(models.join("bioclip25h_visual_int8.onnx"), b"bio").unwrap();
        std::fs::write(taxon.join("birdtrace_map.json"), b"{}").unwrap();
        std::fs::write(taxon.join("txt_emb_bioclip-2.5.npy"), b"npy").unwrap();
        std::fs::write(taxon.join("txt_emb_bioclip-2.5.json"), b"[]").unwrap();
        std::fs::write(
            taxon.join("VERSION"),
            r#"{"generated_at":"2026-12-15T04:50:14Z"}"#,
        )
        .unwrap();

        let mgr = crate::PluginManager::from_dirs(
            None,
            None,
            Some(desktop.clone()),
            photo_config::PluginsConfig::default(),
            false,
        );
        let remote = crate::builtin_default_registry();
        let resolutions = mgr.resolve_remote_registry(&remote);
        assert_eq!(resolutions.len(), 19);

        for res in &resolutions {
            if matches!(
                res.plugin_id.as_str(),
                "pitta.detector.general"
                    | "pitta.classifier.bioclip25"
                    | "pitta.enhance.scunet-psnr"
                    | "pitta.recognition.workbench"
            ) || res.plugin_id.starts_with("pitta.bundled.")
            {
                assert!(
                    mgr.registry.get(&res.plugin_id).is_none(),
                    "pure external plugin {} should not be legacy-mapped from models/ or data/taxon/",
                    res.plugin_id
                );
                continue;
            }
            let inst = mgr
                .registry
                .get(&res.plugin_id)
                .unwrap_or_else(|| panic!("missing legacy plugin {}", res.plugin_id));
            assert_eq!(inst.origin, crate::PluginOrigin::LegacyMapped);
            // 内置鸟类检测与 BirdTrace 专精走 builtin_broker 可直接启用，开箱支持识别。
            assert!(
                inst.is_enabled(),
                "builtin broker plugin {} should be Enabled, got {:?}",
                res.plugin_id,
                inst.state
            );

            let resolved = res
                .resolved
                .as_ref()
                .unwrap_or_else(|| panic!("no resolved release for {}", res.plugin_id));
            let remote_v = semver::Version::parse(resolved.release.version.trim()).unwrap();
            let local_v = inst.manifest.parsed_version().unwrap();
            assert!(
                !(remote_v > local_v),
                "unexpected update alert for {}: remote {} > local {}",
                res.plugin_id,
                remote_v,
                local_v
            );
        }

        // 在 user_dir 安装外部进程版 pitta.detector.bird 后，birdtrace 的 recommends 应由外部插件满足
        let ext_bird = user_dir.join("pitta.detector.bird");
        std::fs::create_dir_all(&ext_bird).unwrap();
        std::fs::write(
            ext_bird.join("plugin.toml"),
            r#"
schema = 1
id = "pitta.detector.bird"
name = "鸟类检测器"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "AGPL-3.0"
commercial_ok = false

[process]
command = "bin/photo-plugin-vision"
args = ["--mode", "detect"]

[[extensions]]
point = "recognize.detector"
driver = "process"
provided_classes = ["bird", "mammal"]
is_bird_specialist = true
"#,
        )
        .unwrap();

        let mgr_with_ext = crate::PluginManager::from_dirs(
            None,
            Some(user_dir),
            Some(desktop),
            photo_config::PluginsConfig::default(),
            false,
        );
        assert_eq!(
            mgr_with_ext
                .registry
                .get("pitta.detector.bird")
                .unwrap()
                .origin,
            crate::PluginOrigin::UserDownloaded
        );
        let enabled_manifests: Vec<&PluginManifest> = mgr_with_ext
            .registry
            .all()
            .filter(|p| p.is_enabled())
            .map(|p| &p.manifest)
            .collect();
        let bt = mgr_with_ext
            .registry
            .get("pitta.classifier.birdtrace")
            .unwrap();
        assert!(!bt.manifest.dependencies.recommends.is_empty());
        for rec in &bt.manifest.dependencies.recommends {
            let spec = crate::capabilities::DependencySpec::parse(rec).unwrap();
            assert!(
                spec.is_satisfied_by(&enabled_manifests),
                "unsatisfied recommends {rec}"
            );
        }
    }
}
