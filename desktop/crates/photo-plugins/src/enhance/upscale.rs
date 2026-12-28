//! AI 图像超分扩展点宿主侧类型与 `process` 驱动（`enhance.upscaler`）。
//!
//! 原生 ONNX 分块超分实现（`onnx_tiled_rgb`）已迁至 `photo-inference::enhance_upscale`，
//! 宿主 crate 不再依赖 `ort`；本模块只保留 trait、元数据类型、进程超分器与插件加载器。
//! 加载器仅接受 `process` 驱动，遇到 `onnx_tiled_rgb` 会警告并跳过。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::RgbImage;
use photo_plugin::broker::{BROKER_LONG_REQUEST_TIMEOUT, InferenceTask};
use photo_plugin::process::METHOD_UPSCALE;
use photo_plugin::{ExtensionBinding, PluginPermission, PluginRegistry, SharedProcessClient};
use thiserror::Error;

/// 原生 ONNX 分块驱动名（实现已迁至 `photo-inference`；宿主加载器仅接受 `process`）。
pub const SUPPORTED_DRIVER: &str = "onnx_tiled_rgb";

/// 默认推理参数（当 manifest 未显式覆盖时使用）。
pub const DEFAULT_SCALE: u32 = 2;
/// 支持的模型放大倍率。
pub const SUPPORTED_SCALES: &[u32] = &[2, 4];
pub const DEFAULT_TILE_SIZE: u32 = 640;
pub const DEFAULT_OVERLAP: u32 = 64;
pub const DEFAULT_ALIGN_MULTIPLE: u32 = 64;
pub const DEFAULT_STRENGTH: f32 = 1.0;
/// 增强插件省略 `timeout_ms` 时的进程兜底超时（高于 broker 900s 长请求上限 + 30s 余量）。
pub const DEFAULT_ENHANCE_PROCESS_TIMEOUT_MS: u64 =
    BROKER_LONG_REQUEST_TIMEOUT.as_secs() * 1000 + 30_000;

#[derive(Debug, Error)]
pub enum UpscaleError {
    #[error("未启用任何 AI 图像超分插件")]
    NoPluginEnabled,

    #[error("超分任务已取消")]
    Cancelled,

    #[error("不支持的超分驱动: {0}")]
    UnsupportedDriver(String),

    #[error("超分模型加载失败: {0}")]
    ModelLoad(String),

    #[error("超分推理失败: {0}")]
    Inference(String),

    #[error("输入图像无效: {0}")]
    InvalidInput(String),
}

/// 超分模型元数据快照（用于状态栏 / 日志与缓存校对）。
#[derive(Debug, Clone)]
pub struct UpscaleModelInfo {
    pub plugin_id: String,
    pub plugin_name: String,
    pub backend: String,
    pub scale: u32,
    pub tile_size: u32,
    pub overlap: u32,
    pub default_strength: f32,
}

/// 分块推理进度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpscaleProgress {
    pub done_tiles: usize,
    pub total_tiles: usize,
}

/// 通用图像超分器抽象（供 `photo-ui` 持有缓存会话并在后台运行）。
pub trait ImageUpscaler: Send {
    fn info(&self) -> &UpscaleModelInfo;

    /// 对 8-bit sRGB 图像执行 `scale` 倍超分。
    /// - `strength`: `None` 使用插件默认强度；`0..=1` 为模型输出相对双线性上采样的混合比例。
    /// - `cancel`: 原子取消标志；每块推理前/后检查。
    /// - `on_progress`: 每完成一个分块时回调。
    fn upscale_rgb8(
        &mut self,
        img: &RgbImage,
        strength: Option<f32>,
        cancel: Option<&AtomicBool>,
        on_progress: &mut dyn FnMut(UpscaleProgress),
    ) -> Result<RgbImage, UpscaleError>;
}

/// 原生进程超分器（`driver = "process"`）：把超分推理交给共享插件进程执行。
pub struct ProcessUpscaler {
    client: SharedProcessClient,
    info: UpscaleModelInfo,
    declared_scale: Option<u32>,
    #[cfg(test)]
    effective_timeout_ms: u64,
}

