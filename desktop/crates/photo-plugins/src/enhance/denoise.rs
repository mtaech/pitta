//! AI 图像降噪扩展点宿主侧类型与 `process` 驱动（`enhance.denoiser`）。
//!
//! 原生 ONNX 分块降噪实现（`onnx_tiled_rgb`）已迁至 `photo-inference::enhance_denoise`，
//! 宿主 crate 不再依赖 `ort`；本模块只保留 trait、元数据类型、进程降噪器与插件加载器。
//! 加载器仅接受 `process` 驱动，遇到 `onnx_tiled_rgb` 会警告并跳过。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::RgbImage;
use photo_plugin::broker::{BROKER_LONG_REQUEST_TIMEOUT, InferenceTask};
use photo_plugin::process::METHOD_DENOISE;
use photo_plugin::{ExtensionBinding, PluginPermission, PluginRegistry, SharedProcessClient};
use thiserror::Error;

/// 默认推理参数（当 manifest 未显式覆盖时使用）。
pub const DEFAULT_TILE_SIZE: u32 = 640;
pub const DEFAULT_OVERLAP: u32 = 64;
pub const DEFAULT_ALIGN_MULTIPLE: u32 = 64;
pub const DEFAULT_STRENGTH: f32 = 1.0;
/// 增强插件省略 `timeout_ms` 时的进程兜底超时（高于 broker 900s 长请求上限 + 30s 余量）。
pub const DEFAULT_ENHANCE_PROCESS_TIMEOUT_MS: u64 =
    BROKER_LONG_REQUEST_TIMEOUT.as_secs() * 1000 + 30_000;

#[derive(Debug, Error)]
pub enum DenoiseError {
    #[error("未启用任何 AI 图像降噪插件")]
    NoPluginEnabled,

    #[error("降噪任务已取消")]
    Cancelled,

    #[error("不支持的降噪驱动: {0}")]
    UnsupportedDriver(String),

    #[error("降噪模型加载失败: {0}")]
    ModelLoad(String),

    #[error("降噪推理失败: {0}")]
    Inference(String),

    #[error("输入图像无效: {0}")]
    InvalidInput(String),
}

/// 降噪模型元数据快照（用于状态栏 / 面板展示与缓存校对）。
#[derive(Debug, Clone)]
pub struct DenoiseModelInfo {
    pub plugin_id: String,
    pub plugin_name: String,
    pub backend: String,
    pub tile_size: u32,
    pub overlap: u32,
    pub default_strength: f32,
}

/// 分块推理进度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DenoiseProgress {
    pub done_tiles: usize,
    pub total_tiles: usize,
}

/// 通用图像降噪器抽象（供 `photo-ui` 持有缓存会话并在后台运行）。
pub trait ImageDenoiser: Send {
    fn info(&self) -> &DenoiseModelInfo;

    /// 对 8-bit sRGB 图像执行降噪。
    /// - `strength`: `None` 使用插件默认强度（SCUNet PSNR 默认 `1.0` = 100% 直出）。
    /// - `cancel`: 原子取消标志；每块推理前/后检查。
    /// - `on_progress`: 每完成一个分块时回调。
    fn denoise_rgb8(
        &mut self,
        img: &RgbImage,
        strength: Option<f32>,
        cancel: Option<&AtomicBool>,
        on_progress: &mut dyn FnMut(DenoiseProgress),
    ) -> Result<RgbImage, DenoiseError>;
}

/// 原生进程降噪器（`driver = "process"`）：把分块降噪推理交给共享插件进程执行。
pub struct ProcessDenoiser {
    client: SharedProcessClient,
    info: DenoiseModelInfo,
    #[cfg(test)]
    effective_timeout_ms: u64,
}

impl ProcessDenoiser {
    /// 从扩展绑定构造共享进程客户端；缺少安装目录或 `[process]` 配置时报加载失败。
    pub fn from_binding(binding: &ExtensionBinding) -> Result<Self, DenoiseError> {
        Self::from_binding_with_permissions(binding, None)
    }

