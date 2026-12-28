# 0013 — 可扩展工作区壳体与分层功能入口架构（Scalable Workspace Shell）

## 状态

已落地（设计初稿 2026-12-15；2026-12-17 修订：全部业务插件已进程化，原内置主视图改为插件 ui.center_view 槽位，见下表与 ADR 0012）。

- **衔接**：沿用 [ADR 0001](0001-layered-crates.md) 单向 crate DAG、[ADR 0006](0006-filter-driven-batch-ops.md) 筛选驱动批量安全边界、[ADR 0012](0012-plugin-system.md) 微内核 + 内置/外部插件统一扩展点模型，以及 [GUI 设计手册](../gui-design-manual.md) 双区色彩校准（Zone A `chroma = 0` 画布 / Zone B 壳体）、`0.5px` 发丝边框、三档字号（`14/13/12px`）、零中点分隔符与 `1366×768` 硬性可用性铁律。
- **修订**：调整 [GUI 设计手册 §2.1–§2.2](../gui-design-manual.md) 中「砍掉左活动栏、全部入口压入单行顶栏与双横条」的早期极简假设；升级 [ADR 0012](0012-plugin-system.md) 中 `ui.center_view`、`ui.tool_window`、`ActionGroup` 与后台任务挂载契约。

---

## 背景与问题诊断

Pitta（`crates/photo-ui`）早期功能较少时，移除了 `activity_bar.rs` 与 `source_bar.rs`，将全部导航与工具入口压入 `40px` 单行顶栏（`header.rs`）和网格顶部的两行横条（`filter_bar.rs`）。随着 Wave 1–3 连续合入离线足迹地图、AI 画质与智能初筛、BioCLIP 语义搜图、出图工坊、XMP 与外部编辑器、历史观鸟记录导入、音视频多模态预览、个人新种（Lifer）与保护级别体系，以及 [ADR 0012](0012-plugin-system.md) 规划的内置/第三方插件生态，现行「一维横条平铺」布局在 `1366×768` 基准分辨率下已触及结构上限。

### 现行代码实测瓶颈（`1366×768` 基准，左栏 `200px` + 右栏 `268px` 全开时中央净宽 `898px`）

| 区域与源码位置 | 现状结构 | 实测容量与扩展瓶颈 |
|---|---|---|
| **顶栏 `views/header.rs`**（`40px` 单行） | 左：左栏开关 + 返回/上级/刷新 + 面包屑 + 星标 + SD 芯片；中：4 段视图切换胶囊（`图库`/`预览`/`名录`/`足迹地图`）；右：扫描态 + `AI 识别▾` + `识图` + `出图` + `导入` + `互通▾` + `显示▾` + `熄灯` + 右栏开关 + `设置` | 1. 中央水平分段器每新增 1 个 `ui.center_view` 插件横向膨胀 `64–84px`，直接挤压左侧目录面包屑；<br>2. 右侧已平铺 10 个控件，再增补「插件市场」「云同步状态」即发生截断或误触 |
| **筛选栏 `views/filter_bar.rs` Row 1**（`36px`） | 搜索框（`148px`）+ 4 档媒体胶囊（`全部/照片/视频/录音`）+ 7 档快筛胶囊（`全部/入选/待复核/未识别/飞版/仅新种/保护物种`）+ `语义` + `更多筛选` + 排序下拉（`108px`）+ 升降序 + 堆叠 + 列数下拉（`74px`） | 1. 单行控件理想总宽超 `960px > 898px`，依赖 `overflow_x_hidden()` 硬裁切；<br>2. 垂类观鸟胶囊与通用选片胶囊混排在同一扁平胶囊组，插件无法继续往该行塞新维度；<br>3. 语义栏、相似画面横幅、激活芯片条、地图筛选横幅、高级筛选面板纵向叠加，最多占掉 `220px+` 垂直高度 |
| **动作栏 `views/filter_bar.rs` Row 2**（`34px` 左对齐） | 平铺 11 个同级按钮：`AI 识别` / `连拍选优` / `智能初筛` \| `入选` / `淘汰` / `删除` \| `导出` / `保存` / `近重复` / `重命名` / `重扫` | 无分组下拉、无宽度自适应溢出桶（`⋯`）；外部插件往 `ActionGroup::GridActionBar` 注册的按钮在 `1366px` 下会落入可视区外被静默裁掉 |
| **左右停靠区 `views/dock_panels.rs`** | 依赖 `DockSkin` 顶部水平文字 Tab：左栏 `200px` 放 `文件树 / 批量操作`；右栏 `268px` 放 `信息 / 调整 / 校核 / 保存`；底部 `DockPlacement::Bottom` 闲置 | 1. `268px` 宽最多容纳 4 个两字水平 Tab，无法挂载第 5、6 个 `ui.tool_window` 插件面板；<br>2. 鸟鸣声纹频谱轴（BirdNET）、批量任务日志等天然需要横向宽幅的面板无底部抽屉可落，被迫塞入 `268px` 窄右栏；<br>3. `left_panel.rs` 底部又重复堆了 `足迹地图 / 导入观鸟记录 / 查找近重复照片` 3 个跨职责入口按钮 |
| **状态栏 `views/status_bar.rs`**（`24px`） | 右段按 `导入 > 扫描 > 识别 > 导出 > XMP > 近重复 > 缩略图` 写死 `if / return` 单槽互斥 | 多后台任务并行时（如边导卡、边后台提向量/识别、边下载 `.pp`），低优先级任务完全黑盒，无法查看耗时或独立取消 |

---

## 核心设计目标与原则

