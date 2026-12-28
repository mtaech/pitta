# 0015 — 界面架构全量迁移到 Native Shell（nsh）

## 状态

提议（规划稿，2026-12-20；同日确认路线 B，宿主改为 TSX 入口应用）。承接 2026-12-20 的 gpui-shell 与 nsh 两份评估结论（存于 OpenViking 项目笔记），作为 [ADR 0013](0013-scalable-workspace-shell.md) 五区壳体与 [ADR 0014](0014-plugin-ui-extension-architecture.md) 插件 UI 体系的替代实现路径。

## 结论摘要

- **目标形态**：Pitta 界面改为一个 nsh 独立应用，采用 TSX 入口加 Rust 原生模块的混合形态。界面用 TSX 编写，引擎与像素密集视图留在 Rust，通过 `#[native_module]` 导出的模块、类与组件暴露给 TSX。应用带 QuickJS。
- **保留**：photo-domain、photo-engine、photo-recognize、photo-config、photo-inference、photo-inference-broker 六个 crate 不动。数据格式、缩略图缓存、识别管线、配置目录全部不变。
- **重写**：photo-ui 的 87755 行 GPUI 代码。其中状态、引擎桥与纯逻辑（39601 行）搬入 pitta-state、pitta-tasks 等框架无关 crate，视图与对话框（40120 行）改写为 TSX，主题、图片与入口（8034 行）按 nsh 主题 token 与 Rust 组件处理。
- **插件**：官方插件界面全部改为 nsh 扩展包（TSX）。扩展包不能携带 Rust，插件的计算逻辑保留在进程或并入宿主 crate。第三方插件保留进程与 JSON-RPC。
- **迁移方式**：新旧两个应用并行，共享 Rust 核心。对等验收通过后切换，再删除 photo-ui。
- **周期**：单人全职估算 24 到 30 周。Phase 0 的结论会显著影响后续估时。

## 背景与现状

### 现状规模（2026-12-20 实测）

| 部分 | 行数 | 性质 | 迁移处理 |
|---|---:|---|---|
| photo-ui/src/views（递归，含 dialogs 11655、right_panel 4001） | 40120 | GPUI 视图 | 改写为 TSX |
| photo-ui/src/state（递归，含 engine_ops 14893） | 31033 | 状态与引擎桥 | 搬进 Rust 扩展 crate |
| photo-ui/src/model | 8568 | 纯逻辑，无 GPUI 依赖 | 搬进 Rust 扩展 crate |
| photo-ui/src/theme | 3080 | 双区色彩与语义色 | 映射为 nsh 主题 token |
| photo-ui/src/image | 1757 | 解码与 LRU 缓存 | 保留在 Rust |
| photo-ui 根文件（app.rs、actions.rs、main.rs 等） | 3197 | 键位、动作分发、装配 | 改写为 TSX 与 nsh keymap |
| photo-plugin | 15359 | RPC 传输、UiNode IR、权限 | 传输与权限保留，IR 与宿主渲染器改写 |
| photo-plugins | 2319 | 插件注册 | 保留并适配 |
| photo-engine、photo-recognize、photo-domain、photo-config、photo-inference、photo-inference-broker | 70521 | 引擎与领域 | 不动 |
| external-plugins（12 个官方插件的 Rust 源码） | 49986 | 插件进程 | 逐个决定改扩展包或保留进程 |

另有 15 个无头 GPUI 冒烟示例、138 条键位与 116 个动作、约 24 种 UiNode 控件、6088 行的宿主插件界面渲染器。

### 为什么考虑 nsh

- nsh 用一个 Rust 引擎同时支持 TSX 与 Rust 组件，自带无样式基础组件、虚拟列表、停靠区、画布、GPU 视图、快捷键动作表与无界面测试。
- nsh 的扩展包与签名包机制覆盖插件的签名、吊销、回滚与灰度，比现有自研的 plugin.toml 加 pitta-pack 更完整。
- 现有 GPUI 视图层已经触及 ADR 0013 记录的结构上限，继续在 gpui-kit 上扩展的边际成本升高。
- nsh 与 gpui-kit 出自同一团队，GPUI 后端可直接嵌入 GPUI 应用，迁移路径存在。

## 目标与非目标

### 目标

1. 界面架构全量运行在 nsh 上，宿主不再依赖 gpui-kit。
2. 引擎、识别、数据库与配置保持 Rust 实现，通过类型化接口暴露给 TSX。
3. 插件界面由 nsh 承载：内置插件用扩展包，第三方插件保留进程隔离。
4. 视觉规范不变：0.5px 边框、三档字号、只用主题色、零中点分隔符、1366×768 零溢出。
5. 测试与打包链路迁到 nsh：无界面测试、签名扩展包、三平台安装包。