impl ProcessUpscaler {
    /// 从扩展绑定构造共享进程客户端；声明了非法 scale 或缺 `[process]` 时报加载失败。
    pub fn from_binding(binding: &ExtensionBinding) -> Result<Self, UpscaleError> {
        Self::from_binding_with_permissions(binding, None)
    }

    /// 从扩展绑定与显式权限列表构造共享进程客户端。
    pub fn from_binding_with_permissions(
        binding: &ExtensionBinding,
        permissions: Option<&[PluginPermission]>,
    ) -> Result<Self, UpscaleError> {
        let plugin_id = &binding.plugin_id;
        let dir = binding.install_dir.as_ref().ok_or_else(|| {
            UpscaleError::ModelLoad(format!("进程超分插件 {plugin_id} 缺少安装目录"))
        })?;
        let mut decl = binding.process.clone().ok_or_else(|| {
            UpscaleError::ModelLoad(format!("进程超分插件 {plugin_id} 缺少 [process] 配置"))
        })?;
        // 省略 timeout_ms 时至少覆盖 broker 900s 长推理上限并保留余量，避免 330s 提前超时。
        let effective_timeout_ms = *decl
            .timeout_ms
            .get_or_insert(DEFAULT_ENHANCE_PROCESS_TIMEOUT_MS);
        let declared_scale = parse_declared_scale(binding.decl.get_i64("scale"))?;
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
        let info = UpscaleModelInfo {
            plugin_id: plugin_id.clone(),
            plugin_name: binding.plugin_name.clone(),
            backend: "process".to_string(),
            scale: declared_scale.unwrap_or(DEFAULT_SCALE),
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
            declared_scale,
            #[cfg(test)]
            effective_timeout_ms,
        })
    }
}

/// 校验进程超分返回的宽高：必须与输入成同一整数倍，倍率受支持且符合声明。
fn validate_process_upscale_dims(
    in_w: u32,
    in_h: u32,
    out_w: u32,
    out_h: u32,
    declared: Option<u32>,
) -> Result<u32, UpscaleError> {
    if in_w == 0 || in_h == 0 || out_w == 0 || out_h == 0 {
        return Err(UpscaleError::InvalidInput("图像宽高不能为 0".into()));
    }
    if out_w % in_w != 0 || out_h % in_h != 0 {
        return Err(UpscaleError::Inference(format!(
            "超分输出尺寸 {out_w}x{out_h} 不是输入 {in_w}x{in_h} 的整数倍"
        )));
    }
    let sx = out_w / in_w;
    let sy = out_h / in_h;
    if sx != sy || !SUPPORTED_SCALES.contains(&sx) {
        return Err(UpscaleError::Inference(format!(
            "超分输出倍率不受支持: x={sx}, y={sy}（仅支持 2 或 4）"
        )));
    }
    if let Some(d) = declared
        && d != sx
    {
        return Err(UpscaleError::Inference(format!(
            "超分插件声明 scale={d} 但输出实际为 {sx} 倍"
        )));
    }
    Ok(sx)
}

fn encode_upscale_rgb_png(img: &RgbImage) -> Result<Vec<u8>, UpscaleError> {
    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    image::DynamicImage::ImageRgb8(img.clone())
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|e| UpscaleError::Inference(format!("编码输入图像失败: {e}")))?;
    Ok(out)
}

impl ImageUpscaler for ProcessUpscaler {
    fn info(&self) -> &UpscaleModelInfo {
        &self.info
    }