1. **视觉克制不变，信息层级升维**：严格保留 `0.5px` 边框、三档字号（`14/13/12px`）、零中点 `·`、零卡片左彩条、少阴影圆角与 Zone A 零彩度画布；只重构**空间分区拓扑**与**功能入口收敛层级**。
2. **水平宽度恒定，垂直轨道扩容**：将「数量会随插件增长的一级视图（`ui.center_view`）与工具面板（`ui.tool_window`）」从水平横条迁移至两侧固定极窄垂直图标轨（左 `38px`、右 `32px`），实现插件从 0 扩到 15 个时水平占用恒定不变。
3. **工具栏三级收敛**：所有操作入口按 **「高频核心直出 → 领域分组下拉菜单（Split / Menu Button）→ 溢出菜单 `⋯` + 全局命令面板 `Ctrl+K`」** 三级分层，杜绝「每加一个功能就在顶栏或动作栏平铺一个按钮」。
4. **激活底部宽幅抽屉**：启用 `gpui-kit` 原生 `DockPlacement::Bottom`，承接声纹频谱时间轴、后台任务明细队列与宽幅分析类插件。
5. **`1366×768` 零裁切与存量冒烟平滑兼容**：在双侧栏全开的最小中央净宽（`828px`）下，顶栏、筛选栏 Row 1、动作栏 Row 2 均留有 `≥24px` 水平安全余量；保留 `DockArea` 尺寸持久化、`LightsOutMode` 全区黑幕与键盘优先语义。

---

## 五区工作台空间架构（对标 JetBrains New UI + Lightroom）

### 整体解剖图

```text
┌────────────────────────────────────────────────────────────────────────────────────────────┐
│ [自绘标题栏 TitleBar 34px：仅 Client Decoration 时渲染，Server Decoration 下为 0px]        │
├────┬───────────────────────────────────────────────────────────────────────────────────────┤
│    │ 统一顶栏 Header (40px, 底 0.5px)                                                      │
│    │ 左: [◧] │ [←][↑][↻] / 可点击目录面包屑 ★ [SD只读]   中: [⌘ 搜索或运行命令…  Ctrl+K]  │
│ 左 │                                         右: [✨ AI识别▾] [导入▾] [显示▾] [◐] │ [◨]   │
│ 活 ├──────────────────┬───────────────────────────────────────────────┬────────────────┬───┤
│ 动 │ 左停靠区 LeftDock │ 中央主工作区 Center Stage                      │ 右停靠区        │ 右│
│ 轨 │ (200–480, 默200) │ (ViewMode: 图库 / 预览 / 名录 / 地图 / 插件)   │ RightDock      │ 工│
│    │                  ├───────────────────────────────────────────────┤ (240–480,默268)│ 具│
│ 38 │ ▾ 快捷视图        │ Row 1 筛选栏 (36px, 底 0.5px):                │                │ 轨│
│ px │   全部项     128 │ [🔍 语义/物种/文件] [全部媒体▾]                │ [当前激活面板]  │   │
│    │   入选        34 │ [全部│入选│待复核 12│未识别] [语义] [筛选 2▾] │  单面板标题头   │ 32│
│[图]│   待复核      12 │                      [文件名▾][↓][堆叠][4列▾] │ ────────────── │ px│
│[预]│   个人新种     2 ├───────────────────────────────────────────────┤                │   │
│[名]│   重点保护     1 │ [条件上下文条 28px: 地图点位 / 相似检索 / 芯片]│ (rp_shell 滚动) │[信]│
│[地]│   飞版 BIF     9 ├───────────────────────────────────────────────┤                │[调]│
│[+ ]│ ──────────────── │ Row 2 动作栏 (34px, 独立一行左对齐, 底 0.5px): │ • 信息 (Info)  │[校]│
│ ── │ ▾ 存储设备       │ [✨识别] [✓入选][✕淘汰][🗑删除] │ [初筛▾]      │ • 调整 (Adjust)│[存]│
│[源]│   ● EOS_R5 [导入]│ [整理▾] [导出与互通▾] [↻重扫] [⋯]    已选 3项 │ • 校核 (Review)│ ──│
│[批]│ ▾ 收藏目录       ├───────────────────────────────────────────────┤ • 保存 (Copy)  │[鉴]│
│ ── │ ▾ 文件夹         │                                               │ • 插件面板…    │[插]│
│    │ ▾ 最近打开       │            照片网格 / 暗房单图与对比画布        │                │   │
│    │                  │            (Zone A 严格零彩度校准画布)         │                │ ──│
│[识]│                  ├───────────────────────────────────────────────┘                │[底]│
│[🧩]│                  │ 底部工具抽屉 BottomDock (默认收起, 160–320px, 默认 200px, Ctrl+J)│   │
│[⚙] │                  │ [声纹频谱台] [任务与日志] [第三方宽幅插件面板…]                 │   │
├────┴──────────────────┴────────────────────────────────────────────────────────────────┴───┤
│ 状态栏 StatusBar (24px, 顶 0.5px): 📁 /path/to/dir   共128项 │ 已选3 │ 待复核12  [⟳ 2项任务▴]│
└────────────────────────────────────────────────────────────────────────────────────────────┘
```

### `1366×768` 与 `1920×1080` 空间尺寸预算表

| 区域 | 尺寸规格 | `1366×768`（双栏全开极限态） | `1366×768`（单栏/收起态） | `1920×1080`（标准桌面态） |
|---|---|---|---|---|
| **Left Activity Rail** | 固定宽 `38px`，全高 | `38px` | `38px` | `38px` |
| **Left Dock** | `200–480px`，默认 `200px` | `200px` | `0px`（`Ctrl+[` 或再点激活图标收起） | `220px` |
| **Right Dock** | `240–480px`，默认 `268px` | `268px` | `268px` 或 `0px`（`Ctrl+]` 收起） | `300px` |
| **Right Tool Stripe** | 固定宽 `32px`，全高 | `32px` | `32px` | `32px` |
| **Center Stage 净宽** | `vw - rails - open_docks` | **`828px`**（零横向溢出基准线） | `1028px`（收左栏）/ `1296px`（全收） | **`1330px`** |
| **Header 顶栏** | 固定高 `40px` | `40px` | `40px` | `40px` |
| **Filter + Action 双栏** | `36px` + `34px`（仅网格态） | `70px`（含条件上下文条时 `98px`） | `70px` | `70px` |
| **Bottom Dock** | `160–320px`，默认**收起 `0px`** | 默认 `0px`；展开时 `180px` | 默认 `0px`；展开时 `200px` | 展开时 `220px` |
| **StatusBar 状态栏** | 固定高 `24px` | `24px` | `24px` | `24px` |
| **网格画布可用净高** | `vh - chrome`（系统标题栏下） | **`634px`**（稳出 3 行缩略图） | **`634px`**（预览态 `704px`） | **`946px`** |

---

## 各分区职责与功能入口重构细则

### 1. 左侧活动轨（Left Activity Rail，`views/activity_rail.rs`，`38px`）

