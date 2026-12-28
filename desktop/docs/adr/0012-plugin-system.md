# 0012 — 插件化能力包与可扩展 UI 架构（Plugin System）

## 状态

已接受（设计定稿，2026-12-15；按 Phase 1–3 分期实施）。

- **衔接**：沿用 [ADR 0001](0001-layered-crates.md) 单向 crate DAG、 [ADR 0002](0002-folder-central-db.md) 文件夹数据库真相边界、[ADR 0010](0010-general-recognition-cleanup.md) 交叉验证与去重语义、[ADR 0011](0011-multi-subject-recognition.md) 多主体结构，以及 [ADR 0013](0013-scalable-workspace-shell.md) 五区分层工作台与三级功能入口壳体。
- **取代**：取代 [ADR 0008](0008-recognition-backend-and-taxon-scope.md)「资产随包、不做首启下载」与 [ADR 0009](0009-single-bioclip-backend.md)「单一 BioCLIP 后端」的刚性绑定；保留 `TaxonMatch` 领域模型、多后端兼容与名录仅作补充的核心约定。
- **2026-12-16 演进**：扩展点、宿主支持级别与内置能力门面已按下方「2026-12-16 演进说明」落地；本文其余章节为设计定稿的历史口径，数字与实现以该节和代码为准。
- **2026-12-16 统一协议（历史传输方案）**：代码插件统一为原生进程 JSON-RPC 2.0 NDJSON（stdin/stdout），声明式数据插件保持静态读取；WASM 沙箱运行时放弃。该 NDJSON stdio 传输已于 2026-12-17 被本地 Socket 双向协议取代，原节保留为历史记录。详见下方「2026-12-16 统一协议方向与迁移状态」与「2026-12-17 落地记录」。
- **2026-12-17 传输与推理服务落地（当前口径）**：进程插件改为本地 Socket 上的长度前缀 JSON-RPC 2.0 双向协议；新增独立 `photo-inference-broker` 承载唯一 ORT 环境与会话缓存；宿主新增 `host.inference.*`、`host.log.write`、`host.task.progress`、`host.settings.*` 服务；`photo-plugin-vision` 改为宿主服务客户端；SCUNet 改为进程插件模板。详见下方「2026-12-17 落地记录」。
- **2026-12-17 业务插件全部外置（当前口径）**：12 个 `pitta.bundled.*` 业务插件不再由宿主静态注册，改为 `external-plugins/pitta.bundled.*/plugin.toml` 外部插件包；宿主只保留图片查看核心与通用驱动，所有 profile（含 core）预装业务插件。详见下方「2026-12-17 业务插件全部外置」。
- **2026-12-17 全部业务插件进程化（当前口径）**：12 个 `pitta.bundled.*` 业务插件均改为独立进程插件（`[process]` 可执行：tools/vision/xmp/records/studio/archive/footprint/birdreport/atlas）；宿主删除鸟种名录视图、足迹地图视图、观鸟记录中心视图与对话框、出图工坊、XMP 旁车导出与外部编辑器桥、历史记录导入导出、模板归档、多模态媒体卡片/声纹面板等内置实现及对应 UI/状态/配置；保留通用能力：插件存储/设置、library list/metadata/observations/global_stats、catalog.protection、audio.recognize、records.import、UiNode 槽位、通用插件模态窗与中心视图/工具窗口/画布覆盖/智能筛选扩展点。
- **2026-12-17 multimodal-media 进程化**：`pitta.bundled.multimodal-media` 改为 `photo-plugin-tools --mode multimodal-media`；新增 `HostEffect::OpenToolWindow`、`HostEffect::ApplyRecognition`、`host.audio.recognize` 与上下文媒体元数据；宿主删除右侧媒体信息卡片、底部声纹频谱台内置面板与音频识别桥。
- **2026-12-17 smart-cull 进程化**：`pitta.bundled.smart-cull` 改为 `photo-plugin-tools --mode smart-cull`；画质评分算法（原 `photo-engine::quality`）与智能初筛策略（原 `auto_cull` 初筛部分、连拍模型）迁入插件；识别管线通过 `QualityScorerEngine` 调用 `cull.quality_scorer` 的 `score_quality`；新增 `HostEffect::SetQuality`、`host.catalog.protection`、`host.library.list` 元数据；保护名录保留为宿主通用模块 `photo-engine::protection`；宿主删除智能初筛/连拍选优弹窗、画质评估桥、命令与网格最优徽标。
- **2026-12-17 业务插件进程化（续）**：`photo-plugin-vision` 移到 `external-plugins/photo-plugin-vision/`；`pitta.bundled.bird-pose-tagger`、`pitta.bundled.duplicates`、`pitta.bundled.nest-sync` 改为 `driver = "process"` 外部进程插件（共享 `external-plugins/photo-plugin-vision` 与 `external-plugins/photo-plugin-tools` 二进制）；新增通用宿主库服务 `host.library.list` / `host.asset.thumbnail` / `host.library.observations`、插件持久存储 `host.storage.get` / `host.storage.set`、`HostEffect::TrashPaths` 与 `photo.delete` 权限、通用插件模态窗（`ActiveDialog::PluginModal`）。

### 2026-12-17 业务插件全部外置（当前口径）

- **宿主删除的内置层**：`photo-plugin` 删除 `BundledPluginSpec`、`bundled_plugin_specs()`、`BundledFeature`、`PluginOrigin::Bundled`，以及 `EffectiveCapabilities::feature_enabled` / `is_bundled` / `bindings_for_external` / `actions_for_external`。宿主不再编译期注册任何业务插件。
- **12 个外部业务插件包**：`birding-atlas`、`footprint-map`、`birding-records`、`smart-cull`、`bird-pose-tagger`、`duplicates`、`export-studio`、`xmp-interop`、`archive-ingest`、`nest-sync`、`multimodal-media`、`birdreport-sync`，ID 仍为 `pitta.bundled.*` 以兼容既有 `[plugins.disabled]`、设置与数据中的插件 ID。12 个清单均已改为 `driver = "process"` 外部进程插件（不再声明已删除的 `builtin_*` 业务驱动），由 `external-plugins/Cargo.toml` 统一 Cargo Workspace 下的 9 个外部 crate 提供可执行文件（`photo-plugin-{vision,tools,xmp,records,studio,archive,footprint,birdreport,atlas}`），无 AI 模型权重资产。
- **查询方式**：宿主用 `photo_plugin::plugin_ids::*` 常量、`EffectiveCapabilities::is_enabled(plugin_id)` 与 `has_point` / `has_binding_with` / `has_driver` / `bindings_for` / `actions_for` 判断能力；观鸟工作流分组由 `plugin_ids::is_birding_workflow_plugin` 判定。
- **发行预装**（现行打包工具已于 2026-12-18 迁至 Go CLI `tools/pitta-pack`）：将 12 个业务插件预装到 `<data_root>/plugins/`，`core`、`bird`、`full` 三个 profile 都包含（传 `--no-plugins` 可打纯宿主无插件包）；`core` 仍为 0 AI 模型。开发与无头冒烟用：
  `go run ./tools/pitta-pack stage --profile core --vision-plugin-binary desktop/target/debug/photo-plugin-vision --tools-plugin-binary desktop/target/debug/photo-plugin-tools --plugin-binaries-dir desktop/target/debug --out ~/.local/share/pitta/plugins`（或自定义 `PITTA_PLUGINS_DIR`）预装业务插件。飞版标签器 `pitta.bundled.bird-pose-tagger` 采用 `driver = "process"`，随插件携带 `bin/photo-plugin-vision`（`--mode tagger`）。
- **插件管理页**：`已安装` 合并为单一列表（原「已下载 / 内置」两个分组移除），来源仍通过 `PluginOrigin` 区分（环境变量覆盖 / 用户已下载 / 随包预装 / 兼容目录映射）。
- **2026-12-17 并发与安全加固口径**：所有 9 个外部进程插件统一迁移至全双工 `RpcConnection::serve_from_env` + `HostCaller`（16 并发工作池 + stdin EOF 退出看门狗，`background.run` 不再阻塞 `ui.render`/`ui.event`）；宿主新增引用计数共享进程池 `ProcessPool` / `SharedProcessClient`（同一插件多扩展点共享单 OS 进程，仅最终句柄关闭时向 broker 发 `plugin.release`）；补齐通用宿主服务 `host.library.metadata` / `host.library.global_stats` / `host.records.import` / `host.audio.recognize` / `host.catalog.protection` / `host.ingest.open` / `host.asset.render`（`max_side` 上限 7680px），以及 `HostEffect::OpenCenterView` / `OpenToolWindow` / `ApplyRecognition` / `SetQuality` / `TrashPaths`；`photo-plugin-records` 从 `pitta.bundled.birding-records/` 迁至独立目录 `external-plugins/photo-plugin-records/` 并纳入 `external-plugins/Cargo.toml` 统一 Workspace。
- **宿主核心**：保留图片查看相关能力（目录扫描、缩略图、网格/预览/幻灯片、暗房调整与裁切、文件操作、基础导入导出壳）。12 个业务能力仅在对应外部插件存在并启用时提供；缺失时优雅降级。

### 2026-12-16 演进说明（历史口径：内置插件门面已于 2026-12-17 移除）

- **扩展点数量以代码为准**：`ExtensionPointId::ALL` 现为 **37 个**（28 个存量 + 9 个新增）。`ExtensionPointDescriptor` 新增 `host_support` 与 `supported_drivers`；`HostSupport` 分 `Supported`、`DeclaredOnly`、`Deprecated` 三级。
- **安装校验**：`.pp` 归档安装、`.ppb` 套装安装（逐个成员 `.pp`）与本地目录安装统一经 `installer::finalize_staged_install` → `validate_manifest_extensions(&manifest)`；`.ppb` 由 `ppb.toml`（`schema=1`、`id/name/version/plugins`）与 `plugins/*.pp` 组成，由 `tools/pitta-pack`（`pitta-pack bundle`）生成，插件管理页「从本地安装」可识别 `*.ppb` 并在安装前合并展示全部成员的高敏感权限确认：
  - 声明 `DeclaredOnly` 扩展点的清单返回 `PluginError::Incompatible`；
  - 扩展点设有非空驱动白名单、而 `driver` 不在白名单内时返回 `PluginError::InvalidManifest`；
  - `Deprecated` 扩展点允许旧清单继续通过。
- **`ui.action` 标为 `Deprecated`**：宿主继续兼容旧清单，但新插件动作统一用 `[[actions]]` 声明。
- **业务插件查询（2026-12-17 起）**：`photo-plugin/src/plugin_ids.rs` 提供 12 个 `pitta.bundled.*` 插件 ID 常量与观鸟工作流分组判定；`EffectiveCapabilities` 保留 `is_enabled`、`origins`、`has_point`、`has_binding_with`、`has_driver`、`bindings_for`、`actions_for`。
- **9 个新增扩展点状态**：

| 扩展点 | host_support | 驱动与参数 | 后续计划 |
|---|---|---|---|
| `metadata.exif_provider` | `Supported` | `builtin_exiftool` / `builtin_flashraw` | 宿主按绑定优先级取首个可构造驱动调用 `provider_for_driver` 装配全局 EXIF provider；全部不可构造时清空并回落惰性默认（exiftool → FlashRaw） |
| `export.naming_token` | `Supported` | `declarative_token`，params：`token`、`value` | 宿主 `export_template_tokens` 收集 token（`value` 支持字符串、整数、浮点、布尔；同名以优先级更高者为先），再叠加到命名模板渲染（`render_name_template_with_tokens`） |
| `edit.preset` | `Supported` | `declarative_preset`，params：`name`、`exposure`、`contrast`、`saturation`、`shadows`、`highlights`、`temperature`、`tint` | 宿主 `plugin_adjust_presets` 按 `AdjustPreset::clamped` 同口径钳制为只读预设，供展示与套用，不写入用户配置预设列表；`name` 缺省回退 `title` 再回退插件名 |
| `enhance.upscaler` | `Supported` | `process`（经 `photo-inference-broker` 分块执行 ONNX）；必填 `model_file`，可选 `scale`（2/4）、`tile_size`、`overlap`、`align_multiple`、`input_name`、`output_name`、`default_strength` | 导出对话框提供「AI 超分」开关，导出 worker 在降噪后、编码前调用分块超分器；插件不可用时跳过超分回退普通编码 |
| `export.transcoder` | `Supported` | `builtin_jpeg`（.jpg）/ `builtin_png`（.png） | `start_export` 按首个匹配绑定选择输出格式与扩展名；无绑定或未知驱动回退 `builtin_jpeg` |
| `decode.provider` | `Supported` | `builtin_image_decoder` / `builtin_raw_decoder` | `AppState` 启动与重扫同步门控：存在绑定则仅启用列表内解码器；无绑定恢复两者启用。RAW 关闭时扫描跳过 RAW 且解码入口返回错误 |
| `geo.region_provider` | `Supported` | `geojson_regions`；参数 `geojson_file`（回退 `file` / `geojson`） | 从插件资产加载省界 GeoJSON 覆盖层，`offline_province_for_coord` 先查覆盖层再回退内置静态多边形 |
| `event.hook` | `Supported` | `builtin_notify`（状态栏）/ `builtin_log`（tracing）；参数 `event`、可选 `message` | 在扫描 / 整批识别 / 导入完成时分发一次事件；支持 `scan.completed`、`recognition.completed`、`import.completed` |
| `automation.trigger` | `Supported` | `builtin_notify` / `builtin_log`；参数 `on`、可选 `message` | `on` 支持 `startup`/`app_start`/`app.startup`（启动执行一次）或上述事件名 |

> 9 个新增扩展点均已为 `Supported` 并接入宿主；`DeclaredOnly` 保留为未来扩展点的协议状态，声明它的清单会被 `validate_manifest_extensions` 拒绝（目前 37 个点中没有 `DeclaredOnly`）。

### 2026-12-16 统一协议方向与迁移状态（历史记录：NDJSON 传输已于 2026-12-17 被 Socket 取代）

> 历史说明：本节保留 2026-12-16 的 NDJSON stdio 方案记录。传输层、协议版本、进程生命周期与推理承载已由下方「2026-12-17 落地记录」取代；扩展点、驱动白名单等未变化的口径仍有效。现行协议以 2026-12-17 记录与 `desktop/sdk/README.md` §7 为准。

