# nsh 全量迁移对等验收与性能报告

> 日期：2026-12-22。对应架构决策：[ADR 0015](adr/0015-nsh-full-migration.md)。
> 验证基线：`nsh 0.10.1 (b799cb0)`，Rust 1.100.1，`CARGO_TARGET_DIR=.scratch/target-verify`。
> 结论：Phase 0 至 Phase 5 全部验证通过：15 个 GPUI 冒烟迁入 10 个 `smoke-*.test.tsx` 合计 **55/55 通过**（期间捕获并修复 7 个真实生产缺陷与 1 个并发队列竞态），Linux `nsh package` 实测出包 `Pitta/Pitta` 43M（stripped）、`Pitta.tar.gz` 19M；剩余 29 个延后键位动作与 OS 剪贴板图片原字节人工验收项见下文。

## 1. 功能对等清单（`photo-ui` vs `desktop/nsh`）

| 模块 | GPUI 旧实现（`photo-ui`） | nsh 新实现（`desktop/nsh`） | 状态 |
|---|---|---|---|
| 五区壳体 | 标题栏、顶栏、左活动轨、右工具轨、三向停靠区、筛选栏、动作栏、状态栏、命令面板、任务中心 | `src/shell/Shell.tsx`、`src/shell/zones/*`、`DockArea` 布局经 `Storage` 持久化 | 对等 |
| 视口零溢出 | 1366×768 双栏全开零横向溢出 | 1366×768 与 1024×600 无裁剪无越界（`shell.test.tsx` 布局断言） | 对等 |
| 网格视图 | 虚拟滚动、缩略图、选中与多选、键盘导航 | `src/shell/views/GridView.tsx`（List 多列虚拟化，`SelectSingle` / `ToggleSelect` / `SelectRange`） | 对等 |
| 预览视图 | 缩放平移、1:1 换源、对比、胶片条 | `src/shell/views/PreviewView.tsx` + `previewState.ts` + `pitta-gpu` `PreviewViewport` | 对等 |
| 名录与地图视图 | 物种名录、GPS 足迹散点图 | `SpeciesView.tsx`（`StateApi.species()`）、`MapView.tsx`（`StateApi.footprint()`），各自订阅状态事件 | 对等 |
| 裁切遮罩 | 8 手柄、参考线、拉直、锁定比例、旋转翻转 | `CropOverlay.tsx` + `cropMath.ts`（`CROP_HANDLES`: `nw`/`n`/`ne`/`e`/`se`/`s`/`sw`/`w`，拉直 `-45..45`，提交/取消/重置） | 对等 |
| 调整与直方图 | 参数滑杆、去抖烘焙、单字段/全部重置、直方图 | `AdjustPanel.tsx`（7 字段滑杆、350ms 去抖 `SetAdjustField`、单字段/全部重置、直方图显示） | 对等 |
| 对话框 | 设置、导入、导出、重命名、删除确认、批量确认、插件管理、插件回收站确认、插件模态窗 | `src/shell/dialogs/DialogHost.tsx` 托管全部 9 个对话框；打开时键位上下文收敛至 `Global` | 对等 |
| 右键菜单 | 上下文菜单、禁用态 skipping、多选不塌缩 | `src/shell/zones/ContextMenu.tsx` + `shell().contextMenu` + `RunContextMenuItem` | 对等 |
| 键位与动作 | 138 条键位、116 个动作、8 个上下文 | `src/shell/keymap/*` 手动分发器（规避 nsh 0.10.1 `ActionKeymap` 无 `context` 限制）：138 条键位、116 个动作已注册，87 个接真实处理器，29 个延后（见 §1.1） | 部分对等（29 延后） |
| 任务板与历史 | 后台任务进度、日志、历史记录 | `pitta-tasks/src/board.rs`（`HISTORY_LIMIT = 100`，`VecDeque` 最新在前）+ `TaskApi.history()` + `ConsolePanel.tsx` | 对等 |
| 引擎文件操作 | 删除到回收站、复制、移动、重命名、导入、导出、设置保存 | `pitta-tasks` + `pitta-state` 后台任务经 commit 队列由引擎线程落地并登记撤销日志（`DeleteSelected`、`BatchCopy`、`BatchMove`、`RenameFiles`、`ImportFolder`、`ExportFolder`、`SetSetting`） | 对等 |
| 官方插件 | 19 个官方插件（`photo-plugins` + `external-plugins`） | 4 个纯扩展包 + 1 个 10 插件协同适配扩展包（5 个签名 `.nshpkg`）+ 5 个保留进程插件（见 §1.2） | 对等 |
| 插件 UI 渲染器 | `plugin_ui.rs`（6,088 行）24 种 `UiNode` + 熔断降级 | `src/shell/plugins/UiNodeRenderer.tsx`（1,096 行）完整覆盖 24 种节点 + `CircuitBreakerCard` + `hostApi.ts` 权限与条件求值 | 对等 |
| 插件打包与签名 | `tools/pitta-pack` schema 1 | `tools/pitta-pack` schema 2（支持 `extension_id`、`extension_package`、`nsh_api`、`worker_mode`）+ `extension` / `verify` 子命令产出并校验签名 `.nshpkg` 与 `.manifest.json` | 对等 |
| 回归网 | 剪贴板原字节、批量安全门、递归扫描记忆、可移动设备跳过 RAW | 后三项均已落入代码与自动化测试；OS 剪贴板图片原字节受无界面测试边界限制（见 §1.3） | 3/4 自动化 + 1 人工 |