### 非目标

1. 不改识别算法、数据库结构、缩略图缓存键与配置格式。
2. 不重写第三方进程插件的计算逻辑与权限模型。
3. 不做 iOS、Android、Web、TUI 版本。
4. 不在本次迁移中新增产品功能。功能增量按对等原则排在切换之后。

## 目标架构

### 应用形态

nsh 独立应用，TSX 入口加 Rust 原生模块的混合形态。`nsh.json` 不写 `root`，入口是 `App.tsx`；Rust 侧是一个 nshm crate（`ext/pitta-native`），用 `#[native_module]` 导出模块、类与组件。桌面后端用各系统自己的实现（macOS AppKit、Windows Win32 与 Direct2D、Linux GTK 4）。应用带 QuickJS，官方插件界面以签名扩展包加载。

```text
desktop/
├── nsh/                          nsh 应用根
│   ├── nsh.json                  应用清单：name、id、version、entry、theme、dependencies、extensions
│   ├── nsh.lock
│   ├── App.tsx                   入口，mount 根组件
│   ├── src/
│   │   ├── shell/                五区壳体：标题栏、顶栏、活动轨、工具轨、停靠区、状态栏
│   │   ├── views/                网格、预览、裁切、名录、地图、胶片条
│   │   ├── dialogs/              导入、导出、设置、插件管理、命令面板、任务中心
│   │   ├── kit/                  Pitta 设计套件：token 与受控组件
│   │   └── bridge/               Rust 模块与类的 TSX 封装
│   ├── ext/pitta-native/         nshm crate：#[native_module] 导出状态、任务、图片与 GPU 组件
│   ├── theme.json                双区色彩 token
│   ├── extensions/               随应用分发的扩展包
│   └── assets/
└── crates/                       引擎 crate 与 pitta-* 框架无关 crate
```
### 分层与数据流

```text
TSX 界面（signal、组件、Tailwind 类）
      │  类型化调用（生成的 .d.ts）
      ▼
ext/pitta-native（#[module] 状态与任务、#[class] 订阅、#[component] 重型视图）
      │  同进程直接函数调用
      ▼
pitta-state / pitta-tasks / pitta-imaging / pitta-gpu / pitta-model
      ▼
photo-engine / photo-recognize / photo-config / photo-domain
```

- 状态真相源留在 Rust：目录、照片元数据、筛选结果、识别状态、后台任务。
- TSX 只持有界面状态：当前视图、选中集、浮层开合、输入草稿。
- 状态按视图分片暴露快照，命令经 `#[module]` 派发，变更经 `#[class]` 订阅推回 TSX。
- 长耗时引擎调用走 nsh 的 `blocking` 与 `background`，进度通过事件回传。
### 重型视图的处理

像素密集与高频交互的视图用 Rust 实现，避免在 JS 里过一遍像素：

| 视图 | 实现方式 |
|---|---|
| 预览视口（缩放、平移、1:1 换源、调整参数烘焙） | `pitta-gpu` 的 GPU 视图（nsh-gpu 与 wgpu），渲染线程出帧；作为 `#[component]` 导出给 TSX |
| 网格缩略图 | nsh 虚拟列表加列；缩略图字节由 Rust 提供，图片在主线程外解码并按显示尺寸降采样 |
| 裁切遮罩、构图参考线、检测框 | 画布元素或 GPU 视图 |
| 直方图、鸟鸣频谱 | GPU 视图或画布 |
| 调整面板滑杆 | nsh 滑杆加去抖写回 Rust |

### 主题与设计套件

- Pitta 双区色彩（Zone A 零彩度画布、Zone B 壳体）映射为 nsh 主题 token，写在 `nsh.json` 的 `theme` 里。
- 4 套强调色预设与自定义色通过运行时 `setTheme` 切换。
- `src/kit/` 提供受控组件：分段控件、胶囊、下拉、复合输入框、inset 分组盒、空态。组件内置 0.5px 边框、同心圆角与三档字号。
- 图标从 `gpui_kit::assets::IconName` 换成 nsh 图标 crate，缺图标的先补齐再迁移。

### 插件体系

三类插件并存，按信任级别选择：

| 类型 | 承载方式 | 适用 |
|---|---|---|
| 内置界面模块 | 随应用源码的 TSX 模块 | 微内核自带界面 |
| 扩展包（`.nshpkg`） | nsh 扩展机制，宿主声明 `extensions.api` 与 `roots`，扩展导出 `activate(api)` | 官方随包插件的界面与交互 |
| 进程插件 | 现有进程加 JSON-RPC，宿主侧渲染 UiNode | 第三方插件与自带模型的推理插件 |

