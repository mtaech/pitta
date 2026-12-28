//! 原生进程识别/增强插件实现：本地 Socket 上的双向 JSON-RPC 2.0。
//!
//! 插件进程启动后连接 `PITTA_SOCKET` 指向的宿主服务端，循环读取宿主请求并回应；
//! 识别与增强推理委托给宿主能力服务 `host.inference.vision.*`（独立推理进程持有 ORT），
//! 插件本身不再链接 `ort` / `photo-inference` / `photo-plugins` / `photo-recognize`。
//! 支持 `--mode detect|bioclip|birdtrace|denoise|upscale|tagger`，未显式给出时按 `plugin.toml` 的
//! 扩展点推断（增强点优先，其次检测点，缺省为 `bioclip`）。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use photo_plugin::transport::{HostCaller, RpcConnection, RpcError};
use photo_plugin::{ExtensionPointId, PluginManifest};
use serde_json::{Value, json};

mod tagger;

/// Socket 进程插件协议版本（与宿主 `PROCESS_PROTOCOL_VERSION` 一致）。
pub const PROTOCOL_VERSION: u32 = 2;

const PLUGIN_NAME: &str = "photo-plugin-vision";
const TAGGER_SETTINGS_TTL: Duration = Duration::from_secs(5);

/// 按运行模式严格隔离暴露的 RPC 方法集合；未知模式仅允许 `initialize`。
pub fn methods_for_mode(mode: &str) -> &'static [&'static str] {
    match mode {
        "detect" => &["initialize", "detect"],
        "bioclip" => &["initialize", "classify", "embed", "embed_image"],
        "birdtrace" => &["initialize", "classify", "embed", "embed_image"],
        "denoise" => &["initialize", "denoise"],
        "upscale" => &["initialize", "upscale"],
        "tagger" => &["initialize", "tag"],
        _ => &["initialize"],
    }
}

fn is_known_method(method: &str) -> bool {
    matches!(
        method,
        "initialize"
            | "detect"
            | "classify"
            | "embed"
            | "embed_image"
            | "denoise"
            | "upscale"
            | "tag"
    )
}

const HOST_DETECT_METHOD: &str = "host.inference.vision.detect";
const HOST_CLASSIFY_METHOD: &str = "host.inference.vision.classify";
const HOST_EMBED_METHOD: &str = "host.inference.vision.embed";
const HOST_DENOISE_METHOD: &str = "host.inference.vision.denoise";
const HOST_UPSCALE_METHOD: &str = "host.inference.vision.upscale";

fn plugin_dir() -> PathBuf {
    std::env::var_os("PITTA_PLUGIN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

/// 未显式指定 `--mode` 时按 `plugin.toml` 的扩展点推断运行模式。
pub fn detect_mode(dir: &Path) -> String {
    if let Ok(manifest) = PluginManifest::from_toml_file(&dir.join("plugin.toml")) {
        if manifest
            .extensions
            .iter()
            .any(|e| e.point == ExtensionPointId::EnhanceDenoiser)
        {
            return "denoise".to_string();
        }
        if manifest
            .extensions
            .iter()
            .any(|e| e.point == ExtensionPointId::EnhanceUpscaler)
        {
            return "upscale".to_string();
        }
        if manifest
            .extensions
            .iter()
            .any(|e| e.point == ExtensionPointId::RecognizeDetector)
        {
            return "detect".to_string();
        }
        if manifest
            .extensions
            .iter()
            .any(|e| e.point == ExtensionPointId::RecognizeSpecialist)
        {
            return "birdtrace".to_string();
        }
        if manifest
            .extensions
            .iter()
            .any(|e| e.point == ExtensionPointId::RecognizeImageTagger)
        {
            return "tagger".to_string();
        }
    }
    "bioclip".to_string()
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.iter().enumerate().find_map(|(i, arg)| {
        if arg == flag {
            args.get(i + 1).cloned()
        } else {
            arg.strip_prefix(&format!("{flag}=")).map(str::to_string)
        }
    })
}

/// 发往宿主的能力服务调用；抽成 trait 便于单测注入假宿主。
trait HostRpc {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String>;
}

impl HostRpc for HostCaller {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        match HostCaller::request(self, method, params) {
            Ok(value) => Ok(value),
            // 宿主/推理服务的业务错误直接透传，避免重复包装前缀。
            Err(RpcError::Remote(message)) => Err(message),
            Err(err) => Err(format!("宿主推理服务请求失败: {err}")),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct TaggerSettings {
    bif_threshold: f32,
    show_grid_badge: bool,
    emit_perched_tag: bool,
}

#[derive(Default)]
struct TaggerSettingsCache {
    entry: Option<(Instant, TaggerSettings)>,
}

/// 校验声明宽高与 PNG 头记录的实际尺寸一致。
fn check_declared_dims(params: &Value, width: u32, height: u32) -> Result<(), String> {
    if let Some(declared) = params.get("width").and_then(Value::as_u64)
        && declared != u64::from(width)
    {
        return Err(format!("width 与图像不一致: 声明 {declared}，实际 {width}"));
    }
    if let Some(declared) = params.get("height").and_then(Value::as_u64)
        && declared != u64::from(height)
    {
        return Err(format!(
            "height 与图像不一致: 声明 {declared}，实际 {height}"
        ));
    }
    Ok(())
}

/// 校验标准 base64 文本（不解码整段载荷）；返回失败原因。
fn base64_invalid_reason(encoded: &str) -> Option<&'static str> {
    if encoded.is_empty() {
        return Some("为空");
    }
    let bytes = encoded.as_bytes();
    if bytes.len() % 4 != 0 {
        return Some("不是合法 base64: 长度非法");
    }
    let mut padding = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'=' {
            padding += 1;
            if padding > 2 || i < bytes.len() - 2 {
                return Some("不是合法 base64: padding 位置非法");
            }
        } else if padding > 0 {
            return Some("不是合法 base64: padding 后仍有数据");
        } else if !(b.is_ascii_alphanumeric() || b == b'+' || b == b'/') {
            return Some("不是合法 base64: 含非法字符");
        }
    }
    None
}

/// 仅解码 base64 前缀以读取 PNG IHDR 头（最多 24 字节），避免整图解码与重编码。
fn decode_b64_prefix(encoded: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    if let Some(reason) = base64_invalid_reason(encoded) {
        return Err(format!("image_png_b64 {reason}"));
    }
    let take = encoded.len().min(((max_bytes + 2) / 3) * 4);
    BASE64
        .decode(&encoded.as_bytes()[..take])
        .map_err(|e| format!("image_png_b64 解码失败: {e}"))
}

/// 从 PNG 文件头（24 字节）读取宽高；非 PNG 或头部不完整时返回 None。
fn png_dims_from_header(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    if bytes.len() < 24 || bytes[..8] != PNG_SIGNATURE || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height))
}