### 1.1 键位动作明细（138 绑定 / 116 动作）

- **已接真实处理器（87）**：
  - `STATE_COMMANDS`（75）：导航/视图（12）、评分/旗标/色标（14）、选择/撤销/调整（9）、叠加层/主题（6）、裁切/旋转/翻转（14）、群鸟校核台（12）、对话框与插件入口（8）。
  - `RUNTIME_COMMAND_ACTIONS`（4）：`ToggleLightsOut`、`ToggleView`、`OpenDirectory`、`Rescan`。
  - `UI_ACTIONS`（8）：`OpenCommandPalette`、`ToggleTaskCenter`、`ToggleLeftPanel`、`ToggleRightPanel`、`ToggleBottomPanel`、`ActivateRightInfo`、`ActivateRightAdjust`、`ActivateRightReview`。
- **延后动作（29，当前注册为空处理器，见 `desktop/nsh/src/shell/keymap/handlers.ts`）**：
  - AI 识别、标签与语义检索（9）：`RunImageTaggers`、`RecognizeSelected`、`RecognizeAllUnrecognized`、`ReRecognizeAll`、`ToggleRegionSelect`、`CenterSubject`、`FindSimilar`、`ExtractEmbeddings`、`ToggleSemanticBar`
  - 快速识图弹窗内交互（7）：`PasteQuickIdentify`、`QuickIdentifyPickFile`、`QuickIdentifyToggleBbox`、`QuickIdentifyZoomIn`、`QuickIdentifyZoomOut`、`QuickIdentifyZoomReset`、`QuickIdentifyCenterSubject`
  - 导入弹窗与可移动设备（10）：`ImportSubmit`、`ImportTogglePreview`、`ImportInvertSelection`、`ImportSelectPrev`、`ImportSelectNext`、`ImportSelectUp`、`ImportSelectDown`、`StartCopy`、`CancelCopy`、`RefreshRemovableDrives`
  - 剪贴板原图与壳体辅助（3）：`CopyImage`、`FocusSearch`、`ReviewOpenCatalogSearch`

### 1.2 官方 19 插件形态划分

| 类别 | 数量 | 扩展包 / 列表 |
|---|---:|---|
| 独立扩展包（TSX） | 4 | `com.pitta.ext.recognition-workbench`（`pitta.recognition.workbench`）、`com.pitta.ext.multimodal-media`（`pitta.bundled.multimodal-media`）、`com.pitta.ext.birding-atlas`（`pitta.bundled.birding-atlas`）、`com.pitta.ext.footprint-map`（`pitta.bundled.footprint-map`） |
| 扩展包 + Rust Worker 协同 | 10 | 聚合于 `com.pitta.ext.official-workers`：`archive-ingest`、`birding-records`、`export-studio`、`xmp-interop`、`duplicates`、`nest-sync`、`ebird-sync`、`birdreport-sync`、`smart-cull`、`bird-pose-tagger`（均对应 `pitta.bundled.*`） |
| 保留进程插件（推理/增强） | 5 | `pitta.detector.general`、`pitta.detector.bird`、`pitta.classifier.bioclip25`、`pitta.classifier.birdtrace`、`pitta.enhance.scunet-psnr`（导出在 `PROCESS_ONLY_PLUGINS`） |