关键约束（来自 nsh 文档）：

- 扩展包与应用同信任、同一个 VM，不能携带 Rust，无法卸载，停用要到下次启动生效，与应用共用存储。
- 因此第三方插件不进入扩展包，继续走进程隔离与 `PermissionGuard`。
- 官方插件中需要 Rust 的部分并入宿主 nshm crate（`ext/pitta-native`）或保留进程，界面改为扩展包，通过宿主原生模块调用 `host.recognition.*` 一类能力。
- 现有 `pitta.recognition.workbench` 是无权重轻量进程插件，适合第一个改成扩展包。

## 关键决策（2026-12-20 确认）

| 编号 | 决策 | 结论 |
|---|---|---|
| D1 | 宿主形态 | nsh 独立应用，用系统原生后端，不保留 gpui-kit |
| D2 | 应用语言 | TSX 入口加 Rust 原生模块的混合形态；界面用 TSX，Rust crate 通过 `#[native_module]` 导出模块、类与组件；应用带 QuickJS |
| D3 | 插件模型 | 官方插件界面全部改 nsh 扩展包；插件 Rust 逻辑保留进程或并入宿主 crate；第三方插件保留进程与 JSON-RPC |
| D4 | 迁移方式 | 新旧应用并行，共享 Rust 核心；迁移期冻结新功能，只修缺陷 |
| D5 | UiNode IR | 保留协议，宿主渲染器改写到 nsh |
| D6 | 测试 | 15 个冒烟改写为 nsh 无界面测试（cargo test 加 nsh-testing） |
| D7 | 打包 | `nsh package` 产物，覆盖 Linux、Windows、macOS 三个桌面平台 |

## 分阶段计划

### Phase 0：可行性验证（2 周）

目标：在写任何产品代码前，证明关键路径可行。

| 验证项 | 结果 | 关键数字 |
|---|---|---|
| nsh CLI 与构建依赖 | 通过 | 0.10.1；无 sudo 前缀装 GTK 4.24.2、WebKitGTK 2.54.5、GStreamer 1.28.10、Vulkan 1.4.363 |
| 纯 Rust 应用链接六个引擎 crate | 通过 | `cargo check --all-targets` 1 分 02 秒 |
| 虚拟列表加列（5000 行 4 列） | 通过 | 首帧约 1.1 s；滚动帧 p50 2.1 到 2.95 ms、p95 3.3 到 4.5 ms；42 到 92 fps；RSS 276 到 293 MB |
| 图片通路 | 通过，有限制 | 8000×6000：`rgba` 70 ms、绝对路径 204 ms、`file:` 204 ms、`data:` 219 ms；`blob:` 在纯 Rust 不可用；按显示尺寸降采样 |
| GPU 预览（8000×6000） | 通过 | 解码 344 ms；单帧编码 9 到 19 µs；连续平移 p50 18.3 ms、p95 26.3 ms，约 55 fps；RSS 257 到 335 MB |
| 无界面测试 | 通过，有边界 | 点击与文本断言可用；不加载图片、不跑 GPU；1366×768 溢出可用 `layout_nodes` 断言 |
| 扩展包 | 冲突 | mixed 宿主可加载签名扩展并调用宿主 Rust 模块；纯 Rust 根不加载，见下方 P0 |
| 体积与构建 | 已测 | release 二进制 69.5 MiB；冷构建 6 分 12 秒（16 核） |

验收：以上各项全部跑通并记录数字。任一项不通过，先写补救方案再进 Phase 1。

#### 落地要点

- `cargo run` 入口必须在平台依赖开启 `shader` 特性，否则 GPU 视图静默不绘制；`nsh run` 生成的运行器默认已带。
- `nsh run` 传参要写两次 `--`（`nsh run . -- -- gpu`）。
- 结束应用用 `quit()`；`std::process::exit` 会段错误。
- 声明 `capabilities` 后，本地图片需要 `fs.read` 根授权。
- 打包：Linux 本机出目录、tar.gz 与 AppImage（AppImage 不带 GTK 与 WebKit）；Windows 与 macOS 只能在本机打包，没有交叉打包。

#### P0 冲突：纯 Rust 根不能加载扩展包（已解决）

源码复核确认（`nsh-engine-0.10.1/src/lib.rs` 3590 到 3651 行）：引擎启动时只有 `App::Js(bundle)` 分支调用 `extension_states(bundle)` 与 `Script::start` 安装扩展；`App::Rust(root)` 分支只执行 `mount_root(root)`，不创建 QuickJS，不安装扩展。`nsh/extensions` 的 `activate(api)` 只在 `nsh-js` 中实现，Rust 侧没有对应函数。