- **统一方向**：用户决定放弃 WASM 沙箱。代码插件一律实现为原生进程插件：`plugin.toml` 用 `[process]` 声明可执行文件、参数、环境变量与超时，宿主在首次请求时惰性启动进程，通过 stdin/stdout 收发单行 JSON-RPC 2.0（NDJSON）。进程以当前用户权限运行，无沙箱；`wasmtime` 不是依赖，`plugin.wasm` 不加载也不执行。
- **声明式边界**：声明式数据插件保持静态读取，不在宿主中执行代码。`declarative_ui` / `declarative_json` / `declarative_template` / `declarative_token` / `declarative_preset` / `geojson_overlay` / `geojson_regions` 等驱动继续由宿主读取插件目录中的 JSON/TOML/GeoJSON 文件与清单参数；需要计算、推理或动态 UI 的扩展改用 `driver = "process"`。
- **清单与校验**：`ProcessDecl`（`photo-plugin/src/manifest.rs`）包含 `command`、`args`、`env`、`timeout_ms`。`command` 优先按插件安装目录解析，否则按 `PATH` 命令解析；`validate()` 拒绝空 command 与非法相对路径；`validate_manifest_extensions()` 拒绝声明 `driver = "process"` 但缺少 `[process]` 的清单（`InvalidManifest`）。宿主注入 `PITTA_PLUGIN_ID` 与 `PITTA_PLUGIN_DIR`，工作目录设为插件目录。
- **运行时与错误语义**：`ProcessClient`（`photo-plugin/src/process.rs`，协议常量 `PROCESS_PROTOCOL_VERSION = 1`，默认超时 `DEFAULT_PROCESS_TIMEOUT_MS = 120000`）惰性启动进程并用互斥锁串行化请求；按 `id` 匹配响应并跳过空行；超时会杀死并回收进程并返回 `PluginError::RuntimeTimeout`，下次请求重新惰性启动；启动失败、进程退出、非 JSON 标准输出等返回 `PluginError::RuntimeFault`；JSON-RPC `error` 映射为 `RuntimeFault` 但保留进程；`Drop` / `shutdown()` 关闭 stdin 并杀死进程；stderr 逐行转发到宿主日志。
- **UI 与副作用**：`ProcessExecutor`（`photo-plugin/src/runtime.rs`）实现 `PluginExecutor`，通过 `ui.render` / `ui.event` 调用进程；请求参数为 `{ slotId, ctx, event }`，结果是 `UiResponse { tree: UiNode | null, effects: Vec<HostEffect> }`。`UiNode` 与 `HostEffect` 仍由宿主渲染/执行并经 `PermissionGuard` 校验；UI 渲染仍受 `PluginRuntime` 的 200ms 熔断与后台任务 30s 超时保护。`ProcessExecutor::run_background` 另调用运行时内部方法 `background.run`（返回 `[HostEffect]`）。
- **进程方法清单**（常量见 `photo-plugin/src/process.rs`）：`initialize`、`ui.render`、`ui.event`、`detect`、`classify`、`embed`、`tag`、`denoise`、`upscale`、`audio.classify`、`export`。请求/响应字段与示例见 `desktop/sdk/README.md` §7。
- **驱动白名单**：`supported_drivers()` 已为 14 个扩展点加入 `process`：`recognize.detector`、`recognize.taxon_index`、`recognize.specialist`、`recognize.audio_classifier`、`recognize.image_tagger`、`enhance.denoiser`、`enhance.upscaler`、`ui.center_view`、`ui.tool_window`、`ui.inspector_section`、`ui.canvas_overlay`、`ui.map_layer`、`ui.smart_filter`、`ui.settings`。
- **迁移状态**：
  - **已完成**：`[process]` 清单字段与校验；`ProcessClient` 与 `ProcessExecutor`；`PluginRuntime` / 宿主 UI 对进程执行器的注册；识别侧进程后端 `photo-recognize/src/process_backend.rs` 已接 `detect`（`recognize.detector`）与 `classify` / `embed`（`recognize.taxon_index`、`recognize.specialist`）；SDK 示例 `desktop/sdk/examples/process-vision/`（`plugin.py` + `[process]` + `recognize.taxon_index driver = "process"`）。
  - **本次新增适配**：`tag`（`recognize.image_tagger`）、`denoise`（`enhance.denoiser`）、`upscale`（`enhance.upscaler`）、`audio.classify`（`recognize.audio_classifier`）的进程适配器与驱动白名单。
  - **规划未接线**：`initialize` 自动握手（宿主当前惰性启动，不自动发送）；`export` 进程导出方法（当前导出仍走声明式导出器与 `HostEffect::WriteExportFiles`）；其余已加入白名单的 UI 扩展点的宿主执行器消费与后续扩展点。
  - **停止**：WASM Component / `wasmtime` 运行时；WIT 世界（§「Phase 3 WASM Component（WIT）契约与权限模型（历史契约）」）仅作历史契约保留，`WasmAbiValidator` 只校验 `\0asm` 魔数与 `wit_world`。

### 2026-12-17 落地记录（当前口径）

- **Socket 双向协议与全双工并发（替代 NDJSON stdio）**：宿主为每个插件进程创建本地 Socket 监听器，通过 `PITTA_SOCKET` 注入端点；Unix 使用 `0o700` 目录（防 TOCTOU 并兼容 Unix `sun_path` 长度上限）中的 Unix Domain Socket，Windows 回退到 `tcp://127.0.0.1:<port>` 回环 TCP 并注入一次性 `PITTA_TOKEN`。帧格式为 4 字节大端长度 + UTF-8 JSON（最大 256 MiB），协议版本 `PROCESS_PROTOCOL_VERSION = 2`。同一条连接上支持双向 JSON-RPC 2.0：`stdout`/`stderr` 只转发为宿主日志。插件侧提供全双工并发服务器 **`RpcConnection::serve_from_env`** + 线程安全 **`HostCaller`**（`Clone`，支持 `request` / `request_with_timeout` / `notify`），内置 16 线程有界工作池与 stdin-EOF 退出看门狗，`background.run` 不会阻塞 `ui.render` / `ui.event`；`HostClient` 保留向后兼容。宿主侧提供引用计数共享进程池 **`ProcessPool`** / **`SharedProcessClient`**（`shared_process_client` 按 `(plugin_id, plugin_dir, command, args)` 复用同一插件的单个 OS 进程，仅最终句柄关闭时通知 broker 释放）。实现见 `photo-plugin/src/transport.rs` 与 `photo-plugin/src/process.rs`。
- **旧 NDJSON stdio 已被替代**：2026-12-16 记录的 stdin/stdout 单行 JSON-RPC 与 `protocolVersion = 1` 已弃用；本文其余章节中凡提及「NDJSON」「stdin/stdout 收发协议」的段落均为历史记录，不再代表实现。SDK 示例 `desktop/sdk/examples/process-vision/plugin.py` 已改为连接 `PITTA_SOCKET` 的 Socket 实现。
- **独立推理服务 `photo-inference-broker`**：新增 `crates/photo-inference-broker` 可执行文件，持有唯一的 ORT 环境与 SessionCache，供宿主及其插件共享；宿主主进程不再为插件推理链接 ORT。宿主在首次 `host.inference.*` 请求时惰性启动 broker，传入 `--socket <endpoint>`，并以同一长度前缀 JSON-RPC 2.0 帧通信；连接超时 15s、常规请求超时 300s（`BROKER_REQUEST_TIMEOUT`），`denoise` / `upscale` 为 900s（`BROKER_LONG_REQUEST_TIMEOUT`）。回环 TCP 下 broker 自行绑定 `127.0.0.1:0` 并在 stdout 上报实际端点，宿主与 broker 以一次性令牌完成首帧握手。broker 采用读循环 + 工作线程 + 细粒度槽锁并发模型：按规范化路径缓存 `CatalogDb`；`host.inference.session.open`/`run` 支持 `ep`（`auto`/`cpu`/`directml`）及 `f32`/`i64`/`u8` 张量；`BirdTraceClassifier` 解析清单 `[extensions.routing]` 与设置构造 `StandaloneGuardConfig`；`host.inference.plugin.release` 即使在 `plugin_dir` 为空时也按 `plugin_id` 驱逐 `vision`/`detectors` 槽位。实现见 `photo-plugin/src/broker.rs` 与 `photo-inference-broker/src/lib.rs`。
- **宿主服务（插件 → 宿主）**：`photo-plugin/src/host_services.rs` 分发 `host.*` 请求并注入 `plugin_id` / `plugin_dir`，启动进程时由调用方显式传入权限快照：
  - `host.inference.session.open/run/close` 与 `host.inference.vision.detect/classify/embed/denoise/upscale`（需 `photo.read`；`model_path` 经 canonicalize 约束在 `plugin_dir` 内）；
  - `host.log.write`（宿主日志）；`host.task.progress`（通过 `set_task_progress_listener` 回传进度并同步续期活跃 `BackgroundJobTicket` 心跳）；
  - `host.settings.get/set`（以 `RecognitionHostContext.plugin_settings` 为唯一内存真相源，取消重复 `settings_store`，经 `set_settings_changed_listener` 通知 `photo-ui` 持久化到 `config.toml`）；
  - `host.storage.get/set`（原子写入 `0o600` 临时文件并 `sync_all` + `rename`，落在 `0o700` `<config_dir>/plugin-data/<plugin_id>/`）；
  - `host.library.{list,metadata,observations,global_stats}`、`host.catalog.protection`、`host.ingest.open`、`host.asset.{thumbnail,render}`（`max_side` 上限提升至 `7680` px，均需 `photo.read` 且校验 `rel_path` 禁止绝对路径与 `..`）；
  - `host.audio.recognize`（需同时具备 `photo.read` + `photo.write_metadata`）；`host.records.import`（`dry_run: true` 需 `photo.read` 或 `photo.write_metadata`，落库写入 `dry_run: false` 需 `photo.write_metadata`）。
- **`external-plugins/photo-plugin-vision` 客户端化**：`photo-plugin-vision` 已从 `desktop/crates/` 迁出至 `external-plugins/photo-plugin-vision/`（纳入 `external-plugins/Cargo.toml` 统一 Workspace），移除 ORT / `photo-inference` 依赖，通过全双工 `RpcConnection::serve_from_env` + `HostCaller` 调用 `host.inference.vision.*`，并按 `--mode bioclip|birdtrace|detect|denoise|upscale|tagger` 严格隔离允许的方法集。
- **SCUNet 与模型进程模板及严格驱动白名单**：`external-plugins/pitta.enhance.scunet-psnr/plugin.toml` 与 `external-plugins/pitta.{detector,classifier}.*/` 提供统一 `driver = "process"` 模板（`bin/photo-plugin-vision`）。`ExtensionPointId::supported_drivers()` 对全部 9 个 AI/增强扩展点严格限定为 `&["process"]`（旧 `onnx_*` / `npy_*` 清单在安装校验或扫描时转入 `PluginState::Faulted` 而不静默启用）；`builtin_default_registry()` 包含全部 17 个官方插件元数据（5 个 AI/增强 + 12 个 `pitta.bundled.*` 业务插件），保证 `--no-plugins` 纯宿主包也能在插件市场浏览安装。打包器（现 `tools/pitta-pack`）在 `official` 与 `stage` 下统一读取 `external-plugins/` 进程模板（要求 `--vision-plugin-binary`），不再生成桌面端不可运行的旧内联 ONNX 清单。
- **打包**：`package.sh`、`package-macos.sh`、`package-windows.sh`、`package-windows.ps1` 在打包时构建 `photo-inference-broker` 并复制到主程序同级（AppImage 为 `usr/bin/`，macOS 为 `Contents/MacOS/`）；`--verify-only` 下缺失只提示不失败。
- **第四轮评审修复（2026-12-17）**：`host.inference.plugin.release` 在回收句柄的同时驱逐该插件的 vision / detector 缓存与空闲会话并取消其运行中任务；宿主内部新增 `host.inference.plugin.evict`、`host.inference.cache.clear`、`host.inference.task.cancel`（插件直接调用会被拒绝）。`plugin.evict` 供禁用、卸载、回滚与安装覆盖前同步释放模型文件句柄；界面「释放推理内存」与卸载/更新路径改为关停 broker，下次推理按需重启。`denoise` / `upscale` 支持 `task_id`（格式 `<plugin_id>|<pid>-<seq>`，宿主校验归属）与 `host.inference.task.progress` 分块进度通知，broker 底层取消标志与进度回调已接通；增强适配器在独立线程发起 RPC 并轮询进度与取消。Host 侧宿主服务对 `host.inference.*` / `host.asset.*` 的 `photo.read` 权限检查改为在插件进程启动时快照，避免每次 RPC 读盘。`ProcessClient` 在回环 TCP 下生成一次性令牌经 `PITTA_TOKEN` 下发并校验首帧握手；`HostClient` 延迟队列溢出时对带 `id` 的请求回 `-32001`。UI 后台任务、Slot 渲染与插件点击动作改为后台线程 + 非阻塞轮询（`BackgroundJobTicket` / `RenderTicket`），不再在 GPUI 主线程 `recv_timeout`；`PluginRuntime::register/unregister` 显式关闭旧执行器。视觉编码器独立路径与 `AppState` 初始化 / 重扫均写入 `RecognitionHostContext`，broker 缓存键统一使用 canonicalize 后的插件目录与资产目录；`semantic` / `tagger` / `audio` 载荷统一 base64（`image_png_b64` / `samples_b64`），`photo-plugin-vision` 直接透传不重编 PNG。BirdTrace 模板补齐 `[dependencies]` 与 `[extensions.routing]`，`ProcessClassifier` 支持 routing 阈值、资产版本与飞版原型；`detect_mode` 识别 `RecognizeSpecialist`；`package-windows.ps1` 移除旧 ONNX 回退分支并统一经 `pack-plugin.py` 生成进程模板。

---

## 背景与动机

Pitta（`nest/desktop`）当前将全部检测模型、BioCLIP 2.5 全物种检索矩阵、BirdTrace 鸟类专精模型硬编码进 `photo-recognize::Recognizer`，模型与分类资产总计约 1.26 GB。

### 现有资产实测分布