宿主 `desktop/nsh/nsh.json` 的 `extensions.api` 为 `"1.0"`，`extensions.roots` 已登记正式根公钥 `IljpCR8NFw6qlUXNEKYGc6Af0610/Ol3JSIFe+9og14=`（root ID `ad6de70c425d2d64`，release key `5c178a2181cf33e8`）；`desktop/` 与 `tools/` 下零 `.secret` 文件。

### 1.3 回归网与无界面测试边界

- **批量安全门**：`BatchConfirmDialog.tsx` 按 `hasActiveFilter` 区分作用范围（筛选结果 vs 已选），空模板拒提、删除确认前不落盘。
- **递归扫描记忆**：`pitta-state` 维护 `scan_recursive` 与 `app_config.include_subdirectories`（设置键 `recursive_scan`），F5 重扫保持记忆。
- **可移动设备跳过 RAW**：`pitta-state` 维护 `scan_skip_raw` / `scan_skip_raw_reason` 与 `app_config.skip_raw_on_removable`（设置键 `skip_raw_on_removable`），`pitta-tasks/src/scan.rs` 执行 `skip_raw` 过滤。
- **24 种 `UiNode` 全覆盖**：`v_stack`、`h_stack`、`section`、`scroll_area`、`split`、`divider`、`text`、`key_value`、`badge`、`progress`、`list`、`image`、`button`、`toggle`、`select`、`slider`、`text_input`、`segmented`、`combobox`、`tabs`、`grid`、`card`、`table`、`empty_state`。
- **明确边界（不纳入自动化测试）**：nsh 无界面测试不加载真实图片、不运行 GPU 渲染器，且**不覆盖 OS 剪贴板图片原字节路径**（对应 `CopyImage` 与 `PasteQuickIdentify` 的系统剪贴板二进制保真）。该项需在 Phase 6 切换前于真实桌面会话（GTK 4 / AppKit / Win32）人工验收。

## 2. 15 个 GPUI 冒烟 → nsh 无界面测试对照表

15 个 `desktop/crates/photo-ui/examples/*_smoke.rs` 映射为 10 个 `desktop/nsh/smoke-*.test.tsx`（6 个 `smoke-core` **33/33** + 4 个 `smoke-plugins-rescan` **22/22** = **55/55 passed**）：