因此 D2（纯 Rust 原生模式）与 D3（官方插件界面全部改扩展包）在 nsh 0.10.1 下不能同时成立。三条路线：

| 路线 | 做法 | 代价 |
|---|---|---|
| A | 保留纯 Rust 根；官方插件界面写成 Rust 组件随宿主编译，或继续走进程插件与 UiNode | 放弃扩展包的签名、吊销、回滚与试运行；插件界面随应用发版 |
| B | 宿主改为 TSX 入口；Rust crate 通过 `#[native_module]` 导出模块、类与组件 | 应用带 QuickJS，主界面多一层 TSX，与 D2 冲突 |
| C | 主应用纯 Rust，另设一个 TSX 宿主专门承载扩展包 | 两套应用形态，复杂度高，不是 nsh 原生支持 |

扩展包实测已确认：mixed 宿主加载签名扩展成功，扩展调用宿主 Rust 模块成功；纯 Rust 根的运行器不含扩展加载。

**已拍板（2026-12-20）：路线 B。** 宿主改为 TSX 入口应用，官方插件界面用签名扩展包；D2 相应改为混合形态。

#### 已确认的限制

- ActionKeymap 的上下文绑定在 nsh 0.10.1 运行时完全不生效，已用源码与编译实测确认。运行时匹配只认 keystroke、window、editing、for_focus、over_focused，没有 context 字段；带 context 的绑定解析不到，不进入平台表。键位上下文隔离改用手动分发器。
- `cargo run` 入口不注入 `nsh.json` 的 theme、window、appearance，也不启用 `shader` 特性，GPU 视图可能不绘制。
- 无界面测试不加载图片、不运行 GPU 渲染器，缩略图与预览不能靠它验证。

### Phase 1：基座（3 周）

- 建 nsh 应用骨架：`nsh/nsh.json`、`App.tsx`、`ext/pitta-native` nshm crate，验证扩展包加载。
- 定义状态桥：`#[module]` 状态快照与命令派发、`#[class]` 订阅、`#[component]` 重型视图。
- 建 `nsh/src/kit/`：设计套件与 token，写一份组件清单。
- 搭 CI：`nsh check`、`nsh test`、`cargo test`、文案与颜色规范的静态检查。

验收：一个空壳应用能扫描目录、显示缩略图网格、切换主题。

#### 已完成（2026-12-20）

| 项 | 结果 |
|---|---|
| pitta-model | 8624 行，147 个测试通过；去掉 2 处 GPUI 依赖，`subject_ring_color` 与 `compute_center_stage_width` 改为参数化输入 |
| pitta-theme | 3031 行，43 个测试通过；产出 nsh theme.json（31 个 shadcn 令牌加 `pitta-*`、`zone-a-*`、`color-*` 扩展），由 nsh-base 0.10.1 解析验证 |
| pitta-imaging | 1795 行，15 个测试通过；输出改为 `EncodedImage` 与 `RgbaFrame`，LRU 改写为通用 `BoundedLru` |
| pitta-state 与 pitta-tasks 设计 | 555 行设计稿，见 `.scratch/design-state.md` |
| pitta-state（S0 到 S2） | 3918 行，26 个测试通过；232 个字段与 108 个纯方法迁入，9 个修订域，订阅与事件机制；依赖树无 gpui 与 nsh |
| pitta-gpu 预览渲染器 | 1858 行，38 个测试通过；缩放平移复用 pitta-model 的 preview_math；示例程序连续平移 p50 18.1 ms、p95 26.4 ms |
| nsh 应用骨架（路线 B） | `desktop/nsh/`：TSX 入口加独立 nshm crate `ext/pitta-native`；导出 `StateApi`、`StateSubscription`、`PreviewViewport`；`nsh check` 无错误，`nsh test` 10 个通过；签名扩展包实测加载并调用宿主 Rust 模块 |
| Pitta 设计套件 | `desktop/nsh-kit/`：16 个组件，60 个测试通过，`nsh check` 无错误；1366×768 下无裁剪 |
| pitta-tasks（S3） | 2427 行，28 个测试通过；TaskBoard、CancelToken、Generation、TaskRunner、ManualRunner 与进度合并 |
| 验证脚本与工作流 | `desktop/scripts/verify-nsh.sh` 本地全绿；`.github/workflows/nsh-verify.yml` 尚未在 GitHub 上运行 |

Phase 1 完成。六个 crate 均为复制迁入，photo-ui 未改动且仍可编译。Phase 2 分两波：第一波并行做状态桥扩展、键位分发器与五区壳体骨架；第二波按区域填充并接入任务板。