| 资产路径 | 大小 | 许可 | 消费端 | 现状约束与耦合点 |
|---|---:|---|---|---|
| `models/org_det.onnx`（已迁移外部插件） | 45,685,640 B (~43.6 MiB) | AGPL-3.0 | desktop | 迁出至纯外部插件 `pitta.detector.general/`（配 `class_map.json` + `plugin.toml`，无 `legacy.rs` 回退）；模板在 `external-plugins/pitta.detector.general/` |
| `models/bird_det.onnx`（已迁移外部插件） | 38,051,783 B (~36.3 MiB) | AGPL-3.0 | desktop | 迁出至纯外部插件 `pitta.detector.bird/`（配 `class_map.json` + `plugin.toml`，无 `legacy.rs` 回退）；模板在 `external-plugins/pitta.detector.bird/` |
| `models/bioclip25h_visual_int8.onnx`（已迁移外部插件） | 637,881,455 B (~608.3 MiB) | MIT | desktop | 迁出至外部插件 `pitta.classifier.bioclip25/`（宿主无硬回退） |
| `txt_emb_bioclip-2.5.npy`（已迁移外部插件） | 356,085,888 B (~339.6 MiB) | MIT | desktop | 1024 × 86,935 float32（`imageomics/bioclip-2.5-vith14`）；随 `pitta.classifier.bioclip25` 外部加载 |
| `txt_emb_bioclip-2.5.json`（已迁移外部插件） | 9,292,552 B (~8.9 MiB) | MIT | desktop | 与 `.npy` 列一一对应的七级分类路径与常用名；随 `pitta.classifier.bioclip25` 外部加载 |
| `models/birdtrace.onnx` | 222,385,590 B (~212.1 MiB) | CC-BY-NC-4.0 | desktop / android | `[1, 3, 384, 384]` NCHW `[0.0, 1.0]`，10,480 种；现依赖 BioCLIP 做低分与整图核验 |
| `desktop/data/taxon/birdtrace_map.json` | 2,135,872 B (~2.0 MiB) | CC-BY-NC-4.0 | desktop | schema = 1，10,480 类标签与 `in_china` 标记 |
| 基础名录与地理（**留主程序**） | ~9.0 M | 混合（内置只读） | desktop | `bird_catalog.db` (3.9M)、`zh_names.json` (3.4M)、`bird_countries.json` (1.1M)、`bird_regions.json` (303K)、`taxonomy.json` (86K)、`cn-protection.jsonl` |

### 四大核心驱动力

1. **按需裁剪与轻量分发**：纯看图选片/RAW 调色用户无需下载 1.26 GB 模型；只拍鸟用户无需为 BioCLIP 2.5 承担约 958 MB 磁盘与 ~800 MB 常驻内存；全物种用户才需要装齐 BioCLIP。
2. **许可与签名隔离**：`org_det.onnx` / `bird_det.onnx` 为 AGPL-3.0，`birdtrace.onnx` 为 CC BY-NC 4.0（非商业），主程序（`pitta`）需可脱离特定权重独立分发。同时 Linux AppImage 为只读 SquashFS、macOS `.app` 受 `codesign` 封印，用户增删插件必须落在独立可写目录。
3. **无 BioCLIP 独立运行**：当前 `ClassifierMode::BirdTraceOnly` 在 `pipeline.rs` 中仍调用 `classifier`（BioCLIP）做低分鸟框核验、低置信回验与整图兜底。把 BioCLIP 拆成可选插件后，BirdTrace 必须具备独立防误检能力。
4. **可扩展生态**：为后续昆虫/植物/真菌垂类 ONNX 模型、全球/区域 BioCLIP 标签包、BirdNET v2.4 鸟声识别（`audio.rs` 已预留）以及第三方交互面板与在线识别源提供统一底座。

---

## 核心架构决策

### 已锁定决策（D1–D5）

| 编号 | 决策项 | 锁定结论 | 架构约束 |
|---|---|---|---|
| **D1** | 发布包形态 | **双形态并行**：轻量核心版（~70 MB，0 AI 模型）+ 观鸟预装版（~320 MB，内置鸟类专精）；全物种 BioCLIP 作为按需插件包 | 三端打包脚本新增 `--profile core \| bird \| full`；`<data_root>/plugins/` 为只读预装层 |
| **D2** | BioCLIP 拆包粒度 | **纯外部单包合并**：`pitta.classifier.bioclip25`（~958 MiB），在同目录同一 `plugin.toml` 内同时声明 `recognize.visual_embedder` 与 `recognize.taxon_index`，无 `legacy.rs` 宿主回退 | `pitta.classifier.bioclip25` 单开关启停/校验/卸载；视觉与标签共享 `embed_space = "bioclip-2.5-vit-h-14"`，可安装第三方或垂类扩展包同点接入 |
| **D3** | 存量功能架构模型 | **对标 IntelliJ IDEA「微内核 + 插件（Extension Points）」**：宿主仅留浏览/RAW 暗房/单轨 DB 微内核，设计定稿时的 10 大业务模块（现行 12 个业务插件，见 2026-12-16 演进说明）全部收敛为实现标准扩展点的插件（2026-12-17 起改为外部插件包 `pitta.bundled.*`） | 业务插件与模型插件共用同一扩展点注册表，均可在插件管理页独立启停（绝不删库）；保留「纯摄影 / 观鸟」一键工作流预设 |
| **D4** | 代码与动态 UI 运行时 | **两阶段演进（2026-12-16 修订，2026-12-17 传输更新）**：Phase 1–2 落声明式 `plugin.toml`（扩展点绑定 + 静态参数/模板/动作贡献）；代码插件为**原生进程 JSON-RPC 2.0（无沙箱）**，传输已由 NDJSON stdin/stdout 改为本地 Socket 长度前缀双向协议（见 2026-12-17 落地记录），原定 Phase 3 WASM Component 运行时已放弃 | `photo-plugin` 提供 `ProcessClient` / `ProcessExecutor` 与 `UiNode` / `HostEffect` 数据模型；宿主握画笔，插件输出 `UiNode` 树与受控 `HostEffect`；WIT 仅保留历史契约 |
| **D5** | 获取与安装通道 | **IDEA 式统一插件管理页（`市场` / `已安装`）**：支持在线源 `registry.json` 搜索下载、本地 `.pp`/目录安装、内置插件启停与就地配置 | 将 `ureq`、`sha2`、`zip` 统一收归根 `[workspace.dependencies]`；遵循 Dynamic Plugins 免重启热生效 |

### 被否决的选项

| 方案 | 否决理由 |
|---|---|
| Rust `cdylib` 动态库插件 | Rust 无稳定 ABI，升级 `rustc` 或依赖版本即崩溃；破坏 macOS 公证且插件崩溃直接拖垮 GPUI 主进程 |
| 内嵌 WebView 渲染插件 UI | 与 Pitta 单进程 GPUI 架构冲突，带来额外进程与内存开销，无法对齐 0.5px 暗房双区主题 |
| 内嵌 QuickJS 替代 WASM WIT | 选定 WASM Component（D4）以支持 Rust / TypeScript / TinyGo 多语言强沙箱编译，跨三端单文件分发 |
| 内嵌 WASM Component 沙箱运行时（原 D4 Phase 3 方案） | 2026-12-16 用户决定放弃：插件需自行实现推理与任意逻辑，宿主不再提供 `wasmtime` 沙箱；代码插件改为原生进程 JSON-RPC 2.0（无沙箱、当前用户权限；传输在 2026-12-17 由 NDJSON 改为本地 Socket），WIT 仅留历史契约与 `\0asm` 预检 |
| 单一全量安装包 + 运行时删文件 | AppImage 只读 SquashFS 与 macOS 已签名 `.app` 无法在应用内删除包内权重文件 |

---

## 总体架构与 Workspace 边界

在 `desktop/Cargo.toml` 新增纯管理 crate **`photo-plugin`**（不引入 `ort` 与 `gpui` 依赖，保持全同步与 [ADR 0001](0001-layered-crates.md) 单向 DAG）：

```text
                    ┌─────────────────────────────────────────┐
                    │              photo-domain               │
                    │  Capture, Recognition, PhotoEmbedding   │
                    └────┬──────────────┬──────────────┬──────┘
                         │              │              │
                         ▼              ▼              ▼
                  ┌─────────────┐ ┌───────────┐ ┌─────────────┐
                  │photo-config │ │photo-plugin│ │photo-engine │
                  │TOML + 策略  │ │清单/装卸/IR│ │同步引擎/DB  │
                  └──────┬──────┘ └─────┬─────┘ └──────┬──────┘
                         │              │              │
                         │              ▼              │
                         │      ┌──────────────┐       │
                         │      │photo-recognize│◄─────┘ (解码调用)
                         │      │动态装配/驱动/ │
                         │      │独立防误检守卫 │
                         │      └───────┬──────┘
                         │              │
                         ▼              ▼
                  ┌───────────────────────────────────────────┐
                  │                 photo-ui                  │
                  │GPUI 前端：插件管理页 / 扩展点挂载 / IR渲染│
                  └───────────────────────────────────────────┘
```

### `crates/photo-plugin` 模块清单

| 模块文件 | 职责 | 关键对外类型 | 关键依赖 |
|---|---|---|---|
| `src/lib.rs` | 门面导出与统一错误枚举 | `PluginError`, `PluginManager` | `thiserror` |
| `src/manifest.rs` | `plugin.toml`（schema v1：`[[extensions]]` / `[[actions]]`）与版本区间解析 | `PluginManifest`, `ExtensionDecl`, `ActionDecl` | `serde`, `toml`, `semver` |
| `src/extension_points.rs` | 37 类标准扩展点描述符（设计定稿 22 类）、`HostSupport` / 驱动白名单安装校验与动作组（Action Groups） | `ExtensionPointId`, `ExtensionPointDescriptor`, `HostSupport`, `ActionGroupId`, `validate_manifest_extensions` | `photo-domain` |
| `src/plugin_ids.rs` | 12 个官方业务插件 ID 常量与观鸟工作流分组判定 | `BIRDING_ATLAS_ID`, `BIRDREPORT_SYNC_ID`, `is_birding_workflow_plugin`, `enables_birding_workflow` | 无 |
| `src/capabilities.rs` | 宿主/插件间 SemVer 兼容判定、依赖拓扑解析、连带启停与统一能力快照（启用插件、绑定与动作查询） | `EffectiveCapabilities`, `ExtensionBinding`, `BoundAction`, `CompatibilityReport`, `BundleSpec` | `photo-domain`, `semver` |
| `src/registry.rs` | 分层目录扫描、升级后越界插件自动隔离（`Incompatible`）与代数计数 | `PluginRegistry`, `InstalledPlugin`, `PluginOrigin` | `std::fs`, `semver` |
| `src/legacy.rs` | 将既有 `models/` + `data/taxon/` 散放资产映射为虚拟已装插件 | `synthesize_legacy_plugins` | `photo-plugin::manifest` |
| `src/installer.rs` | `.pp` 路径穿越拦截、`.staging` 原子解压、单版本 `.backup` 回滚与校验；`.ppb` 套装包（`ppb.toml` + `plugins/*.pp`）预览与逐个安装 | `install_archive`, `preview_bundle_archive`, `install_bundle_archive`, `rollback_plugin`, `uninstall_plugin` | `zip`, `sha2` |
| `src/transport.rs` | 本地 Socket 与长度前缀 JSON-RPC 2.0 帧（UDS / 回环 TCP；全双工并发插件服务器 `serve_from_env` + `HostCaller`） | `RpcConnection`, `HostCaller`, `HostClient`, `SocketListener`, `SocketStream`, `write_frame`, `read_frame`, `RpcError` | `std::os::unix::net`, `std::net`, `serde_json` |
| `src/process.rs` | 原生进程插件运行时、引用计数共享进程池、`initialize` 握手、请求超时与错误映射 | `ProcessClient`, `ProcessPool`, `SharedProcessClient`, `shared_process_client`, 方法常量, `DEFAULT_PROCESS_TIMEOUT_MS`, `PROCESS_PROTOCOL_VERSION` | `photo-plugin::transport`, `std::process`, `serde_json`, `tracing` |
| `src/host_services.rs` | 宿主服务分发：`host.inference.*`、`host.library.*`、`host.asset.*`、`host.catalog.protection`、`host.audio.recognize`、`host.records.import`、`host.ingest.open`、`host.storage.*`、`host.settings.*`、`host.task.progress`、`host.log.write` | `HostServiceHandler`, `dispatch_host_service`, `update_recognition_host_context`, `set_settings_changed_listener`, `set_task_progress_listener` | `photo-plugin::broker`, `tracing` |
| `src/broker.rs` | 宿主侧推理服务客户端：惰性启动 `photo-inference-broker` 并转发 `host.inference.*` | `handle_inference`, `BROKER_BINARY_NAME` | `photo-plugin::transport`, `std::process` |
| `src/runtime.rs` | 插件执行器抽象、声明式与进程 UI 执行器、200ms UI 熔断与 30s 后台超时、权限守卫、历史 WASM 魔数预检 | `PluginExecutor`, `ProcessExecutor`, `DeclarativeExecutor`, `PluginRuntime`, `UiRenderOutcome`, `WasmAbiValidator` | `photo-plugin::process`, `ui_ir` |
| `src/remote.rs` | `registry.json` 多版本 `releases[]` 最优兼容版挑选、镜像回退与流式下载 | `RemoteRegistry`, `ResolvedRelease`, `download_plugin` | `ureq`, `sha2`, `semver` |
| `src/ui_ir.rs` | 静态 Schema 表单与 WIT 对齐的声明式 UI 节点/副作用定义 | `UiContribution`, `UiNode`, `UiEvent`, `HostEffect` | `serde`, `serde_json` |

> **Workspace 依赖与 Debug 构建约束**：遵循 [ADR 0001](0001-layered-crates.md)，将 `semver`、`sha2`（消除现行 `photo-engine` `0.10` 与 `photo-recognize` `0.11` 的版本分裂）、`ureq`、`zip` 统一提升至 `desktop/Cargo.toml` 的 `[workspace.dependencies]`；同时为 `sha2`、`crc32fast`、`flate2` 增配 `[profile.dev.package.*] opt-level = 3`，防止 debug 构建下校验 600 MiB+ `.pp` 出现秒级卡顿。

### `crates/photo-plugins` 插件驱动目录（2026-12-16 增量）

插件侧的驱动实现集中在独立的 `photo-plugins` crate，宿主 crate 只保留扩展点协议与底层能力（如解码门控状态、GeoJSON 解析、EXIF provider、模板渲染、JPEG/PNG 编码器）。当前模块：

- `enhance/denoise.rs`、`enhance/upscale.rs`：`enhance.denoiser` / `enhance.upscaler` 的进程适配器（`driver = "process"`，经 `ProcessClient` 调用插件进程；旧 `onnx_tiled_rgb` 驱动已迁出宿主）；
- `export/transcoder.rs`：`export.transcoder` 的 JPEG/PNG 驱动选择；
- `export/naming_token.rs`：`export.naming_token` 的声明式 token 收集；
- `edit/preset.rs`：`edit.preset` 的声明式调色预设解析；
- `metadata/exif_provider.rs`：`metadata.exif_provider` 的 exiftool/FlashRaw 驱动装配；
- `geo/region_provider.rs`：`geo.region_provider` 的 GeoJSON 省界覆盖层加载；
- `decode/provider.rs`：`decode.provider` 绑定到引擎解码门控的映射；
- `events/planner.rs`：`event.hook` / `automation.trigger` 的事件匹配、模板渲染与启动自动化规划。

依赖方向：`photo-plugins` → `photo-engine` / `photo-recognize` / `photo-plugin` / `photo-config`；`photo-ui` → `photo-plugins`。

---

