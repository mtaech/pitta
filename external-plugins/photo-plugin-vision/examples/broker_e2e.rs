//! 端到端验证：ProcessClient -> photo-plugin-vision -> host.inference -> photo-inference-broker。
//!
//! 需要本机已安装 pitta.classifier.bioclip25 资产，且已构建 photo-plugin-vision 与
//! photo-inference-broker。可用 PITTA_E2E_ASSET_DIR 指定资产目录。

use std::path::PathBuf;

use photo_plugin::{PluginManifest, ProcessClient, ProcessDecl};
use serde_json::json;

fn target_debug_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    exe.parent().unwrap().parent().unwrap().to_path_buf()
}

#[cfg(unix)]
fn main() {
    let bin_dir = target_debug_dir();
    let plugin_bin = bin_dir.join("photo-plugin-vision");
    let broker_bin = bin_dir.join("photo-inference-broker");
    assert!(plugin_bin.is_file(), "缺少 {}", plugin_bin.display());
    assert!(broker_bin.is_file(), "缺少 {}", broker_bin.display());
    photo_plugin::set_inference_broker_binary(broker_bin);
    let data_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data");
    let data_dir = data_dir.canonicalize().unwrap_or(data_dir);
    println!(
        "E2E data_dir={} catalog={}",
        data_dir.display(),
        data_dir.join("bird_catalog.db").is_file()
    );
    if data_dir.join("bird_catalog.db").is_file() {
        photo_plugin::set_recognition_host_context(photo_plugin::RecognitionHostContext {
            builtin_data_dir: Some(data_dir.clone()),
            catalog_db: Some(data_dir.join("bird_catalog.db")),
            plugin_settings: Default::default(),
        });
    }

    let assets_dir = std::env::var_os("PITTA_E2E_ASSET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").expect("HOME"))
                .join(".local/share/pitta/plugins/pitta.classifier.bioclip25")
        });
    if !assets_dir.is_dir() {
        println!("SKIP: 缺少资产目录 {}", assets_dir.display());
        return;
    }

    let tmp = tempfile::Builder::new()
        .prefix("pitta-e2e-bioclip-")
        .tempdir_in(assets_dir.parent().unwrap())
        .unwrap();
    let plugin_dir = tmp.path();
    let template = include_str!("../../pitta.classifier.bioclip25/plugin.toml");
    std::fs::write(plugin_dir.join("plugin.toml"), template).unwrap();
    std::fs::create_dir_all(plugin_dir.join("bin")).unwrap();
    std::os::unix::fs::symlink(&plugin_bin, plugin_dir.join("bin/photo-plugin-vision")).unwrap();
    for entry in std::fs::read_dir(&assets_dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name == "plugin.toml" {
            continue;
        }
        let target = plugin_dir.join(&name);
        if !target.exists() {
            if std::fs::hard_link(entry.path(), &target).is_err() {
                std::fs::copy(entry.path(), &target).unwrap();
            }
        }
    }

    let decl = ProcessDecl {
        command: "bin/photo-plugin-vision".into(),
        args: vec!["--mode".into(), "bioclip".into()],
        env: Default::default(),
        timeout_ms: Some(120_000),
    };
    let manifest = PluginManifest::from_toml_file(&plugin_dir.join("plugin.toml")).unwrap();
    assert_eq!(manifest.id, "pitta.classifier.bioclip25");

    let client = ProcessClient::new("pitta.classifier.bioclip25", plugin_dir, decl);
    let img = image::RgbImage::from_pixel(64, 64, image::Rgb([120, 130, 140]));
    let mut png = Vec::new();
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let result = client
        .request(
            "classify",
            json!({
                "image_png": png,
                "bbox": [0.0, 0.0, 1.0, 1.0],
                "width": 64,
                "height": 64,
            }),
        )
        .unwrap();
    let candidates = result
        .get("candidates")
        .and_then(|value| value.as_array())
        .cloned()
        .unwrap_or_default();
    println!("E2E_OK candidates={}", candidates.len());
    assert!(!candidates.is_empty(), "推理结果为空: {result}");
    if let Some(first) = candidates.first() {
        println!(
            "E2E_OK first_taxon={}",
            first.get("taxon").cloned().unwrap_or_default()
        );
        let cn_name = first
            .get("taxon")
            .and_then(|taxon| taxon.get("cnName"))
            .and_then(|value| value.as_str())
            .unwrap_or("");
        assert!(
            !cn_name.is_empty(),
            "宿主识别上下文未生效：首候选中文名为空: {first}"
        );
    }
    let embed = client
        .request(
            "embed",
            json!({
                "image_png": png,
                "bbox": [0.0, 0.0, 1.0, 1.0],
                "width": 64,
                "height": 64,
            }),
        )
        .unwrap();
    let vector_len = embed
        .get("vector")
        .and_then(|value| value.as_array())
        .map(|value| value.len())
        .unwrap_or(0);
    println!("E2E_OK embed_dim={vector_len}");
    assert_eq!(vector_len, 1024);
    client.shutdown();

    // 真实检测器链路：宿主 → vision 插件 detect → host.inference.vision.detect → broker
    let detector_assets = std::env::var_os("PITTA_E2E_DETECTOR_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").expect("HOME"))
                .join(".local/share/pitta/plugins/pitta.detector.general")
        });
    if !detector_assets.is_dir() {
        println!("SKIP: 缺少检测器资产目录 {}", detector_assets.display());
        return;
    }
    let det_tmp = tempfile::Builder::new()
        .prefix("pitta-e2e-detector-")
        .tempdir_in(detector_assets.parent().unwrap())
        .unwrap();
    let det_dir = det_tmp.path();
    let det_template = include_str!("../../pitta.detector.general/plugin-process.toml");
    std::fs::write(det_dir.join("plugin.toml"), det_template).unwrap();
    std::fs::create_dir_all(det_dir.join("bin")).unwrap();
    std::os::unix::fs::symlink(&plugin_bin, det_dir.join("bin/photo-plugin-vision")).unwrap();
    for entry in std::fs::read_dir(&detector_assets).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name == "plugin.toml" {
            continue;
        }
        let target = det_dir.join(&name);
        if !target.exists() {
            if std::fs::hard_link(entry.path(), &target).is_err() {
                std::fs::copy(entry.path(), &target).unwrap();
            }
        }
    }
    let det_client = ProcessClient::new(
        "pitta.detector.general",
        det_dir,
        ProcessDecl {
            command: "bin/photo-plugin-vision".into(),
            args: vec!["--mode".into(), "detect".into()],
            env: Default::default(),
            timeout_ms: Some(120_000),
        },
    );
    let data = vec![0.0_f32; 3 * 640 * 640];
    let det_result = det_client
        .request(
            "detect",
            json!({
                "input": "letterbox",
                "input_size": 640,
                "data": data,
                "score_floor": 0.25,
                "pad_x": 0.0,
                "pad_y": 0.0,
                "scaled_w": 640.0,
                "scaled_h": 640.0,
            }),
        )
        .unwrap();
    let det_candidates = det_result
        .get("candidates")
        .and_then(|value| value.as_array())
        .cloned()
        .unwrap_or_default();
    println!("E2E_OK detect_candidates={}", det_candidates.len());
    det_client.shutdown();
}

#[cfg(not(unix))]
fn main() {
    println!("SKIP: 该示例当前仅在 Unix 上运行");
}
