//! 原生 ONNX 分块 RGB 超分器实现（`enhance.upscaler` 的 `onnx_tiled_rgb` 驱动）。
//!
//! 从 `photo-plugins` 迁入：宿主只保留 trait、类型与 `process` 驱动，原生 ONNX 推理
//! 统一由本 crate 提供，供进程插件（如 `photo-plugin-vision`）复用。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use image::RgbImage;
use ort::session::Session;
use ort::value::Tensor;
use photo_plugin::{ExtensionDecl, InstalledPlugin};
use photo_plugins::enhance::upscale::{
    DEFAULT_ALIGN_MULTIPLE, DEFAULT_OVERLAP, DEFAULT_SCALE, DEFAULT_STRENGTH, DEFAULT_TILE_SIZE,
    ImageUpscaler, SUPPORTED_SCALES, UpscaleError, UpscaleModelInfo, UpscaleProgress,
    parse_declared_scale,
};

use crate::enhance_denoise::{
    blend_with_base, build_feather_1d, fill_nchw_tile_reflect, plan_tile_axis,
};

/// 声明式 ONNX RGB 分块超分器（`driver = "onnx_tiled_rgb"`）。
pub struct OnnxTiledRgbUpscaler {
    session: Session,
    info: UpscaleModelInfo,
    input_name: String,
    output_name: String,
    /// manifest 显式声明的倍率；缺省时按首块模型输出尺寸推断。
    declared_scale: Option<u32>,
    tile_size: usize,
    overlap: usize,
    align_multiple: usize,
}

impl OnnxTiledRgbUpscaler {
    /// 从已安装插件条目、扩展声明与用户插件配置构建会话。
    pub fn from_extension(
        plugin: &InstalledPlugin,
        decl: &ExtensionDecl,
        plugin_settings: &BTreeMap<String, toml::Table>,
    ) -> Result<Self, UpscaleError> {
        let plugin_id = &plugin.manifest.id;
        let model_rel = required_model_file(plugin_id, decl)?;
        let model_path = resolve_plugin_asset(plugin, model_rel)?;
        let declared_scale = parse_declared_scale(decl.get_i64("scale"))?;
        Self::from_model_path(
            plugin_id,
            &plugin.manifest.name,
            model_path,
            decl,
            declared_scale,
            Some(plugin_settings),
        )
    }

