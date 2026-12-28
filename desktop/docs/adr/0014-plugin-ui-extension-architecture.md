# 0014 — 插件 UI 注册点扩展与宿主 AI 界面解耦架构

## 状态

Phase 1、Phase 2 与 Phase 3 已全部落地并验收通过（2026-12-18：12 处宿主 AI 入口门控、4 类动作组、`ui.popover`/`ui.settings_page`/`ui.status_widget`、布尔条件求值器、动态 `ActionPresentation`、`7` 类 `UiNode` IR、`4` 类受控 `HostEffect`、全双工多路复用 `HostClient`，以及无权重外部识别工作台插件 `pitta.recognition.workbench` 拆分与宿主硬编码识别 UI 清理均已完成，全部单测、Go 打包测试与无头 GPUI 冒烟测试均已通过）。

- **衔接**：沿用 [ADR 0001](0001-layered-crates.md) 单向 crate DAG、[ADR 0012](0012-plugin-system.md) 微内核与声明式 `UiNode` IR 体系、[ADR 0013](0013-scalable-workspace-shell.md) 五区可扩展工作区壳体，以及 [GUI 设计手册](../gui-design-manual.md) 视觉规范（`0.5px` 发丝边框、三档字号 `14/13/12px`、零中点分隔符、双区色彩校准、`1366×768` 零水平溢出）。

---

## 背景与问题诊断

当前 Pitta 已完成 12 个业务插件的外置化与进程化（`ui.center_view`、`ui.tool_window`、`ui.inspector_section`、`ui.smart_filter` 与部分 `ActionGroupId`），但 **AI 识别与增强界面仍与宿主 `photo-ui` 高度耦合**，存在两类问题：

1. **未安装识别插件时仍暴露 AI 入口**：顶栏与动作栏刻意保留 `AI 识别` 占位按钮并引导跳转插件市场；筛选栏、左栏快捷视图、左活动轨、右工具轨、信息栏、调色 AI 降噪、预览底部 HUD、右键菜单、命令面板、状态栏与偏好设置共 12 处硬编码 AI UI 在空插件态下依然渲染，破坏了「纯看图/选片/暗房微内核」产品口径。
2. **注册点表达能力不足，无法承接复杂工作流 UI**：
   - `ActionGroupId` 缺顶栏主操作区、活动轨底栏、预览 HUD、状态栏插槽；
   - `ActionDecl` 缺图标、变体、`split_button`、插入锚点 `anchor`、`visible_when` 与运行时动态文案/角标；
   - 缺少 `ui.popover`（顶栏浮层）、`ui.settings_page`（并入偏好设置一级导航）、`ui.status_widget`（状态栏芯片）三大挂载点；
   - `UiNode` 缺 `Segmented`、`Combobox`、`Tabs`、`Grid`、`Card`、`Table`、`EmptyState` 等高频控件；
   - 插件侧 `HostClient` 当前为单线程阻塞读写模型，UI 槽位若承载高频交互易触发宿主 200ms UI 熔断。

---

## 核心架构原则

1. **宿主只提供微内核与命名槽位**：宿主核心仅保留通用影像能力（目录浏览、缩略图、网格/预览/幻灯片/对比、裁切与基础调色、评分/旗标/色标/通用关键词、存储卡导入、基础导出、插件管理、通用偏好设置）。
2. **「无提供者即零界面」铁律**：未启用对应能力插件时，主界面彻底不渲染相关按钮、浮层、快捷视图、筛选芯片、右键菜单项、命令面板条目、占位卡片与偏好设置页；插件安装入口收敛于左活动轨「插件管理」（`Ctrl+Shift+X`）。
3. **历史存量识别结果采用只读降级展示（选项 A）**：禁用 AI 识别插件后，若照片库中已有历史识别的物种名，右栏信息面板仅展示只读「物种标注」名称与学名（不渲染状态芯片、不可点击、无修正/校核/检测框按钮）；未识别照片整节隐藏。
4. **能力提供者与工作流 UI 解耦（对标 IntelliJ Platform）**：底层模型插件（`pitta.detector.*`、`pitta.classifier.*`）仅声明 `recognize.*` 扩展点与模型参数；上层工作台插件消费 `recognize.*` 能力，统一向注册点贡献主按钮、浮层、校核面板与设置页，避免每安装一个模型重复出现一个主按钮。
5. **宿主握画笔，插件出声明**：延续独立进程 + JSON-RPC + 声明式 `UiNode` IR 路线，不暴露 GPUI Rust ABI，由宿主统一保证主题一致、键盘焦点、`0.5px` 边框与 `1366×768` 零溢出。

