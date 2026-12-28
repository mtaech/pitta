//! 通用图片标签器（`recognize.image_tagger`）扩展点引擎与 `process` 驱动适配。
//!
//! 将「行为/场景语义打标」「通用多标签/Softmax 分类打标」统一为插件能力；
//! 原生标签器（`embedding_prototype_tagger` /
//! `onnx_multilabel_tagger` / `onnx_softmax_tagger`）已迁至 `photo-inference`。

use std::collections::BTreeMap;
use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::DynamicImage;
use photo_domain::{BBox, PhotoTag, TagStatus};
use photo_plugin::process::METHOD_TAG;
use photo_plugin::{
    EffectiveCapabilities, ExtensionBinding, ExtensionPointId, PluginPermission, PluginRegistry,
    SharedProcessClient,
};
use serde::Deserialize;

use crate::RecognizeError;

/// 单张图片传入标签器引擎的上下文。
pub struct TaggingInput<'a> {
    /// 已解码图像（仅需图驱动启用时才要求；纯向量原型打标可为 `None`）。
    pub image: Option<&'a DynamicImage>,
    /// 主主体归一化边框（若无主体可为 `None`）。
    pub subject_bbox: Option<BBox>,
    /// 主体/物种是否已确认或检出为鸟类。
    pub is_bird: bool,
    /// 当前检出/识别到的生物域列表（如 `["Aves"]`）。
    pub detected_domains: &'a [String],
    /// 已提取并 L2 归一化的视觉嵌入向量（供 `embedding_prototype_tagger` 复用）。
    pub embedding: Option<&'a [f32]>,
    /// 嵌入向量所属特征空间标识（如 `"bioclip-2.5-vit-h-14"`）。
    pub embed_space: Option<&'a str>,
    /// 可选：已缓存的飞版 vs 停栖原型余弦差值（供进程标签器融合）。
    pub bif_margin: Option<f32>,
}

/// 单个图片标签器能力描述符。
#[derive(Debug, Clone)]
pub struct TaggerCaps {
    pub plugin_id: String,
    pub namespace: String,
    pub requires_image: bool,
    pub requires_embedding: bool,
    pub embed_space: Option<String>,
    pub requires_domains: Vec<String>,
}

/// 统一图片标签器抽象。
pub trait ImageTagger: Send {
    fn caps(&self) -> &TaggerCaps;
    fn tag(&mut self, input: &TaggingInput<'_>) -> Result<Vec<PhotoTag>, RecognizeError>;

    /// 是否声明处理给定标签键（默认按 `<namespace>:` 前缀匹配 `caps().namespace`）。
    fn handles_tag_key(&self, tag_key: &str) -> bool {
        let ns = tag_key.split(':').next().unwrap_or("");
        !ns.is_empty() && self.caps().namespace.eq_ignore_ascii_case(ns)
    }
}

pub fn domains_satisfied(required: &[String], input: &TaggingInput<'_>) -> bool {
    if required.is_empty() {
        return true;
    }
    required.iter().any(|req| {
        (req.eq_ignore_ascii_case("Aves") && input.is_bird)
            || input
                .detected_domains
                .iter()
                .any(|d| d.eq_ignore_ascii_case(req))
    })
}

// ---------------------------------------------------------------------------
// Driver 5: ProcessTagger (process)
// ---------------------------------------------------------------------------

/// 原生进程标签器：把打标推理交给插件进程（`driver = "process"`）。
pub struct ProcessTagger {
    client: SharedProcessClient,
    caps: TaggerCaps,
    badge_tags: Vec<String>,
}

impl ProcessTagger {
    /// 从扩展绑定装配进程标签器，能力声明取自 manifest 参数。
    pub fn from_binding(
        plugin_id: &str,
        binding: &ExtensionBinding,
    ) -> Result<Self, RecognizeError> {
        Self::from_binding_with_permissions(plugin_id, binding, None)
    }