    /// 从扩展绑定与显式权限列表构造共享进程客户端。
    pub fn from_binding_with_permissions(
        binding: &ExtensionBinding,
        permissions: Option<&[PluginPermission]>,
    ) -> Result<Self, DenoiseError> {
        let plugin_id = &binding.plugin_id;
        let dir = binding.install_dir.as_ref().ok_or_else(|| {
            DenoiseError::ModelLoad(format!("进程降噪插件 {plugin_id} 缺少安装目录"))
        })?;
        let mut decl = binding.process.clone().ok_or_else(|| {
            DenoiseError::ModelLoad(format!("进程降噪插件 {plugin_id} 缺少 [process] 配置"))
        })?;
        // 省略 timeout_ms 时至少覆盖 broker 900s 长推理上限并保留余量，避免 330s 提前超时。
        let effective_timeout_ms = *decl
            .timeout_ms
            .get_or_insert(DEFAULT_ENHANCE_PROCESS_TIMEOUT_MS);
        let tile_size = binding
            .decl
            .get_i64("tile_size")
            .unwrap_or(DEFAULT_TILE_SIZE as i64)
            .clamp(1, 8192) as u32;
        let overlap = binding
            .decl
            .get_i64("overlap")
            .map(|v| v.max(0) as u32)
            .unwrap_or(DEFAULT_OVERLAP);
        let default_strength = binding
            .decl
            .get_f64("default_strength")
            .map(|v| v as f32)
            .unwrap_or(DEFAULT_STRENGTH)
            .clamp(0.0, 1.0);
        let info = DenoiseModelInfo {
            plugin_id: plugin_id.clone(),
            plugin_name: binding.plugin_name.clone(),
            backend: "process".to_string(),
            tile_size,
            overlap,
            default_strength,
        };
        let _ = effective_timeout_ms;
        Ok(Self {
            client: photo_plugin::shared_process_client(
                plugin_id,
                dir,
                decl,
                permissions.map(|list| list.to_vec()),
            ),
            info,
            #[cfg(test)]
            effective_timeout_ms,
        })
    }
}

fn encode_rgb_png(img: &RgbImage) -> Result<Vec<u8>, DenoiseError> {
    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    image::DynamicImage::ImageRgb8(img.clone())
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|e| DenoiseError::Inference(format!("编码输入图像失败: {e}")))?;
    Ok(out)
}

impl ImageDenoiser for ProcessDenoiser {
    fn info(&self) -> &DenoiseModelInfo {
        &self.info
    }