---

## Phase 1：清理宿主 12 处硬编码 AI UI（本轮落地）

所有显隐判定均从 `EffectiveCapabilities` 派生：
- `has_any_recognition = caps.has_any_recognition`
- `has_visual_embedder = !caps.bindings_for(ExtensionPointId::RecognizeVisualEmbedder).is_empty()`
- `has_quality_scorer = caps.has_point(ExtensionPointId::CullQualityScorer)`
- `has_aves_or_tagger = caps.has_aves_capability || caps.has_image_taggers`

### 1.1 清理范围清单

| # | 源码位置 | 耦合界面元素 | 改造后门控与行为 |
|---|---|---|---|
| 1 | `views/header.rs` | `header-recognize-all` 占位按钮 + `recognize-options-popover` | 仅 `has_any_recognition \|\| state.is_recognizing` 时渲染；删除跳市场占位按钮 |
| 2 | `views/header.rs` | 导入下拉菜单内 `header-import-item-quick-id`（「快速识图…」） | 仅 `has_any_recognition` 时渲染 |
| 3 | `views/filter_bar.rs` | 动作栏 Row 2 `act-recognize` 及其右侧分隔线 | 仅 `has_any_recognition \|\| is_recognizing` 时渲染；隐藏时 `core_w` 宽度预算同步扣除 `rec_w` |
| 4 | `views/filter_bar.rs` | 搜索占位文本、Row 1 `triage-review`/`triage-unrecognized`、高级筛选 `识别`/`物种`/`画质` | 占位按能力动态化（无识别为 `"文件名/关键词"`）；`待复核`/`未识别`/`识别`/`物种` 按 `has_any_recognition` 隐藏；`画质` 按 `has_quality_scorer` 隐藏并联动隐藏相邻分隔竖线 |
| 5 | `views/activity_rail.rs` | 左活动轨底段 `rail-quick-id` | 仅 `has_any_recognition` 时渲染 |
| 6 | `views/left_panel.rs` | 左栏快捷视图 `left-smart-view-review`（「待复核」） | 仅 `has_any_recognition` 时加入 |
| 7 | `views/tool_stripe.rs` / `views/dock_panels.rs` | 右工具轨 `stripe-right-review`（「校核」） | 仅 `has_any_recognition` 时渲染；`DockPanel::SubjectReview` 在无识别能力时自动降级渲染 `Info` |
| 8 | `views/right_panel/info.rs` | `render_recognition_section` 与 `BIRDING_QUICK_KEYWORDS` | 无识别能力时按选项 A 只读展示已有物种或整节隐藏；观鸟快捷标签按 `has_aves_or_tagger` 隐藏 |
| 9 | `views/right_panel/adjustments.rs` | `adjust-denoise-section` 无插件占位卡片 | `denoiser_bindings.is_empty()` 返回 `None`，与导出弹窗一致 |
| 10 | `views/preview.rs` | 底部 HUD `toggle-bbox`/`toggle-region`/`open-subject-review`/`hud-find-similar` 与媒体预览物种标注触发器 | HUD 识别项按 `has_any_recognition` 隐藏，`hud-find-similar` 按 `has_visual_embedder` 隐藏；非图片预览无识别能力时隐藏标注按钮并将物种芯片设为只读 |
| 11 | `model/context_menu.rs` / `state/app_state.rs` | 右键菜单 `Recognize`、`CorrectSpecies`、`FindSimilar` | 引入 `ContextMenuCapabilities`，无能力时不生成对应菜单项 |
| 12 | `views/status_bar.rs` / `model/command_palette.rs` / `views/dialogs/settings.rs` | 状态栏 `status-review-queue` 与识别地区芯片；命令面板识别条目；设置页 `识别` Tab 与快捷键页识别条目 | 统一按 `has_any_recognition` 隐藏；`settings.rs` 改为动态计算页面索引，避免隐藏页面后偏移错位 |

### 1.2 插件禁用时的状态复位与键盘守卫

1. **`rescan_plugins` 状态复位**：当 `!caps.has_any_recognition` 时，立即关闭 `recognize_popover_open`、`show_bbox`、退出 `region_select`，关闭 `ActiveDialog::QuickIdentify`/`SpeciesCorrect`，将 `settings_tab == SettingsTab::Recognition` 回退到 `General`，清空 `recognition_filter` 与 `species_filter` 并重建管线。
2. **动作监听器守卫（`app.rs`）**：`RecognizeSelected`、`RecognizeAllUnrecognized`、`ReRecognizeAll`、`ToggleBbox`、`OpenSpeciesCorrect`、`ToggleRegionSelect`、`ActivateRightReview`、`OpenSubjectReview`、`OpenQuickIdentify`、`PasteQuickIdentify` 在无 `has_any_recognition` 时静默返回；`FindSimilar`、`ExtractEmbeddings`、`ToggleSemanticBar` 在无 `RecognizeVisualEmbedder` 时静默返回。

