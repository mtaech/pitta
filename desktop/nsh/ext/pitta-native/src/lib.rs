//! pitta-native：Pitta nsh 应用的 nshm，向 TSX 与扩展包导出状态桥和预览视口。
//!
//! 导出项：
//! - 模块 `StateApi`：状态快照、壳体快照、命令分发、任务快照与修订号。
//! - 模块 `TaskApi`：任务板快照与 commit 队列 drain。
//! - 模块 `PluginApi`：19 插件目录、启停、设置/存储隔离、槽位渲染与熔断、事件与宿主副作用、识别/名录/主体校核桥、插件市场生命周期。
//! - 模块 `ClipboardApi`：跨平台系统剪贴板图像与图片文件读写。
//! - 模块 `MediaStudioApi`：多模态音视频探测、鸟鸣录音、二阶 Butterworth 低切归一化 DSP、照片声记与视频抓帧桥。
//! - 模块 `SemanticVlmApi`：轻量多语种 SigLIP 2 语义检索引擎管理、魔搭/HuggingFace 按需下载与查询向量编码桥。
//! - 类 `StateSubscription`：订阅 StateEvent，下一次事件时 resolve（带 notices）。
//! - 组件 `PreviewViewport`：包装 pitta-gpu 的 PreviewRenderer。

mod birding_stats;
mod builtin_plugins;
mod clipboard;
mod denoise_studio;
mod geotag_records;
mod host_library;
mod map_assets;
mod media_studio;
mod plugins;
mod preview;
mod quick_identify;
mod semantic_vlm;
mod state;
mod tasks;
mod trip_checklist;

use nsh_core::prelude::*;

/// Pitta 宿主向 TSX 与扩展包导出的状态桥与预览视口。
#[native_module("pitta-native")]
fn native(registry: &mut Registry) {
    registry.register::<preview::PreviewViewport>();
    registry.module::<state::StateApi>();
    registry.module::<tasks::TaskApi>();
    registry.module::<plugins::PluginApi>();
    registry.module::<clipboard::ClipboardApi>();
    registry.module::<media_studio::MediaStudioApi>();
    registry.module::<semantic_vlm::SemanticVlmApi>();
    registry.module::<denoise_studio::DenoiseStudioApi>();
    registry.module::<trip_checklist::TripChecklistApi>();
    registry.class::<state::StateSubscription>();
}