承担**一级主视图路由（Workspaces）**、**左侧停靠面板切换**与**系统级模态入口**三项职责，彻底解放顶栏水平空间。

| 分组 | 槽位 ID | 图标与名称 | 触发行为与扩展点绑定 | 快捷键 |
|---|---|---|---|---|
| **上段：主视图区**<br>（改变中央 `ViewMode`） | `rail-view-grid` | `LayoutGrid` 图库 | 切换 `ViewMode::Grid`（微内核常驻） | `G` / `Esc` |
| | `rail-view-preview` | `Image` 预览 | 切换 `ViewMode::Preview`（有选中媒体时激活，微内核常驻） | `Space` / `Enter` |
| | `rail-plugin-view-pitta.bundled.birding-atlas-species_atlas` | `BookOpen` 名录 | 插件 `pitta.bundled.birding-atlas` 的 `ui.center_view` 槽位（禁用即隐藏） | 插件声明 |
| | `rail-plugin-view-pitta.bundled.footprint-map-map` | `Map` 足迹地图 | 插件 `pitta.bundled.footprint-map` 的 `ui.center_view` 槽位（禁用即隐藏） | 插件声明 |
| | `rail-plugin-view-pitta.bundled.birdreport-sync-birdreport` | `Cloud` 观鸟记录中心 | 插件 `pitta.bundled.birdreport-sync` 的 `ui.center_view` 槽位（禁用即隐藏） | 插件声明 |
| | `rail-plugin-view-{plugin_id}-{slot_id}` | 插件声明图标 | 外部插件挂载 `ui.center_view`；总数 `>6` 或高度不足时折入 `rail-view-more`（`⋯` 浮层） | 插件可选声明 |
| **中段：左栏工具区**<br>（`0.5px` 分隔线后） | `rail-left-explorer` | `FolderTree` 资源与视图 | 激活 `DockPanelKind::FileTree`；若左栏已开且当前即该面板，再次点击折叠左栏 | `Ctrl+[` |
| | `rail-left-batch` | `Layers` 批处理 | 激活 `DockPanelKind::BatchOps`；同上支持再点折叠（可移动只读卡上自动隐藏或置灰） | — |
| | `rail-plugin-tool-{plugin_id}-{slot_id}` | 插件声明图标 | 挂载 `ui.tool_window(placement = "left")`（如收藏集画册、联机拍摄目录） | — |
| **下段：系统锚点区**<br>（`mt_auto` 沉底） | `rail-quick-id` | `Scan` 快速识图 | 打开 `ActiveDialog::QuickIdentify`（剪贴板/单图临时识别） | `Ctrl+Shift+Q` |
| | `rail-plugins` | `Blocks` 插件管理 | 打开 `ActiveDialog::Plugins`（存在可更新或 `Incompatible` 隔离插件时右上绘 `5px` 语义色圆点） | `Ctrl+Shift+X` |
| | `rail-settings` | `Settings` 设置 | 打开 `ActiveDialog::Settings` | `Ctrl+,` |

- **视觉规范**：按钮尺寸 `28×28px`，居中排于 `38px` 轨内，间距 `4px`；激活态使用 `theme.selection` 底色 + `0.5px` `primary.opacity(0.5)` 描边（**严禁画左边缘竖向彩色线条**，遵守全局 UI 视觉铁律）；全部图标配备含名称与快捷键的 `Tooltip`。

---

### 2. 左停靠区重构：快捷智能视图 + 纯净目录导航（`views/left_panel.rs`）

清理原 `left_panel.rs` 底部跨职责堆放的 `足迹地图`、`导入观鸟记录…`、`查找近重复照片…` 三个按钮（分别归位至左活动轨、顶栏 `导入 ▾`、动作栏 `初筛 ▾`），将左栏「资源与视图」整理为两层清晰树结构：

1. **顶部操作**：`[打开文件夹… (Ctrl+O)]` 紧凑按钮。
2. **第一分区：`快捷视图`（Smart Views，可折叠，默认展开）**：
   - 将原本挤爆 `filter_bar` Row 1 的垂类快捷筛选左移为带实时计数的单行视图项（`24px` 行高，右侧等宽数字显示当前目录命中数，零命中项弱化为 `muted_foreground`）：
     - `全部媒体`（重置快捷视图过滤）
     - `入选 (Pick)` / `待复核`（核心选片队列）
     - `个人新种 (Lifer)` / `重点保护物种`（由 `pitta.bundled.birding-atlas` 通过 `ui.smart_filter` 注入；禁用观鸟插件或 `0` 命中且处于纯摄影模式时自动隐藏）
     - `飞版 (BIF)`（由 `pitta.bundled.bird-pose-tagger` 的 `ui.smart_filter` 注入）
     - 外部插件可通过 `ui.smart_filter` 追加自定义智能视图（如 `含鸟鸣标注`、`微距包围曝光组`）。
3. **第二至五分区（物理来源导航，保持现行 `200px` 零换行契约与全部冒烟 ID）**：
   - `存储设备`（保留 `device-{path}`、`device-import-{path}`、`btn-refresh-devices`）
   - `收藏目录`（保留 `fav-{path}`、`star-{path}`）
   - `文件夹`（当前目录 + 子目录，保留 `current-dir-{path}`、`subdir-{path}`）
   - `最近打开`（保留 `recent-{path}`、`recent-remove-{path}`）

---

### 3. 统一顶栏减负与全局命令栏（`views/header.rs`，`40px`）

移除中央水平视图胶囊组与右侧低频散落按钮后，顶栏收敛为稳定的三段式上下文壳体：