## 微内核边界、扩展点体系与插件规划（对标 IntelliJ IDEA）

借鉴 IntelliJ IDEA 的 **`Platform Core + Extension Points + Bundled Plugins + Downloaded Plugins`** 架构：
- **Platform Core（不可拆宿主微内核）**：仅保留目录扫描与存储卡检测（`scanner`/`removable`）、RAW/常规图解码与母版缓存（`flashraw`/`thumbnail`）、单轨文件夹库与撤销栈（`folder_db`/`undo`）、基础网格/预览/幻灯片/星级旗标色标筛片、无损曝光色彩裁切暗房（`adjustments`/`crop`）、基础 JPEG/TIFF 缩放导出（`convert`）以及插件内核与 GPUI 壳体。
- **External Business Plugins（业务插件全部进程化外置）**：原 12 个 `pitta.bundled.*` 业务模块均已迁出宿主，改由 `external-plugins/pitta.bundled.*/plugin.toml`（`driver = "process"`）与 `external-plugins/` 统一 Cargo Workspace 下的 9 个进程二进制分发，所有 profile（除 `--no-plugins`）预装到 `<data_root>/plugins/`（`Preinstalled` 层）；在插件管理页可独立启停与配置（禁用绝不删库）。
- **Model / Process Plugins（模型与进程插件，`EnvOverride | UserDownloaded | Preinstalled | LegacyMapped`）**：AI 模型权重包、区域标签包、出图模板包与原生进程第三方插件（原 Phase 3 WASM 方案，2026-12-16 改为 `[process]`），与业务插件挂载相同的扩展点。

### 37 个标准扩展点（Extension Points Registry；下表为 2026-12-15 设计定稿历史表）

> **历史文件表说明**：下表保留 2026-12-15 设计定稿时的 22 个扩展点与原始宿主源码锚点（其中多数业务模块已于 2026-12-17 迁出宿主并进程化至 `external-plugins/photo-plugin-*`）。现行 37 个扩展点、`HostSupport` 与 `supported_drivers()` 以代码 `desktop/crates/photo-plugin/src/extension_points.rs` 和 `desktop/sdk/README.md` §2 为准；9 个新增扩展点见前文「2026-12-16 演进说明」；`ui.action` 已标为 `Deprecated`，新插件动作统一用 `[[actions]]`。

| 领域 | 扩展点 ID (`point`) | 对应现行代码锚点 | 宿主契约 / 内置驱动 | 插件可扩展内容 |
|---|---|---|---|---|
| **AI 与多模态** | `recognize.detector` | `photo-recognize/src/detect.rs` | `OnnxYoloDetector` / `onnx_yolo`（兼容 `yolo_custom`, `yolo_oiv7`, `yolo_coco`） | 声明 `class_map_file`、`input_size`、`output_layout`、`box_coords`、抑制/折叠开关、`is_bird_specialist` 与 `[[settings_schema]]` 的通用/专职检测 ONNX |
| **AI 与多模态** | `recognize.visual_embedder` | `photo-recognize/src/semantic.rs` | `VisualEmbedder` / `onnx_clip_visual` | BioCLIP 2.5 或新视觉特征编码器 |
| **AI 与多模态** | `recognize.taxon_index` | `photo-recognize/src/bioclip.rs` | `Classifier` / `npy_cosine_index` | 中国/全球/区域零样本检索矩阵与标签包 |
| **AI 与多模态** | `recognize.specialist` | `photo-recognize/src/birdtrace.rs` | `Classifier` / `onnx_softmax_classifier`（`wasm` 为 Phase 3 设计，当前白名单不含） | BirdTrace 及昆虫/植物/真菌闭集精认模型或在线源 |
| **AI 与多模态** | `recognize.text_semantic` | `semantic.rs`, `semantic_search.rs` | `SemanticTextBackend` / `onnx_clip_text` | 自然语言文本塔与行为姿态概念原型库 |
| **AI 与多模态** | `recognize.audio_classifier` | `photo-recognize/src/audio.rs` | `AudioRecognizer` / `onnx_birdnet_v24`（`wasm` 未接线） | BirdNET v2.4 鸟声与蛙鸣/虫鸣滑窗识别 |
| **AI 与多模态** | `recognize.image_tagger` | `photo-recognize/src/tagger.rs` | `ImageTagger` / `builtin_heuristic_bif`, `embedding_prototype_tagger`, `onnx_multilabel_tagger`, `onnx_softmax_tagger` | 飞版姿态、图像概念原型与自定义多标签打标（独立持久化 `photo_tags`） |
| **名录与选片** | `taxonomy.catalog_provider` | `catalog.rs`, `lifer.rs` | `CatalogOverlay` / `sqlite_builtin`, `declarative_json` | 地方俗名、全球多语种名录、IUCN/保护名录叠加包 |
| **名录与选片** | `cull.quality_scorer` | `photo-engine/src/quality.rs` | `QualityScorer`（输出命名指标 0..100） | 主体锐度/鸟眼/飞版分；可扩展人像闭眼、微距景深分 |
| **名录与选片** | `cull.burst_policy` | `auto_cull.rs`, `model/best_frame.rs` | `CullPolicy`（干跑计划 + 豁免谓词） | 三档初筛与国保豁免；可扩展微距栈/星空初筛策略 |
| **名录与选片** | `inspection.duplicate_finder` | `photo-engine/src/phash.rs` | `DuplicateAnalyzer` | dHash 汉明聚类；可扩展视觉向量近重复聚类 |
| **导入导出与协同** | `ingest.source` | `ingest.rs`, `import_ledger.rs` | `IngestSourceProvider` | SD/目录增量导入；可扩展相机 PTP/MTP、FTP 热目录 |
| **导入导出与协同** | `record.importer` | `photo-engine/src/import_records.rs` | `RecordImporter`（解析至统一观测记录） | eBird / 中国观鸟记录中心；可扩展 iNaturalist、懂鸟 |
| **导入导出与协同** | `record.exporter` | `photo-engine/src/export_ebird.rs` | `RecordExporter`（聚合生成导出文件列表） | eBird CSV / 记录中心格式；可扩展 DarwinCore、GPX/KML |
| **导入导出与协同** | `export.archiver` | `photo-engine/src/archive_export.rs` | `ArchiveTarget` | 本地目录/命名模板归档；可扩展 WebDAV/S3/NAS 归档 |
| **导入导出与协同** | `metadata.sidecar` | `photo-engine/src/xmp_export.rs` | `SidecarHandler` | Adobe XMP 旁车合并；可扩展 Capture One 旁车、GPS 脱敏 |
| **导入导出与协同** | `studio.template` | `photo-engine/src/studio.rs` | `StudioTemplateProvider` / `builtin_studio_templates`, `declarative_json`（`wasm` 为 Phase 3 设计） | EXIF 边框水印与拼图卡；可扩展赛事投稿框、学术标本卡 |
| **导入导出与协同** | `external.tool` | `xmp_export.rs`, `photo-config` | `ExternalToolRunner`（命令行模板 + 回扫） | 外部编辑器打开；可扩展 Topaz/DxO 批降噪管道 |
| **导入导出与协同** | `sync.provider` | `photo-engine/src/nest_sync.rs` | `SyncProvider` | Nest/Plume 个人记录同步；可扩展 WebDAV/Obsidian 同步 |
| **视图与交互壳体** | `ui.center_view` | `activity_rail.rs`, `stats.rs`, `map.rs`, `app_state.rs` | `ViewMode` 挂载点（左侧 `38px` 垂直活动轨） | 一级主视图切换（名录、足迹地图、第三方全屏分析视图，零顶栏水平膨胀） |
| **视图与交互壳体** | `ui.tool_window` | `tool_stripe.rs`, `activity_rail.rs`, `views/dock_panels.rs` | `DockPanelKind`（支持 `placement = "right" \| "bottom" \| "left"`） | 右侧边条面板（`240–480px`）、底部宽幅抽屉（`160–320px` 声纹频谱台）或左栏导航面板 |
| **视图与交互壳体** | `ui.inspector_section` | `views/right_panel/info.rs` | 信息面板只读/交互键值卡片段 | 物种保护卡、环志/物候信息段、气象潮汐补充段 |
| **视图与交互壳体** | `ui.canvas_overlay` / `ui.map_layer` / `ui.smart_filter` / `ui.action` / `ui.settings` | `grid.rs`, `preview.rs`, `map.rs`, `left_panel.rs`, `filter_bar.rs`, `command_palette.rs`, `context_menu.rs`, `settings.rs` | 缩略图徽标、预览归一化框、地图图层、左栏快捷智能视图、分层动作组/命令面板与配置表单 | Lifer 徽标、保护区地图图层、快捷视图计数项、分组工具菜单/右键动作与快捷键 |

### 存量功能业务插件清单（12 个 `pitta.bundled.*` 外部进程业务插件；原宿主模块列为历史迁移映射）

> **历史映射说明**：下表「原宿主模块（历史）」记录 2026-12-15 拆分前的宿主源码位置；2026-12-17 起全部 12 个插件均以 `driver = "process"` 外部进程插件运行，实现迁入 `external-plugins/photo-plugin-{atlas,footprint,records,tools,vision,studio,xmp,archive,birdreport}/`（统一归入 `external-plugins/Cargo.toml` Workspace），清单模板在 `external-plugins/pitta.bundled.*/plugin.toml`。

| 插件 ID | 名称 | 原宿主模块（历史） / 现行进程 crate | 实现的核心扩展点 | 默认状态与禁用后表现 |
|---|---|---|---|---|
| `pitta.bundled.birding-atlas` | 观鸟名录与新种保护体系 | `stats.rs`, `lifer.rs`, `model/atlas.rs` | `ui.center_view`, `taxonomy.catalog_provider`, `ui.canvas_overlay`, `ui.smart_filter` | 自动（装有鸟类包或 `global.db` 有记录时启用）；禁用后隐藏左活动轨「名录」、左栏快捷视图「个人新种/重点保护」、Lifer/国保徽标与新种 Toast |
| `pitta.bundled.footprint-map` | 离线足迹地图 | `views/map.rs`, `geo.rs`, `china_svg.rs` | `ui.center_view`, `ui.map_layer` | 默认启用；禁用后隐藏左活动轨「地图」视图（处于地图视图时自动退回 `Grid`） |
| `pitta.bundled.birding-records` | 观鸟记录互通（eBird / 记录中心） | `export_ebird.rs`, `import_records.rs` 及对应弹窗 | `record.exporter`, `record.importer`, `ui.action` | 与 `birding-atlas` 联动启用；禁用后从顶栏 `导入 ▾` 与动作栏 `导出与互通 ▾` 隐藏观鸟台账入口 |
| `pitta.bundled.smart-cull` | AI 画质评分与连拍初筛 | `quality.rs`, `auto_cull.rs`, `best_frame.rs` | `cull.quality_scorer`, `cull.burst_policy`, `ui.action` | 默认启用；禁用后隐藏 `初筛与查重 ▾` 中的连拍选优、智能初筛与画质分评估入口（已与姿态/飞版解耦） |
| `pitta.bundled.bird-pose-tagger` | 鸟类姿态判定（飞版 BIF） | `quality.rs::score_bird_in_flight_image`, `tagger.rs` | `recognize.image_tagger`, `ui.smart_filter`, `ui.canvas_overlay` | 属观鸟工作流（`is_birding_workflow = true`）；启用后在图库标注与左栏展示「飞版 BIF」，支持阈值/角标开关配置，禁用后隐藏飞版快捷视图与芯片 |
| `pitta.bundled.duplicates` | 近重复照片检测 | `phash.rs`, `duplicates_dialog.rs` | `inspection.duplicate_finder`, `ui.action` | 默认启用；禁用后隐藏 `初筛与查重 ▾` 中的「近重复」入口 |
| `pitta.bundled.export-studio` | 出图工坊（水印与拼图卡） | `studio.rs`, `studio_dialog.rs` | `studio.template`, `ui.action` | 默认启用；同时作为宿主容器承接外部插件注册的新增 `studio.template` |
| `pitta.bundled.xmp-interop` | XMP 旁车与外部编辑器 | `xmp_export.rs`, 右键外部编辑器菜单 | `metadata.sidecar`, `external.tool`, `ui.action` | 默认启用（含 `include_ai_tags` 设置，默认 `false` 仅导出人工关键词与物种）；禁用后隐藏导出 XMP 与「在外部编辑器打开」 |
| `pitta.bundled.archive-ingest` | 存储卡增量导入与模板归档 | `ingest.rs`, `import_ledger.rs`, `archive_export.rs` | `ingest.source`, `export.archiver`, `ui.action` | 默认启用；禁用归档子项后仅保留基础格式转换导出 |
| `pitta.bundled.nest-sync` | Nest 四端个人记录同步 | `nest_sync.rs`, `settings.rs` 同步页 | `sync.provider`, `ui.settings` | 默认启用（未配置账号时静默待命）；禁用后隐藏同步设置与后台同步动作 |
| `pitta.bundled.multimodal-media` | 视频与鸟鸣录音预览 | `media_preview.rs`, 音频频谱/波形预览 | `ui.inspector_section`, `ui.tool_window` | 默认启用；通过 `placement = "bottom"` 底部宽幅工具抽屉为 `recognize.audio_classifier` 声纹插件提供时间轴频谱挂载底座 |
| `pitta.bundled.birdreport-sync` | 观鸟记录中心（`birdreport.cn`） | `birdreport.rs`, `views/birdreport.rs`, `birdreport_{login,bind}_dialog.rs` | `ui.center_view`, `sync.provider`, `ui.inspector_section`, `ui.settings`, `ui.action` | 属观鸟工作流（`is_birding_workflow = true`）；启用后在左活动轨增加「观鸟记录中心 (Alt+5)」图标，支持登录/同步 `birdreport.cn` 报告、照片库 EXIF 扫描、整份大记录或鸟种细记录双向绑定，以及多鸟同框非破坏追加反写；禁用后隐藏入口与侧边栏图标（已同步数据与绑定保留） |

### 官方原子插件包清单（2026-12-17 桌面端均以 `driver = "process"` + `bin/photo-plugin-vision` 打包）