/// 读取请求图像：`image_png_b64` 直接透传原 base64，仅按 IHDR 头校验尺寸；
/// 兼容旧 `image_png` 字节数组并转成 base64。
fn read_image_input(params: &Value) -> Result<(String, u32, u32), String> {
    if let Some(encoded) = params.get("image_png_b64").and_then(Value::as_str) {
        let header = decode_b64_prefix(encoded, 24)?;
        let (width, height) = match png_dims_from_header(&header) {
            Some(dims) => dims,
            None => {
                let bytes = BASE64
                    .decode(encoded)
                    .map_err(|e| format!("image_png_b64 解码失败: {e}"))?;
                let image =
                    image::load_from_memory(&bytes).map_err(|e| format!("解码图片失败: {e}"))?;
                (image.width(), image.height())
            }
        };
        check_declared_dims(params, width, height)?;
        return Ok((encoded.to_string(), width, height));
    }
    let value = params
        .get("image_png")
        .cloned()
        .ok_or_else(|| "缺少 image_png_b64 或 image_png".to_string())?;
    let bytes: Vec<u8> =
        serde_json::from_value(value).map_err(|e| format!("image_png 格式错误: {e}"))?;
    let (width, height) = match png_dims_from_header(&bytes) {
        Some(dims) => dims,
        None => {
            let image =
                image::load_from_memory(&bytes).map_err(|e| format!("解码图片失败: {e}"))?;
            (image.width(), image.height())
        }
    };
    check_declared_dims(params, width, height)?;
    Ok((BASE64.encode(bytes), width, height))
}

/// 解析归一化 bbox 并夹紧到 0–1（非有限值归零，与 `photo-domain::BBox::new` 语义一致）。
fn parse_bbox(params: &Value) -> Result<[f32; 4], String> {
    let value = params
        .get("bbox")
        .cloned()
        .ok_or_else(|| "缺少 bbox".to_string())?;
    let raw: [f32; 4] = serde_json::from_value(value).map_err(|e| format!("bbox 格式错误: {e}"))?;
    Ok(raw.map(|v| {
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }))
}

struct VisionRequest {
    image_png_b64: String,
    width: u32,
    height: u32,
    bbox: [f32; 4],
}

fn decode_vision_request(params: &Value) -> Result<VisionRequest, String> {
    let (image_png_b64, width, height) = read_image_input(params)?;
    let bbox = parse_bbox(params)?;
    Ok(VisionRequest {
        image_png_b64,
        width,
        height,
        bbox,
    })
}

#[derive(Debug)]
struct EnhanceRequest {
    image_png_b64: String,
    width: u32,
    height: u32,
    strength: Option<f32>,
    task_id: Option<Value>,
}

fn decode_enhance_request(params: &Value) -> Result<EnhanceRequest, String> {
    let (image_png_b64, width, height) = read_image_input(params)?;
    let strength = match params.get("strength") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_f64()
                .ok_or_else(|| "strength 必须为数值".to_string())? as f32,
        ),
    };
    let task_id = params.get("task_id").filter(|v| !v.is_null()).cloned();
    Ok(EnhanceRequest {
        image_png_b64,
        width,
        height,
        strength,
        task_id,
    })
}

/// 校验并原样返回宿主返回的 `image_png_b64` 字符串（不重新编码）。
fn response_png_b64<'a>(result: &'a Value, field: &str) -> Result<&'a str, String> {
    let encoded = result
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("宿主推理结果缺少 {field}"))?;
    if let Some(reason) = base64_invalid_reason(encoded) {
        return Err(format!("宿主推理结果 {field} {reason}"));
    }
    Ok(encoded)
}

/// 取超分输出尺寸：优先用宿主返回的声明值，缺失时从输出 PNG 头读取，必要时回退整图解码。
fn output_dims(result: &Value, png_b64: &str) -> Result<(u32, u32), String> {
    let width = result
        .get("width")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let height = result
        .get("height")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    match (width, height) {
        (Some(width), Some(height)) => Ok((width, height)),
        _ => {
            let header = decode_b64_prefix(png_b64, 24)?;
            if let Some(dims) = png_dims_from_header(&header) {
                return Ok(dims);
            }
            let bytes = BASE64
                .decode(png_b64)
                .map_err(|e| format!("超分结果 image_png_b64 解码失败: {e}"))?;
            let image =
                image::load_from_memory(&bytes).map_err(|e| format!("解码超分结果失败: {e}"))?;
            Ok((image.width(), image.height()))
        }
    }
}

#[cfg(test)]
fn handle_request<H: HostRpc>(
    host: &mut H,
    mode: &str,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    let cache = Mutex::new(TaggerSettingsCache::default());
    handle_request_with_cache(host, mode, method, params, &cache)
}