---

## Phase 2：IDEA 风格注册点、动态 Action 与自定义界面体系

### 2.1 Action System 升级（`ActionGroupId` 与 `ActionDecl`）

新增 4 个标准动作组，覆盖工作区全部可见入口：

| `ActionGroupId` | 状态 | 宿主位置 | 支持形态 | 窄屏 (`1366×768`) 约束 |
|---|---|---|---|---|
| `HeaderPrimaryToolbar` | 新增 | 顶栏右侧主区（`导入▾` 左侧） | `button` / `split_button` / `popover` | 最多直出 2 项，超限折入顶栏 `⋯` |
| `HeaderImportMenu` | 现有 | 顶栏 `导入▾` 下拉菜单 | `menu_item` | 按 `anchor` / `priority` 排序 |
| `ActivityRailBottom` | 新增 | 左活动轨底段（`插件管理` 上方） | `icon_button` (`28×28px`) | 最多直出 3 项，超限折入 `⋯` |
| `GridActionBar` | 现有 | 网格 Row 2 动作栏 | `button` / `split_button` / `menu_group` | 接入 `partition_overflow_items` 宽度预算 |
| `GridCullMenu` / `GridOrganizeMenu` / `ImportExportMenu` / `GridOverflow` | 现有 | 网格领域分组菜单与溢出桶 | `menu_item` | 组内零项自动隐藏所属菜单按钮 |
| `PreviewBottomHud` | 新增 | 预览底部 HUD | `icon_toggle` / `pill_button` | 最多直出 4 项，超限折入 HUD `⋯` |
| `PhotoContextMenu` | 现有 | 照片/媒体右键菜单 | `menu_item` | 自适应内容高度，超出视口才滚动 |
| `CommandPalette` | 现有 | 全局命令面板 (`Ctrl+K`) | `command` | 自动参与中文/拼音/快捷键检索 |
| `StatusBarRight` | 新增 | 状态栏右段（任务中心左侧） | `chip` | 单项最大宽 `120px`，高锁定 `18px` |

`ActionDecl` 在 `schema = 1` 下全部以 `#[serde(default)]` 向后兼容扩展：

| 字段 | 类型 | 说明 |
|---|---|---|
| `icon` | `Option<String>` | 宿主 `IconName` 映射名（缺失时回退 `Blocks`） |
| `variant` | `Option<String>` | `primary` / `secondary` / `ghost` / `danger` |
| `kind` | `Option<String>` | `button`（默认）/ `split_button` / `popover` / `toggle` |
| `popover_slot` | `Option<String>` | `split_button`/`popover` 关联的 `ui.popover` 槽位 ID |
| `anchor` | `Option<String>` | `first` / `last` / `before:<id>` / `after:<id>` |
| `visible_when` | `Option<String>` | 显隐条件表达式，不满足时不渲染 |
| `enable_when` | `Option<String>` | 可用条件表达式，不满足时置灰（兼容旧 `when` 别名） |
| `dynamic_presentation` | `bool` | 是否启用运行时 `ui.action_presentations` 动态文案与角标 |

### 2.2 条件表达式与动态 Presentation（对标 `AnAction.update`）

1. **轻量布尔表达式求值器**（主线程零 IPC，支持 `&&` / `||` / `!` / `()`）：
   - **上下文原子**：`has_dir`、`writable_dir`、`has_items`、`has_selection`、`single_selection`、`multi_selection`、`view_grid`、`view_preview`、`is_image`、`is_video`、`is_audio`、`has_active_filters`、`has_unrecognized`、`has_review_items`、`is_recognizing`。
   - **能力原子**：`has_extension:<point>`（支持前缀通配如 `has_extension:recognize.*`）、`has_plugin:<id>`。
2. **动态 Action Presentation**：
   - 新增插件方法 `ui.action_presentations`（批量返回 `visible`、`enabled`、`disabled_reason`、`label`、`tooltip`、`badge_text`、`badge_tone`、`checked`、`busy`）与插件主动推送通知 `host.ui.update_actions`。
   - 仅当 `context_fingerprint` 变更时异步拉取并写入 `UI_CACHE.action_presentations`；GPUI 渲染帧只读内存缓存，0ms 阻塞。