| 插件 ID | 包含文件 | 体积 | 许可 | 依赖与协作关系 | 预估常驻内存 |
|---|---|---:|---|---|---:|
| `pitta.detector.general` | `org_det.onnx`, `class_map.json`, `bin/photo-plugin-vision`, `plugin.toml` | ~43.6 MiB | AGPL-3.0 | 无强依赖；进程模板在 `external-plugins/pitta.detector.general/plugin-process.toml`（无 `legacy.rs` 映射） | ~120 MB |
| `pitta.detector.bird` | `bird_det.onnx`, `class_map.json`, `bin/photo-plugin-vision`, `plugin.toml` | ~36.3 MiB | AGPL-3.0 | 无强依赖；专职鸟与哺乳高召回进程模板在 `external-plugins/pitta.detector.bird/plugin-process.toml`（无 `legacy.rs` 映射） | ~100 MB |
| `pitta.classifier.birdtrace` | `birdtrace.onnx`, `birdtrace_map.json` | ~214.1 MiB | CC-BY-NC-4.0 | `recommends = ["pitta.detector.bird"]`, `enhances = ["extension:recognize.taxon_index(can_verify_coarse=true)"]` | ~280 MB |
| `pitta.classifier.bioclip25` | `bioclip25h_visual_int8.onnx`, `txt_emb_bioclip-2.5.{npy,json}`, `VERSION` | ~956.8 MiB | MIT | `recommends = ["pitta.detector.general@^1.0"]`；同时提供 `recognize.visual_embedder` 与 `recognize.taxon_index`（`embed_space = "bioclip-2.5-vit-h-14"`），独立外部插件无宿主目录回退 | ~1010 MB |
| `pitta.semantic.bioclip25-text` | `bioclip25h_text.onnx`, 词表与补充概念原型（未来可选） | 按包 | MIT | `requires = ["extension:recognize.visual_embedder(embed_space=bioclip-2.5-vit-h-14)"]` | ~180 MB |
| `pitta.audio.birdnet-v24` | `birdnet_v24.onnx`, 标签表（Phase 3） | 待确认 | CC-BY-NC-4.0 | 独立运行，挂接 `AudioRecognizer` | ~150 MB |

> 注：
> 1. 基础名录 `bird_catalog.db`、中文名全量映射 `zh_names.json`、国家/省级分布 `bird_countries.json` / `bird_regions.json`、分类树 `taxonomy.json` 与保护名录 `cn-protection.jsonl`（合计约 9 MB）保留在主程序 `<data_root>/data/`（及 `data/taxon/`）中，确保无 AI 插件时手动物种标注（`Shift+K`）、鸟种名录与保护级别检索完全可用。
> 2. **双目录资产解析契约**：`BioClipAssets::load(plugin_dir, builtin_data_dir)` 采用「插件目录优先、宿主 `data/` 回退」——`txt_emb_*.{npy,json}` 从 `plugin_dir` 读取，而 `zh_names.json`、`bird_regions.json`、`bird_countries.json`、`taxonomy.json` 先查 `plugin_dir`（允许全球/区域/垂类标签包自带覆盖），缺省自动回退读取宿主 `builtin_data_dir`，避免标签包迁出 `data/taxon/` 后丢失中文名与省级/国家地理先验。

### 推荐套装（Meta-Bundles）

面向普通用户屏蔽原子拆分细节，在「插件管理 → 市场」页顶部展示三张场景套装：

| 套装 ID | 界面名称 | 包含原子插件 | 下载体积 | 适用场景 |
|---|---|---|---:|---|
| `bundle.birding` | 观鸟专精套装 | `pitta.detector.bird` + `pitta.classifier.birdtrace` | ~250 MiB | 专注拍鸟用户，开箱即用 10,480 种鸟类精认 |
| `bundle.all-species` | 自然博物全物种套装 | `pitta.detector.general` + `pitta.classifier.bioclip25` | ~1.00 GB | 花草、昆虫、真菌、哺乳等全物种零样本识别与以图搜图 |
| `bundle.full-synergy` | 全能协同套装 | 上述全部 4 个插件 | ~1.25 GB | 鸟类精认 + BioCLIP 交叉核验 + 全物种识别 + 语义搜图 |

---

## 插件包规范、分层目录与分发契约

### 分层扫描与优先级

启动与热重载按以下优先级合并扫描，同 `id` 高优先级覆盖低优先级：

| 优先级 | 目录来源 (`PluginOrigin`) | 路径定位规则 | 读写属性 | 用途 |
|---:|---|---|---|---|
| 1 | 环境变量覆盖 (`EnvOverride`) | `PITTA_PLUGINS_DIR` | 读写 | 开发调试、CI、无头冒烟隔离 |
| 2 | 用户已下载层 (`UserDownloaded`) | 便携（严格复用 `photo_config::is_portable_mode()`：未设 `PHOTO_CONFIG_DIR` / `XDG_CONFIG_HOME` 且存在 `<exe_dir>/PT.toml`）：`<exe_dir>/plugins/`；Linux：`$XDG_DATA_HOME/pitta/plugins/`（默认 `~/.local/share/pitta/plugins/`）；Windows：`%LOCALAPPDATA%\pitta\plugins\`；macOS：`~/Library/Application Support/pitta/plugins/` | **读写（默认安装目标）** | 在线市场下载、离线 `.pp` 导入、覆盖升级预装包 |
| 3 | 随包预装层 (`Preinstalled`) | `<data_root>/plugins/`（AppImage `$APPDIR/usr/share/pitta/plugins/`、macOS `Contents/Resources/plugins/`） | 只读 | `core`（12 业务插件）/ `bird` / `full` 预装包（`--no-plugins` 时为空） |
| 4 | Legacy 兼容桥 (`LegacyMapped`) | `<data_root>/models/` + `<data_root>/data/taxon/` | 只读回退 | 仅当 1–3 层均未覆盖对应组件时生效，保证老目录过渡 |
| ~~5~~ | ~~宿主内置插件层 (`Bundled`)~~（历史，2026-12-17 移除） | ~~编译期内建静态描述符~~ | — | 12 个 `pitta.bundled.*` 业务插件已全部外置为 `Preinstalled` / `UserDownloaded` / `EnvOverride` 进程插件，状态仍持久化于 `config.toml` 的 `[plugins.disabled]` |

> - **`data_root()` 定位下沉与脱钩 `models/`**：现行 `photo-ui::state::app_state::data_root()` 以 `dir.join("models").exists()` 作为唯一探测判据，在 `--profile core`（无 `models/`）与 `--profile bird`（模型位于 `plugins/`）下会直接返回 `None`。Phase 1 将 `data_root()` 下沉至 `photo-config`，探测判据改为 `data/bird_catalog.db` 或 `plugins/` 存在（向下兼容 `models/`），保证基础名录、保护级别与预装插件层在所有发行包形态下稳定解析。
> - **无头冒烟与配置隔离**：大体积插件绝不放入 `~/.config/pt`（`config_dir()`），避免污染配置备份或触发 Windows `%APPDATA%` 漫游同步；`photo_ui::app::prepare_headless_smoke()` 在未显式传入 `PITTA_PLUGINS_DIR` 时默认指向隔离临时目录，防止冒烟误读/误写宿主真实用户插件层或便携目录。

### `.pp` 格式与解压布局

- **归档格式**：标准 ZIP 文件重命名为 `.pp`；`.onnx`、`.data`、`.npy` 等不可压二进制使用 `Stored`（0 压缩）写入，避免解压卡顿与临时内存峰值；`plugin.toml`、`.json` 使用 `Deflate`。
- **目录结构**：安装后独立落盘于 `<user_plugins_dir>/<plugin_id>/`，禁止跨目录写文件。

```text
<user_plugins_dir>/
├── pitta.classifier.birdtrace/
│   ├── plugin.toml
│   ├── birdtrace.onnx
│   └── birdtrace_map.json
└── pitta.classifier.bioclip25/
    ├── plugin.toml
    ├── bioclip25h_visual_int8.onnx
    ├── txt_emb_bioclip-2.5.npy
    ├── txt_emb_bioclip-2.5.json
    └── VERSION
```

### `plugin.toml`（Schema v1，对标 IDEA `plugin.xml`）字段规范

| 字段 / 段 | 类型 | 必填 | 说明 |
|---|---|---|---|
| `schema` | `u32` | 是 | 清单版本号，固定为 `1` |
| `id` | `string` | 是 | 全局唯一反向域名标识（仅 `[a-z0-9._-]`，防路径穿越，对标 IDEA `<id>`） |
| `name` / `version` / `category` | `string` | 是 | 展示名、SemVer 版本号与分类（`recognition` / `taxonomy` / `culling` / `interop` / `studio` / `view` / `sync`） |
| `vendor` / `summary` | `string` | 否 | 作者/组织标识与单行简介 |
| `pitta_version` | `string` (`VersionReq`) | 是 | 兼容宿主 SemVer 区间（对标 IDEA `since-build` + `until-build`，如 `">=0.2.0, <2.0.0"` 或 `"~0.3.0"`）；兼容旧单边字段 `min_pitta_version` |
| `wit_world` / `onnx_opset` | `string` / `u32` | 否 | 运行时 ABI 约束：`wit_world` 为历史 WASM 字段（`"pitta:plugin@0.1.0"`，仅魔数预检，不执行）；ONNX 包声明算子集版本（如 `18`）防低版 `ort` 加载崩溃 |
| `[process]` | `table` | 否 | 原生进程插件配置：`command`、`args`、`env`、`timeout_ms`（默认 `330000`）。声明 `driver = "process"` 的扩展点必须提供；无沙箱，以当前用户权限运行 |
| `license` / `commercial_ok` | `string` / `bool` | 是 | 许可标识与商用许可标记，同步在插件详情页显式标注 |
| `targets` | `string[]` | 否 | 消费端标记，如 `["desktop"]` 或 `["desktop", "android"]` |
| `permissions` | `string[]` | 否 | 权限白名单（Phase 3 强制校验，见下文） |
| `dependencies.requires` | `string[]` | 否 | 强依赖（支持带 SemVer 约束的插件 `id@^1.0` 或 `extension:<point>(param=val)`，对标 `<depends>`） |
| `dependencies.recommends` / `enhances` | `string[]` | 否 | 可选协同依赖（同样支持 `@<VersionReq>`，缺省可装，UI 提示一键补齐） |
| `[[extensions]]` | `table[]` | 是 | 挂载到标准扩展点（`point = "..."`）、宿主驱动类型、预处理/路由或模板参数（对标 `<extensions>`） |
| `[[actions]]` | `table[]` | 否 | 挂载到宿主命名动作组（`add_to_group`、`when` 条件表达式、默认 `shortcut`，对标 `<actions>`） |
| `[[files]]` | `table[]` | 是 | 包内受校验文件清单（`path`、`size_bytes`、`sha256`） |

> **示例说明（历史静态驱动写法）**：下方示例 A、B 保留 2026-12-15 的字段结构示意；2026-12-17 桌面端官方模板均已改为 `driver = "process"` 并附 `[process] command = "bin/photo-plugin-vision"`，现行模板见 `external-plugins/pitta.classifier.{birdtrace,bioclip25}/plugin.toml`。

**示例 A：`pitta.classifier.birdtrace/plugin.toml`（历史字段示意）**

```toml
schema = 1
id = "pitta.classifier.birdtrace"
name = "BirdTrace 鸟类专精识别"
version = "1.0.0"
category = "recognition"
vendor = "Pitta Official"
pitta_version = ">=0.2.0, <2.0.0"
onnx_opset = 18
license = "CC-BY-NC-4.0"
commercial_ok = false
estimated_ram_mb = 280
targets = ["desktop", "android"]

[dependencies]
recommends = ["pitta.detector.bird@^1.0"]
enhances = ["extension:recognize.taxon_index(can_verify_coarse=true)"]

[[extensions]]
point = "recognize.specialist"
driver = "onnx_softmax_classifier"
domains = ["Aves"]
trigger_classes = ["bird"]
priority = 100
model_file = "birdtrace.onnx"
map_file = "birdtrace_map.json"
region_filter = "bird_regions_and_countries"

[extensions.preprocess]
input_size = 384
crop_mode = "square_context"
pad_scale = 1.30
normalize = "unit_0_1"

[extensions.routing]
direct_min_det_score = 0.60
verify_below_confidence = 85.0
standalone_min_det_score = 0.45
standalone_min_confidence = 35.0
standalone_allow_whole_image = false

[[files]]
path = "birdtrace.onnx"
size_bytes = 222385590
sha256 = "0f2c02591ac1e85146b8964d33a174f29ecfb52334bf42e3e3bcf91743a46e31"

[[files]]
path = "birdtrace_map.json"
size_bytes = 2135872
sha256 = "41547443e8692495e4c99a4ceb2713360c131e3e36a5ef7cfe8e50df49d35fa5"
```

**示例 B：`pitta.classifier.bioclip25/plugin.toml`**

```toml
schema = 1
id = "pitta.classifier.bioclip25"
name = "BioCLIP 2.5 全物种识别（中国 8.69 万类）"
version = "2026.12.0"
category = "recognition"
vendor = "Pitta Official"
pitta_version = ">=0.2.0, <2.0.0"
onnx_opset = 18
license = "MIT"
commercial_ok = true
estimated_ram_mb = 1010
targets = ["desktop"]
permissions = ["photo.read"]

[dependencies]
recommends = ["pitta.detector.general@^1.0"]

[[extensions]]
point = "recognize.visual_embedder"
driver = "onnx_clip_visual"
priority = 100
embed_space = "bioclip-2.5-vit-h-14"
dim = 1024
model_file = "bioclip25h_visual_int8.onnx"

[[extensions]]
point = "recognize.taxon_index"
driver = "npy_cosine_index"
priority = 100
embed_space = "bioclip-2.5-vit-h-14"
dim = 1024
can_verify_coarse = true
emb_npy = "txt_emb_bioclip-2.5.npy"
labels_json = "txt_emb_bioclip-2.5.json"
version_file = "VERSION"

[[files]]
path = "bioclip25h_visual_int8.onnx"
size_bytes = 637881455
sha256 = "bf27f8e52aa74c295fb725b98fb6bd2fd467f7d4a9e1e2e7f04c610f1245cca1"

[[files]]
path = "txt_emb_bioclip-2.5.npy"
size_bytes = 356085888
sha256 = "d5ed60b140ba2378f2ab68ad70a68ac053ad11ad0c96bf6f33c27a5381b3b075"

[[files]]
path = "txt_emb_bioclip-2.5.json"
size_bytes = 9292552
sha256 = "adec9f30698e73bbc4cbc9453d6da0c255920ff40740cdf1b420eead7ced3b92"