    fn denoise_rgb8(
        &mut self,
        img: &RgbImage,
        strength: Option<f32>,
        cancel: Option<&AtomicBool>,
        on_progress: &mut dyn FnMut(DenoiseProgress),
    ) -> Result<RgbImage, DenoiseError> {
        let (w, h) = img.dimensions();
        if w == 0 || h == 0 {
            return Err(DenoiseError::InvalidInput("图像宽高不能为 0".into()));
        }
        if is_cancelled(cancel) {
            return Err(DenoiseError::Cancelled);
        }
        let effective_strength = strength
            .unwrap_or(self.info.default_strength)
            .clamp(0.0, 1.0);
        if effective_strength <= 1e-4 {
            return Ok(img.clone());
        }
        let image_png = encode_rgb_png(img)?;
        let image_png_b64 = BASE64.encode(&image_png);
        on_progress(DenoiseProgress {
            done_tiles: 0,
            total_tiles: 1,
        });
        let (tx, rx) = channel();
        let task = InferenceTask::new(&self.info.plugin_id, tx);
        let params = serde_json::json!({
            "image_png_b64": image_png_b64,
            "width": w,
            "height": h,
            "strength": effective_strength,
            "task_id": task.task_id(),
        });
        let client = &self.client;
        let mut cancel_sent = false;
        let mut last_progress: Option<(usize, usize)> = None;
        let rpc_result: Result<serde_json::Value, String> = std::thread::scope(|scope| {
            let handle = scope.spawn(move || client.request(METHOD_DENOISE, params));
            loop {
                match rx.recv_timeout(Duration::from_millis(20)) {
                    Ok(progress) => {
                        let mapped = DenoiseProgress {
                            done_tiles: progress.current as usize,
                            total_tiles: progress.total.max(1) as usize,
                        };
                        last_progress = Some((mapped.done_tiles, mapped.total_tiles));
                        on_progress(mapped);
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                if is_cancelled(cancel) && !cancel_sent {
                    task.cancel();
                    cancel_sent = true;
                }
                if handle.is_finished() {
                    while let Ok(progress) = rx.try_recv() {
                        let mapped = DenoiseProgress {
                            done_tiles: progress.current as usize,
                            total_tiles: progress.total.max(1) as usize,
                        };
                        last_progress = Some((mapped.done_tiles, mapped.total_tiles));
                        on_progress(mapped);
                    }
                    break;
                }
            }
            match handle.join() {
                Ok(Ok(value)) => Ok(value),
                Ok(Err(err)) => Err(err.to_string()),
                Err(_) => Err("进程降噪请求线程异常退出".into()),
            }
        });
        let result = match rpc_result {
            Ok(value) => value,
            Err(message) => {
                if cancel_sent || is_cancelled(cancel) || is_cancel_error(&message) {
                    return Err(DenoiseError::Cancelled);
                }
                return Err(DenoiseError::Inference(message));
            }
        };
        if is_cancelled(cancel) {
            return Err(DenoiseError::Cancelled);
        }
        let out_bytes: Vec<u8> = match result
            .get("image_png_b64")
            .and_then(serde_json::Value::as_str)
        {
            Some(encoded) => BASE64.decode(encoded).map_err(|e| {
                DenoiseError::Inference(format!("进程降噪器返回 image_png_b64 解码失败: {e}"))
            })?,
            None => serde_json::from_value(
                result
                    .get("image_png")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
            )
            .map_err(|e| {
                DenoiseError::Inference(format!("进程降噪器返回缺少有效 image_png_b64: {e}"))
            })?,
        };
        if out_bytes.is_empty() {
            return Err(DenoiseError::Inference(
                "进程降噪器返回空的 image_png".into(),
            ));
        }
        let decoded = image::load_from_memory(&out_bytes)
            .map_err(|e| DenoiseError::Inference(format!("进程降噪结果解码失败: {e}")))?
            .to_rgb8();
        if decoded.dimensions() != (w, h) {
            return Err(DenoiseError::Inference(format!(
                "进程降噪输出尺寸不一致: 期望 {}x{}，实际 {}x{}",
                w,
                h,
                decoded.width(),
                decoded.height()
            )));
        }
        let final_total = last_progress.map(|(_, total)| total.max(1)).unwrap_or(1);
        if last_progress != Some((final_total, final_total)) {
            on_progress(DenoiseProgress {
                done_tiles: final_total,
                total_tiles: final_total,
            });
        }
        Ok(decoded)
    }
}

/// 从 `PluginRegistry` 中按优先级加载当前启用的最优 AI 降噪器插件。
///
/// 宿主只装配 `process` 驱动；`onnx_tiled_rgb` 等原生驱动已迁至 `photo-inference`，
/// 若插件仍声明该驱动则警告并跳过。
pub fn load_image_denoiser_from_registry(
    registry: &PluginRegistry,
    plugin_settings: &BTreeMap<String, toml::Table>,
) -> Result<Box<dyn ImageDenoiser>, DenoiseError> {
    let bindings = registry.capabilities.image_denoiser_bindings();
    if bindings.is_empty() {
        return Err(DenoiseError::NoPluginEnabled);
    }

    let mut last_err: Option<DenoiseError> = None;
    for binding in bindings {
        let Some(driver) = photo_recognize::resolve_decl_driver(
            photo_plugin::ExtensionPointId::EnhanceDenoiser,
            &binding.plugin_id,
            &binding.decl,
        ) else {
            continue;
        };
        match driver {
            "process" => match ProcessDenoiser::from_binding_with_permissions(
                binding,
                registry.capabilities.permissions_for(&binding.plugin_id),
            ) {
                Ok(denoiser) => {
                    // 仅补入尚无运行时值的降噪插件配置，避免覆盖其他插件或运行时 host.settings.set 更新。
                    if let Some(table) = plugin_settings.get(&binding.plugin_id) {
                        let mut seed = BTreeMap::new();
                        seed.insert(binding.plugin_id.clone(), table.clone());
                        photo_plugin::merge_missing_plugin_settings(seed);
                    }
                    return Ok(Box::new(denoiser));
                }
                Err(e) => {
                    tracing::warn!("加载进程降噪插件 {} 失败: {e}", binding.plugin_id);
                    last_err = Some(e);
                }
            },
            "onnx_tiled_rgb" => {
                tracing::warn!(
                    "降噪插件 {} 的驱动 'onnx_tiled_rgb' 已迁至 photo-inference，宿主仅接受 process 驱动，跳过",
                    binding.plugin_id
                );
                last_err = Some(DenoiseError::UnsupportedDriver(driver.to_string()));
            }
            other => {
                tracing::warn!(
                    "降噪插件 {} 的驱动 '{}' 暂不支持原生装配，跳过",
                    binding.plugin_id,
                    other
                );
                last_err = Some(DenoiseError::UnsupportedDriver(other.to_string()));
            }
        }
    }

    Err(last_err.unwrap_or(DenoiseError::NoPluginEnabled))
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|c| c.load(Ordering::Relaxed))
}

fn is_cancel_error(message: &str) -> bool {
    message.to_lowercase().contains("cancel") || message.contains("取消")
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_plugin::PluginManager;

    #[test]
    fn test_image_denoiser_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<Box<dyn ImageDenoiser>>();
        assert_send::<ProcessDenoiser>();
    }