### 2.3 界面扩展点补齐

| 扩展点 ID | 变更 | 宿主挂载与契约 |
|---|---|---|
| `ui.popover` | 新增 | 附着 `split_button`/`popover` 动作；声明 `slot_id`、`width`（`240–360px`）、`anchor`；点击外部/Esc 关闭；内部渲染 `UiNode` |
| `ui.settings_page` | 新增 | 直接并入偏好设置弹窗左侧导航树；声明 `slot_id`、`title`、`icon`、`order`、`visible_when`；支持 `driver = "declarative_schema"`（复用 `settings_schema`）与 `driver = "process"`（自定义 `UiNode`） |
| `ui.status_widget` | 新增 | 挂载至状态栏中段/右段；渲染紧凑 `18px` 胶囊，支持 `command`/`popover_slot` |
| `ui.center_view` | 补全 | 增加 `visible_when` |
| `ui.tool_window` | 补全 | 增加 `visible_when` 与动态角标 `badge`；隔离底部插件面板与 `TaskConsole` 抢占 |
| `ui.inspector_section` | 补全 | 增加 `visible_when`、`order` 与标题右侧状态徽标 |
| `ui.smart_filter` | 补全 | 除静态 `tag_key` 外支持 `predicate`（`recognition_status` / `lifer` / `protected`）与 `process` 动态计数/过滤 |
| `ui.canvas_overlay` | 补全 | 接通 `SetPreviewOverlay`（主体框绘制、点击选中、右键菜单动作） |

### 2.4 `UiNode` IR、`HostEffect` 与 `UiContextSnapshot` 扩展

在现有 17 种 `UiNode` 基础上新增 7 种高频控件（均受 `BORDER_WIDTH` `0.5px`、`14/13/12px` 字号与主题令牌约束）：

| 新增 `UiNode` | 核心字段 | 触发 `UiEvent` | 典型场景 |
|---|---|---|---|
| `Segmented` | `id, value, options: Vec<SelectOption>` | `SelectChanged` | 识别模式切换（自动 / 仅鸟类 / 全物种） |
| `Combobox` | `id, label, value, placeholder, search_placeholder, options, clearable` | `SelectChanged` / `SearchChanged` | 国家/省份联动搜索、物种名录检索 |
| `Tabs` | `id, active, tabs: Vec<TabItem>` | `TabChanged` | 复杂设置页、工具面板分页 |
| `Grid` | `columns: u8, gap: Spacing, children` | 透传子事件 | 多列候选物种卡、缩略图网格 |
| `Card` | `id, title, subtitle, badges, clickable_action, active, children` | `Click` | 物种信息卡、模型状态卡、候选物种项 |
| `Table` | `id, columns, rows, empty_text, selectable` | `RowClick` | 批量结果表、校核队列、记录对账 |
| `EmptyState` | `icon, title, description, action: Option<Button>` | 按钮 `Click` | 空校核队列、快速识图拖拽引导 |

新增 4 种受控 `HostEffect`（经 `PermissionGuard` 校验）：
- `ClosePopover`：确认后关闭当前浮层；
- `UpdateActions { presentations }`：事件响应时同步更新关联按钮文案与角标；
- `SetSetting { key, value }`：写回插件设置并落盘；
- `RunHostAction { action_id, args }`：触发白名单内的宿主通用能力（`filter.set`、`dialog.pick_files`、`pipeline.recognize`）。

`UiContextSnapshot` 同步补充聚合字段：`view_mode`、`total_items`、`filtered_items`、`unrecognized_count`、`review_count`、`has_active_filters`、`enabled_points`。

### 2.5 运行时前置加固

1. **`HostClient` 全双工异步多路复用**：`photo-plugin/src/transport.rs` 拆分独立读线程、写锁队列与 `id -> channel` 响应路由，确保插件内长耗时推理/IO 不阻塞 `ui.render` / `ui.action_presentations` / `ui.event`，消除 200ms UI 熔断永久锁死。
2. **按 `plugin_id` 统一进程池**：同一插件的 UI 槽位、动态动作与业务调用复用同一个 `ProcessClient`，并支持 `host.ui.update_actions` / `host.ui.invalidate_slot` 服务端推送通知。

---

## Phase 3 已落地：`pitta.recognition.workbench` 插件化与宿主 UI 彻底解耦

Phase 3 已完成无权重轻量外部进程插件 `external-plugins/pitta.recognition.workbench`（随 `bird` / `full` 发行档与 `bundle.birding` / `bundle.all-species` / `bundle.full-synergy` 套装装配）落地，并从宿主 `photo-ui` 移除全部硬编码 AI 识别界面视图：