### Phase 2：五区壳体（4 周）

按 ADR 0013 的分区实现：标题栏、顶栏、左活动轨、右工具轨、左中右底停靠区、筛选栏、动作栏、状态栏、命令面板、任务中心。

- 停靠区用 nsh 的 DockArea，布局数据由应用持有并持久化。
- 138 条键位与 116 个动作迁到 nsh keymap，保留上下文隔离（例如校核面板不误触评分）。上下文隔离用手动分发器实现：116 个动作的 Rust 数据表加当前上下文 signal，键位用根级 `on_key_with` 在处理函数内按上下文分支、未匹配时 `pass_through`，或由每个上下文组件在挂载期间用 `on_key` 注册、卸载自动注销。
- 1366×768 双栏全开下零横向溢出，作为硬性验收项。

验收：壳体可交互，键位与命令面板可用，窄屏无裁切。

#### 已完成（2026-12-20）

| 项 | 结果 |
|---|---|
| 状态桥扩展 | 31 个命令全覆盖；新增 `StateApi.shell()` 与 `TaskApi`；nshm 50 个测试通过 |
| 五区壳体骨架 | 标题栏、顶栏、活动轨、工具轨、停靠区、筛选栏、动作栏、状态栏、命令面板、任务中心；停靠布局经 Storage 持久化；1366×768 与 1024×600 无裁剪无越界 |
| 键位分发器 | 138 条绑定、116 个动作、8 个上下文；每个键注册一次根级 `keymap.bind`，按上下文栈匹配，未命中 `passThrough`；SubjectReview 上下文里 1 到 5 不触发评分 |
| 键位并入与命令面板 | 116 个动作已接 32 个（22 个状态命令、2 个运行时命令、8 个界面信号），其余 84 个列在 `handlers.ts` 的 `UNHANDLED_ACTIONS`；命令面板支持检索、上下选择、Enter 执行、Esc 关闭与空态 |
| 顶栏、筛选栏、动作栏 | 搜索、排序、方向、列数、导入导出、熄灯已接命令；缺命令的控件置灰并注明缺的命令 |
| 状态栏与任务中心 | 任务列表、进度、状态栏消息、toast；每次状态事件后 `drainCommits` 落地提交 |

应用 `nsh test` 100 个测试通过；`scripts/verify-nsh.sh` 全绿。

### Phase 3：核心视图（6 到 8 周）

- 网格：堆叠、角标、连拍、虚拟滚动、选中与键盘导航。
- 预览：缩放与平移、1:1 换源、对比、胶片条、加载反馈。
- 裁切：遮罩、参考线、手柄、拉直。
- 调整与直方图：滑杆、去抖、烘焙。
- 名录与地图视图。
- 对话框：导入、导出、设置、批量操作确认、重命名。
- 右键菜单、拖放、剪贴板、文件对话框。

验收：对照现有 15 个冒烟的断言逐条改写为 nsh 无界面测试并通过。

#### 已完成：数据层（2026-12-20）

- pitta-state 新增 `OpenDirectory`、`CloseDirectory`、`Rescan` 命令与缩略图缓存；pitta-tasks 新增扫描与缩略图任务。
- nshm 实现真实任务执行器 `NshRunner`（nsh 的 `blocking`、`background`、`spawn`、`set_timeout`、`set_interval`）；工作线程经 commit 队列回传，引擎线程 drain。
- `StateApi.items(offset, limit)` 与 `StateApi.thumbnail(index)` 暴露照片清单；`shell()` 追加 `currentDir` 与 `thumbCount`。
- 真实目录扫描验证：6 张照片，约 1 秒，缩略图以 data URI 返回。
- 测试：pitta-state 33、pitta-tasks 35、nshm 61 个通过。

#### 已完成：核心视图（2026-12-21）

| 项 | 结果 |
|---|---|
| 网格视图 | nsh List 加列渲染照片清单，缩略图按可见行加载；单击、Ctrl 单击、Shift 单击分别派发 `SelectSingle`、`ToggleSelect`、`SelectRange`；打开目录走 `Picker.pickFolder` 加 `TaskApi.openDirectory`，刷新走 `TaskApi.rescan` |
| 预览视图 | 适应窗口、1:1、放大、缩小工具条；滚轮以指针为锚点缩放，按住拖动平移；视口状态在 `previewState.ts`；nshm 的 `PreviewViewport` 改为填满容器 |
| 左栏资源与右栏信息 | 左栏显示当前目录与子目录、收藏目录、最近打开，可打开目录；信息面板显示选中照片字段；nshm 新增 `directories()`、`selectionInfo()`、`adjust()` |
| 调整面板 | 七个字段滑杆，350ms 去抖派发 `SetAdjustField`，单字段与全部重置 |
| 任务提交落地 | `App.tsx` 以 100ms 周期在引擎线程调 `TaskApi.drainCommits()`，落地后刷新快照 |
| 对话框 | 设置、导入、导出、重命名、删除确认、批量确认、插件管理、插件回收站确认、插件模态窗共 9 个；关闭统一派发 `CloseDialog`；有对话框时键位上下文只留 Global |