| # | GPUI 冒烟示例 | 目标 nsh 测试文件 | 分组 | 实测结果 | 覆盖要点 |
|---:|---|---|---|---|---|
| 1 | `workspace_shell_smoke.rs` | `smoke-workspace-shell.test.tsx` | `smoke-core` | 7/7（15.8 s） | 1366×768 零横向溢出、左/右/底栏开合不挤压、命令面板、任务中心、熄灯循环 |
| 2 | `adjust_smoke.rs` | `smoke-adjust.test.tsx` | `smoke-core` | 6/6（873 ms） | 初始归零、0.3 EV 步进、350ms 去抖 `SetAdjustField`、单字段/全部重置、直方图 |
| 3 | `crop_smoke.rs` | `smoke-crop.test.tsx` | `smoke-core` | 5/5（581 ms） | 8 手柄边界钳制、拉直 `-45..45`、参考线/比例锁、旋转 90°/翻转、提交/取消/重置 |
| 4 | `context_menu_smoke.rs` | `smoke-context-menu.test.tsx` | `smoke-core` | 4/4（1.6 s） | 网格/预览禁用态、上下键跳过禁用不回绕、Esc 关闭、多选批量范围不塌缩 |
| 5 | `lease_smoke.rs` | `smoke-lease-batch.test.tsx` | `smoke-core` | 6/6（5.6 s） | 根级键位与按钮分发不丢动作、不双租约 |
| 6 | `batch_ops_smoke.rs` | `smoke-lease-batch.test.tsx` | `smoke-core` | 同上 | 批量安全门锁定/解锁/重锁、删除二次确认、空模板拒提、复制/移动/重命名 + 撤销 |
| 7 | `import_smoke.rs` | `smoke-import-export.test.tsx` | `smoke-core` | 5/5（8.1 s） | 导入弹窗校验、非法路径/模板拒提、`ImportFolder` 载荷派发 |
| 8 | `export_smoke.rs` | `smoke-import-export.test.tsx` | `smoke-core` | 同上 | 导出范围/格式/质量 `1..100`/长边 `64..16384`、`ExportFolder` 载荷派发 |
| 9 | `rescan_smoke.rs` | `smoke-rescan.test.tsx` | `smoke-plugins-rescan` | 6/6（14.2 s） | F5 递归记忆、删除文件重扫剔除、空顶层子目录回退、可移动设备 `skipRaw: true` |
| 10 | `review_smoke.rs` | `smoke-review.test.tsx` | `smoke-plugins-rescan` | 4/4（745 ms） | `SubjectReview` 键位隔离（1..5 走候选而非评分）、切主体/确认/两步删除/退出 |
| 11 | `plugins_smoke.rs` | `smoke-plugins.test.tsx` | `smoke-plugins-rescan` | 7/7（2.6 s） | 19 官方插件列表、扩展包/进程插件分区、启停「重启生效」提示 |
| 12 | `plugin_ui_ext_smoke.rs` | `smoke-plugins.test.tsx` | `smoke-plugins-rescan` | 同上 | 24 种 `UiNode`、条件求值、`CircuitBreakerCard` 熔断与重置、`PermissionGuard` |
| 13 | `duplicates_smoke.rs` | `smoke-worker-plugins.test.tsx` | `smoke-plugins-rescan` | 5/5（1.2 s） | `official-workers` 激活、`duplicates` 槽位与事件回传 |
| 14 | `smart_cull_smoke.rs` | `smoke-worker-plugins.test.tsx` | `smoke-plugins-rescan` | 同上 | `official-workers` 激活、`smart-cull` 槽位与宿主副作用 |
| 15 | `multimodal_smoke.rs` | `smoke-worker-plugins.test.tsx` | `smoke-plugins-rescan` | 同上 | `multimodal-media` 激活、`media_info` / `audio_spectrogram` 槽位 + 5 进程插件清单 |

### 2.1 Phase 5 冒烟捕获并修复的生产缺陷（7 缺陷 + 1 并发竞态）

| 编号 | 位置 | 缺陷与修复 |
|---:|---|---|
| 1 | `Shell.tsx:166` | `dockStyle` 含 `flex: 1` 覆盖 `DockArea` 固定像素宽度，折叠左栏时 `panel-info` 被拉宽 216px；已移除 `flex: 1` |
| 2 | `RenameDialog.tsx:40` + `tasks.rs` | `validateTemplate(template(), true)` 允许空白模板且 Rust `rename_selected` 未拦截；已改 `false` 并在后端拒提空模板 |
| 3 | `ExportDialog.tsx:45-86` | `validateFileName` 直接校验原始模板导致 `{seq:3}` 因 `:` 被拒；已新增 `sanitizeTemplatePlaceholders` 先替换占位符再校验 |
| 4 | `dialogs/common.tsx:88-115` | `OptionChips` 中 `selected` 在 `<Each>` 内静态求值，切走初始选项后无法切回；已改为响应式 getter `selected()` |
| 5 | `scan.rs` + `tasks.rs` | `start_scan` 与 `ScanOutput::apply` 未写回 `scan_recursive`/`scan_skip_raw`，导致 F5 重扫丢失记忆；已持久化两个标志 |
| 6 | `scan.rs` | 非递归扫描顶层为空且子目录含照片时缺少自动递归回退；已补 `scan_directory_recursive_with` 回退并置 `recursive = true` |
| 7 | `official-workers/src/index.tsx` | 向 `PluginApi.dispatchEvent` 发送 `{ kind: ... }` 而非 `UiEvent` 的 `{ type: "click", id: ... }`，触发解析失败与熔断；已全部修正并重签 `.nshpkg` |
| 8（竞态） | `ext/pitta-native/src/tasks.rs` | 全局 `OnceLock` `finish_queue()` 导致并发测试线程互偷 `FinishRequest`；已改为线程局部 `FINISH_QUEUE` |