    #[test]
    fn test_load_image_denoiser_from_empty_registry_returns_no_plugin() {
        let tmp = tempfile::TempDir::new().unwrap();
        let mgr = PluginManager::from_dirs(
            Some(tmp.path().join("empty_plugins")),
            None,
            None,
            Default::default(),
            false,
        );
        let err = match load_image_denoiser_from_registry(&mgr.registry, &mgr.config.settings) {
            Ok(_) => panic!("空注册表应返回 NoPluginEnabled"),
            Err(e) => e,
        };
        assert!(matches!(err, DenoiseError::NoPluginEnabled));
    }

    #[test]
    fn test_load_image_denoiser_skips_onnx_tiled_rgb_driver() {
        let tmp = tempfile::TempDir::new().unwrap();
        let plugins = tmp.path().join("plugins");
        let dir = plugins.join("test.denoise.native");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("plugin.toml"),
            r#"
schema = 1
id = "test.denoise.native"
name = "原生降噪测试插件"
version = "1.0.0"
category = "enhance"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "enhance.denoiser"
driver = "onnx_tiled_rgb"
model_file = "denoise.onnx"
"#,
        )
        .unwrap();
        let mgr = PluginManager::from_dirs(Some(plugins), None, None, Default::default(), false);
        let err = match load_image_denoiser_from_registry(&mgr.registry, &mgr.config.settings) {
            Ok(_) => panic!("onnx_tiled_rgb 应由插件进程承载，宿主应跳过"),
            Err(e) => e,
        };
        match err {
            // 注册表 scan 已按驱动白名单将遗留 onnx_tiled_rgb 标为 Faulted，插件不进入启用列表
            DenoiseError::NoPluginEnabled => {}
            DenoiseError::UnsupportedDriver(d) => assert_eq!(d, "onnx_tiled_rgb"),
            other => panic!("期望 NoPluginEnabled 或 UnsupportedDriver，实际 {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_process_denoiser_roundtrip_in_plugin_process() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::TempDir::new().unwrap();
        let plugins = tmp.path().join("plugins");
        let dir = plugins.join("test.process.denoise");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("plugin.toml"),
            r#"
schema = 1
id = "test.process.denoise"
name = "进程降噪测试插件"
version = "1.0.0"
category = "enhance"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "plugin.py"
timeout_ms = 3000

[[extensions]]
point = "enhance.denoiser"
driver = "process"
default_strength = 0.8
"#,
        )
        .unwrap();
        let script = r#"#!/usr/bin/env python3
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
    if req.get('method') == 'denoise':
        p = req.get('params', {})
        assert p['width'] == 4 and p['height'] == 3
        assert abs(p['strength'] - 0.8) < 1e-5
        import base64
        assert len(base64.b64decode(p['image_png_b64'])) > 8
        result = {'image_png_b64': p['image_png_b64']}
    else:
        result = {}
    write_msg({'jsonrpc': '2.0', 'id': rid, 'result': result})
"#;
        let script_path = dir.join("plugin.py");
        std::fs::write(&script_path, script).unwrap();
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();

        let mgr = PluginManager::from_dirs(Some(plugins), None, None, Default::default(), false);
        let mut denoiser =
            load_image_denoiser_from_registry(&mgr.registry, &mgr.config.settings).unwrap();
        let info = denoiser.info();
        assert_eq!(info.backend, "process");
        assert_eq!(info.plugin_id, "test.process.denoise");
        assert!((info.default_strength - 0.8).abs() < 1e-5);

        let img = RgbImage::from_pixel(4, 3, image::Rgb([12, 34, 56]));
        let mut ticks = Vec::new();
        let out = denoiser
            .denoise_rgb8(&img, None, None, &mut |p| {
                ticks.push((p.done_tiles, p.total_tiles))
            })
            .unwrap();
        assert_eq!(out.dimensions(), (4, 3));
        assert_eq!(out.as_raw(), img.as_raw());
        assert_eq!(ticks, vec![(0, 1), (1, 1)]);
    }