应用 `nsh test` 153 个测试通过。

#### 已完成：文件操作命令（2026-12-21）

- pitta-tasks 新增 `file_ops`：删除到回收站、复制、移动、重命名；每个操作返回结果摘要与可撤销的操作。
- 四条命令接入状态桥并转交任务板后台执行：`DeleteSelected`、`BatchCopy { dest, onConflict }`、`BatchMove { dest, onConflict }`、`RenameFiles { template }`。
- 结果与撤销操作经 commit 队列由引擎线程写回：State 的撤销日志登记、状态栏消息、失败时给 toast。
- 对话框的删除确认、批量复制与移动、批量重命名提交按钮已启用；按需探测命令是否存在，探测只在对话框渲染时进行。
- 端到端测试：真实文件移至回收站，撤销日志登记，状态落地。
- 测试：pitta-tasks 39 个，nshm 69 个，应用 154 个通过。

#### Phase 3 剩余项

- 引擎命令：导入、导出、设置保存。补齐前对应对话框的提交按钮置灰并注明缺的命令。
- 右键菜单：状态桥缺上下文菜单字段与菜单项高亮数据。
- 裁切遮罩、底栏任务日志、名录与地图视图。
- 直方图：缺图片数据接口。

#### 两条实现约束（后续视图都要遵守）

- 停靠区按面板 key 缓存内容，`renderPanel` 里的 `props.snapshot` 不随状态刷新。停靠区内的视图与面板要自己订阅状态事件，或由壳体统一传入实时快照。
- nsh 的 `<If when={expr}>` 只在真值变化时重跑函数子节点。要随值刷新，就把 signal 读取放进 JSX 表达式。

### Phase 4：插件体系（4 到 6 周）

- 宿主声明扩展 API（版本化）与根密钥。
- 把 `pitta.recognition.workbench` 改为第一个扩展包，其 Rust 逻辑并入 `ext/pitta-native` 或保留进程。
- 其余官方插件按同样方式迁移或明确保留为进程插件。官方清单共 19 个：13 个 `pitta.bundled.*` 业务插件、5 个模型与增强插件、1 个 `pitta.recognition.workbench`。
- 宿主侧 UiNode 渲染器从 `plugin_ui.rs` 改写到 nsh，保留权限校验与熔断降级。
- `tools/pitta-pack` 增加扩展包签名与清单产出，plugin.toml 升到 schema 2。

验收：官方插件在 nsh 应用里功能对等，第三方进程插件可加载、可卸载、可熔断。

### Phase 5：对等验收与性能（3 到 4 周）

- 功能对等清单：逐条对照现有行为，含回归网（剪贴板原字节、批量安全门、递归扫描记忆、可移动设备跳过 RAW）。
- 性能基线：网格滚动、预览换源、识别期间界面响应、启动时间、内存。
- 三平台打包与安装验证。

验收：对等清单全绿，性能不低于现状。

### Phase 6：切换与清理（2 周）

- 新应用成为默认发行物，旧应用保留一个版本的过渡期。
- 删除 photo-ui crate、gpui-kit 依赖、GPUI 冒烟示例。
- 更新 AGENTS.md、GUI 设计手册与 ADR 0013、0014 的落地状态。

## 风险与缓解

| 风险 | 影响 | 缓解 |
|---|---|---|
| nsh 版本 0.10.1，生态年轻 | 接口变动、文档缺口 | 依赖其向下兼容承诺；锁定版本；Phase 0 记录实际行为 |
| 8.8 万行重写周期长 | 长期双轨维护 | 并行应用共享 Rust 核心；按视图分批，每批可独立验收 |
| nsh 扩展包无隔离、不可卸载 | 第三方插件安全模型降级 | 第三方继续走进程插件；扩展包只给官方插件 |
| Linux 依赖 GTK 4.14 以上 | 发行与运行环境变化 | Phase 0 验证；AppImage 内打包 GTK 或明确系统依赖 |
| 重型视图性能不达标 | 预览与网格卡顿 | 像素路径放 Rust 与 GPU 视图；Phase 0 先测 44MP 与 5000 张 |
| 图标与主题缺口 | 界面观感回退 | Phase 1 先补图标与 token，再写视图 |
| 测试链路更换 | 回归网失效 | 冒烟断言逐条改写，保留原有红跑用例 |
| 团队需要 TSX 与响应式模型经验 | 初期返工 | Phase 1 先做设计套件与状态约定，评审后再铺开 |

