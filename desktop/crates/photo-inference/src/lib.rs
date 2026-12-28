//! 原生 ONNX 识别模型推理实现（宿主与插件可复用）。
//!
//! 本 crate 承接从 `photo-recognize` 迁出的原生推理代码：BioCLIP / BirdTrace /
//! ONNX YOLO 检测 / ONNX 图片标签 / BirdNET 声纹 / CLIP 语义编码器。
//! 宿主 `photo-recognize` 只保留通用 trait、类型、管线与 `process` 驱动装配；
//! 原生推理仅由本 crate 提供，供进程识别插件（如 `photo-plugin-vision`）使用。

pub mod audio;
pub mod bioclip;
pub mod birdtrace;
pub mod detect;
pub mod enhance_denoise;
pub mod enhance_upscale;
pub mod model;
pub mod semantic;
pub mod siglip2;
pub mod tagger;

pub use model::{load_cpu_model, load_model, ort_environment};
pub use photo_recognize::{Backend, RecognizeError};

/// `photo-recognize` 的公开类型与模块别名，供本 crate 内部模块沿用原有路径。
pub mod catalog {
    pub use photo_recognize::CatalogDb;
}

pub mod classifier {
    pub use photo_recognize::{
        Classified, Classifier, ClassifierCapabilities, ClassifierKind, StandaloneGuardConfig,
    };
}

pub use photo_recognize::region;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bioclip_assets_missing_dir_reports_modelload() {
        let dir = tempfile::TempDir::new().unwrap();
        match bioclip::BioClipAssets::load(dir.path()) {
            Err(RecognizeError::ModelLoad(msg)) => {
                assert!(
                    msg.contains("BioCLIP 资产缺失"),
                    "错误消息应指明资产缺失, got: {msg}"
                );
            }
            Err(other) => panic!("期望 ModelLoad 错误，实际其它错误: {other}"),
            Ok(_) => panic!("空目录不该加载成功"),
        }
    }
}