| 区段 | 保留/新增控件 | 移除/迁移去向 | 宽度表现 |
|---|---|---|---|
| **左段**<br>（目录上下文） | `[◧ 左栏开关]` \| `[← 返回]` `[↑ 上级]` `[↻ 刷新]` \| 可点击面包屑（`/` 分隔）+ `★ 收藏` + 条件 `[SD 只读]` 芯片 | 保持不变（保留 `header-toggle-left` 等全部现有测试 ID） | `flex_1 min_w_0`，获得更充裕路径展示空间 |
| **中段**<br>（全局命令入口） | **`[⌘ 搜索照片、动作或插件…   Ctrl+K]`**（定宽 `240px`，宽屏最大 `300px`） | 原 `[图库 \| 预览 \| 名录 \| 足迹地图]` 迁至左侧 `38px` 活动轨 | 定宽不随插件数量膨胀 |
| **右段**<br>（核心捕获与显示） | 1. 条件扫描微进度<br>2. **`[✨ AI 识别 ▾]`**（主强调拆分按钮 + 地区/模式浮层）<br>3. **`[导入 ▾]`**（拆分按钮：主点打开存储卡/目录照片导入；下拉含 `导入观鸟记录…`、`快速识图…` 及插件注册的 `ingest.source` / `record.importer`）<br>4. **`[显示 ▾]`** + **`[◐ 熄灯]`** \| **`[◨ 右栏开关]`** | • `识图` → 左活动轨底部 + `导入 ▾` 下拉<br>• `出图` → 动作栏 `导出与互通 ▾`<br>• `互通▾(XMP/台账)` → 动作栏 `导出与互通 ▾`<br>• `设置` → 左活动轨底部 | 右段常驻按钮从 10 个降至 **5 个**，`1366px` 下零拥挤 |

---

### 4. 右侧工具边条与底部宽幅抽屉（`views/tool_stripe.rs` + `views/dock_panels.rs`）

#### 右侧工具边条（Right Tool Window Stripe，`32px`）

解决右栏 `268px` 顶部水平文字 Tab 最多放 4 个面板的死限：

- **单面板无挤占头部**：右停靠区内部不再用多标签水平挤压条切换，改为紧凑的 `28px` 单面板标题头（左：当前激活面板标题 + 可选插件徽标；右：面板内联设置/折叠按钮 `×`），全部切换入口统一挂在右缘外侧 `32px` 垂直图标边条。
- **边条图标排布**：
  1. 内置核心组：`信息`（`Info`）→ `调整`（`Sliders`）→ `校核`（`CheckSquare`，存在待复核主体时带琥珀色提示点）→ `保存`（`FolderInput`）。
  2. 插件扩展组（`0.5px` 分隔线后）：按优先级排列所有启用态 `ui.tool_window(placement = "right")` 插件面板（如 `在线图鉴`、`物候环志`、`AI 助手`）；超出视口高度时收进边条 `[⋯]` 浮层。
  3. 底部锚点：右下角放置 `[◓ 底部面板 (Ctrl+J)]` 快捷开关。
- **交互与 `DockArea` 兼容契约**：
  - 底层仍由 `gpui-kit` `DockArea` 的 `DockPlacement::Right` 承载面板实体与边缘拖宽（`240–480px`，默认 `268px`），`active_right_panel` 与 `activate_panel` 函数签名和行为完全保持兼容；
  - 点击边条未激活图标：若 `RightDock` 处于关闭态则先展开，再调用 `activate_panel` 切至目标面板；
  - 点击边条**当前已激活**图标：直接收起 `RightDock`（等价 `Ctrl+]`），一键腾出 `268px` 画布宽度。

#### 底部宽幅工具抽屉（Bottom Tool Dock，`DockPlacement::Bottom`）

正式启用 `DockArea` 的 `DockPlacement::Bottom`（默认收起 `is_dock_open == false`，高度范围 `160–320px`，默认 `200px`，持久化于 `AppConfig.bottom_panel_height`）：

| 面板 ID | 来源 | 适用场景与交互触发 |
|---|---|---|
| `PhotoAudioTimeline`（声纹频谱台） | `pitta.bundled.multimodal-media` 的 `ui.tool_window(placement = "bottom")` + `pitta.audio.birdnet-v24` | 选中 `.wav/.mp3/.flac/.m4a` 录音或点击声纹识别时可一键展开（插件 UiNode 渲染） |
| `PhotoTaskConsole`（任务与日志） | 宿主微内核 | 从底部状态栏任务胶囊点击「打开任务面板」展开：查看并行批任务历史、失败文件列表与一键重试、插件生命周期诊断日志 |
| `PluginBottom:*` | 第三方插件 `ui.tool_window(placement = "bottom")` | GPS 轨迹海拔时间轴、连拍焦点锐度曲线对比等宽幅扩展视图 |

---

### 5. 图库筛选栏与动作栏三级收敛（`views/filter_bar.rs`）

严格遵守「筛选栏在上、独立左对齐操作按钮栏在下分行排布」规范，并在 **`828px` 最小双栏净宽**下完成像素级瘦身。

#### Row 1：筛选与排布栏（`36px`，实测总宽 `~796px <= 828px`）

| 顺序 | 控件 | 宽度 | 调整说明 |
|---:|---|---:|---|
| 1 | 紧凑搜索框（`语义/物种/文件`） | `144px` | 保持 `Ctrl+F` 聚焦与一键清空 |
| 2 | 媒体类型下拉胶囊（`全部媒体 ▾`） | `78px` | 原 4 个平铺胶囊（`~142px`）合并为单一下拉胶囊（全部 / 照片 / 视频 / 录音），非「全部」时以主题强调色高亮当前类型 |
| 3 | 核心选片四态分段组（`全部 \| 入选 \| 待复核 N \| 未识别`） | `188px` | 仅保留跨题材通用选片四态；原尾随的 `飞版`、`仅新种`、`保护物种` 迁入左栏「快捷视图」与下方「筛选抽屉」 |
| 4 | `[✨ 语义]` 开关 | `56px` | 当无任何启用态 `recognize.visual_embedder` 插件时自动隐藏，进一步释放宽度 |
| 5 | `[筛选 N ▾]` 高级抽屉开关 | `68px` | 原「更多筛选」精简文案，激活条件数 `>0` 时高亮提示 |
| 6 | 右侧视图控制组：`排序下拉(104px)` + `方向(24px)` + `堆叠(54px)` + `列数下拉(68px)` | `262px` | 保留 `sort_select` 与 `grid_cols_select` 全部订阅链（由 `workspace_shell_smoke` 持续回归） |

#### 统一条件上下文条（Active Context Strip，`28px`，仅在有激活上下文时显现）

消除原有多条横幅叠罗汉导致画布被压扁的问题：将 **地图点位过滤提示（`map_filter`）**、**以图搜图相似画面基准条（`similarity_target`）** 与 **激活筛选条件芯片（`active_chips`）** 合流进同一条 `28px` 横向紧凑条内（左侧展示主上下文徽标与退出按钮，右侧紧跟可点击 `×` 的条件芯片与 `清空全部`）。