    /// 从扩展绑定与显式权限列表装配共享进程标签器。
    pub fn from_binding_with_permissions(
        plugin_id: &str,
        binding: &ExtensionBinding,
        permissions: Option<&[PluginPermission]>,
    ) -> Result<Self, RecognizeError> {
        let client = crate::process_backend::process_client_with_permissions(
            plugin_id,
            binding,
            permissions,
        )?;
        let decl = &binding.decl;
        let requires_image = decl.get_bool("requires_image").unwrap_or(true);
        let requires_embedding = decl.get_bool("requires_embedding").unwrap_or(false);
        let badge_tags = decl
            .params
            .get("badge_tags")
            .and_then(toml::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(toml::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let caps = TaggerCaps {
            plugin_id: plugin_id.to_string(),
            namespace: decl.namespace().unwrap_or("general").to_string(),
            requires_image,
            requires_embedding,
            embed_space: decl.embed_space().map(str::to_string),
            requires_domains: decl.requires_domains(),
        };
        Ok(Self {
            client,
            caps,
            badge_tags,
        })
    }
}

fn encode_tag_image(image: Option<&DynamicImage>) -> Result<(Vec<u8>, u32, u32), RecognizeError> {
    let Some(img) = image else {
        return Ok((Vec::new(), 0, 0));
    };
    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    DynamicImage::ImageRgb8(img.to_rgb8()).write_to(&mut cursor, image::ImageFormat::Png)?;
    Ok((out, img.width(), img.height()))
}

#[derive(Deserialize)]
struct ProcessWireTag {
    tag_key: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    confidence: Option<f32>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    show_badge: bool,
}

fn parse_process_tags(
    result: &serde_json::Value,
    caps: &TaggerCaps,
    now: &str,
) -> Result<Vec<PhotoTag>, RecognizeError> {
    let items = match result {
        serde_json::Value::Array(items) => items,
        serde_json::Value::Object(map) => map
            .get("tags")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| RecognizeError::ModelLoad("进程标签器返回缺少 tags 数组".into()))?,
        _ => {
            return Err(RecognizeError::ModelLoad(
                "进程标签器返回格式错误：期望数组或 {tags:[...]}".into(),
            ));
        }
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let wire: ProcessWireTag = serde_json::from_value(item.clone())
            .map_err(|e| RecognizeError::ModelLoad(format!("进程标签器标签格式错误: {e}")))?;
        let tag_key = wire.tag_key.trim();
        if tag_key.is_empty() {
            continue;
        }
        let label = wire
            .label
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| tag_key.to_string());
        let namespace = wire
            .namespace
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| caps.namespace.clone());
        out.push(PhotoTag {
            tag_key: tag_key.to_string(),
            label,
            namespace,
            plugin_id: caps.plugin_id.clone(),
            confidence: wire.confidence.unwrap_or(0.0).clamp(0.0, 1.0),
            status: wire
                .status
                .as_deref()
                .and_then(TagStatus::parse)
                .unwrap_or(TagStatus::Auto),
            show_badge: wire.show_badge,
            updated_at: now.to_string(),
        });
    }
    Ok(out)
}

impl ImageTagger for ProcessTagger {
    fn caps(&self) -> &TaggerCaps {
        &self.caps
    }

    fn handles_tag_key(&self, tag_key: &str) -> bool {
        if self.badge_tags.iter().any(|k| k == tag_key) {
            return true;
        }
        let ns = tag_key.split(':').next().unwrap_or("");
        !ns.is_empty() && self.caps.namespace.eq_ignore_ascii_case(ns)
    }

    fn tag(&mut self, input: &TaggingInput<'_>) -> Result<Vec<PhotoTag>, RecognizeError> {
        if self.caps.requires_image && input.image.is_none() {
            return Ok(Vec::new());
        }
        if self.caps.requires_embedding && input.embedding.is_none() {
            return Ok(Vec::new());
        }
        if let (Some(req_space), Some(actual_space)) =
            (self.caps.embed_space.as_deref(), input.embed_space)
            && req_space != actual_space
        {
            return Ok(Vec::new());
        }
        if !domains_satisfied(&self.caps.requires_domains, input) {
            return Ok(Vec::new());
        }
        let (image_png, width, height) = encode_tag_image(input.image)?;
        let image_png_b64 = BASE64.encode(&image_png);
        let result = self
            .client
            .request(
                METHOD_TAG,
                serde_json::json!({
                    "image_png_b64": image_png_b64,
                    "width": width,
                    "height": height,
                    "subject_bbox": input.subject_bbox,
                    "is_bird": input.is_bird,
                    "detected_domains": input.detected_domains,
                    "embedding": input.embedding,
                    "embed_space": input.embed_space,
                    "bif_margin": input.bif_margin,
                }),
            )
            .map_err(|e| RecognizeError::ModelLoad(e.to_string()))?;
        let now = chrono::Utc::now().to_rfc3339();
        parse_process_tags(&result, &self.caps, &now)
    }
}

// ---------------------------------------------------------------------------
// Engine Coordinator: ImageTaggerEngine
// ---------------------------------------------------------------------------