> 另注（非阻塞）：`App.tsx:104` 的 `syncContext` 尚未在打开 `subject_review` 模态窗时自动压入 `"SubjectReview"`（当前单测直接验证 `keymapDispatcher` 隔离）；`LeftBatchPanel` 在 `panels/index.tsx` 仍为占位符，批量安全门交互态仅在 `pitta-state` Rust 层覆盖。

## 3. 性能与体积基线

### 3.1 Phase 0 运行时基线（ADR 0015 实测）

| 指标 | 实测值 | 备注 |
|---|---|---|
| 虚拟列表 5000 行 × 4 列滚动 | 首帧 ~1.1 s；p50 2.1–2.95 ms；p95 3.3–4.5 ms；42–92 fps | RSS 276–293 MB |
| 图片通路（8000×6000） | `rgba` 70 ms；绝对路径 / `file:` 204 ms；`data:` 219 ms | `blob:` 在纯 Rust 不可用 |
| GPU 预览（8000×6000） | 解码 344 ms；单帧编码 9–19 µs；连续平移 p50 18.3 ms / p95 26.3 ms（~55 fps） | RSS 257–335 MB；`pitta-gpu` 独立复测 p50 18.1 ms / p95 26.4 ms |
| Phase 0 release 二进制 | 69.5 MiB | 16 核冷构建 6 分 12 秒 |
| Phase 5 Linux `nsh package` 实测 | `Pitta/Pitta` **45,079,144 B（43M，stripped）**；`Pitta.tar.gz` **19,717,784 B（19M）** | 耗时 **393 s（6m33s）**；`App.tsx` 209.6 KB JS / 235.0 KB 字节码；SHA-256 `35d6efac53ea4e05ca3e307104c85610ae7c3ff857d1bf66e8462df184bee6a0`；`env -i ldd` **0 `not found`** |

### 3.2 当前代码与测试规模（Phase 4 验证态）

| 模块 / 工具 | 代码行数（`.rs`） | 检查 / 测试结果 | 耗时 |
|---|---:|---|---:|
| `pitta-model` | 8,624 | 147 passed, 0 failed | 0.01 s |
| `pitta-theme` | 3,185 | 40 + 3 passed, 0 failed | 0.02 s |
| `pitta-imaging` | 1,795 | 15 passed, 0 failed | 0.01 s |
| `pitta-state` | 5,838 | 43 passed, 0 failed | 0.01 s |
| `pitta-tasks` | 4,618 | 52 passed, 0 failed（Phase 4 为 50） | 0.13 s |
| `pitta-gpu` | 1,858 | 38 passed, 0 failed | 0.00 s |
| `pitta-native`（`ext/pitta-native`） | 6,615 | `nsh check` 162 ms；92 passed, 0 failed（Phase 4 为 90） | 0.22 s |
| `desktop/nsh`（TSX 应用） | — | `nsh check` 0 错误；既有 228 passed + Phase 5 新增 10 冒烟套 55 passed（修复后复跑 `shell` 4 / `dialogs` 22 / `extensions` 5 全过） | 46.1 s + 51.3 s |
| `desktop/nsh-kit`（设计套件） | — | `nsh check` 0 错误；60 passed, 0 failed | 1.8 s |
| `tools/pitta-pack`（Go） | — | `go vet ./...` 通过；`go test -v ./...` PASS | — |
| `cargo check -p photo-ui`（旧壳体） | — | 编译通过（未改动） | 0.57 s |
| 静态 UI 检查（`nsh` + `extensions-src`） | — | 0 问题（零 `·`、零 hex、字号 12/13/14、边框 0/0.5） | — |

### 3.3 5 个官方签名 `.nshpkg` 体积与校验

全部经 `nsh verify`（`root.pub` `ad6de70c425d2d64`，`release key` `5c178a2181cf33e8`，API `1.0`，宿主 `com.pitta.desktop`）：

