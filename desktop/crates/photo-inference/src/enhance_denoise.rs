//! 原生 ONNX 分块 RGB 降噪器实现（`enhance.denoiser` 的 `onnx_tiled_rgb` 驱动）。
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
use photo_plugins::enhance::denoise::{
    DEFAULT_ALIGN_MULTIPLE, DEFAULT_OVERLAP, DEFAULT_STRENGTH, DEFAULT_TILE_SIZE, DenoiseError,
    DenoiseModelInfo, DenoiseProgress, ImageDenoiser,
};

/// 声明式 ONNX RGB 分块降噪器（`driver = "onnx_tiled_rgb"`）。
pub struct OnnxTiledRgbDenoiser {
    session: Session,
    info: DenoiseModelInfo,
    input_name: String,
    output_name: String,
    tile_size: usize,
    overlap: usize,
    align_multiple: usize,
}

impl OnnxTiledRgbDenoiser {
    /// 从已安装插件条目、扩展声明与用户插件配置构建会话。
    pub fn from_extension(
        plugin: &InstalledPlugin,
        decl: &ExtensionDecl,
        plugin_settings: &BTreeMap<String, toml::Table>,
    ) -> Result<Self, DenoiseError> {
        let plugin_id = &plugin.manifest.id;
        let model_rel = required_model_file(plugin_id, decl)?;
        let model_path = resolve_plugin_asset(plugin, model_rel)?;
        Self::from_model_path(
            plugin_id,
            &plugin.manifest.name,
            model_path,
            decl,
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
    ) -> Result<Self, DenoiseError> {
        let model_rel = required_model_file(plugin_id, decl)?;
        let model_path = resolve_install_dir_asset(plugin_id, install_dir, model_rel)?;
        Self::from_model_path(plugin_id, plugin_name, model_path, decl, plugin_settings)
    }

    fn from_model_path(
        plugin_id: &str,
        plugin_name: &str,
        model_path: PathBuf,
        decl: &ExtensionDecl,
        plugin_settings: Option<&BTreeMap<String, toml::Table>>,
    ) -> Result<Self, DenoiseError> {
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
            .unwrap_or("denoised")
            .to_string();

        let (session, backend) =
            crate::load_model(&model_path).map_err(|e| DenoiseError::ModelLoad(e.to_string()))?;

        let info = DenoiseModelInfo {
            plugin_id: plugin_id.to_string(),
            plugin_name: plugin_name.to_string(),
            backend: backend.to_string(),
            tile_size: tile_size as u32,
            overlap: overlap as u32,
            default_strength,
        };

        tracing::info!(
            "加载 AI 降噪插件成功: {} ({}, backend={}, tile={}, overlap={})",
            info.plugin_id,
            model_path.display(),
            info.backend,
            info.tile_size,
            info.overlap
        );

        Ok(Self {
            session,
            info,
            input_name,
            output_name,
            tile_size,
            overlap,
            align_multiple,
        })
    }
}

impl ImageDenoiser for OnnxTiledRgbDenoiser {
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
        let (w_u32, h_u32) = img.dimensions();
        if w_u32 == 0 || h_u32 == 0 {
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

        let w = w_u32 as usize;
        let h = h_u32 as usize;

        let (tile_w, xs, margin_x) =
            plan_tile_axis(w, self.tile_size, self.overlap, self.align_multiple);
        let (tile_h, ys, margin_y) =
            plan_tile_axis(h, self.tile_size, self.overlap, self.align_multiple);

        let total_tiles = xs.len() * ys.len();
        let plane = tile_w * tile_h;

        let src_raw = img.as_raw();
        let mut acc = vec![0.0f32; w * h * 3];
        let mut weights = vec![0.0f32; w * h];
        let mut nchw_buf = vec![0.0f32; 3 * plane];

        on_progress(DenoiseProgress {
            done_tiles: 0,
            total_tiles,
        });

        let mut done = 0usize;
        for (yi, &y0) in ys.iter().enumerate() {
            let wy = build_feather_1d(tile_h, margin_y, yi == 0, yi + 1 == ys.len());
            for (xi, &x0) in xs.iter().enumerate() {
                if is_cancelled(cancel) {
                    return Err(DenoiseError::Cancelled);
                }

                let wx = build_feather_1d(tile_w, margin_x, xi == 0, xi + 1 == xs.len());
                fill_nchw_tile_reflect(src_raw, w, h, x0, y0, tile_w, tile_h, &mut nchw_buf);

                let input = Tensor::from_array((
                    [1usize, 3, tile_h, tile_w],
                    nchw_buf.clone().into_boxed_slice(),
                ))
                .map_err(|e| DenoiseError::Inference(format!("构造输入张量失败: {e}")))?;

                // `ort::inputs!` 绑定第 0 号输入或按声明名输入（兼容单输入 ONNX 模型）。
                let _ = &self.input_name;
                let outputs = self
                    .session
                    .run(ort::inputs![input])
                    .map_err(|e| DenoiseError::Inference(format!("ONNX 推理执行失败: {e}")))?;
                if outputs.len() == 0 {
                    return Err(DenoiseError::Inference("降噪模型未返回输出张量".into()));
                }

                let out_val = outputs.get(&self.output_name).unwrap_or(&outputs[0]);
                let (_shape, out_flat) = out_val
                    .try_extract_tensor::<f32>()
                    .map_err(|e| DenoiseError::Inference(format!("提取输出张量失败: {e}")))?;
                if out_flat.len() < 3 * plane {
                    return Err(DenoiseError::Inference(format!(
                        "输出张量元素数不足: 期望 {}, 实际 {}",
                        3 * plane,
                        out_flat.len()
                    )));
                }

                accumulate_tile_weighted(
                    out_flat,
                    w,
                    h,
                    x0,
                    y0,
                    tile_w,
                    tile_h,
                    &wx,
                    &wy,
                    &mut acc,
                    &mut weights,
                );

                done += 1;
                on_progress(DenoiseProgress {
                    done_tiles: done,
                    total_tiles,
                });
            }
        }

        if is_cancelled(cancel) {
            return Err(DenoiseError::Cancelled);
        }

        let mut denoised_raw = vec![0u8; w * h * 3];
        for i in 0..(w * h) {
            let wt = weights[i].max(1e-6);
            let base_idx = i * 3;
            for c in 0..3 {
                let v = (acc[base_idx + c] / wt).clamp(0.0, 1.0);
                denoised_raw[base_idx + c] = (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
        }

        let denoised = RgbImage::from_raw(w_u32, h_u32, denoised_raw)
            .ok_or_else(|| DenoiseError::Inference("重建 RGB 输出图像失败".into()))?;
        Ok(blend_with_base(img, &denoised, effective_strength))
    }
}

fn required_model_file<'a>(
    plugin_id: &str,
    decl: &'a ExtensionDecl,
) -> Result<&'a str, DenoiseError> {
    decl.get_str("model_file")
        .map(str::trim)
        .filter(|rel| !rel.is_empty())
        .ok_or_else(|| {
            DenoiseError::ModelLoad(format!("降噪插件 {plugin_id} 缺少 model_file 声明"))
        })
}

fn validate_asset_rel(rel: &str) -> Result<(), DenoiseError> {
    if rel.is_empty() || Path::new(rel).is_absolute() || rel.split(['/', '\\']).any(|s| s == "..") {
        return Err(DenoiseError::ModelLoad(format!(
            "非法的插件资产相对路径: {rel}"
        )));
    }
    Ok(())
}

fn resolve_plugin_asset(plugin: &InstalledPlugin, rel: &str) -> Result<PathBuf, DenoiseError> {
    validate_asset_rel(rel)?;
    plugin.resolve_asset(rel).ok_or_else(|| {
        DenoiseError::ModelLoad(format!(
            "降噪模型文件不存在: {rel}（插件 {}）",
            plugin.manifest.id
        ))
    })
}

fn resolve_install_dir_asset(
    plugin_id: &str,
    install_dir: &Path,
    rel: &str,
) -> Result<PathBuf, DenoiseError> {
    validate_asset_rel(rel)?;
    let path = install_dir.join(rel);
    if path.is_file() {
        Ok(path)
    } else {
        Err(DenoiseError::ModelLoad(format!(
            "降噪模型文件不存在: {rel}（插件 {plugin_id}）"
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

fn align_up(v: usize, align: usize) -> usize {
    if align <= 1 {
        return v;
    }
    v.div_ceil(align) * align
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|c| c.load(Ordering::Relaxed))
}

/// 镜像反射索引（兼容 `len == 1` 或极端小图边界），保证永不越界。
pub(crate) fn reflect_index(mut idx: isize, len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    let last = (len - 1) as isize;
    while idx < 0 || idx > last {
        if idx < 0 {
            idx = -idx;
        } else {
            idx = 2 * last - idx;
        }
    }
    idx as usize
}

/// 规划单轴分块尺寸、起始坐标与有效重叠边宽（返回 `(tile_dim, starts, margin)`）。
pub(crate) fn plan_tile_axis(
    dim: usize,
    max_tile: usize,
    overlap: usize,
    align: usize,
) -> (usize, Vec<usize>, usize) {
    let aligned_max = align_down(max_tile, align).max(align);
    if dim <= aligned_max {
        let tile_dim = align_up(dim, align).clamp(align, aligned_max);
        return (tile_dim, vec![0], 0);
    }
    let eff_overlap = overlap.min(aligned_max / 2);
    let stride = (aligned_max - eff_overlap).max(align);
    let mut starts = Vec::new();
    let mut pos = 0usize;
    while pos + aligned_max < dim {
        starts.push(pos);
        pos += stride;
    }
    let last = dim - aligned_max;
    if starts.last().copied() != Some(last) {
        starts.push(last);
    }
    (aligned_max, starts, eff_overlap)
}

pub(crate) fn build_feather_1d(
    len: usize,
    margin: usize,
    is_first: bool,
    is_last: bool,
) -> Vec<f32> {
    if margin == 0 {
        return vec![1.0; len];
    }
    let mut out = vec![1.0f32; len];
    let m = margin.min(len);
    for (i, w) in out.iter_mut().enumerate() {
        let mut factor = 1.0f32;
        if !is_first && i < m {
            factor = factor.min((i as f32 + 0.5) / m as f32);
        }
        let dist_right = len - 1 - i;
        if !is_last && dist_right < m {
            factor = factor.min((dist_right as f32 + 0.5) / m as f32);
        }
        *w = factor;
    }
    out
}

pub(crate) fn fill_nchw_tile_reflect(
    src_raw: &[u8],
    img_w: usize,
    img_h: usize,
    x0: usize,
    y0: usize,
    tile_w: usize,
    tile_h: usize,
    dst: &mut [f32],
) {
    let plane = tile_w * tile_h;
    let inv255 = 1.0f32 / 255.0f32;
    for ty in 0..tile_h {
        let sy = reflect_index(y0 as isize + ty as isize, img_h);
        let row_off = sy * img_w;
        let out_row = ty * tile_w;
        for tx in 0..tile_w {
            let sx = reflect_index(x0 as isize + tx as isize, img_w);
            let pix_off = (row_off + sx) * 3;
            let idx = out_row + tx;
            dst[idx] = src_raw[pix_off] as f32 * inv255;
            dst[plane + idx] = src_raw[pix_off + 1] as f32 * inv255;
            dst[2 * plane + idx] = src_raw[pix_off + 2] as f32 * inv255;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn accumulate_tile_weighted(
    out_flat: &[f32],
    img_w: usize,
    img_h: usize,
    x0: usize,
    y0: usize,
    tile_w: usize,
    tile_h: usize,
    wx: &[f32],
    wy: &[f32],
    acc: &mut [f32],
    weights: &mut [f32],
) {
    let plane = tile_w * tile_h;
    let valid_h = tile_h.min(img_h.saturating_sub(y0));
    let valid_w = tile_w.min(img_w.saturating_sub(x0));
    for ty in 0..valid_h {
        let wy_v = wy[ty];
        let tile_row = ty * tile_w;
        let dst_row = (y0 + ty) * img_w + x0;
        for tx in 0..valid_w {
            let w = wy_v * wx[tx];
            let t_idx = tile_row + tx;
            let d_idx = dst_row + tx;
            let acc_off = d_idx * 3;
            acc[acc_off] += out_flat[t_idx] * w;
            acc[acc_off + 1] += out_flat[plane + t_idx] * w;
            acc[acc_off + 2] += out_flat[2 * plane + t_idx] * w;
            weights[d_idx] += w;
        }
    }
}

/// 按给定强度把原图 `base` 与全量降噪结果 `denoised` 做线性混合（`strength == 1.0` 时零拷贝）。
pub fn blend_with_base(base: &RgbImage, denoised: &RgbImage, strength: f32) -> RgbImage {
    let s = strength.clamp(0.0, 1.0);
    if (s - 1.0).abs() < 1e-4 {
        return denoised.clone();
    }
    if s <= 1e-4 {
        return base.clone();
    }
    assert_eq!(base.dimensions(), denoised.dimensions());
    let inv = 1.0 - s;
    let mixed: Vec<u8> = base
        .as_raw()
        .iter()
        .zip(denoised.as_raw().iter())
        .map(|(&b, &d)| (b as f32 * inv + d as f32 * s + 0.5).clamp(0.0, 255.0) as u8)
        .collect();
    RgbImage::from_raw(base.width(), base.height(), mixed)
        .expect("blended buffer dimensions match input")
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_plugin::{PluginManager, PluginManifest};

    #[test]
    fn test_image_denoiser_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<Box<dyn ImageDenoiser>>();
        assert_send::<OnnxTiledRgbDenoiser>();
    }

    #[test]
    fn test_reflect_index_edges_and_tiny_dims() {
        assert_eq!(reflect_index(-5, 1), 0);
        assert_eq!(reflect_index(0, 1), 0);
        assert_eq!(reflect_index(4, 1), 0);

        assert_eq!(reflect_index(-1, 3), 1);
        assert_eq!(reflect_index(-2, 3), 2);
        assert_eq!(reflect_index(3, 3), 1);
        assert_eq!(reflect_index(4, 3), 0);
        assert_eq!(reflect_index(5, 3), 1);
    }

    #[test]
    fn test_tile_positions_cover_full_image_and_preserve_alignment() {
        // 小于 tile_size：对齐到 64 的倍数（SCUNet Swin 8× 下采样需要 64 对齐），只用 1 块
        let (tw, xs, m) = plan_tile_axis(155, 640, 64, 64);
        assert_eq!(tw, 192);
        assert_eq!(xs, vec![0]);
        assert_eq!(m, 0);

        // 大于 tile_size：所有块完整覆盖 [0, 1368) 且相邻有重叠
        let (tw2, xs2, m2) = plan_tile_axis(1368, 640, 64, 64);
        assert_eq!(tw2, 640);
        assert_eq!(m2, 64);
        assert_eq!(*xs2.first().unwrap(), 0);
        assert_eq!(*xs2.last().unwrap() + tw2, 1368);
        for w in xs2.windows(2) {
            assert!(w[1] > w[0]);
            assert!(w[0] + tw2 > w[1]);
        }
    }

    #[test]
    fn test_blend_with_base_strength_1_half_and_zero() {
        let base = RgbImage::from_pixel(4, 4, image::Rgb([100, 120, 140]));
        let denoised = RgbImage::from_pixel(4, 4, image::Rgb([200, 160, 100]));

        assert_eq!(
            blend_with_base(&base, &denoised, 1.0).as_raw(),
            denoised.as_raw()
        );
        assert_eq!(
            blend_with_base(&base, &denoised, 0.0).as_raw(),
            base.as_raw()
        );
        let half = blend_with_base(&base, &denoised, 0.5);
        assert_eq!(half.get_pixel(0, 0).0, [150, 140, 120]);
    }

    fn write_denoise_plugin(root: &Path, dir_name: &str, id: &str, extra: &str) {
        let dir = root.join(dir_name);
        std::fs::create_dir_all(&dir).unwrap();
        let toml_text = format!(
            r#"
schema = 1
id = "{id}"
name = "降噪测试插件"
version = "1.0.0"
category = "enhance"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "enhance.denoiser"
driver = "onnx_tiled_rgb"
{extra}
"#
        );
        std::fs::write(dir.join("plugin.toml"), toml_text).unwrap();
    }

    #[test]
    fn test_onnx_denoiser_missing_model_file_reports_model_load() {
        let tmp = tempfile::TempDir::new().unwrap();
        let plugins = tmp.path().join("plugins");
        write_denoise_plugin(
            &plugins,
            "test.denoise.incomplete",
            "test.denoise.incomplete",
            "",
        );
        let manifest = PluginManifest::from_toml_file(
            &plugins.join("test.denoise.incomplete").join("plugin.toml"),
        )
        .unwrap();
        let err = match OnnxTiledRgbDenoiser::from_install_dir(
            &manifest.id,
            &manifest.name,
            &plugins.join("test.denoise.incomplete"),
            &manifest.extensions[0],
            None,
        ) {
            Ok(_) => panic!("缺少 model_file 应报加载失败"),
            Err(e) => e,
        };
        assert!(matches!(err, DenoiseError::ModelLoad(_)), "实际 {err:?}");
    }

    /// 真实权重联调：若本机 `~/.local/share/pitta/plugins/pitta.enhance.scunet-psnr/plugin.toml`
    /// 已就位，则用 `PluginManager` + `ort 2.0.0-rc.15` 实际跑一次 SCUNet ONNX 推理并验证降噪有效性。
    #[test]
    fn test_real_scunet_plugin_inference_if_installed() {
        let plugins_root = {
            #[cfg(windows)]
            {
                std::env::var_os("LOCALAPPDATA")
                    .map(|d| PathBuf::from(d).join("pitta").join("plugins"))
                    .or_else(|| {
                        std::env::var_os("USERPROFILE").map(|h| {
                            PathBuf::from(h)
                                .join("AppData")
                                .join("Local")
                                .join("pitta")
                                .join("plugins")
                        })
                    })
            }
            #[cfg(target_os = "macos")]
            {
                std::env::var_os("HOME").map(|h| {
                    PathBuf::from(h)
                        .join("Library")
                        .join("Application Support")
                        .join("pitta")
                        .join("plugins")
                })
            }
            #[cfg(not(any(windows, target_os = "macos")))]
            {
                std::env::var_os("XDG_DATA_HOME")
                    .filter(|d| !d.is_empty())
                    .map(|d| PathBuf::from(d).join("pitta").join("plugins"))
                    .or_else(|| {
                        std::env::var_os("HOME")
                            .map(|h| PathBuf::from(h).join(".local/share/pitta/plugins"))
                    })
            }
        };
        let Some(plugins_root) = plugins_root else {
            return;
        };
        let manifest_path = plugins_root
            .join("pitta.enhance.scunet-psnr")
            .join("plugin.toml");
        if !manifest_path.is_file() {
            return;
        }

        let mgr =
            PluginManager::from_dirs(Some(plugins_root), None, None, Default::default(), false);
        assert!(mgr.capabilities().has_image_denoisers);
        let bindings = mgr.registry.capabilities.image_denoiser_bindings();
        let binding = bindings
            .iter()
            .find(|b| b.plugin_id == "pitta.enhance.scunet-psnr")
            .expect("未找到 SCUNet 降噪插件绑定");
        let installed = mgr
            .registry
            .get(&binding.plugin_id)
            .expect("未找到 SCUNet 插件条目");
        let mut denoiser =
            OnnxTiledRgbDenoiser::from_extension(installed, &binding.decl, &mgr.config.settings)
                .expect("加载本地 SCUNet 外部插件失败");
        assert_eq!(denoiser.info().plugin_id, "pitta.enhance.scunet-psnr");

        // 构造带明显棋盘格高频伪噪点的 160×120 RGB 测试图
        let noisy = RgbImage::from_fn(160, 120, |x, y| {
            let n: i16 = if (x + y) % 2 == 0 { 28 } else { -28 };
            let r = (128 + n).clamp(0, 255) as u8;
            let g = (128 - n).clamp(0, 255) as u8;
            let b = (128 + n / 2).clamp(0, 255) as u8;
            image::Rgb([r, g, b])
        });
        let variance_of = |img: &RgbImage| -> f64 {
            let sum: f64 = img.pixels().map(|p| (p[0] as f64 - 128.0).powi(2)).sum();
            sum / (img.width() as f64 * img.height() as f64)
        };
        let mut ticks = 0usize;
        let out = denoiser
            .denoise_rgb8(&noisy, None, None, &mut |p| {
                ticks += 1;
                assert_eq!(p.total_tiles, 1);
            })
            .expect("SCUNet 真实 ONNX 推理失败");
        assert_eq!(out.dimensions(), noisy.dimensions());
        assert!(ticks >= 2);
        let before_var = variance_of(&noisy);
        let after_var = variance_of(&out);
        assert!(
            after_var < before_var * 0.35,
            "期望 SCUNet 显著抑制噪点方差: before={before_var:.2}, after={after_var:.2}"
        );
    }
}