    #[test]
    fn test_process_denoiser_timeout_fallback_and_preserves_runtime_settings() {
        let tmp = tempfile::TempDir::new().unwrap();
        let plugins = tmp.path().join("plugins");
        let dir = plugins.join("test.denoise.timeout");
        std::fs::create_dir_all(&dir).unwrap();
        // manifest 省略 timeout_ms，必须自动回落到 >= BROKER_LONG_REQUEST_TIMEOUT (930s)。
        std::fs::write(
            dir.join("plugin.toml"),
            r#"
schema = 1
id = "test.denoise.timeout"
name = "省略超时测试降噪插件"
version = "1.0.0"
category = "enhance"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "plugin.py"

[[extensions]]
point = "enhance.denoiser"
driver = "process"
"#,
        )
        .unwrap();

        let mgr = PluginManager::from_dirs(Some(plugins), None, None, Default::default(), false);
        let binding = mgr.registry.capabilities.image_denoiser_bindings()[0];
        let denoiser = ProcessDenoiser::from_binding(binding).unwrap();
        assert_eq!(
            denoiser.effective_timeout_ms,
            DEFAULT_ENHANCE_PROCESS_TIMEOUT_MS
        );
        assert!(
            denoiser.effective_timeout_ms >= BROKER_LONG_REQUEST_TIMEOUT.as_millis() as u64,
            "降噪超时必须不低于 broker 长请求超时"
        );

        // 模拟运行时通过 host.settings.set 写入的其他插件与本插件设置，加载降噪器时均不得被清空或覆盖。
        photo_plugin::update_recognition_host_context(|ctx| {
            ctx.plugin_settings
                .entry("test.runtime.other.denoise".to_string())
                .or_default()
                .insert("token".into(), toml::Value::String("keep-me".into()));
            ctx.plugin_settings
                .entry("test.denoise.timeout".to_string())
                .or_default()
                .insert("strength".into(), toml::Value::Float(0.42));
        });
        let mut stale_settings = BTreeMap::new();
        let mut tbl = toml::Table::new();
        tbl.insert("strength".into(), toml::Value::Float(0.99));
        tbl.insert("tile_size".into(), toml::Value::Integer(512));
        stale_settings.insert("test.denoise.timeout".to_string(), tbl);

        let _loaded = load_image_denoiser_from_registry(&mgr.registry, &stale_settings).unwrap();
        let ctx = photo_plugin::recognition_host_context();
        assert_eq!(
            ctx.plugin_settings
                .get("test.runtime.other.denoise")
                .and_then(|t| t.get("token"))
                .and_then(toml::Value::as_str),
            Some("keep-me"),
            "其他插件的运行时设置不得被降噪加载器清空"
        );
        assert_eq!(
            ctx.plugin_settings
                .get("test.denoise.timeout")
                .and_then(|t| t.get("strength"))
                .and_then(toml::Value::as_float),
            Some(0.42),
            "本插件已有的运行时设置不得被旧快照覆盖"
        );
        assert_eq!(
            ctx.plugin_settings
                .get("test.denoise.timeout")
                .and_then(|t| t.get("tile_size"))
                .and_then(toml::Value::as_integer),
            Some(512),
            "尚无运行时值的键应被正常补入"
        );
    }
}