fn handle_request_with_cache<H: HostRpc>(
    host: &mut H,
    mode: &str,
    method: &str,
    params: &Value,
    tagger_cache: &Mutex<TaggerSettingsCache>,
) -> Result<Value, String> {
    if method == "initialize" {
        return Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "method": mode,
            "name": PLUGIN_NAME,
            "methods": methods_for_mode(mode),
        }));
    }
    if !is_known_method(method) {
        return Err(format!("未知方法: {method}"));
    }
    if !methods_for_mode(mode).contains(&method) {
        return Err(format!("模式 {mode} 不支持方法: {method}"));
    }
    match (mode, method) {
        ("detect", "detect") => {
            // 检测请求的 letterbox 张量与几何参数原样转发给宿主推理服务。
            host.call(HOST_DETECT_METHOD, params.clone())
        }
        ("bioclip" | "birdtrace", "classify") => {
            let request = decode_vision_request(params)?;
            let region = params.get("region").and_then(Value::as_str).unwrap_or("");
            let host_params = json!({
                "mode": mode,
                "image_png_b64": request.image_png_b64,
                "bbox": request.bbox,
                "width": request.width,
                "height": request.height,
                "region": region,
            });
            // 宿主推理服务返回的结果字段与旧插件协议一致，直接透传。
            host.call(HOST_CLASSIFY_METHOD, host_params)
        }
        ("bioclip" | "birdtrace", "embed" | "embed_image") => {
            let request = decode_vision_request(params)?;
            let region = params.get("region").and_then(Value::as_str).unwrap_or("");
            let host_params = json!({
                "mode": mode,
                "image_png_b64": request.image_png_b64,
                "bbox": request.bbox,
                "width": request.width,
                "height": request.height,
                "region": region,
            });
            host.call(HOST_EMBED_METHOD, host_params)
        }
        ("denoise", "denoise") => {
            let request = decode_enhance_request(params)?;
            let mut host_params = json!({
                "mode": "denoise",
                "image_png_b64": request.image_png_b64,
                "width": request.width,
                "height": request.height,
                "strength": request.strength,
            });
            if let Some(task_id) = request.task_id {
                host_params["task_id"] = task_id;
            }
            let result = host.call(HOST_DENOISE_METHOD, host_params)?;
            let image_png_b64 = response_png_b64(&result, "image_png_b64")?;
            Ok(json!({ "image_png_b64": image_png_b64 }))
        }
        ("upscale", "upscale") => {
            let request = decode_enhance_request(params)?;
            let mut host_params = json!({
                "mode": "upscale",
                "image_png_b64": request.image_png_b64,
                "width": request.width,
                "height": request.height,
                "strength": request.strength,
            });
            if let Some(task_id) = request.task_id {
                host_params["task_id"] = task_id;
            }
            let result = host.call(HOST_UPSCALE_METHOD, host_params)?;
            let image_png_b64 = response_png_b64(&result, "image_png_b64")?;
            let (width, height) = output_dims(&result, image_png_b64)?;
            Ok(json!({"image_png_b64": image_png_b64, "width": width, "height": height}))
        }
        ("tagger", "tag") => handle_tag_request(host, params, tagger_cache),
        _ => Err(format!("模式 {mode} 不支持方法: {method}")),
    }
}

fn host_setting<H: HostRpc>(host: &mut H, key: &str) -> Value {
    host.call("host.settings.get", json!({ "key": key }))
        .ok()
        .and_then(|value| value.get("value").cloned())
        .unwrap_or(Value::Null)
}

fn setting_f32(value: &Value, default: f32) -> f32 {
    value.as_f64().map(|v| v as f32).unwrap_or(default)
}

fn setting_bool(value: &Value, default: bool) -> bool {
    value.as_bool().unwrap_or(default)
}

fn load_tagger_settings<H: HostRpc>(
    host: &mut H,
    params: &Value,
    cache: &Mutex<TaggerSettingsCache>,
) -> TaggerSettings {
    let settings_obj = params
        .get("settings")
        .or_else(|| params.pointer("/ctx/settings"))
        .and_then(Value::as_object);
    let param_threshold = settings_obj
        .and_then(|s| s.get("bif_threshold"))
        .and_then(Value::as_f64)
        .map(|v| (v as f32).clamp(0.10, 0.99));
    let param_badge = settings_obj
        .and_then(|s| s.get("show_grid_badge"))
        .and_then(Value::as_bool);
    let param_perched = settings_obj
        .and_then(|s| s.get("emit_perched_tag"))
        .and_then(Value::as_bool);

    if let (Some(bif_threshold), Some(show_grid_badge), Some(emit_perched_tag)) =
        (param_threshold, param_badge, param_perched)
    {
        return TaggerSettings {
            bif_threshold,
            show_grid_badge,
            emit_perched_tag,
        };
    }

    let cached = {
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entry
            .filter(|(fetched_at, _)| fetched_at.elapsed() < TAGGER_SETTINGS_TTL)
            .map(|(_, settings)| settings)
    };
    if let Some(base) = cached {
        return TaggerSettings {
            bif_threshold: param_threshold.unwrap_or(base.bif_threshold),
            show_grid_badge: param_badge.unwrap_or(base.show_grid_badge),
            emit_perched_tag: param_perched.unwrap_or(base.emit_perched_tag),
        };
    }

    let fetched = TaggerSettings {
        bif_threshold: param_threshold.unwrap_or_else(|| {
            setting_f32(
                &host_setting(host, "bif_threshold"),
                tagger::DEFAULT_BIF_THRESHOLD,
            )
            .clamp(0.10, 0.99)
        }),
        show_grid_badge: param_badge
            .unwrap_or_else(|| setting_bool(&host_setting(host, "show_grid_badge"), true)),
        emit_perched_tag: param_perched
            .unwrap_or_else(|| setting_bool(&host_setting(host, "emit_perched_tag"), false)),
    };
    if let Ok(mut guard) = cache.lock() {
        guard.entry = Some((Instant::now(), fetched));
    }
    fetched
}

/// 飞版标签器（`recognize.image_tagger` + `driver = "process"`）。
fn handle_tag_request<H: HostRpc>(
    host: &mut H,
    params: &Value,
    tagger_cache: &Mutex<TaggerSettingsCache>,
) -> Result<Value, String> {
    let is_bird = params
        .get("is_bird")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let detected_bird = params
        .get("detected_domains")
        .and_then(Value::as_array)
        .is_some_and(|domains| {
            domains
                .iter()
                .filter_map(Value::as_str)
                .any(|domain| domain.eq_ignore_ascii_case("Aves"))
        });
    if !is_bird && !detected_bird {
        return Ok(json!({ "tags": [] }));
    }
    let image_b64 = params
        .get("image_png_b64")
        .and_then(Value::as_str)
        .unwrap_or("");
    if image_b64.is_empty() {
        return Ok(json!({ "tags": [] }));
    }
    let bytes = BASE64
        .decode(image_b64)
        .map_err(|e| format!("tag 图像 base64 解码失败: {e}"))?;
    let image = image::load_from_memory(&bytes).map_err(|e| format!("tag 图像解码失败: {e}"))?;
    let bbox = tagger::parse_bbox(params.get("subject_bbox"));
    let margin = params
        .get("bif_margin")
        .and_then(Value::as_f64)
        .map(|v| v as f32);
    let settings = load_tagger_settings(host, params, tagger_cache);
    let (is_bif, score) =
        tagger::score_bird_in_flight_image(&image, bbox, margin, settings.bif_threshold);
    Ok(tagger::build_tags(
        is_bif,
        score,
        settings.show_grid_badge,
        settings.emit_perched_tag,
    ))
}