[[files]]
path = "VERSION"
size_bytes = 933
sha256 = "a545548d42d28d54eb5b9a71c2ef85911ae29f7a08454a366f939bd568d96a98"
```

### 远端索引 `registry.json`（Desktop 与 Android `Pica` 共用）

与现有 [models/manifest.json](../../../models/manifest.json) 协同，由同一发布流水线生成 `registry.json`，同时服务 Pitta 插件管理页与 Android `BirdTraceModelStore`（因 `.pp` 对 `.onnx` 采用 `ZIP_STORED` 零压缩封装，Android 端可直接通过 `ZipInputStream` 流式提取包内 `birdtrace.onnx` 并按 `files[].sha256` 校验落入 `filesDir/birdtrace/birdtrace.onnx`，继续搭配 APK 内置 `labels.tsv`，服务端无需双份托管 212 MiB 裸权重，同时保留本地裸 `.onnx` 文件选择器导入兼容）：

```json
{
  "schema": 1,
  "updatedAt": "2026-12-15",
  "mirrors": [
    "https://github.com/mtaech/nest/releases/download/models-v1/",
    "https://mirror.example.com/pitta/plugins/"
  ],
  "bundles": [
    {
      "id": "bundle.birding",
      "name": "观鸟专精套装",
      "summary": "高召回鸟类检测与 10,480 种鸟类精认",
      "plugins": ["pitta.detector.bird", "pitta.classifier.birdtrace"],
      "totalBytes": 262587373,
      "estimatedRamMb": 380
    },
    {
      "id": "bundle.all-species",
      "name": "自然博物全物种套装",
      "summary": "8.69 万类动植物真菌识别与语义搜图",
      "plugins": [
        "pitta.detector.general",
        "pitta.classifier.bioclip25"
      ],
      "totalBytes": 1032500000,
      "estimatedRamMb": 1130
    }
  ],
  "plugins": [
    {
      "id": "pitta.classifier.birdtrace",
      "name": "BirdTrace 鸟类专精识别",
      "category": "recognition",
      "targets": ["desktop", "android"],
      "license": "CC-BY-NC-4.0",
      "commercialOk": false,
      "releases": [
        {
          "version": "1.1.0",
          "pittaVersion": ">=0.3.0, <2.0.0",
          "onnxOpset": 19,
          "archive": "pitta.classifier.birdtrace-1.1.0.pp",
          "sizeBytes": 224536120,
          "sha256": "<archive-v1.1-sha256>",
          "requires": [],
          "recommends": ["pitta.detector.bird@^1.0"]
        },
        {
          "version": "1.0.0",
          "pittaVersion": ">=0.2.0, <2.0.0",
          "onnxOpset": 18,
          "archive": "pitta.classifier.birdtrace-1.0.0.pp",
          "sizeBytes": 224535590,
          "sha256": "<archive-v1.0-sha256>",
          "files": [
            {
              "path": "birdtrace.onnx",
              "sizeBytes": 222385590,
              "sha256": "0f2c02591ac1e85146b8964d33a174f29ecfb52334bf42e3e3bcf91743a46e31"
            }
          ],
          "requires": [],
          "recommends": ["pitta.detector.bird@^1.0"]
        }
      ]
    }
  ]
}
```

### 版本适配、多版本解析与升级隔离机制（对标 IDEA `since/until-build`）

#### 四维版本兼容契约

| 版本维度 | 声明字段 | 校验时机与兼容策略 | 建议区间惯例 |
|---|---|---|---|
| **1. 清单语法层** | `schema = 1` | 扫描与导入时校验：`schema > HOST_MAX_SCHEMA` 直接拒载并提示升级宿主；同 `schema` 下未知非必填字段宽松忽略（向前容忍） | 仅在 `plugin.toml` 顶层结构发生不兼容变更时递增 |
| **2. 宿主版本层** | `pitta_version` (`semver::VersionReq`) | 安装、更新与每次启动扫描均校验 `req.matches(&HOST_VERSION)`，同时约束最低版本（`since`）与破坏性上限（`until`） | 纯权重/标签包用宽区间 `">=0.2.0, <2.0.0"`；强耦合 UI/原生进程插件锁次版本 `"~0.3.0"`（即 `>=0.3.0, <0.4.0`） |
| **3. 插件间依赖层** | `requires = ["id@^1.0", "extension:..."]` | 拓扑解析时同时核对目标插件**已启用**且其 `version` 命中 `VersionReq`；模型与标签包核对 `embed_space` + `dim` 一致 | 遵循 SemVer `^` 兼容语义；破坏输出契约时升主版本号 |
| **4. 运行时 ABI 层** | `wit_world` / `onnx_opset` | `wit_world` 仅作历史 WASM 字段校验（`WasmAbiValidator` 做 `\0asm` 魔数与 `wit_world` 预检，宿主无 `wasmtime` 依赖、不执行 `plugin.wasm`；原 `wasmtime` 目标已于 2026-12-16 放弃）；代码插件改走 `[process]` 原生进程；ONNX 包核对 `onnx_opset <= HOST_MAX_OPSET` | 提前在安装/装配期拦截，杜绝推理期底层算子异常 |

#### 远端多版本发布轨（`releases[]`）解析规则

1. **最高兼容版自动挑选**：`RemoteRegistry` 对每个插件的 `releases[]`（按 `version` 语义化降序）依次过滤 `targets` 匹配、`pitta_version` 命中当前 `HOST_VERSION` 且 `onnx_opset` / `wit_world` 受支持的条目，取首条作为当前宿主的**最优兼容版本（`ResolvedRelease`）**；套装（`bundles`）展开时对各子插件独立执行同一挑选逻辑。
2. **跨代新版本温和提示**：若远端最高版本因 `pittaVersion` 高于当前宿主而被跳过（如 Pitta `0.2.0` 用户看到仅支持 `0.3.0+` 的 `v1.1.0`），「已安装」列表**不误报可更新红点**，仅在详情页标注 `最新 v1.1.0 需 Pitta 0.3.0+`，同时允许 `0.2.0` 用户继续安装/修补 `1.0.x` 兼容轨。

#### 宿主升级自动隔离（Post-Upgrade Quarantine）与单步回滚

1. **越界插件自动挂起（不崩启动、不丢配置）**：用户升级 Pitta 主程序后首次启动时，`PluginRegistry` 重扫全部已装插件；凡不满足新 `HOST_VERSION`、ABI 上限或依赖版本断裂的插件，自动转入 **`Incompatible` 隔离态**（跳过装配、不删磁盘插件文件、完整保留 `config.toml` 中的 `[plugins.settings.<id>]`），并在插件管理页顶部给出聚合提示条一键更新至新宿主适配版，更新后原配置无缝恢复。
2. **`.backup` 单版本原子回滚**：升级已装插件时，安装器在释放完文件句柄后将旧版原子移入 `<user_plugins_dir>/.backup/<id>/`（每插件最多保留 1 个上一可用版本；大权重包更新前若磁盘空间不足则先清理旧 `.backup`）。若新版加载失败或用户主动回退，可在详情页一键 `回退至 v<prev>`（覆盖了 `Preinstalled` 随包层的用户包同时支持 `回退随包版本`）。

### 原子安装、卸载与文件锁防护

1. **导入/下载校验**：下载写入 `<user_plugins_dir>/.staging/<id>-<ts>.part`，校验归档 SHA-256 → 解压至 `.staging/<id>-<ts>/` 时严格拦截 `..` 与绝对路径穿越 → 校验 `plugin.toml` 合法性、`pitta_version` / `onnx_opset` / `wit_world` 兼容性与 `[[files]]` 逐文件 `size_bytes` + `sha256` → 旧版移入 `.backup/<id>/` 后原子 `rename` 就位（失败自动从 `.backup` 回滚）。
2. **热重载与 Windows 文件锁规避**：Windows 下 `ort::Session` 会映射锁住 `.onnx` 文件句柄，且除常驻 `SharedRecognizer` 外，后台文本塔编码（`SharedSemanticBackend`）、批量向量提取临时创建的 `BioClipVisualEncoder` 以及 Phase 3 声纹推理（`AudioRecognizer`）均可能独立持有 `Session`。因此执行「停用 / 卸载 / 更新」采用统一生命周期栅栏（`PluginLifecycleGate`）：
   - **置位卸载门控**：先将目标 `plugin_id` 标记为 `Unloading`，原子阻断一切新发起的批量识别、手动框选、快速识图、批量向量提取、后台文本查询与空闲重装配；
   - **活跃句柄排空校验**：统一检查全量推理活跃态（含 `is_recognizer_busy()`、`semantic_backend` 推理中计数、独立 `BioClipVisualEncoder` 批任务与 `AudioRecognizer` 任务），若任一正在运行则立即恢复门控并提示用户等待或取消当前任务；
   - **锁外全槽位释放**：确认零活跃任务后，取出 `SharedRecognizer`、`SharedSemanticBackend`、`SharedAudioRecognizer` 中的实例并在锁外 `drop`（沿用 `engine_ops/recognize.rs::release_recognizer` 习惯，确保文件句柄彻底关闭）；
   - **落盘与代数刷新**：执行磁盘删改后重扫 `PluginRegistry`（递增 `plugin_generation`）、解除 `Unloading` 门控，刷新 `SpeciesSearchIndex`、语义原型缓存与快速识图可用模式。

---

## 识别管线重构与无 BioCLIP 独立防误检策略

### Trait 抽象与动态装配

将 `photo-recognize` 从硬编码成员改为能力集合装配。共享 `640×640` 输入的检测器继续复用单份 LetterBox 张量；`BioClipClassifier` 与 `BioClipVisualEncoder` 共享同一个 `Arc<Mutex<Session>>` 或同一视觉塔实例，不占双份模型内存。

```rust
pub struct DetectorCaps {
    pub plugin_id: String,
    pub input_size: u32,
    pub provided_classes: Arc<[String]>,
    pub standalone_min_score: f32,
}

pub trait Detector: Send {
    fn caps(&self) -> &DetectorCaps;
    fn detect_letterbox(
        &mut self,
        tensor: &[f32],
        meta: LetterBoxMeta,
        score_floor: f32,
    ) -> Result<Vec<Candidate>, RecognizeError>;
}

#[derive(Debug, Clone)]
pub enum ClassifierKind {
    GeneralOpenSet { embed_space: String },
    DomainSpecialist {
        domains: Vec<String>,        // 如 ["Aves"]
        trigger_classes: Vec<String>,// 如 ["bird"]
        priority: i32,
    },
}

#[derive(Debug, Clone)]
pub struct StandaloneGuardConfig {
    pub min_det_score: f32,          // 无核验器时的最低检测分数，如 0.45
    pub min_confidence: f32,         // 无核验器时的最低置信度（0..100），如 35.0
    pub allow_whole_image_fallback: bool, // 闭集专精自动模式默认 false
}

pub struct ClassifierCapabilities {
    pub plugin_id: String,
    pub backend_id: String,
    pub kind: ClassifierKind,
    pub can_verify_coarse: bool,     // BioCLIP=true, 闭集专精=false
    pub guard: StandaloneGuardConfig,
}