#### Row 2：独立左对齐动作栏（`34px`，三级收敛 + 溢出桶 `⋯`）

本地可写目录下的动作栏从 11 个平铺按钮重构为 **4 个核心直出按钮 + 3 个领域分组菜单 + 重扫 + 自适应溢出桶 `⋯`**（实测总宽 `~656px <= 828px`）：

| 分组层级 | 按钮 / 菜单名 | 内部收纳动作与对应 `ActionGroupId` | 状态与可见性守卫 |
|---|---|---|---|
| **核心直出** | `[✨ AI 识别]` / `[识别选中 N]` | 单点立即识别未识别或选中项 | 零识别插件时点击引导打开插件市场 |
| **核心直出** | `[✓ 入选]` `[✕ 淘汰]` `[🗑 删除]` | `SetFlagPick` (`P`) / `SetFlagReject` (`X`) / `Delete` (`Del`) | 未选中时禁用；SD 只读卡隐藏 `删除` |
| **分组下拉 1** | **`[初筛与查重 ▾]`**<br>(`ActionGroup::GridCullMenu`) | • `连拍选优 (K)`（`pitta.bundled.smart-cull`）<br>• `AI 智能初筛…`（`pitta.bundled.smart-cull`）<br>• `查找近重复照片…`（`pitta.bundled.duplicates`）<br>• `评估当前目录画质分`<br>• 外部选片插件注入项 | 若组内关联插件全部禁用且无外部扩展，整个下拉按钮自动隐藏 |
| **分组下拉 2** | **`[整理与批处理 ▾]`**<br>(`ActionGroup::GridOrganizeMenu`) | • `批量重命名…`<br>• `复制到目录…` / `移动到目录…`（联动筛选安全门）<br>• `保存到电脑面板…`<br>• 外部整理/标签插件注入项 | SD 只读卡自动隐藏写盘破坏性子项 |
| **分组下拉 3** | **`[导出与互通 ▾]`**<br>(`ActionGroup::ImportExportMenu`) | • `导出照片… (Ctrl+E)`（微内核常驻）<br>• `出图工坊 (水印/拼图)… (Ctrl+Shift+W)`（`export-studio`）<br>• `模板化归档导出…`（`archive-ingest`）<br>• `导出 XMP 旁车` / `在外部编辑器打开`（`xmp-interop`）<br>• `导出观鸟记录 (eBird / 记录中心)…`（`birding-records`）<br>• 外部 `record.exporter` / `export.archiver` 插件注入项 | 按插件启用态动态裁剪子项；无扩展时仅保留基础 `导出照片…` |
| **刷新与溢出** | `[↻ 重扫]` **`[⋯]`**<br>(`ActionGroup::GridOverflow`) | `Rescan (F5)`；`[⋯]` 自动收纳窄视口装不下的低优先级顶层插件动作 | 无溢出项且无插件扩展动作时隐藏 `[⋯]` |

> 可移动存储卡（SD/CF 只读保护态）下，Row 2 保持现行专有安全栏：`[AI 识别]` `[入选]` `[淘汰]` \| `[仅 JPEG / 含 RAW]` `[仅本层 / 含子目录]` `[导入选中/本卡…]`。

---

### 6. 全局命令面板（Command Palette，`views/dialogs/command_palette.rs`）

为承接不断增长的宿主命令与插件 `[[actions]]`，新增 `Ctrl+K`（兼容 `Ctrl+Shift+P`）居中命令面板（`ActiveDialog::CommandPalette`，宽 `520px`、最大高 `380px`，`0.5px` 边框）：

- **统一动作索引源**：自动汇总① 主视图与侧栏/底栏面板跳转、② 全部内置 `Action`、③ 已启用插件声明的 `[[actions]]`、④ 快捷智能视图过滤、⑤ 插件管理与偏好设置子页直达。
- **检索与键盘直达**：支持中文、英文、拼音首字母子序列匹配（复用 `photo-recognize::pinyin` 或 UI 侧轻量拼音表），最近执行过的 5 条命令置顶，`↑/↓` 选行、`Enter` 执行、`Esc` 关闭，右侧等宽展示分类标签（中性色）与快捷键提示。
- **门控透明性**：不满足 `when` 条件（如当前为只读 SD 卡或未选中照片）的命令排在结果尾部并标注简短不可用原因（如 `需选中照片`），避免用户「搜不到功能以为被删了」。

---

### 7. 状态栏并行任务中心（Task Center，`views/status_bar.rs`）

将分散在 `AppState` 各处的布尔进度字段统一抽象为只读聚合视图 `BackgroundTaskSummary`，消除右下角单槽 `if / return` 遮蔽问题：

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskSource {
    HostCore,
    Plugin { plugin_id: String, plugin_name: String },
}