| 扩展包 | 版本 | 字节数 | 人类可读 | SHA-256 |
|---|---|---:|---:|---|
| `com.pitta.ext.recognition-workbench.nshpkg` | 1.0.0 (build 1) | 88,732 | 87K | `06155e858160d0ae2717a4d634268c36f1f2c2eb8f032a387475ce6f5df9574e` |
| `com.pitta.ext.official-workers.nshpkg` | 1.0.0 (build 1) | 51,236 | 51K | `2553d6219b187244265217565bad6dc7a673a3f703ccffd068a721df304938a2` |
| `com.pitta.ext.footprint-map.nshpkg` | 0.2.0 (build 1) | 31,160 | 31K | `fc7f0b32bd8a24906fe60c14a6d612ce4c1bb56fb0c4656fb0f34da28b4029a5` |
| `com.pitta.ext.birding-atlas.nshpkg` | 0.2.0 (build 1) | 26,932 | 27K | `7604a621dac171fb2c2b3c7bcb7dd0cfe4af690509c13e711f5c0c6e213f75c0` |
| `com.pitta.ext.multimodal-media.nshpkg` | 0.2.0 (build 1) | 18,262 | 18K | `1a66e3c512cd18a5194c60c7f25307b697d65494c8acb0b7249abc15500c93c5` |
| **合计** | — | **216,322** | **~211K** | 全部 `0 assets, bytecode for this runtime` |

> 注：`com.pitta.ext.official-workers.nshpkg` 已在 Phase 5 修复 `UiEvent` 载荷后重签重验（JS 12.5 KB / 字节码 10.0 KB）。另 `desktop/nsh/extensions/hello.nshpkg`（5.3K）为 Phase 0 遗留验证包，`nsh package` 当前会连同放入 `Pitta/nsh/assets/extensions/`，Phase 6 清理时一并移除。

## 4. 三平台打包状态

| 平台 | 打包入口 | 本机状态 | 备注 |
|---|---|---|---|
| Linux | `desktop/scripts/package-nsh-linux.sh` | **实测通过**（393 s，43M stripped / 19M `.tar.gz`，`env -i ldd` 0 缺失） | 产出于 `.scratch/nsh-pkg-out/`：含 `Pitta/Pitta`、`Pitta.tar.gz` + `.sha256`、`.desktop`、`.metainfo.xml` 及 5 个 `com.pitta.ext.*.nshpkg`（另 `nsh package` 已内嵌至 `Pitta/nsh/assets/extensions/`）；带 `setup-env.sh` 时 10 个 libgst/libcups 取自 `~/local/nsh-deps/usr/lib64` |
| macOS | `.github/workflows/nsh-package.yml`（`macos-latest`） | 已配置 CI，需原生 runner 实跑 | `nsh package --target macos`，不支持 Linux 交叉打包 |
| Windows | `.github/workflows/nsh-package.yml`（`windows-latest`） | 已配置 CI，需原生 runner 实跑 | `nsh package --target windows`，不支持 Linux 交叉打包 |

## 5. Phase 6 切换与清理前检查清单

- [x] 核对 Wave 3A/3B 结果：10 个 `smoke-*.test.tsx` 全绿（55/55），Linux `nsh package` 实测产物体积与 `ldd` 依赖已回填至 §3.1 与 §4。
- [ ] 在真实桌面会话人工验收 OS 剪贴板图片原字节路径（`CopyImage`、`PasteQuickIdentify`）与 GPU 预览/缩放视觉观感。
- [ ] 逐项决策 29 个延后动作：按需补齐状态命令与 UI 入口，或明确标注延后至后续版本。
- [ ] **保护 12-18 存量未提交改动**：以下路径含非本次迁移的未提交改动，切换与清理前不得覆盖或误删：
  - `desktop/crates/photo-plugin/src/{lib.rs,ui_ir.rs}`
  - `desktop/crates/photo-ui/src/state/engine_ops/quick_identify.rs`
  - `desktop/crates/photo-ui/src/views/plugin_ui.rs`
  - `external-plugins/photo-plugin-{birdreport,footprint,recognition-workbench,studio,tools}/src/*.rs`
- [ ] 过渡期原则：nsh 应用成为默认发行物后，保留旧 GPUI 应用 **1 个版本**的并行过渡期；待用户确认后再删除 `desktop/crates/photo-ui`、`gpui-kit` 依赖及 15 个 `*_smoke.rs` 示例与 `hello.nshpkg`。
- [ ] 同步更新 `AGENTS.md`、GUI 设计手册，以及 ADR 0013 / 0014 的落地状态与 ADR 0015 状态字段。
- [ ] 在 GitHub 原生 runner 跑通 `.github/workflows/nsh-verify.yml` 与 `.github/workflows/nsh-package.yml`（macOS / Windows / Linux 三平台）。