## 决策确认（2026-12-20）

- Q1 宿主形态：独立 nsh 应用，全部转向 nsh。
- Q2 应用语言：改为 TSX 入口加 Rust 原生模块的混合形态（2026-12-20 第二次确认）。
- Q3 官方插件范围：全部改扩展包。
- Q4 迁移期功能：冻结新功能，只修缺陷。
- Q5 目标平台：Linux、Windows、macOS。

### 决策带来的新约束

- 扩展包不能携带 Rust。19 个官方清单背后的 Rust 逻辑必须保留在进程，或并入宿主 crate。
- 扩展包与应用同信任、同一个 VM，不能卸载。第三方插件不进入扩展包。
- 宿主是 TSX 入口应用，带 QuickJS；扩展包与应用同进程、同一个 VM。
- Linux 构建需要 GTK 4.14、WebKitGTK 4.1、GStreamer 1.20 的开发包。本机 Fedora 45 未安装，sudo 需要密码。

## 决策确认后的新增风险

| 风险 | 影响 | 缓解 |
|---|---|---|
| Linux 缺 GTK 4、WebKitGTK、GStreamer 开发包，且无 sudo | Rust 运行器无法构建，Phase 0 无法进行 | 用 dnf download 加本地前缀安装；或由你安装系统包 |
| 应用带 QuickJS，主界面多一层 TSX | 启动与内存开销增加；JS 与 Rust 边界需要类型化接口 | 像素路径留在 Rust；状态按视图分片暴露；Phase 1 实测启动与内存 |
| 官方插件 Rust 逻辑无处安放 | 宿主体积与耦合上升 | 保留进程加宿主 Rust 模块桥接；只有轻量逻辑并入宿主 |

## 附录：现有界面需求与 nsh 能力对照

| 现有实现 | nsh 对应 | 备注 |
|---|---|---|
| gpui-kit Dock 三栏 | `nsh/base` 的 DockArea | 布局由应用持有并持久化，外观自绘 |
| 网格与胶片条 | List（虚拟化、支持列） | 缩略图字节来自 Rust |
| 预览画布 | GPU 视图（wgpu） | 像素路径留在 Rust |
| 裁切遮罩与检测框 | 画布或 GPU 视图 | |
| 直方图与频谱 | GPU 视图或画布 | |
| 弹窗、抽屉、提示、菜单 | dialog、sheet、popover、tooltip、menu、toast | |
| 命令面板 | command 元素加 keymap 动作表 | |
| 表格、树、下拉、组合框、滑杆、分段 | data-table、tree、select、combobox、slider、tabs | 分段控件用 tabs 或自绘 |
| 主题 | `nsh.json` 的 theme 加 `setTheme` | 双区色彩需要自定义 token |
| 键位 | keymap 的 bind、action、context | |
| 剪贴板与文件对话框 | clipboard、Picker（pickFiles、pickFolder） | 剪贴板图片原字节路径需在 Phase 0 验证 |
| 无头冒烟 | `nsh test` 与 `nsh-testing` | 支持 testID 选择器与 `--trace` |
| 插件界面渲染 | 扩展包或宿主渲染 UiNode | |
| 打包 | `nsh package` | Linux 目录与 tar.gz、Windows 目录与 zip 与安装程序、macOS app |

## Phase 3–5 实测与落地进展（2026-12-22）

完整对等清单、15 个冒烟映射与性能基线见 [nsh-parity-report.md](../nsh-parity-report.md)。

### 关键成果