1. **工作台 7 槽位 + 17 项能力门控动作**：
   - `ui.popover`（`recognize_options`）挂载顶栏「AI 识别」拆分按钮与状态栏微件；
   - `ui.tool_window`（`placement = "right"`，`subject_review`）挂载右栏「校核」工具窗，动态上报待复核角标并在集群展开时提供裁片缩略墙；
   - `ui.inspector_section`（`recognition_card`，`order = 10`）挂载右栏「信息」面板物种卡片；
   - `ui.settings_page`（`recognition_settings`）提供「AI 识别」偏好设置页；
   - `ui.status_widget`（`recognition_status`）呈现常驻模型预估内存与地区摘要；
   - 2 项声明式 `ui.smart_filter`（`driver = "declarative_json"`：`needs_review` / `unrecognized`）；
   - 17 项 `[[actions]]` 覆盖 `HeaderPrimaryToolbar`、`HeaderImportMenu`、`GridActionBar`、`ActivityRailBottom`、`PreviewBottomHud`、`PhotoContextMenu`、`CommandPalette` 与 `StatusBarRight`，`quick_identify` / `species_correct` 通过通用 `HostEffect::OpenDialog` 启动插件模态窗。
2. **新增宿主 RPC 服务与 `UiContextSnapshot` 扩展**：
   - `photo-plugin` + `photo-ui` 新增 `host.recognition.state`、`host.recognition.set_config`、`host.recognition.subject_crop`、`host.recognition.mutate_subject`、`host.recognition.quick_identify`（纯内存一次性识图，不写入库）及 `host.catalog.search`（均受 `PermissionGuard` 权限校验）；
   - `UiContextSnapshot` 增补 `is_recognizing`、`selected_subject_index`、`show_bbox`、`region_select`、`similarity_active`、`review_panel_open`、`review_subject_count`、`active_filter_recognition`。
3. **宿主壳体零硬编码 ID 与选项 A 只读降级**：
   - 删除 `views/right_panel/subject_review.rs`、`views/dialogs/{quick_identify_dialog,species_correct_dialog}.rs`、`state/quick_identify_session.rs` 以及 `DockPanelKind::SubjectReview`、`SettingsTab::Recognition`、`ActiveDialog::{QuickIdentify, SpeciesCorrect}`；
   - 快捷键（`Shift+R`、`Alt+R`、`Shift+K`、`Ctrl+Shift+Q`、`Ctrl+V`、`/`）通过扩展点与 `command` 能力查找通用路由（零硬编码插件 ID），`SubjectReview` 键位上下文继续严格隔离 `1-5` 不误触评分；
   - **选项 A（历史物种只读降级）**：当未启用贡献 `recognition_card` 的插件且照片存在历史 `taxon_name` 时，右栏「信息」自动降级展示只读 `#info-recognition-readonly` 卡片（无按钮与交互芯片）。

---

## 验证策略

- **Phase 1 验收**：
  1. `cargo check --workspace --all-targets -j 2` 0 warning；
  2. `cargo test -p photo-plugin --lib` 与 `cargo test -p photo-ui --lib` 全通过（含新增右键菜单与命令面板能力门控单测）；
  3. 无头冒烟（`workspace_shell_smoke`、`context_menu_smoke`、`review_smoke`、`adjust_smoke`）验证无识别插件态下 UI 入口 100% 不可见、`1366×768` 零溢出，以及动态加载识别插件后恢复可见、卸载后再次消失的热切换闭环。
- **Phase 2 验收**：`photo-plugin`（84 passed）与 `photo-ui`（320 passed）全通过（覆盖 `ActionDecl` 扩展、锚点排序、布尔条件求值器、`7` 种 `UiNode` / `HostEffect` 往返、`HostClient` 全双工并发不阻塞 `ui.render`、`ActionPresentation` 推送/缓存），`plugin_ui_ext_smoke` 与既有无头冒烟在 `1366×768` 下全项通过。
- **Phase 3 验收**：`external-plugins`（含 `photo-plugin-recognition-workbench`）、`tools/pitta-pack`（含 `pitta.recognition.workbench` 打包与 `bird`/`full` 预装）、`photo-plugin`/`photo-engine`/`photo-ui` 全量单测，以及 `workspace_shell_smoke`、`context_menu_smoke`、`review_smoke`、`plugins_smoke`、`plugin_ui_ext_smoke`、`adjust_smoke`、`lease_smoke`、`crop_smoke` 共 8 项无头 GPUI 冒烟（`1366×768`）全项通过。