/// 启动全双工 Socket JSON-RPC 服务循环（常驻进程插件入口）。
pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    let explicit_mode = arg_value(&args, "--mode");
    let dir = plugin_dir();
    let mode = resolve_mode(explicit_mode, &dir);
    let tagger_cache = Arc::new(Mutex::new(TaggerSettingsCache::default()));
    if let Err(err) = RpcConnection::serve_from_env(move |mut caller, method, params| {
        handle_request_with_cache(&mut caller, &mode, &method, &params, &tagger_cache)
    }) {
        eprintln!("photo-plugin-vision 服务循环异常退出: {err}");
        std::process::exit(1);
    }
}

/// 解析运行模式：`--mode` 优先，否则按 manifest 推断。
fn resolve_mode(explicit_mode: Option<String>, dir: &Path) -> String {
    explicit_mode.unwrap_or_else(|| detect_mode(dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use image::RgbImage;
    use photo_plugin::transport::{SocketListener, read_frame, write_frame};

    fn write_manifest(dir: &Path, extensions: &str) {
        std::fs::write(
            dir.join("plugin.toml"),
            format!(
                r#"
schema = 1
id = "test.vision.plugin"
name = "视觉测试插件"
version = "1.0.0"
category = "enhance"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
{extensions}
"#
            ),
        )
        .unwrap();
    }

    fn png_bytes(img: &RgbImage) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut out);
        image::DynamicImage::ImageRgb8(img.clone())
            .write_to(&mut cursor, image::ImageFormat::Png)
            .unwrap();
        out
    }

    /// 记录调用并返回预设结果的假宿主。
    struct FakeHost {
        calls: Vec<(String, Value)>,
        result: Result<Value, String>,
    }

    impl FakeHost {
        fn ok(result: Value) -> Self {
            Self {
                calls: Vec::new(),
                result: Ok(result),
            }
        }

        fn err(message: &str) -> Self {
            Self {
                calls: Vec::new(),
                result: Err(message.to_string()),
            }
        }
    }

    impl HostRpc for FakeHost {
        fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
            self.calls.push((method.to_string(), params));
            self.result.clone()
        }
    }

    #[test]
    fn test_initialize_and_unknown_method() {
        let mut host = FakeHost::ok(Value::Null);
        let init = handle_request(&mut host, "bioclip", "initialize", &json!({})).unwrap();
        assert_eq!(init.get("protocolVersion").and_then(Value::as_u64), Some(2));
        assert_eq!(init.get("method").and_then(Value::as_str), Some("bioclip"));
        assert_eq!(
            init.get("name").and_then(Value::as_str),
            Some("photo-plugin-vision")
        );
        assert_eq!(
            init.get("methods"),
            Some(&json!(["initialize", "classify", "embed", "embed_image"]))
        );
        let init = handle_request(&mut host, "denoise", "initialize", &json!({})).unwrap();
        assert_eq!(init.get("method").and_then(Value::as_str), Some("denoise"));
        assert_eq!(init.get("methods"), Some(&json!(["initialize", "denoise"])));
        let init = handle_request(&mut host, "tagger", "initialize", &json!({})).unwrap();
        assert_eq!(init.get("methods"), Some(&json!(["initialize", "tag"])));
        let init = handle_request(&mut host, "detect", "initialize", &json!({})).unwrap();
        assert_eq!(init.get("methods"), Some(&json!(["initialize", "detect"])));
        let init = handle_request(&mut host, "unknown-mode", "initialize", &json!({})).unwrap();
        assert_eq!(init.get("methods"), Some(&json!(["initialize"])));
        let err = handle_request(&mut host, "bioclip", "unknown", &json!({})).unwrap_err();
        assert!(err.contains("未知方法"), "实际错误: {err}");
        assert!(host.calls.is_empty(), "unknown 方法不应调用宿主服务");
    }

    #[test]
    fn test_mode_isolation_rejects_cross_mode_and_unknown_modes() {
        let mut host = FakeHost::ok(Value::Null);
        let img = RgbImage::from_pixel(4, 3, image::Rgb([10, 20, 30]));
        let params = json!({
            "image_png": png_bytes(&img),
            "bbox": [0.0, 0.0, 1.0, 1.0],
            "width": 4,
            "height": 3,
        });
        // tagger 模式不得调用 classify / denoise / detect
        for forbidden in [
            "classify",
            "embed",
            "embed_image",
            "denoise",
            "upscale",
            "detect",
        ] {
            let err = handle_request(&mut host, "tagger", forbidden, &params).unwrap_err();
            assert!(
                err.contains("不支持方法"),
                "tagger should reject {forbidden}: {err}"
            );
        }
        // detect 模式不得调用 classify / tag / denoise
        for forbidden in ["classify", "embed", "denoise", "upscale", "tag"] {
            let err = handle_request(&mut host, "detect", forbidden, &params).unwrap_err();
            assert!(
                err.contains("不支持方法"),
                "detect should reject {forbidden}: {err}"
            );
        }
        // denoise 模式不得调用 classify / upscale / tag
        for forbidden in ["classify", "upscale", "detect", "tag"] {
            let err = handle_request(&mut host, "denoise", forbidden, &params).unwrap_err();
            assert!(
                err.contains("不支持方法"),
                "denoise should reject {forbidden}: {err}"
            );
        }
        // 未知模式绝不能静默映射到 bioclip
        for method in ["classify", "embed", "detect", "denoise", "upscale", "tag"] {
            let err = handle_request(&mut host, "bogus", method, &params).unwrap_err();
            assert!(
                err.contains("不支持方法"),
                "bogus mode must reject {method}: {err}"
            );
        }
        assert!(host.calls.is_empty(), "被模式隔离拒绝的调用不应触达宿主");
    }

    #[test]
    fn test_tagger_settings_cache_and_ctx_override_avoid_repeated_rpcs() {
        let mut rgb = RgbImage::from_pixel(320, 240, image::Rgb([130, 182, 238]));
        for y in 95..145u32 {
            for x in 50..270u32 {
                rgb.put_pixel(x, y, image::Rgb([55, 50, 48]));
            }
        }
        let bytes = png_bytes(&rgb);
        let mut host = FakeHost::ok(Value::Null);
        let cache = Mutex::new(TaggerSettingsCache::default());
        let params = json!({
            "image_png_b64": BASE64.encode(&bytes),
            "width": 320,
            "height": 240,
            "subject_bbox": {"x1": 0.15, "y1": 0.39, "x2": 0.85, "y2": 0.61},
            "is_bird": true,
            "detected_domains": ["Aves"],
            "bif_margin": 0.15,
        });
        // 首次拉取 3 个配置并写入短 TTL 缓存
        handle_request_with_cache(&mut host, "tagger", "tag", &params, &cache).unwrap();
        assert_eq!(host.calls.len(), 3);
        // 紧接着第二次打标命中缓存，0 次额外 RPC
        handle_request_with_cache(&mut host, "tagger", "tag", &params, &cache).unwrap();
        assert_eq!(host.calls.len(), 3);

        // params 自带 ctx.settings 时直接读取，0 次 RPC
        let mut host2 = FakeHost::ok(Value::Null);
        let fresh_cache = Mutex::new(TaggerSettingsCache::default());
        let mut params_with_ctx = params;
        params_with_ctx["ctx"] = json!({
            "settings": {
                "bif_threshold": 0.50,
                "show_grid_badge": false,
                "emit_perched_tag": true
            }
        });
        let res =
            handle_request_with_cache(&mut host2, "tagger", "tag", &params_with_ctx, &fresh_cache)
                .unwrap();
        assert!(host2.calls.is_empty());
        assert_eq!(res["tags"][0]["show_badge"], json!(false));
    }

    #[test]
    fn test_detect_mode_reads_enhance_extensions() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_manifest(
            tmp.path(),
            "point = \"enhance.denoiser\"\ndriver = \"process\"\nmodel_file = \"denoise.onnx\"",
        );
        assert_eq!(detect_mode(tmp.path()), "denoise");
        write_manifest(
            tmp.path(),
            "point = \"enhance.upscaler\"\ndriver = \"process\"\nmodel_file = \"upscale.onnx\"",
        );
        assert_eq!(detect_mode(tmp.path()), "upscale");
        write_manifest(
            tmp.path(),
            "point = \"recognize.detector\"\ndriver = \"process\"\nmodel_file = \"det.onnx\"",
        );
        assert_eq!(detect_mode(tmp.path()), "detect");
        write_manifest(
            tmp.path(),
            "point = \"recognize.taxon_index\"\ndriver = \"process\"",
        );
        assert_eq!(detect_mode(tmp.path()), "bioclip");
        write_manifest(
            tmp.path(),
            "point = \"recognize.specialist\"\ndriver = \"process\"",
        );
        assert_eq!(detect_mode(tmp.path()), "birdtrace");
        write_manifest(
            tmp.path(),
            "point = \"recognize.image_tagger\"\ndriver = \"process\"",
        );
        assert_eq!(detect_mode(tmp.path()), "tagger");
        let empty = tempfile::TempDir::new().unwrap();
        assert_eq!(detect_mode(empty.path()), "bioclip");
    }

    #[test]
    fn test_bird_pose_tagger_manifest_passes_host_validation() {
        let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../external-plugins/pitta.bundled.bird-pose-tagger/plugin.toml");
        let manifest = PluginManifest::from_toml_file(&manifest_path).unwrap();
        assert_eq!(manifest.id, "pitta.bundled.bird-pose-tagger");
        photo_plugin::validate_manifest_extensions(&manifest).unwrap();
        assert_eq!(
            manifest.permissions,
            vec![photo_plugin::PluginPermission::PhotoRead],
            "bird-pose-tagger 权限应收敛为仅 photo.read"
        );
        for ext in &manifest.extensions {
            if matches!(
                ext.point,
                ExtensionPointId::UiSmartFilter | ExtensionPointId::UiCanvasOverlay
            ) {
                assert_ne!(ext.driver.as_deref(), Some("process"));
            }
        }

        // 验证 birdtrace 与 bioclip25 清单字段与扩展校验
        let bt_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../external-plugins/pitta.classifier.birdtrace/plugin.toml");
        let bt = PluginManifest::from_toml_file(&bt_path).unwrap();
        photo_plugin::validate_manifest_extensions(&bt).unwrap();
        assert!(bt.targets.iter().any(|t| t == "desktop"));
        assert!(bt.targets.iter().any(|t| t == "android"));
        assert_eq!(
            bt.extensions[0].get_str("region_filter"),
            Some("bird_regions_and_countries")
        );
        assert!(bt.extensions[0].params.contains_key("preprocess"));

        let bc_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../external-plugins/pitta.classifier.bioclip25/plugin.toml");
        let bc = PluginManifest::from_toml_file(&bc_path).unwrap();
        photo_plugin::validate_manifest_extensions(&bc).unwrap();
        assert!(
            bc.dependencies
                .recommends
                .iter()
                .any(|d| d == "pitta.detector.general@^1.0")
        );
        let taxon_ext = bc
            .extensions
            .iter()
            .find(|e| e.point == ExtensionPointId::RecognizeTaxonIndex)
            .unwrap();
        assert_eq!(taxon_ext.get_str("version_file"), Some("VERSION"));
    }

    #[test]
    fn test_tag_request_returns_in_flight_tag_with_defaults() {
        let mut rgb = RgbImage::from_pixel(320, 240, image::Rgb([130, 182, 238]));
        for y in 95..145u32 {
            for x in 50..270u32 {
                rgb.put_pixel(x, y, image::Rgb([55, 50, 48]));
            }
        }
        let bytes = png_bytes(&rgb);
        let mut host = FakeHost::ok(Value::Null);
        let params = json!({
            "image_png_b64": BASE64.encode(&bytes),
            "width": 320,
            "height": 240,
            "subject_bbox": {"x1": 0.15, "y1": 0.39, "x2": 0.85, "y2": 0.61},
            "is_bird": true,
            "detected_domains": ["Aves"],
            "bif_margin": 0.15,
        });
        let result = handle_request(&mut host, "tagger", "tag", &params).unwrap();
        let tags = result.get("tags").and_then(Value::as_array).unwrap();
        assert_eq!(tags.len(), 1);
        assert_eq!(
            tags[0].get("tag_key").and_then(Value::as_str),
            Some("pose:in_flight")
        );
        assert_eq!(
            tags[0].get("show_badge").and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(host.calls.len(), 3);
        assert!(host.calls.iter().all(|(m, _)| m == "host.settings.get"));
    }

    #[test]
    fn test_mode_flag_overrides_manifest_inference() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_manifest(
            tmp.path(),
            "point = \"enhance.denoiser\"\ndriver = \"process\"\nmodel_file = \"denoise.onnx\"",
        );
        assert_eq!(resolve_mode(None, tmp.path()), "denoise");
        assert_eq!(
            resolve_mode(Some("birdtrace".to_string()), tmp.path()),
            "birdtrace"
        );
        let args: Vec<String> = ["photo-plugin-vision", "--mode", "birdtrace"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(arg_value(&args, "--mode").as_deref(), Some("birdtrace"));
        let args: Vec<String> = ["photo-plugin-vision", "--mode=upscale"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(arg_value(&args, "--mode").as_deref(), Some("upscale"));
        let args: Vec<String> = ["photo-plugin-vision"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(arg_value(&args, "--mode"), None);
    }

    #[test]
    fn test_classify_forwards_base64_and_result() {
        let img = RgbImage::from_pixel(4, 3, image::Rgb([10, 20, 30]));
        let bytes = png_bytes(&img);
        let host_result = json!({
            "taxon": {"latin": "Passer montanus"},
            "classIndex": 7,
            "confidence": 0.91,
            "candidates": [],
            "failure": "none",
        });
        let mut host = FakeHost::ok(host_result.clone());
        let params = json!({
            "image_png": bytes,
            "bbox": [-0.5, 0.2, 1.5, 0.9],
            "width": 4,
            "height": 3,
        });
        let result = handle_request(&mut host, "bioclip", "classify", &params).unwrap();
        assert_eq!(result, host_result);
        assert_eq!(host.calls.len(), 1);
        let (method, forwarded) = &host.calls[0];
        assert_eq!(method, HOST_CLASSIFY_METHOD);
        assert_eq!(forwarded["mode"], "bioclip");
        assert_eq!(forwarded["image_png_b64"], BASE64.encode(png_bytes(&img)));
        let bbox = forwarded["bbox"].as_array().unwrap();
        let expected_bbox = [0.0f32, 0.2, 1.0, 0.9];
        assert_eq!(bbox.len(), 4);
        for (got, expected) in bbox.iter().zip(expected_bbox) {
            assert!((got.as_f64().unwrap() - f64::from(expected)).abs() < 1e-6);
        }
        assert_eq!(forwarded["width"], 4);
        assert_eq!(forwarded["height"], 3);
        assert!(forwarded.get("plugin_id").is_none(), "plugin_id 由宿主注入");

        // birdtrace 模式下 classify 透传 birdtrace。
        let mut host = FakeHost::ok(json!({"failure": "none"}));
        handle_request(&mut host, "birdtrace", "classify", &params).unwrap();
        assert_eq!(host.calls[0].1["mode"], "birdtrace");
    }

    #[test]
    fn test_embed_uses_target_mode_and_passes_vector() {
        let img = RgbImage::from_pixel(4, 3, image::Rgb([1, 2, 3]));
        let params = json!({
            "image_png": png_bytes(&img),
            "bbox": [0.0, 0.0, 1.0, 1.0],
            "width": 4,
            "height": 3,
        });
        let mut host = FakeHost::ok(json!({"vector": [0.25, 0.5]}));
        let result = handle_request(&mut host, "bioclip", "embed", &params).unwrap();
        assert_eq!(result, json!({"vector": [0.25, 0.5]}));
        assert_eq!(host.calls[0].0, HOST_EMBED_METHOD);
        assert_eq!(host.calls[0].1["mode"], "bioclip");

        let mut host = FakeHost::ok(json!({"vector": null}));
        let result = handle_request(&mut host, "birdtrace", "embed_image", &params).unwrap();
        assert_eq!(result, json!({"vector": null}));
        assert_eq!(host.calls[0].0, HOST_EMBED_METHOD);
        assert_eq!(host.calls[0].1["mode"], "birdtrace");
    }

    #[test]
    fn test_decode_enhance_request_validates_dims_and_strength() {
        let img = RgbImage::from_pixel(4, 3, image::Rgb([10, 20, 30]));
        let params = json!({
            "image_png": png_bytes(&img),
            "width": 4,
            "height": 3,
            "strength": 0.6,
        });
        let req = decode_enhance_request(&params).unwrap();
        assert_eq!((req.width, req.height), (4, 3));
        assert_eq!(req.strength, Some(0.6));
        assert_eq!(req.image_png_b64, BASE64.encode(png_bytes(&img)));

        let mut bad_width = params.clone();
        bad_width["width"] = json!(5);
        assert!(
            decode_enhance_request(&bad_width)
                .unwrap_err()
                .contains("width")
        );

        let mut bad_height = params.clone();
        bad_height["height"] = json!(2);
        assert!(
            decode_enhance_request(&bad_height)
                .unwrap_err()
                .contains("height")
        );

        let mut bad_strength = params.clone();
        bad_strength["strength"] = json!("high");
        assert!(
            decode_enhance_request(&bad_strength)
                .unwrap_err()
                .contains("strength")
        );

        let mut no_strength = params.clone();
        no_strength.as_object_mut().unwrap().remove("strength");
        assert_eq!(decode_enhance_request(&no_strength).unwrap().strength, None);
    }

    #[test]
    fn test_denoise_requires_image_png() {
        let mut host = FakeHost::ok(Value::Null);
        let err = handle_request(&mut host, "denoise", "denoise", &json!({})).unwrap_err();
        assert!(err.contains("缺少 image_png"), "实际错误: {err}");
        assert!(host.calls.is_empty());
    }

    #[test]
    fn test_denoise_calls_host_and_decodes_png() {
        let img = RgbImage::from_pixel(4, 3, image::Rgb([10, 20, 30]));
        let out = RgbImage::from_pixel(4, 3, image::Rgb([40, 50, 60]));
        let out_bytes = png_bytes(&out);
        let mut host = FakeHost::ok(json!({"image_png_b64": BASE64.encode(&out_bytes)}));
        let params = json!({
            "image_png": png_bytes(&img),
            "width": 4,
            "height": 3,
            "strength": 0.6,
        });
        let result = handle_request(&mut host, "denoise", "denoise", &params).unwrap();
        let returned = BASE64
            .decode(result["image_png_b64"].as_str().unwrap())
            .unwrap();
        assert_eq!(returned, out_bytes);
        assert_eq!(host.calls.len(), 1);
        let (method, forwarded) = &host.calls[0];
        assert_eq!(method, HOST_DENOISE_METHOD);
        assert_eq!(forwarded["mode"], "denoise");
        assert_eq!(forwarded["width"], 4);
        assert_eq!(forwarded["height"], 3);
        let strength = forwarded["strength"].as_f64().unwrap();
        assert!((strength - 0.6).abs() < 1e-6, "实际 strength: {strength}");
        assert_eq!(forwarded["image_png_b64"], BASE64.encode(png_bytes(&img)));
    }

    #[test]
    fn test_image_png_b64_is_passed_through_without_reencode() {
        let img = RgbImage::from_pixel(4, 3, image::Rgb([10, 20, 30]));
        let out = RgbImage::from_pixel(4, 3, image::Rgb([40, 50, 60]));
        let out_bytes = png_bytes(&out);
        let in_b64 = BASE64.encode(png_bytes(&img));
        let out_b64 = BASE64.encode(&out_bytes);
        let mut host = FakeHost::ok(json!({"image_png_b64": out_b64.clone()}));
        let params = json!({
            "image_png_b64": in_b64.clone(),
            "width": 4,
            "height": 3,
            "strength": 0.5,
            "task_id": "task-42",
        });
        let result = handle_request(&mut host, "denoise", "denoise", &params).unwrap();
        assert_eq!(result["image_png_b64"].as_str(), Some(out_b64.as_str()));
        let (method, forwarded) = &host.calls[0];
        assert_eq!(method, HOST_DENOISE_METHOD);
        assert_eq!(forwarded["image_png_b64"].as_str(), Some(in_b64.as_str()));
        assert_eq!(forwarded["task_id"], "task-42");
        assert_eq!(forwarded["width"], 4);
        assert_eq!(forwarded["height"], 3);

        // upscale 同样透传 task_id，并在未声明输出尺寸时读取 PNG IHDR 头。
        let up_out = RgbImage::from_pixel(8, 6, image::Rgb([70, 80, 90]));
        let up_b64 = BASE64.encode(png_bytes(&up_out));
        let mut host = FakeHost::ok(json!({"image_png_b64": up_b64.clone()}));
        let mut up_params = params.clone();
        up_params["task_id"] = json!("task-99");
        let result = handle_request(&mut host, "upscale", "upscale", &up_params).unwrap();
        assert_eq!(result["image_png_b64"].as_str(), Some(up_b64.as_str()));
        assert_eq!(result["width"], 8);
        assert_eq!(result["height"], 6);
        assert_eq!(host.calls[0].1["task_id"], "task-99");
        assert_eq!(
            host.calls[0].1["image_png_b64"].as_str(),
            Some(in_b64.as_str())
        );

        // image_png_b64 声明的宽高与 PNG IHDR 头不一致时被拒绝。
        let mut bad = params.clone();
        bad["width"] = json!(5);
        let err = decode_enhance_request(&bad).unwrap_err();
        assert!(err.contains("width"), "实际错误: {err}");
        // 非法 base64 直接报错。
        let mut invalid = params.clone();
        invalid["image_png_b64"] = json!("%%%");
        let err = decode_enhance_request(&invalid).unwrap_err();
        assert!(err.contains("base64"), "实际错误: {err}");
    }

    #[test]
    fn test_upscale_returns_decoded_png_and_output_dims() {
        let img = RgbImage::from_pixel(4, 3, image::Rgb([10, 20, 30]));
        let out = RgbImage::from_pixel(8, 6, image::Rgb([70, 80, 90]));
        let out_bytes = png_bytes(&out);
        let mut host = FakeHost::ok(json!({
            "image_png_b64": BASE64.encode(&out_bytes),
            "width": 8,
            "height": 6,
        }));
        let params = json!({
            "image_png": png_bytes(&img),
            "width": 4,
            "height": 3,
        });
        let result = handle_request(&mut host, "upscale", "upscale", &params).unwrap();
        let returned = BASE64
            .decode(result["image_png_b64"].as_str().unwrap())
            .unwrap();
        assert_eq!(returned, out_bytes);
        assert_eq!(result["width"], 8);
        assert_eq!(result["height"], 6);
        let (method, forwarded) = &host.calls[0];
        assert_eq!(method, HOST_UPSCALE_METHOD);
        assert_eq!(forwarded["mode"], "upscale");
        assert_eq!(forwarded["width"], 4);
        assert_eq!(forwarded["height"], 3);
        assert!(forwarded["strength"].is_null());
    }

    #[test]
    fn test_host_failure_is_reported() {
        let img = RgbImage::from_pixel(4, 3, image::Rgb([10, 20, 30]));
        let params = json!({
            "image_png": png_bytes(&img),
            "bbox": [0.0, 0.0, 1.0, 1.0],
            "width": 4,
            "height": 3,
        });
        let mut host = FakeHost::err("推理服务启动失败");
        let err = handle_request(&mut host, "bioclip", "classify", &params).unwrap_err();
        assert_eq!(err, "推理服务启动失败");

        // 宿主结果缺少 image_png_b64 或 base64 非法时返回明确错误。
        let mut host = FakeHost::ok(json!({}));
        let err = handle_request(&mut host, "denoise", "denoise", &params).unwrap_err();
        assert!(err.contains("image_png_b64"), "实际错误: {err}");
        let mut host = FakeHost::ok(json!({"image_png_b64": "%%%"}));
        let err = handle_request(&mut host, "denoise", "denoise", &params).unwrap_err();
        assert!(err.contains("base64"), "实际错误: {err}");
    }

    #[test]
    fn test_detect_forwards_params_and_result() {
        let params = json!({
            "input": "letterbox",
            "input_size": 640,
            "data": [0.0f32, 0.5, 1.0],
            "score_floor": 0.25,
            "pad_x": 0.0,
            "pad_y": 114.0,
            "scaled_w": 640.0,
            "scaled_h": 360.0,
        });
        let host_result = json!({
            "candidates": [
                {"bbox": [10.0, 20.0, 100.0, 200.0], "score": 0.9, "class": "bird"}
            ]
        });
        let mut host = FakeHost::ok(host_result.clone());
        let result = handle_request(&mut host, "detect", "detect", &params).unwrap();
        assert_eq!(result, host_result);
        assert_eq!(host.calls.len(), 1);
        let (method, forwarded) = &host.calls[0];
        assert_eq!(method, HOST_DETECT_METHOD);
        assert_eq!(forwarded, &params);
    }

    fn serve_for_test(endpoint: &str, mode: &'static str) {
        let cache = Arc::new(Mutex::new(TaggerSettingsCache::default()));
        RpcConnection::connect_and_serve(endpoint, None, move |mut caller, method, params| {
            handle_request_with_cache(&mut caller, mode, &method, &params, &cache)
        })
        .unwrap();
    }

    #[test]
    fn test_serve_skips_response_for_notifications() {
        let listener = SocketListener::bind_endpoint("tcp://127.0.0.1:0").unwrap();
        let endpoint = listener.endpoint();
        let handle = std::thread::spawn(move || {
            serve_for_test(&endpoint, "detect");
        });
        let mut stream = loop {
            match listener.accept().unwrap() {
                Some(stream) => break stream,
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        };

        // 无 id 的通知只处理不回包：插件仍会转发 detect 请求，但不发送响应。
        let params = json!({
            "input": "letterbox",
            "input_size": 640,
            "data": [0.0f32],
            "score_floor": 0.25,
            "pad_x": 0.0,
            "pad_y": 0.0,
            "scaled_w": 640.0,
            "scaled_h": 640.0,
        });
        write_frame(
            &mut stream,
            &json!({"jsonrpc": "2.0", "method": "detect", "params": params.clone()}),
        )
        .unwrap();
        let forwarded = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(forwarded["method"], HOST_DETECT_METHOD);
        assert_eq!(forwarded["params"], params);
        write_frame(
            &mut stream,
            &json!({
                "jsonrpc": "2.0",
                "id": forwarded["id"].clone(),
                "result": {"candidates": []}
            }),
        )
        .unwrap();

        // 下一条带 id 的请求才能读到响应；通知没有产生 id=null 的回包。
        write_frame(
            &mut stream,
            &json!({"jsonrpc": "2.0", "id": 7, "method": "initialize", "params": {}}),
        )
        .unwrap();
        let reply = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(reply["id"], 7);
        assert_eq!(reply["result"]["method"], "detect");
        assert_eq!(reply["result"]["protocolVersion"], 2);

        drop(stream);
        handle.join().unwrap();
    }

    #[test]
    fn test_serve_handles_requests_until_host_closes() {
        let listener = SocketListener::bind_endpoint("tcp://127.0.0.1:0").unwrap();
        let endpoint = listener.endpoint();
        let handle = std::thread::spawn(move || {
            serve_for_test(&endpoint, "bioclip");
        });
        let mut stream = loop {
            match listener.accept().unwrap() {
                Some(stream) => break stream,
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        write_frame(
            &mut stream,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        )
        .unwrap();
        let init = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(init["id"], 1);
        assert_eq!(init["result"]["protocolVersion"], 2);
        assert_eq!(init["result"]["method"], "bioclip");

        write_frame(
            &mut stream,
            &json!({"jsonrpc": "2.0", "id": 2, "method": "unknown", "params": {}}),
        )
        .unwrap();
        let reply = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(reply["id"], 2);
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(message.contains("未知方法"), "实际错误: {message}");

        // 宿主关闭连接后服务循环应正常退出。
        drop(stream);
        handle.join().unwrap();
    }

    #[test]
    fn test_serve_forwards_host_service_requests() {
        let listener = SocketListener::bind_endpoint("tcp://127.0.0.1:0").unwrap();
        let endpoint = listener.endpoint();
        let handle = std::thread::spawn(move || {
            serve_for_test(&endpoint, "bioclip");
        });
        let mut stream = loop {
            match listener.accept().unwrap() {
                Some(stream) => break stream,
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        let img = RgbImage::from_pixel(4, 3, image::Rgb([10, 20, 30]));
        let params = json!({
            "image_png": png_bytes(&img),
            "bbox": [0.0, 0.0, 1.0, 1.0],
            "width": 4,
            "height": 3,
        });

        // 插件把 classify 转发为 host.inference.vision.classify，并把结果原样回给宿主。
        write_frame(
            &mut stream,
            &json!({"jsonrpc": "2.0", "id": 10, "method": "classify", "params": params.clone()}),
        )
        .unwrap();
        let forwarded = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(forwarded["method"], HOST_CLASSIFY_METHOD);
        assert_eq!(forwarded["params"]["mode"], "bioclip");
        assert_eq!(
            forwarded["params"]["image_png_b64"],
            BASE64.encode(png_bytes(&img))
        );
        let forwarded_id = forwarded["id"].clone();
        let host_result = json!({"taxon": {"latin": "Passer montanus"}, "failure": "none"});
        write_frame(
            &mut stream,
            &json!({"jsonrpc": "2.0", "id": forwarded_id, "result": host_result}),
        )
        .unwrap();
        let reply = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(reply["id"], 10);
        assert_eq!(reply["result"], host_result);

        // 宿主推理返回错误时，插件把错误作为 JSON-RPC error 回给宿主。
        write_frame(
            &mut stream,
            &json!({"jsonrpc": "2.0", "id": 11, "method": "classify", "params": params}),
        )
        .unwrap();
        let forwarded = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(forwarded["method"], HOST_CLASSIFY_METHOD);
        let forwarded_id = forwarded["id"].clone();
        write_frame(
            &mut stream,
            &json!({
                "jsonrpc": "2.0",
                "id": forwarded_id,
                "error": {"code": -32000, "message": "推理服务忙"}
            }),
        )
        .unwrap();
        let reply = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(reply["id"], 11);
        assert_eq!(reply["error"]["message"], "推理服务忙");

        drop(stream);
        handle.join().unwrap();
    }
}

// ── 进程内宿主直调适配器（append-only，不影响独立进程入口）──

struct InProcessHost<'a>(&'a mut dyn FnMut(&str, Value) -> Result<Value, String>);

impl HostRpc for InProcessHost<'_> {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        (self.0)(method, params)
    }
}

/// 进程内会话状态（包装运行模式与标签设置缓存）。
pub struct InProcessSession {
    mode: String,
    cache: Mutex<TaggerSettingsCache>,
}

impl InProcessSession {
    pub fn new(mode: impl Into<String>) -> Self {
        Self {
            mode: mode.into(),
            cache: Mutex::new(TaggerSettingsCache::default()),
        }
    }
}

/// 进程内直调入口：与独立进程 JSON-RPC 服务共用完全一致的 `handle_request_with_cache`。
pub fn handle_in_process_request(
    session: &InProcessSession,
    host_call: &mut dyn FnMut(&str, Value) -> Result<Value, String>,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    let mut host = InProcessHost(host_call);
    handle_request_with_cache(&mut host, &session.mode, method, params, &session.cache)
}