pub struct Recognizer {
    detectors: Vec<Box<dyn Detector>>,
    general_classifier: Option<Box<dyn Classifier>>,
    specialists: Vec<Box<dyn Classifier>>,
    visual_embedder: Option<SharedVisualSession>,
    catalog: CatalogDb,
}
```

### 四种能力组合下的路由矩阵

| 已启用组合 | 检测阶段 | 分类与核验路径 | 语义搜图 / BIF 向量 |
|---|---|---|---|
| **零 AI 插件** | 不装配 | 返回明确未装配提示，引导打开插件管理页；选片/调色/名录/手标全正常 | 关闭（`embed` 不可用） |
| **仅鸟类专精**（`bird_det` + `birdtrace`，无 BioCLIP） | 仅跑 `bird_det`（保留 COCO 非生物 1.15× 同 anchor 压制） | 启用 **Standalone Specialist Guard**（见下表） | 关闭（提示装 `bioclip25`）；纯几何/锐度 BIF 保留 |
| **仅全物种 BioCLIP**（`org_det` + `pitta.classifier.bioclip25`） | 仅跑 `org_det` | 全部主体走 BioCLIP 零样本批量分类 + 交叉验证 | 全功能开启 |
| **多插件协同**（BioCLIP + BirdTrace + 未来昆虫/植物专精） | 多检测器共享 640×640 张量融合与按需切片 | 任意框命中某专精 `trigger_classes`：高分无冲突直通（低置信回验 `general_classifier` 确认落入 `domains`）；中低分/冲突先过 `general_classifier` 核验后再精认 | 全功能开启 |

### Standalone Specialist Guard（无 BioCLIP 独立防误检规则）

针对 2026-12-15 曾出现的「仅鸟类模式下树叶/花朵被误认成鸟」问题，当 `general_classifier`（或任何 `can_verify_coarse == true` 的核验器）缺失时，自动切换至独立守卫参数：

| 环节 | 协同模式（有 BioCLIP） | Standalone 独立模式（无 BioCLIP） | 目的 |
|---|---|---|---|
| 非目标粗类框过滤 | 交由 `general_classifier` 全物种识别 | **未命中任何已启用 `specialist.trigger_classes` 的框直接丢弃**（如 `bird_det` 检出的哺乳类或 `org_det` 检出的昆虫/植物） | 防止无通用分类器时将非鸟生物喂给闭集专精或残留无意义的 `NeedsReview` 框 |
| 检测分数门槛 | `0.25`（交由 BioCLIP 二次否决低分碎片） | 抬升至插件 `standalone_min_det_score`（推荐 `0.45`） | 在源头过滤树叶/枝桠/光斑低分伪鸟框 |
| 同 anchor 非生物抑制 | 保持（非生物分 > 生物分 × `1.15` 抑制） | 保持 | 阻断人体/建筑/盆栽顺带触发 `bird` 通道 |
| 专精输出置信门槛 | `< 85%` 转 BioCLIP 核验 | `< standalone_min_confidence`（推荐 `35.0%`）降为 `NeedsReview` 或低分极小框丢弃 | 防止闭集 softmax 在背景碎片上强行 Top-1 |
| 自动无框整图兜底 | BioCLIP 确认 `Aves` 后才交 BirdTrace | **`standalone_allow_whole_image = false`**：直接返回 `Unrecognized` | 严禁闭集模型对纯风景/植物整图强行认出鸟种 |
| 手动框选 / 相机对焦点 | 先核验或直通 | 允许直通专精分类 | 尊重用户明确指定的目标区域 |

---

## 领域模型、配置与向下兼容迁移

### `photo-domain` 与数据库兼容性

- `SubjectRecognition` 与顶层 `Recognition` 同步新增可选溯源字段（遵循 ADR 0011「顶层字段恒镜像 `subjects[0]`」约定）：
  ```rust
  #[serde(default)]
  pub backend: Option<String>, // 如 "pitta.classifier.birdtrace" 或 "pitta.classifier.bioclip25"
  ```
  `folder_db` 无需新增 SQLite 列，持久化于既有 `subjects` JSON 列并在读库构造 `Recognition` 时自动将 `subjects[0].backend` 回填至顶层（旧记录缺键自然反序列化为 `None`）；用户通过 `Shift+K` 等入口人工指定/修正物种时，对应主体与顶层 `backend` 置为 `None`（由 `SubjectSource::Manual` 表达人工来源）。
- `PhotoEmbedding` 已有 `model: String` 与 `dim: u32`（见 `embedding.rs`），`photo_embeddings` 表维持 `rel_path` 单列主键；`semantic_search` 按当前已启用 `visual_embedder` 的 `embed_space` 与 `dim` 过滤匹配向量，避免跨模型混算余弦相似度。当目录内检出 `model != active_embed_space` 的旧模型向量时，语义搜图栏显式提示「当前目录有 N 张旧模型向量与当前视觉模型不匹配」并提供一键重提入口，避免静默无结果。

### `photo-config` 配置扩展与兼容映射

`AppConfig` 保留旧字段反序列化兼容，新增 `[plugins]` 配置块（管理已禁用插件 ID 集合、自定义仓库源、各插件独立配置表 `[plugins.settings.<id>]` 及一键工作流预设）：

```rust
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BirdingWorkflowMode {
    #[default]
    Auto,     // 存在 Aves 识别扩展或 global.db 非空时自动启用观鸟内置插件组
    Enabled,  // 强制启用观鸟内置插件组
    Disabled, // 一键禁用观鸟内置插件组（纯摄影暗房预设）
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginsConfig {
    /// 已禁用的插件 ID（同时覆盖 Bundled 内置插件与 Downloaded 已下载插件）
    pub disabled: BTreeSet<String>,
    /// 远端仓库源 URL 列表（首项为主源，后续为镜像/第三方私有源）
    pub repositories: Vec<String>,
    /// 观鸟工作流快捷预设：联动控制 birding-atlas / birding-records（Auto 在装有鸟类包或 global.db 非空时开启）
    pub birding_workflow: BirdingWorkflowMode,
    /// 各插件挂载的 ui.settings 键值配置（key = plugin_id）
    pub settings: BTreeMap<String, toml::Table>,
}
```

| 旧配置 / 旧环境 | 新配置语义映射 | 说明 |
|---|---|---|
| `recognitionClassifierMode = "auto"` | `routing_mode = Auto` | 默认协同路由，按已装插件自动组合 |
| `recognitionClassifierMode = "bird_trace_only"` | `routing_mode = DomainOnly("Aves")` | 仅识别鸟纲主体；未来可泛化为 `DomainOnly("Insecta")` |
| `recognitionClassifierMode = "bio_clip_only"` | `routing_mode = GeneralOnly` | 跳过垂类专精，全部走通用零样本识别 |
| 旧 `models/` + `data/taxon/` 散放目录 | `legacy.rs` 合成虚拟插件 | 现行开发库与 20+ 无头冒烟零改动跑通 |

---

## 插件管理页设计（对标 IntelliJ IDEA `Plugins` 界面）

### 入口与承载壳体

- **独立模态工作台（`ActiveDialog::Plugins`，`views/dialogs/plugins_dialog.rs`）**：采用自适应双栏居中模态框 `w = min(1040px, vw - 64px)`、`h = min(640px, vh - 64px)`。在 `1366×768` 窄屏下实占 `1040×640`，不挤占 `Settings` 原有 `185px` 侧栏宽度，确保左列表（`380px`）+ 右详情检查器（`660px`）从容展开。
- **四处联动唤起**：
  1. 左侧活动轨（`activity_rail.rs`）底部「插件」图标按钮、快捷键 `Ctrl+Shift+X` 或 `Ctrl+K` 全局命令面板；
  2. 偏好设置（`Settings`）左侧导航「插件」入口一键切入；
  3. 顶栏 / 动作栏 `AI 识别` 在零识别扩展装配时的引导点击直达 `市场` 页签；
  4. 底部状态栏模型/内存胶囊（如 `BirdTrace 280MB`）点击直达 `已安装` 页签。

### 布局架构与视觉硬规范（严格两行顶栏分离 + Master-Detail）

严格遵循宿主 UI 视觉铁律：**全界面 `0.5px` 发丝边框**、**禁用中点 `·` 分隔符**、**禁止卡片左边缘彩色线条**、**不加冗余解释副标题**、**字号严格锁定 3 档（`14px` 标题 / `13px` 列表与正文 / `12px` 元信息与标签，最小 `12px`）**、**筛选栏与操作按钮栏上下独立分行左对齐**、**分类/内置标记用中性标签而状态/风险用语义色**。

```text
┌────────────────────────────────────────────────────────────────────────────────────────┐
│ 插件     [ 市场 ]  [ 已安装 (12) ]                     已启用预估内存 380 MB     [ × ] │ 40px 顶栏
├────────────────────────────────────────────────────────────────────────────────────────┤
│ [ 搜索插件 / 扩展点 (/bundled /outdated /incompatible) ] [全部类别 ▾] [全部状态 ▾]   │ 36px 筛选栏
├────────────────────────────────────────────────────────────────────────────────────────┤
│ [从本地安装…]  [全部更新 (1)]  [释放推理内存]  [仓库源…]  [刷新列表]                   │ 34px 动作栏(左对齐)
├────────────────────────────────────┬───────────────────────────────────────────────────┤
│ ▾ 已下载 (3)                       │ BirdTrace 鸟类专精识别               [官方包]     │
│   BirdTrace 鸟类专精识别   [识别]  │ pitta.classifier.birdtrace                        │
│   v1.0.0  214 MiB  ~280 MB   [●━]  │ 版本 1.0.0   体积 214.1 MiB   预估内存 ~280 MB    │
│ ────────────────────────────────── │ 许可 CC-BY-NC-4.0 [非商用]   兼容 Pitta >=0.2,<2.0│
│   鸟类高召回检测器         [识别]  │                                                   │
│   v1.0.0  36 MiB   ~100 MB   [●━]  │ [ 禁用 ]   [ 卸载 ]   [ 校验完整性 ]              │
│ ────────────────────────────────── │ ───────────────────────────────────────────────── │
│   全物种标签包(中国)       [名录]  │ [ 概览 ] [ 扩展点与权限 ] [ 插件配置 ] [ 文件 ]   │
│   v2026.12.0 349 MiB [缺依赖][━●]  │ ───────────────────────────────────────────────── │
│ ▾ 内置 (10)                        │ 基于 BirdTrace-FastViT-MA36-10K 的 10,480 种鸟类  │
│   观鸟名录与新种保护       [视图]  │ 细粒度闭集分类扩展。                              │
│   内置  0 MiB                [●━]  │                                                   │
│ ────────────────────────────────── │ 依赖与协同                                        │
│   离线足迹地图             [视图]  │   推荐  pitta.detector.bird          已启用       │
│   内置  0 MiB                [●━]  │   协同  recognize.taxon_index        未安装 [补齐]│
│ ────────────────────────────────── │                                                   │
│   出图工坊(水印与拼图卡)   [工坊]  │ 挂载扩展点                                        │
│   内置  0 MiB                [●━]  │   recognize.specialist  onnx_softmax_classifier   │
└────────────────────────────────────┴───────────────────────────────────────────────────┘
       左栏列表 380px (ScrollArea)                 右栏详情检查器 660px (ScrollArea)
```

### 双视角与四子页签职责

1. **左栏双主视角（对标 IDEA `Marketplace` / `Installed`）**：
   - **`市场`（Marketplace）**：顶部紧凑展示 3 个「推荐场景套装」（`观鸟专精` / `自然博物全物种` / `全能协同`，自动扣除已装子包计算剩余需下载体积，支持一键补齐）；下方列出远端 `registry.json` 全部插件，支持流式下载进度百分比与随时取消。
   - **`已安装`（Installed）**：设计初稿按 IDEA 分为 `已下载` 与 `内置` 两个折叠组；2026-12-17 全部业务插件外置后已合并为单一列表，仍按 `PluginOrigin` 标注来源（环境变量覆盖 / 用户已下载 / 随包预装 / 兼容目录映射）。每行右侧配 `Switch` 启停开关；有新版本时在开关左侧紧邻显示语义色 `更新` 按钮。
2. **右栏详情检查器（4 个紧凑子页签）**：
   - **`概览`**：简洁功能说明、适用端、依赖拓扑表（`强依赖` / `推荐` / `协同增强`，缺项提供单按钮 `补齐`）。
   - **`扩展点与权限`**：表格化列出该插件实现的 `[[extensions]]`（如 `recognize.specialist`、`record.exporter`）、注入的 `[[actions]]`（目标菜单组与快捷键）及申请的 `permissions`（对 `network`、`fs.export`、`photo.write_metadata` 做语义色标注）。
   - **`插件配置`**（仅当插件声明了 `ui.settings` 时显示）：直接就地渲染该插件的 Schema 设置项（如 BirdTrace Standalone 阈值、Nest 同步服务地址、出图工坊默认署名），改完即时落入 `[plugins.settings.<id>]`，免去跨弹窗往返。
   - **`文件与校验`**：展示实际落盘目录、版本回滚入口（存在 `.backup/<id>/` 时提供 `回退至上一版本`，覆盖随包预装层时提供 `回退随包版本`）、`[[files]]` 清单与 SHA-256 校验触发器。

### 状态机、连带依赖与 Dynamic Plugins 免重启交互

```rust
pub enum PluginItemUiState {
    NotInstalled,
    Downloading { downloaded_bytes: u64, total_bytes: u64 },
    Verifying,
    Enabled { active_in_memory: bool },
    Disabled { missing_requires: Vec<String> },
    UpdateAvailable { current: String, latest_compatible: String },
    Incompatible { reason: String, compatible_update: Option<String> },
    Unloading, // PluginLifecycleGate 排空推理句柄中
    Faulted { reason: String },
}
```

- **单步连带确认（减少用户判断）**：
  - 安装插件存在未装 `requires` 时，自动将缺失强依赖合并进同一次下载队列并单条确认；
  - 禁用某底层插件（如 `pitta.classifier.bioclip25` 或 `pitta.bundled.birding-atlas`）时，若有已启用上层插件强依赖它，弹出单行紧凑确认框列出将一并禁用的关联插件；
  - 含 `network` / `fs.export` 权限的第三方插件在首次安装或本地导入时同框列出权限清单确认。
- **免重启热装卸（IDEA Dynamic Plugins 体验）**：所有启停、安装、更新、卸载操作经 `PluginLifecycleGate` 完成后递增 `AppState.plugin_generation` 并 `cx.notify()`——左侧活动轨视图（`名录`/`地图`）、右侧工具边条与底部工具抽屉面板、左栏快捷智能视图、分层动作组菜单、命令面板索引与后台 `Recognizer` 路由全部当帧即时生效，零应用重启。

---

## UI 扩展体系与 WASM Component（WIT，历史契约）

### 宿主命名动作组与 UI 挂载锚点（对齐 [ADR 0013](0013-scalable-workspace-shell.md) 五区分层壳体）

内置插件与外部插件通过 `ui.*` 扩展点与 `[[actions]]` 统一接入五区工作台，宿主按启用态、优先级与 `when` 谓词动态裁剪：

| 扩展点 / 动作组 ID | 宿主挂载点 | 允许贡献内容 | 约束与布局守卫 |
|---|---|---|---|
| `ui.settings` | 插件详情「插件配置」页签 & `settings.rs` | 静态 Schema 表单（开关/滑杆/下拉/输入/密钥） | 自动持久化于 `config.toml` 的 `[plugins.settings.<id>]` |
| `ui.center_view` | `views/activity_rail.rs`（左侧 `38px` 活动轨上段）& `ViewMode` | 中央主画布视图（如内置 `名录`、`地图` 或插件全屏视图） | 纵向排布零顶栏水平膨胀，超长折入轨内 `⋯`；禁用时自动退回 `Grid` |
| `ui.tool_window` | `views/tool_stripe.rs`（右 `32px` 边条）/ `DockPlacement::Bottom` / `activity_rail.rs` | 按 `placement = "right" \| "bottom" \| "left"`（默认 `"right"`）挂载停靠工具面板 | 右栏复用 `rp_shell`（`240–480px`）；底部抽屉（`160–320px`）承接声纹时间轴等宽幅面板 |
| `ui.inspector_section` | `views/right_panel/info.rs` | 信息面板结构化键值/标签卡片块 | 随选中媒体自动刷新，单列紧凑排版 |
| `ui.smart_filter` | `views/left_panel.rs`（左栏「快捷视图」树）& 高级筛选抽屉 | 带实时命中计数的快捷智能筛选条目（如个人新种、重点保护、飞版） | 插件禁用后自动隐藏并清除对应筛选位，释放 `filter_bar` 主行宽度 |
| `ui.canvas_overlay` | `grid.rs` / `preview.rs` | 缩略图最多 1 枚角标；预览图归一化 `(0..1)` 框/点 | 锚定 `on_prepaint` 元素坐标系，零偏移 |
| `ui.map_layer` | `views/map.rs` | 离线 GeoJSON/SVG 叠加层或聚合点位源 | 与内置省级底图共享缩放平移视口 |
| `ActionGroup::HeaderImportMenu` | `views/header.rs`（顶栏 `[导入 ▾]` 拆分下拉） | 外部导入源、历史台账导入器入口 | 与输出侧职责分离，保持顶栏右段仅 5 个常驻控件 |
| `ActionGroup::GridCullMenu` | `views/filter_bar.rs`（动作栏 `[初筛与查重 ▾]`） | 连拍选优、智能初筛、近重复与第三方质量初筛动作 | 组内无可用已启用扩展时自动隐藏整颗下拉按钮 |
| `ActionGroup::GridOrganizeMenu` | `views/filter_bar.rs`（动作栏 `[整理与批处理 ▾]`） | 重命名、复制/移动与第三方批处理元数据动作 | 存储卡只读模式下按 `when = "writable_dir"` 自动裁剪写盘项 |
| `ActionGroup::ImportExportMenu` | `views/filter_bar.rs`（动作栏 `[导出与互通 ▾]`） | 常规导出、出图工坊、归档、XMP 旁车、观鸟记录导出及第三方导出器 | 按插件启用态动态增删，无扩展时仅留基础导出 |
| `ActionGroup::GridActionBar` | `views/filter_bar.rs`（Row 2 独立左对齐栏 + 尾部 `GridOverflow` `[⋯]`） | 极高频顶层动作按钮（带 `priority`） | `1366×768` 视口不足时自动收入尾部 `[⋯]` 溢出菜单，永不静默盲裁 |
| `ActionGroup::PhotoContextMenu` | `model/context_menu.rs` | 右键菜单项（如外部编辑器、声纹识别） | 经 `when` 过滤（如 `media == "audio"`），保持 240px 限高滚动 |
| `ActionGroup::CommandPalette` | `views/dialogs/command_palette.rs`（`Ctrl+K`） | 全部插件 `[[actions]]` 默认自动注册检索 | 支持中英与拼音首字母匹配，低频插件动作无需抢占界面常驻按钮 |

### 声明式 `UiNode` IR 与视觉硬规范

插件不传递 HTML/CSS 或 GPUI 对象，而是返回强约束的 `UiNode` 树。视觉样式由宿主全权锁定：

- **字体与字号**：仅 `Title`（14px）、`Body`（13px）、`Caption`（12px，严格不低于 12px）三档，加 `Mono` 布尔。
- **颜色与边框**：`Tone` 与 `SemanticTone` 仅允许语义枚举（映射 `theme::semantic_colors(cx)`），禁止插件传入自定义 Hex 颜色、卡片左边缘彩条或厚重阴影；边框统一 `0.5px`。
- **文案与窄屏**：禁用中点分隔符，强制适配 `1366×768` 窄屏与 Obsidian Slate / Archival Herbarium 双区主题。
- **输入与熔断**：`TextInput` 由宿主持有原生 `InputState` 处理中文输入法（IME）组合字，仅在去抖 `Change` 或 `Submit` 时同步插件；单次 UI 渲染超过 **200ms** 自动熔断，仅在对应 Slot 展示错误降级卡与「重试 / 禁用插件」按钮。

```rust
pub enum UiNode {
    VStack { gap: Spacing, children: Vec<UiNode> },
    HStack { gap: Spacing, align: Align, children: Vec<UiNode> },
    Section { title: String, collapsible: bool, children: Vec<UiNode> },
    ScrollArea { max_height: Option<f32>, child: Box<UiNode> },
    Split { ratio: f32, left: Box<UiNode>, right: Box<UiNode> },
    Divider,
    Text { value: String, style: TextStyle, tone: Tone },
    KeyValue { label: String, value: String, mono: bool },
    Badge { label: String, tone: SemanticTone },
    Progress { value: Option<f32>, label: Option<String> },
    List { items: Vec<ListItem>, empty_text: String },
    Image { source: ImageSource, aspect: Option<f32>, clickable_action: Option<String> },
    Button { id: String, label: String, variant: ButtonVariant, disabled: bool },
    Toggle { id: String, label: String, checked: bool },
    Select { id: String, label: String, value: String, options: Vec<SelectOption> },
    Slider { id: String, label: String, value: f32, min: f32, max: f32, step: f32 },
    TextInput { id: String, placeholder: String, value: String, secret: bool },
}
```

### 异步数据流与受控副作用（`HostEffect`）

```text
  GPUI 主线程 (photo-ui)                     后台线程 (PluginRuntime)
  ──────────────────────                     ────────────────────────
  选中变更 / 按钮事件
    │
    ▼ 生成只读 UiContextSnapshot
    ├──── mpsc::send(UiEvent) ─────────────► 执行插件 render / wasm_component
    │                                        (渲染超时 200ms / 后台任务 30s)
    │ ◄── mpsc::try_recv(UiResponse) ───────┤
    ▼
  1. 权限校验并执行 effects（走 engine_ops / folder_db / undo）
  2. 更新 Slot 缓存 Arc<UiNode> 并 cx.notify()
```

插件不得直接写磁盘或 SQLite，所有状态变更必须声明 `HostEffect` 交由宿主执行：
- `Notify { message, is_error }`
- `ApplyTaxon { rel_path, subject_index, taxon, confidence, mark_verified, overwrite_verified }`（`overwrite_verified` 默认 `false`：若目标记录已 `human_verified == true`，除用户单张显式确认动作外宿主一律拒绝覆盖）
- `UpdateKeywords { rel_paths, add, remove }`
- `SetMarks { rel_paths, rating, flag, color_label }`
- `WriteExportFiles { files }`（需 `fs.export` 权限，由宿主弹出目录选择框并统一落盘）
- `JumpToPhoto { folder, rel_path }`
- `OpenDialog { dialog_id }` / `CloseDialog`
- `SetPreviewOverlay { overlays }`
- `StartBackgroundJob { job_id, label }`（统一注册进 [ADR 0013](0013-scalable-workspace-shell.md) 状态栏并行任务中心 `TaskCenterPopover`，展示来源插件名、进度、耗时与独立取消入口）

### Phase 3 WASM Component（WIT）契约与权限模型（历史契约）

> **当前状态（2026-12-17）**：用户决定放弃 WASM 沙箱。代码插件统一为原生进程运行时（`[process]` + 本地 Socket 长度前缀双向 JSON-RPC 2.0 + 全双工 `RpcConnection::serve_from_env` / `HostCaller` + 共享 `ProcessPool`，方法涵盖 `initialize` / `ui.render` / `ui.event` / `background.run` / `detect` / `classify` / `embed` / `embed_image` / `embed_text` / `score_quality` / `tag` / `denoise` / `upscale` / `audio.classify` / `export`，详见前文「2026-12-17 落地记录」与 `desktop/sdk/README.md` §7）；声明式数据插件保持静态读取。WASM 仅保留历史契约与文件头预检，不再作为目标运行时。`process` 已进入 **27 个**扩展点的驱动白名单。

```wit
package pitta:plugin@0.1.0;

interface host {
    log: func(level: u8, msg: string);
    http-request: func(req: http-req) -> result<http-resp, string>;
    lookup-taxon: func(latin: string) -> option<taxon-match>;
}

interface ui {
    record ui-response {
        tree-json: option<string>,
        effects: list<host-effect>,
    }
    render-slot: func(slot-id: string, ctx-json: string, event-json: option<string>)
        -> result<ui-response, string>;
}

interface provider {
    record export-file {
        rel-name: string,
        bytes: list<u8>,
    }
    record image-tag {
        tag-key: string,
        label: string,
        namespace: string,
        confidence: f32,
        show-badge: bool,
    }
    classify-crop: func(image-bytes: list<u8>, region: string) -> result<classified-result, string>;
    export-records: func(items-json: string) -> result<list<export-file>, string>;
    tag-image: func(image-bytes: list<u8>) -> result<list<image-tag>, string>;
}

world pitta-plugin {
    import host;
    export ui;
    export provider;
}
```

| 权限标识 | 允许能力 | 默认状态 |
|---|---|---|
| `ui.panel` | 向已声明的 Slot 返回 `UiNode` | 启用即授予 |
| `photo.read` | 读取当前目录照片摘要、EXIF 与只读预览图字节 | 启用即授予 |
| `photo.write_metadata` | 发出 `ApplyTaxon` / `UpdateKeywords` / `SetMarks` | 需在 `plugin.toml` 声明并在 UI 标注 |
| `network` | 调用宿主 `host::http-request` | 需显式声明，安装时向用户确认 |
| `fs.export` | 向用户选定目录写入导出产物 | 需显式声明，仅限弹窗授权路径 |

### 图片自动标签扩展契约（`recognize.image_tagger` 与 `photo_tags` 持久化）

- **纯选片与姿态判定解耦**：`cull.quality_scorer`（`photo-engine/src/quality.rs`）专注于主体锐度、头部锐度与美学构图评估（返回 `is_in_flight: None`，SQL 使用 `COALESCE` 保留既有值）；姿态与图像标签统一下沉至 `recognize.image_tagger`（`photo-recognize/src/tagger.rs`），内置三种驱动：
  1. `builtin_heuristic_bif`：基于主图亮度/色彩方差与 `bif_margin` 启发式生成 `pose:in_flight` / `pose:perched`；
  2. `embedding_prototype_tagger`：复用图像视觉向量（`bioclip-2.5-vit-h-14` 等 `embed_space`）与自定义余弦原型 JSON 打标；
  3. `onnx_multilabel_tagger` / `onnx_softmax_tagger`：加载插件包内 ONNX 分类模型与标签映射输出自定义标签（支持 `requires_domains` 领域门控）。
- **人工核验边界与墓碑保护**：自动标签独立落盘于目录级 SQLite 表 `photo_tags`（含 `plugin_id`、`namespace`、`confidence`、`status`=`auto|confirmed|rejected`、`show_badge`、`updated_at`），不污染人工 `keywords` 表；UI 统一检索/筛选视图（`CaptureMeta::has_tag` / `effective_in_flight`），批打标重跑时自动跳过 `confirmed` 与 `rejected`（人工否定墓碑）行，防止已被用户否定的标签被模型写回。
- **XMP 旁车外写控制**：`pitta.bundled.xmp-interop` 新增布尔设置 `include_ai_tags`（默认 `false`）；默认只导出人工 `keywords` 与物种名，开启后才将非 `rejected` 的活跃自动标签去重并入 `dc:subject`。

---

## 打包与发布流水线改造

1. **插件打包与校验 CLI（`tools/pitta-pack`，已替代原 `desktop/scripts/pack-plugin.py`）**：
   - 从 `models/`、`desktop/data/taxon/` 与各插件目录 `plugin.toml` 生成 `.pp`（`.onnx`/`.data`/`.npy` 使用 `ZIP_STORED`），自动计算并回填 `sha256`、`size_bytes`，输出统一 `registry.json`。
2. **三端打包脚本与 CI 矩阵改造**（`package.sh`、`package-windows.sh`、`package-windows.ps1`、`package-macos.sh`、`.github/workflows/desktop-release.yml`）：

| `--profile` | 预装产物内容 | 预计体积 | 说明 |
|---|---|---:|---|
| `core` | `pitta` + `photo-inference-broker` + ExifTool + 基础名录/地理（~9 MB）+ 13 个外部业务进程插件（0 AI 模型；传 `--no-plugins` 则不含插件） | ~90 MB | 默认轻量核心发行包 |
| `bird` | `core` + `plugins/pitta.detector.bird/` + `plugins/pitta.classifier.birdtrace/` + `plugins/pitta.recognition.workbench/` | ~340 MB | 默认观鸟预装发行包 |
| `full` | `bird` + `pitta.detector.general` + `pitta.classifier.bioclip25` | ~1.3 GB | 全量离线包（供本地或特定镜像归档） |

---

## 分阶段实施路线与验收标准

| 阶段 | 核心交付 | 验收标准 |
|---|---|---|
| **Phase 1（P0：微内核扩展点与识别解耦）** | 1. 新增 `photo-plugin`（设计定稿 22 类扩展点注册表，现行 37 类；设计定稿 10 个 `Bundled` 内置插件描述符，现行 12 个；四维 SemVer 版本兼容与 `Incompatible` 升级隔离、分层扫描、Legacy 桥）<br>2. 重构 `photo-recognize`（`Detector` trait、通用多专精调度、Standalone Specialist Guard、插件+宿主双目录资产回退加载）及宿主菜单/视图按内置插件启停裁剪<br>3. `photo-config` 下沉脱钩 `models/` 的 `data_root()` 与 `PluginsConfig`；`photo-domain` 增 `Recognition` / `SubjectRecognition` 的 `backend` 溯源 | 1. 仅留 `bird_det` + `birdtrace` 跑通 34 张实拍评测且非鸟无大规模误检<br>2. 禁用任一 `pitta.bundled.*` 内置插件或注入越界 `pitta_version` 插件时安全隔离不崩启动，重新启用/升级当帧恢复<br>3. 零 AI 插件（无 `models/` 目录）正常启动选片、全量单测与现行无头冒烟零回归 |
| **Phase 2（P1：拆包工具与 IDEA 式插件管理页）** | 1. `pack-plugin.py` 生成 `.pp` 与含多版本 `releases[]` 的 `registry.json`；三端脚本支持 `--profile core\|bird\|full`<br>2. 落地 `plugins_dialog.rs`（`市场`/`已安装` 双视角、筛选栏+独立左对齐动作栏、`已下载`/`内置` 分组列表、右栏四页签检查器与就地配置）<br>3. 落地最优兼容版本解析、`.backup` 单步回滚、HTTP 流式下载校验与 `PluginLifecycleGate` 免重启热装卸（新增 `plugins_smoke` 无头冒烟） | 1. `--profile core` 产物 < 90 MB；多版本 `registry.json` 下新旧宿主各自准确命中最高兼容 release<br>2. 零 AI 核心包在插件管理页离线导入/在线下载鸟类包后免重启直接识图，更新失败可一键回滚<br>3. Windows/Linux 下热卸载已加载模型无文件锁冲突，`1366×768` 下 `plugins_smoke` 全断言通过 |
| **Phase 3（P2：开放扩展生态与多模态）** | 1. 开放 `onnx_softmax_classifier`、`record.importer/exporter`、`studio.template`、`ui.map_layer` 等声明式与原生进程第三方扩展接入<br>2. 落地 BirdNET v2.4 声纹包与底部宽幅声纹频谱抽屉（`ui.tool_window(placement = "bottom")`）<br>3. 完成原生进程运行时（JSON-RPC 2.0，2026-12-17 起为本地 Socket 双向协议）与 `UiNode` 渲染器；与 Android `Pica` 共用 `registry.json` | 1. 第三方提交单一 `.pp`（含可执行脚本/程序 + `plugin.toml` 的 `[process]` 声明）跨三端挂载自定义导出格式、出图工坊模板或侧栏/底栏工具面板；WASM 运行时不再列入<br>2. 200ms UI 熔断与权限拦截单测全过 |

---

## 待确认项（Open Questions）

| 编号 | 待确认问题 | 当前状态 | 推荐值 / 暂定口径 |
|---|---|---|---|
| **Q1** | 官方 `registry.json` 与 `.pp`（单包最高 ~608 MiB）默认镜像托管位置 | 待确认 | 主源使用 GitHub Releases，国内加速由独立可配置镜像 URL（如自建 OSS / 站群反代）提供，用户可在设置页修改 |
| **Q2** | 仅鸟类专精在无 BioCLIP 时的 Standalone 阈值标定（`standalone_min_det_score` 与 `standalone_min_confidence`） | 待实测标定 | 暂定 `0.45` / `35.0%`，Phase 1 落地后用 34 张 bootstrap 图集做精度与召回网格扫描定稿 |
| **Q3** | `pitta.audio.birdnet-v24`（BirdNET v2.4 ONNX）具体文件大小、版权条款与随包许可边界 | 待确认 | 沿用 `audio.rs` 48 kHz / 3.0s 契约，在 Phase 3 接入前核验模型分发许可（CC BY-NC-SA 4.0 等）并独立拆包 |
| **Q4** | Android `Pica` 的 `BirdTraceModelStore.kt` 何时切换为消费同一份 `registry.json` | 已落地（2026-12-18） | `tools/pitta-pack` 产出的 `registry.json` 已包含 `targets` 与单文件 `sha256`；Android 端 `BirdTraceModelStore` 已支持 `registry.json` 拉取解析与 `ZIP_STORED` `.pp` 流式提取 `birdtrace.onnx`（含双级 SHA-256 校验，并保留本地 `.onnx`/`.pp` 导入兼容） |
| **Q5** | 是否独立仓库发布插件开发脚手架（`pitta-plugin-sdk`） | 待确认 | 已在 `nest/desktop/sdk/` 孵化协议文档与示例插件（含 `process-vision` 原生进程示例）；WIT 仅作历史契约；成熟后再决定是否拆分独立仓库 |
