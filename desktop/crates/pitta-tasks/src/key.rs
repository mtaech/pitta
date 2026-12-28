//! 任务标识与状态。

use std::fmt;

/// 一个后台任务一个 TaskKey。TaskBoard 对每个 TaskKey 最多保留一个活动记录。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TaskKey {
    /// 目录扫描。
    Scan,
    /// 缩略图管线。
    Thumb,
    /// 物种识别（整目录批量）。
    Recognize,
    /// 框选区域识别。
    RegionRecognize,
    /// 标签 / 关键词批量处理。
    Tag,
    /// 降噪。
    Denoise,
    /// 照片导出。
    Export,
    /// 文件复制。
    Copy,
    /// 文件移动。
    Move,
    /// 选中/可见照片移至回收站。
    Delete,
    /// 插件请求确认移至回收站。
    PluginTrash,
    /// 文件批量重命名。
    Rename,
    /// 语义向量提取。
    Semantic,
    /// 预览母版加载。
    PreviewLoad,
    /// 全分辨率预览加载。
    PreviewFullLoad,
    /// RAW 16-bit 加载。
    Raw16Load,
    /// 对比副图加载。
    CompareSecondary,
    /// 调整预览渲染。
    AdjustPreview,
    /// 调整全分辨率渲染。
    AdjustFull,
    /// 裁切画布渲染。
    CropCanvas,
    /// 导入扫描。
    ImportScan,
    /// 导入计划。
    ImportPlan,
    /// 导入执行（复制 / 移动文件）。
    ImportRun,
    /// 导入会话中的媒体预览。
    MediaPreview,
    /// 插件下载安装。
    PluginDownload,
    /// 插件后台任务（按任务 id 区分）。
    PluginJob(String),
}

impl TaskKey {
    /// 稳定的字符串键（与 pitta-state `commit_from_task(key: &str, generation: u64)` 对齐）。
    pub fn as_str(&self) -> &str {
        match self {
            TaskKey::Scan => "scan",
            TaskKey::Thumb => "thumb",
            TaskKey::Recognize => "recognize",
            TaskKey::RegionRecognize => "region_recognize",
            TaskKey::Tag => "tag",
            TaskKey::Denoise => "denoise",
            TaskKey::Export => "export",
            TaskKey::Copy => "copy",
            TaskKey::Move => "move",
            TaskKey::Delete => "delete",
            TaskKey::PluginTrash => "plugin_trash",
            TaskKey::Rename => "rename",
            TaskKey::Semantic => "semantic",
            TaskKey::PreviewLoad => "preview_load",
            TaskKey::PreviewFullLoad => "preview_full_load",
            TaskKey::Raw16Load => "raw16_load",
            TaskKey::CompareSecondary => "compare_secondary",
            TaskKey::AdjustPreview => "adjust_preview",
            TaskKey::AdjustFull => "adjust_full",
            TaskKey::CropCanvas => "crop_canvas",
            TaskKey::ImportScan => "import_scan",
            TaskKey::ImportPlan => "import_plan",
            TaskKey::ImportRun => "import_run",
            TaskKey::MediaPreview => "media_preview",
            TaskKey::PluginDownload => "plugin_download",
            TaskKey::PluginJob(id) => {
                // PluginJob 需要动态字符串，见 to_state_key
                let _ = id;
                "plugin_job"
            }
        }
    }

    /// 带插件 id 的字符串键：PluginJob(id) 返回 `plugin_job:<id>`，其余同 [`TaskKey::as_str`]。
    pub fn to_state_key(&self) -> String {
        match self {
            TaskKey::PluginJob(id) => format!("plugin_job:{id}"),
            other => other.as_str().to_string(),
        }
    }
}

impl fmt::Display for TaskKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TaskKey::PluginJob(id) => write!(f, "plugin_job:{id}"),
            other => f.write_str(other.as_str()),
        }
    }
}

/// 任务状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskState {
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl TaskState {
    /// 是否处于活动状态（仅 Running 计入活动任务）。
    pub fn is_active(self) -> bool {
        matches!(self, TaskState::Running)
    }

    /// 是否已终态。
    pub fn is_terminal(self) -> bool {
        !self.is_active()
    }
}

/// 去重键：同一 TaskKey 且去重键相同时不重复启动。
///
/// 例如预览路径、`(path, params)` 参数组合。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DedupeKey(pub String);

impl DedupeKey {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for DedupeKey {
    fn from(s: String) -> Self {
        DedupeKey(s)
    }
}

impl From<&str> for DedupeKey {
    fn from(s: &str) -> Self {
        DedupeKey(s.to_string())
    }
}