    /// 直接从插件安装目录和扩展声明装配（供进程插件 `photo-plugin-vision` 复用）。
    pub fn from_install_dir(
        plugin_id: &str,
        plugin_name: &str,
        install_dir: &Path,
        decl: &ExtensionDecl,
        plugin_settings: Option<&BTreeMap<String, toml::Table>>,
    ) -> Result<Self, UpscaleError> {
        let model_rel = required_model_file(plugin_id, decl)?;
        let model_path = resolve_install_dir_asset(plugin_id, install_dir, model_rel)?;
        let declared_scale = parse_declared_scale(decl.get_i64("scale"))?;
        Self::from_model_path(
            plugin_id,
            plugin_name,
            model_path,
            decl,
            declared_scale,
            plugin_settings,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn from_model_path(
        plugin_id: &str,
        plugin_name: &str,
        model_path: PathBuf,
        decl: &ExtensionDecl,
        declared_scale: Option<u32>,
        plugin_settings: Option<&BTreeMap<String, toml::Table>>,
    ) -> Result<Self, UpscaleError> {
        let align_multiple = decl
            .get_i64("align_multiple")
            .unwrap_or(DEFAULT_ALIGN_MULTIPLE as i64)
            .clamp(1, 64) as usize;

        let default_tile = decl
            .get_i64("tile_size")
            .unwrap_or(DEFAULT_TILE_SIZE as i64);
        let configured_tile = plugin_settings
            .and_then(|settings| read_setting_i64(settings, plugin_id, "tile_size"))
            .unwrap_or(default_tile)
            .clamp(128, 1024) as usize;
        let tile_size = align_down(configured_tile, align_multiple).max(align_multiple);

        let raw_overlap = decl.get_i64("overlap").unwrap_or(DEFAULT_OVERLAP as i64);
        let overlap = (raw_overlap.max(0) as usize).min(tile_size / 2);

        let default_strength = decl
            .get_f64("default_strength")
            .map(|v| v as f32)
            .unwrap_or(DEFAULT_STRENGTH)
            .clamp(0.0, 1.0);

        let input_name = decl.get_str("input_name").unwrap_or("image").to_string();
        let output_name = decl
            .get_str("output_name")
            .unwrap_or("upscaled")
            .to_string();

        let (session, backend) =
            crate::load_model(&model_path).map_err(|e| UpscaleError::ModelLoad(e.to_string()))?;

        let info = UpscaleModelInfo {
            plugin_id: plugin_id.to_string(),
            plugin_name: plugin_name.to_string(),
            backend: backend.to_string(),
            scale: declared_scale.unwrap_or(DEFAULT_SCALE),
            tile_size: tile_size as u32,
            overlap: overlap as u32,
            default_strength,
        };

        tracing::info!(
            "加载 AI 超分插件成功: {} ({}, backend={}, scale={}, tile={}, overlap={})",
            info.plugin_id,
            model_path.display(),
            info.backend,
            info.scale,
            info.tile_size,
            info.overlap
        );

        Ok(Self {
            session,
            info,
            input_name,
            output_name,
            declared_scale,
            tile_size,
            overlap,
            align_multiple,
        })
    }
}

impl ImageUpscaler for OnnxTiledRgbUpscaler {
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
        let (w_u32, h_u32) = img.dimensions();
        if w_u32 == 0 || h_u32 == 0 {
            return Err(UpscaleError::InvalidInput("图像宽高不能为 0".into()));
        }
        if is_cancelled(cancel) {
            return Err(UpscaleError::Cancelled);
        }

        let effective_strength = strength
            .unwrap_or(self.info.default_strength)
            .clamp(0.0, 1.0);
        if effective_strength <= 1e-4 {
            // 强度为 0：跳过推理，仅返回原图的双线性放大结果。
            let scale = self.declared_scale.unwrap_or(DEFAULT_SCALE);
            let out_w = w_u32.saturating_mul(scale);
            let out_h = h_u32.saturating_mul(scale);
            return Ok(image::imageops::resize(
                img,
                out_w,
                out_h,
                image::imageops::FilterType::Triangle,
            ));
        }

        let w = w_u32 as usize;
        let h = h_u32 as usize;

        let (tile_w, xs, margin_x) =
            plan_tile_axis(w, self.tile_size, self.overlap, self.align_multiple);
        let (tile_h, ys, margin_y) =
            plan_tile_axis(h, self.tile_size, self.overlap, self.align_multiple);

        let total_tiles = xs.len() * ys.len();
        let plane = tile_w * tile_h;

        let src_raw = img.as_raw();
        let mut nchw_buf = vec![0.0f32; 3 * plane];
        let mut resolved_scale: Option<u32> = self.declared_scale;
        let mut out_dims = (0usize, 0usize);
        let mut acc: Vec<f32> = Vec::new();
        let mut weights: Vec<f32> = Vec::new();

        on_progress(UpscaleProgress {
            done_tiles: 0,
            total_tiles,
        });

        let mut done = 0usize;
        for (yi, &y0) in ys.iter().enumerate() {
            for (xi, &x0) in xs.iter().enumerate() {
                if is_cancelled(cancel) {
                    return Err(UpscaleError::Cancelled);
                }

                fill_nchw_tile_reflect(src_raw, w, h, x0, y0, tile_w, tile_h, &mut nchw_buf);

                let input = Tensor::from_array((
                    [1usize, 3, tile_h, tile_w],
                    nchw_buf.clone().into_boxed_slice(),
                ))
                .map_err(|e| UpscaleError::Inference(format!("构造输入张量失败: {e}")))?;

                // `ort::inputs!` 绑定第 0 号输入或按声明名输入（兼容单输入 ONNX 模型）。
                let _ = &self.input_name;
                let outputs = self
                    .session
                    .run(ort::inputs![input])
                    .map_err(|e| UpscaleError::Inference(format!("ONNX 推理执行失败: {e}")))?;
                if outputs.len() == 0 {
                    return Err(UpscaleError::Inference("超分模型未返回输出张量".into()));
                }

                let out_val = outputs.get(&self.output_name).unwrap_or(&outputs[0]);
                let (shape, out_flat) = out_val
                    .try_extract_tensor::<f32>()
                    .map_err(|e| UpscaleError::Inference(format!("提取输出张量失败: {e}")))?;
                let shape_i64: Vec<i64> = shape.iter().map(|&d| d as i64).collect();
                let (out_tile_w, out_tile_h, scale) = resolve_output_tile(
                    tile_w,
                    tile_h,
                    &shape_i64,
                    out_flat.len(),
                    resolved_scale,
                )?;
                if let Some(prev) = resolved_scale {
                    if prev != scale {
                        return Err(UpscaleError::Inference(format!(
                            "同一超分模型输出倍率不一致: {prev} 与 {scale}"
                        )));
                    }
                } else {
                    resolved_scale = Some(scale);
                }

                if acc.is_empty() {
                    out_dims = (
                        w.saturating_mul(scale as usize),
                        h.saturating_mul(scale as usize),
                    );
                    acc = vec![0.0f32; out_dims.0 * out_dims.1 * 3];
                    weights = vec![0.0f32; out_dims.0 * out_dims.1];
                }

                let scale_usize = scale as usize;
                let wx = build_feather_1d(
                    out_tile_w,
                    margin_x * scale_usize,
                    xi == 0,
                    xi + 1 == xs.len(),
                );
                let wy = build_feather_1d(
                    out_tile_h,
                    margin_y * scale_usize,
                    yi == 0,
                    yi + 1 == ys.len(),
                );

                accumulate_upscaled_tile_weighted(
                    out_flat,
                    out_tile_w,
                    out_tile_h,
                    out_dims.0,
                    out_dims.1,
                    x0 * scale_usize,
                    y0 * scale_usize,
                    &wx,
                    &wy,
                    &mut acc,
                    &mut weights,
                );

                done += 1;
                on_progress(UpscaleProgress {
                    done_tiles: done,
                    total_tiles,
                });
            }
        }

        if is_cancelled(cancel) {
            return Err(UpscaleError::Cancelled);
        }

        let (out_w, out_h) = out_dims;
        if out_w == 0 || out_h == 0 {
            return Err(UpscaleError::Inference("超分输出尺寸为 0".into()));
        }

        let mut raw = vec![0u8; out_w * out_h * 3];
        for i in 0..(out_w * out_h) {
            let wt = weights[i].max(1e-6);
            let base_idx = i * 3;
            for c in 0..3 {
                let v = (acc[base_idx + c] / wt).clamp(0.0, 1.0);
                raw[base_idx + c] = (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
        }

        let upscaled = RgbImage::from_raw(out_w as u32, out_h as u32, raw)
            .ok_or_else(|| UpscaleError::Inference("重建 RGB 输出图像失败".into()))?;
        if (effective_strength - 1.0).abs() < 1e-4 {
            return Ok(upscaled);
        }

        let base = image::imageops::resize(
            img,
            out_w as u32,
            out_h as u32,
            image::imageops::FilterType::Triangle,
        );
        Ok(blend_with_base(&base, &upscaled, effective_strength))
    }
}

fn required_model_file<'a>(
    plugin_id: &str,
    decl: &'a ExtensionDecl,
) -> Result<&'a str, UpscaleError> {
    decl.get_str("model_file")
        .map(str::trim)
        .filter(|rel| !rel.is_empty())
        .ok_or_else(|| {
            UpscaleError::ModelLoad(format!("超分插件 {plugin_id} 缺少 model_file 声明"))
        })
}

fn validate_asset_rel(rel: &str) -> Result<(), UpscaleError> {
    if rel.is_empty() || Path::new(rel).is_absolute() || rel.split(['/', '\\']).any(|s| s == "..") {
        return Err(UpscaleError::ModelLoad(format!(
            "非法的插件资产相对路径: {rel}"
        )));
    }
    Ok(())
}

fn resolve_plugin_asset(plugin: &InstalledPlugin, rel: &str) -> Result<PathBuf, UpscaleError> {
    validate_asset_rel(rel)?;
    plugin.resolve_asset(rel).ok_or_else(|| {
        UpscaleError::ModelLoad(format!(
            "超分模型文件不存在: {rel}（插件 {}）",
            plugin.manifest.id
        ))
    })
}

fn resolve_install_dir_asset(
    plugin_id: &str,
    install_dir: &Path,
    rel: &str,
) -> Result<PathBuf, UpscaleError> {
    validate_asset_rel(rel)?;
    let path = install_dir.join(rel);
    if path.is_file() {
        Ok(path)
    } else {
        Err(UpscaleError::ModelLoad(format!(
            "超分模型文件不存在: {rel}（插件 {plugin_id}）"
        )))
    }
}

fn read_setting_i64(
    settings: &BTreeMap<String, toml::Table>,
    plugin_id: &str,
    key: &str,
) -> Option<i64> {
    let val = settings.get(plugin_id)?.get(key)?;
    match val {
        toml::Value::Integer(i) => Some(*i),
        toml::Value::Float(f) => Some(*f as i64),
        toml::Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn align_down(v: usize, align: usize) -> usize {
    if align <= 1 {
        return v;
    }
    (v / align) * align
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|c| c.load(Ordering::Relaxed))
}

/// 依据输出张量形状与元素数解析单块输出尺寸与放大倍率。
///
/// 输出必须相对输入块在两个轴上是同一整数倍，且倍率在支持列表内；声明了 `scale` 时
/// 必须与实测一致。
fn resolve_output_tile(
    tile_w: usize,
    tile_h: usize,
    shape: &[i64],
    flat_len: usize,
    declared_scale: Option<u32>,
) -> Result<(usize, usize, u32), UpscaleError> {
    let (out_h, out_w) = if shape.len() >= 2 {
        let w = shape[shape.len() - 1];
        let h = shape[shape.len() - 2];
        if w <= 0 || h <= 0 {
            return Err(UpscaleError::Inference(format!(
                "超分模型输出张量形状非法: {shape:?}"
            )));
        }
        (h as usize, w as usize)
    } else {
        // 形状元信息缺失时按声明倍率（缺省 2）与元素数反推。
        let s = declared_scale.unwrap_or(DEFAULT_SCALE) as usize;
        (tile_h * s, tile_w * s)
    };

    if tile_w == 0 || tile_h == 0 || out_w % tile_w != 0 || out_h % tile_h != 0 {
        return Err(UpscaleError::Inference(format!(
            "超分模型输出块尺寸 {out_w}x{out_h} 不是输入块 {tile_w}x{tile_h} 的整数倍"
        )));
    }
    let sx = out_w / tile_w;
    let sy = out_h / tile_h;
    if sx != sy || !SUPPORTED_SCALES.contains(&(sx as u32)) {
        return Err(UpscaleError::Inference(format!(
            "超分模型输出倍率不受支持: x={sx}, y={sy}（仅支持 2 或 4）"
        )));
    }
    let scale = sx as u32;
    if let Some(d) = declared_scale {
        if d != scale {
            return Err(UpscaleError::Inference(format!(
                "超分模型声明 scale={d} 但输出实际为 {scale} 倍"
            )));
        }
    }
    let plane = out_w.saturating_mul(out_h);
    if plane == 0 || flat_len < 3 * plane {
        return Err(UpscaleError::Inference(format!(
            "输出张量元素数不足: 期望 {}, 实际 {}",
            3 * plane,
            flat_len
        )));
    }
    Ok((out_w, out_h, scale))
}

#[allow(clippy::too_many_arguments)]
fn accumulate_upscaled_tile_weighted(
    out_flat: &[f32],
    out_tile_w: usize,
    out_tile_h: usize,
    out_w: usize,
    out_h: usize,
    x0_out: usize,
    y0_out: usize,
    wx: &[f32],
    wy: &[f32],
    acc: &mut [f32],
    weights: &mut [f32],
) {
    let plane = out_tile_w * out_tile_h;
    let valid_h = out_tile_h.min(out_h.saturating_sub(y0_out));
    let valid_w = out_tile_w.min(out_w.saturating_sub(x0_out));
    for ty in 0..valid_h {
        let wy_v = wy[ty];
        let tile_row = ty * out_tile_w;
        let dst_row = (y0_out + ty) * out_w + x0_out;
        for tx in 0..valid_w {
            let wt = wy_v * wx[tx];
            let t_idx = tile_row + tx;
            let d_idx = dst_row + tx;
            let acc_off = d_idx * 3;
            acc[acc_off] += out_flat[t_idx] * wt;
            acc[acc_off + 1] += out_flat[plane + t_idx] * wt;
            acc[acc_off + 2] += out_flat[2 * plane + t_idx] * wt;
            weights[d_idx] += wt;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_plugin::PluginManifest;

    #[test]
    fn test_image_upscaler_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<Box<dyn ImageUpscaler>>();
        assert_send::<OnnxTiledRgbUpscaler>();
    }

    #[test]
    fn test_resolve_output_tile_infers_scale_and_validates() {
        // 未声明 scale：按输出尺寸推断 2 倍 / 4 倍
        let flat_2x = 3 * 128 * 128;
        assert_eq!(
            resolve_output_tile(64, 64, &[1, 3, 128, 128], flat_2x, None).unwrap(),
            (128, 128, 2)
        );
        let flat_4x = 3 * 256 * 256;
        assert_eq!(
            resolve_output_tile(64, 64, &[1, 3, 256, 256], flat_4x, None).unwrap(),
            (256, 256, 4)
        );
        // 声明 4 倍与实测一致
        assert_eq!(
            resolve_output_tile(64, 64, &[1, 3, 256, 256], flat_4x, Some(4)).unwrap(),
            (256, 256, 4)
        );
        // 声明与实测不一致
        assert!(matches!(
            resolve_output_tile(64, 64, &[1, 3, 256, 256], flat_4x, Some(2)),
            Err(UpscaleError::Inference(_))
        ));
        // 非整数倍
        assert!(matches!(
            resolve_output_tile(64, 64, &[1, 3, 100, 100], 3 * 100 * 100, None),
            Err(UpscaleError::Inference(_))
        ));
        // 两轴倍率不一致
        assert!(matches!(
            resolve_output_tile(64, 64, &[1, 3, 128, 256], 3 * 128 * 256, None),
            Err(UpscaleError::Inference(_))
        ));
        // 不支持的倍率（3 倍）
        assert!(matches!(
            resolve_output_tile(64, 64, &[1, 3, 192, 192], 3 * 192 * 192, None),
            Err(UpscaleError::Inference(_))
        ));
        // 输出元素数不足
        assert!(matches!(
            resolve_output_tile(64, 64, &[1, 3, 128, 128], 3 * 128 * 128 - 1, None),
            Err(UpscaleError::Inference(_))
        ));
        // 负数/零维度
        assert!(matches!(
            resolve_output_tile(64, 64, &[1, 3, 0, 128], 0, None),
            Err(UpscaleError::Inference(_))
        ));
    }

    #[test]
    fn test_tile_plan_covers_full_upscaled_canvas() {
        let w = 200usize;
        let scale = 2usize;
        let (tile_w, xs, margin) = plan_tile_axis(w, 128, 16, 16);
        assert_eq!(tile_w, 128);
        assert_eq!(xs, vec![0, 72]);
        assert_eq!(margin, 16);
        let out_w = w * scale;
        assert_eq!(xs[0] * scale, 0);
        let last = xs.last().copied().unwrap();
        assert_eq!(last * scale + tile_w * scale, out_w);
        for pair in xs.windows(2) {
            assert!(pair[0] + tile_w > pair[1]);
        }
    }

    #[test]
    fn test_load_image_upscaler_missing_model_file_reports_model_load() {
        let tmp = tempfile::TempDir::new().unwrap();
        let plugins = tmp.path().join("plugins");
        let dir = plugins.join("test.upscale.incomplete");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("plugin.toml"),
            r#"
schema = 1
id = "test.upscale.incomplete"
name = "超分测试插件"
version = "1.0.0"
category = "enhance"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "enhance.upscaler"
driver = "onnx_tiled_rgb"
"#,
        )
        .unwrap();
        let manifest = PluginManifest::from_toml_file(&dir.join("plugin.toml")).unwrap();
        let err = match OnnxTiledRgbUpscaler::from_install_dir(
            &manifest.id,
            &manifest.name,
            &dir,
            &manifest.extensions[0],
            None,
        ) {
            Ok(_) => panic!("缺少 model_file 应报加载失败"),
            Err(e) => e,
        };
        assert!(matches!(err, UpscaleError::ModelLoad(_)), "实际 {err:?}");
    }
}