- **Phase 3 补齐与验证（全绿）**：修通底栏任务面板、`TaskApi.history()`（`VecDeque`，上限 100，最新在前）、名录与地图视图（`SpeciesView` / `MapView`）、导入/导出/设置保存引擎命令（`ImportFolder` / `ExportFolder` / `SetSetting`）、右键菜单（`ContextMenu.tsx` + `RunContextMenuItem`）、裁切 8 手柄遮罩与拉直（`CropOverlay.tsx` + `cropMath.ts`）、调整面板直方图，以及 116 个动作中 87 个接真实处理器（75 条 `STATE_COMMANDS` + 4 条运行时命令 + 8 条界面信号；29 个延后动作清单见对等报告）。
- **Phase 4 插件体系（全绿）**：
  - 宿主侧完成 `UiNodeRenderer.tsx`（24 种节点 + `CircuitBreakerCard`）与 `hostApi.ts`（权限校验与条件求值）。
  - `tools/pitta-pack` 支持 `plugin.toml` schema 2 及 `extension` / `verify` 子命令，产出签名 `.nshpkg` 与 `.manifest.json` 旁车清单。
  - 宿主 `nsh.json` 登记正式根公钥 `ad6de70c425d2d64`（API `1.0`）；19 个官方插件按 4 个独立扩展包 + 1 个 10 插件协同适配扩展包 + 5 个保留进程插件（`PROCESS_ONLY_PLUGINS`）落地，全部 5 个 `.nshpkg` 通过 `nsh verify`（合计 216,322 B）：
    - `com.pitta.ext.recognition-workbench.nshpkg`（1.0.0，87K）
    - `com.pitta.ext.official-workers.nshpkg`（1.0.0，51K / 51,236 B，Phase 5 修复 `UiEvent` 载荷后重签）
    - `com.pitta.ext.footprint-map.nshpkg`（0.2.0，31K）
    - `com.pitta.ext.birding-atlas.nshpkg`（0.2.0，27K）
    - `com.pitta.ext.multimodal-media.nshpkg`（0.2.0，18K）
- **Phase 5 冒烟对等与 Linux 打包（全绿）**：
  - 15 个 GPUI `*_smoke.rs` 迁入 10 个 `smoke-*.test.tsx`（`smoke-core` 33/33 + `smoke-plugins-rescan` 22/22 = **55/55 passed**）。
  - 冒烟实测捕获并修复 7 个真实生产缺陷 + 1 个并发竞态：`Shell.tsx` 去掉 `dockStyle.flex: 1`、`RenameDialog.tsx` 与 `rename_selected` 拒提空白模板、`ExportDialog.tsx` 先清理 `{...}` 占位符再校验文件名、`OptionChips` 改为响应式 `selected()`、`scan.rs`/`tasks.rs` 持久化 `scan_recursive`/`scan_skip_raw`、非递归扫描空顶层自动递归回退、`official-workers` 改发合法 `UiEvent` 载荷（`{ type: "click", id }`），以及 `tasks.rs` 改用线程局部 `FINISH_QUEUE` 消除并发测试竞态。
  - Linux `nsh package`（`desktop/scripts/package-nsh-linux.sh`）实测耗时 `393s`：`App.tsx` 209.6 KB JS / 235.0 KB 字节码；`Pitta/Pitta` **45,079,144 B（43M，stripped）**；`Pitta.tar.gz` **19,717,784 B（19M）**，SHA-256 `35d6efac53ea4e05ca3e307104c85610ae7c3ff857d1bf66e8462df184bee6a0`；干净 `env -i ldd` 下 `0 not found`。macOS 与 Windows 已配置 `.github/workflows/nsh-package.yml` 待原生 runner 实跑。

### Phase 4–5 验证态测试汇总

| 范围 | 结果 |
|---|---|
| `pitta-model` / `pitta-theme` / `pitta-imaging` | 147 / 43（40+3）/ 15 passed |
| `pitta-state` / `pitta-tasks` / `pitta-gpu` | 43 / 52（Phase 4 为 50）/ 38 passed |
| `pitta-native`（`ext/pitta-native`） | 92 passed（Phase 4 为 90，Phase 3 为 81） |
| `desktop/nsh`（TSX 应用） | 既有 228 passed（Phase 3 为 207）+ Phase 5 新增 10 冒烟套 55/55 passed，`nsh check` 0 错误 |
| `desktop/nsh-kit` | 60 passed，`nsh check` 0 错误 |
| `tools/pitta-pack` | `go vet ./...` 通过，`go test -v ./...` PASS |
| `cargo check -p photo-ui` | 通过（0.57 s，旧壳体未改动） |
| 静态 UI 检查（`nsh` + `extensions-src`） | 0 问题；`desktop/` 与 `tools/` 零 `.secret` 文件 |

### Phase 6 待确认项

1. 在 GitHub 原生 runner 跑通 macOS / Windows / Linux 打包工作流（`.github/workflows/nsh-package.yml` 与 `nsh-verify.yml`）。
2. 真实桌面会话人工验收 OS 剪贴板图片原字节路径（`CopyImage` / `PasteQuickIdentify`，无界面测试不覆盖）。
3. 确认 29 个延后键位动作的处理策略（补齐或延后至下一版本）。
4. 过渡期保留旧 GPUI 应用 1 个版本；保护 `photo-plugin`、`photo-ui`、`external-plugins` 下 12-18 存量未提交改动，待用户确认后再删除 `photo-ui`、`gpui-kit` 依赖、`hello.nshpkg` 并更新 `AGENTS.md` 与设计手册。