#[derive(Debug, Clone)]
pub struct BackgroundTaskSnapshot {
    pub id: SharedString,          // 如 "import", "scan", "recognize", "plugin-dl:pitta.classifier.birdtrace"
    pub title: SharedString,       // 如 "物种识别", "下载 BirdTrace 模型"
    pub source: TaskSource,
    pub done: u64,
    pub total: Option<u64>,        // None 表示不定长阶段
    pub current_item: Option<SharedString>,
    pub started_at: std::time::Instant,
    pub cancellable: bool,
    pub cancelling: bool,
}
```

- **状态栏右段展示规则**：
  - **0 活跃任务**：依次展示插件扩展状态微件（如 `pitta.recognition.workbench` 提供的模型内存与地区胶囊，`ui.status_widget`）+ 瞬态消息 / `就绪`。
  - **1 活跃任务**：内联展示 `[图标 标题 done/total 64px进度条 ×]`，点击弹出任务中心浮层。
  - **`≥2` 活跃任务**：展示聚合胶囊 **`[⟳ N 项任务运行中  主任务 done/total ▴]`**，点击向上锚定弹出 **`TaskCenterPopover`（宽 `340px`）**，逐行展示每个后台任务的来源（宿主/插件名）、进度条、已运行秒数（`12s` 等宽字体）及独立 `[取消]` 按钮，底部附 `[打开底部任务日志]` 入口。

---

## 核心类型契约、键位扩展与 GPUI 单帧溢出算法

### 1. 壳体挂载描述符与 `AppState` 新增字段

为使微内核在 ADR 0012 Phase 1 接入前后使用同一套壳体渲染代码，`crates/photo-ui/src/model/workspace.rs` 定义统一的注册描述符：

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolWindowPlacement {
    Left,
    Right,
    Bottom,
}

#[derive(Debug, Clone)]
pub struct CenterViewEntry {
    pub id: SharedString,          // 如 "grid", "preview", "stats", "map", "plugin:foo.timeline"
    pub label: SharedString,
    pub icon: IconName,
    pub shortcut_hint: Option<SharedString>,
    pub plugin_id: Option<SharedString>,
    pub order: i32,
}

#[derive(Debug, Clone)]
pub struct ToolWindowEntry {
    pub id: SharedString,          // 对应 DockPanelKind::panel_name() 或 "PluginPanel:<id>"
    pub label: SharedString,
    pub icon: IconName,
    pub placement: ToolWindowPlacement,
    pub badge_count: usize,        // 如右栏「校核」显示待复核主体数 > 0 时的圆点/计数
    pub plugin_id: Option<SharedString>,
    pub order: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmartViewId {
    All,
    Pick,
    Lifer,
    Protected,
    BirdsInFlight,
    Media(photo_domain::MediaKind),
    PluginFilter { plugin_id: String, filter_id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionGroupSlot {
    HeaderImportMenu,
    GridActionBar,     // 顶层直出候选，超出宽度预算自动折入 GridOverflow
    GridCullMenu,      // [初筛与查重 ▾]
    GridOrganizeMenu,  // [整理与批处理 ▾]
    ImportExportMenu,  // [导出与互通 ▾]
    GridOverflow,      // [⋯]
    PhotoContextMenu,
    CommandPalette,
}
```

`AppState` 仅增量扩充以下壳体交互状态（不复制业务真相源）：

| 字段 | 类型 | 职责 |
|---|---|---|
| `bottom_panel_height` | `f32` | 底部工具抽屉当前高度（初始化自 `AppConfig.bottom_panel_height`，默认 `200.0`） |
| `smart_views_collapsed` | `bool` | 左栏「快捷视图」折叠开关 |
| `import_menu_open` | `bool` | 顶栏 `[导入 ▾]` 拆分下拉浮层开合态 |
| `cull_menu_open` / `organize_menu_open` / `export_menu_open` / `overflow_menu_open` | `bool` | 动作栏分组下拉与 `[⋯]` 溢出浮层开合态（同时纳入 `app.rs` 的 `lights_out_chrome` 自动揭幕条件） |
| `task_center_open` | `bool` | 状态栏右下角并行任务中心浮层开合态 |
| `command_palette_input` | `Option<Entity<InputState>>` | `Ctrl+K` 命令面板搜索输入框实体 |
| `command_palette_selected` | `usize` | 命令面板键盘当前高亮行下标 |

### 2. 新增 `actions!` 与快捷键表（`crates/photo-ui/src/actions.rs`）

在保持现有 94 条 `KeyBinding` 完全兼容的前提下，增补以下工作区导航动作：

| Action 名称 | 默认快捷键 | 上下文 | 行为语义 |
|---|---|---|---|
| `OpenCommandPalette` | `Ctrl+K` / `Ctrl+Shift+P` | 全局 (`PhotoBrowser` + 各视图) | 打开/关闭全局命令面板并自动聚焦检索框 |
| `ToggleBottomPanel` | `Ctrl+J` | `PhotoBrowser` | 展开或收起 `DockPlacement::Bottom` 底部宽幅工具抽屉 |
| `OpenPlugins` | `Ctrl+Shift+X` | 全局 | 打开插件管理模态框（Phase 2 落地前弹状态提示或占位页） |
| `ActivateRightInfo` | `Alt+1` | `PhotoBrowser` | 展开右栏并切至「信息」面板 |
| `ActivateRightAdjust` | `Alt+2` | `PhotoBrowser` | 展开右栏并切至「调整」面板 |
| `ActivateRightReview` | `Alt+R` | `PhotoBrowser` | 展开右栏并切至「校核」面板（等价 `Shift+R` 非聚焦版） |
| `ToggleTaskCenter` | `Ctrl+Shift+T` | `PhotoBrowser` | 展开或收起右下角并行后台任务浮层 |

### 3. GPUI 单帧确定性宽度预算与动作栏溢出算法（零二次排版抖动）

GPUI 渲染期若靠 `on_prepaint` 回读真实像素再二次决定哪些按钮进 `[⋯]`，会产生 1 帧闪烁。由于窗口视口与左右停靠区开关/宽度在 `render()` 期完全同步已知，动作栏采用**单帧确定性预算切分算法**：

```rust
pub fn compute_center_stage_width(state: &AppState, window: &Window, cx: &App) -> f32 {
    let vw = f32::from(window.viewport_size().width);
    let (left_open, right_open) = state
        .dock_area
        .as_ref()
        .map(|area| {
            let a = area.read(cx);
            (
                a.is_dock_open(DockPlacement::Left),
                a.is_dock_open(DockPlacement::Right),
            )
        })
        .unwrap_or((true, true));
    let left_w = if left_open { state.left_panel_width } else { 0.0 };
    let right_w = if right_open { state.right_panel_width } else { 0.0 };
    // 38px Left Activity Rail + 32px Right Tool Stripe
    (vw - 38.0 - 32.0 - left_w - right_w).max(320.0)
}
```

1. **固定保底核心预算**：`横向内边距(24px) + 核心直出组(AI识别 + 入选 + 淘汰 + 删除 ≈ 268px) + 三大分组下拉(初筛▾ + 整理▾ + 导出与互通▾ ≈ 276px) + 重扫(56px) + 溢出按钮预留(32px) = 656px`（远小于 `1366×768` 双栏全开的 `828px`）。
2. **动态扩展槽分配**：剩余预算 `budget = center_w - 656.0 - selected_badge_w` 按 `priority` 降序依次分配给申请了 `ActionGroupSlot::GridActionBar` 顶层直出的扩展动作（每项按 `28px 图标边距 + 字符数 × 13px` 估算）；凡 `accumulated + est_w > budget` 的动作自动转入尾部 `[⋯]` 浮层列表，单帧一次成型、无任何跨帧跳动。

