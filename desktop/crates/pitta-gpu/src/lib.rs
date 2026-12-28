//! pitta-gpu：基于 nsh-gpu 的重型视图渲染器（预览视口渲染器）。
//!
//! 结构：
//! - [state]：预览视口状态机（zoom/pan/1:1 的纯逻辑，数学全部复用 pitta-model 的
//!   `preview_math`），可在无界面测试里单测。
//! - [source]：纹理源（pitta-imaging 的 `RgbaFrame` 或 `EncodedImage`）的归一与解码。
//! - [restrictions]：属性到视口的胶水与属性名约定。
//! - [stats]：帧间隔与命令编码耗时的统计（不含 GPU 执行耗时，见 [renderer] 的已知限制）。
//! - [renderer]：`nsh_gpu::GpuRenderer` 实现 [renderer::PreviewRenderer]。
//!
//! 无界面测试无法验证 GPU 绘制：本 crate 的单测只覆盖纯逻辑（状态机、缩放平移数学、
//! 属性解析、纹理源解码），GPU 绘制由示例程序目检与计时。

pub mod renderer;
pub mod restrictions;
pub mod source;
pub mod state;
pub mod stats;

pub use renderer::{PreviewRenderer, PreviewRendererConfig};
pub use restrictions::{DEFAULT_BACKGROUND, merge_state_into, prop, resolve};
pub use source::{PreviewSource, SourceError, decode_encoded, solid_frame, validate_frame};
pub use state::{
    FrameGeometry, ImageSize, PreviewState, SourceHint, Viewport, ViewportSize, parse_hex_rgba,
    parse_state,
};
pub use stats::{FrameRecord, SharedStats, StatsSummary, percentile, summarize};