/// 图片标签引擎：根据已启用插件与配置动态装配全部 `recognize.image_tagger` 扩展实现。
#[derive(Default)]
pub struct ImageTaggerEngine {
    taggers: Vec<Box<dyn ImageTagger>>,
    loaded_plugin_ids: Vec<String>,
}

impl ImageTaggerEngine {
    pub fn with_components(taggers: Vec<Box<dyn ImageTagger>>) -> Self {
        let mut loaded_plugin_ids = Vec::new();
        for t in &taggers {
            let pid = &t.caps().plugin_id;
            if !loaded_plugin_ids.contains(pid) {
                loaded_plugin_ids.push(pid.clone());
            }
        }
        Self {
            taggers,
            loaded_plugin_ids,
        }
    }

    /// 从 `PluginRegistry` 与插件设置装配全部已启用的图片标签插件。
    pub fn from_registry(
        registry: &PluginRegistry,
        settings: &BTreeMap<String, toml::Table>,
    ) -> Self {
        Self::from_capabilities_with_resolver(&registry.capabilities, settings, |pid, rel| {
            registry.get(pid).and_then(|p| p.resolve_asset(rel))
        })
    }

    /// 基于能力快照与资产解析回调装配图片标签器（便于单元测试与零模型隔离测试）。
    pub fn from_capabilities_with_resolver<F>(
        capabilities: &EffectiveCapabilities,
        settings: &BTreeMap<String, toml::Table>,
        mut resolve_asset: F,
    ) -> Self
    where
        F: FnMut(&str, &str) -> Option<PathBuf>,
    {
        let bindings = capabilities.image_tagger_bindings();
        let mut taggers: Vec<Box<dyn ImageTagger>> = Vec::new();

        for binding in bindings {
            let plugin_settings = settings.get(&binding.plugin_id);
            match build_tagger_from_binding_with_permissions(
                binding,
                plugin_settings,
                capabilities.permissions_for(&binding.plugin_id),
                &mut resolve_asset,
            ) {
                Ok(Some(tagger)) => taggers.push(tagger),
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!("图片标签插件 {} 装配失败，已跳过: {e}", binding.plugin_id);
                }
            }
        }

        Self::with_components(taggers)
    }

    pub fn is_empty(&self) -> bool {
        self.taggers.is_empty()
    }

    pub fn loaded_plugin_ids(&self) -> &[String] {
        &self.loaded_plugin_ids
    }

    pub fn handles_plugin(&self, plugin_id: &str) -> bool {
        self.loaded_plugin_ids.iter().any(|id| id == plugin_id)
    }

    /// 是否存在处理指定标签命名空间（如 `"pose"`）的图片标签器。
    pub fn handles_namespace(&self, namespace: &str) -> bool {
        self.taggers
            .iter()
            .any(|t| t.caps().namespace.eq_ignore_ascii_case(namespace))
    }

    /// 是否存在声明处理指定 `tag_key`（如 `TAG_KEY_IN_FLIGHT`）的图片标签器。
    pub fn handles_tag_key(&self, tag_key: &str) -> bool {
        self.taggers.iter().any(|t| t.handles_tag_key(tag_key))
    }

    pub fn needs_image(&self) -> bool {
        self.taggers.iter().any(|t| t.caps().requires_image)
    }

    pub fn needs_embedding(&self) -> bool {
        self.taggers.iter().any(|t| t.caps().requires_embedding)
    }

    /// 对单张照片执行所有前提满足的标签插件，按 `plugin_id` 分组返回（即使无命中也保留空 `Vec` 以便清理过期 `auto` 标签）。
    pub fn tag_image(&mut self, input: &TaggingInput<'_>) -> Vec<(String, Vec<PhotoTag>)> {
        let mut by_plugin: BTreeMap<String, Vec<PhotoTag>> = BTreeMap::new();
        for tagger in &mut self.taggers {
            let caps = tagger.caps();
            if caps.requires_image && input.image.is_none() {
                continue;
            }
            if caps.requires_embedding && input.embedding.is_none() {
                continue;
            }
            let pid = caps.plugin_id.clone();
            let entry = by_plugin.entry(pid.clone()).or_default();
            match tagger.tag(input) {
                Ok(tags) => entry.extend(tags),
                Err(e) => {
                    tracing::warn!("图片标签插件 {pid} 执行失败: {e}");
                }
            }
        }
        by_plugin.into_iter().collect()
    }
}