---

## 与 ADR 0012 插件系统的扩展点对齐矩阵

本设计对 [ADR 0012](0012-plugin-system.md) 的 UI 扩展契约做如下增强与精细化：

| ADR 0012 扩展点 / 动作组 | 原挂载位置 | ADR 0013 升级后挂载位置与新增参数 | 扩展容量上限变化 |
|---|---|---|---|
| `ui.center_view` | `header.rs` 中央水平分段胶囊 | **`Left Activity Rail` 上段垂直图标槽**（新增 `icon`、`order`；超长自动折入轨内 `⋯`） | 从最多 4–5 个提升至 **10+ 个零水平膨胀** |
| `ui.tool_window` | 仅 `RightDock` 顶部水平文字 Tab | 新增 **`placement = "right" \| "bottom" \| "left"`**（默认 `"right"`），挂载至 `Right Tool Stripe` / `Bottom Tool Dock` / `Left Activity Rail` | 右栏从 4 个文字 Tab 锁死提升至 **两侧 + 底部无限图标槽** |
| `ui.smart_filter`（**新增**） | 无（硬编码在 `filter_bar` Row 1） | 挂载至 **`LeftDock`「快捷视图」树** 与筛选抽屉（声明谓词或插件标记键 + 实时计数） | 释放 `filter_bar` 主行宽度，观鸟/昆虫/声纹可按插件独立注入快筛 |
| `ActionGroup::HeaderImportMenu`（**新增**） | 散落顶栏与左栏底部 | 顶栏 **`[导入 ▾]`** 拆分下拉菜单 | 统一收纳存储卡导入、历史记录导入与第三方 `ingest.source` |
| `ActionGroup::GridCullMenu`（**新增**） | 平铺在 `GridActionBar` | 动作栏 **`[初筛与查重 ▾]`** 下拉菜单 | 收纳连拍选优、智能初筛、近重复与第三方评分选片动作 |
| `ActionGroup::GridOrganizeMenu`（**新增**） | 平铺在 `GridActionBar` 与左栏 | 动作栏 **`[整理与批处理 ▾]`** 下拉菜单 | 收纳重命名、复制、移动与第三方元数据批处理动作 |
| `ActionGroup::ImportExportMenu` | 导入/导出弹窗与子菜单 | 动作栏 **`[导出与互通 ▾]`**（输出侧）+ 顶栏 **`[导入 ▾]`**（输入侧） | 读写职责分离，输出与第三方归档/台账互通全部归口一处 |
| `ActionGroup::GridActionBar` | 平铺无溢出保护 | 保留顶层直出能力，但受 `priority` 与视口宽度门控，超出自动落入 **`ActionGroup::GridOverflow`（`[⋯]`）** | `1366×768` 下永不发生 `overflow_x_hidden` 静默裁切 |
| `ActionGroup::CommandPalette`（**新增**） | 无 | **`Ctrl+K` 全局命令面板**（所有 `[[actions]]` 默认自动注册） | 保证任何低频插件动作均有键盘 2 秒直达路径 |
| `HostEffect::StartBackgroundJob` | 状态栏单槽互斥 | 接入 **`BackgroundTaskSnapshot` 与 `TaskCenterPopover`** | 多插件后台任务并行透明可见、可独立中止 |

---

## 配置扩展、关灯模式与存量冒烟兼容契约

### 1. `photo-config` 新增持久化字段

全部带 `#[serde(default)]`，旧 `config.toml` 无缝向前兼容：

| 字段名（TOML `camelCase`） | 类型与默认值 | 用途 |
|---|---|---|
| `bottomPanelHeight` | `u32`，默认 `200`，钳制 `160..=320` | `DockPlacement::Bottom` 展开高度记忆 |
| `smartViewsCollapsed` | `bool`，默认 `false` | 左栏「快捷视图」分区折叠态记忆 |
| `recentCommands` | `Vec<String>`，默认空，上限 `10` | `Ctrl+K` 命令面板最近使用动作 ID 置顶记忆 |

### 2. 关灯模式（`LightsOutMode`）零漏光扩展契约

`workspace_shell_smoke` 强制校验 `Dim` 下全界面无壳体漏光且切换过程**零布局重排**：
- `app.rs` 为新增的 `Left Activity Rail` 与 `Right Tool Stripe` 统一包裹 `lights_out_chrome("lights-out-scrim-left-rail", ...)` 与 `lights_out_chrome("lights-out-scrim-right-rail", ...)`；
- `PhotoDockRenderer::render_dock`（见 `dock_panels.rs`）已原生覆盖 `DockPlacement::Left`、`Right`、`Bottom`（`lights-out-scrim-bottom-dock`），底部抽屉打开时自动获得同等纯黑幕布与悬停揭幕能力。

### 3. 关键无头冒烟兼容核对表（2026-12-17 精简为 14 个核心回归冒烟）

| 冒烟用例 | 核心断言 | 兼容保障措施 |
|---|---|---|
| `workspace_shell_smoke` | `1366×768` 双栏全开零溢出、左活动轨/右工具边条/底部抽屉、命令面板 `Ctrl+K`、并行任务中心、7 块关灯遮罩零重排 | 覆盖原分散的右栏/筛选栏/关灯/目录回归断言，统一验收五区壳体 |
| `lease_smoke` | `DockPlacement::Left/Right` 显隐切换、`dock_size(Left) == expected_left`、`OpenSettings`/`Rescan` 动作可达 | `DockArea` 依旧承载 `Left(200)` / `Right(268)`，`ToggleLeftPanel` / `ToggleRightPanel` / `OpenSettings` 动作语义不变；原内置 `Stats` 视图已迁为 `pitta.bundled.birding-atlas` 插件中心视图 |
| `batch_ops_smoke` | 无筛选默认锁死、`btn-batch-unlock`、`Delete` 确认与 `Ctrl+Z` 恢复 | `BatchOps` 面板完整保留，并可通过左活动轨 `rail-left-batch` 或动作栏 `整理 ▾` 直达 |
| `context_menu_smoke` | 右键菜单 240px 滚动与插件上下文动作按 `when` 过滤 | 网格画布与右键菜单组件不受外框壳体分层影响 |
| `plugins_smoke` / `duplicates_smoke` / `smart_cull_smoke` / `multimodal_smoke` | 插件热启停、`.pp` 安装回滚、左活动轨/右工具边条/底部抽屉/智能筛选插件槽位渲染与进程后台任务 | 统一验证 ADR 0012 + ADR 0013 插件壳体联动 |