    fn upscale_rgb8(
        &mut self,
        img: &RgbImage,
        strength: Option<f32>,
        cancel: Option<&AtomicBool>,
        on_progress: &mut dyn FnMut(UpscaleProgress),
    ) -> Result<RgbImage, UpscaleError> {
        let (w, h) = img.dimensions();
        if w == 0 || h == 0 {
            return Err(UpscaleError::InvalidInput("图像宽高不能为 0".into()));
        }
        if is_cancelled(cancel) {
            return Err(UpscaleError::Cancelled);
        }
        let effective_strength = strength
            .unwrap_or(self.info.default_strength)
            .clamp(0.0, 1.0);
        if effective_strength <= 1e-4 {
            let scale = self.declared_scale.unwrap_or(self.info.scale).max(1);
            return Ok(image::imageops::resize(
                img,
                w.saturating_mul(scale),
                h.saturating_mul(scale),
                image::imageops::FilterType::Triangle,
            ));
        }
        let image_png = encode_upscale_rgb_png(img)?;
        let image_png_b64 = BASE64.encode(&image_png);
        on_progress(UpscaleProgress {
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
            let handle = scope.spawn(move || client.request(METHOD_UPSCALE, params));
            loop {
                match rx.recv_timeout(Duration::from_millis(20)) {
                    Ok(progress) => {
                        let mapped = UpscaleProgress {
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
                        let mapped = UpscaleProgress {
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
                Err(_) => Err("进程超分请求线程异常退出".into()),
            }
        });
        let result = match rpc_result {
            Ok(value) => value,
            Err(message) => {
                if cancel_sent || is_cancelled(cancel) || is_cancel_error(&message) {
                    return Err(UpscaleError::Cancelled);
                }
                return Err(UpscaleError::Inference(message));
            }
        };
        if is_cancelled(cancel) {
            return Err(UpscaleError::Cancelled);
        }
        let out_w = result
            .get("width")
            .and_then(serde_json::Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| UpscaleError::Inference("进程超分器返回缺少有效 width".into()))?;
        let out_h = result
            .get("height")
            .and_then(serde_json::Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| UpscaleError::Inference("进程超分器返回缺少有效 height".into()))?;
        let scale = validate_process_upscale_dims(w, h, out_w, out_h, self.declared_scale)?;
        let out_bytes: Vec<u8> = match result
            .get("image_png_b64")
            .and_then(serde_json::Value::as_str)
        {
            Some(encoded) => BASE64.decode(encoded).map_err(|e| {
                UpscaleError::Inference(format!("进程超分器返回 image_png_b64 解码失败: {e}"))
            })?,
            None => serde_json::from_value(
                result
                    .get("image_png")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
            )
            .map_err(|e| {
                UpscaleError::Inference(format!("进程超分器返回缺少有效 image_png_b64: {e}"))
            })?,
        };
        if out_bytes.is_empty() {
            return Err(UpscaleError::Inference(
                "进程超分器返回空的 image_png".into(),
            ));
        }
        let decoded = image::load_from_memory(&out_bytes)
            .map_err(|e| UpscaleError::Inference(format!("进程超分结果解码失败: {e}")))?
            .to_rgb8();
        if decoded.dimensions() != (out_w, out_h) {
            return Err(UpscaleError::Inference(format!(
                "进程超分结果尺寸与声明不一致: 声明 {}x{}，实际 {}x{}",
                out_w,
                out_h,
                decoded.width(),
                decoded.height()
            )));
        }
        self.info.scale = scale;
        let final_total = last_progress.map(|(_, total)| total.max(1)).unwrap_or(1);
        if last_progress != Some((final_total, final_total)) {
            on_progress(UpscaleProgress {
                done_tiles: final_total,
                total_tiles: final_total,
            });
        }
        Ok(decoded)
    }
}

/// 从 `PluginRegistry` 中按优先级加载当前启用的最优 AI 超分器插件。
///
/// 宿主只装配 `process` 驱动；`onnx_tiled_rgb` 已迁至 `photo-inference`，
/// 若插件仍声明该驱动则警告并跳过。
pub fn load_image_upscaler_from_registry(
    registry: &PluginRegistry,
    plugin_settings: &BTreeMap<String, toml::Table>,
) -> Result<Box<dyn ImageUpscaler>, UpscaleError> {
    let bindings = registry
        .capabilities
        .bindings_for(photo_plugin::ExtensionPointId::EnhanceUpscaler);
    if bindings.is_empty() {
        return Err(UpscaleError::NoPluginEnabled);
    }

    let mut last_err: Option<UpscaleError> = None;
    for binding in bindings {
        let raw_driver = binding.decl.driver.as_deref().map(str::trim).unwrap_or("");
        if raw_driver.is_empty() {
            tracing::warn!("超分插件 {} 未声明 driver，跳过装配", binding.plugin_id);
            continue;
        }
        match raw_driver {
            SUPPORTED_DRIVER => {
                tracing::warn!(
                    "超分插件 {} 的驱动 '{}' 已迁至 photo-inference，宿主仅接受 process 驱动，跳过",
                    binding.plugin_id,
                    SUPPORTED_DRIVER
                );
                last_err = Some(UpscaleError::UnsupportedDriver(raw_driver.to_string()));
            }
            "process" => match ProcessUpscaler::from_binding_with_permissions(
                binding,
                registry.capabilities.permissions_for(&binding.plugin_id),
            ) {
                Ok(upscaler) => {
                    // 仅补入尚无运行时值的超分插件配置，避免覆盖其他插件或运行时 host.settings.set 更新。
                    if let Some(table) = plugin_settings.get(&binding.plugin_id) {
                        let mut seed = BTreeMap::new();
                        seed.insert(binding.plugin_id.clone(), table.clone());
                        photo_plugin::merge_missing_plugin_settings(seed);
                    }
                    return Ok(Box::new(upscaler));
                }
                Err(e) => {
                    tracing::warn!("加载进程超分插件 {} 失败: {e}", binding.plugin_id);
                    last_err = Some(e);
                }
            },
            other => {
                tracing::warn!(
                    "超分插件 {} 的驱动 '{}' 暂不支持原生装配，跳过",
                    binding.plugin_id,
                    other
                );
                last_err = Some(UpscaleError::UnsupportedDriver(other.to_string()));
            }
        }
    }

    Err(last_err.unwrap_or(UpscaleError::NoPluginEnabled))
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|c| c.load(Ordering::Relaxed))
}

fn is_cancel_error(message: &str) -> bool {
    message.to_lowercase().contains("cancel") || message.contains("取消")
}

/// 解析声明的 `scale`：缺省返回 `None`（运行时按模型输出张量推断），非 2/4 倍返回加载错误。
pub fn parse_declared_scale(raw: Option<i64>) -> Result<Option<u32>, UpscaleError> {
    match raw {
        None => Ok(None),
        Some(v) if v == 2 || v == 4 => Ok(Some(v as u32)),
        Some(v) => Err(UpscaleError::ModelLoad(format!(
            "不支持的超分倍率 scale={v}（仅支持 2 或 4）"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_plugin::PluginManager;

    #[test]
    fn test_image_upscaler_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<Box<dyn ImageUpscaler>>();
        assert_send::<ProcessUpscaler>();
    }

    #[test]
    fn test_parse_declared_scale_default_and_supported_values() {
        assert!(matches!(parse_declared_scale(None), Ok(None)));
        assert!(matches!(parse_declared_scale(Some(2)), Ok(Some(2))));
        assert!(matches!(parse_declared_scale(Some(4)), Ok(Some(4))));
        for bad in [0i64, 1, 3, 8, -2] {
            assert!(
                matches!(
                    parse_declared_scale(Some(bad)),
                    Err(UpscaleError::ModelLoad(_))
                ),
                "scale={bad} 应被拒绝"
            );
        }
    }

    #[test]
    fn test_load_image_upscaler_from_empty_registry_returns_no_plugin() {
        let tmp = tempfile::TempDir::new().unwrap();
        let mgr = PluginManager::from_dirs(
            Some(tmp.path().join("empty_plugins")),
            None,
            None,
            Default::default(),
            false,
        );
        let err = match load_image_upscaler_from_registry(&mgr.registry, &mgr.config.settings) {
            Ok(_) => panic!("空注册表应返回 NoPluginEnabled"),
            Err(e) => e,
        };
        assert!(matches!(err, UpscaleError::NoPluginEnabled));
    }

    fn write_upscale_plugin(
        root: &std::path::Path,
        dir_name: &str,
        id: &str,
        driver: &str,
        extra: &str,
    ) {
        let dir = root.join(dir_name);
        std::fs::create_dir_all(&dir).unwrap();
        let toml_text = format!(
            r#"
schema = 1
id = "{id}"
name = "超分测试插件"
version = "1.0.0"
category = "enhance"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "enhance.upscaler"
driver = "{driver}"
{extra}
"#
        );
        std::fs::write(dir.join("plugin.toml"), toml_text).unwrap();
    }

    #[test]
    fn test_load_image_upscaler_rejects_unknown_driver() {
        let tmp = tempfile::TempDir::new().unwrap();
        let plugins = tmp.path().join("plugins");
        write_upscale_plugin(
            &plugins,
            "test.upscale.bogus",
            "test.upscale.bogus",
            "bogus_driver",
            "",
        );
        let mgr = PluginManager::from_dirs(Some(plugins), None, None, Default::default(), false);
        let err = match load_image_upscaler_from_registry(&mgr.registry, &mgr.config.settings) {
            Ok(_) => panic!("未知驱动应报错"),
            Err(e) => e,
        };
        match err {
            // 注册表 scan 已按驱动白名单屏蔽未知驱动，插件不进入启用列表
            UpscaleError::NoPluginEnabled => {}
            UpscaleError::UnsupportedDriver(d) => assert_eq!(d, "bogus_driver"),
            other => panic!("期望 NoPluginEnabled，实际 {other:?}"),
        }
    }

    #[test]
    fn test_load_image_upscaler_skips_onnx_tiled_rgb_driver() {
        let tmp = tempfile::TempDir::new().unwrap();
        let plugins = tmp.path().join("plugins");
        write_upscale_plugin(
            &plugins,
            "test.upscale.native",
            "test.upscale.native",
            "onnx_tiled_rgb",
            "model_file = \"upscale_x2.onnx\"",
        );
        let mgr = PluginManager::from_dirs(Some(plugins), None, None, Default::default(), false);
        let err = match load_image_upscaler_from_registry(&mgr.registry, &mgr.config.settings) {
            Ok(_) => panic!("onnx_tiled_rgb 应由插件进程承载，宿主应跳过"),
            Err(e) => e,
        };
        match err {
            UpscaleError::NoPluginEnabled => {}
            UpscaleError::UnsupportedDriver(d) => assert_eq!(d, "onnx_tiled_rgb"),
            other => panic!("期望 NoPluginEnabled，实际 {other:?}"),
        }
    }

    #[test]
    fn test_validate_process_upscale_dims() {
        assert_eq!(validate_process_upscale_dims(4, 3, 8, 6, None).unwrap(), 2);
        assert_eq!(
            validate_process_upscale_dims(4, 3, 16, 12, Some(4)).unwrap(),
            4
        );
        assert!(matches!(
            validate_process_upscale_dims(4, 3, 9, 6, None),
            Err(UpscaleError::Inference(_))
        ));
        assert!(matches!(
            validate_process_upscale_dims(4, 3, 12, 9, None),
            Err(UpscaleError::Inference(_))
        ));
        assert!(matches!(
            validate_process_upscale_dims(4, 3, 8, 6, Some(4)),
            Err(UpscaleError::Inference(_))
        ));
        assert!(matches!(
            validate_process_upscale_dims(0, 3, 8, 6, None),
            Err(UpscaleError::InvalidInput(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn test_process_upscaler_runs_in_plugin_process() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::TempDir::new().unwrap();
        let plugins = tmp.path().join("plugins");
        let dir = plugins.join("test.process.upscale");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("plugin.toml"),
            r#"
schema = 1
id = "test.process.upscale"
name = "进程超分测试插件"
version = "1.0.0"
category = "enhance"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "plugin.py"
timeout_ms = 3000

[[extensions]]
point = "enhance.upscaler"
driver = "process"
scale = 2
"#,
        )
        .unwrap();
        let script = r#"#!/usr/bin/env python3
import socket, struct, json, os, zlib
def chunk(t, d):
    return struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d) & 0xffffffff)
def make_png(w, h, rgb):
    raw = b''.join(b'\x00' + bytes(rgb) * w for _ in range(h))
    return (b'\x89PNG\r\n\x1a\n'
            + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 2, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(raw))
            + chunk(b'IEND', b''))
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
    if req.get('method') == 'upscale':
        p = req.get('params', {})
        assert p['width'] == 4 and p['height'] == 3
        assert abs(p['strength'] - 1.0) < 1e-5
        w, h = p['width'] * 2, p['height'] * 2
        import base64
        result = {'image_png_b64': base64.b64encode(make_png(w, h, (200, 100, 50))).decode(), 'width': w, 'height': h}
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
        let mut upscaler =
            load_image_upscaler_from_registry(&mgr.registry, &mgr.config.settings).unwrap();
        let info = upscaler.info();
        assert_eq!(info.backend, "process");
        assert_eq!(info.plugin_id, "test.process.upscale");
        assert_eq!(info.scale, 2);

        let img = RgbImage::from_pixel(4, 3, image::Rgb([1, 2, 3]));
        let mut ticks = Vec::new();
        let out = upscaler
            .upscale_rgb8(&img, None, None, &mut |p| {
                ticks.push((p.done_tiles, p.total_tiles))
            })
            .unwrap();
        assert_eq!(out.dimensions(), (8, 6));
        assert_eq!(out.get_pixel(0, 0).0, [200, 100, 50]);
        assert_eq!(ticks, vec![(0, 1), (1, 1)]);
    }

    #[test]
    fn test_process_upscaler_timeout_fallback_and_preserves_runtime_settings() {
        let tmp = tempfile::TempDir::new().unwrap();
        let plugins = tmp.path().join("plugins");
        let dir = plugins.join("test.upscale.timeout");
        std::fs::create_dir_all(&dir).unwrap();
        // manifest 省略 timeout_ms，必须自动回落到 >= BROKER_LONG_REQUEST_TIMEOUT (930s)。
        std::fs::write(
            dir.join("plugin.toml"),
            r#"
schema = 1
id = "test.upscale.timeout"
name = "省略超时测试超分插件"
version = "1.0.0"
category = "enhance"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "plugin.py"

[[extensions]]
point = "enhance.upscaler"
driver = "process"
scale = 2
"#,
        )
        .unwrap();

        let mgr = PluginManager::from_dirs(Some(plugins), None, None, Default::default(), false);
        let binding = mgr
            .registry
            .capabilities
            .bindings_for(photo_plugin::ExtensionPointId::EnhanceUpscaler)[0];
        let upscaler = ProcessUpscaler::from_binding(binding).unwrap();
        assert_eq!(
            upscaler.effective_timeout_ms,
            DEFAULT_ENHANCE_PROCESS_TIMEOUT_MS
        );
        assert!(
            upscaler.effective_timeout_ms >= BROKER_LONG_REQUEST_TIMEOUT.as_millis() as u64,
            "超分超时必须不低于 broker 长请求超时"
        );

        // 模拟运行时通过 host.settings.set 写入的其他插件与本插件设置，加载超分器时均不得被清空或覆盖。
        photo_plugin::update_recognition_host_context(|ctx| {
            ctx.plugin_settings
                .entry("test.runtime.other.upscale".to_string())
                .or_default()
                .insert("mode".into(), toml::Value::String("live".into()));
            ctx.plugin_settings
                .entry("test.upscale.timeout".to_string())
                .or_default()
                .insert("strength".into(), toml::Value::Float(0.65));
        });
        let mut stale_settings = BTreeMap::new();
        let mut tbl = toml::Table::new();
        tbl.insert("strength".into(), toml::Value::Float(0.99));
        tbl.insert("tile_size".into(), toml::Value::Integer(640));
        stale_settings.insert("test.upscale.timeout".to_string(), tbl);

        let _loaded = load_image_upscaler_from_registry(&mgr.registry, &stale_settings).unwrap();
        let ctx = photo_plugin::recognition_host_context();
        assert_eq!(
            ctx.plugin_settings
                .get("test.runtime.other.upscale")
                .and_then(|t| t.get("mode"))
                .and_then(toml::Value::as_str),
            Some("live"),
            "其他插件的运行时设置不得被超分加载器清空"
        );
        assert_eq!(
            ctx.plugin_settings
                .get("test.upscale.timeout")
                .and_then(|t| t.get("strength"))
                .and_then(toml::Value::as_float),
            Some(0.65),
            "本插件已有的运行时设置不得被旧快照覆盖"
        );
        assert_eq!(
            ctx.plugin_settings
                .get("test.upscale.timeout")
                .and_then(|t| t.get("tile_size"))
                .and_then(toml::Value::as_integer),
            Some(640),
            "尚无运行时值的键应被正常补入"
        );
    }
}
