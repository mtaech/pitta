//! 原生内置观鸟与识别插件的共享后端实现。
//!
//! 供宿主 `pitta-native` 进程内直调，同时由 `external-plugins/photo-plugin-*`
//! 薄外壳 crate 复用以构建独立进程插件二进制，消除 `pitta-native -> external-plugins` 反向依赖。

pub mod atlas;
pub mod birding_sync_core;
pub mod birdreport;
pub mod ebird;
pub mod footprint;
pub mod recognition_workbench;
pub mod records;
pub mod vision;