#[cfg(test)]
fn build_tagger_from_binding<F>(
    binding: &ExtensionBinding,
    plugin_settings: Option<&toml::Table>,
    resolve_asset: &mut F,
) -> Result<Option<Box<dyn ImageTagger>>, RecognizeError>
where
    F: FnMut(&str, &str) -> Option<PathBuf>,
{
    build_tagger_from_binding_with_permissions(binding, plugin_settings, None, resolve_asset)
}

fn build_tagger_from_binding_with_permissions<F>(
    binding: &ExtensionBinding,
    _plugin_settings: Option<&toml::Table>,
    permissions: Option<&[PluginPermission]>,
    _resolve_asset: &mut F,
) -> Result<Option<Box<dyn ImageTagger>>, RecognizeError>
where
    F: FnMut(&str, &str) -> Option<PathBuf>,
{
    let Some(driver) = crate::resolve_decl_driver(
        ExtensionPointId::RecognizeImageTagger,
        &binding.plugin_id,
        &binding.decl,
    ) else {
        return Ok(None);
    };
    match driver {
        "process" => Ok(Some(Box::new(
            ProcessTagger::from_binding_with_permissions(&binding.plugin_id, binding, permissions)?,
        ))),
        other => {
            tracing::warn!(
                "图片标签插件 {} 的驱动 '{}' 不再支持宿主原生装配（仅支持 process），跳过",
                binding.plugin_id,
                other
            );
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_plugin::ExtensionDecl;

    fn make_decl(
        point: photo_plugin::ExtensionPointId,
        driver: &str,
        extra: &[(&str, toml::Value)],
    ) -> ExtensionDecl {
        let mut params = toml::Table::new();
        for (k, v) in extra {
            params.insert((*k).to_string(), v.clone());
        }
        ExtensionDecl {
            point,
            driver: Some(driver.to_string()),
            priority: Some(100),
            params,
        }
    }

    /// 标签器装配：缺少 driver、未知 driver 与非 process 驱动均不装配；process 缺少配置报错。
    #[test]
    fn test_build_tagger_binding_only_supports_process_driver() {
        let binding = |decl: ExtensionDecl| ExtensionBinding {
            plugin_id: "org.example.tagger".into(),
            plugin_name: "示例标签器".into(),
            decl,
            process: None,
            install_dir: None,
        };
        let mut resolve = |_: &str, _: &str| None;

        // 缺少 driver
        let mut no_driver = make_decl(ExtensionPointId::RecognizeImageTagger, "process", &[]);
        no_driver.driver = None;
        assert!(
            build_tagger_from_binding(&binding(no_driver), None, &mut resolve)
                .unwrap()
                .is_none()
        );

        // 未知 driver
        let unknown = make_decl(
            ExtensionPointId::RecognizeImageTagger,
            "unknown_driver",
            &[],
        );
        assert!(
            build_tagger_from_binding(&binding(unknown), None, &mut resolve)
                .unwrap()
                .is_none()
        );

        // 原生驱动已移除：声明也不能装配
        for native in [
            "builtin_heuristic_bif",
            "embedding_prototype_tagger",
            "onnx_multilabel_tagger",
            "onnx_softmax_tagger",
        ] {
            let decl = make_decl(ExtensionPointId::RecognizeImageTagger, native, &[]);
            assert!(
                build_tagger_from_binding(&binding(decl), None, &mut resolve)
                    .unwrap()
                    .is_none()
            );
        }

        // process 驱动缺少 [process] 配置时报错
        let process = make_decl(ExtensionPointId::RecognizeImageTagger, "process", &[]);
        assert!(build_tagger_from_binding(&binding(process), None, &mut resolve).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn test_process_tagger_runs_in_plugin_process_and_checks_caps() {
        use photo_plugin::PluginManifest;
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::TempDir::new().unwrap();
        let script = r#"#!/usr/bin/env python3
#!/usr/bin/env python3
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
    if req.get('method') == 'tag':
        p = req.get('params') or {}
        import base64
        raw = base64.b64decode(p.get('image_png_b64') or '')
        assert raw[:8] == bytes([137, 80, 78, 71, 13, 10, 26, 10]), 'tag 缺少合法 image_png_b64'
        assert 'image_png' not in p, '不应再发送 image_png 数组'
        result = {'tags': [
            {'tag_key': 'pose:in_flight', 'label': '飞版', 'namespace': 'pose',
             'confidence': 0.93, 'status': 'auto', 'show_badge': True},
            {'tag_key': 'scene:wetland', 'label': '湿地', 'confidence': 0.42},
        ]}
    else:
        result = {}
    write_msg({'jsonrpc': '2.0', 'id': rid, 'result': result})
"#;
        let script_path = tmp.path().join("plugin.py");
        std::fs::write(&script_path, script).unwrap();
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();

        let toml_src = r#"
schema = 1
id = "org.example.proc-tagger"
name = "进程标签示例"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "plugin.py"
timeout_ms = 3000

[[extensions]]
point = "recognize.image_tagger"
driver = "process"
namespace = "pose"
requires_image = true
requires_embedding = false
"#;
        let manifest = PluginManifest::from_toml_str(toml_src).unwrap();
        let binding = ExtensionBinding {
            plugin_id: manifest.id.clone(),
            plugin_name: manifest.name.clone(),
            decl: manifest.extensions[0].clone(),
            process: manifest.process.clone(),
            install_dir: Some(tmp.path().to_path_buf()),
        };
        let mut resolve = |_: &str, _: &str| None;
        let mut tagger = build_tagger_from_binding(&binding, None, &mut resolve)
            .unwrap()
            .expect("process 驱动应装配成功");
        assert_eq!(tagger.caps().plugin_id, "org.example.proc-tagger");
        assert_eq!(tagger.caps().namespace, "pose");
        assert!(tagger.caps().requires_image);
        assert!(!tagger.caps().requires_embedding);

        let img = DynamicImage::ImageRgb8(image::RgbImage::new(8, 6));
        let tags = tagger
            .tag(&TaggingInput {
                image: Some(&img),
                subject_bbox: Some(BBox::new(0.1, 0.1, 0.9, 0.9)),
                is_bird: true,
                detected_domains: &["Aves".into()],
                embedding: None,
                embed_space: None,
                bif_margin: Some(0.2),
            })
            .unwrap();
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].tag_key, "pose:in_flight");
        assert_eq!(tags[0].label, "飞版");
        assert_eq!(tags[0].namespace, "pose");
        assert_eq!(tags[0].plugin_id, "org.example.proc-tagger");
        assert!((tags[0].confidence - 0.93).abs() < 1e-5);
        assert_eq!(tags[0].status, TagStatus::Auto);
        assert!(tags[0].show_badge);
        // 缺省 namespace 回落到插件默认命名空间
        assert_eq!(tags[1].namespace, "pose");
        assert_eq!(tags[1].label, "湿地");
        assert!(!tags[1].show_badge);

        // requires_embedding=true 且缺 embedding 时直接跳过，不调用进程
        let emb_toml = toml_src.replace("requires_embedding = false", "requires_embedding = true");
        let emb_manifest = PluginManifest::from_toml_str(&emb_toml).unwrap();
        let emb_binding = ExtensionBinding {
            plugin_id: emb_manifest.id.clone(),
            plugin_name: emb_manifest.name.clone(),
            decl: emb_manifest.extensions[0].clone(),
            process: emb_manifest.process.clone(),
            install_dir: Some(tmp.path().to_path_buf()),
        };
        let mut emb_tagger = build_tagger_from_binding(&emb_binding, None, &mut resolve)
            .unwrap()
            .unwrap();
        let skipped = emb_tagger
            .tag(&TaggingInput {
                image: Some(&img),
                subject_bbox: None,
                is_bird: true,
                detected_domains: &[],
                embedding: None,
                embed_space: None,
                bif_margin: None,
            })
            .unwrap();
        assert!(skipped.is_empty());
    }

    #[test]
    fn test_parse_process_tags_accepts_array_and_rejects_bad_shape() {
        let caps = TaggerCaps {
            plugin_id: "org.example.arr".into(),
            namespace: "scene".into(),
            requires_image: false,
            requires_embedding: false,
            embed_space: None,
            requires_domains: Vec::new(),
        };
        let arr = serde_json::json!([
            {"tag_key": "scene:rain", "confidence": 0.8, "status": "confirmed", "show_badge": true}
        ]);
        let tags = parse_process_tags(&arr, &caps, "2026-12-16T00:00:00Z").unwrap();
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].tag_key, "scene:rain");
        assert_eq!(tags[0].namespace, "scene");
        assert_eq!(tags[0].status, TagStatus::Confirmed);
        assert!(tags[0].show_badge);

        assert!(parse_process_tags(&serde_json::json!({"nope": 1}), &caps, "now").is_err());
        assert!(parse_process_tags(&serde_json::json!("bad"), &caps, "now").is_err());
    }
}