---

## 代码改造模块清单与分步实施计划

为控制单次改动半径、确保每一步编译与全部无头冒烟全绿，改造拆分为 **3 个可独立验收的提交批次（Step A–C）**：

### Step A：五区骨架落地（左活动轨 + 右工具边条 + 底部抽屉底座）

- **新增 `crates/photo-ui/src/views/activity_rail.rs`**：实现 `38px` 左侧垂直活动轨（上段主视图切换、中段左停靠面板切换与折叠、下段识图/插件/设置锚点）。
- **新增 `crates/photo-ui/src/views/tool_stripe.rs`**：实现 `32px` 右侧垂直工具边条（内置 4 面板 + 插件面板槽 + 底部抽屉开关）。
- **改造 `crates/photo-ui/src/views/dock_panels.rs` 与 `app.rs`**：
  - `app.rs` 主体工作区改为 `h_flex()[ activity_rail(38px) | dock_area(flex_1) | tool_stripe(32px) ]`，接入 `lights_out_chrome`；
  - `dock_panels.rs` 注册 `DockPlacement::Bottom`（初始隐藏，配 `ToggleBottomPanel` 动作 `Ctrl+J`），并将多模态音频频谱时间轴预留槽与任务日志槽接入底部停靠区；
  - `photo-config/src/lib.rs` 补充 `bottom_panel_height`、`smart_views_collapsed`、`recent_commands`。
- **改造 `crates/photo-ui/src/views/header.rs`**：移除中央水平视图胶囊组与右侧已迁出按钮，收敛为「左面包屑 + 中命令栏触发器 + 右 5 核心控件（AI 识别▾ / 导入▾ / 显示▾ / 熄灯 / 右栏开关）」。

### Step B：左栏快捷智能视图 + 筛选栏/动作栏三级收敛

- **改造 `crates/photo-ui/src/views/left_panel.rs`**：顶部新增可折叠「快捷视图」计数树（全部 / 入选 / 待复核 / 个人新种 / 重点保护 / 飞版），移除左栏底部 3 个冗余跨职责大按钮。
- **改造 `crates/photo-ui/src/views/filter_bar.rs`**：
  - Row 1 媒体胶囊合并为紧凑下拉，快筛收敛为核心 4 态，`1366×768` 双栏全开实测总宽 `<= 800px`；
  - 地图点位筛选、相似画面检索、激活筛选芯片合流为单行 `28px` `ActiveContextStrip`；
  - Row 2 动作栏重构为「核心直出 + `初筛与查重 ▾` + `整理与批处理 ▾` + `导出与互通 ▾` + `重扫` + 溢出 `⋯`」。

### Step C：全局命令面板（`Ctrl+K`）+ 状态栏并行任务中心 + 冒烟验收

- **新增 `crates/photo-ui/src/views/dialogs/command_palette.rs` 与 `model/command_palette.rs`**：统一索引全部内置动作、视图/面板切换与快捷筛选，绑定 `Ctrl+K` / `Ctrl+Shift+P`。
- **改造 `crates/photo-ui/src/views/status_bar.rs` 与 `state/app_state.rs`**：实现 `active_background_tasks()` 聚合快照与 `TaskCenterPopover` 多任务并行浮层（进度、耗时秒数、独立取消）。
- **新增 `crates/photo-ui/examples/workspace_shell_smoke.rs`**：在 `1366×768` 窗口下自动断言：
  1. 双栏全开时 `header`、`filter_bar` Row 1、`grid-action-bar` Row 2 所有可见子控件右边界均严格落在父容器内（零横向裁切）；
  2. 左活动轨切换主视图、右工具边条切换面板及再点折叠展开、底部抽屉 `Ctrl+J` 开关均正常；
  3. `Ctrl+K` 命令面板检索执行动作、多后台任务并行时状态栏聚合计数与浮层展示准确；
  4. 核心回归冒烟（`lease_smoke`、`batch_ops_smoke`、`context_menu_smoke`、`plugins_smoke`）全量通过。

---

## 待确认项（Open Questions）

| 编号 | 待确认决策点 | 推荐方案（默认按此落地） | 备选方案 |
|---|---|---|---|
| **Q1** | 右停靠区（`RightDock`）有了右侧 `32px` 图标边条后，面板顶部原有的水平文字 Tab 栏如何处理？ | **推荐：改为 `28px` 单面板紧凑标题头**（显示当前激活面板名 + 折叠按钮，彻底消除多面板水平挤 Tab） | 保留水平 Tab 栏，与右侧图标边条双轨共存 |
| **Q2** | 左栏「批处理（`BatchOps`）」是否继续保留为独立左停靠面板，还是完全合并进动作栏 `[整理与批处理 ▾]`？ | **推荐：双入口保留但去重**——动作栏 `[整理 ▾]` 提供快捷弹窗入口，左活动轨中段仍保留 `批处理` 面板入口（兼顾筛选安全门可视化解锁与 `batch_ops_smoke` 兼容） | 完全移除左栏 `BatchOps` 面板，将筛选安全门嵌入弹窗内 |
| **Q3** | 预览态（`ViewMode::Preview`）下的底部胶片条（`filmstrip.rs`，`80px`）保持现状内嵌还是迁入 `BottomDock`？ | **推荐：胶片条保留在预览画布底部内嵌（维持 `F6` / 关灯遮罩现行手感）**，`BottomDock` 专供声纹频谱台、任务日志及第三方宽幅插件面板 | 将胶片条也作为 `BottomDock` 的一个页签统一管理 |
| **Q4** | 本次改造与 [ADR 0012](0012-plugin-system.md) 的先后施工顺序？ | **推荐：先落地本 ADR（Step A → B → C）把五区壳体改到位，紧接着在干净的新壳体上落地 ADR 0012 Phase 1–2**，避免插件挂载代码写完返工 | 与 ADR 0012 Phase 1 混合在同一次重构中并行推进 |
