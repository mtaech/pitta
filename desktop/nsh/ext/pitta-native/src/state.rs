//! 状态桥：`StateApi` 模块与 `StateSubscription` 类。
//! 只使用 pitta-state 的公开接口：`StateStore`、`Command`、`StateEvent`、`RevisionDomain`。
//!
//! # StateApi 导出字段表（供五区壳体接线）
//!
//! `StateApi.snapshot()` → `{ items, viewMode, selected, visible, revision }`
//!
//! `StateApi.shell()` 返回壳体视图参数（字段名小驼峰，字段表固定，不再改动）：
//!
//! | 字段 | 类型 | 含义 |
//! | --- | --- | --- |
//! | `viewMode` | `"grid" \| "preview" \| "slideshow"` | 当前视图模式 |
//! | `photoCount` | number | 当前目录照片总数 |
//! | `selectedCount` | number | 当前选中的照片数 |
//! | `hasActiveFilter` | boolean | 是否有激活的筛选条件 |
//! | `sortBy` | string | 排序方式稳定标识（如 `file_name`、`date_taken`） |
//! | `sortDirection` | `"asc" \| "desc"` | 排序方向 |
//! | `gridColumns` | number | 网格列数 |
//! | `lightsOut` | `"off" \| "dim" \| "blackout"` | 关灯模式档位 |
//! | `statusMessage` | string \| null | 状态栏消息；无消息时为 `null` |
//! | `revision` | number | 全局提交序号 |
//! | `tasks` | `{ active: TaskSnapshot[], count: number }` | 任务摘要（活动任务列表与进度） |
//! | `activeDialog` | object \| null | 当前活动对话框；无对话框时为 `null`。`kind` 取值与 `OpenDialog` 命令的 `dialog` 相同 |
//! | `contextMenu` | object \| null | 右键菜单状态：`{ open: true, x, y, selected, items: [{ id, label, disabled }] }`；关闭时为 `null` |
//! | `cropMode` | boolean | 是否处于裁切模式 |
//! | `cropDraft` | object \| null | 裁切草稿与叠加层状态；非裁切模式时为 `null` |
//! | `settings` | object | 当前外观与行为设置：`{ theme, density, filterGuard }` |
//!
//! `TaskSnapshot` 字段：`key`（string，稳定键如 `scan`）、`generation`（number）、
//! `running`（boolean）、`done`（number \| null）、`total`（number \| null）、
//! `current`（string \| null）、`fraction`（number \| null）、`state`
//! （`"running" \| "succeeded" \| "failed" \| "cancelled"`）、
//! `startedAt`（number \| undefined，毫秒时间戳）、`finishedAt`（number \| undefined，毫秒时间戳）。
//!
//! 任务快照方法：`TaskApi.tasks()`（只返回 `{ active }`），`TaskApi.history()`（返回 `{ tasks }`），
//! `StateApi.tasks()`（返回 `{ active, count }`），`StateApi.shell()` 内嵌 `tasks` 摘要。
//! commit 队列的 drain 用 `TaskApi.drainCommits()` 或 `StateApi.drainCommits()`（引擎线程调用）。
//!
//! 照片清单接口（Phase 3 数据层）：
//! - `StateApi.items(offset, limit)` → `{ items, total, offset, limit }`；每项字段：
//!   `index`、`name`、`path`、`size`、`rating`、`flag`、`colorLabel`、`isVideo`、
//!   `stackKey`、`stackActive`、`stackSize`、`thumb`（缩略图磁盘路径或 `null`）。
//! - `StateApi.thumbnail(index)` → `data:image/jpeg;base64,...` 或 `null`。
//! - `StateApi.shell()` 增加 `currentDir`（string \| null）与 `thumbCount`（number）。
//!
//! 左栏资源与右栏信息接口（Phase 3）：
//! - `StateApi.directories()` → `{ currentDir, subdirs, favorites, recents, removableDrives, smartCounts }`：
//!   `currentDir` 为当前目录（string \| null）；`subdirs`、`favorites`、`recents` 均为
//!   `{ name, path }[]`（name 为路径最后一段文件名，path 为完整路径）；
//!   `removableDrives` 每项含 `path, label, isReadOnly, availableBytes?, totalBytes?, dcimPath, volumeId`。
//! - `StateApi.importConfig()` → `{ lastDestination, recentDestinations, mode, subdirRule, nameTemplate, skipDuplicates, pairRawAndXmp, recursive, autoOpenDestination, autoRecognize }`。
//! - `StateApi.selectionInfo()` → 第一张选中照片的 `{ index, name, path, size, rating, flag, colorLabel, isVideo }`；
//!   没有选中时为 `null`。字段口径与 `items()` 的每项相同。
//! - `StateApi.adjust()` → `{ exposure, contrast, saturation, shadows, highlights, temperature, tint }`（原始数值）。
//! - `StateApi.histogram()` → `{ r: number[], g: number[], b: number[], luma: number[] } | null`（每通道 256 bin；无选中或不可读时返回 `null`）。
//! - `StateApi.species()` → `{ total, species: [{ name, count }] }`：按已识别的物种名聚合当前清单，count 降序；`total` 为物种数。没有识别结果时为空数组。
//! - `StateApi.footprint()` → `{ total, points: [{ lat, lng, count }] }`：把有 GPS 的照片按约 0.01 度（约 1 公里）网格聚合成点位，count 降序；`total` 为有 GPS 的照片数。
//!
//! 事件订阅：`StateSubscription.next()` 返回 `{ revision, domains, origin, notices }`，
//! `notices` 为 `{ status: string, toasts: string[] }`。
//!
//! # 命令 JSON 形状（`StateApi.dispatch(command)`，均为 `{ kind, ... }`）
//!
//! - `SelectSingle`：`{ index }` —— 单击选中第 index 张。
//! - `ToggleSelect`：`{ index }` —— 切换第 index 张的选中态。
//! - `SelectRange`：`{ index }` —— 从锚点到 index 的范围选择。
//! - `SelectAll`：`{}` —— 全选当前筛选结果。
//! - `DeselectAll`：`{}` —— 取消全选。
//! - `SetSort`：`{ by, direction }` —— 设置排序方式与方向；by 为稳定排序标识，direction 为 `asc`/`desc`。
//! - `SetSortBy`：`{ by }` —— 设置排序方式（保持方向）。
//! - `SetSearchQuery`：`{ query }` —— 设置搜索词。
//! - `ClearSearchQuery`：`{}` —— 清空搜索词。
//! - `SetViewMode`：`{ mode }` —— 切换视图模式（grid / preview / slideshow）。
//! - `EnterCropMode`：`{}` —— 进入裁切模式。
//! - `CommitCrop`：`{}` —— 提交裁切草稿。
//! - `CancelCrop`：`{}` —— 取消裁切草稿。
//! - `ZoomPreviewStep`：`{ factor }` —— 预览缩放一步的倍率因子。
//! - `SetAdjustField`：`{ field, raw }` —— 设置调整字段；field 为 exposure / contrast / saturation / shadows / highlights / temperature / tint，raw 为原始数值。
//! - `ResetAdjustField`：`{ field }` —— 重置某个调整字段。
//! - `ResetAllAdjustments`：`{}` —— 重置全部调整。
//! - `NavigateStackGroup`：`{ delta }` —— 堆叠组间移动（带符号整数）。
//! - `NavigateIntraStack`：`{ delta }` —— 堆叠内移动（带符号整数）。
//! - `OpenPhotoContextMenu`：`{ x, y, target }` —— 打开右键菜单；x、y 为坐标，target 为照片路径。
//! - `CloseContextMenu`：`{}` —— 关闭右键菜单。
//! - `MoveContextMenuSelection`：`{ delta }` —— 右键菜单高亮项移动（带符号整数）。
//! - `OpenDialog`：`{ dialog }` —— 打开对话框；dialog 为对话框对象（见 `parse_dialog`）。
//! - `CloseDialog`：`{}` —— 关闭对话框。
//! - `SetStatusMessage`：`{ text }` —— 设置状态栏消息。
//! - `SetGridColumns`：`{ columns }` —— 设置网格列数。
//! - `SetLightsOut`：`{ mode }` —— 切到指定关灯档位（off / dim / blackout）。
//! - `CycleLightsOut`：`{}` —— 关灯三态循环。
//! - `RecomputePipeline`：`{}` —— 重算筛选排序管线。
//! - `ToggleSemanticChip`：`{ chip }` —— 切换语义芯片；chip 为 in_flight / flock / sharp_focus / telephoto_close_up / wide_habitat / backlit / feeding_nesting / water_wetland。
//! - `ClearSemanticState`：`{}` —— 清空语义状态。
//! - `DeleteSelected`：`{}` —— 把选中照片移至回收站（登记撤销日志）。
//! - `BatchCopy`：`{ dest, onConflict? }` —— 复制选中照片到目标目录。
//! - `BatchMove`：`{ dest, onConflict? }` —— 移动选中照片到目标目录。
//! - `RenameFiles`：`{ template }` —— 按模板批量重命名选中照片。
//! - `ImportFolder`：`{ source, dest?, template?, onConflict?, recursive?, mode?, subdirRule?, selectedPaths?, skipDuplicates?, pairRawAndXmp?, autoOpenDestination?, autoRecognize? }` —— 从源目录导入照片（`dest` 缺省当前目录）。
//! - `IngestInPlace`：`{ dirs, recursive?, addToFavorites?, autoRecognize? }` —— 本地硬盘单/多目录原片不搬家原地入库并同步 `global.db`。
//! - `ExportFolder`：`{ dest, scope?, format?, quality?, longEdge?, template? }` —— 批量导出照片。
//!
//! 上面七条是文件操作命令：不在状态机里同步执行，而是转交任务板（`TaskApi`）在后台运行，
//! 返回 `{ ok, generation, ... }`；结果经 commit 队列由引擎线程 drain 后写回状态。
//!
//! 新增状态命令：
//! - `SaveImportConfig`：`{ lastDestination?, recentDestinations?, mode?, subdirRule?, nameTemplate?, skipDuplicates?, pairRawAndXmp?, recursive?, autoOpenDestination?, autoRecognize? }` —— 更新导入配置并持久化到磁盘。
//! - `SetSetting`：`{ key, value }` —— 更新设置项（主题、网格密度、筛选守卫等）。
//! - `RunContextMenuItem`：`{ id }` —— 执行当前右键菜单中匹配稳定 ID 的可用项。
//! - `SetRating`：`{ rating }` —— 设置评分（0..=5）。
//! - `SetFlag`：`{ flag }` —— 设置旗标（`"pick" | "reject" | null`）。
//! - `SetColorLabel`：`{ label }`（或 `{ color }`）—— 设置色标（`none/red/yellow/green/blue/purple`）。
//! - `Undo`：`{}` —— 撤销最近一次操作。
//! - `CopyAdjustments`：`{}` —— 复制当前调整参数。
//! - `PasteAdjustments`：`{}` —— 粘贴调整参数（保留目标裁切）。
//! - `NavigateFirst` / `NavigateLast`：`{}` —— 跳转到显示列表首张/末张。
//! - `ToggleSlideshowPlay`：`{}` —— 切换幻灯片播放/暂停。
//! - `ResetPreviewZoom` / `ToggleOneToOne` / `ToggleCompare`：`{}` —— 预览缩放与对比。
//! - `ToggleBbox` / `ToggleFocus` / `ToggleClipping` / `CycleFocusPeaking` / `SetFocusPeakingMode` / `CycleFocusPeakingColor` / `CycleFocusPeakingSensitivity` / `ToggleShadowBoost`：`{}`（`SetFocusPeakingMode` 带 `{ mode: "off" | "details" | "edge" }`）—— 预览叠加与显示开关。
//! - `ToggleThemeMode`：`{}` —— 切换明暗主题。
//! - `SetCropRect`：`{ x, y, w, h }` —— 设置裁切草稿归一化矩形。
//! - `SetCropRotation`：`{ angle }`（或 `{ rotation }`）—— 设置裁切旋转角度（-45..=45）。
//! - `ResetCrop` / `CycleCropGuide` / `FlipCropGuideOrientation` / `FlipCropOrientation` / `ToggleCropAspectLock` / `CycleCropOverlayVisibility` / `ToggleCropStraighten`：`{}` —— 裁切辅助与状态切换。
//! - `Rotate90Cw` / `Rotate90Ccw` / `FlipHorizontal` / `FlipVertical`：`{}` —— 旋转与翻转。
//! - `ReviewPrevSubject` / `ReviewNextSubject` / `ReviewConfirmSubject` / `ReviewDeleteSubject` / `ReviewExit` / `ReviewNextPhoto` / `ReviewPrevPhoto`：`{}` —— 校核台导航与操作。
//! - `ReviewPickCandidate`：`{ index }` —— 按候选下标改判当前主体物种。
//! - `SelectSubject`：`{ index: number | null }` —— 选中或取消选中预览检测框主体。
//! - `DeleteSubject`：`{ index: number }` —— 立即删除指定主体（持久化到 folder_db/global_db 并登记撤销栈）。
//! - `SelectStackMember`：`{ memberIndex: number }`（兼容 `{ index }`）—— 切换到当前照片所属堆叠组的指定成员。
//! - `NavigateStackMember`：`{ delta: number }` —— 堆叠内前后切成员（与 `NavigateIntraStack` 等价）。
//! - `PromoteStackLeader`：`{}` —— 将当前照片设为所属堆叠组主图。
//! - `RecognizeRegion`：`{ bbox: { x1, y1, x2, y2 } }` —— 对当前选中照片发起后台区域框选识别（原图归一化 0..1）。
//! - `CancelRegionRecognize`：`{}` —— 取消当前框选识别任务并复位 `regionRecognizing`。
//! - `RequestMediaPreview`：`{ index?: number, path?: string }` —— 异步生成视频海报或鸟声波形+频谱 PNG。
//! - `OpenMediaExternal` / `OpenExternal`：`{ path?: string }` —— 调用系统默认播放器打开指定或当前媒体文件。
//! - `OpenSpeciesCorrect`：`{}` —— 打开物种修正模态窗（`com.pitta.ext.recognition-workbench` / `species_correct`）。
//! - `PluginOverlayAction`：`{ pluginId, slotId?, actionId }` —— 回传预览插件标注框点击/右键动作（等价于 `PluginApi.dispatchEvent(pluginId, slotId, JSON.stringify({ type: "click", id: actionId }))`）。
//! - `PluginGroupActions`：`{ group }` —— 查询指定动作组（如 `PreviewBottomHud`）的插件扩展动作（等价于 `PluginApi.groupActions(group)` / `PluginApi.previewHudActions()`）。

use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use nsh_core::JsonValue;
use nsh_core::prelude::*;
use pitta_state::{
    ActiveDialog, AdjustField, Applied, ChangeOrigin, Command, LightsOutMode, Notice, QuickFilter,
    Revision, RevisionDomain, StackMode, State, StateEvent, StateStore, ViewMode,
};

use crate::tasks::{self, task_json};

/// 直方图 LRU 缓存容量（每项 ~4KB，64 项约 256KB）。
const HISTOGRAM_CACHE_CAPACITY: usize = 64;
/// 自然尺寸 LRU 缓存容量（每项仅存 2×u32，256 项几乎零内存开销）。
const DIMENSION_CACHE_CAPACITY: usize = 256;
/// RAW 内嵌 JPEG 预览参与直方图快路径的最小长边（跳过 160px EXIF 微缩略图）。
const HISTOGRAM_RAW_EMBEDDED_MIN_EDGE: u32 = 320;

/// 确保返回给 `<Image src>` 的磁盘路径一定是绝对路径（如测试目录使用相对路径 `../docs/...` 时），
/// 且剥离 Windows `\\?\` 规范化长路径前缀。已经是普通绝对路径时零系统调用直接返回。
pub(crate) fn ensure_absolute_path(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        return crate::clipboard::strip_windows_verbatim_prefix(path);
    }
    let resolved = std::fs::canonicalize(&path).unwrap_or_else(|_| {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .unwrap_or(path)
    });
    crate::clipboard::strip_windows_verbatim_prefix(resolved)
}

/// 跨线程引擎唤醒中心：后台任务入队 commit / 收尾请求或完成直方图计算后，
/// 无需持有 `StateStore` 锁，直接唤醒当前引擎线程上的 `StateSubscription`。
pub(crate) struct EngineWakeHub {
    subscribers: parking_lot::Mutex<Vec<Weak<parking_lot::Mutex<SubscriptionInner>>>>,
    commits_dirty: AtomicBool,
    histogram_dirty: AtomicBool,
}

impl EngineWakeHub {
    fn new() -> Self {
        Self {
            subscribers: parking_lot::Mutex::new(Vec::new()),
            commits_dirty: AtomicBool::new(false),
            histogram_dirty: AtomicBool::new(false),
        }
    }

    /// 登记一个订阅并同步未消费的 commit 唤醒标记，返回 `commits_pending`。
    /// 注意：直方图唤醒只针对已存在的订阅者，避免订阅前残留的旧直方图完成通知污染新订阅。
    fn register(&self, sub: &Arc<parking_lot::Mutex<SubscriptionInner>>) -> bool {
        let mut subs = self.subscribers.lock();
        subs.retain(|w| w.strong_count() > 0);
        subs.push(Arc::downgrade(sub));
        self.commits_dirty.load(Ordering::Acquire)
    }

    /// 后台任务入队 commit 或收尾请求后调用：立即唤醒引擎线程上的订阅者执行 drain。
    pub(crate) fn notify_commits(&self) {
        self.commits_dirty.store(true, Ordering::Release);
        self.wake_all(true, false);
    }

    /// 后台直方图或自然尺寸探测完成后调用：仅当存在活动订阅者时设置标记并唤醒引擎线程发射 `Preview` 事件。
    pub(crate) fn notify_preview(&self) {
        self.wake_all(false, true);
    }

    /// 兼容旧名：转发到 `notify_preview`。
    pub(crate) fn notify_histogram(&self) {
        self.notify_preview();
    }

    /// 消费一次 commit 待处理标记（多订阅场景下只由第一个醒来的订阅者执行 drain）。
    fn take_commits_dirty(&self) -> bool {
        self.commits_dirty.swap(false, Ordering::AcqRel)
    }

    /// 消费一次直方图完成标记（多订阅场景下只发射一条 `Preview` 事件）。
    fn take_histogram_dirty(&self) -> bool {
        self.histogram_dirty.swap(false, Ordering::AcqRel)
    }

    /// 绝不嵌套持锁：先释放 `subscribers` 锁再逐个锁 `SubscriptionInner`，并在锁外调用 `waker.wake()`。
    fn wake_all(&self, mark_commits: bool, mark_histogram: bool) {
        let live: Vec<Arc<parking_lot::Mutex<SubscriptionInner>>> = {
            let mut subs = self.subscribers.lock();
            let mut out = Vec::with_capacity(subs.len());
            subs.retain(|w| match w.upgrade() {
                Some(arc) => {
                    out.push(arc);
                    true
                }
                None => false,
            });
            out
        };
        if live.is_empty() {
            return;
        }
        if mark_histogram {
            self.histogram_dirty.store(true, Ordering::Release);
        }
        let mut wakers = Vec::with_capacity(live.len());
        for sub in live {
            let mut guard = sub.lock();
            if guard.stopped {
                continue;
            }
            if mark_commits {
                guard.commits_pending = true;
            }
            if mark_histogram {
                guard.histogram_pending = true;
            }
            if let Some(waker) = guard.waker.take() {
                wakers.push(waker);
            }
        }
        for waker in wakers {
            waker.wake();
        }
    }
}

/// 缩略图计数缓存键：只在库修订号、清单指针/长度、缓存长度或目录变化时失效。
#[derive(Debug, Clone, PartialEq, Eq)]
struct ThumbCountCacheKey {
    store_ptr: usize,
    library_rev: Revision,
    items_ptr: usize,
    items_len: usize,
    thumbs_len: usize,
    current_dir: Option<PathBuf>,
    first_item_has_thumb: bool,
}

struct ThumbCountCache {
    key: Option<ThumbCountCacheKey>,
    count: usize,
    #[cfg(test)]
    scan_count: u64,
}

impl ThumbCountCache {
    const fn new() -> Self {
        Self {
            key: None,
            count: 0,
            #[cfg(test)]
            scan_count: 0,
        }
    }
}

/// 直方图缓存键（纯内存键，纳入当前调色与暗部提亮参数确保拖动滑杆实时刷新）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct HistogramCacheKey {
    path: String,
    file_size: Option<u64>,
    exposure_q: i32,
    contrast: i32,
    saturation: i32,
    shadows: i32,
    highlights: i32,
    temperature: i32,
    tint: i32,
    shadow_boost: bool,
}

impl HistogramCacheKey {
    fn from_params(
        path: String,
        file_size: Option<u64>,
        adjust: &photo_domain::AdjustParams,
        shadow_boost: bool,
    ) -> Self {
        let exposure_q = if adjust.exposure.is_finite() {
            (adjust.exposure * 1000.0).round() as i32
        } else {
            0
        };
        Self {
            path,
            file_size,
            exposure_q,
            contrast: adjust.contrast.clamp(-100, 100),
            saturation: adjust.saturation.clamp(-100, 100),
            shadows: adjust.shadows.clamp(-100, 100),
            highlights: adjust.highlights.clamp(-100, 100),
            temperature: adjust.temperature.clamp(-100, 100),
            tint: adjust.tint.clamp(-100, 100),
            shadow_boost,
        }
    }

    fn is_neutral(&self) -> bool {
        self.exposure_q == 0
            && self.contrast == 0
            && self.saturation == 0
            && self.shadows == 0
            && self.highlights == 0
            && self.temperature == 0
            && self.tint == 0
            && !self.shadow_boost
    }

    fn to_adjust_params(&self) -> photo_domain::AdjustParams {
        photo_domain::AdjustParams {
            exposure: (self.exposure_q as f32) / 1000.0,
            contrast: self.contrast,
            saturation: self.saturation,
            shadows: self.shadows,
            highlights: self.highlights,
            temperature: self.temperature,
            tint: self.tint,
            crop: photo_domain::CropParams::default(),
        }
    }
}

/// 有界线程安全直方图缓存：支持负缓存（避免视频/坏图重复起线程）、在途去重与最新焦点代次裁剪。
struct HistogramCache {
    entries: pitta_imaging::BoundedLru<HistogramCacheKey, Option<Arc<photo_engine::histogram::HistogramData>>>,
    in_flight: HashSet<HistogramCacheKey>,
    desired_key: Option<HistogramCacheKey>,
    latest_seq: u64,
}

impl HistogramCache {
    fn new() -> Self {
        Self {
            entries: pitta_imaging::BoundedLru::new(HISTOGRAM_CACHE_CAPACITY),
            in_flight: HashSet::new(),
            desired_key: None,
            latest_seq: 0,
        }
    }
}

/// 自然尺寸缓存键（纯内存键，命中零磁盘 stat）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct DimensionCacheKey {
    path: String,
    file_size: Option<u64>,
}

/// 有界线程安全自然尺寸缓存：支持负缓存、在途去重与最新焦点裁剪。
struct DimensionCache {
    entries: pitta_imaging::BoundedLru<DimensionCacheKey, Option<(u32, u32)>>,
    in_flight: HashSet<DimensionCacheKey>,
    desired_key: Option<DimensionCacheKey>,
}

impl DimensionCache {
    fn new() -> Self {
        Self {
            entries: pitta_imaging::BoundedLru::new(DIMENSION_CACHE_CAPACITY),
            in_flight: HashSet::new(),
            desired_key: None,
        }
    }
}

thread_local! {
    /// 宿主进程内唯一的 StateStore，绑定在引擎线程。pitta-state 的 State 含 Cell/RefCell，
    /// 只在引擎线程访问。
    static STORE: RefCell<Option<Arc<StateStore>>> = const { RefCell::new(None) };
    /// 与当前引擎线程配对的跨线程唤醒中心（测试线程隔离）。
    static WAKE_HUB: RefCell<Option<Arc<EngineWakeHub>>> = const { RefCell::new(None) };
    /// 与当前引擎线程配对的 `shell_of()` 缩略图计数 O(1) 缓存。
    static THUMB_COUNT_CACHE: RefCell<ThumbCountCache> = const { RefCell::new(ThumbCountCache::new()) };
    /// 与当前引擎线程配对的有界直方图缓存（后台计算线程通过 Arc 写回）。
    static HISTOGRAM_CACHE: RefCell<Option<Arc<parking_lot::Mutex<HistogramCache>>>> = const { RefCell::new(None) };
    /// 与当前引擎线程配对的有界照片自然尺寸缓存（后台探测线程通过 Arc 写回）。
    static DIMENSION_CACHE: RefCell<Option<Arc<parking_lot::Mutex<DimensionCache>>>> = const { RefCell::new(None) };
}

/// 获取当前引擎线程的跨线程唤醒中心。
pub(crate) fn current_wake_hub() -> Arc<EngineWakeHub> {
    WAKE_HUB.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(|| Arc::new(EngineWakeHub::new()))
            .clone()
    })
}

/// 获取当前引擎线程的有界直方图缓存。
fn current_histogram_cache() -> Arc<parking_lot::Mutex<HistogramCache>> {
    HISTOGRAM_CACHE.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(|| Arc::new(parking_lot::Mutex::new(HistogramCache::new())))
            .clone()
    })
}

/// 获取当前引擎线程的有界自然尺寸缓存。
fn current_dimension_cache() -> Arc<parking_lot::Mutex<DimensionCache>> {
    DIMENSION_CACHE.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(|| Arc::new(parking_lot::Mutex::new(DimensionCache::new())))
            .clone()
    })
}

/// 使 `shell_of()` 的缩略图计数缓存失效（例如 `start_scan` 直接清空 `state.thumbs` 时调用）。
pub(crate) fn invalidate_thumb_count_cache() {
    THUMB_COUNT_CACHE.with(|slot| {
        slot.borrow_mut().key = None;
    });
}

/// 清空有界直方图缓存（例如 `TaskApi::rescan` 后避免磁盘文件替换导致旧缓存残留）。
pub(crate) fn clear_histogram_cache() {
    let cache = current_histogram_cache();
    let mut guard = cache.lock();
    guard.entries.clear();
    guard.desired_key = None;
    guard.latest_seq = guard.latest_seq.wrapping_add(1);
}

/// 清空有界自然尺寸缓存（例如 `TaskApi::rescan` 后避免文件替换导致旧尺寸残留）。
pub(crate) fn clear_dimension_cache() {
    let cache = current_dimension_cache();
    let mut guard = cache.lock();
    guard.entries.clear();
    guard.desired_key = None;
}

/// 判定当前是否运行在单元测试、`nsh test` 无头宿主进程（`nsh-app-*-test`）
/// 或显式指定 `PITTA_DISABLE_CONFIG_PERSIST=1`。
fn should_disable_config_persist() -> bool {
    if cfg!(test) {
        return true;
    }
    if std::env::var("PITTA_DISABLE_CONFIG_PERSIST")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        return true;
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase()))
        .is_some_and(|stem| stem.starts_with("nsh-app-") && stem.ends_with("-test"))
}

/// 在引擎线程上借用宿主 StateStore，首次调用时创建。
pub fn with_store<R>(f: impl FnOnce(&Arc<StateStore>) -> R) -> R {
    // 先克隆出 Arc 并释放 RefCell 借用，允许 f 内部再次调用 with_store。
    let store = STORE.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(|| {
                let mut state = if should_disable_config_persist() {
                    let mut s = State::with_config(
                        photo_config::AppConfig::default(),
                        None,
                        0,
                        Default::default(),
                    );
                    s.persist_config = false;
                    s.favorite_dirs.clear();
                    s.recent_dirs.clear();
                    s
                } else {
                    State::new()
                };
                state.image_manager = pitta_imaging::ImageManager::new(
                    pitta_tasks::scan::default_thumb_cache_dir(),
                );
                StateStore::new(state)
            })
            .clone()
    });
    f(&store)
}

/// 视图分片的快照：只带界面需要的计数与模式，不带照片清单。
#[derive(Debug, Clone, PartialEq)]
pub struct StateSnapshot {
    /// 当前目录的照片总数。
    pub items: usize,
    /// 当前视图模式名：`grid`、`preview` 或 `slideshow`。
    pub view_mode: &'static str,
    /// 当前选中的照片数。
    pub selected: usize,
    /// 管线输出的可见照片数。
    pub visible: usize,
    /// 全局提交序号。
    pub revision: Revision,
}

/// 把 ViewMode 转成稳定名称。
pub fn view_mode_name(mode: ViewMode) -> &'static str {
    match mode {
        ViewMode::Grid => "grid",
        ViewMode::Preview => "preview",
        ViewMode::Slideshow => "slideshow",
    }
}

/// 读取视图分片快照。
pub fn snapshot_of(store: &StateStore) -> StateSnapshot {
    let revision = store.commit_revision();
    store.read(|state| StateSnapshot {
        items: state.items.len(),
        view_mode: view_mode_name(state.view_mode),
        selected: state.selected_indices.len(),
        visible: state.display_order.len(),
        revision,
    })
}

/// 把结构转成 JSON 对象。
pub fn snapshot_json(snap: &StateSnapshot) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert("items".into(), JsonValue::from(snap.items as u64));
    out.insert("viewMode".into(), JsonValue::from(snap.view_mode));
    out.insert("selected".into(), JsonValue::from(snap.selected as u64));
    out.insert("visible".into(), JsonValue::from(snap.visible as u64));
    out.insert("revision".into(), JsonValue::from(snap.revision));
    JsonValue::Object(out)
}

/// 壳体快照：五区壳体需要的全部视图参数（字段表见模块注释）。
#[derive(Debug, Clone, PartialEq)]
pub struct ShellSnapshot {
    /// 当前视图模式。
    pub view_mode: &'static str,
    /// 当前目录照片总数。
    pub photo_count: usize,
    /// 当前选中的照片数。
    pub selected_count: usize,
    /// 是否有激活的筛选条件。
    pub has_active_filter: bool,
    /// 排序方式稳定标识。
    pub sort_by: String,
    /// 排序方向：`asc` 或 `desc`。
    pub sort_direction: &'static str,
    /// 网格列数。
    pub grid_columns: usize,
    /// 关灯模式档位。
    pub lights_out: &'static str,
    /// 状态栏消息；无消息时为 None。
    pub status_message: Option<String>,
    /// 全局提交序号。
    pub revision: Revision,
    /// 任务摘要（活动任务列表）。
    pub tasks: Vec<JsonValue>,
    /// 活动任务数量。
    pub task_count: usize,
    /// 当前目录；未打开时为 None。
    pub current_dir: Option<String>,
    /// 已生成缩略图的照片数（网格占位与进度展示用）。
    pub thumb_count: usize,
    /// 当前活动对话框；无对话框时为 None。
    pub active_dialog: Option<JsonValue>,
    /// 当前右键菜单状态；关闭时为 None。
    pub context_menu: Option<JsonValue>,
    /// 是否处于裁切模式。
    pub crop_mode: bool,
    /// 裁切草稿快照；非裁切模式时为 None。
    pub crop_draft: Option<JsonValue>,
    /// 当前外观与行为设置摘要。
    pub settings: JsonValue,
    /// 媒体类型筛选：`all` / `image` / `video` / `audio`。
    pub media_kind: &'static str,
    /// 快捷筛选：`all` / `pick` / `review` / `unrecognized`。
    pub quick_filter: &'static str,
    /// 堆叠模式：`none` / `by_file_name` / `by_time`。
    pub stack_mode: &'static str,
    /// 批量操作是否忽略筛选安全锁。
    pub batch_ignore_filter: bool,
    /// 当前搜索关键词。
    pub search_query: String,
    /// 是否存在可返回的浏览历史目录。
    pub can_go_back: bool,
    /// 是否可跳转到上级目录。
    pub can_go_up: bool,
    /// 是否显示主体识别框叠加层。
    pub show_bbox: bool,
    /// 是否显示对焦点叠加层。
    pub show_focus: bool,
    /// 是否显示高光/阴影溢出警告。
    pub show_clipping: bool,
    /// 是否开启阴影提亮查看辅助。
    pub shadow_boost: bool,
    /// 对焦峰值配置（`mode` / `color` / `sensitivity`）。
    pub focus_peaking_mode: &'static str,
    pub focus_peaking_color: &'static str,
    pub focus_peaking_sensitivity: &'static str,
    /// 当前目录是否位于可移动介质。
    pub removable_dir: bool,
    /// 可移动介质默认跳过 RAW。
    pub skip_raw_on_removable: bool,
    /// 双图对比模式是否开启。
    pub compare_mode: bool,
    /// 最低评分筛选（0 = 不限，1..=5 = >= N 星）。
    pub min_rating: u8,
    /// 语义检索栏是否展开。
    pub semantic_bar_open: bool,
    /// 是否处于预览框选识别模式。
    pub region_select_mode: bool,
    /// 当前是否正在执行后台框选识别。
    pub region_recognizing: bool,
    /// 当前选中的主体序号（无选中时为 None）。
    pub selected_subject_index: Option<u32>,
    /// 插件声明的预览叠加标注框列表。
    pub plugin_preview_overlays: Vec<JsonValue>,
    /// 是否启用客户端自绘标题栏。
    pub client_title_bar: bool,
    /// 当前物种筛选名（空表示不限）。
    pub active_species_filter: Option<String>,
    /// 当前目录未识别照片数量。
    pub unrecognized_count: usize,
    /// 当前地点筛选名（空表示不限）。
    pub active_location_filter: Option<String>,
    /// 当前预览缩放倍率。
    pub preview_zoom: f64,
    /// 当前预览平移偏移 `[x, y]`。
    pub preview_pan: [f64; 2],
    /// 待确认的插件回收站请求（`{ pluginId, pluginName, paths }`）。
    pub pending_plugin_trash: Option<JsonValue>,
    /// 当前选中照片前 6 个文件名（供删除/重命名确认弹窗预览）。
    pub selected_filenames: Vec<String>,
    /// 幻灯片是否处于暂停态。
    pub slideshow_paused: bool,
    /// 当前格式筛选：`all` / `jpeg` / `raw`。
    pub format_filter: &'static str,
    /// 当前旗标筛选：`all` / `pick` / `reject` / `unflagged`。
    pub flag_filter: &'static str,
    /// 当前色标筛选：`all` / `red` / `yellow` / `green` / `blue` / `purple`。
    pub color_filter: &'static str,
    /// 当前识别状态筛选：`all` / `confirmed` / `needs_review` / `unrecognized`。
    pub recognition_filter: &'static str,
    /// 当前是否正在执行 AI 图像降噪。
    pub denoising: bool,
    /// 当前 AI 降噪进度（0.0..=1.0）；未知总块数时为 None。
    pub denoise_progress: Option<f64>,
    /// 当前是否有可用的 AI 降噪预览帧。
    pub has_denoised_preview: bool,
    /// 是否启用了 AI 图像降噪插件。
    pub has_denoiser_plugin: bool,
    /// 是否启用了 AI 超分插件。
    pub has_upscaler_plugin: bool,
    /// 当前激活的语义检索芯片 ID 列表（snake_case）。
    pub semantic_chips: Vec<&'static str>,
    /// 当前目录已缓存的 BioCLIP 语义向量数。
    pub embedding_count: usize,
    /// 当前是否正在提取 BioCLIP 语义向量。
    pub extracting_embeddings: bool,
    /// 是否处于相似画面检索模式。
    pub similarity_active: bool,
    /// 相似画面检索参考图显示名。
    pub similarity_ref_name: Option<String>,
    /// 相似画面检索阈值（0.0..=1.0）。
    pub similarity_threshold: f64,
    /// 是否启用了视觉向量编码插件。
    pub has_embedder_plugin: bool,
    /// 已保存的调色预设列表。
    pub adjust_presets: Vec<JsonValue>,
    /// 已保存的导出预设列表。
    pub export_presets: Vec<JsonValue>,
    /// 运行日志目录路径。
    pub log_dir: String,
    /// 是否启用了 BioCLIP 零样本分类器插件。
    pub has_bioclip_classifier: bool,
}

/// 把排序方向转成稳定名称。
pub fn sort_direction_name(direction: photo_domain::SortDirection) -> &'static str {
    match direction {
        photo_domain::SortDirection::Ascending => "asc",
        photo_domain::SortDirection::Descending => "desc",
    }
}

/// 把关灯档位转成稳定名称。
pub fn lights_out_name(mode: LightsOutMode) -> &'static str {
    match mode {
        LightsOutMode::Off => "off",
        LightsOutMode::Dim => "dim",
        LightsOutMode::Blackout => "blackout",
    }
}

/// 把筛选条件中的媒体类型转成稳定名称。
pub fn media_kind_filter_name(kind: Option<photo_domain::MediaKind>) -> &'static str {
    match kind {
        None => "all",
        Some(photo_domain::MediaKind::Image) => "image",
        Some(photo_domain::MediaKind::Video) => "video",
        Some(photo_domain::MediaKind::Audio) => "audio",
    }
}

/// 把当前筛选条件推导为快捷筛选稳定名称。
pub fn quick_filter_name(criteria: &pitta_model::filter::FilterCriteria) -> &'static str {
    if criteria.flag_filter == Some(photo_domain::Flag::Pick) {
        "pick"
    } else if matches!(
        criteria.recognition_filter,
        photo_domain::RecognitionFilter::NeedsReview
            | photo_domain::RecognitionFilter::NeedsReviewSubject
    ) {
        "review"
    } else if criteria.recognition_filter == photo_domain::RecognitionFilter::Unrecognized {
        "unrecognized"
    } else {
        "all"
    }
}

/// 把堆叠模式转成稳定名称。
pub fn stack_mode_name(mode: StackMode) -> &'static str {
    match mode {
        StackMode::None => "none",
        StackMode::ByFileName => "by_file_name",
        StackMode::ByTime => "by_time",
    }
}

/// 对焦峰值模式稳定名称。
pub fn focus_peaking_mode_name(mode: photo_engine::peaking::FocusPeakingMode) -> &'static str {
    match mode {
        photo_engine::peaking::FocusPeakingMode::Off => "off",
        photo_engine::peaking::FocusPeakingMode::Details => "details",
        photo_engine::peaking::FocusPeakingMode::Edge => "edge",
    }
}

/// 对焦峰值高亮色稳定名称。
pub fn focus_peaking_color_name(color: photo_engine::peaking::FocusPeakingColor) -> &'static str {
    match color {
        photo_engine::peaking::FocusPeakingColor::Green => "green",
        photo_engine::peaking::FocusPeakingColor::Red => "red",
        photo_engine::peaking::FocusPeakingColor::Cyan => "cyan",
    }
}

/// 对焦峰值灵敏度三档稳定名称（与 `FocusPeakingConfig::sensitivity_label` 分界一致）。
pub fn focus_peaking_sensitivity_name(sensitivity: f32) -> &'static str {
    let s = if sensitivity.is_finite() {
        sensitivity.clamp(0.0, 1.0)
    } else {
        photo_engine::peaking::DEFAULT_PEAKING_SENSITIVITY
    };
    if s < 0.34 {
        "low"
    } else if s > 0.66 {
        "high"
    } else {
        "medium"
    }
}

/// O(1) 读取当前目录已生成缩略图计数：仅在库修订号、清单或缩略图缓存变化时重算。
fn cached_thumb_count(store: &StateStore, state: &State) -> usize {
    if state.items.is_empty() || state.thumbs.is_empty() {
        return 0;
    }
    let first = &state.items[0];
    let first_item_has_thumb = state
        .cached_thumb_path(
            &first.primary_path,
            first.file_size,
            pitta_imaging::THUMB_SIZE_GRID,
        )
        .is_some();
    let key = ThumbCountCacheKey {
        store_ptr: store as *const StateStore as usize,
        library_rev: store.revision(RevisionDomain::Library),
        items_ptr: state.items.as_ptr() as usize,
        items_len: state.items.len(),
        thumbs_len: state.thumbs.len(),
        current_dir: state.current_dir.clone(),
        first_item_has_thumb,
    };
    THUMB_COUNT_CACHE.with(|slot| {
        let mut cache = slot.borrow_mut();
        if cache.key.as_ref() == Some(&key) {
            return cache.count;
        }
        let count = state
            .items
            .iter()
            .filter(|m| {
                state
                    .cached_thumb_path(
                        &m.primary_path,
                        m.file_size,
                        pitta_imaging::THUMB_SIZE_GRID,
                    )
                    .is_some()
            })
            .count();
        cache.key = Some(key);
        cache.count = count;
        #[cfg(test)]
        {
            cache.scan_count += 1;
        }
        count
    })
}

/// 读取壳体快照：外壳全部视图参数。
pub fn shell_of(store: &StateStore) -> ShellSnapshot {
    let revision = store.commit_revision();
    let mut tasks = Vec::new();
    tasks::with_service(|service| {
        for snap in service.board().active_snapshots() {
            tasks.push(task_json(&snap));
        }
    });
    let task_count = tasks.len();
    store.read(|state| ShellSnapshot {
        view_mode: view_mode_name(state.view_mode),
        photo_count: state.items.len(),
        selected_count: state.selected_indices.len(),
        has_active_filter: pitta_model::has_active_filters(&state.criteria),
        sort_by: state.sort_by.as_str().to_owned(),
        sort_direction: sort_direction_name(state.sort_direction),
        grid_columns: state.grid_columns,
        lights_out: lights_out_name(state.lights_out),
        status_message: state
            .status_message
            .as_ref()
            .map(|(text, _)| text.clone()),
        revision,
        tasks: tasks.clone(),
        task_count,
        current_dir: state
            .current_dir
            .as_ref()
            .map(|p| p.to_string_lossy().to_string()),
        thumb_count: cached_thumb_count(store, state),
        active_dialog: state.active_dialog.as_ref().map(dialog_json),
        context_menu: context_menu_json(state),
        crop_mode: state.crop_mode,
        crop_draft: crop_draft_json(state),
        settings: settings_json(state),
        media_kind: media_kind_filter_name(state.criteria.media_kind),
        quick_filter: quick_filter_name(&state.criteria),
        stack_mode: stack_mode_name(state.config().stack_mode),
        batch_ignore_filter: state.batch_ignore_filter,
        search_query: state.criteria.search_query.clone(),
        can_go_back: state.can_go_back(),
        can_go_up: state.can_go_up(),
        show_bbox: state.show_bbox,
        show_focus: state.show_focus,
        show_clipping: state.show_clipping,
        shadow_boost: state.preview_shadow_boost,
        focus_peaking_mode: focus_peaking_mode_name(state.preview_peaking.mode),
        focus_peaking_color: focus_peaking_color_name(state.preview_peaking.color),
        focus_peaking_sensitivity: focus_peaking_sensitivity_name(state.preview_peaking.sensitivity),
        removable_dir: state.is_current_dir_removable(),
        skip_raw_on_removable: state.config().skip_raw_on_removable,
        compare_mode: state.compare_mode,
        min_rating: state.criteria.min_rating.map(|r| r as u8).unwrap_or(0),
        semantic_bar_open: state.semantic_bar_expanded,
        region_select_mode: state.region_select,
        region_recognizing: state.region_recognizing,
        selected_subject_index: state.selected_subject_index,
        plugin_preview_overlays: plugin_preview_overlays_json(state),
        client_title_bar: state.client_title_bar,
        active_species_filter: state.active_species_filter().map(str::to_owned),
        active_location_filter: state.active_location_filter.clone(),
        unrecognized_count: state.smart_counts().3,
        preview_zoom: state.preview_zoom,
        preview_pan: [state.preview_pan.0, state.preview_pan.1],
        pending_plugin_trash: pending_plugin_trash_json(state),
        selected_filenames: selected_filenames_preview(state),
        slideshow_paused: state.slideshow_paused,
        format_filter: format_filter_name(state.criteria.format_filter.as_ref()),
        flag_filter: flag_filter_name(&state.criteria),
        color_filter: color_filter_name(state.criteria.color_label),
        recognition_filter: recognition_filter_name(state.criteria.recognition_filter),
        denoising: state.is_denoising,
        denoise_progress: if state.denoise_total_tiles > 0 {
            Some(
                (state.denoise_done_tiles as f64 / state.denoise_total_tiles as f64)
                    .clamp(0.0, 1.0),
            )
        } else {
            None
        },
        has_denoised_preview: state.denoised_preview.is_some(),
        has_denoiser_plugin: state.plugin_capabilities.has_image_denoisers
            || state
                .plugin_capabilities
                .has_point(photo_plugin::ExtensionPointId::EnhanceDenoiser),
        has_upscaler_plugin: state
            .plugin_capabilities
            .has_point(photo_plugin::ExtensionPointId::EnhanceUpscaler),
        semantic_chips: state
            .semantic_chips
            .iter()
            .copied()
            .map(semantic_chip_id)
            .collect(),
        embedding_count: state.photo_embeddings.len(),
        extracting_embeddings: state.is_extracting_embeddings,
        similarity_active: state.similarity_target.is_some(),
        similarity_ref_name: state
            .similarity_target
            .as_ref()
            .map(|t| t.display_name.clone()),
        similarity_threshold: state
            .similarity_target
            .as_ref()
            .map(|t| t.threshold as f64)
            .unwrap_or(photo_engine::semantic_search::DEFAULT_SIMILARITY_THRESHOLD as f64),
        has_embedder_plugin: state
            .plugin_capabilities
            .has_point(photo_plugin::ExtensionPointId::RecognizeVisualEmbedder),
        adjust_presets: adjust_presets_json(state),
        export_presets: export_presets_json(state),
        log_dir: current_log_dir_string(),
        has_bioclip_classifier: state
            .plugin_capabilities
            .has_point(photo_plugin::ExtensionPointId::RecognizeTaxonIndex)
            || state
                .plugin_capabilities
                .has_point(photo_plugin::ExtensionPointId::RecognizeClassifier)
            || crate::plugins::is_plugin_enabled("pitta.classifier.bioclip25"),
    })
}

fn semantic_chip_id(chip: photo_engine::semantic_search::SemanticChip) -> &'static str {
    use photo_engine::semantic_search::SemanticChip;
    match chip {
        SemanticChip::InFlight => "in_flight",
        SemanticChip::Flock => "flock",
        SemanticChip::SharpFocus => "sharp_focus",
        SemanticChip::TelephotoCloseUp => "telephoto_close_up",
        SemanticChip::WideHabitat => "wide_habitat",
        SemanticChip::Backlit => "backlit",
        SemanticChip::FeedingNesting => "feeding_nesting",
        SemanticChip::WaterWetland => "water_wetland",
    }
}

fn adjust_presets_json(state: &State) -> Vec<JsonValue> {
    state
        .config()
        .adjust_presets
        .iter()
        .map(|p| {
            let mut obj = serde_json::Map::new();
            obj.insert("name".into(), JsonValue::from(p.name.as_str()));
            obj.insert("exposure".into(), JsonValue::from(p.exposure as f64));
            obj.insert("contrast".into(), JsonValue::from(p.contrast));
            obj.insert("saturation".into(), JsonValue::from(p.saturation));
            obj.insert("shadows".into(), JsonValue::from(p.shadows));
            obj.insert("highlights".into(), JsonValue::from(p.highlights));
            obj.insert("temperature".into(), JsonValue::from(p.temperature));
            obj.insert("tint".into(), JsonValue::from(p.tint));
            JsonValue::Object(obj)
        })
        .collect()
}

fn export_presets_json(state: &State) -> Vec<JsonValue> {
    state
        .config()
        .export_presets
        .iter()
        .map(|p| {
            let mut obj = serde_json::Map::new();
            obj.insert("name".into(), JsonValue::from(p.name.as_str()));
            obj.insert(
                "longEdge".into(),
                match p.long_edge {
                    Some(v) => JsonValue::from(v as u64),
                    None => JsonValue::Null,
                },
            );
            obj.insert("quality".into(), JsonValue::from(p.quality as u64));
            obj.insert("template".into(), JsonValue::from(p.template.as_str()));
            JsonValue::Object(obj)
        })
        .collect()
}

fn current_log_dir_string() -> String {
    pitta_state::state::global_db_dir()
        .map(|d| d.join("logs").to_string_lossy().to_string())
        .unwrap_or_default()
}

fn format_filter_name(fmt: Option<&photo_domain::ImageFormat>) -> &'static str {
    match fmt {
        Some(photo_domain::ImageFormat::Jpeg) => "jpeg",
        Some(photo_domain::ImageFormat::Raw(_)) => "raw",
        Some(photo_domain::ImageFormat::Png) => "png",
        Some(photo_domain::ImageFormat::WebP) => "webp",
        Some(photo_domain::ImageFormat::Tiff) => "tiff",
        Some(photo_domain::ImageFormat::Heif) => "heif",
        _ => "all",
    }
}

fn flag_filter_name(criteria: &pitta_model::filter::FilterCriteria) -> &'static str {
    if criteria.unflagged_filter {
        "unflagged"
    } else {
        match criteria.flag_filter {
            Some(photo_domain::Flag::Pick) => "pick",
            Some(photo_domain::Flag::Reject) => "reject",
            None => "all",
        }
    }
}

fn color_filter_name(color: Option<photo_domain::ColorLabel>) -> &'static str {
    match color {
        Some(photo_domain::ColorLabel::Red) => "red",
        Some(photo_domain::ColorLabel::Yellow) => "yellow",
        Some(photo_domain::ColorLabel::Green) => "green",
        Some(photo_domain::ColorLabel::Blue) => "blue",
        Some(photo_domain::ColorLabel::Purple) => "purple",
        _ => "all",
    }
}

fn recognition_filter_name(filter: photo_domain::RecognitionFilter) -> &'static str {
    match filter {
        photo_domain::RecognitionFilter::Confirmed => "confirmed",
        photo_domain::RecognitionFilter::NeedsReview
        | photo_domain::RecognitionFilter::NeedsReviewSubject => "needs_review",
        photo_domain::RecognitionFilter::Unrecognized
        | photo_domain::RecognitionFilter::NotRecognized => "unrecognized",
        photo_domain::RecognitionFilter::All => "all",
    }
}

/// 抽取选中照片前 6 个文件名（供确认弹窗预览）。
fn selected_filenames_preview(state: &State) -> Vec<String> {
    state
        .selected_indices
        .iter()
        .take(6)
        .filter_map(|&idx| state.items.get(idx))
        .map(|meta| {
            std::path::Path::new(&meta.primary_path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| meta.base_name.clone())
        })
        .collect()
}

/// 序列化插件通过 `HostEffect::SetPreviewOverlay` 声明的预览叠加标注框。
fn plugin_preview_overlays_json(state: &State) -> Vec<JsonValue> {
    let (plugin_id, slot_id) = match state.plugin_preview_overlay_source.as_ref() {
        Some((pid, sid)) => (
            (!pid.trim().is_empty()).then_some(pid.as_str()),
            (!sid.trim().is_empty()).then_some(sid.as_str()),
        ),
        None => (None, None),
    };
    state
        .plugin_preview_overlays
        .iter()
        .filter_map(|item| {
            let b = item.bbox;
            if !(b.x1.is_finite()
                && b.y1.is_finite()
                && b.x2.is_finite()
                && b.y2.is_finite())
            {
                return None;
            }
            let x1 = b.x1.min(b.x2).clamp(0.0, 1.0);
            let y1 = b.y1.min(b.y2).clamp(0.0, 1.0);
            let x2 = b.x1.max(b.x2).clamp(0.0, 1.0);
            let y2 = b.y1.max(b.y2).clamp(0.0, 1.0);
            if x2 <= x1 || y2 <= y1 {
                return None;
            }
            let mut bbox = serde_json::Map::new();
            bbox.insert("x1".into(), JsonValue::from(x1 as f64));
            bbox.insert("y1".into(), JsonValue::from(y1 as f64));
            bbox.insert("x2".into(), JsonValue::from(x2 as f64));
            bbox.insert("y2".into(), JsonValue::from(y2 as f64));

            let context_actions: Vec<JsonValue> = item
                .context_actions
                .iter()
                .map(|act| {
                    let mut a = serde_json::Map::new();
                    a.insert("id".into(), JsonValue::from(act.id.as_str()));
                    a.insert("label".into(), JsonValue::from(act.label.as_str()));
                    JsonValue::Object(a)
                })
                .collect();

            let mut obj = serde_json::Map::new();
            if let Some(id) = item.id.as_deref() {
                obj.insert("id".into(), JsonValue::from(id));
            }
            obj.insert("bbox".into(), JsonValue::Object(bbox));
            obj.insert("label".into(), JsonValue::from(item.label.as_str()));
            obj.insert("confidence".into(), opt_f64(item.confidence.map(f64::from)));
            obj.insert(
                "clickableAction".into(),
                opt_nonempty_str(item.clickable_action.as_deref()),
            );
            obj.insert("contextActions".into(), JsonValue::Array(context_actions));
            obj.insert(
                "pluginId".into(),
                match plugin_id {
                    Some(pid) => JsonValue::from(pid),
                    None => JsonValue::Null,
                },
            );
            obj.insert(
                "slotId".into(),
                match slot_id {
                    Some(sid) => JsonValue::from(sid),
                    None => JsonValue::Null,
                },
            );
            Some(JsonValue::Object(obj))
        })
        .collect()
}

/// 序列化待确认的插件回收站请求。
fn pending_plugin_trash_json(state: &State) -> Option<JsonValue> {
    let pending = state.pending_plugin_trash.as_ref()?;
    let mut out = serde_json::Map::new();
    out.insert("pluginId".into(), JsonValue::from(pending.plugin_id.as_str()));
    out.insert(
        "pluginName".into(),
        JsonValue::from(pending.plugin_name.as_str()),
    );
    out.insert(
        "paths".into(),
        JsonValue::Array(
            pending
                .paths
                .iter()
                .map(|p| JsonValue::from(p.to_string_lossy().as_ref()))
                .collect(),
        ),
    );
    Some(JsonValue::Object(out))
}

/// 把壳体快照转成 JSON 对象。
pub fn shell_json(shell: &ShellSnapshot) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert("viewMode".into(), JsonValue::from(shell.view_mode));
    out.insert("photoCount".into(), JsonValue::from(shell.photo_count as u64));
    out.insert(
        "selectedCount".into(),
        JsonValue::from(shell.selected_count as u64),
    );
    out.insert(
        "unrecognizedCount".into(),
        JsonValue::from(shell.unrecognized_count as u64),
    );
    out.insert(
        "hasActiveFilter".into(),
        JsonValue::from(shell.has_active_filter),
    );
    out.insert("sortBy".into(), JsonValue::from(shell.sort_by.as_str()));
    out.insert("sortDirection".into(), JsonValue::from(shell.sort_direction));
    out.insert("gridColumns".into(), JsonValue::from(shell.grid_columns as u64));
    out.insert("lightsOut".into(), JsonValue::from(shell.lights_out));
    out.insert(
        "statusMessage".into(),
        match &shell.status_message {
            Some(text) => JsonValue::from(text.as_str()),
            None => JsonValue::Null,
        },
    );
    out.insert("revision".into(), JsonValue::from(shell.revision));
    out.insert(
        "currentDir".into(),
        match &shell.current_dir {
            Some(dir) => JsonValue::from(dir.as_str()),
            None => JsonValue::Null,
        },
    );
    out.insert("thumbCount".into(), JsonValue::from(shell.thumb_count as u64));
    out.insert(
        "activeDialog".into(),
        match &shell.active_dialog {
            Some(dialog) => dialog.clone(),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "contextMenu".into(),
        match &shell.context_menu {
            Some(menu) => menu.clone(),
            None => JsonValue::Null,
        },
    );
    out.insert("cropMode".into(), JsonValue::from(shell.crop_mode));
    out.insert(
        "cropDraft".into(),
        match &shell.crop_draft {
            Some(draft) => draft.clone(),
            None => JsonValue::Null,
        },
    );
    out.insert("settings".into(), shell.settings.clone());
    out.insert("mediaKind".into(), JsonValue::from(shell.media_kind));
    out.insert("quickFilter".into(), JsonValue::from(shell.quick_filter));
    out.insert("stackMode".into(), JsonValue::from(shell.stack_mode));
    out.insert(
        "batchIgnoreFilter".into(),
        JsonValue::from(shell.batch_ignore_filter),
    );
    out.insert("searchQuery".into(), JsonValue::from(shell.search_query.as_str()));
    out.insert("canGoBack".into(), JsonValue::from(shell.can_go_back));
    out.insert("canGoUp".into(), JsonValue::from(shell.can_go_up));
    out.insert("showBbox".into(), JsonValue::from(shell.show_bbox));
    out.insert("showFocus".into(), JsonValue::from(shell.show_focus));
    out.insert("showClipping".into(), JsonValue::from(shell.show_clipping));
    out.insert("shadowBoost".into(), JsonValue::from(shell.shadow_boost));
    let mut fp = serde_json::Map::new();
    fp.insert("mode".into(), JsonValue::from(shell.focus_peaking_mode));
    fp.insert("color".into(), JsonValue::from(shell.focus_peaking_color));
    fp.insert(
        "sensitivity".into(),
        JsonValue::from(shell.focus_peaking_sensitivity),
    );
    out.insert("focusPeaking".into(), JsonValue::Object(fp));
    out.insert("removableDir".into(), JsonValue::from(shell.removable_dir));
    out.insert(
        "skipRawOnRemovable".into(),
        JsonValue::from(shell.skip_raw_on_removable),
    );
    out.insert("compareMode".into(), JsonValue::from(shell.compare_mode));
    out.insert("minRating".into(), JsonValue::from(shell.min_rating as u64));
    out.insert("semanticBarOpen".into(), JsonValue::from(shell.semantic_bar_open));
    out.insert("regionSelectMode".into(), JsonValue::from(shell.region_select_mode));
    out.insert("regionRecognizing".into(), JsonValue::from(shell.region_recognizing));
    out.insert(
        "selectedSubjectIndex".into(),
        match shell.selected_subject_index {
            Some(idx) => JsonValue::from(idx as u64),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "pluginPreviewOverlays".into(),
        JsonValue::Array(shell.plugin_preview_overlays.clone()),
    );
    out.insert("clientTitleBar".into(), JsonValue::from(shell.client_title_bar));
    out.insert(
        "activeSpeciesFilter".into(),
        match &shell.active_species_filter {
            Some(s) => JsonValue::from(s.as_str()),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "activeLocationFilter".into(),
        match &shell.active_location_filter {
            Some(s) => JsonValue::from(s.as_str()),
            None => JsonValue::Null,
        },
    );
    out.insert("previewZoom".into(), JsonValue::from(shell.preview_zoom));
    out.insert(
        "previewPan".into(),
        JsonValue::Array(vec![
            JsonValue::from(shell.preview_pan[0]),
            JsonValue::from(shell.preview_pan[1]),
        ]),
    );
    out.insert(
        "pendingPluginTrash".into(),
        match &shell.pending_plugin_trash {
            Some(val) => val.clone(),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "selectedFilenames".into(),
        JsonValue::Array(
            shell
                .selected_filenames
                .iter()
                .map(|s| JsonValue::from(s.as_str()))
                .collect(),
        ),
    );
    out.insert("slideshowPaused".into(), JsonValue::from(shell.slideshow_paused));
    out.insert("formatFilter".into(), JsonValue::from(shell.format_filter));
    out.insert("flagFilter".into(), JsonValue::from(shell.flag_filter));
    out.insert("colorFilter".into(), JsonValue::from(shell.color_filter));
    out.insert(
        "recognitionFilter".into(),
        JsonValue::from(shell.recognition_filter),
    );
    out.insert("denoising".into(), JsonValue::from(shell.denoising));
    out.insert(
        "denoiseProgress".into(),
        match shell.denoise_progress {
            Some(v) => JsonValue::from(v),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "hasDenoisedPreview".into(),
        JsonValue::from(shell.has_denoised_preview),
    );
    out.insert(
        "hasDenoiserPlugin".into(),
        JsonValue::from(shell.has_denoiser_plugin),
    );
    out.insert(
        "hasUpscalerPlugin".into(),
        JsonValue::from(shell.has_upscaler_plugin),
    );
    out.insert(
        "semanticChips".into(),
        JsonValue::Array(
            shell
                .semantic_chips
                .iter()
                .map(|s| JsonValue::from(*s))
                .collect(),
        ),
    );
    out.insert(
        "embeddingCount".into(),
        JsonValue::from(shell.embedding_count as u64),
    );
    out.insert(
        "extractingEmbeddings".into(),
        JsonValue::from(shell.extracting_embeddings),
    );
    out.insert(
        "similarityActive".into(),
        JsonValue::from(shell.similarity_active),
    );
    out.insert(
        "similarityRefName".into(),
        match &shell.similarity_ref_name {
            Some(s) => JsonValue::from(s.as_str()),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "similarityThreshold".into(),
        JsonValue::from(shell.similarity_threshold),
    );
    out.insert(
        "hasEmbedderPlugin".into(),
        JsonValue::from(shell.has_embedder_plugin),
    );
    out.insert(
        "adjustPresets".into(),
        JsonValue::Array(shell.adjust_presets.clone()),
    );
    out.insert(
        "exportPresets".into(),
        JsonValue::Array(shell.export_presets.clone()),
    );
    out.insert("logDir".into(), JsonValue::from(shell.log_dir.as_str()));
    out.insert(
        "hasBioclipClassifier".into(),
        JsonValue::from(shell.has_bioclip_classifier),
    );
    let mut task_obj = serde_json::Map::new();
    task_obj.insert("active".into(), JsonValue::Array(shell.tasks.clone()));
    task_obj.insert("count".into(), JsonValue::from(shell.task_count as u64));
    out.insert("tasks".into(), JsonValue::Object(task_obj));
    JsonValue::Object(out)
}

/// 宿主状态桥。
///
/// 读写宿主内唯一的 pitta-state 实例：读取视图分片与壳体快照，把用户命令分发给状态机，
/// 并读取修订号。
#[module]
pub struct StateApi;

#[module]
impl StateApi {
    /// 读取视图分片快照：照片数量、视图模式、选中数、可见数与修订号。
    pub fn snapshot() -> JsonValue {
        with_store(|store| snapshot_json(&snapshot_of(store)))
    }

    /// 读取壳体快照：视图模式、照片与选中计数、激活筛选、排序、列数、关灯模式、状态栏消息与任务摘要。
    pub fn shell() -> JsonValue {
        with_store(|store| shell_json(&shell_of(store)))
    }

    /// 读取照片清单的一页：参数 offset、limit，返回 `{ items, total, offset, limit }`。
    /// 每项字段：index、name、path、size、rating、flag、colorLabel、isVideo、stackKey、stackActive、stackSize、thumb。
    pub fn items(offset: f64, limit: f64) -> JsonValue {
        with_store(|store| {
            let offset = offset.max(0.0) as usize;
            let limit = limit.max(0.0) as usize;
            store.read(|state| items_json(state, offset, limit))
        })
    }

    /// 读取预览胶片条的一页：始终按平铺 `display_order` 输出（不随 `stack_mode` 折叠），
    /// 并以 `active_index`（`< 0` 表示无选中）在 `display_order` 中的位置为中心开窗。
    pub fn filmstrip_items(active_index: f64, limit: f64) -> JsonValue {
        with_store(|store| {
            let active = if active_index.is_finite() && active_index >= 0.0 {
                Some(active_index as usize)
            } else {
                None
            };
            let limit = if limit.is_finite() && limit > 0.0 {
                limit as usize
            } else {
                0
            };
            store.read(|state| filmstrip_items_json(state, active, limit))
        })
    }

    /// 读取某张照片的缩略图绝对文件路径（零拷贝、零 Base64、O(1) 内存查询）；未生成时返回 `null`。
    pub fn thumbnail_path(index: f64) -> JsonValue {
        with_store(|store| {
            store.read(|state| thumbnail_path_json(state, index.max(0.0) as usize))
        })
    }

    /// 读取某张照片的缩略图 data URI（`data:image/jpeg;base64,...`）；未生成时返回 `null`。
    pub fn thumbnail(index: f64) -> JsonValue {
        with_store(|store| {
            store.read(|state| thumbnail_json(state, index.max(0.0) as usize))
        })
    }

    /// 读取活动任务快照：`{ active: [...] }`。
    pub fn tasks() -> JsonValue {
        tasks::TaskApi::tasks()
    }

    /// 读取左栏目录数据：`{ currentDir, subdirs, favorites, recents, removableDrives, smartCounts }`。
    pub fn directories() -> JsonValue {
        with_store(|store| store.read(|state| directories_json(state)))
    }

    /// 枚举指定目录的直接可见子目录（跳过 `.` 前缀隐藏目录如 `.pt`，按名称大小写不敏感排序）：
    /// `{ ok: true, path, subdirs: [{ name, path, hasSubdirs }] }`；不可读或非目录时返回 `{ ok: false, subdirs: [] }`。
    pub fn list_subdirs(path: String) -> JsonValue {
        list_subdirs_json(&path)
    }

    /// 读取当前照片导入配置：`{ lastDestination, recentDestinations, mode, subdirRule, nameTemplate, skipDuplicates, pairRawAndXmp, recursive, autoOpenDestination, autoRecognize }`。
    pub fn import_config() -> JsonValue {
        with_store(|store| store.read(|state| import_config_json(state.config())))
    }

    /// 读取第一张选中照片的信息：`{ index, name, path, size, rating, flag, colorLabel, isVideo }`；没有选中时为 `null`。
    pub fn selection_info() -> JsonValue {
        with_store(|store| store.read(|state| selection_info_json(state)))
    }

    /// 读取调整参数原始数值：`{ exposure, contrast, saturation, shadows, highlights, temperature, tint, crop }`。
    pub fn adjust() -> JsonValue {
        with_store(|store| {
            store.apply(|state| {
                state.sync_adjustments_to_primary();
                (adjust_json(state), pitta_state::Applied::none())
            })
        })
    }

    /// 按索引只读读取单张照片的调色与裁切参数（不修改当前选中态，供双图对比模式左右窗格独立渲染）。
    pub fn item_adjust(index: f64) -> JsonValue {
        if !index.is_finite() || index < 0.0 {
            return JsonValue::Null;
        }
        with_store(|store| store.read(|state| item_adjust_json(state, index as usize)))
    }

    /// 生成当前配置（强调色与字体）对应的 nsh `theme.json` 字符串。
    pub fn theme_json() -> String {
        with_store(|store| store.read(theme_json_of))
    }

    /// 生成当前配置对应的 nsh `theme.json` 字符串；当强调色为 `"system"` 时使用宿主桌面系统上报的 `system_seed`（缺省回退林苔绿）。
    pub fn theme_json_for(system_seed: String) -> String {
        with_store(|store| store.read(|state| theme_json_for_of(state, Some(system_seed.as_str()))))
    }

    /// 读取当前选中/焦点照片的 256 bin 直方图：`{ r, g, b, luma }`；无照片或不可读时返回 `null`。
    pub fn histogram() -> JsonValue {
        with_store(|store| store.read(|state| histogram_json(state)))
    }

    /// 物种名录：按已识别的物种名聚合当前清单，count 降序。
    pub fn species() -> JsonValue {
        with_store(|store| store.read(|state| species_json(state)))
    }

    /// 足迹点位：有 GPS 的照片按约 1 公里网格聚合，count 降序。
    pub fn footprint() -> JsonValue {
        with_store(|store| store.read(|state| footprint_json(state)))
    }

    /// 按行政区划代码读取离线 DataV 矢量地图几何与墨卡托投影参数（默认 `100000` 全国）。
    pub fn map_region(adcode: String) -> JsonValue {
        crate::map_assets::map_region_json(&adcode)
    }

    /// 异步拉取并本地缓存地图瓦片（`road` 道路区块 / `terrain` 地形地貌），返回本地文件路径。
    pub async fn map_tile(layer: String, z: f64, x: f64, y: f64) -> JsonValue {
        let zi = z.floor() as i32;
        let xi = x.floor() as i32;
        let yi = y.floor() as i32;
        crate::quick_identify::run_off_thread(move || {
            crate::map_assets::map_tile_blocking(&layer, zi, xi, yi)
        })
        .await
    }

    /// 五维观鸟统计（总览）：已确认生涯种数、待核验新鸟种数、今年新增、总天数/地点数等。
    pub fn birding_overview() -> JsonValue {
        with_store(|store| store.read(crate::birding_stats::birding_overview_json))
    }

    /// 五维观鸟统计（待核验与已排除）：待核验卡片列表（1 主图 + 最多 3 小图）+ 已排除折叠列表。
    pub fn birding_pending() -> JsonValue {
        with_store(|store| store.read(crate::birding_stats::birding_pending_json))
    }

    /// 五维观鸟统计（已确认生涯鸟种列表）。
    pub fn birding_confirmed() -> JsonValue {
        with_store(|store| store.read(crate::birding_stats::birding_confirmed_json))
    }

    /// 五维观鸟统计（单物种详情）：按 `(day, place)` 聚合的观鸟记录列表及生效中记录级纠偏。
    pub fn birding_species_detail(species_key: String) -> JsonValue {
        with_store(|store| {
            store.read(|state| crate::birding_stats::birding_species_detail_json(state, &species_key))
        })
    }

    /// 五维观鸟统计（时间）：按年份返回 1-12 月每月新增个人新种数及当月新种明细（`year <= 0` 取当前/最新年份）。
    pub fn birding_timeline(year: f64) -> JsonValue {
        let y = if year.is_finite() && year > 0.0 {
            year.round() as i32
        } else {
            0
        };
        with_store(|store| store.read(|state| crate::birding_stats::birding_timeline_json(state, y)))
    }

    /// 五维观鸟统计（地区）：国家 -> 省份下钻及该地所见已确认鸟种列表（不筛传空串）。
    pub fn birding_regions(country: String, province: String) -> JsonValue {
        with_store(|store| {
            store.read(|state| {
                crate::birding_stats::birding_regions_json(state, &country, &province)
            })
        })
    }

    /// 三层核验决策写入：`accept` / `reject` / `unreject` / `reassign`。
    pub fn birding_decide_species(request_json: String) -> JsonValue {
        with_store(|store| crate::birding_stats::decide_species_on(store, &request_json))
    }

    /// 记录级纠偏写入：`exclude` / `reassign` / `clear`（按 `(speciesKey, day, place)` 持久化）。
    pub fn birding_override_record(request_json: String) -> JsonValue {
        with_store(|store| crate::birding_stats::override_record_on(store, &request_json))
    }

    /// 多维鸟名速查（中文/英文/学名/拼音/eBird 6 码/4 码，支持命名体系切换）。
    pub fn bird_lookup_search(query: String, taxonomy: String, limit: f64) -> JsonValue {
        crate::birding_stats::bird_lookup_search_json(&query, &taxonomy, limit)
    }

    /// 单个鸟种词典详情查询。
    pub fn bird_lookup_detail(species_key: String, taxonomy: String) -> JsonValue {
        crate::birding_stats::bird_lookup_detail_json(&species_key, &taxonomy)
    }

    /// 导出单文件离线 HTML 观鸟行程报告（图片直嵌 base64 `data:image/jpeg;base64,...`，支持 `fuzzSensitive`）。
    pub fn export_birding_html_report(params: JsonValue) -> JsonValue {
        with_store(|store| {
            crate::geotag_records::export_birding_html_report_v2_on(store, params)
        })
    }

    /// 批量为当前目录照片（`missing_gps` / `selected` / `all`）非破坏写入位置覆写并同步内存与全局索引。
    pub fn batch_assign_location(params: JsonValue) -> JsonValue {
        with_store(|store| crate::geotag_records::batch_assign_location_on(store, params))
    }

    /// 导入 GPX 1.0/1.1 轨迹并按拍摄时间线性插值补位无 GPS 照片（`source = "gpx"`）。
    pub fn import_gpx_track(params: JsonValue) -> JsonValue {
        with_store(|store| crate::geotag_records::import_gpx_track_on(store, params))
    }

    /// 导出中国观鸟记录中心原生 `.xlsx`（支持 `scope?: "all" | "confirmed" | "located"` 与 `fuzzSensitive?: boolean`）。
    pub fn export_records_xlsx(params: JsonValue) -> JsonValue {
        with_store(|store| crate::geotag_records::export_records_xlsx_on(store, params))
    }

    /// 导出平台配图代表照纯净 JPEG 缩图包（零原始 EXIF/GPS，支持 `maxImageEdge`/`jpegQuality`/`fuzzSensitive`）。
    pub fn export_representative_media_pack(params: JsonValue) -> JsonValue {
        with_store(|store| {
            crate::geotag_records::export_representative_media_pack_on(store, params)
        })
    }

    /// 在引擎线程上执行 commit 队列的 drain，返回 `{ drained, pending }`。
    pub fn drain_commits() -> JsonValue {
        tasks::TaskApi::drain_commits()
    }

    /// 纯只读查询引擎是否支持指定命令名（零状态变更、零副作用，严禁触发任何磁盘或任务动作）。
    pub fn has_command(kind: String) -> bool {
        is_supported_command_kind(kind.trim())
    }

    /// 分发一条命令。参数是 JSON 字符串，如 `{"kind":"SelectSingle","index":0}`。
    /// 返回 `{ ok, revision, domains }`；命令无效时返回 `{ ok: false, error }`。
    pub fn dispatch(command: String) -> JsonValue {
        if let Some(result) = dispatch_file_op(&command) {
            return result;
        }
        if let Some(result) = dispatch_plugin_op(&command) {
            return result;
        }
        if let Some(result) = dispatch_species_op(&command) {
            return result;
        }
        if let Some(result) = dispatch_import_config_op(&command) {
            return result;
        }
        let raw_json = serde_json::from_str::<JsonValue>(&command).ok();
        let hit_subject_index = raw_json
            .as_ref()
            .and_then(|v| v.get("hitSubjectIndex").or_else(|| v.get("subjectIndex")))
            .and_then(JsonValue::as_u64)
            .map(|n| n as u32);
        let cmd = match parse_command(&command) {
            Ok(cmd) => cmd,
            Err(err) => {
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(false));
                out.insert("error".into(), JsonValue::from(err));
                return JsonValue::Object(out);
            }
        };
        with_store(|store| {
            let applied: Applied = match cmd {
                Command::OpenPhotoContextMenu { x, y, target } => {
                    store.apply(|state| {
                        let mut ap = Applied::domain(RevisionDomain::View);
                        let in_preview = state.view_mode == ViewMode::Preview;
                        let affected = state.context_menu_scope_count(&target);
                        let kind = state
                            .items
                            .iter()
                            .find(|m| m.primary_path == target)
                            .map(|m| m.effective_media_kind())
                            .unwrap_or(photo_domain::MediaKind::Image);
                        let mut items = pitta_model::context_menu::media_menu_items(
                            in_preview, affected, kind,
                        );
                        if let Some(subj_idx) = hit_subject_index {
                            let hit_subj = state
                                .items
                                .iter()
                                .find(|m| m.primary_path == target)
                                .and_then(|m| m.subjects.iter().find(|s| s.index == subj_idx));
                            let verified = hit_subj.is_some_and(|s| s.verified);
                            let label_suffix = hit_subj
                                .map(|s| s.display_name.trim())
                                .filter(|s| !s.is_empty())
                                .map(|s| format!("：{s}"))
                                .unwrap_or_else(|| format!(" #{}", subj_idx + 1));
                            items.insert(
                                0,
                                pitta_model::context_menu::MenuItem {
                                    label: if verified {
                                        format!("已确认主体{label_suffix}")
                                    } else {
                                        format!("确认主体{label_suffix}")
                                    },
                                    action: pitta_model::context_menu::ContextMenuAction::ConfirmSubject(subj_idx),
                                    disabled: verified,
                                },
                            );
                            items.insert(
                                1,
                                pitta_model::context_menu::MenuItem {
                                    label: format!("修正主体{label_suffix}"),
                                    action: pitta_model::context_menu::ContextMenuAction::CorrectSubject(subj_idx),
                                    disabled: false,
                                },
                            );
                            items.insert(
                                2,
                                pitta_model::context_menu::MenuItem {
                                    label: format!("删除主体{label_suffix}"),
                                    action: pitta_model::context_menu::ContextMenuAction::DeleteSubject(subj_idx),
                                    disabled: false,
                                },
                            );
                            state.selected_subject_index = Some(subj_idx);
                            ap.insert(RevisionDomain::Selection);
                        }
                        let selected = pitta_model::context_menu::initial_selection(&items);
                        state.context_menu = Some(pitta_state::state::PhotoContextMenu {
                            x,
                            y,
                            target,
                            items,
                            selected,
                            plugin_actions: Vec::new(),
                        });
                        ((), ap)
                    });
                    Applied::domain(RevisionDomain::View)
                }
                Command::RunContextMenuItem { id } => {
                    execute_context_menu_item_on_store(store, id)
                }
                Command::Undo => {
                    let (ap, file_op_undone, has_dir) = store.apply(|state| {
                        let outcomes = state.undo_last_op();
                        let file_op_undone = outcomes
                            .iter()
                            .any(|o| o.result.is_ok() && o.op.target().is_some());
                        let text = if outcomes.is_empty() {
                            "没有可撤销的操作".to_string()
                        } else {
                            let ok_count = outcomes.iter().filter(|o| o.result.is_ok()).count();
                            let fail_count = outcomes.len() - ok_count;
                            if fail_count == 0 {
                                format!("已撤销 {ok_count} 项操作")
                            } else {
                                format!("已撤销 {ok_count} 项操作（{fail_count} 项失败）")
                            }
                        };
                        state.set_status_message(text.clone());
                        let mut ap = Applied::domain(RevisionDomain::View);
                        if !outcomes.is_empty() {
                            ap.insert(RevisionDomain::Library);
                            ap.insert(RevisionDomain::Lifer);
                            ap.insert(RevisionDomain::Pipeline);
                            ap.insert(RevisionDomain::Selection);
                            ap.insert(RevisionDomain::Preview);
                        }
                        ap.push_notice(Notice::Status { text });
                        let has_dir = state.current_dir.is_some();
                        ((ap.clone(), file_op_undone, has_dir), ap)
                    });
                    if ap.domains.contains(RevisionDomain::Library) {
                        store.read(crate::host_library::sync_snapshot_from_state);
                    }
                    if file_op_undone && has_dir {
                        let _ = crate::tasks::TaskApi::rescan();
                    }
                    ap
                }
                other => {
                    let ap = store.apply_command(other);
                    if ap.domains.contains(RevisionDomain::Library) {
                        store.read(crate::host_library::sync_snapshot_from_state);
                    }
                    ap
                }
            };
            let mut domains = Vec::new();
            for d in applied.domains.iter() {
                domains.push(JsonValue::from(d.name()));
            }
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("revision".into(), JsonValue::from(store.commit_revision()));
            out.insert("domains".into(), JsonValue::Array(domains));
            JsonValue::Object(out)
        })
    }

    /// 读取全局提交序号。
    pub fn revision() -> Revision {
        with_store(|store| store.commit_revision())
    }

    /// 读取一个修订域的当前修订号（域名为 `library`、`view` 等）。
    pub fn domain_revision(domain: String) -> Revision {
        with_store(|store| {
            RevisionDomain::parse(&domain)
                .map(|d| store.revision(d))
                .unwrap_or(0)
        })
    }

    /// 新建一个订阅。订阅在下次事件时 resolve；`stop()` 退订。
    pub fn subscribe() -> StateSubscription {
        StateSubscription::new()
    }

    /// 枚举当前系统已安装字体家族名，返回 `{ ok: true, fonts: [...] }`。
    pub fn list_fonts() -> JsonValue {
        let fonts = enumerate_system_fonts();
        let mut out = serde_json::Map::new();
        out.insert("ok".into(), JsonValue::from(true));
        out.insert(
            "fonts".into(),
            JsonValue::Array(fonts.into_iter().map(JsonValue::from).collect()),
        );
        JsonValue::Object(out)
    }

    /// 创建并在系统文件管理器中打开日志目录。
    pub fn open_log_dir() -> JsonValue {
        let dir_str = current_log_dir_string();
        if dir_str.is_empty() {
            return error_json("无法确定日志目录".to_owned());
        }
        let dir = std::path::PathBuf::from(&dir_str);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return error_json(format!("创建日志目录失败：{e}"));
        }
        match open_directory_in_os(&dir) {
            Ok(()) => {
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(true));
                out.insert("path".into(), JsonValue::from(dir_str));
                JsonValue::Object(out)
            }
            Err(e) => error_json(e),
        }
    }

    /// 打开今日日志文件（不存在时回退为最新 `.log`，再否则打开日志目录）。
    pub fn open_today_log() -> JsonValue {
        let dir_str = current_log_dir_string();
        if dir_str.is_empty() {
            return error_json("无法确定日志目录".to_owned());
        }
        let dir = std::path::PathBuf::from(&dir_str);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return error_json(format!("创建日志目录失败：{e}"));
        }
        let today = {
            let now = photo_engine::species_decisions::now_iso_utc();
            now.get(..10).unwrap_or("").to_owned()
        };
        let target = if !today.is_empty() {
            let candidate = dir.join(format!("pitta.{today}.log"));
            if candidate.exists() {
                Some(candidate)
            } else {
                latest_log_file(&dir)
            }
        } else {
            latest_log_file(&dir)
        };
        let Some(log_file) = target else {
            return Self::open_log_dir();
        };
        match photo_engine::media_preview::open_with_native_player(&log_file) {
            Ok(()) => {
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(true));
                out.insert(
                    "path".into(),
                    JsonValue::from(log_file.to_string_lossy().as_ref()),
                );
                JsonValue::Object(out)
            }
            Err(e) => error_json(format!("打开日志文件失败：{e}")),
        }
    }
}

fn error_json(error: String) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(false));
    out.insert("error".into(), JsonValue::from(error));
    JsonValue::Object(out)
}

fn latest_log_file(dir: &Path) -> Option<std::path::PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut logs: Vec<(std::time::SystemTime, std::path::PathBuf)> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("log"))
        .filter_map(|p| {
            let mtime = std::fs::metadata(&p).ok()?.modified().ok()?;
            Some((mtime, p))
        })
        .collect();
    logs.sort_by(|a, b| b.0.cmp(&a.0));
    logs.into_iter().next().map(|(_, p)| p)
}

fn open_directory_in_os(dir: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer.exe")
            .arg(dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("打开目录失败：{e}"))
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("打开目录失败：{e}"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("打开目录失败：{e}"))
    }
}

fn parse_windows_font_value_name(raw_name: &str, out: &mut std::collections::BTreeSet<String>) {
    let mut cleaned = raw_name.trim();
    // 剥离尾部括号修饰，如 " (TrueType)"、" (OpenType)"、" (All res)"、" (VGA res)" 等
    if let Some((head, tail)) = cleaned.rsplit_once(" (")
        && tail.ends_with(')')
    {
        cleaned = head.trim();
    }
    if cleaned.is_empty() || cleaned.starts_with('@') {
        return;
    }
    for part in cleaned.split(" & ") {
        let fam = part.trim().trim_start_matches('@').trim();
        if !fam.is_empty() {
            out.insert(fam.to_owned());
        }
    }
}

#[cfg(target_os = "windows")]
fn collect_windows_registry_fonts(out: &mut std::collections::BTreeSet<String>) {
    use std::os::windows::ffi::OsStrExt as _;

    type Hkey = isize;
    const HKEY_CURRENT_USER: Hkey = 0x8000_0001_u32 as i32 as isize;
    const HKEY_LOCAL_MACHINE: Hkey = 0x8000_0002_u32 as i32 as isize;
    const KEY_QUERY_VALUE: u32 = 0x0001;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_MORE_DATA: i32 = 234;
    const ERROR_NO_MORE_ITEMS: i32 = 259;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegOpenKeyExW(
            h_key: Hkey,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut Hkey,
        ) -> i32;
        fn RegEnumValueW(
            h_key: Hkey,
            dw_index: u32,
            lp_value_name: *mut u16,
            lpcch_value_name: *mut u32,
            lp_reserved: *mut u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        fn RegCloseKey(h_key: Hkey) -> i32;
    }

    let subkey_wide: Vec<u16> = std::ffi::OsStr::new(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        let mut hkey: Hkey = 0;
        // SAFETY: `subkey_wide` is NUL-terminated UTF-16 and `hkey` is a valid out-pointer.
        let open_rc = unsafe {
            RegOpenKeyExW(
                root,
                subkey_wide.as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &mut hkey,
            )
        };
        if open_rc != ERROR_SUCCESS || hkey == 0 {
            continue;
        }

        let mut buf = vec![0u16; 512];
        let mut idx: u32 = 0;
        loop {
            let mut cch = buf.len() as u32;
            // SAFETY: `hkey` is an open registry key; `buf` holds `cch` UTF-16 code units.
            let mut rc = unsafe {
                RegEnumValueW(
                    hkey,
                    idx,
                    buf.as_mut_ptr(),
                    &mut cch,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if rc == ERROR_MORE_DATA {
                buf.resize((cch as usize).saturating_add(2).max(buf.len() * 2), 0);
                cch = buf.len() as u32;
                rc = unsafe {
                    RegEnumValueW(
                        hkey,
                        idx,
                        buf.as_mut_ptr(),
                        &mut cch,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    )
                };
            }
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc == ERROR_SUCCESS && (cch as usize) <= buf.len() {
                let name = String::from_utf16_lossy(&buf[..cch as usize]);
                parse_windows_font_value_name(&name, out);
            }
            idx = idx.saturating_add(1);
            if idx > 16_384 {
                break;
            }
        }

        // SAFETY: `hkey` was opened via `RegOpenKeyExW` above.
        unsafe {
            let _ = RegCloseKey(hkey);
        }
    }
}

fn enumerate_system_fonts() -> Vec<String> {
    use std::collections::BTreeSet;
    use std::sync::OnceLock;

    static CACHED_FONTS: OnceLock<Vec<String>> = OnceLock::new();
    CACHED_FONTS
        .get_or_init(|| {
            let mut families: BTreeSet<String> = BTreeSet::new();
            #[cfg(target_os = "windows")]
            {
                collect_windows_registry_fonts(&mut families);
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = parse_windows_font_value_name;
                if let Ok(output) = std::process::Command::new("fc-list")
                    .args([":", "family"])
                    .output()
                    && output.status.success()
                {
                    let text = String::from_utf8_lossy(&output.stdout);
                    for line in text.lines() {
                        for part in line.split(',') {
                            let fam = part.trim();
                            if !fam.is_empty() {
                                families.insert(fam.to_owned());
                            }
                        }
                    }
                }
            }
            if families.is_empty() {
                for fallback in [
                    "Microsoft YaHei UI",
                    "Microsoft YaHei",
                    "Segoe UI",
                    "PingFang SC",
                    "Noto Sans CJK SC",
                    "Inter",
                ] {
                    families.insert(fallback.to_owned());
                }
            }
            families.into_iter().collect()
        })
        .clone()
}

/// 解析 dispatch 的 JSON 命令参数，覆盖 pitta-state 的全部 Command 变体。
pub fn parse_command(text: &str) -> Result<Command, String> {
    let value: JsonValue =
        serde_json::from_str(text).map_err(|e| format!("命令不是有效 JSON: {e}"))?;
    let kind = value
        .get("kind")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "命令缺少 kind".to_owned())?;
    // 读取必填的非负整数下标：`{ index }`。
    let index = || {
        value
            .get("index")
            .and_then(JsonValue::as_u64)
            .map(|i| i as usize)
            .ok_or_else(|| format!("命令 {kind} 缺少 index"))
    };
    // 读取必填的字符串字段：`{ query }`、`{ text }` 等。
    let text_field = |key: &str| {
        value
            .get(key)
            .and_then(JsonValue::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("命令 {kind} 缺少 {key}"))
    };
    let _ = kind;
    match kind {
        "SelectSingle" => Ok(Command::SelectSingle(index()?)),
        "ToggleSelect" => Ok(Command::ToggleSelect(index()?)),
        "SelectRange" => Ok(Command::SelectRange(index()?)),
        "SelectAll" => Ok(Command::SelectAll),
        "DeselectAll" => Ok(Command::DeselectAll),
        "SetSort" => Ok(Command::SetSort {
            by: parse_sort_by(&value, kind)?,
            direction: parse_sort_direction(&value, kind)?,
        }),
        "SetSortBy" => Ok(Command::SetSortBy(parse_sort_by(&value, kind)?)),
        "SetSearchQuery" => Ok(Command::SetSearchQuery(text_field("query")?)),
        "ClearSearchQuery" => Ok(Command::ClearSearchQuery),
        "SetViewMode" => match value.get("mode").and_then(JsonValue::as_str) {
            Some("grid") => Ok(Command::SetViewMode(ViewMode::Grid)),
            Some("preview") => Ok(Command::SetViewMode(ViewMode::Preview)),
            Some("slideshow") => Ok(Command::SetViewMode(ViewMode::Slideshow)),
            other => Err(format!("未知 view_mode: {other:?}")),
        },
        "EnterCropMode" => Ok(Command::EnterCropMode),
        "CommitCrop" => Ok(Command::CommitCrop),
        "CancelCrop" => Ok(Command::CancelCrop),
        "ZoomPreviewStep" => {
            let factor = value
                .get("factor")
                .and_then(JsonValue::as_f64)
                .ok_or_else(|| format!("命令 {kind} 缺少 factor"))?;
            Ok(Command::ZoomPreviewStep(factor))
        }
        "SetAdjustField" => {
            let field = parse_adjust_field(&value, kind)?;
            let raw = value
                .get("raw")
                .and_then(JsonValue::as_f64)
                .map(|v| v as f32)
                .ok_or_else(|| format!("命令 {kind} 缺少 raw"))?;
            Ok(Command::SetAdjustField { field, raw })
        }
        "StepAdjustField" => {
            let field = parse_adjust_field(&value, kind)?;
            let delta = value
                .get("delta")
                .and_then(JsonValue::as_f64)
                .map(|v| v as f32)
                .ok_or_else(|| format!("命令 {kind} 缺少 delta"))?;
            Ok(Command::StepAdjustField { field, delta })
        }
        "ResetAdjustField" => Ok(Command::ResetAdjustField(parse_adjust_field(&value, kind)?)),
        "ResetAllAdjustments" => Ok(Command::ResetAllAdjustments),
        "SetPreviewView" => {
            let zoom = value
                .get("zoom")
                .and_then(JsonValue::as_f64)
                .ok_or_else(|| format!("命令 {kind} 缺少 zoom"))?;
            let (px, py) = match value.get("pan") {
                Some(JsonValue::Array(arr)) if arr.len() == 2 => (
                    arr[0].as_f64().unwrap_or(0.0),
                    arr[1].as_f64().unwrap_or(0.0),
                ),
                Some(JsonValue::Object(obj)) => (
                    obj.get("x").and_then(JsonValue::as_f64).unwrap_or(0.0),
                    obj.get("y").and_then(JsonValue::as_f64).unwrap_or(0.0),
                ),
                _ => (
                    value.get("panX").and_then(JsonValue::as_f64).unwrap_or(0.0),
                    value.get("panY").and_then(JsonValue::as_f64).unwrap_or(0.0),
                ),
            };
            Ok(Command::SetPreviewView {
                zoom,
                pan: (px, py),
            })
        }
        "NavigateStackGroup" => Ok(Command::NavigateStackGroup(get_i64(&value, "delta", kind)? as isize)),
        "NavigateIntraStack" | "NavigateStackMember" => {
            Ok(Command::NavigateIntraStack(get_i64(&value, "delta", kind)? as isize))
        }
        "SelectStackMember" => {
            let member_idx = value
                .get("memberIndex")
                .or_else(|| value.get("index"))
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| format!("命令 {kind} 缺少 memberIndex"))?;
            Ok(Command::SelectStackMember(member_idx as usize))
        }
        "PromoteStackLeader" => Ok(Command::PromoteStackLeader),
        "OpenSpeciesCorrect" => Ok(Command::OpenDialog(ActiveDialog::PluginModal {
            plugin_id: "com.pitta.ext.recognition-workbench".to_owned(),
            slot_id: "species_correct".to_owned(),
        })),
        "OpenPhotoContextMenu" => Ok(Command::OpenPhotoContextMenu {
            x: value
                .get("x")
                .and_then(JsonValue::as_f64)
                .map(|v| v as f32)
                .ok_or_else(|| format!("命令 {kind} 缺少 x"))?,
            y: value
                .get("y")
                .and_then(JsonValue::as_f64)
                .map(|v| v as f32)
                .ok_or_else(|| format!("命令 {kind} 缺少 y"))?,
            target: text_field("target")?,
        }),
        "CloseContextMenu" => Ok(Command::CloseContextMenu),
        "MoveContextMenuSelection" => {
            Ok(Command::MoveContextMenuSelection(get_i64(&value, "delta", kind)? as i32))
        }
        "OpenDialog" => Ok(Command::OpenDialog(parse_dialog(&value)?)),
        "CloseDialog" => Ok(Command::CloseDialog),
        "SetStatusMessage" => Ok(Command::SetStatusMessage(
            value
                .get("text")
                .or_else(|| value.get("message"))
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_owned(),
        )),
        "SetGridColumns" => {
            let columns = value
                .get("columns")
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| format!("命令 {kind} 缺少 columns"))?;
            Ok(Command::SetGridColumns(columns as usize))
        }
        "SetLightsOut" => Ok(Command::SetLightsOut(parse_lights_out(&value, kind)?)),
        "CycleLightsOut" => Ok(Command::CycleLightsOut),
        "RecomputePipeline" => Ok(Command::RecomputePipeline),
        "ToggleSemanticChip" => Ok(Command::ToggleSemanticChip(parse_semantic_chip(&value, kind)?)),
        "ClearSemanticState" => Ok(Command::ClearSemanticState),
        "SetSetting" => Ok(Command::SetSetting {
            key: text_field("key")?,
            value: text_field("value")?,
        }),
        "RunContextMenuItem" => Ok(Command::RunContextMenuItem {
            id: text_field("id")?,
        }),
        "SetRating" => {
            let raw = value
                .get("rating")
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| format!("命令 {kind} 缺少 rating"))?;
            Ok(Command::SetRating(raw.min(5) as u8))
        }
        "SetFlag" => Ok(Command::SetFlag(parse_flag(&value, kind)?)),
        "SetColorLabel" => Ok(Command::SetColorLabel(parse_color_label(&value, kind)?)),
        "Undo" => Ok(Command::Undo),
        "CopyAdjustments" => Ok(Command::CopyAdjustments),
        "PasteAdjustments" => Ok(Command::PasteAdjustments),
        "NavigateFirst" => Ok(Command::NavigateFirst),
        "NavigateLast" => Ok(Command::NavigateLast),
        "ToggleSlideshowPlay" => Ok(Command::ToggleSlideshowPlay),
        "ResetPreviewZoom" => Ok(Command::ResetPreviewZoom),
        "ToggleOneToOne" => Ok(Command::ToggleOneToOne),
        "ToggleCompare" => Ok(Command::ToggleCompare),
        "ToggleBbox" => Ok(Command::ToggleBbox),
        "ToggleFocus" => Ok(Command::ToggleFocus),
        "ToggleClipping" => Ok(Command::ToggleClipping),
        "CycleFocusPeaking" => Ok(Command::CycleFocusPeaking),
        "SetFocusPeakingMode" => match value.get("mode").and_then(JsonValue::as_str) {
            Some("off") => Ok(Command::SetFocusPeakingMode(
                photo_engine::peaking::FocusPeakingMode::Off,
            )),
            Some("details") => Ok(Command::SetFocusPeakingMode(
                photo_engine::peaking::FocusPeakingMode::Details,
            )),
            Some("edge") => Ok(Command::SetFocusPeakingMode(
                photo_engine::peaking::FocusPeakingMode::Edge,
            )),
            other => Err(format!("未知 focus_peaking mode: {other:?}")),
        },
        "CycleFocusPeakingColor" => Ok(Command::CycleFocusPeakingColor),
        "CycleFocusPeakingSensitivity" => Ok(Command::CycleFocusPeakingSensitivity),
        "ToggleShadowBoost" => Ok(Command::ToggleShadowBoost),
        "ToggleThemeMode" => Ok(Command::ToggleThemeMode),
        "SetCropRect" => Ok(Command::SetCropRect {
            x: get_f32(&value, "x", kind)?,
            y: get_f32(&value, "y", kind)?,
            w: get_f32(&value, "w", kind)?,
            h: get_f32(&value, "h", kind)?,
        }),
        "SetCropRotation" => {
            let angle = value
                .get("angle")
                .or_else(|| value.get("rotation"))
                .and_then(JsonValue::as_f64)
                .map(|v| v as f32)
                .ok_or_else(|| format!("命令 {kind} 缺少 angle"))?;
            Ok(Command::SetCropRotation(angle))
        }
        "ResetCrop" => Ok(Command::ResetCrop),
        "CycleCropGuide" => Ok(Command::CycleCropGuide),
        "FlipCropGuideOrientation" => Ok(Command::FlipCropGuideOrientation),
        "FlipCropOrientation" => Ok(Command::FlipCropOrientation),
        "ToggleCropAspectLock" => Ok(Command::ToggleCropAspectLock),
        "CycleCropOverlayVisibility" => Ok(Command::CycleCropOverlayVisibility),
        "ToggleCropStraighten" => Ok(Command::ToggleCropStraighten),
        "Rotate90Cw" => Ok(Command::Rotate90Cw),
        "Rotate90Ccw" => Ok(Command::Rotate90Ccw),
        "FlipHorizontal" => Ok(Command::FlipHorizontal),
        "FlipVertical" => Ok(Command::FlipVertical),
        "ReviewPrevSubject" => Ok(Command::ReviewPrevSubject),
        "ReviewNextSubject" => Ok(Command::ReviewNextSubject),
        "ReviewPickCandidate" => Ok(Command::ReviewPickCandidate(index()?)),
        "ReviewConfirmSubject" => Ok(Command::ReviewConfirmSubject),
        "ReviewConfirmAllSubjects" => Ok(Command::ReviewConfirmAllSubjects),
        "ReviewSkipSubject" => Ok(Command::ReviewSkipSubject),
        "ReviewConfirmSpeciesCluster" => Ok(Command::ReviewConfirmSpeciesCluster(text_field("species")?)),
        "ReviewSetManualSpecies" => Ok(Command::ReviewSetManualSpecies {
            cn: text_field("speciesCn")?,
            latin: value
                .get("speciesLatin")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .trim()
                .to_owned(),
        }),
        "ReviewDeleteSubject" => Ok(Command::ReviewDeleteSubject),
        "ReviewExit" => Ok(Command::ReviewExit),
        "ReviewNextPhoto" => Ok(Command::ReviewNextPhoto),
        "ReviewPrevPhoto" => Ok(Command::ReviewPrevPhoto),
        "SetShowBbox" => {
            let enabled = value
                .get("enabled")
                .and_then(JsonValue::as_bool)
                .ok_or_else(|| format!("命令 {kind} 缺少布尔字段 enabled"))?;
            Ok(Command::SetShowBbox(enabled))
        }
        "SetMediaKind" => Ok(Command::SetMediaKind(parse_media_kind_filter(&value, kind)?)),
        "SetFormatFilter" => {
            let raw = value
                .get("format")
                .and_then(JsonValue::as_str)
                .unwrap_or("all")
                .trim()
                .to_ascii_lowercase();
            let fmt = match raw.as_str() {
                "" | "all" => None,
                "jpg" | "jpeg" => Some(photo_domain::ImageFormat::Jpeg),
                "raw" => Some(photo_domain::ImageFormat::Raw("RAW".to_owned())),
                "png" => Some(photo_domain::ImageFormat::Png),
                "webp" => Some(photo_domain::ImageFormat::WebP),
                "tif" | "tiff" => Some(photo_domain::ImageFormat::Tiff),
                "heif" | "heic" => Some(photo_domain::ImageFormat::Heif),
                other => return Err(format!("未知 format: {other}")),
            };
            Ok(Command::SetFormatFilter(fmt))
        }
        "SetFlagFilter" => {
            let raw = value
                .get("flag")
                .and_then(JsonValue::as_str)
                .unwrap_or("all")
                .trim()
                .to_ascii_lowercase();
            let (flag, unflagged) = match raw.as_str() {
                "" | "all" => (None, false),
                "pick" => (Some(photo_domain::Flag::Pick), false),
                "reject" => (Some(photo_domain::Flag::Reject), false),
                "unflagged" | "none" => (None, true),
                other => return Err(format!("未知 flagFilter: {other}")),
            };
            Ok(Command::SetFlagFilter { flag, unflagged })
        }
        "SetColorFilter" => {
            let raw = value
                .get("color")
                .or_else(|| value.get("label"))
                .and_then(JsonValue::as_str)
                .unwrap_or("all")
                .trim()
                .to_ascii_lowercase();
            let color = match raw.as_str() {
                "" | "all" | "none" => None,
                "red" => Some(photo_domain::ColorLabel::Red),
                "yellow" => Some(photo_domain::ColorLabel::Yellow),
                "green" => Some(photo_domain::ColorLabel::Green),
                "blue" => Some(photo_domain::ColorLabel::Blue),
                "purple" => Some(photo_domain::ColorLabel::Purple),
                other => return Err(format!("未知 colorFilter: {other}")),
            };
            Ok(Command::SetColorFilter(color))
        }
        "SetRecognitionFilter" => {
            let raw = value
                .get("status")
                .or_else(|| value.get("filter"))
                .and_then(JsonValue::as_str)
                .unwrap_or("all")
                .trim()
                .to_ascii_lowercase();
            let filter = match raw.as_str() {
                "" | "all" => photo_domain::RecognitionFilter::All,
                "confirmed" => photo_domain::RecognitionFilter::Confirmed,
                "needs_review" | "review" => photo_domain::RecognitionFilter::NeedsReviewSubject,
                "unrecognized" => photo_domain::RecognitionFilter::Unrecognized,
                other => return Err(format!("未知 recognitionFilter: {other}")),
            };
            Ok(Command::SetRecognitionFilter(filter))
        }
        "SetQuickFilter" => Ok(Command::SetQuickFilter(parse_quick_filter(&value, kind)?)),
        "SetStackMode" => Ok(Command::SetStackMode(parse_stack_mode(&value, kind)?)),
        "ToggleBatchIgnoreFilter" => {
            let ignore = match value.get("ignore") {
                None | Some(JsonValue::Null) => None,
                Some(JsonValue::Bool(b)) => Some(*b),
                Some(other) => return Err(format!("无效 ignore: {other}")),
            };
            Ok(Command::ToggleBatchIgnoreFilter(ignore))
        }
        "ClearAllFilters" => Ok(Command::ClearAllFilters),
        "SetMinRating" => {
            let rating = value
                .get("rating")
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| format!("命令 {kind} 缺少 rating"))?;
            Ok(Command::SetMinRating(rating.min(5) as u8))
        }
        "ToggleFavoriteDir" => Ok(Command::ToggleFavoriteDir(PathBuf::from(text_field("path")?))),
        "RemoveRecentDir" => Ok(Command::RemoveRecentDir(PathBuf::from(text_field("path")?))),
        "ApplyAdjustmentsToSelection" => Ok(Command::ApplyAdjustmentsToSelection),
        "ReusePreviousAdjustments" => Ok(Command::ReusePreviousAdjustments),
        "RunImageTaggers" => Ok(Command::RunImageTaggers),
        "ToggleRegionSelect" => {
            let enabled = match value.get("enabled") {
                None | Some(JsonValue::Null) => None,
                Some(JsonValue::Bool(b)) => Some(*b),
                Some(other) => return Err(format!("无效 enabled: {other}")),
            };
            Ok(Command::ToggleRegionSelect(enabled))
        }
        "CenterSubject" => Ok(Command::CenterSubject),
        "FindSimilar" => Ok(Command::FindSimilar),
        "ExtractEmbeddings" => Ok(Command::ExtractEmbeddings),
        "ToggleSemanticBar" => {
            let open = match value.get("open") {
                None | Some(JsonValue::Null) => None,
                Some(JsonValue::Bool(b)) => Some(*b),
                Some(other) => return Err(format!("无效 open: {other}")),
            };
            Ok(Command::ToggleSemanticBar(open))
        }
        "StartCopy" => Ok(Command::StartCopy),
        "CancelCopy" => Ok(Command::CancelCopy),
        "SetSpeciesFilter" => {
            let species = match value.get("species") {
                None | Some(JsonValue::Null) => None,
                Some(JsonValue::String(s)) => {
                    let t = s.trim();
                    (!t.is_empty()).then(|| t.to_owned())
                }
                Some(other) => return Err(format!("无效 species: {other}")),
            };
            Ok(Command::SetSpeciesFilter(species))
        }
        "SetLocationFilter" => {
            let location = match value.get("location") {
                None | Some(JsonValue::Null) => None,
                Some(JsonValue::String(s)) => {
                    let t = s.trim();
                    (!t.is_empty()).then(|| t.to_owned())
                }
                Some(other) => return Err(format!("无效 location: {other}")),
            };
            Ok(Command::SetLocationFilter(location))
        }
        "SetClientTitleBar" => {
            let enabled = value
                .get("enabled")
                .and_then(JsonValue::as_bool)
                .ok_or_else(|| format!("命令 {kind} 缺少 enabled"))?;
            Ok(Command::SetClientTitleBar(enabled))
        }
        "AddKeyword" => Ok(Command::AddKeyword(
            value
                .get("keyword")
                .or_else(|| value.get("value"))
                .and_then(JsonValue::as_str)
                .ok_or_else(|| format!("命令 {kind} 缺少 keyword"))?
                .to_owned(),
        )),
        "RemoveKeyword" => Ok(Command::RemoveKeyword(
            value
                .get("keyword")
                .or_else(|| value.get("value"))
                .and_then(JsonValue::as_str)
                .ok_or_else(|| format!("命令 {kind} 缺少 keyword"))?
                .to_owned(),
        )),
        "ConfirmPluginTrash" => Ok(Command::ConfirmPluginTrash),
        "CancelPluginTrash" => Ok(Command::CancelPluginTrash),
        "SelectSubject" => {
            let idx = match value.get("index") {
                Some(JsonValue::Null) => None,
                Some(v) => Some(
                    v.as_u64()
                        .ok_or_else(|| format!("命令 {kind} 的 index 必须为非负整数"))?
                        as u32,
                ),
                None => return Err(format!("命令 {kind} 缺少 index")),
            };
            Ok(Command::SelectSubject(idx))
        }
        "DeleteSubject" => {
            let idx = value
                .get("index")
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| format!("命令 {kind} 缺少 index"))?;
            Ok(Command::DeleteSubject(idx as u32))
        }
        "SaveAdjustPreset" => {
            let name = value
                .get("name")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("命令 {kind} 缺少 name"))?;
            Ok(Command::SaveAdjustPreset {
                name: name.to_owned(),
            })
        }
        "ApplyAdjustPreset" => {
            let name = value
                .get("name")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("命令 {kind} 缺少 name"))?;
            Ok(Command::ApplyAdjustPreset {
                name: name.to_owned(),
            })
        }
        "DeleteAdjustPreset" => {
            let name = value
                .get("name")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("命令 {kind} 缺少 name"))?;
            Ok(Command::DeleteAdjustPreset {
                name: name.to_owned(),
            })
        }
        "SaveExportPreset" => {
            let name = value
                .get("name")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("命令 {kind} 缺少 name"))?;
            let format = value
                .get("format")
                .and_then(JsonValue::as_str)
                .unwrap_or("jpeg")
                .to_owned();
            let quality = value
                .get("quality")
                .and_then(JsonValue::as_u64)
                .map(|q| q.clamp(1, 100) as u8)
                .unwrap_or(90);
            let long_edge = value
                .get("longEdge")
                .or_else(|| value.get("long_edge"))
                .and_then(JsonValue::as_u64)
                .filter(|&v| v > 0)
                .map(|v| v as u32);
            let template = value
                .get("template")
                .and_then(JsonValue::as_str)
                .unwrap_or("{name}")
                .to_owned();
            Ok(Command::SaveExportPreset {
                name: name.to_owned(),
                format,
                quality,
                long_edge,
                template,
            })
        }
        "DeleteExportPreset" => {
            let name = value
                .get("name")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("命令 {kind} 缺少 name"))?;
            Ok(Command::DeleteExportPreset {
                name: name.to_owned(),
            })
        }
        "SetSimilarityThreshold" => {
            let threshold = value
                .get("threshold")
                .and_then(JsonValue::as_f64)
                .filter(|v| v.is_finite())
                .ok_or_else(|| format!("命令 {kind} 缺少有效 threshold"))?;
            Ok(Command::SetSimilarityThreshold((threshold as f32).clamp(0.0, 1.0)))
        }
        "ExitSimilaritySearch" => Ok(Command::ExitSimilaritySearch),
        "SaveImportConfig" => {
            let mut probe = photo_config::ImportConfig::default();
            apply_import_config_patch(&mut probe, &value)?;
            Ok(Command::SetSetting {
                key: "import_config".to_owned(),
                value: text.to_owned(),
            })
        }
        "ListPlugins" => Err("命令 ListPlugins 请通过 StateApi.dispatch 或 PluginApi.list 调用".to_owned()),
        "PluginSlot" => {
            if value.get("pluginId").and_then(JsonValue::as_str).is_none() {
                Err("命令 PluginSlot 缺少 pluginId".to_owned())
            } else if value.get("slotId").and_then(JsonValue::as_str).is_none() {
                Err("命令 PluginSlot 缺少 slotId".to_owned())
            } else {
                Err("命令 PluginSlot 请通过 StateApi.dispatch 或 PluginApi.renderSlot 调用".to_owned())
            }
        }
        other => Err(format!("未支持的命令: {other}")),
    }
}

/// 插件查询命令转发：ListPlugins / PluginSlot 返回结构化结果或参数校验错误。
fn dispatch_plugin_op(command: &str) -> Option<JsonValue> {
    let value: JsonValue = serde_json::from_str(command).ok()?;
    let kind = value.get("kind").and_then(JsonValue::as_str)?;
    match kind {
        "ListPlugins" => {
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            let list = crate::plugins::list_json();
            if let Some(plugins) = list.get("plugins") {
                out.insert("plugins".into(), plugins.clone());
            }
            Some(JsonValue::Object(out))
        }
        "PluginSlot" => {
            let Some(plugin_id) = value.get("pluginId").and_then(JsonValue::as_str) else {
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(false));
                out.insert("error".into(), JsonValue::from("命令 PluginSlot 缺少 pluginId"));
                return Some(JsonValue::Object(out));
            };
            let Some(slot_id) = value.get("slotId").and_then(JsonValue::as_str) else {
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(false));
                out.insert("error".into(), JsonValue::from("命令 PluginSlot 缺少 slotId"));
                return Some(JsonValue::Object(out));
            };
            Some(crate::plugins::render_slot_json(plugin_id, slot_id))
        }
        "PluginOverlayAction" => {
            let Some(plugin_id) = value
                .get("pluginId")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(false));
                out.insert(
                    "error".into(),
                    JsonValue::from("命令 PluginOverlayAction 缺少 pluginId"),
                );
                return Some(JsonValue::Object(out));
            };
            let Some(action_id) = value
                .get("actionId")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(false));
                out.insert(
                    "error".into(),
                    JsonValue::from("命令 PluginOverlayAction 缺少 actionId"),
                );
                return Some(JsonValue::Object(out));
            };
            let slot_id = value
                .get("slotId")
                .and_then(JsonValue::as_str)
                .unwrap_or("");
            let event_json = serde_json::json!({
                "type": "click",
                "id": action_id,
            })
            .to_string();
            Some(crate::plugins::dispatch_event_json(
                plugin_id,
                slot_id,
                &event_json,
            ))
        }
        "PluginGroupActions" => {
            let group = value
                .get("group")
                .and_then(JsonValue::as_str)
                .unwrap_or("PreviewBottomHud");
            Some(crate::plugins::action_group_contributions_json(group))
        }
        _ => None,
    }
}

/// 构建物种批处理指令的错误 JSON。
fn species_error_json(msg: impl Into<String>) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(false));
    out.insert("error".into(), JsonValue::from(msg.into()));
    JsonValue::Object(out)
}

/// 在指定 `StateStore` 上执行右键菜单动作，宿主副作用（外部播放、复制图片/路径、打开文件夹、弹窗、删主体）真实落地。
fn execute_context_menu_item_on_store(store: &StateStore, id: String) -> Applied {
    use pitta_model::context_menu::ContextMenuAction as A;

    let action_opt = store.read(|state| {
        let menu = state.context_menu.as_ref()?;
        let item = menu
            .items
            .iter()
            .find(|i| pitta_state::context_menu_action_id(i.action) == id)?;
        if item.disabled {
            return None;
        }
        Some((item.action, menu.target.clone()))
    });

    let Some((action, target)) = action_opt else {
        return store.apply_command(Command::RunContextMenuItem { id });
    };

    match action {
        A::PlayExternal => {
            store.apply(|state| {
                state.context_menu = None;
                if let Some(idx) = state.items.iter().position(|m| m.primary_path == target) {
                    state.focus_selection_on(idx);
                }
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.insert(RevisionDomain::Selection);
                ((), ap)
            });
            let _ = crate::tasks::open_media_external(Some(target));
            let mut ap = Applied::domain(RevisionDomain::View);
            ap.insert(RevisionDomain::Selection);
            ap
        }
        A::CopyImage => {
            let (file_size, adjust) = store.apply(|state| {
                state.context_menu = None;
                if let Some(idx) = state.items.iter().position(|m| m.primary_path == target) {
                    state.focus_selection_on(idx);
                }
                let file_size = state
                    .items
                    .iter()
                    .find(|m| m.primary_path == target)
                    .and_then(|m| m.file_size);
                let rel_path = pitta_state::state::rel_path_for_capture(
                    state.current_dir.as_deref(),
                    &target,
                );
                let adjust = if state.adjust_path.as_deref() == Some(target.as_str()) {
                    let mut p = state.adjust;
                    if state.crop_mode {
                        p.crop = state.crop_draft;
                    }
                    p
                } else {
                    state
                        .folder_db
                        .as_ref()
                        .and_then(|db| {
                            db.get_adjustments(&rel_path)
                                .ok()
                                .flatten()
                                .or_else(|| db.get_adjustments(&target).ok().flatten())
                        })
                        .unwrap_or_default()
                };
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.insert(RevisionDomain::Selection);
                ((file_size, adjust), ap)
            });
            let res = crate::clipboard::copy_image_for_path_json(
                Some(Path::new(&target)),
                file_size,
                Some(&adjust),
            );
            let ok = res.get("ok").and_then(JsonValue::as_bool).unwrap_or(false);
            let msg = if ok {
                "已复制图片".to_owned()
            } else {
                res.get("error")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("复制图片失败")
                    .to_owned()
            };
            store.apply(|state| {
                state.set_status_message(msg.clone());
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.insert(RevisionDomain::Selection);
                ap.push_notice(Notice::Status { text: msg });
                (ap.clone(), ap)
            })
        }
        A::CopyPath => {
            let paths = store.apply(|state| {
                state.context_menu = None;
                if let Some(idx) = state.items.iter().position(|m| m.primary_path == target) {
                    state.focus_selection_on(idx);
                }
                let paths = state.context_menu_paths(&target);
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.insert(RevisionDomain::Selection);
                (paths, ap)
            });
            let text = paths.join("\n");
            let res = crate::clipboard::copy_text_json(&text);
            let ok = res.get("ok").and_then(JsonValue::as_bool).unwrap_or(false);
            let msg = if ok {
                if paths.len() > 1 {
                    format!("已复制 {} 个路径", paths.len())
                } else {
                    "已复制路径".to_owned()
                }
            } else {
                res.get("error")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("复制路径失败")
                    .to_owned()
            };
            store.apply(|state| {
                state.set_status_message(msg.clone());
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.insert(RevisionDomain::Selection);
                ap.push_notice(Notice::Status { text: msg });
                (ap.clone(), ap)
            })
        }
        A::OpenFolder => {
            store.apply(|state| {
                state.context_menu = None;
                if let Some(idx) = state.items.iter().position(|m| m.primary_path == target) {
                    state.focus_selection_on(idx);
                }
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.insert(RevisionDomain::Selection);
                ((), ap)
            });
            let msg = match reveal_in_file_manager(Path::new(&target)) {
                Ok(()) => "已打开所在文件夹".to_owned(),
                Err(e) => format!("打开文件夹失败：{e}"),
            };
            store.apply(|state| {
                state.set_status_message(msg.clone());
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.insert(RevisionDomain::Selection);
                ap.push_notice(Notice::Status { text: msg });
                (ap.clone(), ap)
            })
        }
        A::ConfirmSubject(n) => {
            let (ap, sync_lib) = store.apply(|state| {
                state.context_menu = None;
                if let Some(idx) = state.items.iter().position(|m| m.primary_path == target) {
                    state.focus_selection_on(idx);
                }
                state.selected_subject_index = Some(n);
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.insert(RevisionDomain::Selection);
                let confirmed = state.review_confirm_subject().is_some();
                if confirmed {
                    let msg = format!("已确认主体 #{}", n + 1);
                    state.set_status_message(msg.clone());
                    ap.insert(RevisionDomain::Library);
                    ap.insert(RevisionDomain::Pipeline);
                    ap.insert(RevisionDomain::Preview);
                    ap.push_notice(Notice::Status { text: msg });
                }
                ((ap.clone(), confirmed), ap)
            });
            if sync_lib {
                store.read(crate::host_library::sync_snapshot_from_state);
            }
            ap
        }
        A::CorrectSubject(n) => store.apply(|state| {
            state.context_menu = None;
            if let Some(idx) = state.items.iter().position(|m| m.primary_path == target) {
                state.focus_selection_on(idx);
            }
            state.selected_subject_index = Some(n);
            state.try_open_dialog(ActiveDialog::PluginModal {
                plugin_id: "com.pitta.ext.recognition-workbench".to_owned(),
                slot_id: "species_correct".to_owned(),
            });
            let mut ap = Applied::domain(RevisionDomain::View);
            ap.insert(RevisionDomain::Selection);
            ap.insert(RevisionDomain::Preview);
            (ap.clone(), ap)
        }),
        A::DeleteSubject(n) => {
            store.apply(|state| {
                state.context_menu = None;
                if let Some(idx) = state.items.iter().position(|m| m.primary_path == target) {
                    state.focus_selection_on(idx);
                }
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.insert(RevisionDomain::Selection);
                ((), ap)
            });
            let ap = store.apply_command(Command::DeleteSubject(n));
            if ap.domains.contains(RevisionDomain::Library) {
                store.read(crate::host_library::sync_snapshot_from_state);
            }
            ap
        }
        _ => store.apply_command(Command::RunContextMenuItem { id }),
    }
}

/// 调用系统文件管理器打开并选中指定文件（Windows `explorer.exe /select,` / macOS `open -R` / Linux `xdg-open`）。
fn reveal_in_file_manager(path: &Path) -> Result<(), String> {
    let clean = crate::clipboard::strip_windows_verbatim_prefix(path.to_path_buf());
    #[cfg(windows)]
    {
        let mut cmd = std::process::Command::new("explorer.exe");
        if clean.is_file() {
            cmd.arg(format!("/select,{}", clean.display()));
        } else {
            let dir = clean.parent().unwrap_or(&clean);
            cmd.arg(dir);
        }
        cmd.spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("open");
        if clean.is_file() {
            cmd.arg("-R").arg(&clean);
        } else {
            cmd.arg(clean.parent().unwrap_or(&clean));
        }
        cmd.spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = if clean.is_dir() {
            clean.as_path()
        } else {
            clean.parent().unwrap_or(clean.as_path())
        };
        std::process::Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// 同步一条变更后的 `CaptureMeta` 识别信息写回 `folder_db`（及 `global_db`），供物种批操作复用。
fn persist_meta_recognition_to_dbs(
    folder_db: Option<&photo_engine::folder_db::FolderDb>,
    global_db: Option<&photo_engine::global_db::GlobalDb>,
    current_dir: Option<&Path>,
    meta: &photo_domain::CaptureMeta,
    new_status: photo_domain::RecognitionStatus,
    clear_if_empty: bool,
) {
    let rel_path =
        pitta_state::state::rel_path_for_capture(current_dir, &meta.primary_path);
    let existing = folder_db.and_then(|db| db.get_recognition(&rel_path).ok().flatten());
    if clear_if_empty && meta.subjects.is_empty() && meta.taxon_name.is_none() {
        if let Some(db) = folder_db {
            let _ = db.delete_recognitions(std::slice::from_ref(&rel_path));
        }
        if let (Some(gdb), Some(dir)) = (global_db, current_dir) {
            let (folder_str, file_rel) =
                photo_engine::global_db::canonical_photo_key(dir, &rel_path);
            let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &[]);
        }
        return;
    }
    let mut rec = existing.unwrap_or_else(|| photo_domain::Recognition {
        status: new_status,
        taxon: None,
        class_index: None,
        confidence: None,
        bbox: meta.taxon_bbox.or_else(|| meta.subjects.first().map(|s| s.bbox)),
        candidates: Vec::new(),
        failure_stage: photo_domain::RecognitionFailureStage::None,
        recognized_at: photo_engine::species_decisions::now_iso_utc(),
        subjects: Vec::new(),
        ..Default::default()
    });
    rec.status = new_status;
    rec.taxon = meta.taxon_name.as_deref().and_then(|cn| {
        let latin = meta
            .subjects
            .first()
            .map(|s| s.latin_name.trim())
            .filter(|l| !l.is_empty());
        photo_domain::TaxonMatch::custom(cn, latin)
    });
    rec.subjects = meta
        .subjects
        .iter()
        .map(|s| {
            let prev_cand = rec
                .subjects
                .iter()
                .find(|rs| rs.index == s.index)
                .map(|rs| rs.candidates.clone())
                .unwrap_or_default();
            let prev_backend = rec
                .subjects
                .iter()
                .find(|rs| rs.index == s.index)
                .and_then(|rs| rs.backend.clone());
            let latin = (!s.latin_name.trim().is_empty()).then_some(s.latin_name.as_str());
            photo_domain::SubjectRecognition {
                index: s.index,
                bbox: s.bbox,
                taxon: photo_domain::TaxonMatch::custom(&s.display_name, latin),
                class_index: None,
                confidence: s.confidence,
                candidates: prev_cand,
                failure: s.failure,
                source: s.source,
                verified: s.verified,
                backend: prev_backend,
            }
        })
        .collect();
    if let Some(db) = folder_db {
        let _ = db.upsert_recognition(&rel_path, &rec);
    }
    if let (Some(gdb), Some(dir)) = (global_db, current_dir) {
        let (folder_str, file_rel) =
            photo_engine::global_db::canonical_photo_key(dir, &rel_path);
        let rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
            &folder_str,
            &file_rel,
            &rec,
            meta.date_taken.as_deref(),
            meta.gps_lat,
            meta.gps_lon,
            None,
            None,
        );
        let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
    }
}

/// 在指定 `StateStore` 上执行物种级批量核验命令（`ConfirmSpecies` / `RenameSpecies` / `ExcludeSpecies`）。
pub fn mutate_species_on(store: &StateStore, command: &str) -> Option<JsonValue> {
    let value: JsonValue = serde_json::from_str(command).ok()?;
    let kind = value.get("kind").and_then(JsonValue::as_str)?;
    if !matches!(kind, "ConfirmSpecies" | "RenameSpecies" | "ExcludeSpecies") {
        return None;
    }
    let Some(species_raw) = value.get("species").and_then(JsonValue::as_str) else {
        return Some(species_error_json(format!("命令 {kind} 缺少 species")));
    };
    let species = species_raw.trim().to_owned();
    if species.is_empty() {
        return Some(species_error_json(format!("命令 {kind} 的 species 不能为空")));
    }

    match kind {
        "ConfirmSpecies" => {
            let affected = store.apply(|state| {
                let mut count = 0u64;
                let mut touched: Vec<usize> = Vec::new();
                for (idx, meta) in state.items.iter_mut().enumerate() {
                    let match_taxon = meta
                        .taxon_name
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|n| n == species);
                    let match_subj = meta
                        .subjects
                        .iter()
                        .any(|s| s.display_name.trim() == species);
                    if !match_taxon && !match_subj {
                        continue;
                    }
                    for subj in &mut meta.subjects {
                        if subj.display_name.trim() == species || match_taxon {
                            subj.verified = true;
                            subj.failure = photo_domain::RecognitionFailureStage::None;
                        }
                    }
                    if match_taxon || !meta.subjects.is_empty() {
                        meta.recognition_status = Some(photo_domain::RecognitionStatus::Confirmed);
                    }
                    touched.push(idx);
                    count += 1;
                }
                for idx in touched {
                    persist_meta_recognition_to_dbs(
                        state.folder_db.as_ref(),
                        state.global_db.as_ref(),
                        state.current_dir.as_deref(),
                        &state.items[idx],
                        photo_domain::RecognitionStatus::Confirmed,
                        false,
                    );
                }
                let mut applied = Applied::domain(RevisionDomain::View);
                if count > 0 {
                    state.bump_library_content_revision();
                    state.recompute_pipeline();
                    crate::host_library::sync_snapshot_from_state(state);
                    applied.insert(RevisionDomain::Library);
                    applied.insert(RevisionDomain::Pipeline);
                }
                if let Some(db) = state.global_db.as_ref() {
                    let now = photo_engine::species_decisions::now_iso_utc();
                    let _ = db.accept_species(&species, Some(&species), &now);
                }
                let msg = format!("已确认 {species}（{count} 张）");
                state.set_status_message(msg.clone());
                applied.push_notice(pitta_state::Notice::Status { text: msg });
                (count, applied)
            });
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("affected".into(), JsonValue::from(affected));
            out.insert("revision".into(), JsonValue::from(store.commit_revision()));
            out.insert(
                "domains".into(),
                JsonValue::Array(vec![
                    JsonValue::from("library"),
                    JsonValue::from("pipeline"),
                    JsonValue::from("view"),
                ]),
            );
            Some(JsonValue::Object(out))
        }
        "RenameSpecies" => {
            let Some(target_raw) = value.get("targetSpecies").and_then(JsonValue::as_str) else {
                return Some(species_error_json("命令 RenameSpecies 缺少 targetSpecies"));
            };
            let target_species = target_raw.trim().to_owned();
            if target_species.is_empty() {
                return Some(species_error_json("命令 RenameSpecies 的 targetSpecies 不能为空"));
            }
            let target_latin_opt = value
                .get("targetLatin")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let prot_index = photo_engine::protection::ProtectionIndex::global();
            let resolved_latin = target_latin_opt
                .or_else(|| prot_index.latin_for_cn(&target_species).map(str::to_owned))
                .unwrap_or_default();
            let affected = store.apply(|state| {
                let mut count = 0u64;
                let mut touched: Vec<usize> = Vec::new();
                for (idx, meta) in state.items.iter_mut().enumerate() {
                    let match_taxon = meta
                        .taxon_name
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|n| n == species);
                    let match_subj = meta
                        .subjects
                        .iter()
                        .any(|s| s.display_name.trim() == species);
                    if !match_taxon && !match_subj {
                        continue;
                    }
                    if match_taxon {
                        meta.taxon_name = Some(target_species.clone());
                    }
                    let mut updated_any_subj = false;
                    for subj in &mut meta.subjects {
                        if subj.display_name.trim() == species {
                            subj.display_name = target_species.clone();
                            subj.latin_name = resolved_latin.clone();
                            subj.source = photo_domain::SubjectSource::Manual;
                            subj.verified = true;
                            subj.failure = photo_domain::RecognitionFailureStage::None;
                            updated_any_subj = true;
                        }
                    }
                    if !updated_any_subj {
                        if let Some(first) = meta.subjects.first_mut() {
                            first.display_name = target_species.clone();
                            first.latin_name = resolved_latin.clone();
                            first.source = photo_domain::SubjectSource::Manual;
                            first.verified = true;
                            first.failure = photo_domain::RecognitionFailureStage::None;
                        }
                    }
                    if match_taxon {
                        meta.recognition_status = Some(photo_domain::RecognitionStatus::Confirmed);
                    }
                    touched.push(idx);
                    count += 1;
                }
                for idx in touched {
                    persist_meta_recognition_to_dbs(
                        state.folder_db.as_ref(),
                        state.global_db.as_ref(),
                        state.current_dir.as_deref(),
                        &state.items[idx],
                        photo_domain::RecognitionStatus::Confirmed,
                        false,
                    );
                }
                if state
                    .active_species_filter()
                    .map(str::trim)
                    .is_some_and(|f| f == species)
                {
                    state.set_species_filter(Some(target_species.clone()));
                }
                let mut applied = Applied::domain(RevisionDomain::View);
                if count > 0 {
                    state.bump_library_content_revision();
                    state.recompute_pipeline();
                    crate::host_library::sync_snapshot_from_state(state);
                    applied.insert(RevisionDomain::Library);
                    applied.insert(RevisionDomain::Pipeline);
                    applied.insert(RevisionDomain::Lifer);
                }
                if let Some(db) = state.global_db.as_ref() {
                    let now = photo_engine::species_decisions::now_iso_utc();
                    let latin_arg = (!resolved_latin.is_empty()).then_some(resolved_latin.as_str());
                    let _ = db.reassign_species_photos(&species, &target_species, latin_arg, &now);
                }
                let msg = format!("已将 {species} 改为 {target_species}（{count} 张）");
                state.set_status_message(msg.clone());
                applied.push_notice(pitta_state::Notice::Status { text: msg });
                (count, applied)
            });
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("affected".into(), JsonValue::from(affected));
            out.insert("revision".into(), JsonValue::from(store.commit_revision()));
            out.insert(
                "domains".into(),
                JsonValue::Array(vec![
                    JsonValue::from("library"),
                    JsonValue::from("pipeline"),
                    JsonValue::from("lifer"),
                    JsonValue::from("view"),
                ]),
            );
            Some(JsonValue::Object(out))
        }
        "ExcludeSpecies" => {
            let affected = store.apply(|state| {
                let mut count = 0u64;
                let mut touched: Vec<usize> = Vec::new();
                for (idx, meta) in state.items.iter_mut().enumerate() {
                    let match_taxon = meta
                        .taxon_name
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|n| n == species);
                    let match_subj = meta
                        .subjects
                        .iter()
                        .any(|s| s.display_name.trim() == species);
                    if !match_taxon && !match_subj {
                        continue;
                    }
                    meta.subjects.retain(|s| s.display_name.trim() != species);
                    if let Some(first) = meta.subjects.first() {
                        let next_name = first.display_name.trim();
                        if !next_name.is_empty() {
                            meta.taxon_name = Some(next_name.to_owned());
                        } else {
                            meta.taxon_name = None;
                            meta.recognition_status =
                                Some(photo_domain::RecognitionStatus::Unrecognized);
                        }
                    } else {
                        meta.taxon_name = None;
                        meta.recognition_status =
                            Some(photo_domain::RecognitionStatus::Unrecognized);
                    }
                    state.lifer_paths.remove(&meta.primary_path);
                    touched.push(idx);
                    count += 1;
                }
                for idx in touched {
                    let status = state.items[idx]
                        .recognition_status
                        .unwrap_or(photo_domain::RecognitionStatus::Unrecognized);
                    persist_meta_recognition_to_dbs(
                        state.folder_db.as_ref(),
                        state.global_db.as_ref(),
                        state.current_dir.as_deref(),
                        &state.items[idx],
                        status,
                        true,
                    );
                }
                if state
                    .active_species_filter()
                    .map(str::trim)
                    .is_some_and(|f| f == species)
                {
                    state.set_species_filter(None);
                }
                let mut applied = Applied::domain(RevisionDomain::View);
                if count > 0 {
                    state.bump_library_content_revision();
                    state.recompute_pipeline();
                    crate::host_library::sync_snapshot_from_state(state);
                    applied.insert(RevisionDomain::Library);
                    applied.insert(RevisionDomain::Pipeline);
                    applied.insert(RevisionDomain::Lifer);
                }
                if let Some(db) = state.global_db.as_ref() {
                    let now = photo_engine::species_decisions::now_iso_utc();
                    let _ = db.reject_species(&species, Some(&species), &now);
                }
                let msg = format!("已排除 {species}（{count} 张）");
                state.set_status_message(msg.clone());
                applied.push_notice(pitta_state::Notice::Status { text: msg });
                (count, applied)
            });
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("affected".into(), JsonValue::from(affected));
            out.insert("revision".into(), JsonValue::from(store.commit_revision()));
            out.insert(
                "domains".into(),
                JsonValue::Array(vec![
                    JsonValue::from("library"),
                    JsonValue::from("pipeline"),
                    JsonValue::from("lifer"),
                    JsonValue::from("view"),
                ]),
            );
            Some(JsonValue::Object(out))
        }
        _ => None,
    }
}

/// 物种级批量操作命令转发：ConfirmSpecies / RenameSpecies / ExcludeSpecies。
fn dispatch_species_op(command: &str) -> Option<JsonValue> {
    with_store(|store| mutate_species_on(store, command))
}

/// 把 `ImportModeConfig` 转成稳定前端标识。
pub fn import_mode_config_name(mode: photo_config::ImportModeConfig) -> &'static str {
    match mode {
        photo_config::ImportModeConfig::Copy => "copy",
        photo_config::ImportModeConfig::Move => "move",
        photo_config::ImportModeConfig::Add => "add",
    }
}

/// 把 `ImportSubdirRule` 转成稳定前端标识。
pub fn import_subdir_rule_config_name(rule: photo_config::ImportSubdirRule) -> &'static str {
    match rule {
        photo_config::ImportSubdirRule::PreserveSource => "preserve_source",
        photo_config::ImportSubdirRule::Flat => "flat",
        photo_config::ImportSubdirRule::ByDateY_Ymd => "by_date_y_ymd",
        photo_config::ImportSubdirRule::ByDateYmd => "by_date_ymd",
        photo_config::ImportSubdirRule::ByDateFlat => "by_date_flat",
    }
}

/// 解析前端导入模式字符串（兼容 `copy` / `move` / `add`）。
pub fn parse_import_mode_config(raw: &str) -> Option<photo_config::ImportModeConfig> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "copy" => Some(photo_config::ImportModeConfig::Copy),
        "move" => Some(photo_config::ImportModeConfig::Move),
        "add" | "in_place" | "inplace" => Some(photo_config::ImportModeConfig::Add),
        _ => None,
    }
}

/// 解析前端导入子目录规则字符串（同时兼容持久化枚举名与 `ImportDialog` 简写别名）。
pub fn parse_import_subdir_rule_config(raw: &str) -> Option<photo_config::ImportSubdirRule> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "preserve_source" | "preserve" | "species" | "taxon" => {
            Some(photo_config::ImportSubdirRule::PreserveSource)
        }
        "flat" | "none" | "" => Some(photo_config::ImportSubdirRule::Flat),
        "by_date_y_ymd" | "y_ymd" | "date_y_ymd" => {
            Some(photo_config::ImportSubdirRule::ByDateY_Ymd)
        }
        "by_date_ymd" | "date_ymd" | "year_month" | "yearmonth" | "ym" | "date_ym" => {
            Some(photo_config::ImportSubdirRule::ByDateYmd)
        }
        "by_date_flat" | "date" | "date_flat" | "ymd" => {
            Some(photo_config::ImportSubdirRule::ByDateFlat)
        }
        _ => None,
    }
}

/// 序列化当前 `AppConfig.import` 为 `StateApi.importConfig()` 返回体。
pub fn import_config_json(app_config: &photo_config::AppConfig) -> JsonValue {
    let imp = app_config.import.clone().clamped();
    let mut out = serde_json::Map::new();
    out.insert(
        "lastDestination".into(),
        match imp.last_destination.as_deref() {
            Some(s) => JsonValue::from(s),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "recentDestinations".into(),
        JsonValue::Array(
            imp.recent_destinations
                .into_iter()
                .map(JsonValue::from)
                .collect(),
        ),
    );
    out.insert(
        "mode".into(),
        JsonValue::from(import_mode_config_name(imp.mode)),
    );
    out.insert(
        "subdirRule".into(),
        JsonValue::from(import_subdir_rule_config_name(imp.subdir_rule)),
    );
    out.insert("nameTemplate".into(), JsonValue::from(imp.name_template));
    out.insert(
        "skipDuplicates".into(),
        JsonValue::from(imp.skip_duplicates),
    );
    out.insert("pairRawAndXmp".into(), JsonValue::from(imp.pair_raw_and_xmp));
    out.insert("recursive".into(), JsonValue::from(imp.recursive));
    out.insert(
        "autoOpenDestination".into(),
        JsonValue::from(imp.auto_open_destination),
    );
    out.insert("autoRecognize".into(), JsonValue::from(imp.auto_recognize));
    JsonValue::Object(out)
}

/// 将 `SaveImportConfig` JSON 补丁应用到 `ImportConfig` 并执行规范化钳制。
pub(crate) fn apply_import_config_patch(
    imp: &mut photo_config::ImportConfig,
    value: &JsonValue,
) -> Result<(), String> {
    let has_explicit_recent = match value.get("recentDestinations") {
        None | Some(JsonValue::Null) => false,
        Some(JsonValue::Array(arr)) => {
            let mut list = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item
                    .as_str()
                    .ok_or_else(|| "命令 SaveImportConfig 的 recentDestinations 元素必须为字符串".to_owned())?;
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    list.push(trimmed.to_owned());
                }
            }
            imp.recent_destinations = list;
            true
        }
        Some(_) => {
            return Err("命令 SaveImportConfig 的 recentDestinations 必须为数组".to_owned());
        }
    };

    if let Some(last_val) = value.get("lastDestination") {
        match last_val {
            JsonValue::Null => {
                imp.last_destination = None;
            }
            JsonValue::String(s) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    imp.last_destination = None;
                } else if !has_explicit_recent {
                    imp.record_destination(trimmed);
                } else {
                    imp.last_destination = Some(trimmed.to_owned());
                }
            }
            _ => {
                return Err(
                    "命令 SaveImportConfig 的 lastDestination 必须为字符串或 null".to_owned(),
                );
            }
        }
    }

    if let Some(rec_dest) = value
        .get("recordDestination")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        imp.record_destination(rec_dest);
    }

    if let Some(mode_val) = value.get("mode")
        && !mode_val.is_null()
    {
        let raw = mode_val
            .as_str()
            .ok_or_else(|| "命令 SaveImportConfig 的 mode 必须为字符串".to_owned())?;
        imp.mode = parse_import_mode_config(raw)
            .ok_or_else(|| format!("未知导入模式: {raw}"))?;
    }

    if let Some(rule_val) = value.get("subdirRule")
        && !rule_val.is_null()
    {
        let raw = rule_val
            .as_str()
            .ok_or_else(|| "命令 SaveImportConfig 的 subdirRule 必须为字符串".to_owned())?;
        imp.subdir_rule = parse_import_subdir_rule_config(raw)
            .ok_or_else(|| format!("未知子目录规则: {raw}"))?;
    }

    if let Some(tpl_val) = value
        .get("nameTemplate")
        .or_else(|| value.get("template"))
        && !tpl_val.is_null()
    {
        let raw = tpl_val
            .as_str()
            .ok_or_else(|| "命令 SaveImportConfig 的 nameTemplate 必须为字符串".to_owned())?;
        imp.name_template = raw.to_owned();
    }

    let read_opt_bool = |key: &str| -> Result<Option<bool>, String> {
        match value.get(key) {
            None | Some(JsonValue::Null) => Ok(None),
            Some(JsonValue::Bool(b)) => Ok(Some(*b)),
            Some(_) => Err(format!("命令 SaveImportConfig 的 {key} 必须为布尔值")),
        }
    };

    if let Some(b) = read_opt_bool("skipDuplicates")? {
        imp.skip_duplicates = b;
    }
    if let Some(b) = read_opt_bool("pairRawAndXmp")? {
        imp.pair_raw_and_xmp = b;
    }
    if let Some(b) = read_opt_bool("recursive")? {
        imp.recursive = b;
    }
    if let Some(b) = read_opt_bool("autoOpenDestination")? {
        imp.auto_open_destination = b;
    }
    if let Some(b) = read_opt_bool("autoRecognize")? {
        imp.auto_recognize = b;
    }
    if let Some(cols) = value.get("columns").and_then(JsonValue::as_u64) {
        imp.columns = cols as u32;
    }

    *imp = imp.clone().clamped();
    Ok(())
}

/// 在指定 `StateStore` 上执行 `SaveImportConfig` 状态命令并落盘配置。
pub fn save_import_config_on(store: &StateStore, command: &str) -> Option<JsonValue> {
    let value: JsonValue = serde_json::from_str(command).ok()?;
    let kind = value.get("kind").and_then(JsonValue::as_str)?;
    if kind != "SaveImportConfig" {
        return None;
    }
    let outcome = store.apply(|state| {
        let mut next = state.app_config.import.clone();
        match apply_import_config_patch(&mut next, &value) {
            Ok(()) => {
                state.app_config.import = next;
                state.save_config();
                let snap = import_config_json(&state.app_config);
                (Ok(snap), Applied::domain(RevisionDomain::View))
            }
            Err(err) => (Err(err), Applied::none()),
        }
    });
    match outcome {
        Ok(snap) => {
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("revision".into(), JsonValue::from(store.commit_revision()));
            out.insert(
                "domains".into(),
                JsonValue::Array(vec![JsonValue::from("view")]),
            );
            out.insert("importConfig".into(), snap);
            Some(JsonValue::Object(out))
        }
        Err(err) => Some(error_json(err)),
    }
}

fn dispatch_import_config_op(command: &str) -> Option<JsonValue> {
    with_store(|store| save_import_config_on(store, command))
}

/// 纯只读判定 `StateApi::dispatch` 是否支持某个 `kind` 命令名（零副作用）。
pub fn is_supported_command_kind(kind: &str) -> bool {
    matches!(
        kind,
        // 文件/任务板命令（dispatch_file_op）
        "DeleteSelected"
            | "ConfirmPluginTrash"
            | "RunImageTaggers"
            | "BatchCopy"
            | "BatchMove"
            | "RenameFiles"
            | "ImportFolder"
            | "IngestInPlace"
            | "ExportFolder"
            | "RecognizeSelected"
            | "RecognizeAllUnrecognized"
            | "ReRecognizeAll"
            | "RecognizeRegion"
            | "CancelRegionRecognize"
            | "ExtractEmbeddings"
            | "FindSimilar"
            | "RequestMediaPreview"
            | "OpenMediaExternal"
            | "OpenExternal"
            | "StartCopy"
            | "CancelCopy"
            // 插件转发命令（dispatch_plugin_op）
            | "ListPlugins"
            | "PluginSlot"
            | "PluginOverlayAction"
            | "PluginGroupActions"
            // 物种批处理命令（dispatch_species_op）
            | "ConfirmSpecies"
            | "RenameSpecies"
            | "ExcludeSpecies"
            // 纯状态命令（parse_command）
            | "SelectSingle"
            | "ToggleSelect"
            | "SelectRange"
            | "SelectAll"
            | "DeselectAll"
            | "SetSort"
            | "SetSortBy"
            | "SetSearchQuery"
            | "ClearSearchQuery"
            | "SetViewMode"
            | "EnterCropMode"
            | "CommitCrop"
            | "CancelCrop"
            | "ZoomPreviewStep"
            | "SetAdjustField"
            | "StepAdjustField"
            | "ResetAdjustField"
            | "ResetAllAdjustments"
            | "SetPreviewView"
            | "NavigateStackGroup"
            | "NavigateIntraStack"
            | "NavigateStackMember"
            | "SelectStackMember"
            | "PromoteStackLeader"
            | "OpenSpeciesCorrect"
            | "OpenPhotoContextMenu"
            | "CloseContextMenu"
            | "MoveContextMenuSelection"
            | "OpenDialog"
            | "CloseDialog"
            | "SetStatusMessage"
            | "SetGridColumns"
            | "SetLightsOut"
            | "CycleLightsOut"
            | "RecomputePipeline"
            | "ToggleSemanticChip"
            | "ClearSemanticState"
            | "SetSetting"
            | "RunContextMenuItem"
            | "SetRating"
            | "SetFlag"
            | "SetColorLabel"
            | "Undo"
            | "CopyAdjustments"
            | "PasteAdjustments"
            | "NavigateFirst"
            | "NavigateLast"
            | "ToggleSlideshowPlay"
            | "ResetPreviewZoom"
            | "ToggleOneToOne"
            | "ToggleCompare"
            | "ToggleBbox"
            | "ToggleFocus"
            | "ToggleClipping"
            | "CycleFocusPeaking"
            | "SetFocusPeakingMode"
            | "CycleFocusPeakingColor"
            | "CycleFocusPeakingSensitivity"
            | "ToggleShadowBoost"
            | "ToggleThemeMode"
            | "SetCropRect"
            | "SetCropRotation"
            | "ResetCrop"
            | "CycleCropGuide"
            | "FlipCropGuideOrientation"
            | "FlipCropOrientation"
            | "ToggleCropAspectLock"
            | "CycleCropOverlayVisibility"
            | "ToggleCropStraighten"
            | "Rotate90Cw"
            | "Rotate90Ccw"
            | "FlipHorizontal"
            | "FlipVertical"
            | "ReviewPrevSubject"
            | "ReviewNextSubject"
            | "ReviewPickCandidate"
            | "ReviewConfirmSubject"
            | "ReviewConfirmAllSubjects"
            | "ReviewSkipSubject"
            | "ReviewConfirmSpeciesCluster"
            | "ReviewSetManualSpecies"
            | "ReviewDeleteSubject"
            | "ReviewExit"
            | "ReviewNextPhoto"
            | "ReviewPrevPhoto"
            | "SetShowBbox"
            | "SetMediaKind"
            | "SetFormatFilter"
            | "SetFlagFilter"
            | "SetColorFilter"
            | "SetRecognitionFilter"
            | "SetQuickFilter"
            | "SetStackMode"
            | "ToggleBatchIgnoreFilter"
            | "ClearAllFilters"
            | "SetMinRating"
            | "ToggleFavoriteDir"
            | "RemoveRecentDir"
            | "ApplyAdjustmentsToSelection"
            | "ReusePreviousAdjustments"
            | "ToggleRegionSelect"
            | "CenterSubject"
            | "ToggleSemanticBar"
            | "SetSpeciesFilter"
            | "SetLocationFilter"
            | "SetClientTitleBar"
            | "AddKeyword"
            | "RemoveKeyword"
            | "CancelPluginTrash"
            | "SelectSubject"
            | "DeleteSubject"
            | "SaveAdjustPreset"
            | "ApplyAdjustPreset"
            | "DeleteAdjustPreset"
            | "SaveExportPreset"
            | "DeleteExportPreset"
            | "SetSimilarityThreshold"
            | "ExitSimilaritySearch"
            | "SaveImportConfig"
    )
}

/// 文件操作命令转交任务板：命中则返回任务板的 JSON，未命中返回 None。
fn dispatch_file_op(command: &str) -> Option<JsonValue> {
    let value: JsonValue = serde_json::from_str(command).ok()?;
    let kind = value.get("kind").and_then(JsonValue::as_str)?;
    let require_delete_confirmed = || -> Result<(), JsonValue> {
        if value.get("confirmed").and_then(JsonValue::as_bool) == Some(true) {
            Ok(())
        } else {
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(false));
            out.insert(
                "error".into(),
                JsonValue::from("删除操作需要显式确认参数 confirmed: true"),
            );
            Err(JsonValue::Object(out))
        }
    };
    match kind {
        "DeleteSelected" => match require_delete_confirmed() {
            Ok(()) => Some(crate::tasks::delete_selected_with_request(command)),
            Err(err) => Some(err),
        },
        "ConfirmPluginTrash" => match require_delete_confirmed() {
            Ok(()) => Some(crate::tasks::TaskApi::trash_pending_plugin_paths()),
            Err(err) => Some(err),
        },
        "RunImageTaggers" => Some(crate::tasks::TaskApi::run_pose_tagger_selected()),
        "BatchCopy" => Some(crate::tasks::TaskApi::copy_selected(command.to_owned())),
        "BatchMove" => Some(crate::tasks::TaskApi::move_selected(command.to_owned())),
        "RenameFiles" => Some(crate::tasks::TaskApi::rename_selected(command.to_owned())),
        "ImportFolder" => Some(crate::tasks::TaskApi::import_folder(command.to_owned())),
        "IngestInPlace" => Some(crate::tasks::TaskApi::ingest_in_place(command.to_owned())),
        "ExportFolder" => Some(crate::tasks::TaskApi::export_folder(command.to_owned())),
        "RecognizeSelected" => Some(crate::tasks::TaskApi::recognize_selected()),
        "RecognizeAllUnrecognized" => Some(crate::tasks::TaskApi::recognize_all(false)),
        "ReRecognizeAll" => {
            let force = value
                .get("force")
                .and_then(JsonValue::as_bool)
                .unwrap_or(true);
            Some(crate::tasks::TaskApi::recognize_all(force))
        }
        "RecognizeRegion" => match crate::tasks::parse_region_bbox(&value) {
            Ok(bbox) => {
                let model_override = crate::tasks::parse_request_classifier_model(&value);
                Some(crate::tasks::start_region_recognize_with_model(
                    bbox,
                    model_override.as_deref(),
                ))
            }
            Err(err) => {
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(false));
                out.insert("error".into(), JsonValue::from(err));
                Some(JsonValue::Object(out))
            }
        },
        "CancelRegionRecognize" => Some(crate::tasks::cancel_region_recognize()),
        "ExtractEmbeddings" => Some(crate::tasks::TaskApi::extract_embeddings()),
        "FindSimilar" => {
            let plan = with_store(|store| {
                store.read(|state| {
                    let primary = state.primary_selected_meta()?.primary_path.clone();
                    let dir = state.current_dir.as_deref();
                    let rel = pitta_state::state::rel_path_for_capture(dir, &primary);
                    let has_primary = state.photo_embeddings.contains_key(&rel);
                    let total_candidates = state
                        .items
                        .iter()
                        .filter(|m| !m.is_empty_source() && !m.is_non_image() && m.primary_format != "OTHER")
                        .count();
                    let other_cached = state
                        .photo_embeddings
                        .keys()
                        .filter(|k| k.as_str() != rel)
                        .count();
                    let needs_extract = !has_primary || (total_candidates > 1 && other_cached == 0);
                    Some((primary, needs_extract))
                })
            });
            match plan {
                Some((primary, true)) => {
                    Some(crate::tasks::start_extract_embeddings_task(true, Some(primary)))
                }
                Some((_, false)) => None,
                None => None,
            }
        }
        "RequestMediaPreview" => {
            let idx = value
                .get("index")
                .and_then(JsonValue::as_u64)
                .map(|i| i as usize);
            let path = value
                .get("path")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            Some(crate::tasks::request_media_preview(idx, path))
        }
        "OpenMediaExternal" | "OpenExternal" => {
            let path = value
                .get("path")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            Some(crate::tasks::open_media_external(path))
        }
        "StartCopy" => {
            // 若携带非空 dest 参数直接启动；否则回退使用 state.copy.dest_dir。
            let has_dest = value
                .get("dest")
                .and_then(JsonValue::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            if has_dest {
                Some(crate::tasks::TaskApi::copy_selected(command.to_owned()))
            } else {
                let stored_dest = with_store(|store| {
                    store.read(|s| {
                        s.copy
                            .dest_dir
                            .as_ref()
                            .map(|p| p.to_string_lossy().to_string())
                    })
                });
                if let Some(dest) = stored_dest {
                    let mut req = value.as_object().cloned().unwrap_or_default();
                    req.insert("dest".into(), JsonValue::from(dest));
                    Some(crate::tasks::TaskApi::copy_selected(
                        JsonValue::Object(req).to_string(),
                    ))
                } else {
                    None
                }
            }
        }
        "CancelCopy" => {
            let cancel_res = crate::tasks::TaskApi::cancel("copy".to_owned());
            let cancelled_task = cancel_res
                .get("cancelled")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            let revision = with_store(|store| {
                let mut ap = store.apply_command(Command::CancelCopy);
                if cancelled_task {
                    store.apply(|state| {
                        state.set_status_message("已取消复制任务".to_owned());
                        ap.insert(RevisionDomain::View);
                        ap.insert(RevisionDomain::Tasks);
                        ap.push_notice(Notice::Status {
                            text: "已取消复制任务".to_owned(),
                        });
                        ((), ap.clone())
                    });
                }
                store.commit_revision()
            });
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("cancelled".into(), JsonValue::from(cancelled_task));
            out.insert("revision".into(), JsonValue::from(revision));
            out.insert(
                "domains".into(),
                JsonValue::Array(vec![JsonValue::from("view"), JsonValue::from("tasks")]),
            );
            Some(JsonValue::Object(out))
        }
        _ => None,
    }
}


/// 读取浮点参数。
fn get_f32(value: &JsonValue, key: &str, kind: &str) -> Result<f32, String> {
    value
        .get(key)
        .and_then(JsonValue::as_f64)
        .map(|v| v as f32)
        .ok_or_else(|| format!("命令 {kind} 缺少 {key}"))
}

/// 解析旗标参数：`{ flag: "pick" | "reject" | null }`。
fn parse_flag(value: &JsonValue, kind: &str) -> Result<Option<photo_domain::Flag>, String> {
    let raw = value
        .get("flag")
        .ok_or_else(|| format!("命令 {kind} 缺少 flag"))?;
    match raw {
        JsonValue::Null => Ok(None),
        JsonValue::String(s) => match s.as_str() {
            "pick" => Ok(Some(photo_domain::Flag::Pick)),
            "reject" => Ok(Some(photo_domain::Flag::Reject)),
            "none" | "clear" | "" => Ok(None),
            other => Err(format!("未知 flag: {other}")),
        },
        other => Err(format!("未知 flag: {other}")),
    }
}

/// 解析色标参数：`{ label }` 或 `{ color }`。
fn parse_color_label(value: &JsonValue, kind: &str) -> Result<photo_domain::ColorLabel, String> {
    let raw = value
        .get("label")
        .or_else(|| value.get("color"))
        .and_then(JsonValue::as_str)
        .ok_or_else(|| format!("命令 {kind} 缺少 label"))?;
    match raw {
        "none" => Ok(photo_domain::ColorLabel::None),
        "red" => Ok(photo_domain::ColorLabel::Red),
        "yellow" => Ok(photo_domain::ColorLabel::Yellow),
        "green" => Ok(photo_domain::ColorLabel::Green),
        "blue" => Ok(photo_domain::ColorLabel::Blue),
        "purple" => Ok(photo_domain::ColorLabel::Purple),
        other => Err(format!("未知 color_label: {other}")),
    }
}

/// 读取带符号整数参数：`{ delta }`。
fn get_i64(value: &JsonValue, key: &str, kind: &str) -> Result<i64, String> {
    value
        .get(key)
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| format!("命令 {kind} 缺少 {key}"))
}

/// 解析排序方式：`{ by }`，取值用 SortBy 的稳定标识（如 `file_name`）。
fn parse_sort_by(value: &JsonValue, kind: &str) -> Result<photo_domain::SortBy, String> {
    let by = value
        .get("by")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| format!("命令 {kind} 缺少 by"))?;
    photo_domain::SortBy::from_str(by).ok_or_else(|| format!("未知 sort_by: {by}"))
}

/// 解析排序方向：`{ direction }`，取值 `asc` 或 `desc`。
fn parse_sort_direction(value: &JsonValue, kind: &str) -> Result<photo_domain::SortDirection, String> {
    let direction = value
        .get("direction")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| format!("命令 {kind} 缺少 direction"))?;
    match direction {
        "asc" => Ok(photo_domain::SortDirection::Ascending),
        "desc" => Ok(photo_domain::SortDirection::Descending),
        other => Err(format!("未知 sort_direction: {other}")),
    }
}

/// 解析调整字段：`{ field }`，取值用字段名小写（如 `exposure`、`contrast`）。
fn parse_adjust_field(value: &JsonValue, kind: &str) -> Result<AdjustField, String> {
    let field = value
        .get("field")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| format!("命令 {kind} 缺少 field"))?;
    match field {
        "exposure" => Ok(AdjustField::Exposure),
        "contrast" => Ok(AdjustField::Contrast),
        "saturation" => Ok(AdjustField::Saturation),
        "shadows" => Ok(AdjustField::Shadows),
        "highlights" => Ok(AdjustField::Highlights),
        "temperature" => Ok(AdjustField::Temperature),
        "tint" => Ok(AdjustField::Tint),
        other => Err(format!("未知 adjust_field: {other}")),
    }
}

/// 解析关灯档位：`{ mode }`，取值 `off`、`dim` 或 `blackout`。
fn parse_lights_out(value: &JsonValue, kind: &str) -> Result<LightsOutMode, String> {
    let mode = value
        .get("mode")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| format!("命令 {kind} 缺少 mode"))?;
    match mode {
        "off" => Ok(LightsOutMode::Off),
        "dim" => Ok(LightsOutMode::Dim),
        "blackout" => Ok(LightsOutMode::Blackout),
        other => Err(format!("未知 lights_out: {other}")),
    }
}

/// 解析媒体类型筛选：`{ mediaKind: "all" | "image" | "video" | "audio" }`。
fn parse_media_kind_filter(
    value: &JsonValue,
    kind: &str,
) -> Result<Option<photo_domain::MediaKind>, String> {
    let raw = value
        .get("mediaKind")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| format!("命令 {kind} 缺少 mediaKind"))?;
    match raw {
        "all" => Ok(None),
        "image" => Ok(Some(photo_domain::MediaKind::Image)),
        "video" => Ok(Some(photo_domain::MediaKind::Video)),
        "audio" => Ok(Some(photo_domain::MediaKind::Audio)),
        other => Err(format!("未知 mediaKind: {other}")),
    }
}

/// 解析快捷筛选：`{ filter: "all" | "pick" | "review" | "unrecognized" }`。
fn parse_quick_filter(value: &JsonValue, kind: &str) -> Result<QuickFilter, String> {
    let raw = value
        .get("filter")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| format!("命令 {kind} 缺少 filter"))?;
    match raw {
        "all" => Ok(QuickFilter::All),
        "pick" => Ok(QuickFilter::Pick),
        "review" => Ok(QuickFilter::Review),
        "unrecognized" => Ok(QuickFilter::Unrecognized),
        other => Err(format!("未知 quickFilter: {other}")),
    }
}

/// 解析堆叠模式：`{ mode: "none" | "by_file_name" | "by_time" }`。
fn parse_stack_mode(value: &JsonValue, kind: &str) -> Result<StackMode, String> {
    let raw = value
        .get("mode")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| format!("命令 {kind} 缺少 mode"))?;
    match raw {
        "none" => Ok(StackMode::None),
        "by_file_name" => Ok(StackMode::ByFileName),
        "by_time" => Ok(StackMode::ByTime),
        other => Err(format!("未知 stackMode: {other}")),
    }
}

/// 解析语义芯片：`{ chip }`，取值用小写下划线（如 `in_flight`）。
fn parse_semantic_chip(
    value: &JsonValue,
    kind: &str,
) -> Result<photo_engine::semantic_search::SemanticChip, String> {
    use photo_engine::semantic_search::SemanticChip;
    let chip = value
        .get("chip")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| format!("命令 {kind} 缺少 chip"))?;
    match chip {
        "in_flight" => Ok(SemanticChip::InFlight),
        "flock" => Ok(SemanticChip::Flock),
        "sharp_focus" => Ok(SemanticChip::SharpFocus),
        "telephoto_close_up" => Ok(SemanticChip::TelephotoCloseUp),
        "wide_habitat" => Ok(SemanticChip::WideHabitat),
        "backlit" => Ok(SemanticChip::Backlit),
        "feeding_nesting" => Ok(SemanticChip::FeedingNesting),
        "water_wetland" => Ok(SemanticChip::WaterWetland),
        other => Err(format!("未知 semantic_chip: {other}")),
    }
}

/// 解析对话框：`{ dialog: { kind, ... } }`；Plugins 之外还支持 `batchConfirm { op }` 与 `pluginModal { pluginId, slotId }`。
/// 把活动对话框转成与 `parse_dialog` 对称的 JSON 对象。
fn dialog_json(dialog: &ActiveDialog) -> JsonValue {
    let mut out = serde_json::Map::new();
    let kind = match dialog {
        ActiveDialog::Import => "import",
        ActiveDialog::Settings => "settings",
        ActiveDialog::Export => "export",
        ActiveDialog::DeleteConfirm => "deleteConfirm",
        ActiveDialog::Rename => "rename",
        ActiveDialog::CommandPalette => "commandPalette",
        ActiveDialog::Plugins => "plugins",
        ActiveDialog::PluginTrashConfirm => "pluginTrashConfirm",
        ActiveDialog::BatchConfirm(_) => "batchConfirm",
        ActiveDialog::PluginModal { .. } => "pluginModal",
    };
    out.insert("kind".into(), JsonValue::from(kind));
    if let ActiveDialog::BatchConfirm(op) = dialog {
        let op_name = match op {
            photo_domain::BatchOpType::Copy => "copy",
            photo_domain::BatchOpType::Delete => "delete",
            photo_domain::BatchOpType::Move => "move",
        };
        out.insert("op".into(), JsonValue::from(op_name));
    }
    if let ActiveDialog::PluginModal { plugin_id, slot_id } = dialog {
        out.insert("pluginId".into(), JsonValue::from(plugin_id.as_str()));
        out.insert("slotId".into(), JsonValue::from(slot_id.as_str()));
    }
    JsonValue::Object(out)
}

fn parse_dialog(value: &JsonValue) -> Result<ActiveDialog, String> {
    let dialog = value
        .get("dialog")
        .ok_or_else(|| "命令 OpenDialog 缺少 dialog".to_owned())?;
    let dkind = dialog
        .get("kind")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "dialog 缺少 kind".to_owned())?;
    match dkind {
        "import" => Ok(ActiveDialog::Import),
        "settings" => Ok(ActiveDialog::Settings),
        "export" => Ok(ActiveDialog::Export),
        "deleteConfirm" => Ok(ActiveDialog::DeleteConfirm),
        "rename" => Ok(ActiveDialog::Rename),
        "commandPalette" => Ok(ActiveDialog::CommandPalette),
        "plugins" => Ok(ActiveDialog::Plugins),
        "pluginTrashConfirm" => Ok(ActiveDialog::PluginTrashConfirm),
        "batchConfirm" => match dialog.get("op").and_then(JsonValue::as_str) {
            Some("copy") => Ok(ActiveDialog::BatchConfirm(photo_domain::BatchOpType::Copy)),
            Some("delete") => Ok(ActiveDialog::BatchConfirm(photo_domain::BatchOpType::Delete)),
            Some("move") => Ok(ActiveDialog::BatchConfirm(photo_domain::BatchOpType::Move)),
            other => Err(format!("未知 batch_op: {other:?}")),
        },
        "pluginModal" => Ok(ActiveDialog::PluginModal {
            plugin_id: dialog
                .get("pluginId")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| "pluginModal 缺少 pluginId".to_owned())?
                .to_owned(),
            slot_id: dialog
                .get("slotId")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| "pluginModal 缺少 slotId".to_owned())?
                .to_owned(),
        }),
        other => Err(format!("未知 dialog: {other}")),
    }
}


/// 照片清单单条的 JSON 形状。
///
/// | 字段 | 类型 | 含义 |
/// | --- | --- | --- |
/// | `index` | number | 照片在清单中的序号 |
/// | `name` | string | 文件名（主路径的文件名） |
/// | `path` | string | 主路径（绝对路径） |
/// | `size` | number 或 null | 文件大小（字节） |
/// | `rating` | number | 评分 0-5 |
/// | `flag` | "pick" 或 "reject" 或 null | 旗标 |
/// | `colorLabel` | string | 色标：none、red、yellow、green、blue、purple |
/// | `isVideo` | boolean | 是否视频 |
/// | `stackKey` | string | 所属堆叠组键（无堆叠时为空串） |
/// | `stackActive` | boolean | 是否堆叠组的主成员 |
/// | `stackSize` | number | 堆叠组成员数 |
/// | `thumb` | string 或 null | 缩略图磁盘路径（data URI 由 thumbnail() 给出） |
pub fn item_json(state: &State, index: usize) -> Option<JsonValue> {
    let stack = stack_info(state, index);
    item_json_with_stack(state, index, (stack.0.as_str(), stack.1, stack.2))
}

/// O(1) 纯内存查询照片网格缩略图的绝对文件路径（供 `StateApi.thumbnailPath` 与 `items()` 共用）。
pub(crate) fn cached_thumb_abs_path(state: &State, meta: &photo_domain::CaptureMeta) -> Option<String> {
    let path = state
        .cached_thumb_path(
            &meta.primary_path,
            meta.file_size,
            pitta_imaging::THUMB_SIZE_GRID,
        )
        .or_else(|| state.image_manager.ready_thumb_for_meta(meta))?;
    Some(ensure_absolute_path(path).to_string_lossy().to_string())
}

/// 缩略图的原始绝对磁盘路径（零拷贝、零 Base64、零磁盘读）；未就绪时返回 `null`。
pub fn thumbnail_path_json(state: &State, index: usize) -> JsonValue {
    let Some(meta) = state.items.get(index) else {
        return JsonValue::Null;
    };
    match cached_thumb_abs_path(state, meta) {
        Some(path) => JsonValue::from(path.as_str()),
        None => JsonValue::Null,
    }
}

/// 后台自然尺寸探测的 `in_flight` 守卫：即使 panic 也自动清除在途标记。
struct DimensionInFlightGuard {
    cache: Arc<parking_lot::Mutex<DimensionCache>>,
    key: Option<DimensionCacheKey>,
}

impl Drop for DimensionInFlightGuard {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            self.cache.lock().in_flight.remove(&key);
        }
    }
}

/// 仅读 PNG 24 字节 IHDR 头解析自然尺寸（零像素解码）。
fn read_png_dimensions(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 24];
    file.read_exact(&mut header).ok()?;
    if &header[0..8] != b"\x89PNG\r\n\x1a\n" || &header[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([header[16], header[17], header[18], header[19]]);
    let h = u32::from_be_bytes([header[20], header[21], header[22], header[23]]);
    (w > 0 && h > 0).then_some((w, h))
}

/// 后台轻量化自然尺寸探测（只读文件头/EXIF/已有缓存头，绝不解 RAW 像素）。
fn probe_photo_dimensions_bg(
    photo_path: &Path,
    file_size: Option<u64>,
    cached_thumb: Option<PathBuf>,
    current_dir: Option<PathBuf>,
    default_cache_dir: Option<PathBuf>,
) -> Option<(u32, u32)> {
    let ext = photo_path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    let format = photo_domain::ImageFormat::from_extension(ext);
    if format.as_ref().is_some_and(|f| f.is_other()) {
        return None;
    }
    if matches!(format, Some(photo_domain::ImageFormat::Jpeg))
        && let Some(dims) = photo_engine::thumbnail::read_jpeg_dimensions(photo_path)
    {
        return Some(dims);
    }
    if matches!(format, Some(photo_domain::ImageFormat::Png))
        && let Some(dims) = read_png_dimensions(photo_path)
    {
        return Some(dims);
    }
    if matches!(format, Some(photo_domain::ImageFormat::Raw(_))) {
        // RAW：优先读内嵌 JPEG 预览头（约 1-3ms，给出准确宽高比，不触发 exiftool 或 FlashRaw 解码）。
        if let Ok(bytes) = photo_engine::thumbnail::extract_raw_embedded_jpeg(photo_path)
            && let Some(dims) = photo_engine::thumbnail::jpeg_dimensions(&bytes)
        {
            return Some(dims);
        }
    }
    // 其他格式（TIFF/WebP/无内嵌 RAW）：尝试 EXIF 头读取（不解像素）。
    if let Some(fmt) = format
        && let Ok(exif) = photo_engine::exif::extract_exif(photo_path, &fmt)
        && let (Some(w), Some(h)) = (exif.image_width, exif.image_height)
        && w > 0
        && h > 0
    {
        return Some((w, h));
    }
    // 最终回退：已有磁盘缩略图 JPEG 头（保证预览缩放/平移至少有准确宽高比）。
    let thumb = cached_thumb.filter(|p| p.is_file()).or_else(|| {
        find_existing_thumb_readonly(
            photo_path,
            file_size,
            current_dir.as_deref(),
            default_cache_dir.as_deref(),
        )
    });
    thumb.and_then(|p| photo_engine::thumbnail::read_jpeg_dimensions(&p))
}

/// 异步后台探测自然尺寸：完成后写入 `DIMENSION_CACHE` 并在仍为焦点时发射 `Preview` 事件。
fn spawn_dimension_probe(
    cache: Arc<parking_lot::Mutex<DimensionCache>>,
    wake_hub: Arc<EngineWakeHub>,
    key: DimensionCacheKey,
    cached_thumb: Option<PathBuf>,
    current_dir: Option<PathBuf>,
    default_cache_dir: Option<PathBuf>,
) {
    let run = move || {
        let mut guard_slot = DimensionInFlightGuard {
            cache: cache.clone(),
            key: Some(key.clone()),
        };
        {
            let guard = cache.lock();
            if guard.desired_key.as_ref() != Some(&key) {
                return;
            }
        }
        let dims = probe_photo_dimensions_bg(
            Path::new(&key.path),
            key.file_size,
            cached_thumb,
            current_dir,
            default_cache_dir,
        );
        let should_wake = {
            let mut guard = cache.lock();
            guard_slot.key = None;
            guard.in_flight.remove(&key);
            let has_dims = dims.is_some();
            guard.entries.insert(key.clone(), dims, !has_dims);
            has_dims && guard.desired_key.as_ref() == Some(&key)
        };
        if should_wake {
            wake_hub.notify_preview();
        }
    };
    if nsh_core::element::engine_id().is_some() {
        let _ = nsh_core::prelude::blocking(run);
    } else {
        let _ = std::thread::Builder::new()
            .name("pitta-dim-probe".to_owned())
            .spawn(run);
    }
}

/// O(1) 读取照片自然尺寸：优先 `CaptureMeta` EXIF 字段，其次内存缓存；
/// `spawn_on_miss = true` 时（仅 `selectionInfo()`）未命中则派发后台头探测并返回 `None`。
fn resolve_dimensions_for_meta(
    state: &State,
    meta: &photo_domain::CaptureMeta,
    spawn_on_miss: bool,
) -> Option<(u32, u32)> {
    if let (Some(w), Some(h)) = (meta.image_width, meta.image_height)
        && w > 0
        && h > 0
    {
        return Some((w, h));
    }
    let key = DimensionCacheKey {
        path: meta.primary_path.clone(),
        file_size: meta.file_size,
    };
    let cache = current_dimension_cache();
    let should_spawn = {
        let mut guard = cache.lock();
        if let Some(&cached) = guard.entries.get(&key) {
            return cached;
        }
        if !spawn_on_miss {
            return None;
        }
        if meta.is_video() || meta.is_audio() || meta.is_empty_source() {
            guard.entries.insert(key, None, true);
            return None;
        }
        guard.desired_key = Some(key.clone());
        if guard.in_flight.contains(&key) {
            false
        } else {
            guard.in_flight.insert(key.clone());
            true
        }
    };
    if should_spawn {
        let cached_thumb = state.cached_thumb_path(
            &meta.primary_path,
            meta.file_size,
            pitta_imaging::THUMB_SIZE_GRID,
        );
        let current_dir = state.current_dir.clone();
        let default_cache_dir = state
            .image_manager
            .thumbnail_cache_dir()
            .map(Path::to_path_buf);
        let wake_hub = current_wake_hub();
        spawn_dimension_probe(
            cache,
            wake_hub,
            key,
            cached_thumb,
            current_dir,
            default_cache_dir,
        );
    }
    None
}

fn item_json_with_stack(
    state: &State,
    index: usize,
    stack: (&str, usize, bool),
) -> Option<JsonValue> {
    let meta = state.items.get(index)?;
    let name = std::path::Path::new(&meta.primary_path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| meta.base_name.clone());
    let (stack_key, stack_size, is_active) = stack;
    let thumb = cached_thumb_abs_path(state, meta);
    let dims = resolve_dimensions_for_meta(state, meta, false);
    let color_label = match meta.color_label {
        photo_domain::ColorLabel::None => "none",
        photo_domain::ColorLabel::Red => "red",
        photo_domain::ColorLabel::Yellow => "yellow",
        photo_domain::ColorLabel::Green => "green",
        photo_domain::ColorLabel::Blue => "blue",
        photo_domain::ColorLabel::Purple => "purple",
    };
    let flag = match meta.flag {
        Some(photo_domain::Flag::Pick) => Some("pick"),
        Some(photo_domain::Flag::Reject) => Some("reject"),
        None => None,
    };
    let mut out = serde_json::Map::new();
    out.insert("index".into(), JsonValue::from(index as u64));
    out.insert("name".into(), JsonValue::from(name.as_str()));
    out.insert("path".into(), JsonValue::from(meta.primary_path.as_str()));
    out.insert("size".into(), opt_u64(meta.file_size));
    out.insert("rating".into(), JsonValue::from(meta.rating as u8 as u64));
    out.insert(
        "flag".into(),
        match flag {
            Some(f) => JsonValue::from(f),
            None => JsonValue::Null,
        },
    );
    out.insert("colorLabel".into(), JsonValue::from(color_label));
    out.insert("isVideo".into(), JsonValue::from(meta.is_video()));
    out.insert("stackKey".into(), JsonValue::from(stack_key));
    out.insert("stackActive".into(), JsonValue::from(is_active));
    out.insert("stackSize".into(), JsonValue::from(stack_size as u64));
    let thumb_val = match &thumb {
        Some(t) => JsonValue::from(t.as_str()),
        None => JsonValue::Null,
    };
    out.insert("thumb".into(), thumb_val.clone());
    out.insert("thumbPath".into(), thumb_val);
    out.insert("width".into(), opt_u64(dims.map(|(w, _)| u64::from(w))));
    out.insert("height".into(), opt_u64(dims.map(|(_, h)| u64::from(h))));
    out.insert("taxonName".into(), opt_nonempty_str(meta.taxon_name.as_deref()));
    let latin = meta.subjects.iter().find_map(|s| {
        let trimmed = s.latin_name.trim();
        (!trimmed.is_empty()).then_some(trimmed)
    });
    out.insert("latinName".into(), opt_nonempty_str(latin));
    out.insert("hasAdjustments".into(), JsonValue::from(meta.has_adjustments));
    out.insert("hasCrop".into(), JsonValue::from(meta.has_crop));
    out.insert("hasGps".into(), JsonValue::from(pitta_model::has_valid_gps(meta)));
    out.insert("gpsLat".into(), opt_f64(meta.gps_lat));
    out.insert("gpsLng".into(), opt_f64(meta.gps_lon));
    out.insert(
        "locationName".into(),
        opt_nonempty_str(state.location_label_for_item(meta).as_deref()),
    );
    out.insert(
        "isLifer".into(),
        JsonValue::from(state.lifer_paths.contains(&meta.primary_path)),
    );
    out.insert(
        "qualityScore".into(),
        opt_f64(meta.quality_score.filter(|v| v.is_finite()).map(f64::from)),
    );
    out.insert(
        "durationSec".into(),
        opt_f64(
            meta.media_info
                .as_ref()
                .and_then(|info| info.duration_ms)
                .map(|ms| ms as f64 / 1000.0),
        ),
    );
    out.insert(
        "focalLengthMm".into(),
        opt_f64(
            meta.focal_length
                .as_deref()
                .and_then(pitta_model::filter::parse_focal_length_mm),
        ),
    );
    out.insert(
        "shutterSpeed".into(),
        opt_nonempty_str(meta.exposure_time.as_deref()),
    );
    out.insert(
        "format".into(),
        opt_nonempty_str(Some(meta.primary_format.as_str())),
    );
    let protection = photo_engine::protection::ProtectionIndex::global()
        .lookup(meta.taxon_name.as_deref(), latin)
        .map(|lv| lv.short_badge());
    out.insert("protection".into(), opt_nonempty_str(protection));
    out.insert(
        "recognitionStatus".into(),
        match meta.recognition_status {
            Some(status) => JsonValue::from(status.as_str()),
            None => JsonValue::Null,
        },
    );
    let subject_bbox = meta
        .subjects
        .first()
        .map(|s| s.bbox)
        .or(meta.taxon_bbox)
        .filter(|b| {
            b.x1.is_finite()
                && b.y1.is_finite()
                && b.x2.is_finite()
                && b.y2.is_finite()
                && b.x2 > b.x1
                && b.y2 > b.y1
        });
    out.insert(
        "subjectBbox".into(),
        match subject_bbox {
            Some(b) => {
                let mut bbox = serde_json::Map::new();
                bbox.insert("x1".into(), JsonValue::from(b.x1.clamp(0.0, 1.0) as f64));
                bbox.insert("y1".into(), JsonValue::from(b.y1.clamp(0.0, 1.0) as f64));
                bbox.insert("x2".into(), JsonValue::from(b.x2.clamp(0.0, 1.0) as f64));
                bbox.insert("y2".into(), JsonValue::from(b.y2.clamp(0.0, 1.0) as f64));
                JsonValue::Object(bbox)
            }
            None => JsonValue::Null,
        },
    );
    out.insert(
        "exifTelemetry".into(),
        opt_nonempty_str(format_exif_telemetry(meta).as_deref()),
    );
    Some(JsonValue::Object(out))
}

/// 可空非空字符串转 JSON：空白或 None 转为 null。
fn opt_nonempty_str(v: Option<&str>) -> JsonValue {
    match v.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => JsonValue::from(s),
        None => JsonValue::Null,
    }
}

/// 可空有限 f64 转 JSON。
fn opt_f64(v: Option<f64>) -> JsonValue {
    match v.filter(|x| x.is_finite()) {
        Some(x) => JsonValue::from(x),
        None => JsonValue::Null,
    }
}

/// 合成相机名称（避免重复前缀，如 make="NIKON", model="NIKON Z 9"）。
fn format_camera_label(make: Option<&str>, model: Option<&str>) -> JsonValue {
    let make = make.map(str::trim).filter(|s| !s.is_empty());
    let model = model.map(str::trim).filter(|s| !s.is_empty());
    match (make, model) {
        (Some(mk), Some(md)) => {
            if md.to_ascii_lowercase().starts_with(&mk.to_ascii_lowercase()) {
                JsonValue::from(md)
            } else {
                JsonValue::from(format!("{mk} {md}"))
            }
        }
        (None, Some(md)) => JsonValue::from(md),
        (Some(mk), None) => JsonValue::from(mk),
        (None, None) => JsonValue::Null,
    }
}

/// 某照片的堆叠信息：(组键, 组大小, 是否主成员)；无堆叠信息时为 ("", 1, true)。
fn stack_info(state: &State, index: usize) -> (String, usize, bool) {
    for group in &state.stack_groups {
        if group.members.contains(&index) {
            return (group.key.clone(), group.members.len(), group.active == index);
        }
    }
    (String::new(), 1, true)
}

/// 可空 u64 转 JSON：None 为 null。
fn opt_u64(v: Option<u64>) -> JsonValue {
    match v {
        Some(n) => JsonValue::from(n),
        None => JsonValue::Null,
    }
}

/// 照片清单的一页：按当前筛选与排序（`state.display_order`）分页，保留规范 `index` 并附带堆叠元数据。
/// 当 `stack_mode != None` 且存在 `stack_groups` 时，按堆叠组折叠输出每组主图。
pub fn items_json(state: &State, offset: usize, limit: usize) -> JsonValue {
    let items: Vec<JsonValue>;
    let total: usize;
    let start: usize;
    if state.config().stack_mode != StackMode::None && !state.stack_groups.is_empty() {
        total = state.stack_groups.len();
        start = offset.min(total);
        let end = start.saturating_add(limit).min(total);
        items = state.stack_groups[start..end]
            .iter()
            .filter_map(|group| {
                let idx = group.active;
                item_json_with_stack(state, idx, (group.key.as_str(), group.members.len(), true))
            })
            .collect();
    } else {
        total = state.display_order.len();
        start = offset.min(total);
        let end = start.saturating_add(limit).min(total);
        let mut stack_map: std::collections::HashMap<usize, (&str, usize, bool)> =
            std::collections::HashMap::new();
        for group in &state.stack_groups {
            let len = group.members.len();
            for &member in &group.members {
                stack_map
                    .entry(member)
                    .or_insert((group.key.as_str(), len, group.active == member));
            }
        }
        items = state.display_order[start..end]
            .iter()
            .filter_map(|&idx| {
                let stack = stack_map.get(&idx).copied().unwrap_or(("", 1, true));
                item_json_with_stack(state, idx, stack)
            })
            .collect();
    }
    let mut out = serde_json::Map::new();
    out.insert("items".into(), JsonValue::Array(items));
    out.insert("total".into(), JsonValue::from(total as u64));
    out.insert("offset".into(), JsonValue::from(start as u64));
    out.insert("limit".into(), JsonValue::from(limit as u64));
    out.insert(
        "stackGroupCount".into(),
        JsonValue::from(state.stack_groups.len() as u64),
    );
    JsonValue::Object(out)
}

/// 预览胶片条分页：始终按平铺 `state.display_order` 输出并附加堆叠元数据，
/// 窗口以 `active_index` 在 `display_order` 中的位置为中心。
pub fn filmstrip_items_json(
    state: &State,
    active_index: Option<usize>,
    limit: usize,
) -> JsonValue {
    let total = state.display_order.len();
    let window = if total == 0 || limit == 0 {
        0
    } else {
        limit.min(total)
    };
    let pos = active_index
        .and_then(|idx| state.display_order.iter().position(|&i| i == idx))
        .unwrap_or(0);
    let start = if window == 0 {
        0
    } else {
        pos.saturating_sub(window / 2)
            .min(total.saturating_sub(window))
    };
    let end = start.saturating_add(window).min(total);
    let mut stack_map: std::collections::HashMap<usize, (&str, usize, bool)> =
        std::collections::HashMap::new();
    for group in &state.stack_groups {
        let len = group.members.len();
        for &member in &group.members {
            stack_map
                .entry(member)
                .or_insert((group.key.as_str(), len, group.active == member));
        }
    }
    let items: Vec<JsonValue> = if start < end {
        state.display_order[start..end]
            .iter()
            .filter_map(|&idx| {
                let stack = stack_map.get(&idx).copied().unwrap_or(("", 1, true));
                item_json_with_stack(state, idx, stack)
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut out = serde_json::Map::new();
    out.insert("items".into(), JsonValue::Array(items));
    out.insert("total".into(), JsonValue::from(total as u64));
    out.insert("offset".into(), JsonValue::from(start as u64));
    out.insert("limit".into(), JsonValue::from(window as u64));
    out.insert(
        "stackGroupCount".into(),
        JsonValue::from(state.stack_groups.len() as u64),
    );
    JsonValue::Object(out)
}

fn is_visible_subdir_entry(entry: &std::fs::DirEntry) -> Option<std::path::PathBuf> {
    let name = entry.file_name();
    if name.to_string_lossy().starts_with('.') {
        return None;
    }
    let is_dir = match entry.file_type() {
        Ok(ft) if ft.is_dir() => true,
        Ok(ft) if ft.is_symlink() => entry.path().is_dir(),
        Ok(_) => false,
        Err(_) => entry.path().is_dir(),
    };
    is_dir.then(|| entry.path())
}

/// O(1) 探测目录是否存在至少一个非 `.` 前缀的可见子目录（命中首个可见子目录立即返回 `true`）。
pub(crate) fn dir_has_visible_subdirs(path: &std::path::Path) -> bool {
    let Ok(entries) = std::fs::read_dir(path) else {
        return false;
    };
    for entry in entries.flatten() {
        if is_visible_subdir_entry(&entry).is_some() {
            return true;
        }
    }
    false
}

/// 目录条目：`{ name, path, hasSubdirs }`，name 为路径最后一段文件名，path 为完整路径。
fn dir_entry_json(path: &std::path::Path) -> JsonValue {
    let full = path.to_string_lossy().to_string();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| full.clone());
    let has_subdirs = dir_has_visible_subdirs(path);
    let mut out = serde_json::Map::new();
    out.insert("name".into(), JsonValue::from(name.as_str()));
    out.insert("path".into(), JsonValue::from(full.as_str()));
    out.insert("hasSubdirs".into(), JsonValue::from(has_subdirs));
    JsonValue::Object(out)
}

/// 列出指定路径下的直接可见子目录（跳过 `.` 前缀隐藏目录，按名称大小写不敏感排序）。
pub fn list_subdirs_json(path: &str) -> JsonValue {
    let trimmed = path.trim();
    let mut out = serde_json::Map::new();
    if trimmed.is_empty() {
        out.insert("ok".into(), JsonValue::from(false));
        out.insert("subdirs".into(), JsonValue::Array(Vec::new()));
        return JsonValue::Object(out);
    }
    let dir_path = std::path::Path::new(trimmed);
    if !dir_path.is_dir() {
        out.insert("ok".into(), JsonValue::from(false));
        out.insert("subdirs".into(), JsonValue::Array(Vec::new()));
        return JsonValue::Object(out);
    }
    let Ok(entries) = std::fs::read_dir(dir_path) else {
        out.insert("ok".into(), JsonValue::from(false));
        out.insert("subdirs".into(), JsonValue::Array(Vec::new()));
        return JsonValue::Object(out);
    };
    let mut children: Vec<std::path::PathBuf> = entries
        .flatten()
        .filter_map(|entry| is_visible_subdir_entry(&entry))
        .collect();
    children.sort_by(|a, b| {
        let na = a.file_name().map(|n| n.to_string_lossy().to_lowercase());
        let nb = b.file_name().map(|n| n.to_string_lossy().to_lowercase());
        na.cmp(&nb).then_with(|| a.file_name().cmp(&b.file_name()))
    });
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("path".into(), JsonValue::from(path));
    out.insert("subdirs".into(), dir_entries_json(&children));
    JsonValue::Object(out)
}

/// 把路径列表转成目录条目数组。
fn dir_entries_json(paths: &[std::path::PathBuf]) -> JsonValue {
    JsonValue::Array(paths.iter().map(|p| dir_entry_json(p.as_path())).collect())
}

/// 左栏目录数据：StateApi.directories() 的返回体
/// `{ currentDir, subdirs, favorites, recents, removableDrives, smartCounts }`。
pub fn directories_json(state: &State) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert(
        "currentDir".into(),
        match &state.current_dir {
            Some(dir) => JsonValue::from(dir.to_string_lossy().as_ref()),
            None => JsonValue::Null,
        },
    );
    out.insert("subdirs".into(), dir_entries_json(&state.subdirs));
    out.insert("favorites".into(), dir_entries_json(&state.favorite_dirs));
    out.insert("recents".into(), dir_entries_json(&state.recent_dirs));
    let removable: Vec<JsonValue> = state
        .removable_drives
        .iter()
        .map(|d| {
            let mut row = serde_json::Map::new();
            row.insert("path".into(), JsonValue::from(d.path.as_str()));
            row.insert(
                "label".into(),
                match d.label.as_deref().filter(|s| !s.trim().is_empty()) {
                    Some(lbl) => JsonValue::from(lbl),
                    None => JsonValue::Null,
                },
            );
            row.insert("isReadOnly".into(), JsonValue::from(d.is_read_only));
            if let Some(avail) = d.available_bytes {
                row.insert("availableBytes".into(), JsonValue::from(avail));
            }
            if let Some(total) = d.total_bytes {
                row.insert("totalBytes".into(), JsonValue::from(total));
            }
            row.insert(
                "dcimPath".into(),
                match d.dcim_path.as_ref() {
                    Some(p) => JsonValue::from(
                        crate::clipboard::strip_windows_verbatim_prefix(p.clone())
                            .to_string_lossy()
                            .as_ref(),
                    ),
                    None => JsonValue::Null,
                },
            );
            let volume_id = d
                .volume_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(d.path.as_str());
            row.insert("volumeId".into(), JsonValue::from(volume_id));
            JsonValue::Object(row)
        })
        .collect();
    out.insert("removableDrives".into(), JsonValue::Array(removable));
    let (all, pick, review, unrecognized, lifer, protected) = state.smart_counts();
    let in_flight = state
        .items
        .iter()
        .filter(|m| m.has_tag(photo_domain::TAG_KEY_IN_FLIGHT))
        .count();
    let mut smart = serde_json::Map::new();
    smart.insert("all".into(), JsonValue::from(all as u64));
    smart.insert("pick".into(), JsonValue::from(pick as u64));
    smart.insert("review".into(), JsonValue::from(review as u64));
    smart.insert("unrecognized".into(), JsonValue::from(unrecognized as u64));
    smart.insert("lifer".into(), JsonValue::from(lifer as u64));
    smart.insert("protected".into(), JsonValue::from(protected as u64));
    smart.insert("inFlight".into(), JsonValue::from(in_flight as u64));
    out.insert("smartCounts".into(), JsonValue::Object(smart));
    JsonValue::Object(out)
}

/// 第一张选中照片的信息：StateApi.selectionInfo() 的返回体；没有选中时为 null。
/// 字段口径与 item_json 相同（不含堆叠与缩略图字段），额外带 `width`/`height` 自然尺寸。
pub fn selection_info_json(state: &State) -> JsonValue {
    let Some(index) = state.selected_indices.first().copied() else {
        return JsonValue::Null;
    };
    let Some(meta) = state.items.get(index) else {
        return JsonValue::Null;
    };
    let Some(item) = item_json(state, index) else {
        return JsonValue::Null;
    };
    let dims = resolve_dimensions_for_meta(state, meta, true);
    let mut out = serde_json::Map::new();
    for key in [
        "index",
        "name",
        "path",
        "size",
        "rating",
        "flag",
        "colorLabel",
        "isVideo",
    ] {
        if let Some(value) = item.get(key) {
            out.insert(key.to_owned(), value.clone());
        }
    }
    out.insert("width".into(), opt_u64(dims.map(|(w, _)| u64::from(w))));
    out.insert("height".into(), opt_u64(dims.map(|(_, h)| u64::from(h))));
    out.insert(
        "format".into(),
        opt_nonempty_str(Some(meta.primary_format.as_str())),
    );
    out.insert(
        "camera".into(),
        format_camera_label(meta.camera_make.as_deref(), meta.camera_model.as_deref()),
    );
    out.insert("lens".into(), opt_nonempty_str(meta.lens.as_deref()));
    out.insert(
        "focalLength".into(),
        opt_nonempty_str(meta.focal_length.as_deref()),
    );
    out.insert(
        "aperture".into(),
        opt_nonempty_str(meta.f_number.as_deref()),
    );
    out.insert(
        "shutter".into(),
        opt_nonempty_str(meta.exposure_time.as_deref()),
    );
    out.insert("iso".into(), opt_u64(meta.iso.map(u64::from)));
    out.insert(
        "dateTaken".into(),
        opt_nonempty_str(meta.date_taken.as_deref()),
    );
    out.insert("hasGps".into(), JsonValue::from(pitta_model::has_valid_gps(meta)));
    out.insert("gpsLat".into(), opt_f64(meta.gps_lat));
    out.insert("gpsLng".into(), opt_f64(meta.gps_lon));
    out.insert(
        "locationName".into(),
        opt_nonempty_str(state.location_label_for_item(meta).as_deref()),
    );
    out.insert(
        "taxonName".into(),
        opt_nonempty_str(meta.taxon_name.as_deref()),
    );
    let latin = meta
        .subjects
        .iter()
        .find_map(|s| {
            let trimmed = s.latin_name.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        });
    out.insert("latinName".into(), opt_nonempty_str(latin));
    out.insert(
        "recognitionStatus".into(),
        match meta.recognition_status {
            Some(status) => JsonValue::from(status.as_str()),
            None => JsonValue::Null,
        },
    );
    out.insert("hasAdjustments".into(), JsonValue::from(meta.has_adjustments));
    let media_kind = match meta.effective_media_kind() {
        photo_domain::MediaKind::Image => "image",
        photo_domain::MediaKind::Video => "video",
        photo_domain::MediaKind::Audio => "audio",
    };
    out.insert("mediaKind".into(), JsonValue::from(media_kind));
    out.insert(
        "mediaSummary".into(),
        opt_nonempty_str(format_media_summary(meta).as_deref()),
    );
    let media_preview_resolved: Option<String> = if meta.effective_media_kind().is_non_image() {
        state
            .media_preview_path
            .as_ref()
            .filter(|(p, _, _)| p == &meta.primary_path)
            .map(|(_, png, _)| ensure_absolute_path(png.clone()).to_string_lossy().to_string())
            .or_else(|| {
                let cache = crate::tasks::media_preview_cache_for_state(state);
                cache
                    .get_cached_path(
                        Path::new(&meta.primary_path),
                        meta.file_size,
                        "preview",
                        photo_engine::media_preview::MEDIA_PREVIEW_WIDTH,
                        photo_engine::media_preview::MEDIA_PREVIEW_HEIGHT,
                    )
                    .map(|p| ensure_absolute_path(p).to_string_lossy().to_string())
            })
    } else {
        None
    };
    let media_preview_loading = meta.effective_media_kind().is_non_image()
        && media_preview_resolved.is_none()
        && state.media_preview_request.as_deref() == Some(meta.primary_path.as_str());
    let media_preview_failed = meta.effective_media_kind().is_non_image()
        && media_preview_resolved.is_none()
        && state.media_preview_failed.as_deref() == Some(meta.primary_path.as_str());
    out.insert(
        "mediaPreviewPath".into(),
        match media_preview_resolved {
            Some(p) => JsonValue::from(p),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "mediaPreviewLoading".into(),
        JsonValue::from(media_preview_loading),
    );
    out.insert(
        "mediaPreviewFailed".into(),
        JsonValue::from(media_preview_failed),
    );
    out.insert(
        "focusPoint".into(),
        match meta.focus_point {
            Some(fp) => {
                let mut fp_obj = serde_json::Map::new();
                fp_obj.insert("x".into(), JsonValue::from(fp.x as f64));
                fp_obj.insert("y".into(), JsonValue::from(fp.y as f64));
                let shape = match fp.shape {
                    photo_domain::FocusShape::Point => "point",
                    photo_domain::FocusShape::Circle => "circle",
                    photo_domain::FocusShape::Rectangle => "rectangle",
                };
                fp_obj.insert("shape".into(), JsonValue::from(shape));
                JsonValue::Object(fp_obj)
            }
            None => JsonValue::Null,
        },
    );
    out.insert(
        "qualityScore".into(),
        opt_f64(meta.quality_score.filter(|v| v.is_finite()).map(f64::from)),
    );
    out.insert(
        "subjectSharpness".into(),
        opt_f64(
            meta.subject_sharpness
                .filter(|v| v.is_finite())
                .map(f64::from),
        ),
    );
    out.insert(
        "headSharpness".into(),
        opt_f64(meta.head_sharpness.filter(|v| v.is_finite()).map(f64::from)),
    );
    out.insert(
        "aestheticScore".into(),
        opt_f64(meta.aesthetic_score.filter(|v| v.is_finite()).map(f64::from)),
    );
    out.insert(
        "selectedCount".into(),
        JsonValue::from(state.selected_indices.len() as u64),
    );
    out.insert(
        "selectedIndices".into(),
        JsonValue::Array(
            state
                .selected_indices
                .iter()
                .map(|&idx| JsonValue::from(idx as u64))
                .collect(),
        ),
    );
    out.insert(
        "selectedFilenames".into(),
        JsonValue::Array(
            selected_filenames_preview(state)
                .into_iter()
                .map(JsonValue::from)
                .collect(),
        ),
    );
    out.insert(
        "selectionSummary".into(),
        if state.selected_indices.len() > 1 {
            let mut picks = 0u64;
            let mut rejects = 0u64;
            let mut unflagged = 0u64;
            let mut total_bytes = 0u64;
            for &idx in &state.selected_indices {
                let Some(item_meta) = state.items.get(idx) else {
                    continue;
                };
                match item_meta.flag {
                    Some(photo_domain::Flag::Pick) => picks += 1,
                    Some(photo_domain::Flag::Reject) => rejects += 1,
                    None => unflagged += 1,
                }
                total_bytes = total_bytes.saturating_add(item_meta.file_size.unwrap_or(0));
            }
            let mut summary = serde_json::Map::new();
            summary.insert(
                "count".into(),
                JsonValue::from(state.selected_indices.len() as u64),
            );
            summary.insert("picks".into(), JsonValue::from(picks));
            summary.insert("rejects".into(), JsonValue::from(rejects));
            summary.insert("unflagged".into(), JsonValue::from(unflagged));
            summary.insert("totalBytes".into(), JsonValue::from(total_bytes));
            JsonValue::Object(summary)
        } else {
            JsonValue::Null
        },
    );
    out.insert(
        "keywords".into(),
        JsonValue::Array(
            meta.keywords
                .iter()
                .map(|k| JsonValue::from(k.as_str()))
                .collect(),
        ),
    );
    let threshold = state.app_config.recognition_review_threshold;
    let gap_threshold = state.app_config.recognition_review_gap_threshold;
    let subjects: Vec<JsonValue> = meta
        .subjects
        .iter()
        .map(|s| {
            let mut bbox = serde_json::Map::new();
            bbox.insert("x1".into(), JsonValue::from(s.bbox.x1 as f64));
            bbox.insert("y1".into(), JsonValue::from(s.bbox.y1 as f64));
            bbox.insert("x2".into(), JsonValue::from(s.bbox.x2 as f64));
            bbox.insert("y2".into(), JsonValue::from(s.bbox.y2 as f64));
            let needs_review = s.needs_review(threshold, gap_threshold);
            let unrecognized = s.display_name.trim().is_empty()
                || s.display_name == "<未识别>"
                || (s.failure != photo_domain::RecognitionFailureStage::None && !needs_review);
            let mut row = serde_json::Map::new();
            row.insert("index".into(), JsonValue::from(s.index as u64));
            row.insert("displayName".into(), JsonValue::from(s.display_name.as_str()));
            row.insert("latinName".into(), opt_nonempty_str(Some(s.latin_name.as_str())));
            row.insert(
                "confidence".into(),
                opt_f64(s.confidence.map(f64::from)),
            );
            row.insert("verified".into(), JsonValue::from(s.verified));
            row.insert("needsReview".into(), JsonValue::from(needs_review));
            row.insert("unrecognized".into(), JsonValue::from(unrecognized));
            row.insert("bbox".into(), JsonValue::Object(bbox));
            JsonValue::Object(row)
        })
        .collect();
    out.insert("subjects".into(), JsonValue::Array(subjects));
    let taxon_bbox = meta.taxon_bbox.filter(|b| {
        b.x1.is_finite()
            && b.y1.is_finite()
            && b.x2.is_finite()
            && b.y2.is_finite()
            && b.x2 > b.x1
            && b.y2 > b.y1
    });
    out.insert(
        "taxonBbox".into(),
        match taxon_bbox {
            Some(b) => {
                let mut bbox = serde_json::Map::new();
                bbox.insert("x1".into(), JsonValue::from(b.x1.clamp(0.0, 1.0) as f64));
                bbox.insert("y1".into(), JsonValue::from(b.y1.clamp(0.0, 1.0) as f64));
                bbox.insert("x2".into(), JsonValue::from(b.x2.clamp(0.0, 1.0) as f64));
                bbox.insert("y2".into(), JsonValue::from(b.y2.clamp(0.0, 1.0) as f64));
                JsonValue::Object(bbox)
            }
            None => JsonValue::Null,
        },
    );
    out.insert(
        "speciesHighlight".into(),
        species_highlight_json(state, meta),
    );
    out.insert("stackInfo".into(), selection_stack_info_json(state, index));
    out.insert(
        "exifTelemetry".into(),
        opt_nonempty_str(format_exif_telemetry(meta).as_deref()),
    );
    JsonValue::Object(out)
}

/// 序列化单张照片的个人新种 / 保护等级高亮摘要（口径对齐 `render_preview_species_highlight_hud`）。
fn species_highlight_json(state: &State, meta: &photo_domain::CaptureMeta) -> JsonValue {
    let protection_level_str =
        |info: &photo_engine::protection::CaptureProtectionInfo| -> Option<&'static str> {
            match info.cn_level {
                Some(photo_engine::protection::ProtectionLevel::Class1) => Some("class1"),
                Some(photo_engine::protection::ProtectionLevel::Class2) => Some("class2"),
                Some(photo_engine::protection::ProtectionLevel::SanYou) => Some("sanyou"),
                None => info
                    .iucn
                    .filter(|c| c.is_threatened())
                    .map(photo_engine::protection::IucnCategory::code),
            }
        };

    if let Some(hl) = state.highlight_for(&meta.primary_path) {
        let prot_info = hl.protection.as_ref().filter(|p| p.is_protected());
        if !hl.is_lifer && prot_info.is_none() {
            return JsonValue::Null;
        }
        let mut obj = serde_json::Map::new();
        obj.insert("isLifer".into(), JsonValue::from(hl.is_lifer));
        obj.insert(
            "protectionLevel".into(),
            match prot_info.and_then(protection_level_str) {
                Some(lv) => JsonValue::from(lv),
                None => JsonValue::Null,
            },
        );
        obj.insert(
            "protectionLabel".into(),
            opt_nonempty_str(
                prot_info
                    .map(photo_engine::protection::CaptureProtectionInfo::full_label)
                    .as_deref(),
            ),
        );
        obj.insert(
            "firstSeen".into(),
            opt_nonempty_str(hl.first_seen_display().as_deref()),
        );
        return JsonValue::Object(obj);
    }

    let is_lifer = state.lifer_paths.contains(&meta.primary_path);
    let prot_info = photo_engine::protection::ProtectionIndex::global()
        .lookup_capture_detail(meta)
        .filter(|p| p.is_protected());
    if !is_lifer && prot_info.is_none() {
        return JsonValue::Null;
    }
    let mut obj = serde_json::Map::new();
    obj.insert("isLifer".into(), JsonValue::from(is_lifer));
    obj.insert(
        "protectionLevel".into(),
        match prot_info.as_ref().and_then(protection_level_str) {
            Some(lv) => JsonValue::from(lv),
            None => JsonValue::Null,
        },
    );
    obj.insert(
        "protectionLabel".into(),
        opt_nonempty_str(
            prot_info
                .as_ref()
                .map(photo_engine::protection::CaptureProtectionInfo::full_label)
                .as_deref(),
        ),
    );
    obj.insert("firstSeen".into(), JsonValue::Null);
    JsonValue::Object(obj)
}

/// 序列化当前照片所属多成员堆叠组信息（非堆叠或单张组返回 `null`）。
fn selection_stack_info_json(state: &State, index: usize) -> JsonValue {
    state
        .stack_groups
        .iter()
        .find(|g| g.members.len() > 1 && g.members.contains(&index))
        .map(|g| {
            let member_index = g.members.iter().position(|&m| m == index).unwrap_or(0);
            let exts: Vec<String> = g
                .members
                .iter()
                .map(|&idx| {
                    state
                        .items
                        .get(idx)
                        .and_then(|m| {
                            Path::new(&m.primary_path)
                                .extension()
                                .and_then(|e| e.to_str())
                        })
                        .map(|e| e.to_ascii_uppercase())
                        .unwrap_or_default()
                })
                .collect();
            let distinct_exts = g.members.len() <= 3 && {
                let mut uniq: HashSet<&str> = HashSet::new();
                exts.iter().all(|e| !e.is_empty() && uniq.insert(e.as_str()))
            };
            let members: Vec<JsonValue> = g
                .members
                .iter()
                .enumerate()
                .map(|(i, &item_idx)| {
                    let label = if distinct_exts {
                        exts[i].clone()
                    } else {
                        format!("{}", i + 1)
                    };
                    let mut m = serde_json::Map::new();
                    m.insert("index".into(), JsonValue::from(item_idx as u64));
                    m.insert("memberIndex".into(), JsonValue::from(i as u64));
                    m.insert("label".into(), JsonValue::from(label));
                    m.insert("isActive".into(), JsonValue::from(item_idx == index));
                    JsonValue::Object(m)
                })
                .collect();
            let mut obj = serde_json::Map::new();
            obj.insert("groupKey".into(), JsonValue::from(g.key.as_str()));
            obj.insert("memberIndex".into(), JsonValue::from(member_index as u64));
            obj.insert("memberCount".into(), JsonValue::from(g.members.len() as u64));
            obj.insert("isLeader".into(), JsonValue::from(g.active == index));
            obj.insert("members".into(), JsonValue::Array(members));
            JsonValue::Object(obj)
        })
        .unwrap_or(JsonValue::Null)
}

/// 格式化视频 / 鸟声录音多模态元数据摘要（双空格分隔，零中点 `·`，口径对齐 `preview.rs:3991-4003`）。
fn format_media_summary(meta: &photo_domain::CaptureMeta) -> Option<String> {
    let kind = meta.effective_media_kind();
    if !kind.is_non_image() {
        return None;
    }
    let ext = Path::new(&meta.primary_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_uppercase())
        .unwrap_or_default();
    let mut parts: Vec<String> = Vec::new();
    if !ext.is_empty() {
        parts.push(format!("{ext} {}", kind.label_zh()));
    } else {
        parts.push(kind.label_zh().to_owned());
    }
    if let Some(ref info) = meta.media_info {
        parts.extend(info.summary_parts(kind));
    }
    if let Some(bytes) = meta.file_size {
        let size_str = if bytes >= 1_048_576 {
            format!("{:.1} MB", bytes as f64 / 1_048_576.0)
        } else if bytes >= 1024 {
            format!("{:.0} KB", bytes as f64 / 1024.0)
        } else {
            format!("{bytes} B")
        };
        parts.push(size_str);
    }
    (!parts.is_empty()).then(|| parts.join("  "))
}

/// 拼接紧凑 EXIF + 体积遥测串（双空格分隔、零中点 `·`，口径对齐 `format_compare_telemetry`）。
fn format_exif_telemetry(meta: &photo_domain::CaptureMeta) -> Option<String> {
    let mut parts: Vec<String> = Vec::with_capacity(5);
    if let Some(fl) = &meta.focal_length
        && !fl.trim().is_empty()
    {
        parts.push(fl.trim().to_string());
    }
    if let Some(shutter) = &meta.exposure_time
        && !shutter.trim().is_empty()
    {
        parts.push(shutter.trim().to_string());
    }
    if let Some(f) = &meta.f_number
        && !f.trim().is_empty()
    {
        let trimmed = f.trim();
        if trimmed.starts_with('f') || trimmed.starts_with('F') {
            parts.push(trimmed.to_string());
        } else {
            parts.push(format!("f/{trimmed}"));
        }
    }
    if let Some(iso) = meta.iso {
        parts.push(format!("ISO {iso}"));
    }
    if let Some(bytes) = meta.file_size {
        let mb = bytes as f64 / 1_048_576.0;
        if mb >= 1.0 {
            parts.push(format!("{mb:.1} MB"));
        } else {
            parts.push(format!("{:.0} KB", bytes as f64 / 1024.0));
        }
    }
    (!parts.is_empty()).then(|| parts.join("  "))
}

/// 把 `AdjustParams` 与裁切参数序列化为标准 JSON 对象（`adjust_json` 与 `item_adjust_json` 共用）。
fn adjust_params_map(
    params: &photo_domain::AdjustParams,
    crop_src: photo_domain::CropParams,
) -> serde_json::Map<String, JsonValue> {
    let crop_src = crop_src.sanitized();
    let mut crop = serde_json::Map::new();
    crop.insert("x".into(), JsonValue::from(crop_src.left as f64));
    crop.insert("y".into(), JsonValue::from(crop_src.top as f64));
    crop.insert(
        "w".into(),
        JsonValue::from((crop_src.right - crop_src.left) as f64),
    );
    crop.insert(
        "h".into(),
        JsonValue::from((crop_src.bottom - crop_src.top) as f64),
    );
    crop.insert("rotation".into(), JsonValue::from(crop_src.angle as f64));
    crop.insert(
        "quarterTurns".into(),
        JsonValue::from(crop_src.quarter_turns as u64),
    );
    crop.insert("flipH".into(), JsonValue::from(crop_src.flip_h));
    crop.insert("flipV".into(), JsonValue::from(crop_src.flip_v));

    let mut out = serde_json::Map::new();
    out.insert("exposure".into(), JsonValue::from(params.exposure as f64));
    out.insert("contrast".into(), JsonValue::from(params.contrast));
    out.insert("saturation".into(), JsonValue::from(params.saturation));
    out.insert("shadows".into(), JsonValue::from(params.shadows));
    out.insert("highlights".into(), JsonValue::from(params.highlights));
    out.insert("temperature".into(), JsonValue::from(params.temperature));
    out.insert("tint".into(), JsonValue::from(params.tint));
    out.insert("crop".into(), JsonValue::Object(crop));
    out
}

/// 调整参数原始数值：StateApi.adjust() 的返回体；曝光为浮点，其余为整数，并附带当前裁切参数。
pub fn adjust_json(state: &State) -> JsonValue {
    let params = &state.adjust;
    let crop_src = if state.crop_mode {
        state.crop_draft
    } else {
        params.crop
    };
    let mut out = adjust_params_map(params, crop_src);
    out.insert(
        "hasClipboard".into(),
        JsonValue::from(state.adjust_clipboard.is_some()),
    );
    out.insert(
        "hasPrevious".into(),
        JsonValue::from(state.has_previous_photo()),
    );
    JsonValue::Object(out)
}

/// 只读读取指定索引照片的独立调色与裁切参数（不修改选中态，供双图对比左右窗格使用）。
pub fn item_adjust_json(state: &State, index: usize) -> JsonValue {
    let Some(meta) = state.items.get(index) else {
        return JsonValue::Null;
    };
    let (params, crop_src) = if state.adjust_path.as_deref() == Some(meta.primary_path.as_str()) {
        let crop = if state.crop_mode {
            state.crop_draft
        } else {
            state.adjust.crop
        };
        (state.adjust, crop)
    } else {
        let rel_path = pitta_state::state::rel_path_for_capture(
            state.current_dir.as_deref(),
            &meta.primary_path,
        );
        let loaded = state
            .folder_db
            .as_ref()
            .and_then(|db| {
                db.get_adjustments(&rel_path)
                    .ok()
                    .flatten()
                    .or_else(|| db.get_adjustments(&meta.primary_path).ok().flatten())
            })
            .unwrap_or_default();
        (loaded, loaded.crop)
    };
    JsonValue::Object(adjust_params_map(&params, crop_src))
}

/// 右键菜单快照：打开时返回 `{ open: true, x, y, selected, items }`，关闭时为 None。
pub fn context_menu_json(state: &State) -> Option<JsonValue> {
    use pitta_model::context_menu::ContextMenuAction as A;
    let menu = state.context_menu.as_ref()?;
    let items: Vec<JsonValue> = menu
        .items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let (icon, shortcut, danger, tone) = match item.action {
                A::OpenPreview => (Some("eye"), Some("Enter"), false, "default"),
                A::PlayExternal => (Some("play"), Some("Enter"), false, "primary"),
                A::CopyImage => (Some("copy"), Some("Ctrl+C"), false, "default"),
                A::CopyPath => (Some("link"), None, false, "default"),
                A::OpenFolder => (Some("folder-open"), None, false, "default"),
                A::SetPick => (Some("check"), Some("P"), false, "success"),
                A::SetReject => (Some("close"), Some("X"), false, "danger"),
                A::ClearFlag => (Some("minus"), Some("U"), false, "default"),
                A::RateFive => (Some("star"), Some("5"), false, "warning"),
                A::MoveToTrash => (Some("trash"), Some("Del"), true, "danger"),
                A::ConfirmSubject(_) => (Some("check"), None, false, "success"),
                A::CorrectSubject(_) => (Some("edit"), None, false, "primary"),
                A::DeleteSubject(_) => (Some("trash"), None, true, "danger"),
                A::PluginAction(_) => (Some("puzzle"), None, false, "primary"),
            };
            let prev = i.checked_sub(1).and_then(|p| menu.items.get(p)).map(|it| it.action);
            let is_subject_action = |a: A| {
                matches!(
                    a,
                    A::ConfirmSubject(_) | A::CorrectSubject(_) | A::DeleteSubject(_)
                )
            };
            let divider_before = i > 0
                && match item.action {
                    A::OpenPreview | A::PlayExternal => prev.is_some_and(is_subject_action),
                    A::CopyImage => true,
                    A::SetPick => true,
                    A::MoveToTrash => true,
                    A::PluginAction(_) => !matches!(prev, Some(A::PluginAction(_))),
                    _ => false,
                };
            let mut row = serde_json::Map::new();
            row.insert(
                "id".into(),
                JsonValue::from(pitta_state::context_menu_action_id(item.action)),
            );
            row.insert("label".into(), JsonValue::from(item.label.as_str()));
            row.insert("disabled".into(), JsonValue::from(item.disabled));
            row.insert(
                "icon".into(),
                match icon {
                    Some(v) => JsonValue::from(v),
                    None => JsonValue::Null,
                },
            );
            row.insert(
                "shortcut".into(),
                match shortcut {
                    Some(v) => JsonValue::from(v),
                    None => JsonValue::Null,
                },
            );
            row.insert("danger".into(), JsonValue::from(danger));
            row.insert("divider".into(), JsonValue::from(false));
            row.insert("dividerBefore".into(), JsonValue::from(divider_before));
            row.insert("tone".into(), JsonValue::from(tone));
            JsonValue::Object(row)
        })
        .collect();
    let mut out = serde_json::Map::new();
    out.insert("open".into(), JsonValue::from(true));
    out.insert("x".into(), JsonValue::from(menu.x as f64));
    out.insert("y".into(), JsonValue::from(menu.y as f64));
    out.insert("selected".into(), JsonValue::from(menu.selected as u64));
    out.insert("items".into(), JsonValue::Array(items));
    Some(JsonValue::Object(out))
}

/// 裁切构图参考线模式转稳定字符串。
fn crop_guide_name(mode: pitta_model::crop::CropGuideMode) -> &'static str {
    use pitta_model::crop::CropGuideMode as G;
    match mode {
        G::RuleOfThirds => "rule_of_thirds",
        G::Grid => "grid",
        G::Diagonal => "diagonal",
        G::Triangle => "triangle",
        G::GoldenRatio => "golden_ratio",
        G::GoldenSpiral => "golden_spiral",
        G::AspectRatios => "aspect_ratios",
        G::Off => "off",
    }
}

/// 裁切参考线显隐策略转稳定字符串。
fn crop_overlay_visibility_name(vis: pitta_model::crop::CropOverlayVisibility) -> &'static str {
    use pitta_model::crop::CropOverlayVisibility as V;
    match vis {
        V::Always => "always",
        V::Auto => "auto",
        V::Never => "never",
    }
}

/// 裁切草稿快照：裁切模式开启时返回完整草稿对象，否则为 None。
pub fn crop_draft_json(state: &State) -> Option<JsonValue> {
    let snap = state.crop_draft_state();
    if !snap.active {
        return None;
    }
    let mut out = serde_json::Map::new();
    out.insert("x".into(), JsonValue::from(snap.rect.0 as f64));
    out.insert("y".into(), JsonValue::from(snap.rect.1 as f64));
    out.insert("w".into(), JsonValue::from(snap.rect.2 as f64));
    out.insert("h".into(), JsonValue::from(snap.rect.3 as f64));
    out.insert("rotation".into(), JsonValue::from(snap.rotation as f64));
    out.insert("quarterTurns".into(), JsonValue::from(snap.quarter_turns as u64));
    out.insert("flipH".into(), JsonValue::from(snap.flip_h));
    out.insert("flipV".into(), JsonValue::from(snap.flip_v));
    out.insert("aspectLocked".into(), JsonValue::from(snap.aspect_locked));
    out.insert("guide".into(), JsonValue::from(crop_guide_name(snap.guide)));
    out.insert(
        "guideOrientation".into(),
        JsonValue::from(snap.guide_orientation as u64),
    );
    out.insert(
        "overlayVisible".into(),
        JsonValue::from(crop_overlay_visibility_name(snap.overlay_visible)),
    );
    out.insert("straighten".into(), JsonValue::from(snap.straighten));
    Some(JsonValue::Object(out))
}

/// 把 `state.config().accent_color`（预设名或 hex）解析为 `pitta-theme` 可识别的 seed hex。
fn resolve_accent_seed(accent: Option<&str>) -> &str {
    match accent.map(str::trim) {
        None | Some("") => pitta_theme::DEFAULT_ACCENT,
        Some(raw) => match raw.to_ascii_lowercase().as_str() {
            "default" | "none" | "moss" | "#4e7a5b" => "#4e7a5b",
            "kingfisher" | "#3b7a9e" | "#2e7d8b" => "#2e7d8b",
            "ochre" | "sandstone" | "#9e6b43" | "#b87d3b" => "#b87d3b",
            "mono" | "ink" | "#52525b" | "#111111" => "#111111",
            _ if raw.len() == 7
                && raw.starts_with('#')
                && raw.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit) =>
            {
                raw
            }
            _ => pitta_theme::DEFAULT_ACCENT,
        },
    }
}

/// 根据当前配置生成实时 nsh 主题 JSON 字符串。
pub fn theme_json_of(state: &State) -> String {
    theme_json_for_of(state, None)
}

/// 根据当前配置与可选桌面系统强调色生成实时 nsh 主题 JSON 字符串。
pub fn theme_json_for_of(state: &State, system_seed: Option<&str>) -> String {
    let cfg = state.config();
    let sys_norm = system_seed.and_then(photo_config::normalize_accent_hex);
    let seed = if cfg
        .accent_color
        .as_deref()
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("system"))
    {
        sys_norm.as_deref().unwrap_or(pitta_theme::DEFAULT_ACCENT)
    } else {
        resolve_accent_seed(cfg.accent_color.as_deref())
    };
    let font_opt = (!cfg.font_family.trim().is_empty()).then_some(cfg.font_family.as_str());
    pitta_theme::nsh::theme_json(seed, font_opt)
}

/// 当前外观与行为设置摘要（供 SettingsDialog 与主题切换读取）。
pub fn settings_json(state: &State) -> JsonValue {
    let cfg = state.config();
    let theme = match state
        .extra_setting("theme_mode")
        .or(cfg.theme_mode.as_deref())
    {
        Some("dark") => "dark",
        Some("light") => "light",
        Some("system") => "system",
        _ => {
            if format!("{:?}", cfg.theme).eq_ignore_ascii_case("light") {
                "light"
            } else {
                "dark"
            }
        }
    };
    let density = state
        .extra_setting("grid_density")
        .or(cfg.grid_density.as_deref())
        .filter(|v| *v == "comfortable" || *v == "compact")
        .unwrap_or("comfortable");
    let filter_guard = state
        .extra_setting("batch_filter_guard")
        .or(cfg.batch_filter_guard.as_deref())
        .filter(|v| *v == "lock" || *v == "confirm")
        .unwrap_or("lock");
    let accent_color = match cfg.accent_color.as_deref() {
        None => "default",
        Some(hex) => match hex.trim().to_ascii_lowercase().as_str() {
            "system" => "system",
            "#4e7a5b" => "moss",
            "#3b7a9e" | "#2e7d8b" => "kingfisher",
            "#9e6b43" | "#b87d3b" => "sandstone",
            "#52525b" | "#111111" => "ink",
            _ => hex,
        },
    };
    let stack_mode = match format!("{:?}", cfg.stack_mode).as_str() {
        "ByFileName" => "by_file_name",
        "ByTime" => "by_time",
        _ => "none",
    };
    let viewing_background = match format!("{:?}", cfg.viewing_background).as_str() {
        "Black" => "black",
        "Charcoal" => "charcoal",
        "MidGray" => "mid_gray",
        "Gray18" => "gray18",
        _ => "follow_theme",
    };
    let detection_source = match format!("{:?}", cfg.detection_source).as_str() {
        "Focus" => "focus",
        _ => "yolo",
    };
    let recognition_classifier_mode =
        match format!("{:?}", cfg.recognition_classifier_mode).as_str() {
            "BirdTraceOnly" => "birds_only",
            "BioClipOnly" => "all_species",
            _ => "auto",
        };
    let tile_detection = match format!("{:?}", cfg.tile_detection).as_str() {
        "Always" => "always",
        "Off" => "off",
        _ => "auto",
    };
    let log_dir = current_log_dir_string();

    let mut out = serde_json::Map::new();
    out.insert("theme".into(), JsonValue::from(theme));
    out.insert("density".into(), JsonValue::from(density));
    out.insert("filterGuard".into(), JsonValue::from(filter_guard));
    out.insert(
        "autoAdvanceAfterMark".into(),
        JsonValue::from(cfg.auto_advance_after_mark),
    );
    out.insert(
        "rememberBrowsePosition".into(),
        JsonValue::from(cfg.remember_browse_position),
    );
    out.insert("accentColor".into(), JsonValue::from(accent_color));
    out.insert("gridColumns".into(), JsonValue::from(cfg.grid_columns as u64));
    out.insert("stackMode".into(), JsonValue::from(stack_mode));
    out.insert(
        "viewingBackground".into(),
        JsonValue::from(viewing_background),
    );
    out.insert(
        "includeSubdirectories".into(),
        JsonValue::from(cfg.include_subdirectories),
    );
    out.insert(
        "skipRawOnRemovable".into(),
        JsonValue::from(cfg.skip_raw_on_removable),
    );
    out.insert("fontFamily".into(), JsonValue::from(cfg.font_family.as_str()));
    out.insert("detectionSource".into(), JsonValue::from(detection_source));
    out.insert(
        "recognitionClassifierMode".into(),
        JsonValue::from(recognition_classifier_mode),
    );
    out.insert(
        "recognitionClassifierModel".into(),
        JsonValue::from(cfg.effective_classifier_model()),
    );
    out.insert(
        "recognitionCountry".into(),
        JsonValue::from(cfg.recognition_country.as_str()),
    );
    out.insert(
        "recognitionRegion".into(),
        JsonValue::from(cfg.recognition_region.as_str()),
    );
    out.insert("tileDetection".into(), JsonValue::from(tile_detection));
    out.insert(
        "recognitionMaxSubjects".into(),
        JsonValue::from(cfg.recognition_max_subjects as u64),
    );
    out.insert(
        "recognitionReviewThreshold".into(),
        JsonValue::from(cfg.recognition_review_threshold as f64),
    );
    out.insert(
        "recognizerIdleUnloadMinutes".into(),
        JsonValue::from(cfg.recognizer_idle_unload_minutes as u64),
    );
    out.insert("appVersion".into(), JsonValue::from(env!("CARGO_PKG_VERSION")));
    out.insert("logDir".into(), JsonValue::from(log_dir.as_str()));
    out.insert(
        "lastDirectory".into(),
        match cfg.last_directory.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(dir) => JsonValue::from(dir),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "exportDir".into(),
        match cfg.export_dir.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(dir) => JsonValue::from(dir),
            None => JsonValue::Null,
        },
    );
    JsonValue::Object(out)
}

/// 直方图数据转 JSON：`{ r, g, b, luma }`（每通道 256 bin）。
fn histogram_data_json(hist: &photo_engine::histogram::HistogramData) -> JsonValue {
    let bins = |arr: &[u32; 256]| -> JsonValue {
        JsonValue::Array(arr.iter().map(|&v| JsonValue::from(v as u64)).collect())
    };
    let mut out = serde_json::Map::new();
    out.insert("r".into(), bins(&hist.r));
    out.insert("g".into(), bins(&hist.g));
    out.insert("b".into(), bins(&hist.b));
    out.insert("luma".into(), bins(&hist.luma));
    JsonValue::Object(out)
}

/// 后台线程的 `in_flight` 守卫：即使解码 panic 也自动移除在途标记。
struct HistogramInFlightGuard {
    cache: Arc<parking_lot::Mutex<HistogramCache>>,
    key: Option<HistogramCacheKey>,
}

impl Drop for HistogramInFlightGuard {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            self.cache.lock().in_flight.remove(&key);
        }
    }
}

/// 后台只读查找已有磁盘缩略图（绝不创建 `.pt/thumbs`，绝不触发 RAW 解码）。
fn find_existing_thumb_readonly(
    photo_path: &Path,
    file_size: Option<u64>,
    current_dir: Option<&Path>,
    default_cache_dir: Option<&Path>,
) -> Option<PathBuf> {
    let ext = photo_path.extension()?.to_str()?;
    let format = photo_domain::ImageFormat::from_extension(ext)?;
    let source = photo_domain::SourceFile {
        path: photo_path.to_path_buf(),
        format,
        file_size,
    };
    let mut candidates = Vec::with_capacity(3);
    let mut push_dir = |dir: PathBuf| {
        if dir.is_dir() && !candidates.iter().any(|existing| existing == &dir) {
            candidates.push(dir);
        }
    };
    if let Some(dir) = current_dir {
        push_dir(dir.join(".pt").join("thumbs"));
    }
    if let Some(parent) = photo_path.parent() {
        push_dir(parent.join(".pt").join("thumbs"));
    }
    if let Some(dir) = default_cache_dir {
        push_dir(dir.to_path_buf());
    }
    for dir in candidates {
        let manager = pitta_imaging::ImageManager::new_lazy(Some(dir));
        if let Some(hit) = manager.get_cached_thumb_path(&source, pitta_imaging::THUMB_SIZE_GRID) {
            return Some(hit);
        }
    }
    None
}

/// 后台计算 256 bin 直方图：
/// 1. 优先复用已缓存网格缩略图 JPEG（<1ms）；
/// 2. RAW 文件次选内嵌 JPEG 预览（长边 >= 320px，如 DC-S1RM2 1920x1280 JpgFromRaw，约 1-3ms）；
/// 3. 回退 `compute_histogram_from_file`（DCT 降采样 JPEG / 常规栅格 / RAW HalfSize）。
/// 后台解码并按需烘焙调色/暗部提亮后计算 256 bin 直方图。
fn compute_histogram_fast_bg(
    photo_path: &Path,
    file_size: Option<u64>,
    key: &HistogramCacheKey,
    cached_thumb: Option<PathBuf>,
    current_dir: Option<PathBuf>,
    default_cache_dir: Option<PathBuf>,
) -> Option<photo_engine::histogram::HistogramData> {
    if !key.is_neutral() {
        let adjust = key.to_adjust_params();
        let tone: photo_engine::adjustments::ToneParams = (&adjust).into();
        let bake_rgb = |rgb: &image::RgbImage| -> photo_engine::histogram::HistogramData {
            let toned = if adjust.is_tone_neutral() {
                rgb.clone()
            } else {
                photo_engine::adjustments::apply_tone8(rgb, &tone)
            };
            let final_img = if key.shadow_boost {
                photo_engine::adjustments::apply_shadow_boost_preview8(&toned)
            } else {
                toned
            };
            photo_engine::histogram::compute_histogram(&final_img)
        };
        let thumb_path = cached_thumb.filter(|p| p.is_file()).or_else(|| {
            find_existing_thumb_readonly(
                photo_path,
                file_size,
                current_dir.as_deref(),
                default_cache_dir.as_deref(),
            )
        });
        if let Some(thumb) = thumb_path
            && let Ok(img) = image::open(&thumb)
        {
            return Some(bake_rgb(&img.to_rgb8()));
        }
        let is_raw = photo_path
            .extension()
            .and_then(|e| e.to_str())
            .and_then(photo_domain::ImageFormat::from_extension)
            .is_some_and(|f| matches!(f, photo_domain::ImageFormat::Raw(_)));
        if is_raw
            && let Ok(jpeg_bytes) = photo_engine::thumbnail::extract_raw_embedded_jpeg(photo_path)
            && let Ok(img) = image::load_from_memory(&jpeg_bytes)
        {
            return Some(bake_rgb(&img.to_rgb8()));
        }
        if let Some(fmt) = photo_path
            .extension()
            .and_then(|e| e.to_str())
            .and_then(photo_domain::ImageFormat::from_extension)
            && !fmt.is_other()
        {
            let source = photo_domain::SourceFile {
                path: photo_path.to_path_buf(),
                format: fmt,
                file_size,
            };
            if let Ok(baked) = photo_engine::convert::bake_rgb8(&source, &adjust, Some(640)) {
                let final_img = if key.shadow_boost {
                    photo_engine::adjustments::apply_shadow_boost_preview8(&baked)
                } else {
                    baked
                };
                return Some(photo_engine::histogram::compute_histogram(&final_img));
            }
        }
        return None;
    }
    let thumb_path = cached_thumb.filter(|p| p.is_file()).or_else(|| {
        find_existing_thumb_readonly(
            photo_path,
            file_size,
            current_dir.as_deref(),
            default_cache_dir.as_deref(),
        )
    });
    if let Some(thumb) = thumb_path
        && let Ok(hist) = photo_engine::histogram::compute_histogram_from_file(&thumb)
    {
        return Some(hist);
    }
    let is_raw = photo_path
        .extension()
        .and_then(|e| e.to_str())
        .and_then(photo_domain::ImageFormat::from_extension)
        .is_some_and(|f| matches!(f, photo_domain::ImageFormat::Raw(_)));
    if is_raw
        && let Ok(jpeg_bytes) = photo_engine::thumbnail::extract_raw_embedded_jpeg(photo_path)
        && let Ok(hist) = photo_engine::histogram::compute_histogram_from_jpeg_bytes(
            &jpeg_bytes,
            HISTOGRAM_RAW_EMBEDDED_MIN_EDGE,
        )
    {
        return Some(hist);
    }
    photo_engine::histogram::compute_histogram_from_file(photo_path).ok()
}

/// 在后台阻塞线程池异步计算直方图，写入缓存并在仍为当前焦点时唤醒引擎线程发射 `Preview` 事件。
fn spawn_histogram_worker(
    cache: Arc<parking_lot::Mutex<HistogramCache>>,
    wake_hub: Arc<EngineWakeHub>,
    key: HistogramCacheKey,
    cached_thumb: Option<PathBuf>,
    current_dir: Option<PathBuf>,
    default_cache_dir: Option<PathBuf>,
) {
    let run = move || {
        let mut in_flight_guard = HistogramInFlightGuard {
            cache: cache.clone(),
            key: Some(key.clone()),
        };
        // 解码前检查是否已被更新的焦点替代：避免快速连按方向键时堆积无效解码。
        {
            let guard = cache.lock();
            if guard.desired_key.as_ref() != Some(&key) {
                return;
            }
        }
        let computed = compute_histogram_fast_bg(
            Path::new(&key.path),
            key.file_size,
            &key,
            cached_thumb,
            current_dir,
            default_cache_dir,
        );
        let should_wake = {
            let mut guard = cache.lock();
            in_flight_guard.key = None;
            guard.in_flight.remove(&key);
            let has_data = computed.is_some();
            guard
                .entries
                .insert(key.clone(), computed.map(Arc::new), !has_data);
            has_data && guard.desired_key.as_ref() == Some(&key)
        };
        if should_wake {
            wake_hub.notify_histogram();
        }
    };
    if nsh_core::element::engine_id().is_some() {
        let _ = nsh_core::prelude::blocking(run);
    } else {
        let _ = std::thread::Builder::new()
            .name("pitta-histogram".to_owned())
            .spawn(run);
    }
}

/// 当前选中/焦点照片的直方图（引擎线程绝不阻塞解码）：
/// - 缓存键纳入当前调色参数与暗部提亮；非中性时按烘焙像素重算；
/// - 中性参数命中 `state.histogram_for(path)` 或有界 LRU 缓存时 O(1) 立即返回 `{ r, g, b, luma }`；
/// - 未命中时返回 `null` 并在后台线程异步计算，完成后发射 `RevisionDomain::Preview` 通知界面刷新。
pub fn histogram_json(state: &State) -> JsonValue {
    let target = state
        .selected_indices
        .first()
        .and_then(|&i| state.items.get(i))
        .map(|m| {
            (
                m.primary_path.as_str(),
                m.file_size,
                m.is_video() || m.is_audio() || m.is_empty_source(),
            )
        })
        .or_else(|| state.adjust_path.as_deref().map(|p| (p, None, false)));
    let Some((path, file_size, is_non_image)) = target else {
        return JsonValue::Null;
    };
    let (adjust, shadow_boost) = if state.adjust_path.as_deref() == Some(path) {
        (state.adjust, state.preview_shadow_boost)
    } else {
        (photo_domain::AdjustParams::default(), state.preview_shadow_boost)
    };
    let key = HistogramCacheKey::from_params(path.to_owned(), file_size, &adjust, shadow_boost);
    if key.is_neutral() {
        let (current, base) = state.histogram_for(path);
        if let Some(hist) = current.or(base) {
            return histogram_data_json(hist);
        }
    }
    let cache = current_histogram_cache();
    let should_spawn = {
        let mut guard = cache.lock();
        if let Some(cached) = guard.entries.get(&key) {
            return match cached {
                Some(hist) => histogram_data_json(hist),
                None => JsonValue::Null,
            };
        }
        if is_non_image {
            guard.entries.insert(key, None, true);
            return JsonValue::Null;
        }
        guard.desired_key = Some(key.clone());
        guard.latest_seq = guard.latest_seq.wrapping_add(1);
        if guard.in_flight.contains(&key) {
            false
        } else {
            guard.in_flight.insert(key.clone());
            true
        }
    };
    if should_spawn {
        let cached_thumb =
            state.cached_thumb_path(path, file_size, pitta_imaging::THUMB_SIZE_GRID);
        let current_dir = state.current_dir.clone();
        let default_cache_dir = state
            .image_manager
            .thumbnail_cache_dir()
            .map(Path::to_path_buf);
        let wake_hub = current_wake_hub();
        spawn_histogram_worker(
            cache,
            wake_hub,
            key,
            cached_thumb,
            current_dir,
            default_cache_dir,
        );
    }
    JsonValue::Null
}

/// 提取并规范化拍摄日期为 `YYYY-MM-DD`。
fn normalize_date_ymd(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.len() < 10 {
        return None;
    }
    let bytes = s.as_bytes();
    let sep1 = bytes[4];
    let sep2 = bytes[7];
    if !((sep1 == b'-' || sep1 == b':') && (sep2 == b'-' || sep2 == b':')) {
        return None;
    }
    let y = &s[0..4];
    let m = &s[5..7];
    let d = &s[8..10];
    if !y.bytes().all(|b| b.is_ascii_digit())
        || !m.bytes().all(|b| b.is_ascii_digit())
        || !d.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let mv: u32 = m.parse().ok()?;
    let dv: u32 = d.parse().ok()?;
    if !(1..=12).contains(&mv) || !(1..=31).contains(&dv) {
        return None;
    }
    Some(format!("{y}-{m}-{d}"))
}

/// 归一化主体置信度为 `0..=100` 整数百分比。
fn normalize_confidence_pct(raw: f32) -> Option<u64> {
    if !raw.is_finite() || raw < 0.0 {
        return None;
    }
    let pct = if raw <= 1.0 {
        (raw * 100.0).round()
    } else {
        raw.round()
    };
    Some(pct.clamp(0.0, 100.0) as u64)
}

/// 物种名录：StateApi.species() 的返回体。
///
/// 只统计有物种名的照片；同一名归为一项，按照片数降序，数量相同按名字排序，保证结果稳定。
/// 附带 `latinName`、`family`、`isLifer`、`protection` 及统计/核验/代表图字段：
/// `days`、`firstDate`、`lastDate`、`confidence`、`verified`、`verifiedCount`、`needsReviewCount`、`locations`、`samples`。
pub fn species_json(state: &State) -> JsonValue {
    struct SampleCandidate {
        index: usize,
        path: String,
        thumb_path: Option<String>,
        has_thumb: bool,
        is_pick: bool,
        quality: f64,
    }
    struct SpeciesAgg {
        count: u64,
        latin_name: Option<String>,
        is_lifer: bool,
        dates: std::collections::BTreeSet<String>,
        max_confidence: Option<u64>,
        verified_count: u64,
        needs_review_count: u64,
        locations: std::collections::BTreeSet<String>,
        candidates: Vec<SampleCandidate>,
    }
    let prot_index = photo_engine::protection::ProtectionIndex::global();
    let mut agg_map: std::collections::BTreeMap<String, SpeciesAgg> =
        std::collections::BTreeMap::new();
    for (item_idx, item) in state.items.iter().enumerate() {
        let Some(name) = item
            .taxon_name
            .as_ref()
            .map(|n| n.trim())
            .filter(|n| !n.is_empty())
        else {
            continue;
        };
        let item_latin = item
            .subjects
            .iter()
            .map(|s| s.latin_name.trim())
            .find(|l| !l.is_empty())
            .map(str::to_owned);
        let item_lifer = state.lifer_paths.contains(&item.primary_path);
        let item_date = normalize_date_ymd(item.date_taken.as_deref());
        let item_conf = item
            .subjects
            .iter()
            .filter_map(|s| s.confidence.and_then(normalize_confidence_pct))
            .max();
        let item_verified = item.subjects.iter().any(|s| s.verified)
            || (item.subjects.is_empty()
                && item.recognition_status == Some(photo_domain::RecognitionStatus::Confirmed));
        let item_needs_review = item.recognition_status
            == Some(photo_domain::RecognitionStatus::NeedsReview)
            || !item_verified;
        let item_location = state
            .location_label_for_item(item)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let thumb_path = cached_thumb_abs_path(state, item);
        let has_thumb = thumb_path.is_some();
        let quality = item
            .quality_score
            .filter(|v| v.is_finite())
            .map(f64::from)
            .unwrap_or(-1.0);
        let is_pick = item.flag == Some(photo_domain::Flag::Pick);

        let entry = agg_map.entry(name.to_owned()).or_insert(SpeciesAgg {
            count: 0,
            latin_name: None,
            is_lifer: false,
            dates: std::collections::BTreeSet::new(),
            max_confidence: None,
            verified_count: 0,
            needs_review_count: 0,
            locations: std::collections::BTreeSet::new(),
            candidates: Vec::new(),
        });
        entry.count += 1;
        if entry.latin_name.is_none() {
            entry.latin_name = item_latin;
        }
        if item_lifer {
            entry.is_lifer = true;
        }
        if let Some(d) = item_date {
            entry.dates.insert(d);
        }
        if let Some(c) = item_conf {
            entry.max_confidence = Some(entry.max_confidence.map_or(c, |prev| prev.max(c)));
        }
        if item_verified {
            entry.verified_count += 1;
        }
        if item_needs_review {
            entry.needs_review_count += 1;
        }
        if let Some(loc) = item_location {
            entry.locations.insert(loc);
        }
        entry.candidates.push(SampleCandidate {
            index: item_idx,
            path: item.primary_path.clone(),
            thumb_path,
            has_thumb,
            is_pick,
            quality,
        });
    }
    let mut rows: Vec<(String, SpeciesAgg)> = agg_map.into_iter().collect();
    rows.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(&b.0)));
    let total = rows.len();
    let mut photo_count = 0u64;
    let mut lifer_species_count = 0u64;
    let mut unverified_species_count = 0u64;
    let species: Vec<JsonValue> = rows
        .into_iter()
        .map(|(name, mut agg)| {
            photo_count += agg.count;
            if agg.is_lifer {
                lifer_species_count += 1;
            }
            let is_verified = agg.count > 0 && agg.verified_count == agg.count;
            if !is_verified {
                unverified_species_count += 1;
            }
            let latin = agg
                .latin_name
                .or_else(|| prot_index.latin_for_cn(&name).map(str::to_owned));
            let family = crate::plugins::lookup_builtin_family(&name, latin.as_deref());
            let protection = prot_index
                .lookup(Some(&name), latin.as_deref())
                .map(|lv| lv.short_badge());
            let days = agg.dates.len() as u64;
            let first_date = agg.dates.iter().next().cloned();
            let last_date = agg.dates.iter().next_back().cloned();
            agg.candidates.sort_by(|a, b| {
                b.has_thumb
                    .cmp(&a.has_thumb)
                    .then_with(|| b.is_pick.cmp(&a.is_pick))
                    .then_with(|| b.quality.total_cmp(&a.quality))
                    .then_with(|| a.index.cmp(&b.index))
            });
            let samples: Vec<JsonValue> = agg
                .candidates
                .into_iter()
                .take(4)
                .map(|cand| {
                    let mut s = serde_json::Map::new();
                    s.insert("index".into(), JsonValue::from(cand.index as u64));
                    s.insert("path".into(), JsonValue::from(cand.path));
                    s.insert(
                        "thumbPath".into(),
                        match cand.thumb_path {
                            Some(tp) if !tp.is_empty() => JsonValue::from(tp),
                            _ => JsonValue::Null,
                        },
                    );
                    JsonValue::Object(s)
                })
                .collect();
            let locations: Vec<JsonValue> =
                agg.locations.into_iter().map(JsonValue::from).collect();
            let mut row = serde_json::Map::new();
            row.insert("name".into(), JsonValue::from(name));
            row.insert("count".into(), JsonValue::from(agg.count));
            row.insert(
                "latinName".into(),
                match latin {
                    Some(l) if !l.is_empty() => JsonValue::from(l),
                    _ => JsonValue::Null,
                },
            );
            row.insert(
                "family".into(),
                match family {
                    Some(f) if !f.is_empty() => JsonValue::from(f),
                    _ => JsonValue::Null,
                },
            );
            row.insert("isLifer".into(), JsonValue::from(agg.is_lifer));
            row.insert(
                "protection".into(),
                match protection {
                    Some(p) => JsonValue::from(p),
                    None => JsonValue::Null,
                },
            );
            row.insert("days".into(), JsonValue::from(days));
            row.insert(
                "firstDate".into(),
                match first_date {
                    Some(d) => JsonValue::from(d),
                    None => JsonValue::Null,
                },
            );
            row.insert(
                "lastDate".into(),
                match last_date {
                    Some(d) => JsonValue::from(d),
                    None => JsonValue::Null,
                },
            );
            row.insert(
                "confidence".into(),
                match agg.max_confidence {
                    Some(c) => JsonValue::from(c),
                    None => JsonValue::Null,
                },
            );
            row.insert("verified".into(), JsonValue::from(is_verified));
            row.insert("verifiedCount".into(), JsonValue::from(agg.verified_count));
            row.insert(
                "needsReviewCount".into(),
                JsonValue::from(agg.needs_review_count),
            );
            row.insert("locations".into(), JsonValue::Array(locations));
            row.insert("samples".into(), JsonValue::Array(samples));
            JsonValue::Object(row)
        })
        .collect();
    let mut out = serde_json::Map::new();
    out.insert("total".into(), JsonValue::from(total as u64));
    out.insert("photoCount".into(), JsonValue::from(photo_count));
    out.insert(
        "liferSpeciesCount".into(),
        JsonValue::from(lifer_species_count),
    );
    out.insert(
        "unverifiedSpeciesCount".into(),
        JsonValue::from(unverified_species_count),
    );
    out.insert("species".into(), JsonValue::Array(species));
    JsonValue::Object(out)
}

/// 足迹点位的网格边长（度）。0.01 度约 1.1 公里。
const FOOTPRINT_CELL_DEG: f64 = 0.01;

/// 足迹点位：StateApi.footprint() 的返回体。
///
/// 把有 GPS 的照片落进网格，同一格汇总为一个点位（取格内照片的平均坐标），按照片数降序。
/// 没有有效经纬度（缺项、非有限值、超出范围）的照片不计入。
/// 附带 `locationName` 与该点位去重后的 `species[]`。
pub fn footprint_json(state: &State) -> JsonValue {
    struct Cell {
        lat_sum: f64,
        lng_sum: f64,
        count: u64,
        location_name: Option<String>,
        species: std::collections::BTreeSet<String>,
    }
    let mut cells: std::collections::BTreeMap<(i64, i64), Cell> = std::collections::BTreeMap::new();
    let mut total = 0_u64;
    for item in &state.items {
        let (Some(lat), Some(lng)) = (item.gps_lat, item.gps_lon) else {
            continue;
        };
        if !(lat.is_finite() && lng.is_finite() && (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lng)) {
            continue;
        };
        total += 1;
        let key = (
            (lat / FOOTPRINT_CELL_DEG).floor() as i64,
            (lng / FOOTPRINT_CELL_DEG).floor() as i64,
        );
        let cell = cells.entry(key).or_insert(Cell {
            lat_sum: 0.0,
            lng_sum: 0.0,
            count: 0,
            location_name: None,
            species: std::collections::BTreeSet::new(),
        });
        cell.lat_sum += lat;
        cell.lng_sum += lng;
        cell.count += 1;
        if cell.location_name.is_none() {
            cell.location_name = state.location_label_for_item(item);
        }
        if let Some(sp) = item
            .taxon_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            cell.species.insert(sp.to_owned());
        }
    }
    let mut rows: Vec<(f64, f64, u64, Option<String>, Vec<String>)> = cells
        .into_iter()
        .map(|(_, c)| {
            (
                c.lat_sum / c.count as f64,
                c.lng_sum / c.count as f64,
                c.count,
                c.location_name,
                c.species.into_iter().collect(),
            )
        })
        .collect();
    rows.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.total_cmp(&b.0)).then_with(|| a.1.total_cmp(&b.1)));
    let points: Vec<JsonValue> = rows
        .into_iter()
        .map(|(lat, lng, count, location_name, species)| {
            let mut row = serde_json::Map::new();
            row.insert("lat".into(), JsonValue::from((lat * 10_000.0).round() / 10_000.0));
            row.insert("lng".into(), JsonValue::from((lng * 10_000.0).round() / 10_000.0));
            row.insert("count".into(), JsonValue::from(count));
            row.insert(
                "locationName".into(),
                match location_name {
                    Some(loc) if !loc.is_empty() => JsonValue::from(loc),
                    _ => JsonValue::Null,
                },
            );
            row.insert(
                "species".into(),
                JsonValue::Array(species.into_iter().map(JsonValue::from).collect()),
            );
            JsonValue::Object(row)
        })
        .collect();
    let missing_gps_count = (state.items.len() as u64).saturating_sub(total);
    let mut out = serde_json::Map::new();
    out.insert("total".into(), JsonValue::from(total));
    out.insert("missingGpsCount".into(), JsonValue::from(missing_gps_count));
    out.insert("points".into(), JsonValue::Array(points));
    JsonValue::Object(out)
}

/// 缩略图的 data URI：data:image/jpeg;base64,...；未生成或读取失败返回 null。
pub fn thumbnail_json(state: &State, index: usize) -> JsonValue {
    let Some(meta) = state.items.get(index) else {
        return JsonValue::Null;
    };
    let path = state
        .cached_thumb_path(&meta.primary_path, meta.file_size, pitta_imaging::THUMB_SIZE_GRID)
        .or_else(|| {
            // 兜底：缓存未命中时只读查磁盘已有 `.pt/thumbs` 与集中缓存，不创建目录、不触发解码。
            let photo_path = std::path::Path::new(&meta.primary_path);
            let source = photo_domain::ImageFormat::from_extension(photo_path.extension()?.to_str()?)
                .map(|format| photo_domain::SourceFile {
                    path: photo_path.to_path_buf(),
                    format,
                    file_size: meta.file_size,
                })?;
            let mut candidates = Vec::with_capacity(2);
            if let Some(dir) = state.current_dir.as_deref() {
                let d = dir.join(".pt").join("thumbs");
                if d.is_dir() {
                    candidates.push(d);
                }
            }
            if let Some(parent) = photo_path.parent() {
                let d = parent.join(".pt").join("thumbs");
                if d.is_dir() && !candidates.iter().any(|existing| existing == &d) {
                    candidates.push(d);
                }
            }
            for dir in candidates {
                let manager = pitta_imaging::ImageManager::new_lazy(Some(dir));
                if let Some(hit) =
                    manager.get_cached_thumb_path(&source, pitta_imaging::THUMB_SIZE_GRID)
                {
                    return Some(hit);
                }
            }
            let cache = state.image_manager.thumbnail_cache()?;
            let key = cache.cache_key(&source, pitta_imaging::THUMB_SIZE_GRID, "std");
            let p = cache.path_for_key(&key);
            p.is_file().then_some(p)
        });
    let Some(path) = path else {
        return JsonValue::Null;
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return JsonValue::Null;
    };
    if bytes.is_empty() {
        return JsonValue::Null;
    }
    let encoded = encode_base64(&bytes);
    JsonValue::from(format!("data:image/jpeg;base64,{encoded}").as_str())
}

/// 标准 base64 编码（RFC 4648，带填充）。仅内部用于 data URI。
fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let n = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// 订阅内部共享状态：FIFO 队列 + `Waker` 即时唤醒 + 停止标记 + 后台唤醒标志。
struct SubscriptionInner {
    queue: VecDeque<EventSummary>,
    waker: Option<std::task::Waker>,
    stopped: bool,
    commits_pending: bool,
    histogram_pending: bool,
}

impl SubscriptionInner {
    fn new(commits_pending: bool, histogram_pending: bool) -> Self {
        Self {
            queue: VecDeque::new(),
            waker: None,
            stopped: false,
            commits_pending,
            histogram_pending,
        }
    }
}

/// 状态事件订阅。
///
/// `new StateSubscription()` 订阅宿主的状态事件。`await sub.next()` 在下一次
/// 状态提交时按 FIFO 顺序即时 resolve，返回 `{ revision, domains, origin, notices }`；
/// `stop()` 或销毁后返回 `null`。
#[class]
pub struct StateSubscription {
    inner: Arc<parking_lot::Mutex<SubscriptionInner>>,
    wake_hub: Option<Arc<EngineWakeHub>>,
    subscription: Option<pitta_state::Subscription>,
}

/// 事件的精简摘要，可直接跨到 JS。
#[derive(Debug, Clone)]
struct EventSummary {
    revision: Revision,
    domains: Vec<&'static str>,
    origin: String,
    notices: NoticeSummary,
}

/// 事件携带的通知摘要：状态栏消息与 toast 文本。
#[derive(Debug, Clone, Default)]
struct NoticeSummary {
    /// 状态栏消息（最后一条）。
    status: Option<String>,
    /// toast 文本列表（按事件内顺序）。
    toasts: Vec<String>,
}

impl EventSummary {
    /// 从 StateEvent 生成事件摘要。
    fn from_event(event: &StateEvent) -> Self {
        let mut domains = Vec::new();
        for d in event.domains.iter() {
            domains.push(d.name());
        }
        let origin = match &event.origin {
            ChangeOrigin::User => "user".to_owned(),
            ChangeOrigin::Task(key, generation) => format!("task:{key}:{generation}"),
            ChangeOrigin::Plugin(id) => format!("plugin:{id}"),
            ChangeOrigin::System => "system".to_owned(),
        };
        let mut notices = NoticeSummary::default();
        for notice in &event.notices {
            match notice {
                Notice::Status { text } => notices.status = Some(text.clone()),
                Notice::Toast { text, .. } => notices.toasts.push(text.clone()),
                // 焦点请求与滚动请求不是通知，事件摘要不带。
                Notice::Focus(_) | Notice::ScrollTo(_) => {}
            }
        }
        Self {
            revision: event.revision,
            domains,
            origin,
            notices,
        }
    }
}

impl StateSubscription {
    /// 订阅宿主的状态事件，并挂接到当前引擎线程的跨线程唤醒中心。
    pub fn new() -> Self {
        let hub = current_wake_hub();
        with_store(|store| Self::new_with_store(store, Some(hub)))
    }

    /// 订阅指定 `StateStore`（单元测试用，不触碰全局引擎唤醒中心）。
    #[cfg(test)]
    pub(crate) fn new_on(store: &Arc<StateStore>) -> Self {
        Self::new_with_store(store, None)
    }

    fn new_with_store(store: &Arc<StateStore>, wake_hub: Option<Arc<EngineWakeHub>>) -> Self {
        let inner = Arc::new(parking_lot::Mutex::new(SubscriptionInner::new(false, false)));
        if let Some(hub) = &wake_hub {
            let commits_pending = hub.register(&inner);
            if commits_pending {
                inner.lock().commits_pending = true;
            }
        }
        let sink_inner = inner.clone();
        let subscription = store.subscribe(Arc::new(move |event: &StateEvent| {
            let summary = EventSummary::from_event(event);
            let waker = {
                let mut guard = sink_inner.lock();
                if guard.stopped {
                    None
                } else {
                    guard.queue.push_back(summary);
                    guard.waker.take()
                }
            };
            if let Some(waker) = waker {
                waker.wake();
            }
        }));
        Self {
            inner,
            wake_hub,
            subscription: Some(subscription),
        }
    }

    /// 标记停止、退订并唤醒任何挂起中的 `next()` future。
    fn mark_stopped(&mut self) {
        self.subscription.take();
        let waker = {
            let mut guard = self.inner.lock();
            guard.stopped = true;
            guard.queue.clear();
            guard.commits_pending = false;
            guard.histogram_pending = false;
            guard.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// 供 Rust 侧 async 测试直接等待下一条事件。
    #[cfg(test)]
    pub(crate) fn next_future(
        &self,
    ) -> impl std::future::Future<Output = Option<JsonValue>> + 'static {
        let inner = self.inner.clone();
        let wake_hub = self.wake_hub.clone();
        async move { next_event(inner, wake_hub).await.map(|ev| event_json(&ev)) }
    }
}

/// 在引擎线程上等待下一条事件：无事件时挂起 Waker（零轮询），
/// 被后台 commit 或直方图唤醒时在锁外自动 drain 并重新检查 FIFO 队列。
async fn next_event(
    inner: Arc<parking_lot::Mutex<SubscriptionInner>>,
    wake_hub: Option<Arc<EngineWakeHub>>,
) -> Option<EventSummary> {
    std::future::poll_fn(move |cx| loop {
        let (run_commits, run_histogram) = {
            let mut guard = inner.lock();
            if guard.stopped {
                return std::task::Poll::Ready(None);
            }
            if let Some(ev) = guard.queue.pop_front() {
                return std::task::Poll::Ready(Some(ev));
            }
            let do_commits = std::mem::take(&mut guard.commits_pending);
            let do_histogram = std::mem::take(&mut guard.histogram_pending);
            if !do_commits && !do_histogram {
                let needs_update = guard
                    .waker
                    .as_ref()
                    .is_none_or(|existing| !existing.will_wake(cx.waker()));
                if needs_update {
                    guard.waker = Some(cx.waker().clone());
                }
                return std::task::Poll::Pending;
            }
            (do_commits, do_histogram)
        };
        // 锁外执行引擎线程上的 drain 与直方图通知，避免任何锁序死锁。
        if let Some(hub) = &wake_hub {
            if run_commits && hub.take_commits_dirty() {
                let _ = crate::tasks::drain_on_engine();
            }
            if run_histogram && hub.take_histogram_dirty() {
                with_store(|store| {
                    store.apply_with_origin(ChangeOrigin::System, |_| {
                        ((), Applied::domain(RevisionDomain::Preview))
                    });
                });
            }
        }
    })
    .await
}

#[class]
impl StateSubscription {
    /// 等待下一次状态事件，返回 `{ revision, domains, origin, notices }`；停止后返回 `null`。
    pub async fn next(this: Instance<Self>) -> Option<JsonValue> {
        if this.is_disposed() {
            return None;
        }
        let (inner, wake_hub) = this.with(|sub| (sub.inner.clone(), sub.wake_hub.clone()));
        next_event(inner, wake_hub).await.map(|ev| event_json(&ev))
    }

    /// 退订并唤醒任何等待中的 `next()`。
    pub fn stop(&mut self) {
        self.mark_stopped();
    }
}

/// 事件摘要转成 JSON 对象。
fn event_json(ev: &EventSummary) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert("revision".into(), JsonValue::from(ev.revision));
    let domains: Vec<JsonValue> = ev.domains.iter().map(|d| JsonValue::from(*d)).collect();
    out.insert("domains".into(), JsonValue::Array(domains));
    out.insert("origin".into(), JsonValue::from(ev.origin.as_str()));
    let mut notices = serde_json::Map::new();
    notices.insert(
        "status".into(),
        match &ev.notices.status {
            Some(text) => JsonValue::from(text.as_str()),
            None => JsonValue::Null,
        },
    );
    notices.insert(
        "toasts".into(),
        JsonValue::Array(
            ev.notices
                .toasts
                .iter()
                .map(|t| JsonValue::from(t.as_str()))
                .collect(),
        ),
    );
    out.insert("notices".into(), JsonValue::Object(notices));
    JsonValue::Object(out)
}

impl Drop for StateSubscription {
    fn drop(&mut self) {
        self.mark_stopped();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_select_single() {
        let cmd = parse_command(r#"{"kind":"SelectSingle","index":2}"#).unwrap();
        assert_eq!(cmd, Command::SelectSingle(2));
    }

    #[test]
    fn test_parse_unknown_kind_errors() {
        assert!(parse_command(r#"{"kind":"Nope"}"#).is_err());
    }

    #[test]
    fn test_snapshot_reports_counts_and_revision() {
        let store = StateStore::new(test_state());
        let snap = snapshot_of(&store);
        assert_eq!(snap.items, 0);
        assert_eq!(snap.selected, 0);
        assert_eq!(snap.view_mode, "grid");
        assert_eq!(snap.revision, 0);
    }

    #[test]
    fn test_parse_toggle_select() {
        assert_eq!(
            parse_command(r#"{"kind":"ToggleSelect","index":3}"#).unwrap(),
            Command::ToggleSelect(3)
        );
    }

    #[test]
    fn test_parse_select_range() {
        assert_eq!(
            parse_command(r#"{"kind":"SelectRange","index":5}"#).unwrap(),
            Command::SelectRange(5)
        );
    }

    #[test]
    fn test_parse_select_all() {
        assert_eq!(
            parse_command(r#"{"kind":"SelectAll"}"#).unwrap(),
            Command::SelectAll
        );
    }

    #[test]
    fn test_parse_deselect_all() {
        assert_eq!(
            parse_command(r#"{"kind":"DeselectAll"}"#).unwrap(),
            Command::DeselectAll
        );
    }

    #[test]
    fn test_parse_set_sort() {
        assert_eq!(
            parse_command(r#"{"kind":"SetSort","by":"date_taken","direction":"desc"}"#).unwrap(),
            Command::SetSort {
                by: photo_domain::SortBy::DateTaken,
                direction: photo_domain::SortDirection::Descending,
            }
        );
    }

    #[test]
    fn test_parse_set_sort_by() {
        assert_eq!(
            parse_command(r#"{"kind":"SetSortBy","by":"rating"}"#).unwrap(),
            Command::SetSortBy(photo_domain::SortBy::Rating)
        );
    }

    #[test]
    fn test_parse_set_search_query() {
        assert_eq!(
            parse_command(r#"{"kind":"SetSearchQuery","query":"eagle"}"#).unwrap(),
            Command::SetSearchQuery("eagle".to_owned())
        );
    }

    #[test]
    fn test_parse_clear_search_query() {
        assert_eq!(
            parse_command(r#"{"kind":"ClearSearchQuery"}"#).unwrap(),
            Command::ClearSearchQuery
        );
    }

    #[test]
    fn test_parse_set_view_mode() {
        assert_eq!(
            parse_command(r#"{"kind":"SetViewMode","mode":"preview"}"#).unwrap(),
            Command::SetViewMode(ViewMode::Preview)
        );
    }

    #[test]
    fn test_parse_crop_commands() {
        assert_eq!(
            parse_command(r#"{"kind":"EnterCropMode"}"#).unwrap(),
            Command::EnterCropMode
        );
        assert_eq!(
            parse_command(r#"{"kind":"CommitCrop"}"#).unwrap(),
            Command::CommitCrop
        );
        assert_eq!(
            parse_command(r#"{"kind":"CancelCrop"}"#).unwrap(),
            Command::CancelCrop
        );
    }

    #[test]
    fn test_parse_zoom_preview_step() {
        assert_eq!(
            parse_command(r#"{"kind":"ZoomPreviewStep","factor":1.2}"#).unwrap(),
            Command::ZoomPreviewStep(1.2)
        );
    }

    #[test]
    fn test_parse_set_adjust_field() {
        assert_eq!(
            parse_command(r#"{"kind":"SetAdjustField","field":"exposure","raw":0.5}"#).unwrap(),
            Command::SetAdjustField {
                field: AdjustField::Exposure,
                raw: 0.5,
            }
        );
    }

    #[test]
    fn test_parse_reset_adjust_field() {
        assert_eq!(
            parse_command(r#"{"kind":"ResetAdjustField","field":"contrast"}"#).unwrap(),
            Command::ResetAdjustField(AdjustField::Contrast)
        );
    }

    #[test]
    fn test_parse_reset_all_adjustments() {
        assert_eq!(
            parse_command(r#"{"kind":"ResetAllAdjustments"}"#).unwrap(),
            Command::ResetAllAdjustments
        );
    }

    #[test]
    fn test_parse_navigate_stack_group() {
        assert_eq!(
            parse_command(r#"{"kind":"NavigateStackGroup","delta":-1}"#).unwrap(),
            Command::NavigateStackGroup(-1)
        );
    }

    #[test]
    fn test_parse_navigate_intra_stack() {
        assert_eq!(
            parse_command(r#"{"kind":"NavigateIntraStack","delta":2}"#).unwrap(),
            Command::NavigateIntraStack(2)
        );
    }

    #[test]
    fn test_parse_open_photo_context_menu() {
        assert_eq!(
            parse_command(
                r#"{"kind":"OpenPhotoContextMenu","x":10.5,"y":20.0,"target":"/a.jpg"}"#
            )
            .unwrap(),
            Command::OpenPhotoContextMenu {
                x: 10.5,
                y: 20.0,
                target: "/a.jpg".to_owned(),
            }
        );
    }

    #[test]
    fn test_parse_close_context_menu() {
        assert_eq!(
            parse_command(r#"{"kind":"CloseContextMenu"}"#).unwrap(),
            Command::CloseContextMenu
        );
    }

    #[test]
    fn test_parse_move_context_menu_selection() {
        assert_eq!(
            parse_command(r#"{"kind":"MoveContextMenuSelection","delta":-1}"#).unwrap(),
            Command::MoveContextMenuSelection(-1)
        );
    }

    #[test]
    fn test_parse_open_dialog_settings() {
        assert_eq!(
            parse_command(r#"{"kind":"OpenDialog","dialog":{"kind":"settings"}}"#).unwrap(),
            Command::OpenDialog(ActiveDialog::Settings)
        );
    }

    #[test]
    fn test_parse_open_dialog_batch_confirm() {
        assert_eq!(
            parse_command(
                r#"{"kind":"OpenDialog","dialog":{"kind":"batchConfirm","op":"move"}}"#
            )
            .unwrap(),
            Command::OpenDialog(ActiveDialog::BatchConfirm(
                photo_domain::BatchOpType::Move
            ))
        );
    }

    #[test]
    fn test_parse_open_dialog_plugin_modal() {
        assert_eq!(
            parse_command(
                r#"{"kind":"OpenDialog","dialog":{"kind":"pluginModal","pluginId":"p1","slotId":"s1"}}"#
            )
            .unwrap(),
            Command::OpenDialog(ActiveDialog::PluginModal {
                plugin_id: "p1".to_owned(),
                slot_id: "s1".to_owned(),
            })
        );
    }

    #[test]
    fn test_parse_close_dialog() {
        assert_eq!(
            parse_command(r#"{"kind":"CloseDialog"}"#).unwrap(),
            Command::CloseDialog
        );
    }

    #[test]
    fn test_parse_set_status_message() {
        assert_eq!(
            parse_command(r#"{"kind":"SetStatusMessage","text":"ready"}"#).unwrap(),
            Command::SetStatusMessage("ready".to_owned())
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetStatusMessage","message":"legacy"}"#).unwrap(),
            Command::SetStatusMessage("legacy".to_owned())
        );
    }

    #[test]
    fn test_parse_set_grid_columns() {
        assert_eq!(
            parse_command(r#"{"kind":"SetGridColumns","columns":5}"#).unwrap(),
            Command::SetGridColumns(5)
        );
    }

    #[test]
    fn test_parse_set_lights_out() {
        assert_eq!(
            parse_command(r#"{"kind":"SetLightsOut","mode":"blackout"}"#).unwrap(),
            Command::SetLightsOut(LightsOutMode::Blackout)
        );
    }

    #[test]
    fn test_parse_cycle_lights_out() {
        assert_eq!(
            parse_command(r#"{"kind":"CycleLightsOut"}"#).unwrap(),
            Command::CycleLightsOut
        );
    }

    #[test]
    fn test_parse_recompute_pipeline() {
        assert_eq!(
            parse_command(r#"{"kind":"RecomputePipeline"}"#).unwrap(),
            Command::RecomputePipeline
        );
    }

    #[test]
    fn test_parse_toggle_semantic_chip() {
        assert_eq!(
            parse_command(r#"{"kind":"ToggleSemanticChip","chip":"in_flight"}"#).unwrap(),
            Command::ToggleSemanticChip(photo_engine::semantic_search::SemanticChip::InFlight)
        );
    }

    #[test]
    fn test_parse_clear_semantic_state() {
        assert_eq!(
            parse_command(r#"{"kind":"ClearSemanticState"}"#).unwrap(),
            Command::ClearSemanticState
        );
    }

    #[test]
    fn test_parse_missing_fields_error() {
        assert!(parse_command(r#"{"kind":"SelectSingle"}"#).is_err());
        assert!(parse_command(r#"{"kind":"SetSort","by":"file_name"}"#).is_err());
        assert!(parse_command(r#"{"kind":"SetAdjustField","field":"bogus","raw":1}"#).is_err());
        assert!(parse_command(r#"{"kind":"SetLightsOut","mode":"bogus"}"#).is_err());
        assert!(parse_command(r#"{"kind":"OpenDialog","dialog":{"kind":"bogus"}}"#).is_err());
    }

    #[test]
    fn test_shell_reports_defaults() {
        let store = StateStore::new(test_state());
        let shell = shell_of(&store);
        assert_eq!(shell.view_mode, "grid");
        assert_eq!(shell.photo_count, 0);
        assert_eq!(shell.selected_count, 0);
        assert!(!shell.has_active_filter);
        assert_eq!(shell.sort_by, "file_name");
        assert_eq!(shell.sort_direction, "asc");
        assert_eq!(shell.grid_columns, 4);
        assert_eq!(shell.lights_out, "off");
        assert_eq!(shell.status_message, None);
        assert_eq!(shell.revision, 0);
        assert_eq!(shell.task_count, 0);
    }

    #[test]
    fn test_shell_reflects_commands() {
        let store = StateStore::new(test_state());
        store.apply_command(Command::SetStatusMessage("hello".into()));
        store.apply_command(Command::SetGridColumns(5));
        store.apply_command(Command::CycleLightsOut);
        store.apply_command(Command::SetSort {
            by: photo_domain::SortBy::Rating,
            direction: photo_domain::SortDirection::Descending,
        });
        store.apply_command(Command::SetSearchQuery("eagle".into()));
        let shell = shell_of(&store);
        assert_eq!(shell.status_message.as_deref(), Some("hello"));
        assert_eq!(shell.grid_columns, 5);
        assert_eq!(shell.lights_out, "dim");
        assert_eq!(shell.sort_by, "rating");
        assert_eq!(shell.sort_direction, "desc");
        assert!(shell.has_active_filter);
    }

    #[test]
    fn test_shell_json_field_names() {
        let store = StateStore::new(test_state());
        let json = shell_json(&shell_of(&store));
        for key in [
            "viewMode",
            "photoCount",
            "selectedCount",
            "hasActiveFilter",
            "sortBy",
            "sortDirection",
            "gridColumns",
            "lightsOut",
            "statusMessage",
            "revision",
            "tasks",
        ] {
            assert!(json.get(key).is_some(), "缺少字段 {key}");
        }
        assert_eq!(json.get("statusMessage"), Some(&JsonValue::Null));
        assert_eq!(json.get("tasks").unwrap().get("count").unwrap().as_u64(), Some(0));
    }

    #[test]
    fn test_event_json_carries_notices() {
        let mut ev = StateEvent::new(3, pitta_state::DomainSet::single(RevisionDomain::View), ChangeOrigin::User);
        ev.notices.push(Notice::Status { text: "saved".into() });
        ev.notices.push(Notice::Toast { kind: pitta_state::ToastKind::Info, text: "toast".into(), ttl_ms: 1000 });
        ev.notices.push(Notice::Focus(pitta_state::FocusRequest::Root));
        let summary = EventSummary::from_event(&ev);
        let json = event_json(&summary);
        assert_eq!(json.get("notices").unwrap().get("status").unwrap().as_str(), Some("saved"));
        assert_eq!(json.get("notices").unwrap().get("toasts").unwrap()[0].as_str(), Some("toast"));
        assert_eq!(json.get("notices").unwrap().get("toasts").unwrap().as_array().unwrap().len(), 1);
    }

    // ── 照片清单与缩略图接口（Phase 3 数据层） ──

    /// 构造带两张照片的 State（直接写入清单与管线）。
    fn test_state() -> State {
        let mut s = State::with_config(
            photo_config::AppConfig::default(),
            None,
            0,
            Default::default(),
        );
        s.persist_config = false;
        s.global_db = None;
        s
    }

    fn state_with_items() -> State {
        let mut state = test_state();
        let mut a = photo_domain::CaptureMeta::from_capture(
            &photo_domain::Capture {
                base_name: "a".to_owned(),
                source_files: vec![photo_domain::SourceFile {
                    path: std::path::PathBuf::from("/photos/a.jpg"),
                    format: photo_domain::ImageFormat::Jpeg,
                    file_size: Some(1234),
                }],
                primary_index: 0,
            },
            0,
        );
        a.rating = photo_domain::Rating::Three;
        a.flag = Some(photo_domain::Flag::Pick);
        a.color_label = photo_domain::ColorLabel::Red;
        let b = photo_domain::CaptureMeta::from_capture(
            &photo_domain::Capture {
                base_name: "b".to_owned(),
                source_files: vec![photo_domain::SourceFile {
                    path: std::path::PathBuf::from("/photos/b.jpg"),
                    format: photo_domain::ImageFormat::Jpeg,
                    file_size: Some(4321),
                }],
                primary_index: 0,
            },
            1,
        );
        state.items = vec![a, b];
        state.recompute_pipeline();
        state
    }

    #[test]
    fn test_items_json_fields_and_pagination() {
        let state = state_with_items();
        let page = items_json(&state, 0, 10);
        assert_eq!(page.get("total").unwrap().as_u64(), Some(2));
        let items = page.get("items").unwrap().as_array().unwrap();
        assert_eq!(items.len(), 2);
        let first = &items[0];
        for key in [
            "index", "name", "path", "size", "rating", "flag", "colorLabel", "isVideo",
            "stackKey", "stackActive", "stackSize", "thumb",
        ] {
            assert!(first.get(key).is_some(), "缺少字段 {key}");
        }
        assert_eq!(first.get("index").unwrap().as_u64(), Some(0));
        assert_eq!(first.get("name").unwrap().as_str(), Some("a.jpg"));
        assert_eq!(first.get("path").unwrap().as_str(), Some("/photos/a.jpg"));
        assert_eq!(first.get("size").unwrap().as_u64(), Some(1234));
        assert_eq!(first.get("rating").unwrap().as_u64(), Some(3));
        assert_eq!(first.get("flag").unwrap().as_str(), Some("pick"));
        assert_eq!(first.get("colorLabel").unwrap().as_str(), Some("red"));
        assert_eq!(first.get("isVideo").unwrap().as_bool(), Some(false));
        assert_eq!(first.get("stackActive").unwrap().as_bool(), Some(true));
        assert_eq!(first.get("stackSize").unwrap().as_u64(), Some(1));
        assert_eq!(first.get("thumb"), Some(&JsonValue::Null));
        // 分页：offset 越界返回空 items 但 total 仍为 2。
        let tail = items_json(&state, 5, 10);
        assert_eq!(tail.get("items").unwrap().as_array().unwrap().len(), 0);
        assert_eq!(tail.get("offset").unwrap().as_u64(), Some(2));
    }

    #[test]
    fn test_items_json_exposes_subject_bbox_and_fallback() {
        let mut state = state_with_items();
        state.items[0].subjects.push(photo_domain::SubjectSummary {
            index: 0,
            display_name: "普通翠鸟".to_owned(),
            latin_name: "Alcedo atthis".to_owned(),
            confidence: Some(95.0),
            verified: true,
            bbox: photo_domain::BBox::new(0.15, 0.2, 0.75, 0.85),
            ..photo_domain::SubjectSummary::default()
        });
        state.items[1].taxon_bbox = Some(photo_domain::BBox::new(0.1, 0.1, 0.5, 0.6));
        let page = items_json(&state, 0, 10);
        let items = page.get("items").unwrap().as_array().unwrap();
        let b0 = items[0].get("subjectBbox").unwrap();
        assert!((b0.get("x1").and_then(JsonValue::as_f64).unwrap() - 0.15).abs() < 1e-4);
        assert!((b0.get("y2").and_then(JsonValue::as_f64).unwrap() - 0.85).abs() < 1e-4);
        let b1 = items[1].get("subjectBbox").unwrap();
        assert!((b1.get("x2").and_then(JsonValue::as_f64).unwrap() - 0.5).abs() < 1e-4);
    }

    #[test]
    fn test_thumbnail_json_null_when_missing() {
        let state = state_with_items();
        assert_eq!(thumbnail_json(&state, 0), JsonValue::Null);
        assert_eq!(thumbnail_json(&state, 99), JsonValue::Null);
    }

    #[test]
    fn test_thumbnail_json_data_uri_from_cached_path() {
        let mut state = state_with_items();
        let cache = std::env::temp_dir().join(format!("pitta-thumb-{}", std::process::id()));
        std::fs::create_dir_all(&cache).unwrap();
        let thumb = cache.join("x.jpg");
        std::fs::write(&thumb, b"\xff\xd8jpegbytes").unwrap();
        state.remember_thumb_path("/photos/a.jpg", Some(1234), pitta_imaging::THUMB_SIZE_GRID, thumb.clone());
        let uri = thumbnail_json(&state, 0);
        let text = uri.as_str().expect("data uri string");
        assert!(text.starts_with("data:image/jpeg;base64,"), "got {text}");
        let encoded = &text["data:image/jpeg;base64,".len()..];
        // "/9hq" + base64("jpegbytes")
        assert!(encoded.starts_with("/9hq"), "got {encoded}");
        let _ = std::fs::remove_file(&thumb);
    }

    #[test]
    fn test_encode_base64_roundtrip_samples() {
        assert_eq!(encode_base64(b"a"), "YQ==");
        assert_eq!(encode_base64(b"ab"), "YWI=");
        assert_eq!(encode_base64(b"abc"), "YWJj");
        assert_eq!(encode_base64(b"\xff\xd8\xff"), "/9j/");
    }

    #[test]
    fn test_shell_reports_current_dir_and_thumb_count() {
        let store = StateStore::new(test_state());
        store.apply_command(Command::OpenDirectory("/photos".to_owned()));
        let shell = shell_of(&store);
        assert_eq!(shell.current_dir.as_deref(), Some("/photos"));
        assert_eq!(shell.thumb_count, 0);
        let json = shell_json(&shell);
        assert_eq!(json.get("currentDir").unwrap().as_str(), Some("/photos"));
        assert_eq!(json.get("thumbCount").unwrap().as_u64(), Some(0));
    }

    #[test]
    fn test_dispatch_grid_columns_updates_shell() {
        let result = StateApi::dispatch(r#"{"kind":"SetGridColumns","columns":6}"#.to_owned());
        assert_eq!(result.get("ok").unwrap().as_bool(), Some(true));
        let shell = with_store(|store| shell_of(store));
        assert_eq!(shell.grid_columns, 6);
    }

    #[test]
    fn test_shell_reports_active_dialog() {
        let store = StateStore::new(test_state());
        assert!(shell_json(&shell_of(&store)).get("activeDialog").unwrap().is_null());
        let _ = store.apply_command(Command::OpenDialog(ActiveDialog::Settings));
        let json = shell_json(&shell_of(&store));
        assert_eq!(
            json.get("activeDialog").and_then(|d| d.get("kind")).and_then(JsonValue::as_str),
            Some("settings")
        );
        let _ = store.apply_command(Command::CloseDialog);
        assert!(shell_json(&shell_of(&store)).get("activeDialog").unwrap().is_null());
    }

    #[test]
    fn test_dispatch_delete_selected_runs_task_and_records_undo() {
        let dir = std::env::temp_dir().join(format!("pitta-delete-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let photo = dir.join("a.jpg");
        std::fs::write(&photo, b"jpg").unwrap();
        let opened = crate::tasks::TaskApi::open_directory(
            serde_json::json!({ "path": dir.to_string_lossy() }).to_string(),
        );
        assert_eq!(opened.get("ok").and_then(JsonValue::as_bool), Some(true), "{opened}");
        // 扫描走任务板：drain 直到清单落地。
        for _ in 0..200 {
            let _ = crate::tasks::TaskApi::drain_commits();
            if with_store(|store| store.read(|s| !s.items.is_empty())) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // drain 之前提交可能还在路上：等待扫描收尾后再选中。
        for _ in 0..200 {
            let _ = StateApi::dispatch(r#"{"kind":"SelectAll"}"#.to_owned());
            if with_store(|store| store.read(|s| !s.selected_indices.is_empty())) {
                break;
            }
            let _ = crate::tasks::TaskApi::drain_commits();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = StateApi::dispatch(r#"{"kind":"SelectAll"}"#.to_owned());
        // 未携带 confirmed: true 时必须被硬守卫拦截，绝不启动物理删除任务。
        let blocked = StateApi::dispatch(r#"{"kind":"DeleteSelected"}"#.to_owned());
        assert_eq!(blocked.get("ok").and_then(JsonValue::as_bool), Some(false), "{blocked}");
        assert_eq!(
            blocked.get("error").and_then(JsonValue::as_str),
            Some("删除操作需要显式确认参数 confirmed: true")
        );
        assert!(photo.exists(), "未带 confirmed: true 时文件绝不可被移至回收站");

        let started = StateApi::dispatch(r#"{"kind":"DeleteSelected","confirmed":true}"#.to_owned());
        assert_eq!(started.get("ok").and_then(JsonValue::as_bool), Some(true), "{started}");
        for _ in 0..200 {
            let _ = crate::tasks::TaskApi::drain_commits();
            // 文件删除与撤销登记在同一次提交里：以撤销日志为准，文件状态只是附带检查。
            if with_store(|store| store.read(|s| s.op_journal.has_pending())) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!photo.exists(), "文件应已移至回收站");
        assert!(with_store(|store| store.read(|s| s.op_journal.has_pending())), "撤销日志应已登记");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_species_json_aggregates_and_sorts_by_count() {
        let mut state = test_state();
        let meta = |name: &str, taxon: Option<&str>| {
            let mut m = photo_domain::CaptureMeta::from_capture(
                &photo_domain::Capture {
                    base_name: name.to_owned(),
                    source_files: vec![photo_domain::SourceFile {
                        path: std::path::PathBuf::from(format!("/photos/{name}.jpg")),
                        format: photo_domain::ImageFormat::Jpeg,
                        file_size: Some(1),
                    }],
                    primary_index: 0,
                },
                0,
            );
            m.taxon_name = taxon.map(str::to_owned);
            m
        };
        state.items = vec![
            meta("a", Some("Parus major")),
            meta("b", Some("Parus major")),
            meta("c", Some("Passer montanus")),
            // 空白物种名不计入。
            meta("d", Some("  ")),
            meta("e", None),
        ];
        let json = species_json(&state);
        assert_eq!(json.get("total").and_then(JsonValue::as_u64), Some(2));
        let rows = json.get("species").and_then(JsonValue::as_array).unwrap();
        assert_eq!(rows[0].get("name").and_then(JsonValue::as_str), Some("Parus major"));
        assert_eq!(rows[0].get("count").and_then(JsonValue::as_u64), Some(2));
        assert_eq!(rows[1].get("count").and_then(JsonValue::as_u64), Some(1));
    }

    #[test]
    fn test_footprint_json_cells_and_skips_invalid_gps() {
        let mut state = test_state();
        let meta = |name: &str, lat: Option<f64>, lng: Option<f64>| {
            let mut m = photo_domain::CaptureMeta::from_capture(
                &photo_domain::Capture {
                    base_name: name.to_owned(),
                    source_files: vec![photo_domain::SourceFile {
                        path: std::path::PathBuf::from(format!("/photos/{name}.jpg")),
                        format: photo_domain::ImageFormat::Jpeg,
                        file_size: Some(1),
                    }],
                    primary_index: 0,
                },
                0,
            );
            m.gps_lat = lat;
            m.gps_lon = lng;
            m
        };
        state.items = vec![
            // 同一格的两张：聚合为一个点位，取平均坐标。
            meta("a", Some(31.2001), Some(121.4001)),
            meta("b", Some(31.2003), Some(121.4003)),
            // 另一格。
            meta("c", Some(39.9000), Some(116.4000)),
            // 经纬度超出范围，不计入。
            meta("d", Some(95.0), Some(121.0)),
            // 缺 GPS，不计入。
            meta("e", None, None),
        ];
        let json = footprint_json(&state);
        assert_eq!(json.get("total").and_then(JsonValue::as_u64), Some(3));
        let points = json.get("points").and_then(JsonValue::as_array).unwrap();
        assert_eq!(points.len(), 2);
        // 张数多的点位在前。
        assert_eq!(points[0].get("count").and_then(JsonValue::as_u64), Some(2));
        assert_eq!(points[0].get("lat").and_then(JsonValue::as_f64), Some(31.2002));
        assert_eq!(points[1].get("count").and_then(JsonValue::as_u64), Some(1));
        assert_eq!(points[1].get("lng").and_then(JsonValue::as_f64), Some(116.4));
    }

    // ── 左栏资源与右栏信息接口（Phase 3 面板） ──

    #[test]
    fn test_directories_json_fields_and_entries() {
        let mut state = state_with_items();
        state.current_dir = Some(std::path::PathBuf::from("/photos"));
        state.subdirs = vec![
            std::path::PathBuf::from("/photos/2024"),
            std::path::PathBuf::from("/photos/trip"),
        ];
        state.favorite_dirs = vec![std::path::PathBuf::from("/favorites/birds")];
        state.recent_dirs = vec![std::path::PathBuf::from("/recent/a")];
        let json = directories_json(&state);
        assert_eq!(json.get("currentDir").and_then(JsonValue::as_str), Some("/photos"));
        let subdirs = json.get("subdirs").unwrap().as_array().unwrap();
        assert_eq!(subdirs.len(), 2);
        assert_eq!(subdirs[0].get("name").and_then(JsonValue::as_str), Some("2024"));
        assert_eq!(subdirs[0].get("path").and_then(JsonValue::as_str), Some("/photos/2024"));
        let favorites = json.get("favorites").unwrap().as_array().unwrap();
        assert_eq!(favorites.len(), 1);
        assert_eq!(favorites[0].get("name").and_then(JsonValue::as_str), Some("birds"));
        assert_eq!(favorites[0].get("path").and_then(JsonValue::as_str), Some("/favorites/birds"));
        let recents = json.get("recents").unwrap().as_array().unwrap();
        assert_eq!(recents.len(), 1);
        assert_eq!(recents[0].get("name").and_then(JsonValue::as_str), Some("a"));
        assert_eq!(recents[0].get("path").and_then(JsonValue::as_str), Some("/recent/a"));
        // 没有当前目录时 currentDir 为 null，其他列表为空数组。
        state.current_dir = None;
        state.subdirs.clear();
        state.favorite_dirs.clear();
        state.recent_dirs.clear();
        let empty = directories_json(&state);
        assert_eq!(empty.get("currentDir"), Some(&JsonValue::Null));
        assert_eq!(empty.get("subdirs").unwrap().as_array().unwrap().len(), 0);
        assert_eq!(empty.get("favorites").unwrap().as_array().unwrap().len(), 0);
        assert_eq!(empty.get("recents").unwrap().as_array().unwrap().len(), 0);
    }

    #[test]
    fn test_selection_info_json_null_then_first_selected() {
        let mut state = state_with_items();
        assert_eq!(selection_info_json(&state), JsonValue::Null);
        state.select_single(1);
        state.toggle_select(0);
        // 选中集合 [1, 0] 时取第一张选中照片（下标 1）。
        let json = selection_info_json(&state);
        for key in [
            "index", "name", "path", "size", "rating", "flag", "colorLabel", "isVideo",
        ] {
            assert!(json.get(key).is_some(), "缺少字段 {key}");
        }
        assert_eq!(json.get("index").and_then(JsonValue::as_u64), Some(1));
        assert_eq!(json.get("name").and_then(JsonValue::as_str), Some("b.jpg"));
        assert_eq!(json.get("path").and_then(JsonValue::as_str), Some("/photos/b.jpg"));
        assert_eq!(json.get("size").and_then(JsonValue::as_u64), Some(4321));
        assert_eq!(json.get("rating").and_then(JsonValue::as_u64), Some(0));
        assert_eq!(json.get("flag"), Some(&JsonValue::Null));
        assert_eq!(json.get("colorLabel").and_then(JsonValue::as_str), Some("none"));
        assert_eq!(json.get("isVideo").and_then(JsonValue::as_bool), Some(false));
        assert_eq!(json.get("selectedCount").and_then(JsonValue::as_u64), Some(2));
        let indices: Vec<u64> = json
            .get("selectedIndices")
            .and_then(JsonValue::as_array)
            .expect("缺少 selectedIndices")
            .iter()
            .filter_map(JsonValue::as_u64)
            .collect();
        assert_eq!(indices, vec![1, 0]);
        // 只保留约定字段，不带堆叠与缩略图字段。
        assert!(json.get("stackKey").is_none());
        assert!(json.get("thumb").is_none());
    }

    #[test]
    fn test_adjust_json_reports_raw_values() {
        let mut state = state_with_items();
        let defaults = adjust_json(&state);
        assert_eq!(defaults.get("exposure").and_then(JsonValue::as_f64), Some(0.0));
        assert_eq!(defaults.get("contrast").and_then(JsonValue::as_i64), Some(0));
        state.adjust = photo_domain::AdjustParams {
            exposure: 0.3,
            contrast: 12,
            saturation: -8,
            shadows: 20,
            highlights: -15,
            temperature: 5,
            tint: -3,
            ..photo_domain::AdjustParams::default()
        };
        let json = adjust_json(&state);
        let exposure = json.get("exposure").and_then(JsonValue::as_f64).unwrap();
        assert!((exposure - 0.3).abs() < 1e-6, "exposure={exposure}");
        assert_eq!(json.get("contrast").and_then(JsonValue::as_i64), Some(12));
        assert_eq!(json.get("saturation").and_then(JsonValue::as_i64), Some(-8));
        assert_eq!(json.get("shadows").and_then(JsonValue::as_i64), Some(20));
        assert_eq!(json.get("highlights").and_then(JsonValue::as_i64), Some(-15));
        assert_eq!(json.get("temperature").and_then(JsonValue::as_i64), Some(5));
        assert_eq!(json.get("tint").and_then(JsonValue::as_i64), Some(-3));
    }

    #[test]
    fn test_state_api_directories_reflects_store() {
        with_store(|store| {
            store.apply_command(Command::OpenDirectory("/photos".to_owned()));
        });
        let json = StateApi::directories();
        assert_eq!(json.get("currentDir").and_then(JsonValue::as_str), Some("/photos"));
        assert!(JsonValue::Array(vec![]).as_array().is_some_and(|a| a.is_empty()));
        let _ = with_store(|store| store.apply_command(Command::CloseDirectory));
        let empty = StateApi::directories();
        assert_eq!(empty.get("currentDir"), Some(&JsonValue::Null));
        let subdirs = empty.get("subdirs").unwrap().as_array().unwrap();
        assert!(subdirs.is_empty());
    }

    #[test]
    fn test_state_api_adjust_reflects_commands() {
        with_store(|store| {
            store.apply(|s| {
                let mut m = photo_domain::CaptureMeta::default();
                m.primary_path = "/photos/adj-test.jpg".to_owned();
                m.base_name = "adj-test".to_owned();
                m.primary_format = "JPG".to_owned();
                s.items = vec![m];
                s.recompute_pipeline();
                s.select_single(0);
                ((), pitta_state::Applied::none())
            });
        });
        let before = StateApi::adjust();
        assert!(before.get("contrast").is_some());
        let result = StateApi::dispatch(r#"{"kind":"SetAdjustField","field":"contrast","raw":15}"#.to_owned());
        assert_eq!(result.get("ok").and_then(JsonValue::as_bool), Some(true));
        let json = StateApi::adjust();
        assert_eq!(json.get("contrast").and_then(JsonValue::as_i64), Some(15));
        let _ = StateApi::dispatch(r#"{"kind":"ResetAllAdjustments"}"#.to_owned());
        assert_eq!(StateApi::adjust().get("contrast").and_then(JsonValue::as_i64), Some(0));
    }

    #[test]
    fn test_state_api_selection_info_reflects_dispatch() {
        let _ = StateApi::dispatch(r#"{"kind":"DeselectAll"}"#.to_owned());
        assert_eq!(StateApi::selection_info(), JsonValue::Null);
        let _ = StateApi::dispatch(r#"{"kind":"SelectAll"}"#.to_owned());
        // 当前 store 可能没有照片清单：有清单时返回第一张选中照片，否则仍为 null。
        let info = StateApi::selection_info();
        let has_items = with_store(|store| store.read(|s| s.items.len()));
        if has_items > 0 {
            assert_eq!(info.get("index").and_then(JsonValue::as_u64), Some(0));
        } else {
            assert_eq!(info, JsonValue::Null);
        }
    }

    #[test]
    fn test_parse_all_new_commands() {
        assert_eq!(
            parse_command(r#"{"kind":"SetSetting","key":"theme","value":"light"}"#).unwrap(),
            Command::SetSetting {
                key: "theme".to_owned(),
                value: "light".to_owned(),
            }
        );
        assert_eq!(
            parse_command(r#"{"kind":"RunContextMenuItem","id":"set_pick"}"#).unwrap(),
            Command::RunContextMenuItem {
                id: "set_pick".to_owned(),
            }
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetRating","rating":4}"#).unwrap(),
            Command::SetRating(4)
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetFlag","flag":"pick"}"#).unwrap(),
            Command::SetFlag(Some(photo_domain::Flag::Pick))
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetFlag","flag":"reject"}"#).unwrap(),
            Command::SetFlag(Some(photo_domain::Flag::Reject))
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetFlag","flag":null}"#).unwrap(),
            Command::SetFlag(None)
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetColorLabel","label":"green"}"#).unwrap(),
            Command::SetColorLabel(photo_domain::ColorLabel::Green)
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetColorLabel","color":"blue"}"#).unwrap(),
            Command::SetColorLabel(photo_domain::ColorLabel::Blue)
        );
        assert_eq!(parse_command(r#"{"kind":"Undo"}"#).unwrap(), Command::Undo);
        assert_eq!(
            parse_command(r#"{"kind":"CopyAdjustments"}"#).unwrap(),
            Command::CopyAdjustments
        );
        assert_eq!(
            parse_command(r#"{"kind":"PasteAdjustments"}"#).unwrap(),
            Command::PasteAdjustments
        );
        assert_eq!(
            parse_command(r#"{"kind":"NavigateFirst"}"#).unwrap(),
            Command::NavigateFirst
        );
        assert_eq!(
            parse_command(r#"{"kind":"NavigateLast"}"#).unwrap(),
            Command::NavigateLast
        );
        assert_eq!(
            parse_command(r#"{"kind":"ToggleSlideshowPlay"}"#).unwrap(),
            Command::ToggleSlideshowPlay
        );
        assert_eq!(
            parse_command(r#"{"kind":"ResetPreviewZoom"}"#).unwrap(),
            Command::ResetPreviewZoom
        );
        assert_eq!(
            parse_command(r#"{"kind":"ToggleOneToOne"}"#).unwrap(),
            Command::ToggleOneToOne
        );
        assert_eq!(
            parse_command(r#"{"kind":"ToggleCompare"}"#).unwrap(),
            Command::ToggleCompare
        );
        assert_eq!(
            parse_command(r#"{"kind":"ToggleBbox"}"#).unwrap(),
            Command::ToggleBbox
        );
        assert_eq!(
            parse_command(r#"{"kind":"ToggleFocus"}"#).unwrap(),
            Command::ToggleFocus
        );
        assert_eq!(
            parse_command(r#"{"kind":"ToggleClipping"}"#).unwrap(),
            Command::ToggleClipping
        );
        assert_eq!(
            parse_command(r#"{"kind":"CycleFocusPeaking"}"#).unwrap(),
            Command::CycleFocusPeaking
        );
        assert_eq!(
            parse_command(r#"{"kind":"ToggleShadowBoost"}"#).unwrap(),
            Command::ToggleShadowBoost
        );
        assert_eq!(
            parse_command(r#"{"kind":"ToggleThemeMode"}"#).unwrap(),
            Command::ToggleThemeMode
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetCropRect","x":0.1,"y":0.2,"w":0.6,"h":0.5}"#).unwrap(),
            Command::SetCropRect {
                x: 0.1,
                y: 0.2,
                w: 0.6,
                h: 0.5,
            }
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetCropRotation","angle":3.5}"#).unwrap(),
            Command::SetCropRotation(3.5)
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetCropRotation","rotation":-2.0}"#).unwrap(),
            Command::SetCropRotation(-2.0)
        );
        assert_eq!(parse_command(r#"{"kind":"ResetCrop"}"#).unwrap(), Command::ResetCrop);
        assert_eq!(
            parse_command(r#"{"kind":"CycleCropGuide"}"#).unwrap(),
            Command::CycleCropGuide
        );
        assert_eq!(
            parse_command(r#"{"kind":"FlipCropGuideOrientation"}"#).unwrap(),
            Command::FlipCropGuideOrientation
        );
        assert_eq!(
            parse_command(r#"{"kind":"FlipCropOrientation"}"#).unwrap(),
            Command::FlipCropOrientation
        );
        assert_eq!(
            parse_command(r#"{"kind":"ToggleCropAspectLock"}"#).unwrap(),
            Command::ToggleCropAspectLock
        );
        assert_eq!(
            parse_command(r#"{"kind":"CycleCropOverlayVisibility"}"#).unwrap(),
            Command::CycleCropOverlayVisibility
        );
        assert_eq!(
            parse_command(r#"{"kind":"ToggleCropStraighten"}"#).unwrap(),
            Command::ToggleCropStraighten
        );
        assert_eq!(parse_command(r#"{"kind":"Rotate90Cw"}"#).unwrap(), Command::Rotate90Cw);
        assert_eq!(parse_command(r#"{"kind":"Rotate90Ccw"}"#).unwrap(), Command::Rotate90Ccw);
        assert_eq!(
            parse_command(r#"{"kind":"FlipHorizontal"}"#).unwrap(),
            Command::FlipHorizontal
        );
        assert_eq!(
            parse_command(r#"{"kind":"FlipVertical"}"#).unwrap(),
            Command::FlipVertical
        );
        assert_eq!(
            parse_command(r#"{"kind":"ReviewPrevSubject"}"#).unwrap(),
            Command::ReviewPrevSubject
        );
        assert_eq!(
            parse_command(r#"{"kind":"ReviewNextSubject"}"#).unwrap(),
            Command::ReviewNextSubject
        );
        assert_eq!(
            parse_command(r#"{"kind":"ReviewPickCandidate","index":2}"#).unwrap(),
            Command::ReviewPickCandidate(2)
        );
        assert_eq!(
            parse_command(r#"{"kind":"ReviewConfirmSubject"}"#).unwrap(),
            Command::ReviewConfirmSubject
        );
        assert_eq!(
            parse_command(r#"{"kind":"ReviewConfirmAllSubjects"}"#).unwrap(),
            Command::ReviewConfirmAllSubjects
        );
        assert_eq!(
            parse_command(r#"{"kind":"ReviewSkipSubject"}"#).unwrap(),
            Command::ReviewSkipSubject
        );
        assert_eq!(
            parse_command(r#"{"kind":"ReviewConfirmSpeciesCluster","species":"白鹭"}"#).unwrap(),
            Command::ReviewConfirmSpeciesCluster("白鹭".to_owned())
        );
        assert_eq!(
            parse_command(r#"{"kind":"ReviewSetManualSpecies","speciesCn":"丹顶鹤","speciesLatin":"Grus japonensis"}"#).unwrap(),
            Command::ReviewSetManualSpecies {
                cn: "丹顶鹤".to_owned(),
                latin: "Grus japonensis".to_owned(),
            }
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetShowBbox","enabled":true}"#).unwrap(),
            Command::SetShowBbox(true)
        );
        assert_eq!(
            parse_command(r#"{"kind":"ReviewDeleteSubject"}"#).unwrap(),
            Command::ReviewDeleteSubject
        );
        assert_eq!(parse_command(r#"{"kind":"ReviewExit"}"#).unwrap(), Command::ReviewExit);
        assert_eq!(
            parse_command(r#"{"kind":"ReviewNextPhoto"}"#).unwrap(),
            Command::ReviewNextPhoto
        );
        assert_eq!(
            parse_command(r#"{"kind":"ReviewPrevPhoto"}"#).unwrap(),
            Command::ReviewPrevPhoto
        );
    }

    #[test]
    fn test_has_command_probes_return_validation_errors_not_unknown() {
        for kind in [
            "SetSetting",
            "ImportFolder",
            "ExportFolder",
            "RunContextMenuItem",
            "DeleteSelected",
            "ConfirmPluginTrash",
        ] {
            let res = StateApi::dispatch(format!(r#"{{"kind":"{kind}"}}"#));
            assert_eq!(res.get("ok").and_then(JsonValue::as_bool), Some(false), "{kind}: {res}");
            let err = res.get("error").and_then(JsonValue::as_str).unwrap();
            assert!(!err.starts_with("未支持的命令"), "{kind} probe returned: {err}");
        }
        let unknown = StateApi::dispatch(r#"{"kind":"DefinitelyMissing"}"#.to_owned());
        let err = unknown.get("error").and_then(JsonValue::as_str).unwrap();
        assert!(err.starts_with("未支持的命令"), "unknown probe returned: {err}");
    }

    #[test]
    fn test_has_command_readonly_and_delete_guard_blocks_unconfirmed_trash() {
        let rev_before = StateApi::revision();
        for kind in [
            "DeleteSelected",
            "ConfirmPluginTrash",
            "CancelPluginTrash",
            "RenameFiles",
            "BatchCopy",
            "BatchMove",
            "ImportFolder",
            "ExportFolder",
            "SetSetting",
            "SelectSingle",
            "ConfirmSpecies",
            "ListPlugins",
        ] {
            assert!(StateApi::has_command(kind.to_owned()), "expected {kind} supported");
        }
        assert!(!StateApi::has_command("DefinitelyMissing".to_owned()));
        assert!(!StateApi::has_command(String::new()));
        assert_eq!(StateApi::revision(), rev_before, "has_command 必须零副作用");

        // ConfirmPluginTrash 未带 confirmed: true 或 confirmed: false 均被拒绝且不消费 pending_plugin_trash
        let tmp_file = std::env::temp_dir().join(format!(
            "pitta-plugin-trash-guard-{}.jpg",
            std::process::id()
        ));
        std::fs::write(&tmp_file, b"guard").unwrap();
        with_store(|store| {
            store.apply(|s| {
                s.set_pending_plugin_trash(pitta_state::state::PendingPluginTrash {
                    plugin_id: "com.pitta.ext.duplicates".to_owned(),
                    plugin_name: "近重复照片检测".to_owned(),
                    paths: vec![tmp_file.clone()],
                });
                ((), Applied::none())
            });
        });
        for payload in [
            r#"{"kind":"ConfirmPluginTrash"}"#,
            r#"{"kind":"ConfirmPluginTrash","confirmed":false}"#,
            r#"{"kind":"DeleteSelected","confirmed":false}"#,
        ] {
            let res = StateApi::dispatch(payload.to_owned());
            assert_eq!(res.get("ok").and_then(JsonValue::as_bool), Some(false), "{payload}: {res}");
            assert_eq!(
                res.get("error").and_then(JsonValue::as_str),
                Some("删除操作需要显式确认参数 confirmed: true")
            );
        }
        assert!(tmp_file.exists(), "被拦截后文件必须完好无损");
        assert!(
            with_store(|store| store.read(|s| s.pending_plugin_trash.is_some())),
            "被拦截后 pending_plugin_trash 不应被提前消费清空"
        );
        with_store(|store| {
            store.apply(|s| {
                let _ = s.take_pending_plugin_trash();
                ((), Applied::none())
            });
        });
        let _ = std::fs::remove_file(&tmp_file);
    }

    #[test]
    fn test_item_adjust_json_reads_secondary_photo_by_relative_path() {
        let dir = std::env::temp_dir().join(format!(
            "pitta-item-adjust-rel-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let p0 = dir.join("primary.jpg");
        let p1 = dir.join("secondary.jpg");
        std::fs::write(&p0, b"0").unwrap();
        std::fs::write(&p1, b"1").unwrap();

        let fdb = photo_engine::folder_db::FolderDb::open_in_dir(&dir).unwrap();
        let mut saved = photo_domain::AdjustParams::default();
        saved.exposure = 1.25;
        saved.contrast = 18;
        saved.crop.left = 0.0;
        saved.crop.top = 0.0;
        saved.crop.right = 0.75;
        saved.crop.bottom = 0.8;
        // 按 persist_adjustments 真实落库口径以相对路径键写入
        fdb.put_adjustments("secondary.jpg", &saved).unwrap();

        let mk_meta = |base: &str, path: &Path| {
            photo_domain::CaptureMeta::from_capture(
                &photo_domain::Capture {
                    base_name: base.to_owned(),
                    source_files: vec![photo_domain::SourceFile {
                        path: path.to_path_buf(),
                        format: photo_domain::ImageFormat::Jpeg,
                        file_size: Some(1),
                    }],
                    primary_index: 0,
                },
                0,
            )
        };
        let mut s = test_state();
        s.current_dir = Some(dir.clone());
        s.folder_db = Some(fdb);
        s.items = vec![mk_meta("primary", &p0), mk_meta("secondary", &p1)];
        s.adjust_path = Some(p0.to_string_lossy().to_string());

        let adj1 = item_adjust_json(&s, 1);
        let exp = adj1.get("exposure").and_then(JsonValue::as_f64).unwrap();
        let con = adj1.get("contrast").and_then(JsonValue::as_i64).unwrap();
        let cw = adj1
            .get("crop")
            .and_then(|c| c.get("w"))
            .and_then(JsonValue::as_f64)
            .unwrap();
        assert!((exp - 1.25).abs() < 1e-4, "expected exposure 1.25, got {adj1}");
        assert_eq!(con, 18, "expected contrast 18, got {adj1}");
        assert!((cw - 0.75).abs() < 1e-4, "expected crop.w 0.75, got {adj1}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_shell_exposes_context_menu_and_runs_item() {
        let mut state = state_with_items();
        state.persist_config = false;
        let store = StateStore::new(state);
        assert_eq!(shell_json(&shell_of(&store)).get("contextMenu"), Some(&JsonValue::Null));

        // Populate context menu directly on local isolated store (same shape as StateApi::dispatch).
        store.apply(|s| {
            let items = pitta_model::context_menu::media_menu_items(
                false,
                1,
                photo_domain::MediaKind::Image,
            );
            let selected = pitta_model::context_menu::initial_selection(&items);
            s.context_menu = Some(pitta_state::state::PhotoContextMenu {
                x: 120.0,
                y: 240.0,
                target: "/photos/a.jpg".to_owned(),
                items,
                selected,
                plugin_actions: Vec::new(),
            });
            ((), Applied::domain(RevisionDomain::View))
        });
        let json = shell_json(&shell_of(&store));
        let menu = json.get("contextMenu").unwrap();
        assert_eq!(menu.get("open").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(menu.get("x").and_then(JsonValue::as_f64), Some(120.0));
        assert_eq!(menu.get("y").and_then(JsonValue::as_f64), Some(240.0));
        let items = menu.get("items").and_then(JsonValue::as_array).unwrap();
        assert!(!items.is_empty());
        assert!(items.iter().any(|i| i.get("id").and_then(JsonValue::as_str) == Some("set_pick")));

        store.apply_command(Command::RunContextMenuItem {
            id: "set_reject".to_owned(),
        });
        assert_eq!(
            store.read(|s| s.items[0].flag),
            Some(photo_domain::Flag::Reject)
        );
        assert_eq!(shell_json(&shell_of(&store)).get("contextMenu"), Some(&JsonValue::Null));
    }

    #[test]
    fn test_dispatch_open_context_menu_populates_items() {
        let res = StateApi::dispatch(
            r#"{"kind":"OpenPhotoContextMenu","x":12,"y":34,"target":"/photos/a.jpg"}"#.to_owned(),
        );
        assert_eq!(res.get("ok").and_then(JsonValue::as_bool), Some(true));
        let shell = StateApi::shell();
        let items = shell
            .get("contextMenu")
            .and_then(|m| m.get("items"))
            .and_then(JsonValue::as_array)
            .expect("contextMenu.items should be populated");
        assert!(!items.is_empty());
        let _ = StateApi::dispatch(r#"{"kind":"CloseContextMenu"}"#.to_owned());
    }

    #[test]
    fn test_shell_exposes_crop_mode_crop_draft_and_settings() {
        let mut state = state_with_items();
        state.persist_config = false;
        let store = StateStore::new(state);

        let before = shell_json(&shell_of(&store));
        assert_eq!(before.get("cropMode").and_then(JsonValue::as_bool), Some(false));
        assert_eq!(before.get("cropDraft"), Some(&JsonValue::Null));
        let settings = before.get("settings").unwrap();
        assert!(settings.get("theme").and_then(JsonValue::as_str).is_some());
        assert_eq!(settings.get("density").and_then(JsonValue::as_str), Some("comfortable"));
        assert_eq!(settings.get("filterGuard").and_then(JsonValue::as_str), Some("lock"));

        store.apply_command(Command::SetSetting {
            key: "theme".to_owned(),
            value: "light".to_owned(),
        });
        store.apply_command(Command::SetSetting {
            key: "density".to_owned(),
            value: "compact".to_owned(),
        });
        store.apply_command(Command::SetSetting {
            key: "filter_guard".to_owned(),
            value: "confirm".to_owned(),
        });
        store.apply_command(Command::EnterCropMode);
        store.apply_command(Command::SetCropRect {
            x: 0.1,
            y: 0.2,
            w: 0.6,
            h: 0.5,
        });
        let rect_snap = shell_json(&shell_of(&store));
        assert_eq!(rect_snap.get("cropMode").and_then(JsonValue::as_bool), Some(true));
        let rd = rect_snap.get("cropDraft").unwrap();
        assert!((rd.get("x").and_then(JsonValue::as_f64).unwrap() - 0.1).abs() < 1e-4);
        assert!((rd.get("y").and_then(JsonValue::as_f64).unwrap() - 0.2).abs() < 1e-4);
        assert!((rd.get("w").and_then(JsonValue::as_f64).unwrap() - 0.6).abs() < 1e-4);
        assert!((rd.get("h").and_then(JsonValue::as_f64).unwrap() - 0.5).abs() < 1e-4);

        store.apply_command(Command::SetCropRotation(2.5));
        let rot_snap = shell_json(&shell_of(&store));
        assert!(
            (rot_snap
                .get("cropDraft")
                .unwrap()
                .get("rotation")
                .and_then(JsonValue::as_f64)
                .unwrap()
                - 2.5)
                .abs()
                < 1e-3
        );
        store.apply_command(Command::FlipHorizontal);

        let after = shell_json(&shell_of(&store));
        assert_eq!(after.get("cropMode").and_then(JsonValue::as_bool), Some(true));
        let draft = after.get("cropDraft").unwrap();
        assert!((draft.get("rotation").and_then(JsonValue::as_f64).unwrap() + 2.5).abs() < 1e-3);
        assert_eq!(draft.get("flipH").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(draft.get("guide").and_then(JsonValue::as_str), Some("rule_of_thirds"));
        assert_eq!(draft.get("overlayVisible").and_then(JsonValue::as_str), Some("always"));
        assert_eq!(
            after.get("settings").and_then(|s| s.get("theme")).and_then(JsonValue::as_str),
            Some("light")
        );
        assert_eq!(
            after.get("settings").and_then(|s| s.get("density")).and_then(JsonValue::as_str),
            Some("compact")
        );
        assert_eq!(
            after.get("settings").and_then(|s| s.get("filterGuard")).and_then(JsonValue::as_str),
            Some("confirm")
        );
    }

    #[test]
    fn test_histogram_json_null_and_256_bins() {
        clear_histogram_cache();
        let mut state = test_state();
        assert_eq!(histogram_json(&state), JsonValue::Null);

        let dir = std::env::temp_dir().join(format!("pitta-hist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.png");
        let img = image::RgbImage::from_pixel(8, 8, image::Rgb([10, 120, 240]));
        img.save_with_format(&file, image::ImageFormat::Png).unwrap();

        state.items = vec![photo_domain::CaptureMeta::from_capture(
            &photo_domain::Capture {
                base_name: "sample".to_owned(),
                source_files: vec![photo_domain::SourceFile {
                    path: file.clone(),
                    format: photo_domain::ImageFormat::Png,
                    file_size: std::fs::metadata(&file).ok().map(|m| m.len()),
                }],
                primary_index: 0,
            },
            0,
        )];
        state.recompute_pipeline();
        state.select_single(0);

        // 首次未命中必须立即返回 null（绝不在引擎线程同步解码），并在后台计算。
        assert_eq!(histogram_json(&state), JsonValue::Null);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let json = loop {
            let v = histogram_json(&state);
            if !v.is_null() {
                break v;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "background histogram computation timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        for ch in ["r", "g", "b", "luma"] {
            let bins = json.get(ch).and_then(JsonValue::as_array).unwrap();
            assert_eq!(bins.len(), 256, "channel {ch} must have 256 bins");
        }
        assert_eq!(json.get("r").unwrap()[10].as_u64(), Some(64));
        assert_eq!(json.get("g").unwrap()[120].as_u64(), Some(64));
        assert_eq!(json.get("b").unwrap()[240].as_u64(), Some(64));

        // 命中缓存后删除源文件也能 O(1) 返回（零磁盘 I/O）。
        let _ = std::fs::remove_dir_all(&dir);
        let cached = histogram_json(&state);
        assert_eq!(cached.get("r").unwrap()[10].as_u64(), Some(64));
    }

    #[test]
    fn test_settings_json_exposes_all_extended_fields() {
        let mut state = state_with_items();
        state.persist_config = false;
        let store = StateStore::new(state);

        // Verify defaults expose every required key.
        let before = store.read(settings_json);
        for key in [
            "theme",
            "density",
            "filterGuard",
            "autoAdvanceAfterMark",
            "rememberBrowsePosition",
            "accentColor",
            "gridColumns",
            "stackMode",
            "viewingBackground",
            "includeSubdirectories",
            "skipRawOnRemovable",
            "fontFamily",
            "detectionSource",
            "recognitionClassifierMode",
            "recognitionClassifierModel",
            "recognitionCountry",
            "recognitionRegion",
            "tileDetection",
            "recognitionMaxSubjects",
            "recognitionReviewThreshold",
            "recognizerIdleUnloadMinutes",
            "appVersion",
            "logDir",
        ] {
            assert!(before.get(key).is_some(), "missing settings field {key}");
        }
        assert!(before.get("accentColor").and_then(JsonValue::as_str).is_some());
        assert_eq!(
            before.get("appVersion").and_then(JsonValue::as_str),
            Some(env!("CARGO_PKG_VERSION"))
        );

        // Explicitly reset accent_color to verify "default" mapping regardless of host config.
        store.apply_command(Command::SetSetting {
            key: "accent_color".to_owned(),
            value: "default".to_owned(),
        });
        assert_eq!(
            store.read(settings_json).get("accentColor").and_then(JsonValue::as_str),
            Some("default")
        );

        // Apply semantic updates and verify JSON projection.
        for (k, v) in [
            ("accent_color", "kingfisher"),
            ("auto_advance_after_mark", "true"),
            ("remember_browse_position", "false"),
            ("grid_columns", "3"),
            ("stack_mode", "by_file_name"),
            ("viewing_background", "gray18"),
            ("include_subdirectories", "true"),
            ("skip_raw_on_removable", "false"),
            ("font_family", "Noto Sans"),
            ("detection_source", "focus"),
            ("recognition_classifier_mode", "birds_only"),
            ("recognition_country", "us"),
            ("recognition_region", "浙江省"),
            ("tile_detection", "always"),
            ("recognition_max_subjects", "16"),
            ("recognition_review_threshold", "62.5"),
            ("recognizer_idle_unload_minutes", "15"),
        ] {
            store.apply_command(Command::SetSetting {
                key: k.to_owned(),
                value: v.to_owned(),
            });
        }
        let after = store.read(settings_json);
        assert_eq!(after.get("accentColor").and_then(JsonValue::as_str), Some("kingfisher"));
        assert_eq!(after.get("autoAdvanceAfterMark").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(after.get("rememberBrowsePosition").and_then(JsonValue::as_bool), Some(false));
        assert_eq!(after.get("gridColumns").and_then(JsonValue::as_u64), Some(3));
        assert_eq!(after.get("stackMode").and_then(JsonValue::as_str), Some("by_file_name"));
        assert_eq!(after.get("viewingBackground").and_then(JsonValue::as_str), Some("gray18"));
        assert_eq!(after.get("includeSubdirectories").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(after.get("skipRawOnRemovable").and_then(JsonValue::as_bool), Some(false));
        assert_eq!(after.get("fontFamily").and_then(JsonValue::as_str), Some("Noto Sans"));
        assert_eq!(after.get("detectionSource").and_then(JsonValue::as_str), Some("focus"));
        assert_eq!(
            after.get("recognitionClassifierMode").and_then(JsonValue::as_str),
            Some("birds_only")
        );
        assert_eq!(
            after.get("recognitionClassifierModel").and_then(JsonValue::as_str),
            Some("pitta.classifier.birdtrace")
        );
        assert_eq!(after.get("recognitionCountry").and_then(JsonValue::as_str), Some("US"));
        assert_eq!(after.get("recognitionRegion").and_then(JsonValue::as_str), Some("浙江省"));
        assert_eq!(after.get("tileDetection").and_then(JsonValue::as_str), Some("always"));
        assert_eq!(after.get("recognitionMaxSubjects").and_then(JsonValue::as_u64), Some(16));
        assert_eq!(
            after.get("recognitionReviewThreshold").and_then(JsonValue::as_f64),
            Some(62.5)
        );
        assert_eq!(
            after.get("recognizerIdleUnloadMinutes").and_then(JsonValue::as_u64),
            Some(15)
        );

        // Non-preset hex passes through as lowercase hex string.
        store.apply_command(Command::SetSetting {
            key: "accent_color".to_owned(),
            value: "#112233".to_owned(),
        });
        assert_eq!(
            store.read(settings_json).get("accentColor").and_then(JsonValue::as_str),
            Some("#112233")
        );

        // Unified recognition_classifier_model supports 3rd-party plugin IDs and roundtrips via settings_json.
        store.apply_command(Command::SetSetting {
            key: "recognition_classifier_model".to_owned(),
            value: "org.example.insect-classifier".to_owned(),
        });
        let custom_model_snap = store.read(settings_json);
        assert_eq!(
            custom_model_snap
                .get("recognitionClassifierModel")
                .and_then(JsonValue::as_str),
            Some("org.example.insect-classifier")
        );
        assert_eq!(
            custom_model_snap
                .get("recognitionClassifierMode")
                .and_then(JsonValue::as_str),
            Some("auto")
        );
    }

    #[test]
    fn test_state_api_theme_json_shape_and_accent_updates() {
        // StateApi::theme_json() returns valid JSON with cssVars.{theme,light,dark}.
        let raw = StateApi::theme_json();
        let root: JsonValue = serde_json::from_str(&raw).expect("themeJson must be valid JSON");
        let vars = root.get("cssVars").expect("themeJson must contain cssVars");
        for section in ["theme", "light", "dark"] {
            assert!(
                vars.get(section).and_then(JsonValue::as_object).is_some(),
                "missing cssVars.{section}"
            );
        }
        assert_eq!(vars["dark"]["zone-a-bg"].as_str(), Some("#121212"));
        assert_eq!(vars["light"]["zone-a-bg"].as_str(), Some("#eaeaea"));
        assert_eq!(vars["theme"]["zone-a-bg-gray18"].as_str(), Some("#737373"));

        // Isolated store verifies accent_color & font_family changes propagate into generated JSON.
        let store = StateStore::new(test_state());
        store.apply_command(Command::SetSetting {
            key: "accent_color".to_owned(),
            value: "moss".to_owned(),
        });
        let moss: JsonValue = serde_json::from_str(&store.read(theme_json_of)).unwrap();
        assert_eq!(moss["cssVars"]["light"]["primary"].as_str(), Some("#356645"));
        assert_eq!(moss["cssVars"]["dark"]["primary"].as_str(), Some("#7cb88e"));

        store.apply_command(Command::SetSetting {
            key: "accent_color".to_owned(),
            value: "kingfisher".to_owned(),
        });
        let kf: JsonValue = serde_json::from_str(&store.read(theme_json_of)).unwrap();
        assert_eq!(kf["cssVars"]["light"]["primary"].as_str(), Some("#1f6b78"));
        assert_eq!(kf["cssVars"]["dark"]["primary"].as_str(), Some("#66bcc9"));

        store.apply_command(Command::SetSetting {
            key: "accent_color".to_owned(),
            value: "sandstone".to_owned(),
        });
        let ochre: JsonValue = serde_json::from_str(&store.read(theme_json_of)).unwrap();
        assert_eq!(ochre["cssVars"]["light"]["primary"].as_str(), Some("#945f1f"));
        assert_eq!(ochre["cssVars"]["dark"]["primary"].as_str(), Some("#dba35c"));

        store.apply_command(Command::SetSetting {
            key: "accent_color".to_owned(),
            value: "ink".to_owned(),
        });
        let mono: JsonValue = serde_json::from_str(&store.read(theme_json_of)).unwrap();
        assert_ne!(
            mono["cssVars"]["light"]["primary"].as_str(),
            moss["cssVars"]["light"]["primary"].as_str()
        );

        store.apply_command(Command::SetSetting {
            key: "font_family".to_owned(),
            value: "Noto Sans CJK SC".to_owned(),
        });
        let with_font: JsonValue = serde_json::from_str(&store.read(theme_json_of)).unwrap();
        assert_eq!(
            with_font["cssVars"]["theme"]["font-sans"].as_str(),
            Some("Noto Sans CJK SC")
        );

        assert_eq!(resolve_accent_seed(None), "#4e7a5b");
        assert_eq!(resolve_accent_seed(Some("ochre")), "#b87d3b");
        assert_eq!(resolve_accent_seed(Some("mono")), "#111111");
        assert_eq!(resolve_accent_seed(Some("#3B82F6")), "#3B82F6");
        assert_eq!(resolve_accent_seed(Some("invalid")), "#4e7a5b");
    }

    #[test]
    fn test_shell_thumb_count_counts_only_current_items() {
        let mut state = state_with_items();
        state.remember_thumb_path(
            "/stale/other.jpg",
            Some(999),
            pitta_imaging::THUMB_SIZE_GRID,
            std::path::PathBuf::from("/tmp/stale.jpg"),
        );
        let store = StateStore::new(state);
        assert_eq!(shell_of(&store).thumb_count, 0);

        store.apply(|s| {
            s.remember_thumb_path(
                "/photos/a.jpg",
                Some(1234),
                pitta_imaging::THUMB_SIZE_GRID,
                std::path::PathBuf::from("/tmp/a.jpg"),
            );
            ((), Applied::domain(RevisionDomain::Library))
        });
        assert_eq!(shell_of(&store).thumb_count, 1);
    }

    #[test]
    fn test_items_json_stack_map_matches_item_json() {
        let mut state = state_with_items();
        state.stack_groups = vec![pitta_model::stacks::StackGroup {
            key: "grp-1".to_owned(),
            members: vec![0, 1],
            active: 1,
        }];
        // stack_mode == None 时不折叠，逐项输出并匹配 item_json
        state.app_config.stack_mode = StackMode::None;
        let unfolded = items_json(&state, 0, 10);
        let unfolded_items = unfolded.get("items").unwrap().as_array().unwrap();
        assert_eq!(unfolded_items.len(), 2);
        assert_eq!(unfolded_items[0], item_json(&state, 0).unwrap());
        assert_eq!(unfolded_items[1], item_json(&state, 1).unwrap());
        assert_eq!(unfolded_items[0].get("stackKey").and_then(JsonValue::as_str), Some("grp-1"));
        assert_eq!(unfolded_items[0].get("stackSize").and_then(JsonValue::as_u64), Some(2));
        assert_eq!(unfolded_items[0].get("stackActive").and_then(JsonValue::as_bool), Some(false));
        assert_eq!(unfolded_items[1].get("stackActive").and_then(JsonValue::as_bool), Some(true));

        // stack_mode != None 时按堆叠组折叠，仅输出主图（active = 1）
        state.app_config.stack_mode = StackMode::ByFileName;
        let folded = items_json(&state, 0, 10);
        assert_eq!(folded.get("total").and_then(JsonValue::as_u64), Some(1));
        assert_eq!(folded.get("stackGroupCount").and_then(JsonValue::as_u64), Some(1));
        let folded_items = folded.get("items").unwrap().as_array().unwrap();
        assert_eq!(folded_items.len(), 1);
        assert_eq!(folded_items[0], item_json(&state, 1).unwrap());
        assert_eq!(folded_items[0].get("stackKey").and_then(JsonValue::as_str), Some("grp-1"));
        assert_eq!(folded_items[0].get("stackSize").and_then(JsonValue::as_u64), Some(2));
        assert_eq!(folded_items[0].get("stackActive").and_then(JsonValue::as_bool), Some(true));
    }

    #[test]
    fn test_filmstrip_items_json_stays_flat_when_stacked() {
        let mut state = state_with_items();
        state.stack_groups = vec![pitta_model::stacks::StackGroup {
            key: "grp-1".to_owned(),
            members: vec![0, 1],
            active: 0,
        }];
        state.app_config.stack_mode = StackMode::ByFileName;
        // 选中索引越过折叠后的 stack_groups.len() (1)，仍应返回完整平铺 display_order
        let page = filmstrip_items_json(&state, Some(1), 200);
        assert_eq!(page.get("total").and_then(JsonValue::as_u64), Some(2));
        assert_eq!(page.get("offset").and_then(JsonValue::as_u64), Some(0));
        let arr = page.get("items").unwrap().as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0].get("index").and_then(JsonValue::as_u64), Some(0));
        assert_eq!(arr[1].get("index").and_then(JsonValue::as_u64), Some(1));
        assert_eq!(arr[1].get("stackSize").and_then(JsonValue::as_u64), Some(2));
    }

    #[test]
    fn test_thumbnail_json_reads_pt_thumbs_readonly() {
        let root = std::env::temp_dir().join(format!("pitta-state-pt-thumb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let thumbs = root.join(".pt").join("thumbs");
        std::fs::create_dir_all(&thumbs).unwrap();
        let photo = root.join("bird.jpg");
        std::fs::write(&photo, b"fake-jpeg").unwrap();
        let file_size = std::fs::metadata(&photo).unwrap().len();
        let source = photo_domain::SourceFile {
            path: photo.clone(),
            format: photo_domain::ImageFormat::Jpeg,
            file_size: Some(file_size),
        };
        let mgr = pitta_imaging::ImageManager::new_lazy(Some(thumbs));
        let cached = mgr
            .thumbnail_cache()
            .unwrap()
            .expected_path(&source, pitta_imaging::THUMB_SIZE_GRID, "std");
        std::fs::write(&cached, b"\xff\xd8thumb").unwrap();

        let mut state = test_state();
        state.current_dir = Some(root.clone());
        state.items = vec![photo_domain::CaptureMeta::from_capture(
            &photo_domain::Capture {
                base_name: "bird".to_owned(),
                source_files: vec![source],
                primary_index: 0,
            },
            0,
        )];
        let uri = thumbnail_json(&state, 0);
        let text = uri.as_str().expect("should read .pt/thumbs data uri");
        assert!(text.starts_with("data:image/jpeg;base64,"), "got {text}");

        let _ = std::fs::remove_dir_all(&root);
    }

    // ── P0 性能回归测试：StateSubscription Waker/FIFO、直方图异步缓存、thumb_count O(1) 缓存 ──

    struct CountingWake {
        wakes: std::sync::atomic::AtomicUsize,
        unpark: std::thread::Thread,
    }

    impl std::task::Wake for CountingWake {
        fn wake(self: Arc<Self>) {
            self.wake_by_ref();
        }

        fn wake_by_ref(self: &Arc<Self>) {
            self.wakes.fetch_add(1, Ordering::AcqRel);
            self.unpark.unpark();
        }
    }

    fn poll_once<F: std::future::Future + Unpin>(
        fut: &mut F,
        wake: &Arc<CountingWake>,
    ) -> std::task::Poll<F::Output> {
        let waker = std::task::Waker::from(wake.clone());
        let mut cx = std::task::Context::from_waker(&waker);
        std::pin::Pin::new(fut).poll(&mut cx)
    }

    fn block_on_with_timeout<F: std::future::Future>(
        fut: F,
        timeout: std::time::Duration,
    ) -> F::Output {
        let mut fut = std::pin::pin!(fut);
        let wake = Arc::new(CountingWake {
            wakes: std::sync::atomic::AtomicUsize::new(0),
            unpark: std::thread::current(),
        });
        let waker = std::task::Waker::from(wake.clone());
        let mut cx = std::task::Context::from_waker(&waker);
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if let std::task::Poll::Ready(out) = fut.as_mut().poll(&mut cx) {
                return out;
            }
            let now = std::time::Instant::now();
            assert!(now < deadline, "future timed out after {timeout:?}");
            std::thread::park_timeout(deadline.saturating_duration_since(now));
        }
    }

    #[test]
    fn test_state_subscription_fifo_order() {
        let store = StateStore::new(test_state());
        let sub = StateSubscription::new_on(&store);
        store.apply_command(Command::SetStatusMessage("first".into()));
        store.apply_command(Command::SetStatusMessage("second".into()));
        store.apply_command(Command::SetStatusMessage("third".into()));

        let ev1 = block_on_with_timeout(sub.next_future(), std::time::Duration::from_millis(50))
            .expect("ev1");
        let ev2 = block_on_with_timeout(sub.next_future(), std::time::Duration::from_millis(50))
            .expect("ev2");
        let ev3 = block_on_with_timeout(sub.next_future(), std::time::Duration::from_millis(50))
            .expect("ev3");

        assert_eq!(ev1["notices"]["status"].as_str(), Some("first"));
        assert_eq!(ev2["notices"]["status"].as_str(), Some("second"));
        assert_eq!(ev3["notices"]["status"].as_str(), Some("third"));
        assert!(ev1["revision"].as_u64().unwrap() < ev2["revision"].as_u64().unwrap());
        assert!(ev2["revision"].as_u64().unwrap() < ev3["revision"].as_u64().unwrap());
    }

    #[test]
    fn test_state_subscription_wakes_immediately_without_polling() {
        let store = StateStore::new(test_state());
        let sub = StateSubscription::new_on(&store);
        let wake = Arc::new(CountingWake {
            wakes: std::sync::atomic::AtomicUsize::new(0),
            unpark: std::thread::current(),
        });
        let mut fut = Box::pin(sub.next_future());
        assert!(poll_once(&mut fut, &wake).is_pending());
        assert_eq!(wake.wakes.load(Ordering::Acquire), 0);

        let started = std::time::Instant::now();
        store.apply_command(Command::SetStatusMessage("instant".into()));
        assert_eq!(wake.wakes.load(Ordering::Acquire), 1);

        let ev = match poll_once(&mut fut, &wake) {
            std::task::Poll::Ready(Some(ev)) => ev,
            other => panic!("expected Ready(Some), got {other:?}"),
        };
        assert_eq!(ev["notices"]["status"].as_str(), Some("instant"));
        assert!(
            started.elapsed() < std::time::Duration::from_millis(10),
            "expected immediate wake (<10ms), elapsed {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn test_state_subscription_stop_unblocks_pending_next() {
        let store = StateStore::new(test_state());
        let mut sub = StateSubscription::new_on(&store);
        assert_eq!(store.subscriber_count(), 1);
        let wake = Arc::new(CountingWake {
            wakes: std::sync::atomic::AtomicUsize::new(0),
            unpark: std::thread::current(),
        });
        let mut fut = Box::pin(sub.next_future());
        assert!(poll_once(&mut fut, &wake).is_pending());

        sub.stop();
        assert_eq!(wake.wakes.load(Ordering::Acquire), 1);
        assert_eq!(store.subscriber_count(), 0);
        assert_eq!(poll_once(&mut fut, &wake), std::task::Poll::Ready(None));
        // 停止后再次调用 next() 也立即返回 None，永不挂起。
        assert_eq!(
            block_on_with_timeout(sub.next_future(), std::time::Duration::from_millis(50)),
            None
        );
    }

    #[test]
    fn test_state_subscription_drop_unblocks_pending_next_and_unsubscribes() {
        let store = StateStore::new(test_state());
        let sub = StateSubscription::new_on(&store);
        assert_eq!(store.subscriber_count(), 1);
        let wake = Arc::new(CountingWake {
            wakes: std::sync::atomic::AtomicUsize::new(0),
            unpark: std::thread::current(),
        });
        let mut fut = Box::pin(sub.next_future());
        assert!(poll_once(&mut fut, &wake).is_pending());

        drop(sub);
        assert_eq!(wake.wakes.load(Ordering::Acquire), 1);
        assert_eq!(store.subscriber_count(), 0);
        assert_eq!(poll_once(&mut fut, &wake), std::task::Poll::Ready(None));
    }

    #[test]
    fn test_histogram_emits_preview_event_and_dedups_and_caches_errors() {
        clear_histogram_cache();
        let dir = std::env::temp_dir().join(format!(
            "pitta-hist-async-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("bird.png");
        let img = image::RgbImage::from_pixel(16, 16, image::Rgb([30, 90, 210]));
        img.save_with_format(&file, image::ImageFormat::Png).unwrap();

        with_store(|store| {
            store.apply(|s| {
                s.items = vec![
                    photo_domain::CaptureMeta::from_capture(
                        &photo_domain::Capture {
                            base_name: "bird".to_owned(),
                            source_files: vec![photo_domain::SourceFile {
                                path: file.clone(),
                                format: photo_domain::ImageFormat::Png,
                                file_size: std::fs::metadata(&file).ok().map(|m| m.len()),
                            }],
                            primary_index: 0,
                        },
                        0,
                    ),
                    photo_domain::CaptureMeta::from_capture(
                        &photo_domain::Capture {
                            base_name: "missing".to_owned(),
                            source_files: vec![photo_domain::SourceFile {
                                path: dir.join("missing.jpg"),
                                format: photo_domain::ImageFormat::Jpeg,
                                file_size: Some(42),
                            }],
                            primary_index: 0,
                        },
                        1,
                    ),
                ];
                s.recompute_pipeline();
                s.select_single(0);
                ((), Applied::domain(RevisionDomain::Library))
            });
        });

        let sub = StateSubscription::new();
        // 连续两次未命中：均立即返回 null 且只起一个在途任务。
        assert_eq!(StateApi::histogram(), JsonValue::Null);
        assert_eq!(StateApi::histogram(), JsonValue::Null);

        // 等待后台直方图完成并通过 Waker 发射 Preview 域事件。
        let ev = block_on_with_timeout(sub.next_future(), std::time::Duration::from_secs(5))
            .expect("expected preview event after histogram compute");
        let domains: Vec<&str> = ev["domains"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(JsonValue::as_str)
            .collect();
        assert!(domains.contains(&"preview"), "got domains: {domains:?}");

        // 命中缓存立即返回 256 bin 数据。
        let hist = StateApi::histogram();
        assert_eq!(hist["r"][30].as_u64(), Some(256));
        assert_eq!(hist["g"][90].as_u64(), Some(256));
        assert_eq!(hist["b"][210].as_u64(), Some(256));

        // 不可读文件进入负缓存：不发射多余 Preview 事件且后续不再起任务。
        let _ = StateApi::dispatch(r#"{"kind":"SelectSingle","index":1}"#.to_owned());
        let _ = block_on_with_timeout(sub.next_future(), std::time::Duration::from_millis(100));
        assert_eq!(StateApi::histogram(), JsonValue::Null);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            let key = HistogramCacheKey::from_params(
                dir.join("missing.jpg").to_string_lossy().to_string(),
                Some(42),
                &photo_domain::AdjustParams::default(),
                false,
            );
            if current_histogram_cache().lock().entries.peek(&key).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(StateApi::histogram(), JsonValue::Null);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_shell_thumb_count_cache_avoids_rescan_on_non_library_updates() {
        THUMB_COUNT_CACHE.with(|slot| {
            let mut c = slot.borrow_mut();
            c.key = None;
            c.scan_count = 0;
        });
        let mut state = state_with_items();
        state.remember_thumb_path(
            "/photos/a.jpg",
            Some(1234),
            pitta_imaging::THUMB_SIZE_GRID,
            PathBuf::from("/tmp/a.jpg"),
        );
        let store = StateStore::new(state);
        assert_eq!(shell_of(&store).thumb_count, 1);
        let scans_after_first = THUMB_COUNT_CACHE.with(|s| s.borrow().scan_count);
        assert_eq!(scans_after_first, 1);

        // Selection / View / Preview 命令不触发 Library 变更，shell_of() 必须走 O(1) 缓存命中。
        store.apply_command(Command::SelectSingle(0));
        store.apply_command(Command::SetStatusMessage("clicked".into()));
        store.apply_command(Command::SetGridColumns(6));
        assert_eq!(shell_of(&store).thumb_count, 1);
        assert_eq!(shell_of(&store).thumb_count, 1);
        assert_eq!(
            THUMB_COUNT_CACHE.with(|s| s.borrow().scan_count),
            scans_after_first,
            "non-library commands must not re-scan items for thumb_count"
        );

        // Library 域更新新增缩略图后缓存自动失效并重新计数。
        store.apply(|s| {
            s.remember_thumb_path(
                "/photos/b.jpg",
                Some(4321),
                pitta_imaging::THUMB_SIZE_GRID,
                PathBuf::from("/tmp/b.jpg"),
            );
            ((), Applied::domain(RevisionDomain::Library))
        });
        assert_eq!(shell_of(&store).thumb_count, 2);
        assert_eq!(
            THUMB_COUNT_CACHE.with(|s| s.borrow().scan_count),
            scans_after_first + 1
        );
    }

    #[test]
    fn test_histogram_cache_is_bounded_and_state_histogram_for_hits_immediately() {
        clear_histogram_cache();
        // 验证有界 LRU 上限 64。
        {
            let cache = current_histogram_cache();
            let mut guard = cache.lock();
            for i in 0..(HISTOGRAM_CACHE_CAPACITY + 16) {
                let key = HistogramCacheKey::from_params(
                    format!("/photos/item-{i}.jpg"),
                    Some(i as u64),
                    &photo_domain::AdjustParams::default(),
                    false,
                );
                guard.entries.insert(key, None, false);
            }
            assert_eq!(guard.entries.len(), HISTOGRAM_CACHE_CAPACITY);
        }

        // state.histogram_for(path) 命中时首次调用即同步 O(1) 返回，无需后台线程。
        let mut state = state_with_items();
        state.select_single(0);
        let sample = photo_engine::histogram::compute_histogram(&image::RgbImage::from_pixel(
            4,
            4,
            image::Rgb([5, 50, 200]),
        ));
        state.preview_image = Some((
            "/photos/a.jpg".to_owned(),
            pitta_imaging::EncodedImage::jpeg(Vec::new()),
        ));
        state.preview_histogram = Some(sample);
        let json = histogram_json(&state);
        assert_eq!(json["r"][5].as_u64(), Some(16));
        assert_eq!(json["g"][50].as_u64(), Some(16));
        assert_eq!(json["b"][200].as_u64(), Some(16));
    }

    // ── Wave 2 (P1) 测试：零拷贝 thumbnailPath（含中文/空格路径）与自然尺寸暴露 ──

    #[test]
    fn test_thumbnail_path_json_zero_copy_and_chinese_space_path() {
        let root = std::env::temp_dir().join(format!(
            "pitta-中文 路径-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("图片 2026-12-12").join(".pt").join("thumbs");
        std::fs::create_dir_all(&dir).unwrap();
        let thumb_file = dir.join("白鹭 #1%.jpg");
        std::fs::write(&thumb_file, b"\xff\xd8thumb-bytes").unwrap();

        let photo_path = root.join("图片 2026-12-12").join("白鹭 #1.RW2");
        let mut state = test_state();
        state.items = vec![photo_domain::CaptureMeta::from_capture(
            &photo_domain::Capture {
                base_name: "白鹭 #1".to_owned(),
                source_files: vec![photo_domain::SourceFile {
                    path: photo_path.clone(),
                    format: photo_domain::ImageFormat::from_extension("RW2").unwrap(),
                    file_size: Some(60_000_000),
                }],
                primary_index: 0,
            },
            0,
        )];
        state.recompute_pipeline();

        // 未命中返回 null。
        assert_eq!(thumbnail_path_json(&state, 0), JsonValue::Null);
        assert_eq!(thumbnail_path_json(&state, 99), JsonValue::Null);

        state.remember_thumb_path(
            &photo_path.to_string_lossy(),
            Some(60_000_000),
            pitta_imaging::THUMB_SIZE_GRID,
            thumb_file.clone(),
        );
        let path_val = thumbnail_path_json(&state, 0);
        let path_str = path_val.as_str().expect("thumbnailPath should be string");
        assert!(!path_str.starts_with("data:"), "must not be base64 data URI");
        assert!(!path_str.starts_with("file://"), "must be raw absolute path");
        assert!(Path::new(path_str).is_absolute(), "path must be absolute: {path_str}");
        assert_eq!(PathBuf::from(path_str), thumb_file);
        assert!(Path::new(path_str).is_file());

        // items() 同时带 thumb 与 thumbPath 且与 thumbnailPath 一致。
        let page = items_json(&state, 0, 10);
        let item = &page["items"][0];
        assert_eq!(item["thumb"].as_str(), Some(path_str));
        assert_eq!(item["thumbPath"].as_str(), Some(path_str));

        // 验证 nsh-core 的 Location::File 解析与 Access::media_url 均直接放行中文/空格/#/% 路径。
        let access = nsh_core::access::Access::default();
        assert_eq!(
            access.media_url(path_str, None, None).as_deref(),
            Some(path_str)
        );
        let resolved = nsh_core::image::loader::resolve(path_str, None);
        assert!(
            matches!(resolved, Some(nsh_core::image::loader::Location::File(ref p)) if p == &thumb_file),
            "nsh-core Location::File failed for Chinese/space path: {resolved:?}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_selection_info_and_items_expose_natural_dimensions() {
        clear_dimension_cache();
        // 1. CaptureMeta 已带 EXIF 尺寸时，items() 与 selectionInfo() 直接 O(1) 同步返回。
        let mut state = state_with_items();
        state.items[0].image_width = Some(8144);
        state.items[0].image_height = Some(5424);
        state.select_single(0);

        let page = items_json(&state, 0, 10);
        assert_eq!(page["items"][0]["width"].as_u64(), Some(8144));
        assert_eq!(page["items"][0]["height"].as_u64(), Some(5424));
        assert_eq!(page["items"][1]["width"], JsonValue::Null);
        assert_eq!(page["items"][1]["height"], JsonValue::Null);

        let sel = selection_info_json(&state);
        assert_eq!(sel["width"].as_u64(), Some(8144));
        assert_eq!(sel["height"].as_u64(), Some(5424));

        // 2. CaptureMeta 无 EXIF 尺寸时，selectionInfo() 立即返回 null 并后台读头，随后发射 Preview 事件并缓存。
        let dir = std::env::temp_dir().join(format!(
            "pitta-dims-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let jpg_path = dir.join("bird.jpg");
        let img = image::RgbImage::from_pixel(320, 200, image::Rgb([80, 120, 160]));
        img.save_with_format(&jpg_path, image::ImageFormat::Jpeg).unwrap();
        let file_size = std::fs::metadata(&jpg_path).unwrap().len();

        with_store(|store| {
            store.apply(|s| {
                s.items = vec![photo_domain::CaptureMeta::from_capture(
                    &photo_domain::Capture {
                        base_name: "bird".to_owned(),
                        source_files: vec![photo_domain::SourceFile {
                            path: jpg_path.clone(),
                            format: photo_domain::ImageFormat::Jpeg,
                            file_size: Some(file_size),
                        }],
                        primary_index: 0,
                    },
                    0,
                )];
                s.recompute_pipeline();
                s.select_single(0);
                ((), Applied::domain(RevisionDomain::Library))
            });
        });

        let sub = StateSubscription::new();
        let first = StateApi::selection_info();
        assert_eq!(first["width"], JsonValue::Null);
        assert_eq!(first["height"], JsonValue::Null);

        let ev = block_on_with_timeout(sub.next_future(), std::time::Duration::from_secs(5))
            .expect("expected preview event after dimension probe");
        let domains: Vec<&str> = ev["domains"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(JsonValue::as_str)
            .collect();
        assert!(domains.contains(&"preview"), "got domains: {domains:?}");

        let second = StateApi::selection_info();
        assert_eq!(second["width"].as_u64(), Some(320));
        assert_eq!(second["height"].as_u64(), Some(200));
        let item_after = StateApi::items(0.0, 10.0);
        assert_eq!(item_after["items"][0]["width"].as_u64(), Some(320));
        assert_eq!(item_after["items"][0]["height"].as_u64(), Some(200));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_parse_wave1_filter_and_stack_commands() {
        assert_eq!(
            parse_command(r#"{"kind":"SetMediaKind","mediaKind":"all"}"#).unwrap(),
            Command::SetMediaKind(None)
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetMediaKind","mediaKind":"image"}"#).unwrap(),
            Command::SetMediaKind(Some(photo_domain::MediaKind::Image))
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetMediaKind","mediaKind":"video"}"#).unwrap(),
            Command::SetMediaKind(Some(photo_domain::MediaKind::Video))
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetMediaKind","mediaKind":"audio"}"#).unwrap(),
            Command::SetMediaKind(Some(photo_domain::MediaKind::Audio))
        );
        assert!(parse_command(r#"{"kind":"SetMediaKind","mediaKind":"gif"}"#).is_err());

        assert_eq!(
            parse_command(r#"{"kind":"SetQuickFilter","filter":"all"}"#).unwrap(),
            Command::SetQuickFilter(QuickFilter::All)
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetQuickFilter","filter":"pick"}"#).unwrap(),
            Command::SetQuickFilter(QuickFilter::Pick)
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetQuickFilter","filter":"review"}"#).unwrap(),
            Command::SetQuickFilter(QuickFilter::Review)
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetQuickFilter","filter":"unrecognized"}"#).unwrap(),
            Command::SetQuickFilter(QuickFilter::Unrecognized)
        );
        assert!(parse_command(r#"{"kind":"SetQuickFilter","filter":"nope"}"#).is_err());

        assert_eq!(
            parse_command(r#"{"kind":"SetStackMode","mode":"none"}"#).unwrap(),
            Command::SetStackMode(StackMode::None)
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetStackMode","mode":"by_file_name"}"#).unwrap(),
            Command::SetStackMode(StackMode::ByFileName)
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetStackMode","mode":"by_time"}"#).unwrap(),
            Command::SetStackMode(StackMode::ByTime)
        );
        assert!(parse_command(r#"{"kind":"SetStackMode","mode":"invalid"}"#).is_err());

        assert_eq!(
            parse_command(r#"{"kind":"ToggleBatchIgnoreFilter"}"#).unwrap(),
            Command::ToggleBatchIgnoreFilter(None)
        );
        assert_eq!(
            parse_command(r#"{"kind":"ToggleBatchIgnoreFilter","ignore":true}"#).unwrap(),
            Command::ToggleBatchIgnoreFilter(Some(true))
        );
        assert!(parse_command(r#"{"kind":"ToggleBatchIgnoreFilter","ignore":"yes"}"#).is_err());

        assert_eq!(
            parse_command(r#"{"kind":"ClearAllFilters"}"#).unwrap(),
            Command::ClearAllFilters
        );
    }

    #[test]
    fn test_shell_exposes_wave1_fields() {
        let mut state = test_state();
        state.persist_config = false;
        state.app_config.stack_mode = StackMode::None;
        state.open_directory(PathBuf::from("/a/b"));
        state.open_directory(PathBuf::from("/a/b/c"));
        state.criteria.media_kind = Some(photo_domain::MediaKind::Video);
        state.criteria.recognition_filter = photo_domain::RecognitionFilter::NeedsReviewSubject;
        state.criteria.search_query = "kingfisher".to_owned();
        state.batch_ignore_filter = true;
        state.show_bbox = false;
        state.show_focus = true;
        state.show_clipping = true;
        state.preview_shadow_boost = true;

        let store = StateStore::new(state);
        let json = shell_json(&shell_of(&store));
        assert_eq!(json["mediaKind"].as_str(), Some("video"));
        assert_eq!(json["quickFilter"].as_str(), Some("review"));
        assert_eq!(json["stackMode"].as_str(), Some("none"));
        assert_eq!(json["batchIgnoreFilter"].as_bool(), Some(true));
        assert_eq!(json["searchQuery"].as_str(), Some("kingfisher"));
        assert_eq!(json["canGoBack"].as_bool(), Some(true));
        assert_eq!(json["canGoUp"].as_bool(), Some(true));
        assert_eq!(json["showBbox"].as_bool(), Some(false));
        assert_eq!(json["showFocus"].as_bool(), Some(true));
        assert_eq!(json["showClipping"].as_bool(), Some(true));
        assert_eq!(json["shadowBoost"].as_bool(), Some(true));
        assert_eq!(json["removableDir"].as_bool(), Some(false));
        assert!(json.get("skipRawOnRemovable").and_then(JsonValue::as_bool).is_some());
    }

    #[test]
    fn test_enriched_selection_info_items_and_adjust_crop() {
        let mut state = state_with_items();
        let meta = &mut state.items[0];
        meta.primary_format = "ARW".to_owned();
        meta.camera_make = Some("SONY".to_owned());
        meta.camera_model = Some("ILCE-1".to_owned());
        meta.lens = Some("FE 200-600mm".to_owned());
        meta.focal_length = Some("600mm".to_owned());
        meta.f_number = Some("f/6.3".to_owned());
        meta.exposure_time = Some("1/2000s".to_owned());
        meta.iso = Some(800);
        meta.date_taken = Some("2026-12-20 07:30:00".to_owned());
        meta.gps_lat = Some(30.1234);
        meta.gps_lon = Some(120.5678);
        meta.taxon_name = Some("普通翠鸟".to_owned());
        meta.recognition_status = Some(photo_domain::RecognitionStatus::Confirmed);
        meta.has_adjustments = true;
        meta.keywords = vec!["湿地".to_owned(), "飞版".to_owned()];
        meta.subjects = vec![photo_domain::SubjectSummary {
            index: 0,
            display_name: "普通翠鸟".to_owned(),
            latin_name: "Alcedo atthis".to_owned(),
            confidence: Some(92.5),
            verified: true,
            bbox: photo_domain::BBox::new(0.1, 0.2, 0.6, 0.8),
            ..photo_domain::SubjectSummary::default()
        }];
        state.select_single(0);

        let page = items_json(&state, 0, 10);
        assert_eq!(page["items"][0]["taxonName"].as_str(), Some("普通翠鸟"));
        assert_eq!(page["items"][0]["hasAdjustments"].as_bool(), Some(true));
        assert_eq!(page["items"][0]["recognitionStatus"].as_str(), Some("confirmed"));
        assert_eq!(page["items"][1]["taxonName"], JsonValue::Null);
        assert_eq!(page["items"][1]["hasAdjustments"].as_bool(), Some(false));
        assert_eq!(page["items"][1]["recognitionStatus"], JsonValue::Null);

        let sel = selection_info_json(&state);
        assert_eq!(sel["format"].as_str(), Some("ARW"));
        assert_eq!(sel["camera"].as_str(), Some("SONY ILCE-1"));
        assert_eq!(sel["lens"].as_str(), Some("FE 200-600mm"));
        assert_eq!(sel["focalLength"].as_str(), Some("600mm"));
        assert_eq!(sel["aperture"].as_str(), Some("f/6.3"));
        assert_eq!(sel["shutter"].as_str(), Some("1/2000s"));
        assert_eq!(sel["iso"].as_u64(), Some(800));
        assert_eq!(sel["dateTaken"].as_str(), Some("2026-12-20 07:30:00"));
        assert_eq!(sel["gpsLat"].as_f64(), Some(30.1234));
        assert_eq!(sel["gpsLng"].as_f64(), Some(120.5678));
        assert_eq!(sel["taxonName"].as_str(), Some("普通翠鸟"));
        assert_eq!(sel["latinName"].as_str(), Some("Alcedo atthis"));
        assert_eq!(sel["recognitionStatus"].as_str(), Some("confirmed"));
        assert_eq!(sel["hasAdjustments"].as_bool(), Some(true));
        assert_eq!(sel["keywords"], serde_json::json!(["湿地", "飞版"]));
        let subj = &sel["subjects"][0];
        assert_eq!(subj["index"].as_u64(), Some(0));
        assert_eq!(subj["displayName"].as_str(), Some("普通翠鸟"));
        assert_eq!(subj["latinName"].as_str(), Some("Alcedo atthis"));
        assert_eq!(subj["confidence"].as_f64(), Some(92.5));
        assert_eq!(subj["verified"].as_bool(), Some(true));
        assert!((subj["bbox"]["x1"].as_f64().unwrap() - 0.1).abs() < 1e-5);
        assert!((subj["bbox"]["y1"].as_f64().unwrap() - 0.2).abs() < 1e-5);
        assert!((subj["bbox"]["x2"].as_f64().unwrap() - 0.6).abs() < 1e-5);
        assert!((subj["bbox"]["y2"].as_f64().unwrap() - 0.8).abs() < 1e-5);

        // adjust().crop reflects committed crop when not in crop_mode, and draft crop when in crop_mode.
        state.adjust.crop = photo_domain::CropParams {
            left: 0.1,
            top: 0.2,
            right: 0.9,
            bottom: 0.8,
            angle: 2.5,
            quarter_turns: 1,
            flip_h: true,
            flip_v: false,
            aspect_locked: true,
            aspect_ratio: None,
        };
        let adj = adjust_json(&state);
        assert!((adj["crop"]["x"].as_f64().unwrap() - 0.1).abs() < 1e-5);
        assert!((adj["crop"]["y"].as_f64().unwrap() - 0.2).abs() < 1e-5);
        assert!((adj["crop"]["w"].as_f64().unwrap() - 0.8).abs() < 1e-5);
        assert!((adj["crop"]["h"].as_f64().unwrap() - 0.6).abs() < 1e-5);
        assert!((adj["crop"]["rotation"].as_f64().unwrap() - 2.5).abs() < 1e-5);
        assert_eq!(adj["crop"]["quarterTurns"].as_u64(), Some(1));
        assert_eq!(adj["crop"]["flipH"].as_bool(), Some(true));
        assert_eq!(adj["crop"]["flipV"].as_bool(), Some(false));

        state.crop_mode = true;
        state.crop_draft.flip_v = true;
        state.crop_draft.quarter_turns = 2;
        let adj_draft = adjust_json(&state);
        assert_eq!(adj_draft["crop"]["flipV"].as_bool(), Some(true));
        assert_eq!(adj_draft["crop"]["quarterTurns"].as_u64(), Some(2));
    }

    #[test]
    fn selection_info_json_includes_media_focus_quality_and_multi_summary() {
        let mut state = state_with_items();
        state.items.push(photo_domain::CaptureMeta {
            index: 2,
            base_name: "BIRD_03".to_owned(),
            primary_path: "/tmp/BIRD_03.ARW".to_owned(),
            primary_format: "ARW".to_owned(),
            file_size: Some(2 * 1024 * 1024),
            flag: None,
            ..photo_domain::CaptureMeta::default()
        });
        state.items[0].file_size = Some(10 * 1024 * 1024);
        state.items[0].flag = Some(photo_domain::Flag::Pick);
        state.items[0].focus_point = Some(photo_domain::FocusPoint {
            x: 0.42,
            y: 0.35,
            width: 0.1,
            height: 0.1,
            shape: photo_domain::FocusShape::Circle,
        });
        state.items[0].quality_score = Some(86.5);
        state.items[0].subject_sharpness = Some(91.2);
        state.items[0].head_sharpness = Some(88.4);
        state.items[0].aesthetic_score = Some(79.0);
        state.items[1].file_size = Some(5 * 1024 * 1024);
        state.items[1].flag = Some(photo_domain::Flag::Reject);
        state.recompute_pipeline();

        state.select_single(0);
        let single = selection_info_json(&state);
        assert_eq!(single["mediaKind"].as_str(), Some("image"));
        assert_eq!(single["focusPoint"]["shape"].as_str(), Some("circle"));
        assert!((single["focusPoint"]["x"].as_f64().unwrap() - 0.42).abs() < 1e-5);
        assert!((single["focusPoint"]["y"].as_f64().unwrap() - 0.35).abs() < 1e-5);
        assert_eq!(single["qualityScore"].as_f64(), Some(86.5));
        assert!((single["subjectSharpness"].as_f64().unwrap() - 91.2).abs() < 1e-4);
        assert!((single["headSharpness"].as_f64().unwrap() - 88.4).abs() < 1e-4);
        assert_eq!(single["aestheticScore"].as_f64(), Some(79.0));
        assert_eq!(single["selectedCount"].as_u64(), Some(1));
        assert_eq!(single["selectionSummary"], JsonValue::Null);

        state.selected_indices = vec![0, 1, 2];
        let multi = selection_info_json(&state);
        assert_eq!(multi["selectedCount"].as_u64(), Some(3));
        assert_eq!(multi["selectionSummary"]["count"].as_u64(), Some(3));
        assert_eq!(multi["selectionSummary"]["picks"].as_u64(), Some(1));
        assert_eq!(multi["selectionSummary"]["rejects"].as_u64(), Some(1));
        assert_eq!(multi["selectionSummary"]["unflagged"].as_u64(), Some(1));
        assert_eq!(
            multi["selectionSummary"]["totalBytes"].as_u64(),
            Some(17 * 1024 * 1024)
        );
    }

    #[test]
    fn test_wave2_bridge_fields_and_commands() {
        assert_eq!(
            parse_command(r#"{"kind":"SetMinRating","rating":3}"#).unwrap(),
            Command::SetMinRating(3)
        );
        assert_eq!(
            parse_command(r#"{"kind":"ToggleFavoriteDir","path":"/tmp/fav"}"#).unwrap(),
            Command::ToggleFavoriteDir(PathBuf::from("/tmp/fav"))
        );
        assert_eq!(
            parse_command(r#"{"kind":"RemoveRecentDir","path":"/tmp/rec"}"#).unwrap(),
            Command::RemoveRecentDir(PathBuf::from("/tmp/rec"))
        );
        assert_eq!(
            parse_command(r#"{"kind":"ApplyAdjustmentsToSelection"}"#).unwrap(),
            Command::ApplyAdjustmentsToSelection
        );
        assert_eq!(
            parse_command(r#"{"kind":"ReusePreviousAdjustments"}"#).unwrap(),
            Command::ReusePreviousAdjustments
        );

        let mut state = state_with_items();
        state.compare_mode = true;
        state.criteria.min_rating = Some(photo_domain::Rating::Four);
        state.adjust_clipboard = Some(photo_domain::AdjustParams::default());
        state.select_single(1);
        state.removable_drives = vec![photo_engine::removable::DriveInfo {
            path: "/media/sd".to_owned(),
            label: Some("EOS_DIGITAL".to_owned()),
            is_read_only: true,
            available_bytes: Some(1024),
            total_bytes: Some(4096),
            ..photo_engine::removable::DriveInfo::default()
        }];
        let store = StateStore::new(state);
        let shell = shell_json(&shell_of(&store));
        assert_eq!(shell["compareMode"].as_bool(), Some(true));
        assert_eq!(shell["minRating"].as_u64(), Some(4));

        store.read(|s| {
            let dirs = directories_json(s);
            assert_eq!(dirs["removableDrives"][0]["path"].as_str(), Some("/media/sd"));
            assert_eq!(dirs["removableDrives"][0]["label"].as_str(), Some("EOS_DIGITAL"));
            assert_eq!(dirs["removableDrives"][0]["isReadOnly"].as_bool(), Some(true));
            assert_eq!(dirs["removableDrives"][0]["availableBytes"].as_u64(), Some(1024));
            assert_eq!(dirs["removableDrives"][0]["totalBytes"].as_u64(), Some(4096));
            assert_eq!(dirs["smartCounts"]["all"].as_u64(), Some(s.items.len() as u64));

            let adj = adjust_json(s);
            assert_eq!(adj["hasClipboard"].as_bool(), Some(true));
            assert_eq!(adj["hasPrevious"].as_bool(), Some(true));
        });
    }

    #[test]
    fn test_wave3_commands_shell_fields_and_enriched_queries() {
        assert_eq!(
            parse_command(r#"{"kind":"RunImageTaggers"}"#).unwrap(),
            Command::RunImageTaggers
        );
        assert_eq!(
            parse_command(r#"{"kind":"ToggleRegionSelect"}"#).unwrap(),
            Command::ToggleRegionSelect(None)
        );
        assert_eq!(
            parse_command(r#"{"kind":"ToggleRegionSelect","enabled":true}"#).unwrap(),
            Command::ToggleRegionSelect(Some(true))
        );
        assert_eq!(
            parse_command(r#"{"kind":"CenterSubject"}"#).unwrap(),
            Command::CenterSubject
        );
        assert_eq!(
            parse_command(r#"{"kind":"FindSimilar"}"#).unwrap(),
            Command::FindSimilar
        );
        assert_eq!(
            parse_command(r#"{"kind":"ExtractEmbeddings"}"#).unwrap(),
            Command::ExtractEmbeddings
        );
        assert_eq!(
            parse_command(r#"{"kind":"ToggleSemanticBar","open":true}"#).unwrap(),
            Command::ToggleSemanticBar(Some(true))
        );
        assert_eq!(
            parse_command(r#"{"kind":"StartCopy"}"#).unwrap(),
            Command::StartCopy
        );
        assert_eq!(
            parse_command(r#"{"kind":"CancelCopy"}"#).unwrap(),
            Command::CancelCopy
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetSpeciesFilter","species":"丹顶鹤"}"#).unwrap(),
            Command::SetSpeciesFilter(Some("丹顶鹤".to_owned()))
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetLocationFilter","location":"黑龙江"}"#).unwrap(),
            Command::SetLocationFilter(Some("黑龙江".to_owned()))
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetClientTitleBar","enabled":true}"#).unwrap(),
            Command::SetClientTitleBar(true)
        );

        let mut state = state_with_items();
        state.items[0].taxon_name = Some("丹顶鹤".to_owned());
        state.items[0].gps_lat = Some(47.25);
        state.items[0].gps_lon = Some(124.22);
        state.lifer_paths.insert(state.items[0].primary_path.clone());
        state.items[1].taxon_name = Some("白鹭".to_owned());
        state.items[1].gps_lat = Some(47.251);
        state.items[1].gps_lon = Some(124.221);
        state
            .gps_place_cache
            .insert(
                photo_engine::geo::cache_key(47.25, 124.22),
                Some(photo_engine::geo::GeoPlace {
                    locality: Some("扎龙湿地".to_owned()),
                    display_name: "黑龙江省 齐齐哈尔市 扎龙湿地".to_owned(),
                    ..Default::default()
                }),
            );
        state.recompute_pipeline();

        let store = StateStore::new(state);
        store.apply_command(Command::ToggleSemanticBar(Some(true)));
        store.apply_command(Command::ToggleRegionSelect(Some(true)));
        store.apply_command(Command::SetClientTitleBar(true));
        store.apply_command(Command::SetSpeciesFilter(Some("丹顶鹤".to_owned())));
        store.apply_command(Command::SetLocationFilter(Some("扎龙".to_owned())));

        let shell = shell_json(&shell_of(&store));
        assert_eq!(shell["semanticBarOpen"].as_bool(), Some(true));
        assert_eq!(shell["regionSelectMode"].as_bool(), Some(true));
        assert_eq!(shell["clientTitleBar"].as_bool(), Some(true));
        assert_eq!(shell["activeSpeciesFilter"].as_str(), Some("丹顶鹤"));
        assert_eq!(shell["activeLocationFilter"].as_str(), Some("扎龙"));

        store.read(|s| {
            let sp = species_json(s);
            let rows = sp["species"].as_array().unwrap();
            assert_eq!(rows.len(), 2);
            let crane = rows.iter().find(|r| r["name"].as_str() == Some("丹顶鹤")).unwrap();
            assert_eq!(crane["latinName"].as_str(), Some("Grus japonensis"));
            assert_eq!(crane["family"].as_str(), Some("鹤科"));
            assert_eq!(crane["isLifer"].as_bool(), Some(true));
            assert_eq!(crane["protection"].as_str(), Some("一级"));

            let fp = footprint_json(s);
            let pts = fp["points"].as_array().unwrap();
            assert_eq!(pts.len(), 1);
            assert_eq!(pts[0]["locationName"].as_str(), Some("扎龙湿地"));
            let names: Vec<&str> = pts[0]["species"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(JsonValue::as_str)
                .collect();
            assert_eq!(names, vec!["丹顶鹤", "白鹭"]);
        });
    }

    #[test]
    fn test_items_json_respects_display_order_and_preserves_canonical_index() {
        let mut s = state_with_items();
        s.criteria.search_query = "b.jpg".to_owned();
        s.recompute_pipeline();
        let page = items_json(&s, 0, 10);
        assert_eq!(page["total"].as_u64(), Some(1));
        let arr = page["items"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["index"].as_u64(), Some(1));
        assert_eq!(arr[0]["name"].as_str(), Some("b.jpg"));
        assert!(page["stackGroupCount"].as_u64().is_some());
    }

    #[test]
    fn test_shell_json_exports_preview_pending_trash_filenames_and_last_dir() {
        let mut s = state_with_items();
        s.preview_zoom = 2.25;
        s.preview_pan = (10.0, -5.0);
        s.app_config.last_directory = Some("/photos/2026".to_owned());
        s.selected_indices = vec![0, 1];
        s.set_pending_plugin_trash(pitta_state::state::PendingPluginTrash {
            plugin_id: "com.pitta.ext.duplicates".to_owned(),
            plugin_name: "近重复照片检测".to_owned(),
            paths: vec![std::path::PathBuf::from("/photos/a.jpg")],
        });
        let store = StateStore::new(s);
        let shell = shell_json(&shell_of(&store));
        assert_eq!(shell["previewZoom"].as_f64(), Some(2.25));
        assert_eq!(shell["previewPan"][0].as_f64(), Some(10.0));
        assert_eq!(shell["previewPan"][1].as_f64(), Some(-5.0));
        assert_eq!(shell["settings"]["lastDirectory"].as_str(), Some("/photos/2026"));
        assert_eq!(shell["pendingPluginTrash"]["pluginId"].as_str(), Some("com.pitta.ext.duplicates"));
        assert_eq!(shell["selectedFilenames"].as_array().unwrap().len(), 2);

        let info = store.read(selection_info_json);
        assert_eq!(info["selectedFilenames"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn test_parse_new_wave2_commands() {
        assert_eq!(
            parse_command(r#"{"kind":"StepAdjustField","field":"exposure","delta":0.3}"#).unwrap(),
            Command::StepAdjustField {
                field: pitta_model::adjust::AdjustField::Exposure,
                delta: 0.3,
            }
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetPreviewView","zoom":1.8,"pan":[3,-4]}"#).unwrap(),
            Command::SetPreviewView {
                zoom: 1.8,
                pan: (3.0, -4.0),
            }
        );
        assert_eq!(
            parse_command(r#"{"kind":"AddKeyword","keyword":"飞版"}"#).unwrap(),
            Command::AddKeyword("飞版".to_owned())
        );
        assert_eq!(
            parse_command(r#"{"kind":"RemoveKeyword","keyword":"飞版"}"#).unwrap(),
            Command::RemoveKeyword("飞版".to_owned())
        );
        assert_eq!(
            parse_command(r#"{"kind":"ConfirmPluginTrash"}"#).unwrap(),
            Command::ConfirmPluginTrash
        );
        assert_eq!(
            parse_command(r#"{"kind":"CancelPluginTrash"}"#).unwrap(),
            Command::CancelPluginTrash
        );
    }

    #[test]
    fn test_ensure_absolute_path_strips_windows_verbatim_prefix() {
        let stripped = ensure_absolute_path(PathBuf::from(r"\\?\C:\Photos\白鹭.jpg"));
        if cfg!(windows) {
            assert_eq!(stripped, PathBuf::from(r"C:\Photos\白鹭.jpg"));
        }
        let existing = std::env::temp_dir();
        let abs = ensure_absolute_path(existing);
        assert!(abs.is_absolute());
        assert!(!abs.to_string_lossy().starts_with(r"\\?\"));
    }

    #[test]
    fn test_species_json_enriched_fields_and_samples() {
        let mut state = test_state();
        let make_item = |idx: usize,
                         name: &str,
                         taxon: &str,
                         date: Option<&str>,
                         conf: Option<f32>,
                         verified: bool,
                         pick: bool,
                         quality: Option<f32>,
                         gps: Option<(f64, f64)>| {
            let mut m = photo_domain::CaptureMeta::from_capture(
                &photo_domain::Capture {
                    base_name: name.to_owned(),
                    source_files: vec![photo_domain::SourceFile {
                        path: std::path::PathBuf::from(format!("/photos/{name}.jpg")),
                        format: photo_domain::ImageFormat::Jpeg,
                        file_size: Some(100),
                    }],
                    primary_index: 0,
                },
                idx,
            );
            m.taxon_name = Some(taxon.to_owned());
            m.date_taken = date.map(str::to_owned);
            m.quality_score = quality;
            m.flag = if pick { Some(photo_domain::Flag::Pick) } else { None };
            m.recognition_status = Some(if verified {
                photo_domain::RecognitionStatus::Confirmed
            } else {
                photo_domain::RecognitionStatus::NeedsReview
            });
            m.subjects = vec![photo_domain::SubjectSummary {
                index: 0,
                display_name: taxon.to_owned(),
                latin_name: "Ardea cinerea".to_owned(),
                confidence: conf,
                verified,
                ..photo_domain::SubjectSummary::default()
            }];
            if let Some((lat, lon)) = gps {
                m.gps_lat = Some(lat);
                m.gps_lon = Some(lon);
            }
            m
        };
        state.items = vec![
            make_item(0, "a0", "苍鹭", Some("2026:12:01 08:00:00"), Some(0.82), false, false, Some(60.0), Some((47.25, 124.22))),
            make_item(1, "a1", "苍鹭", Some("2026-12-03 09:00:00"), Some(0.95), true, false, Some(80.0), Some((47.25, 124.22))),
            make_item(2, "a2", "苍鹭", Some("2026-12-01 10:00:00"), Some(0.70), false, true, Some(50.0), None),
            make_item(3, "a3", "苍鹭", Some("2026-12-05 11:00:00"), Some(88.0), true, false, Some(90.0), None),
            make_item(4, "a4", "苍鹭", None, None, true, false, Some(40.0), None),
            make_item(5, "b0", "白鹭", Some("2026-12-02 07:00:00"), Some(0.99), true, true, Some(95.0), None),
        ];
        state.lifer_paths.insert(state.items[0].primary_path.clone());
        state.gps_place_cache.insert(
            photo_engine::geo::cache_key(47.25, 124.22),
            Some(photo_engine::geo::GeoPlace {
                locality: Some("扎龙湿地".to_owned()),
                display_name: "黑龙江省 扎龙湿地".to_owned(),
                ..Default::default()
            }),
        );
        let json = species_json(&state);
        assert_eq!(json["total"].as_u64(), Some(2));
        assert_eq!(json["photoCount"].as_u64(), Some(6));
        assert_eq!(json["liferSpeciesCount"].as_u64(), Some(1));
        assert_eq!(json["unverifiedSpeciesCount"].as_u64(), Some(1));

        let rows = json["species"].as_array().unwrap();
        let heron = &rows[0];
        assert_eq!(heron["name"].as_str(), Some("苍鹭"));
        assert_eq!(heron["count"].as_u64(), Some(5));
        assert_eq!(heron["days"].as_u64(), Some(3));
        assert_eq!(heron["firstDate"].as_str(), Some("2026-12-01"));
        assert_eq!(heron["lastDate"].as_str(), Some("2026-12-05"));
        assert_eq!(heron["confidence"].as_u64(), Some(95));
        assert_eq!(heron["verified"].as_bool(), Some(false));
        assert_eq!(heron["verifiedCount"].as_u64(), Some(3));
        assert_eq!(heron["needsReviewCount"].as_u64(), Some(2));
        assert_eq!(heron["locations"].as_array().unwrap()[0].as_str(), Some("扎龙湿地"));
        let samples = heron["samples"].as_array().unwrap();
        assert_eq!(samples.len(), 4);
        // Picked item (index 2) ranks first, then quality 90 (index 3), 80 (index 1), 60 (index 0)
        assert_eq!(samples[0]["index"].as_u64(), Some(2));
        assert_eq!(samples[1]["index"].as_u64(), Some(3));
        assert_eq!(samples[2]["index"].as_u64(), Some(1));
        assert_eq!(samples[3]["index"].as_u64(), Some(0));

        let egret = &rows[1];
        assert_eq!(egret["name"].as_str(), Some("白鹭"));
        assert_eq!(egret["verified"].as_bool(), Some(true));
        assert_eq!(egret["confidence"].as_u64(), Some(99));
    }

    #[test]
    fn test_species_mutations_confirm_rename_exclude() {
        let mut state = state_with_items();
        state.items[0].taxon_name = Some("白鹭".to_owned());
        state.items[0].recognition_status = Some(photo_domain::RecognitionStatus::NeedsReview);
        state.items[0].subjects = vec![photo_domain::SubjectSummary {
            index: 0,
            display_name: "白鹭".to_owned(),
            latin_name: "Egretta garzetta".to_owned(),
            confidence: Some(0.85),
            verified: false,
            ..photo_domain::SubjectSummary::default()
        }];
        state.items[1].taxon_name = Some("苍鹭".to_owned());
        state.items[1].recognition_status = Some(photo_domain::RecognitionStatus::Confirmed);
        state.items[1].subjects = vec![photo_domain::SubjectSummary {
            index: 0,
            display_name: "苍鹭".to_owned(),
            latin_name: "Ardea cinerea".to_owned(),
            confidence: Some(0.92),
            verified: true,
            ..photo_domain::SubjectSummary::default()
        }];
        state.lifer_paths.insert(state.items[0].primary_path.clone());
        state.set_species_filter(Some("白鹭".to_owned()));
        let store = StateStore::new(state);

        // Missing field returns ok: false
        let bad = mutate_species_on(&store, r#"{"kind":"RenameSpecies","species":"白鹭"}"#).unwrap();
        assert_eq!(bad["ok"].as_bool(), Some(false));

        // ConfirmSpecies
        let confirm = mutate_species_on(&store, r#"{"kind":"ConfirmSpecies","species":"白鹭"}"#).unwrap();
        assert_eq!(confirm["ok"].as_bool(), Some(true));
        assert_eq!(confirm["affected"].as_u64(), Some(1));
        store.read(|s| {
            assert_eq!(s.items[0].recognition_status, Some(photo_domain::RecognitionStatus::Confirmed));
            assert!(s.items[0].subjects[0].verified);
        });

        // RenameSpecies updates taxon, subject, and activeSpeciesFilter
        let rename = mutate_species_on(
            &store,
            r#"{"kind":"RenameSpecies","species":"白鹭","targetSpecies":"大白鹭","targetLatin":"Ardea alba"}"#,
        )
        .unwrap();
        assert_eq!(rename["ok"].as_bool(), Some(true));
        assert_eq!(rename["affected"].as_u64(), Some(1));
        store.read(|s| {
            assert_eq!(s.items[0].taxon_name.as_deref(), Some("大白鹭"));
            assert_eq!(s.items[0].subjects[0].display_name, "大白鹭");
            assert_eq!(s.items[0].subjects[0].latin_name, "Ardea alba");
            assert_eq!(s.active_species_filter(), Some("大白鹭"));
        });

        // ExcludeSpecies clears taxon, sets Unrecognized, removes lifer path, clears matching filter
        let exclude = mutate_species_on(&store, r#"{"kind":"ExcludeSpecies","species":"大白鹭"}"#).unwrap();
        assert_eq!(exclude["ok"].as_bool(), Some(true));
        assert_eq!(exclude["affected"].as_u64(), Some(1));
        store.read(|s| {
            assert_eq!(s.items[0].taxon_name, None);
            assert_eq!(s.items[0].recognition_status, Some(photo_domain::RecognitionStatus::Unrecognized));
            assert!(!s.lifer_paths.contains(&s.items[0].primary_path));
            assert_eq!(s.active_species_filter(), None);
        });
    }

    #[test]
    fn test_shell_exposes_region_and_subject_and_plugin_overlays() {
        let mut state = state_with_items();
        state.region_recognizing = true;
        state.selected_subject_index = Some(2);
        state.plugin_preview_overlay_source =
            Some(("pitta.bundled.bird-pose-tagger".to_owned(), "pose_overlay".to_owned()));
        state.plugin_preview_overlays = vec![
            photo_plugin::PreviewOverlayItem {
                id: Some("ov-1".to_owned()),
                bbox: photo_domain::BBox::new(0.1, 0.2, 0.6, 0.8),
                label: "飞版".to_owned(),
                confidence: Some(0.91),
                clickable_action: Some("inspect_pose".to_owned()),
                context_actions: vec![photo_plugin::OverlayContextAction {
                    id: "mark_bif".to_owned(),
                    label: "标为飞版".to_owned(),
                }],
            },
            // Invalid zero-area overlay should be filtered out
            photo_plugin::PreviewOverlayItem {
                id: None,
                bbox: photo_domain::BBox::new(0.5, 0.5, 0.5, 0.5),
                label: "invalid".to_owned(),
                confidence: None,
                clickable_action: None,
                context_actions: Vec::new(),
            },
        ];
        let store = StateStore::new(state);
        let shell = shell_json(&shell_of(&store));
        assert_eq!(shell["regionRecognizing"].as_bool(), Some(true));
        assert_eq!(shell["selectedSubjectIndex"].as_u64(), Some(2));
        let overlays = shell["pluginPreviewOverlays"].as_array().unwrap();
        assert_eq!(overlays.len(), 1);
        let ov = &overlays[0];
        assert_eq!(ov["id"].as_str(), Some("ov-1"));
        assert!((ov["bbox"]["x1"].as_f64().unwrap() - 0.1).abs() < 1e-5);
        assert!((ov["bbox"]["y2"].as_f64().unwrap() - 0.8).abs() < 1e-5);
        assert_eq!(ov["label"].as_str(), Some("飞版"));
        assert!((ov["confidence"].as_f64().unwrap() - 0.91).abs() < 1e-4);
        assert_eq!(ov["clickableAction"].as_str(), Some("inspect_pose"));
        assert_eq!(
            ov["contextActions"].as_array().unwrap()[0]["id"].as_str(),
            Some("mark_bif")
        );
        assert_eq!(
            ov["pluginId"].as_str(),
            Some("pitta.bundled.bird-pose-tagger")
        );
        assert_eq!(ov["slotId"].as_str(), Some("pose_overlay"));
    }

    #[test]
    fn test_selection_info_enhanced_subjects_and_preview_metadata() {
        let mut state = state_with_items();
        state.app_config.recognition_review_threshold = 60.0;
        state.app_config.recognition_review_gap_threshold = 5.0;

        let item = &mut state.items[0];
        item.taxon_name = Some("丹顶鹤".to_owned());
        item.taxon_bbox = Some(photo_domain::BBox::new(0.15, 0.2, 0.75, 0.85));
        item.recognition_status = Some(photo_domain::RecognitionStatus::Confirmed);
        item.focus_point = Some(photo_domain::FocusPoint {
            x: 0.42,
            y: 0.36,
            width: 0.08,
            height: 0.08,
            shape: photo_domain::FocusShape::Rectangle,
        });
        item.focal_length = Some("600mm".to_owned());
        item.exposure_time = Some("1/2000s".to_owned());
        item.f_number = Some("4".to_owned());
        item.iso = Some(800);
        item.file_size = Some(12 * 1_048_576);
        item.subjects = vec![
            // Subject 0: verified high-confidence -> needsReview=false, unrecognized=false
            photo_domain::SubjectSummary {
                index: 0,
                display_name: "丹顶鹤".to_owned(),
                latin_name: "Grus japonensis".to_owned(),
                confidence: Some(92.0),
                bbox: photo_domain::BBox::new(0.15, 0.2, 0.5, 0.8),
                verified: true,
                failure: photo_domain::RecognitionFailureStage::None,
                ..photo_domain::SubjectSummary::default()
            },
            // Subject 1: low-confidence unverified -> needsReview=true, unrecognized=false
            photo_domain::SubjectSummary {
                index: 1,
                display_name: "苍鹭".to_owned(),
                latin_name: "Ardea cinerea".to_owned(),
                confidence: Some(42.0),
                bbox: photo_domain::BBox::new(0.55, 0.25, 0.85, 0.7),
                verified: false,
                failure: photo_domain::RecognitionFailureStage::None,
                ..photo_domain::SubjectSummary::default()
            },
            // Subject 2: unrecognized placeholder -> unrecognized=true
            photo_domain::SubjectSummary {
                index: 2,
                display_name: "<未识别>".to_owned(),
                latin_name: String::new(),
                confidence: None,
                bbox: photo_domain::BBox::new(0.8, 0.7, 0.95, 0.95),
                verified: false,
                failure: photo_domain::RecognitionFailureStage::Classification,
                ..photo_domain::SubjectSummary::default()
            },
        ];
        let p0_path = item.primary_path.clone();

        state.capture_highlights.insert(
            p0_path,
            photo_engine::lifer::CaptureHighlight {
                protection: Some(photo_engine::protection::CaptureProtectionInfo {
                    cn_level: Some(photo_engine::protection::ProtectionLevel::Class1),
                    iucn: None,
                    species_name: "丹顶鹤".to_owned(),
                    latin_name: Some("Grus japonensis".to_owned()),
                }),
                is_lifer: true,
                lifer_species: vec!["丹顶鹤".to_owned()],
                first_seen_date: Some("2026-12-24".to_owned()),
                first_seen_source: photo_engine::lifer::FirstSeenSource::CurrentCapture,
            },
        );
        state.stack_groups = vec![pitta_model::stacks::StackGroup {
            key: "burst-1".to_owned(),
            members: vec![1, 0, 2],
            active: 1,
        }];
        state.select_single(0);

        let info = selection_info_json(&state);
        assert_eq!(info["recognitionStatus"].as_str(), Some("confirmed"));
        assert!((info["taxonBbox"]["x1"].as_f64().unwrap() - 0.15).abs() < 1e-5);
        assert!((info["taxonBbox"]["y2"].as_f64().unwrap() - 0.85).abs() < 1e-5);
        assert_eq!(info["focusPoint"]["shape"].as_str(), Some("rectangle"));
        assert_eq!(
            info["exifTelemetry"].as_str(),
            Some("600mm  1/2000s  f/4  ISO 800  12.0 MB")
        );

        let subjects = info["subjects"].as_array().unwrap();
        assert_eq!(subjects.len(), 3);
        assert_eq!(subjects[0]["needsReview"].as_bool(), Some(false));
        assert_eq!(subjects[0]["unrecognized"].as_bool(), Some(false));
        assert_eq!(subjects[1]["needsReview"].as_bool(), Some(true));
        assert_eq!(subjects[1]["unrecognized"].as_bool(), Some(false));
        assert_eq!(subjects[2]["unrecognized"].as_bool(), Some(true));

        let hl = &info["speciesHighlight"];
        assert_eq!(hl["isLifer"].as_bool(), Some(true));
        assert_eq!(hl["protectionLevel"].as_str(), Some("class1"));
        assert_eq!(hl["protectionLabel"].as_str(), Some("国家一级重点保护"));
        assert_eq!(hl["firstSeen"].as_str(), Some("2026-12-24（本次新种）"));

        let stack = &info["stackInfo"];
        assert_eq!(stack["groupKey"].as_str(), Some("burst-1"));
        assert_eq!(stack["memberIndex"].as_u64(), Some(1));
        assert_eq!(stack["memberCount"].as_u64(), Some(3));
        assert_eq!(stack["isLeader"].as_bool(), Some(false));

        // Fallback highlight via ProtectionIndex when capture_highlights is empty
        state.capture_highlights.clear();
        let fallback_info = selection_info_json(&state);
        assert_eq!(
            fallback_info["speciesHighlight"]["protectionLevel"].as_str(),
            Some("class1")
        );
        assert_eq!(
            fallback_info["speciesHighlight"]["isLifer"].as_bool(),
            Some(false)
        );
    }

    #[test]
    fn test_dispatch_select_delete_subject_cancel_region_and_plugin_overlay_action() {
        // Parse command contracts
        assert_eq!(
            parse_command(r#"{"kind":"SelectSubject","index":2}"#).unwrap(),
            Command::SelectSubject(Some(2))
        );
        assert_eq!(
            parse_command(r#"{"kind":"SelectSubject","index":null}"#).unwrap(),
            Command::SelectSubject(None)
        );
        assert!(parse_command(r#"{"kind":"SelectSubject"}"#).is_err());
        assert_eq!(
            parse_command(r#"{"kind":"DeleteSubject","index":1}"#).unwrap(),
            Command::DeleteSubject(1)
        );
        assert!(parse_command(r#"{"kind":"DeleteSubject"}"#).is_err());

        // End-to-end dispatch on thread-local store
        with_store(|store| {
            store.apply(|s| {
                let mut m = photo_domain::CaptureMeta::from_capture(
                    &photo_domain::Capture {
                        base_name: "bird".to_owned(),
                        source_files: vec![photo_domain::SourceFile {
                            path: std::path::PathBuf::from("/tmp/bird.jpg"),
                            format: photo_domain::ImageFormat::Jpeg,
                            file_size: Some(100),
                        }],
                        primary_index: 0,
                    },
                    0,
                );
                m.taxon_name = Some("白鹭".to_owned());
                m.subjects = vec![
                    photo_domain::SubjectSummary {
                        index: 0,
                        display_name: "白鹭".to_owned(),
                        ..photo_domain::SubjectSummary::default()
                    },
                    photo_domain::SubjectSummary {
                        index: 1,
                        display_name: "普通翠鸟".to_owned(),
                        ..photo_domain::SubjectSummary::default()
                    },
                ];
                s.items = vec![m];
                s.recompute_pipeline();
                s.select_single(0);
                s.region_recognizing = true;
                ((), Applied::domain(RevisionDomain::Library))
            });
        });

        let sel = StateApi::dispatch(r#"{"kind":"SelectSubject","index":1}"#.to_owned());
        assert_eq!(sel["ok"].as_bool(), Some(true));
        assert_eq!(StateApi::shell()["selectedSubjectIndex"].as_u64(), Some(1));

        let del = StateApi::dispatch(r#"{"kind":"DeleteSubject","index":1}"#.to_owned());
        assert_eq!(del["ok"].as_bool(), Some(true));
        let info = StateApi::selection_info();
        assert_eq!(info["subjects"].as_array().unwrap().len(), 1);
        assert_eq!(StateApi::shell()["selectedSubjectIndex"].as_u64(), Some(0));

        // CancelRegionRecognize resets regionRecognizing
        let cancel = StateApi::dispatch(r#"{"kind":"CancelRegionRecognize"}"#.to_owned());
        assert_eq!(cancel["ok"].as_bool(), Some(true));
        assert_eq!(cancel["cancelled"].as_bool(), Some(true));
        assert_eq!(StateApi::shell()["regionRecognizing"].as_bool(), Some(false));

        // RecognizeRegion rejects missing/invalid bbox
        let bad_region = StateApi::dispatch(r#"{"kind":"RecognizeRegion"}"#.to_owned());
        assert_eq!(bad_region["ok"].as_bool(), Some(false));

        // PluginOverlayAction validates required fields and dispatches click event
        let bad_ov = StateApi::dispatch(r#"{"kind":"PluginOverlayAction"}"#.to_owned());
        assert_eq!(bad_ov["ok"].as_bool(), Some(false));
        let ok_ov = StateApi::dispatch(
            r#"{"kind":"PluginOverlayAction","pluginId":"com.pitta.ext.recognition-workbench","slotId":"subject_review","actionId":"confirm_subject"}"#
                .to_owned(),
        );
        assert_eq!(ok_ov["ok"].as_bool(), Some(true), "unexpected response: {ok_ov}");
    }

    #[test]
    fn test_confirm_subject_context_menu_flow() {
        let mut target_path = String::new();
        with_store(|store| {
            store.apply(|state| {
                let mut s = state_with_items();
                target_path = s.items[0].primary_path.clone();
                s.items[0].subjects = vec![photo_domain::SubjectSummary {
                    index: 2,
                    display_name: "普通翠鸟".to_owned(),
                    latin_name: "Alcedo atthis".to_owned(),
                    confidence: Some(88.0),
                    bbox: photo_domain::BBox::full(),
                    source: photo_domain::SubjectSource::Auto,
                    verified: false,
                    failure: photo_domain::RecognitionFailureStage::None,
                    gap_to_runner_up: None,
                    candidates: Vec::new(),
                }];
                s.focus_selection_on(0);
                *state = s;
                ((), Applied::domain(RevisionDomain::Library))
            });
        });

        let open_res = StateApi::dispatch(
            serde_json::json!({
                "kind": "OpenPhotoContextMenu",
                "x": 100,
                "y": 120,
                "target": target_path,
                "hitSubjectIndex": 2
            })
            .to_string(),
        );
        assert_eq!(open_res["ok"].as_bool(), Some(true));
        let shell = StateApi::shell();
        let items = shell["contextMenu"]["items"].as_array().unwrap();
        assert_eq!(items[0]["id"].as_str(), Some("confirm_subject:2"));
        assert_eq!(items[0]["disabled"].as_bool(), Some(false));
        assert_eq!(items[0]["icon"].as_str(), Some("check"));
        assert_eq!(items[1]["id"].as_str(), Some("correct_subject:2"));
        assert_eq!(items[2]["id"].as_str(), Some("delete_subject:2"));

        let run_res = StateApi::dispatch(
            r#"{"kind":"RunContextMenuItem","id":"confirm_subject:2"}"#.to_owned(),
        );
        assert_eq!(run_res["ok"].as_bool(), Some(true));
        with_store(|store| {
            store.read(|state| {
                assert!(state.items[0].subjects[0].verified);
            });
        });

        let reopen = StateApi::dispatch(
            serde_json::json!({
                "kind": "OpenPhotoContextMenu",
                "x": 100,
                "y": 120,
                "target": target_path,
                "hitSubjectIndex": 2
            })
            .to_string(),
        );
        assert_eq!(reopen["ok"].as_bool(), Some(true));
        let shell2 = StateApi::shell();
        let items2 = shell2["contextMenu"]["items"].as_array().unwrap();
        assert_eq!(items2[0]["id"].as_str(), Some("confirm_subject:2"));
        assert_eq!(items2[0]["disabled"].as_bool(), Some(true));
        assert!(items2[0]["label"].as_str().unwrap_or("").starts_with("已确认主体"));
    }

    #[test]
    fn test_focus_peaking_and_clipping_and_focus_dispatch_and_shell() {
        assert_eq!(
            parse_command(r#"{"kind":"SetFocusPeakingMode","mode":"details"}"#).unwrap(),
            Command::SetFocusPeakingMode(photo_engine::peaking::FocusPeakingMode::Details)
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetFocusPeakingMode","mode":"edge"}"#).unwrap(),
            Command::SetFocusPeakingMode(photo_engine::peaking::FocusPeakingMode::Edge)
        );
        assert_eq!(
            parse_command(r#"{"kind":"SetFocusPeakingMode","mode":"off"}"#).unwrap(),
            Command::SetFocusPeakingMode(photo_engine::peaking::FocusPeakingMode::Off)
        );
        assert!(parse_command(r#"{"kind":"SetFocusPeakingMode","mode":"bogus"}"#).is_err());
        assert_eq!(
            parse_command(r#"{"kind":"CycleFocusPeakingColor"}"#).unwrap(),
            Command::CycleFocusPeakingColor
        );
        assert_eq!(
            parse_command(r#"{"kind":"CycleFocusPeakingSensitivity"}"#).unwrap(),
            Command::CycleFocusPeakingSensitivity
        );

        let initial = StateApi::shell();
        assert_eq!(initial["focusPeaking"]["mode"].as_str(), Some("off"));
        assert_eq!(initial["focusPeaking"]["color"].as_str(), Some("green"));
        assert_eq!(
            initial["focusPeaking"]["sensitivity"].as_str(),
            Some("medium")
        );

        // ToggleClipping & ToggleFocus
        let prev_clip = initial["showClipping"].as_bool().unwrap();
        let clip_res = StateApi::dispatch(r#"{"kind":"ToggleClipping"}"#.to_owned());
        assert_eq!(clip_res["ok"].as_bool(), Some(true));
        let clip_domains = clip_res["domains"].as_array().unwrap();
        assert!(clip_domains.iter().any(|d| d.as_str() == Some("preview")));
        assert!(clip_domains.iter().any(|d| d.as_str() == Some("view")));
        assert_eq!(StateApi::shell()["showClipping"].as_bool(), Some(!prev_clip));

        let prev_focus = initial["showFocus"].as_bool().unwrap();
        let focus_res = StateApi::dispatch(r#"{"kind":"ToggleFocus"}"#.to_owned());
        assert_eq!(focus_res["ok"].as_bool(), Some(true));
        let focus_domains = focus_res["domains"].as_array().unwrap();
        assert!(focus_domains.iter().any(|d| d.as_str() == Some("preview")));
        assert!(focus_domains.iter().any(|d| d.as_str() == Some("view")));
        assert_eq!(StateApi::shell()["showFocus"].as_bool(), Some(!prev_focus));

        // CycleFocusPeaking / SetFocusPeakingMode / Color / Sensitivity
        let cyc = StateApi::dispatch(r#"{"kind":"CycleFocusPeaking"}"#.to_owned());
        assert_eq!(cyc["ok"].as_bool(), Some(true));
        assert_eq!(
            StateApi::shell()["focusPeaking"]["mode"].as_str(),
            Some("details")
        );

        let set_edge =
            StateApi::dispatch(r#"{"kind":"SetFocusPeakingMode","mode":"edge"}"#.to_owned());
        assert_eq!(set_edge["ok"].as_bool(), Some(true));
        assert_eq!(
            StateApi::shell()["focusPeaking"]["mode"].as_str(),
            Some("edge")
        );

        let col = StateApi::dispatch(r#"{"kind":"CycleFocusPeakingColor"}"#.to_owned());
        assert_eq!(col["ok"].as_bool(), Some(true));
        assert_eq!(
            StateApi::shell()["focusPeaking"]["color"].as_str(),
            Some("red")
        );

        let sens = StateApi::dispatch(r#"{"kind":"CycleFocusPeakingSensitivity"}"#.to_owned());
        assert_eq!(sens["ok"].as_bool(), Some(true));
        assert_eq!(
            StateApi::shell()["focusPeaking"]["sensitivity"].as_str(),
            Some("high")
        );

        let set_off =
            StateApi::dispatch(r#"{"kind":"SetFocusPeakingMode","mode":"off"}"#.to_owned());
        assert_eq!(set_off["ok"].as_bool(), Some(true));
        assert_eq!(
            StateApi::shell()["focusPeaking"]["mode"].as_str(),
            Some("off")
        );
    }

    #[test]
    fn test_batch3_item_adjust_exif_telemetry_stack_commands_and_media_selection_info() {
        let tmp = std::env::temp_dir().join(format!(
            "pitta-native-batch3-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let p0 = tmp.join("bird.jpg");
        let p1 = tmp.join("bird.ARW");
        let p2 = tmp.join("song.wav");
        std::fs::write(&p0, b"jpg").unwrap();
        std::fs::write(&p1, b"raw").unwrap();
        std::fs::write(&p2, b"wav").unwrap();
        let db = photo_engine::folder_db::FolderDb::open_in_dir(&tmp).unwrap();

        let mut adj1 = photo_domain::AdjustParams::default();
        adj1.exposure = 1.5;
        adj1.contrast = 20;
        adj1.crop.left = 0.1;
        adj1.crop.right = 0.9;
        db.put_adjustments(&p1.to_string_lossy(), &adj1).unwrap();

        let mut m0 = photo_domain::CaptureMeta::from_capture(
            &photo_domain::Capture {
                base_name: "bird".to_owned(),
                source_files: vec![photo_domain::SourceFile {
                    path: p0.clone(),
                    format: photo_domain::ImageFormat::Jpeg,
                    file_size: Some(2 * 1_048_576),
                }],
                primary_index: 0,
            },
            0,
        );
        m0.focal_length = Some("400mm".to_owned());
        m0.exposure_time = Some("1/1000s".to_owned());
        m0.f_number = Some("5.6".to_owned());
        m0.iso = Some(400);

        let mut m1 = photo_domain::CaptureMeta::from_capture(
            &photo_domain::Capture {
                base_name: "bird".to_owned(),
                source_files: vec![photo_domain::SourceFile {
                    path: p1.clone(),
                    format: photo_domain::ImageFormat::Raw("ARW".to_owned()),
                    file_size: Some(30 * 1_048_576),
                }],
                primary_index: 0,
            },
            1,
        );
        m1.focal_length = Some("400mm".to_owned());

        let mut m2 = photo_domain::CaptureMeta::from_capture(
            &photo_domain::Capture {
                base_name: "song".to_owned(),
                source_files: vec![photo_domain::SourceFile {
                    path: p2.clone(),
                    format: photo_domain::ImageFormat::Other,
                    file_size: Some(512 * 1024),
                }],
                primary_index: 0,
            },
            2,
        );
        m2.media_kind = photo_domain::MediaKind::Audio;
        m2.primary_format = "WAV".to_owned();
        m2.taxon_name = Some("红胁蓝尾鸲".to_owned());
        m2.media_info = Some(photo_domain::MediaInfo {
            duration_ms: Some(12_500),
            sample_rate: Some(48_000),
            channels: Some(1),
            ..Default::default()
        });

        let mut state = test_state();
        state.current_dir = Some(tmp.clone());
        state.folder_db = Some(db);
        state.items = vec![m0, m1, m2];
        state.recompute_pipeline();
        state.stack_groups = vec![pitta_model::stacks::StackGroup {
            key: "bird-pair".to_owned(),
            members: vec![0, 1],
            active: 0,
        }];
        state.select_single(0);
        state.adjust.exposure = -0.5;
        state.adjust_path = Some(p0.to_string_lossy().to_string());

        // 1. items_json exposes exifTelemetry without middle dot
        let page = items_json(&state, 0, 10);
        let arr = page["items"].as_array().unwrap();
        assert_eq!(
            arr[0]["exifTelemetry"].as_str(),
            Some("400mm  1/1000s  f/5.6  ISO 400  2.0 MB")
        );
        assert!(arr[0]["exifTelemetry"].as_str().unwrap().find('·').is_none());

        // 2. item_adjust_json reads each photo's independent adjust & crop without mutating selection
        let a0 = item_adjust_json(&state, 0);
        let a1 = item_adjust_json(&state, 1);
        assert!((a0["exposure"].as_f64().unwrap() - (-0.5)).abs() < 1e-4);
        assert!((a1["exposure"].as_f64().unwrap() - 1.5).abs() < 1e-4);
        assert_eq!(a1["contrast"].as_i64(), Some(20));
        assert!((a1["crop"]["x"].as_f64().unwrap() - 0.1).abs() < 1e-4);
        assert!((a1["crop"]["w"].as_f64().unwrap() - 0.8).abs() < 1e-4);
        assert!(item_adjust_json(&state, 99).is_null());
        assert_eq!(state.primary_selected_index(), Some(0));

        // 3. stackInfo exposes distinct extension labels (JPG / ARW)
        let sel0 = selection_info_json(&state);
        let members = sel0["stackInfo"]["members"].as_array().unwrap();
        assert_eq!(members.len(), 2);
        assert_eq!(members[0]["label"].as_str(), Some("JPG"));
        assert_eq!(members[1]["label"].as_str(), Some("ARW"));

        // 4. Audio media selection info exposes mediaSummary, mediaKind, taxonName, loading/failed flags
        state.select_single(2);
        state.media_preview_request = Some(p2.to_string_lossy().to_string());
        let sel2 = selection_info_json(&state);
        assert_eq!(sel2["mediaKind"].as_str(), Some("audio"));
        assert_eq!(sel2["taxonName"].as_str(), Some("红胁蓝尾鸲"));
        assert_eq!(sel2["mediaPreviewLoading"].as_bool(), Some(true));
        assert_eq!(sel2["mediaPreviewFailed"].as_bool(), Some(false));
        let summary = sel2["mediaSummary"].as_str().unwrap();
        assert!(summary.contains("WAV") && summary.contains("512 KB") && !summary.contains('·'), "{summary}");

        // 5. Parse new stack & species modal commands
        assert_eq!(
            parse_command(r#"{"kind":"SelectStackMember","memberIndex":1}"#).unwrap(),
            Command::SelectStackMember(1)
        );
        assert_eq!(
            parse_command(r#"{"kind":"NavigateStackMember","delta":-1}"#).unwrap(),
            Command::NavigateIntraStack(-1)
        );
        assert_eq!(
            parse_command(r#"{"kind":"PromoteStackLeader"}"#).unwrap(),
            Command::PromoteStackLeader
        );
        assert!(matches!(
            parse_command(r#"{"kind":"OpenSpeciesCorrect"}"#).unwrap(),
            Command::OpenDialog(ActiveDialog::PluginModal { .. })
        ));

        // 6. OpenMediaExternal on missing file returns ok: false without launching external app
        let bad_ext = StateApi::dispatch(
            r#"{"kind":"OpenMediaExternal","path":"/nonexistent/pitta-no-such-file.mp4"}"#
                .to_owned(),
        );
        assert_eq!(bad_ext["ok"].as_bool(), Some(false));

        drop(state);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_directories_removable_drives_expose_dcim_path_and_volume_id() {
        let mut state = test_state();
        state.removable_drives = vec![
            photo_engine::removable::DriveInfo {
                path: "E:\\".to_owned(),
                label: Some("EOS_DIGITAL".to_owned()),
                dcim_path: Some(PathBuf::from("E:\\DCIM")),
                volume_id: Some("VOL-9A8B".to_owned()),
                is_read_only: true,
                total_bytes: Some(64_000_000_000),
                available_bytes: Some(32_000_000_000),
            },
            photo_engine::removable::DriveInfo {
                path: "/media/user/BACKUP".to_owned(),
                label: None,
                dcim_path: None,
                volume_id: None,
                is_read_only: false,
                total_bytes: None,
                available_bytes: None,
            },
        ];
        let json = directories_json(&state);
        let drives = json["removableDrives"].as_array().unwrap();
        assert_eq!(drives.len(), 2);
        assert_eq!(drives[0]["path"].as_str(), Some("E:\\"));
        assert_eq!(drives[0]["label"].as_str(), Some("EOS_DIGITAL"));
        assert_eq!(drives[0]["isReadOnly"].as_bool(), Some(true));
        assert_eq!(drives[0]["dcimPath"].as_str(), Some("E:\\DCIM"));
        assert_eq!(drives[0]["volumeId"].as_str(), Some("VOL-9A8B"));
        assert_eq!(drives[0]["availableBytes"].as_u64(), Some(32_000_000_000));
        assert_eq!(drives[0]["totalBytes"].as_u64(), Some(64_000_000_000));

        assert_eq!(drives[1]["dcimPath"], JsonValue::Null);
        assert_eq!(drives[1]["volumeId"].as_str(), Some("/media/user/BACKUP"));
    }

    #[test]
    fn test_import_config_save_persist_and_command_probes() {
        let tmp = std::env::temp_dir().join(format!(
            "pitta-state-import-cfg-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg_file = tmp.join("config.toml");

        let mut state = test_state();
        state.set_config_path_override(Some(cfg_file.clone()));
        let store = StateStore::new(state);

        // 1. Default importConfig shape
        let def = store.read(|s| import_config_json(s.config()));
        assert_eq!(def["lastDestination"], JsonValue::Null);
        assert_eq!(def["recentDestinations"].as_array().unwrap().len(), 0);
        assert_eq!(def["mode"].as_str(), Some("copy"));
        assert_eq!(def["subdirRule"].as_str(), Some("preserve_source"));
        assert_eq!(def["nameTemplate"].as_str(), Some("{name}"));
        assert_eq!(def["skipDuplicates"].as_bool(), Some(true));
        assert_eq!(def["pairRawAndXmp"].as_bool(), Some(true));
        assert_eq!(def["recursive"].as_bool(), Some(true));
        assert_eq!(def["autoOpenDestination"].as_bool(), Some(true));
        assert_eq!(def["autoRecognize"].as_bool(), Some(false));

        // 2. Patch via SaveImportConfig (including UI alias "date" -> "by_date_flat") and persist to disk
        let patch = serde_json::json!({
            "kind": "SaveImportConfig",
            "lastDestination": "/photos/2026-birds",
            "mode": "move",
            "subdirRule": "date",
            "nameTemplate": "{date}_{name}_{seq:3}",
            "skipDuplicates": false,
            "pairRawAndXmp": false,
            "recursive": false,
            "autoOpenDestination": false,
            "autoRecognize": true
        });
        let res = save_import_config_on(&store, &patch.to_string()).unwrap();
        assert_eq!(res["ok"].as_bool(), Some(true), "{res}");
        let snap = &res["importConfig"];
        assert_eq!(snap["lastDestination"].as_str(), Some("/photos/2026-birds"));
        assert_eq!(
            snap["recentDestinations"].as_array().unwrap(),
            &[JsonValue::from("/photos/2026-birds")]
        );
        assert_eq!(snap["mode"].as_str(), Some("move"));
        assert_eq!(snap["subdirRule"].as_str(), Some("by_date_flat"));
        assert_eq!(snap["nameTemplate"].as_str(), Some("{date}_{name}_{seq:3}"));
        assert_eq!(snap["skipDuplicates"].as_bool(), Some(false));
        assert_eq!(snap["pairRawAndXmp"].as_bool(), Some(false));
        assert_eq!(snap["recursive"].as_bool(), Some(false));
        assert_eq!(snap["autoOpenDestination"].as_bool(), Some(false));
        assert_eq!(snap["autoRecognize"].as_bool(), Some(true));

        // Verify persisted TOML on disk
        let loaded = photo_config::load_config(&cfg_file).unwrap();
        assert_eq!(
            loaded.import.last_destination.as_deref(),
            Some("/photos/2026-birds")
        );
        assert_eq!(loaded.import.mode, photo_config::ImportModeConfig::Move);
        assert_eq!(
            loaded.import.subdir_rule,
            photo_config::ImportSubdirRule::ByDateFlat
        );
        assert!(loaded.import.auto_recognize);
        assert!(!loaded.import.auto_open_destination);

        // 3. Recent destinations capped at 8 & MRU deduplicated
        for idx in 1..=10 {
            let p = serde_json::json!({
                "kind": "SaveImportConfig",
                "lastDestination": format!("/photos/dest-{idx}")
            });
            let r = save_import_config_on(&store, &p.to_string()).unwrap();
            assert_eq!(r["ok"].as_bool(), Some(true));
        }
        let after_cap = store.read(|s| import_config_json(s.config()));
        let recents = after_cap["recentDestinations"].as_array().unwrap();
        assert_eq!(recents.len(), 8);
        assert_eq!(recents[0].as_str(), Some("/photos/dest-10"));
        assert_eq!(recents[7].as_str(), Some("/photos/dest-3"));

        // 4. Invalid mode / subdirRule rejected cleanly
        let bad_mode = save_import_config_on(
            &store,
            r#"{"kind":"SaveImportConfig","mode":"bogus_mode"}"#,
        )
        .unwrap();
        assert_eq!(bad_mode["ok"].as_bool(), Some(false));
        let bad_rule = save_import_config_on(
            &store,
            r#"{"kind":"SaveImportConfig","subdirRule":"bogus_rule"}"#,
        )
        .unwrap();
        assert_eq!(bad_rule["ok"].as_bool(), Some(false));

        // 5. Command probes for SaveImportConfig & IngestInPlace
        assert!(StateApi::has_command("SaveImportConfig".to_owned()));
        assert!(StateApi::has_command("IngestInPlace".to_owned()));
        assert!(parse_command(r#"{"kind":"SaveImportConfig","mode":"copy"}"#).is_ok());
        assert!(parse_command(r#"{"kind":"SaveImportConfig","mode":"bogus"}"#).is_err());

        let ingest_probe = StateApi::dispatch(r#"{"kind":"IngestInPlace"}"#.to_owned());
        assert_eq!(ingest_probe["ok"].as_bool(), Some(false));
        assert!(
            !ingest_probe["error"]
                .as_str()
                .unwrap_or("")
                .starts_with("未支持的命令")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_list_subdirs_and_dir_has_visible_subdirs() {
        let base = std::env::temp_dir().join(format!(
            "pitta-list-subdirs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let sub_b = base.join("beta");
        let sub_a = base.join("Alpha");
        let sub_a_nested = sub_a.join("home");
        let hidden = base.join(".pt");
        let sub_b_hidden = sub_b.join(".pt");
        std::fs::create_dir_all(&sub_a_nested).unwrap();
        std::fs::create_dir_all(&hidden).unwrap();
        std::fs::create_dir_all(&sub_b_hidden).unwrap();
        let file_path = base.join("readme.txt");
        std::fs::write(&file_path, b"hello").unwrap();

        assert!(dir_has_visible_subdirs(&base));
        assert!(dir_has_visible_subdirs(&sub_a));
        assert!(!dir_has_visible_subdirs(&sub_b));
        assert!(!dir_has_visible_subdirs(&sub_a_nested));

        let res = StateApi::list_subdirs(base.to_string_lossy().to_string());
        assert_eq!(res["ok"].as_bool(), Some(true));
        let arr = res["subdirs"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["name"].as_str(), Some("Alpha"));
        assert_eq!(arr[0]["hasSubdirs"].as_bool(), Some(true));
        assert_eq!(arr[1]["name"].as_str(), Some("beta"));
        assert_eq!(arr[1]["hasSubdirs"].as_bool(), Some(false));

        let bad_file = StateApi::list_subdirs(file_path.to_string_lossy().to_string());
        assert_eq!(bad_file["ok"].as_bool(), Some(false));
        assert_eq!(bad_file["subdirs"].as_array().unwrap().len(), 0);

        let missing = StateApi::list_subdirs(base.join("missing").to_string_lossy().to_string());
        assert_eq!(missing["ok"].as_bool(), Some(false));
        assert_eq!(missing["subdirs"].as_array().unwrap().len(), 0);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_enumerate_system_fonts_and_windows_value_parser() {
        let mut parsed = std::collections::BTreeSet::new();
        parse_windows_font_value_name(
            "Microsoft YaHei & Microsoft YaHei UI & 微软雅黑 (TrueType)",
            &mut parsed,
        );
        parse_windows_font_value_name("@Microsoft YaHei (TrueType)", &mut parsed);
        parse_windows_font_value_name("Segoe UI Variable (TrueType)", &mut parsed);
        assert!(parsed.contains("Microsoft YaHei"));
        assert!(parsed.contains("Microsoft YaHei UI"));
        assert!(parsed.contains("微软雅黑"));
        assert!(parsed.contains("Segoe UI Variable"));
        assert!(!parsed.iter().any(|f| f.starts_with('@')));

        let fonts = enumerate_system_fonts();
        assert!(!fonts.is_empty(), "system font list must not be empty");
        #[cfg(target_os = "windows")]
        assert!(
            fonts.iter().any(|f| f.contains("Segoe UI") || f.contains("Arial") || f.contains("Consolas")),
            "expected standard Windows system fonts in {fonts:?}"
        );
    }
}
