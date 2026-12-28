# Pitta Plugin SDK (ADR 0012)

This SDK documents the manifest contract, extension points, declarative `UiNode` IR, permission model, native process plugin protocol (bidirectional JSON-RPC 2.0 over a local Socket), and `.pp` packaging workflow for Pitta desktop plugins. The WASM Component (WIT) contract is retained as history only; the host has no WASM runtime.

---

## 1. Plugin Package Layout & `plugin.toml` (Schema v1)

Every plugin lives in its own directory `<plugin_id>/` (or packaged as `<id>-<version>.pp`, a standard ZIP archive):

```text
my.plugin.id/
├── plugin.toml          # Required manifest (schema = 1)
├── plugin.py / plugin   # Optional executable for [process] plugins (must be executable)
├── bin/photo-plugin-vision(.exe) # Bundled executable for official process plugins (listed in [[files]])
├── plugin.wasm          # Historical only: magic-header precheck; never loaded or executed
├── model.onnx / *.data / *.npy # Optional AI weights (stored uncompressed in .pp)
└── *.json / *.geojson   # Optional declarative UI, studio template, exporter, or map layer
```

### Required & Optional Manifest Fields

| Field | Type | Required | Notes |
|---|---|---|---|
| `schema` | `u32` | Yes | Must be `1` |
| `id` | `string` | Yes | Reverse-DNS identifier matching `[a-z0-9._-]+` (no `..`) |
| `name` | `string` | Yes | Display name |
| `version` | `string` | Yes | SemVer string (e.g. `"1.0.0"` or `"2026.12.0"`) |
| `category` | `string` | Yes | `recognition`, `tagging`, `enhance`, `taxonomy`, `culling`, `interop`, `studio`, `view`, or `sync` |
| `vendor` / `summary` | `string` | No | Author/org and concise single-line summary |
| `pitta_version` | `string` | Yes | SemVer requirement (`since`/`until`), e.g. `">=0.2.0, <2.0.0"` |
| `wit_world` | `string` | No | Historical WASM field: `"pitta:plugin@0.1.0"`. Validated for magic header only; never executed. |
| `[process]` | `table` | No | Native process plugin: `command` (relative to plugin dir or PATH), `args`, `env`, `timeout_ms` (default `330000`). The host injects `PITTA_SOCKET`, `PITTA_PLUGIN_ID`, `PITTA_PLUGIN_DIR`, and on Windows loopback TCP `PITTA_TOKEN` for the first-frame handshake; the plugin connects to that local Socket. No sandbox; runs with the user's privileges. |
| `onnx_opset` | `u32` | No | Max ONNX opset used by bundled models (checked against host `HOST_MAX_ONNX_OPSET`) |
| `license` | `string` | Yes | SPDX license identifier (e.g. `"MIT"`, `"AGPL-3.0"`, `"CC-BY-NC-4.0"`) |
| `commercial_ok` | `bool` | Yes | Whether commercial distribution is allowed |
| `estimated_ram_mb` | `u32` | No | Approximate resident memory footprint shown in Plugin Manager |
| `targets` | `string[]` | No | Target runtimes, e.g. `["desktop"]` or `["desktop", "android"]` |
| `permissions` | `string[]` | No | Requested permissions (see §4) |
| `[dependencies]` | `table` | No | `requires`, `recommends`, `enhances` (`id@<VersionReq>` or `extension:<point>(k=v)`) |
| `[[extensions]]` | `table[]` | Yes | At least one extension declaration (`point = "..."`); `driver` must match the point's allowed driver list and `DeclaredOnly` points are rejected (see §2). `driver = "process"` requires `[process]`. |
| `[[actions]]` | `table[]` | No | Menu/bar/palette actions (`id`, `label`, `add_to_group`, `when`, `shortcut`) |
| `[[files]]` | `table[]` | Yes | Integrity manifest (`path`, `size_bytes`, `sha256`), auto-populated by `pitta-pack`; include executables used by `[process]` |

---

## 2. Extension Points, Host Support & Action Groups

### 37 Standard Extension Points

The registry is `ExtensionPointId::ALL` (37 entries = 28 existing + 9 added). `HostSupport` in `ExtensionPointId::host_support()` has three levels:

- `Supported` — the host consumes the point, or a bundled manifest drives it.
- `DeclaredOnly` — manifest/protocol declaration only; the host is not wired yet, and installation rejects the plugin.
- `Deprecated` — accepted for compatibility only; new plugins must use the replacement.

The allowed drivers come from `ExtensionPointId::supported_drivers()`. Every `Supported` point has a non-empty allowed-driver list; `DeclaredOnly` remains a protocol state for future points and rejects installation.

`process` is an allowed driver on **27 points**: `recognize.detector`, `recognize.visual_embedder`, `recognize.taxon_index`, `recognize.specialist`, `recognize.text_semantic`, `recognize.audio_classifier`, `recognize.image_tagger`, `enhance.denoiser`, `enhance.upscaler`, `cull.quality_scorer`, `cull.burst_policy`, `inspection.duplicate_finder`, `ingest.source`, `record.importer`, `record.exporter`, `export.archiver`, `metadata.sidecar`, `studio.template`, `external.tool`, `sync.provider`, `ui.center_view`, `ui.tool_window`, `ui.inspector_section`, `ui.canvas_overlay`, `ui.map_layer`, `ui.smart_filter`, and `ui.settings`. A manifest that declares `driver = "process"` without `[process]` fails validation with `InvalidManifest`. See §7 for the protocol and host wiring status.

> **Desktop v0.3 driver note:** All 12 official `pitta.bundled.*` business plugins and all 9 AI/enhance points (`recognize.*`, `enhance.*`) strictly require `driver = "process"` in `ExtensionPointId::supported_drivers()`. Legacy `builtin_*` business drivers have been removed from the host, and legacy unexecutable `onnx_*` / `npy_*` / `yolo_*` drivers are rejected by `validate_manifest_extensions` (`PluginState::Faulted` on scan) — model inference executes inside `photo-inference-broker` on behalf of `driver = "process"` plugins.

| Domain | Extension point ID | Host support | Allowed drivers |
|---|---|---|---|
| AI & Multimodal | `recognize.detector` | `Supported` | `process` |
| AI & Multimodal | `recognize.visual_embedder` | `Supported` | `process` |
| AI & Multimodal | `recognize.taxon_index` | `Supported` | `process` |
| AI & Multimodal | `recognize.specialist` | `Supported` | `process` |
| AI & Multimodal | `recognize.text_semantic` | `Supported` | `process` |
| AI & Multimodal | `recognize.audio_classifier` | `Supported` | `process` |
| AI & Multimodal | `recognize.image_tagger` | `Supported` | `process` |
| AI & Multimodal | `enhance.denoiser` | `Supported` | `process` |
| AI & Multimodal | `enhance.upscaler` | `Supported` | `process` |
| AI & Multimodal | `edit.preset` | `Supported` | `declarative_preset` |
| Taxonomy & Culling | `taxonomy.catalog_provider` | `Supported` | `sqlite_builtin`, `declarative_json` |
| Taxonomy & Culling | `cull.quality_scorer` | `Supported` | `process` |
| Taxonomy & Culling | `cull.burst_policy` | `Supported` | `process` |
| Taxonomy & Culling | `inspection.duplicate_finder` | `Supported` | `process` |
| Taxonomy & Culling | `geo.region_provider` | `Supported` | `geojson_regions` |
| Import, Export & Interop | `ingest.source` | `Supported` | `process` |
| Import, Export & Interop | `record.importer` | `Supported` | `declarative_json`, `declarative_template`, `process` |
| Import, Export & Interop | `record.exporter` | `Supported` | `declarative_json`, `declarative_template`, `process` |
| Import, Export & Interop | `export.archiver` | `Supported` | `declarative_json`, `declarative_template`, `process` |
| Import, Export & Interop | `metadata.sidecar` | `Supported` | `process` |
| Import, Export & Interop | `studio.template` | `Supported` | `declarative_json`, `process` |
| Import, Export & Interop | `external.tool` | `Supported` | `process` |
| Import, Export & Interop | `sync.provider` | `Supported` | `process` |
| Import, Export & Interop | `metadata.exif_provider` | `Supported` | `builtin_exiftool`, `builtin_flashraw` |
| Import, Export & Interop | `export.naming_token` | `Supported` | `declarative_token` |
| Import, Export & Interop | `export.transcoder` | `Supported` | `builtin_jpeg`, `builtin_png` |
| Import, Export & Interop | `decode.provider` | `Supported` | `builtin_image_decoder`, `builtin_raw_decoder` |
| View & Shell UI | `ui.center_view` | `Supported` | `declarative_ui`, `process` |
| View & Shell UI | `ui.tool_window` | `Supported` | `declarative_ui`, `process` |
| View & Shell UI | `ui.inspector_section` | `Supported` | `declarative_ui`, `process` |
| View & Shell UI | `ui.canvas_overlay` | `Supported` | `declarative_ui`, `process` |
| View & Shell UI | `ui.map_layer` | `Supported` | `geojson_overlay`, `process` |
| View & Shell UI | `ui.smart_filter` | `Supported` | `declarative_json`, `process` |
| View & Shell UI | `ui.action` | `Deprecated` | *(unrestricted for legacy manifests; use `[[actions]]` instead)* |
| View & Shell UI | `ui.settings` | `Supported` | `declarative_ui`, `declarative_json`, `process` |
| Event & Automation | `event.hook` | `Supported` | `builtin_notify`, `builtin_log` |
| Event & Automation | `automation.trigger` | `Supported` | `builtin_notify`, `builtin_log` |

`ui.action` is `Deprecated`: new plugins declare actions with `[[actions]]` instead. Existing manifests that use `ui.action` still pass install validation.

**`recognize.detector` details** — Runs with `driver = "process"` through `photo-plugin-vision --mode detect` (`[process].args = ["--mode", "detect"]`): the plugin forwards `detect` params to `host.inference.vision.detect` in `photo-inference-broker` (which executes the YOLO ONNX model) and returns the result unchanged. Required/supported extension fields: `model_file`, `class_map_file` (JSON mapping raw class IDs to Pitta coarse names or categories), `input_size` (default `640`), `output_layout` (`auto` | `ultralytics_transposed` | `end2end_xyxy_score_cls`), `box_coords` (`pixel` | `normalized`), `score_threshold`, `standalone_min_score`, `nms_iou`, `is_bird_specialist`, suppression/hierarchy flags (`non_bio_suppress_ratio`, `plant_over_bird_suppress_ratio`, `collapse_plant_hierarchy`, `collapse_animal_hierarchy`, `clean_plant_overlap_iou`), and optional `[[settings_schema]]` sliders. Reference templates: `external-plugins/pitta.detector.{bird,general}/plugin-process.toml`.

**Other supported points** — `recognize.visual_embedder` defines `embed_space` + `dim`; `recognize.taxon_index` provides zero-shot cosine/prototype indexes; `recognize.text_semantic` provides text encoders/concept prototypes; `taxonomy.catalog_provider` provides local/global/protection catalog overlays; `ui.tool_window` accepts `placement = "right" | "bottom" | "left"` (default `"right"`); `ui.center_view` mounts in the left 38px activity rail; `ui.inspector_section` appends structured cards to the right Inspector panel.

### HostSupport, `supported_drivers` & Install Validation

`ExtensionPointDescriptor` (returned by `all_extension_point_descriptors()`) carries `id`, `domain_group`, `display_name`, `host_support`, and `supported_drivers`. The host runs `validate_manifest_extensions(&manifest)` in `installer::finalize_staged_install`, so both `.pp` archive install and local directory install (`PluginManager::install_directory`) enforce the same rules:

1. An extension that points at a `DeclaredOnly` point fails with `PluginError::Incompatible`.
2. An extension whose `driver` is set, where the point has a non-empty driver list and the driver is not in it, fails with `PluginError::InvalidManifest`.
3. A `Deprecated` point (`ui.action`) is allowed through; omitting `driver` skips rule 2.

Failed installs never replace the installed version; the staging directory and rollback behavior are unchanged.

### Official Business Plugins (External Packages) & Host Queries

The 12 former built-in business modules (`pitta.bundled.*`) now ship as external plugin packages under `external-plugins/pitta.bundled.*/plugin.toml`. They declare extension points, settings and permissions; plugins converted to the process runtime declare `driver = "process"` and bundle their executable under `bin/` (for example `pitta.bundled.bird-pose-tagger` ships `bin/photo-plugin-vision`). All release profiles (`core`, `bird`, `full`) preinstall them into `<data_root>/plugins/`; for development or headless smokes stage them with:

```bash
go run ./tools/pitta-pack stage --profile core \
  --vision-plugin-binary desktop/target/debug/photo-plugin-vision \
  --tools-plugin-binary desktop/target/debug/photo-plugin-tools \
  --plugin-binaries-dir desktop/target/debug \
  --out ~/.local/share/pitta/plugins
```

The host no longer statically registers bundled plugins: `BundledFeature`, `bundled_plugin_specs()`, `PluginOrigin::Bundled`, `feature_enabled`, `is_bundled`, `bindings_for_external` and `actions_for_external` are removed. Use plugin ID constants and capability queries instead:

```rust
use photo_plugin::{ActionGroupId, ExtensionPointId, plugin_ids};

let atlas_id = plugin_ids::BIRDING_ATLAS_ID;
let atlas_enabled = caps.is_enabled(atlas_id);
let has_records = caps.has_point(ExtensionPointId::RecordImporter);
let has_atlas = caps.has_binding_with(
    ExtensionPointId::UiCenterView,
    "view_id",
    "species_atlas",
);
let has_sync = caps.has_driver(ExtensionPointId::SyncProvider, "process");
let exporters = caps.bindings_for(ExtensionPointId::RecordExporter);
let actions = caps.actions_for(ActionGroupId::CommandPalette);
let origin = caps.origins.get(atlas_id);
```

`EffectiveCapabilities` exposes `is_enabled`, `origins`, `has_point`, `has_binding_with`, `has_driver`, `bindings_for`, and `actions_for`. `plugin_ids::is_birding_workflow_plugin` / `enables_birding_workflow` define the birding-workflow group. The Plugin Manager `Installed` tab shows one unified list (grouping is by `PluginOrigin`).

### 9 New Extension Points & Declaration Examples

All nine new points are `Supported` and have host consumers; `DeclaredOnly` remains available for future points and rejects installation.

**`metadata.exif_provider` (`Supported`)** — drivers `builtin_exiftool` and `builtin_flashraw`. Declare the driver you need; no additional params are required. The host walks bindings in priority order and installs the first driver it can construct via `provider_for_driver`; if none can be constructed it clears the provider and falls back to the lazy default chain (exiftool, then FlashRaw).

```toml
[[extensions]]
point = "metadata.exif_provider"
driver = "builtin_flashraw"
```

**`export.naming_token` (`Supported`)** — driver `declarative_token`; params `token` (placeholder name, used as `{token}`) and `value` (string, integer, float, or boolean, rendered as text). For duplicate token names, the binding with higher priority wins. The engine's `render_name_template_with_tokens` overlays plugin tokens after built-in placeholders; unknown placeholders stay literal.

```toml
[[extensions]]
point = "export.naming_token"
driver = "declarative_token"
token = "camera"
value = "Pitta"
```

**`edit.preset` (`Supported`)** — driver `declarative_preset`; params `name`, `exposure` (EV, float, ±3.0), `contrast`, `saturation`, `shadows`, `highlights`, `temperature`, `tint` (integers, -100..100). Values are clamped with the same rules as `photo_config::AdjustPreset`. The host exposes them as read-only presets for display and application; they are not written into the user's configured preset list. If `name` is empty, the host falls back to `title`, then to the plugin name.

```toml
[[extensions]]
point = "edit.preset"
driver = "declarative_preset"
name = "Warm Bird"
exposure = 0.3
contrast = 8
saturation = 6
shadows = 10
highlights = -12
temperature = 15
tint = 2
```

**`enhance.upscaler`** — driver `process`; required `model_file`; optional `scale` (`2` or `4`, default inferred from the output tensor, fallback 2), `tile_size` (default 640, 128..1024), `overlap` (default 64), `align_multiple` (default 64), `input_name` (default `image`), `output_name` (default `upscaled`), `default_strength` (0..1, default 1.0). The host offers an "AI 超分" switch in the export dialog when the point is present and runs the upscaler after denoise and before encoding. Process plugins receive `upscale` requests over the local Socket and forward tiled ONNX inference to `host.inference.vision.upscale`.

```toml
[process]
command = "bin/photo-plugin-vision"
args = ["--mode", "upscale"]

[[extensions]]
point = "enhance.upscaler"
driver = "process"
model_file = "upscale_x2.onnx"
scale = 2
```

**`export.transcoder`** — drivers `builtin_jpeg` (writes .jpg) and `builtin_png` (writes .png). The first matching enabled binding decides the export format; with no binding or an unknown driver the host falls back to `builtin_jpeg`.

```toml
[[extensions]]
point = "export.transcoder"
driver = "builtin_png"
```

**`decode.provider`** — drivers `builtin_image_decoder` and `builtin_raw_decoder`. Bindings gate the host's built-in decoders: when bindings exist, only the listed drivers stay enabled; disabling the raw decoder skips RAW files and makes RAW decode entry points return errors. When no binding exists both decoders stay enabled (default).

```toml
[[extensions]]
point = "decode.provider"
driver = "builtin_raw_decoder"
```

**`geo.region_provider`** — driver `geojson_regions`; params `geojson_file` (falls back to `file` / `geojson`). The host loads the GeoJSON province feature collection as an overlay layer consulted before the built-in static polygons; the overlay may be cleared at runtime.

```toml
[[extensions]]
point = "geo.region_provider"
driver = "geojson_regions"
geojson_file = "provinces.geojson"
```

**`event.hook`** — drivers `builtin_notify` (writes the status bar message) and `builtin_log` (writes tracing info). Param `event` selects one of `scan.completed`, `recognition.completed`, `import.completed`; optional `message` supports `{plugin}`, `{event}` and payload placeholders such as `{folder}`, `{count}`, `{done}`, `{total}`, `{succeeded}`.

```toml
[[extensions]]
point = "event.hook"
driver = "builtin_notify"
event = "scan.completed"
message = "{plugin} 完成扫描：{count} 张"
```

**`automation.trigger`** — drivers `builtin_notify` and `builtin_log`. Param `on` accepts `startup`, `app_start`, `app.startup` (runs once on app start) or one of the event names above; optional `message` uses the same placeholders.

```toml
[[extensions]]
point = "automation.trigger"
driver = "builtin_notify"
on = "startup"
message = "{plugin} 已就绪"
```

### 8 Host Action Groups (`add_to_group`)

- `HeaderImportMenu` — Top header `导入 ▾` dropdown
- `GridCullMenu` — Action bar `初筛与查重 ▾` menu
- `GridOrganizeMenu` — Action bar `整理与批处理 ▾` menu
- `ImportExportMenu` — Action bar `导出与互通 ▾` menu
- `GridActionBar` — Row 2 primary action bar (priority-packed)
- `GridOverflow` — Automatic `[⋯]` overflow menu on narrow viewports
- `PhotoContextMenu` — Grid/preview context menu (filtered by `when`)
- `CommandPalette` — Global `Ctrl+K` command palette (all `[[actions]]` auto-indexed)

---

## 3. Declarative `UiNode` IR & Visual Rules

Plugins never supply HTML, CSS, or raw GPUI widgets. Instead, plugins emit a constrained `UiNode` tree rendered natively by the host.

### 17 `UiNode` Variants

- **Layout (6)**: `VStack`, `HStack`, `Section`, `ScrollArea`, `Split`, `Divider`
- **Display (6)**: `Text`, `KeyValue`, `Badge`, `Progress`, `List`, `Image`
- **Interactive (5)**: `Button`, `Toggle`, `Select`, `Slider`, `TextInput`

### Non-Negotiable Host Theme & Layout Rules

- **Hairline Borders**: All borders are fixed at `0.5px` (`BORDER_WIDTH`). Heavy drop shadows and colored left-edge card stripes are forbidden.
- **Typography Scale**: `TextStyle` (`photo_plugin::ui_ir::TextStyle`, snake_case on the wire) exposes five variants across three locked sizes: `title` (`14px`), `body` (`13px`), `caption` (`12px`; never smaller than `12px`), `mono_body` (`13px` monospace), and `mono_caption` (`12px` monospace). (`KeyValue` uses a separate `mono: bool` field.)
- **Semantic Tones Only**: `Tone` (for `Text`: `primary`, `secondary`, `muted`, `accent`, `success`, `warning`, `danger`) and `SemanticTone` (for `Badge`: `neutral`, `accent`, `success`, `warning`, `danger`, `info`) map automatically to the host's Obsidian Slate (dark) and Archival Herbarium (light) themes. Arbitrary hex colors are disallowed.
- **Copy Discipline**: Do not use middle-dot (`·`) separators in UI labels or descriptions.
- **Narrow Viewport & Timeout Safety**: Panels must fit cleanly at `1366×768` (`240–480px` right dock, `160–320px` bottom drawer). Single UI renders exceeding **200ms** trip the host circuit breaker (background tasks time out at **30s**). `TextInput` is managed by host IME state.

---

## 4. Permissions & `HostEffect`

Plugins never write directly to disk or SQLite. Interactions return `HostEffect` values checked against `permissions` in `plugin.toml`:

| Permission | Granted Capabilities | Default |
|---|---|---|
| `ui.panel` | Return `UiNode` trees for declared `ui.*` slots | Implicit on enable |
| `photo.read` | Read photo metadata summaries, EXIF, and read-only preview bytes; required for every `host.inference.*` and `host.asset.*` host-service call | Required in `permissions` for host services |
| `photo.write_metadata` | Emit `ApplyTaxon`, `UpdateKeywords`, `SetMarks`, `SetQuality`, `ApplyRecognition` | Requires declaration |
| `photo.delete` | Emit `TrashPaths` (moves photos to the system trash; rescan follows) | Requires declaration + install prompt |
| `network` | Call `host::http-request` | Requires declaration + install prompt |
| `fs.export` | Emit `WriteExportFiles` (host prompts user for destination directory) | Requires declaration + folder prompt |

`HostEffect` permission checks apply to declarative and process UI plugins alike. `HostEffect::SetQuality { entries }` (wire tag `set_quality`, each entry `{ rel_path, subject_sharpness, head_sharpness, aesthetic_score, quality_score }`) and `HostEffect::ApplyRecognition { rel_path, recognition }` (wire tag `apply_recognition`) require `photo.write_metadata`; `HostEffect::OpenToolWindow { slot_id, placement }` (wire tag `open_tool_window`, placement left/right/bottom) toggles the invoking plugin's declared `ui.tool_window` slot; `HostEffect::OpenCenterView { slot_id }` (wire tag `open_center_view`) activates the invoking plugin's declared `ui.center_view` slot; `HostEffect::TrashPaths { rel_paths }` (wire tag `trash_paths`) requires `photo.delete`; `HostEffect::OpenDialog { dialog_id }` with a built-in dialog name opens that host dialog, while any other `dialog_id` opens a **generic plugin modal** rendering the invoking plugin's `ui.render`/`ui.event` slot named `dialog_id` (closeable by Esc or `HostEffect::CloseDialog`). Native process code itself is not sandboxed; see §7. The host service layer also enforces `permissions` directly (snapshotted when the plugin process starts): `host.inference.*`, `host.asset.*`, `host.library.*`, `host.catalog.*`, and `host.ingest.open` require `"photo.read"`; `host.audio.recognize` requires **both** `"photo.read"` and `"photo.write_metadata"`; `host.records.import` requires `"photo.read"` (or `"photo.write_metadata"`) for `dry_run: true` and `"photo.write_metadata"` for `dry_run: false`.

---

## 5. WIT Contract (`pitta:plugin@0.1.0`) — Historical

> **Historical only.** Pitta abandoned the WASM sandbox runtime on 2026-12-16. Code plugins now use native processes (§7); the WIT world below is retained as a design artifact. `wasmtime` is not a dependency, `plugin.wasm` is never loaded or executed, and `WasmAbiValidator` only checks the `\0asm` magic header and `wit_world` value. Declarative plugins read static files; process plugins run `[process].command`.

See [wit/pitta-plugin.wit](wit/pitta-plugin.wit) for the historical WebAssembly Component Model definition:
- `import host`: `log`, `http-request`, `lookup-taxon`
- `export ui`: `render-slot(slot-id, ctx-json, event-json) -> result<ui-response, string>`
- `export provider`: `classify-crop(image-bytes, region)`, `export-records(items-json)`, `tag-image(image-bytes, bbox-json, domains)`

**Runtime status**: no WASM execution engine exists in the host. Do not describe WASM `provider` exports as available capabilities. The active extension mechanisms are declarative data plugins and native process plugins (§7).

---

## 6. Packaging with `pitta-pack` (`tools/pitta-pack`)

`pitta-pack` is a standalone Go CLI (located at `tools/pitta-pack`) replacing the legacy Python packager with zero runtime Python dependency. You can invoke it via `go run ./tools/pitta-pack <cmd>` or compile it once (`cd tools/pitta-pack && go build -o pitta-pack .`).

Package any plugin directory (computes real `[[files]]` `size_bytes` + `sha256`, stores `.onnx`/`.npy` with `ZIP_STORED` and text/JSON/TOML/WASM with `ZIP_DEFLATED`):

```bash
go run ./tools/pitta-pack pack \
  desktop/sdk/examples/sample-field-notes \
  --out /tmp/pitta-sdk-test
```

Validate any `.pp` archive, `.ppb` bundle, or unpacked plugin directory against its `[[files]]` SHA-256 digests:

```bash
go run ./tools/pitta-pack verify /tmp/pitta-sdk-test/org.pitta.sample-field-notes-0.1.0.pp
```

Scaffold a new minimal declarative plugin directory:

```bash
go run ./tools/pitta-pack init ./my-plugin --id org.example.my-plugin --name "My Plugin"
```

Bundle several `.pp` archives into one `.ppb` plugin bundle (ZIP with `ppb.toml` + `plugins/*.pp`; the plugin manager can install `*.ppb` offline):

```bash
go run ./tools/pitta-pack bundle ~/App/pitta-birding-bundle/pitta.bundle.birding-1.0.0.ppb \
  --bundle-id bundle.birding \
  --bundle-name '观鸟专精套装' \
  --bundle-version 1.0.0 \
  --plugin-pp ~/App/pitta-birding-bundle/pitta.detector.bird-1.0.0.pp \
  --plugin-pp ~/App/pitta-birding-bundle/pitta.classifier.birdtrace-1.0.0.pp
```

`.ppb` 格式：`ppb.toml`（`schema=1`、`id`、`name`、`version`、可选 `summary`、`plugins = [...]`）+ `plugins/<id>-<version>.pp`。宿主安装时逐个 `.pp` 走原子安装与完整性校验，任一失败则中止并保留已安装项；安装前统一做高敏感权限确认。

Build official `.pp` archives and unified `registry.json` (shared with Android `Pica`; official model specs load process templates from `external-plugins/` and require `--vision-plugin-binary`):

```bash
go run ./tools/pitta-pack official \
  --models-dir models \
  --taxon-dir desktop/data/taxon \
  --vision-plugin-binary desktop/target/release/photo-plugin-vision \
  --out dist/plugins-repo
```

Package a single external business plugin directory with its compiled process binary (use `--plugin-binaries-dir` to auto-discover binaries by stem, or `--plugin-binary STEM=PATH` / `--tools-plugin-binary` / `--vision-plugin-binary`):

```bash
go run ./tools/pitta-pack pack \
  external-plugins/pitta.bundled.xmp-interop \
  --plugin-binaries-dir desktop/target/release \
  --out /tmp/pitta-xmp-out
```

`--vision-plugin-binary <path>` bundles `bin/photo-plugin-vision` (`bin/photo-plugin-vision.exe` for Windows `.exe` inputs) into detector, classifier, SCUNet, and `pitta.bundled.bird-pose-tagger` packages; `--tools-plugin-binary <path>` bundles `bin/photo-plugin-tools(.exe)` into `duplicates`, `nest-sync`, `smart-cull`, and `multimodal-media`; `--plugin-binaries-dir <dir>` (or repeatable `--plugin-binary STEM=PATH`) supplies the remaining 7 business plugin binaries (`photo-plugin-{xmp,records,studio,archive,footprint,birdreport,atlas}`). In every case `[process].command` inside the packaged archive is rewritten to match the bundled path (preserving `.exe` on Windows), while `--write-manifest` writes back hashes only for files present in the source directory. Release packaging scripts (`package.sh`, `package-windows.sh`, `package-windows.ps1`, `package-macos.sh`) invoke `pitta-pack stage` automatically (building `desktop/target/pitta-pack` or using `$PITTA_PACK_BIN` when set).

Run the Go unit test suite for `pitta-pack`:

```bash
(cd tools/pitta-pack && go test -v ./...)
```

SDK examples:

- `desktop/sdk/examples/sample-field-notes/`: declarative UI, template, exporter, and GeoJSON plugin.
- `desktop/sdk/examples/process-vision/`: native process plugin with `plugin.py` connecting to `PITTA_SOCKET`, `[process]`, and `recognize.taxon_index` using `driver = "process"`.

## 7. Native Process Plugins

Native process plugins run their own code in a separate process with the user's privileges. There is no sandbox and no WASM runtime requirement. The host launches the process lazily on the first request. Each plugin process connects to a local Socket that the host creates for it, and the two sides exchange bidirectional JSON-RPC 2.0 messages over that Socket using 4-byte length-prefixed frames. Declarative data plugins remain static: the host reads their JSON/TOML/GeoJSON files directly and never starts a process.

> **Transport history.** The earlier NDJSON-over-stdin/stdout transport (`protocolVersion = 1`) was replaced on 2026-12-17 by the Socket transport (`protocolVersion = 2`). NDJSON stdio is deprecated: new plugins must connect to `PITTA_SOCKET` and read/write length-prefixed frames. On Unix the Unix Domain Socket sits in a host-created `0o700` directory and relies on directory permissions; on Windows the transport is loopback TCP protected by a first-frame token handshake (`PITTA_TOKEN`). `stdout` and `stderr` now carry only human-readable logs, which the host forwards to its log.

### Declarative vs process boundary

| Aspect | Declarative data plugins | Native process plugins |
|---|---|---|
| Driver examples | `declarative_ui`, `declarative_json`, `declarative_template`, `declarative_token`, `declarative_preset`, `geojson_overlay`, `geojson_regions` | `process` |
| Host input | Static files in the plugin directory (`ui_tree.json`, template JSON, GeoJSON, manifest params) | Local Socket (Unix Domain Socket on Unix, loopback TCP on Windows) carrying 4-byte length-prefixed JSON-RPC 2.0 frames |
| Capability | Static UI trees, templates, tokens, presets, map layers, catalogs | Detection, classification, embeddings, tagging, denoise, upscale, audio, dynamic UI, and future export hooks |
| Manifest | Extension point plus static file/param fields | `[process]` plus extension point with `driver = "process"` |
| Isolation | Host-parsed data; no plugin code runs | No sandbox; runs as the user; host checks `HostEffect` permissions and the `photo.read` gate on host services |

Use declarative drivers when static data or parameters express the extension. Use `process` when the extension needs code to compute results or render dynamic UI.

### Manifest, transport, and lifecycle

```toml
[process]
command = "plugin.py"      # relative to plugin dir, or a command on PATH
args = ["--model", "model.onnx"]
env = { MY_PLUGIN_DEBUG = "1" }
timeout_ms = 330000        # optional; default 330000, clamped to at least 1

[[extensions]]
point = "recognize.taxon_index"
driver = "process"
embed_space = "process-vision-sim"
dim = 8
```

- `command` is resolved against the plugin install directory first; if no such file exists, it is treated as a `PATH` command.
- The host sets the process working directory to the plugin directory and sets `PITTA_PLUGIN_ID`, `PITTA_PLUGIN_DIR`, and `PITTA_SOCKET`. `[process].env` adds or overrides environment variables; the host-injected `PITTA_*` variables are applied afterwards and cannot be overridden.
- `PITTA_SOCKET` is the endpoint the plugin must connect to. On Unix it is a Unix Domain Socket path inside a host-created `0o700` temporary directory (for example `/tmp/pitta-plugin-<pid>-<n>/plugin.sock`); the host relies on those directory permissions for access control and performs no token handshake. On Windows it is a loopback TCP endpoint formatted as `tcp://127.0.0.1:<port>`, and the host also injects a random per-process `PITTA_TOKEN`.
- **Shared Process Pool (`ProcessPool` / `SharedProcessClient`)**: the host shares **one OS process per plugin** via `photo_plugin::shared_process_client(plugin_id, plugin_dir, decl, permissions)` keyed by `(plugin_id, plugin_dir, command, args)` with reference counting. Multiple extension points declared by the same plugin (for example UI rendering + background jobs + recognition/tagging) share that single process and Socket connection, and `host.inference.plugin.release` is only sent to the broker when the last handle drops or shuts down.
- **Full-duplex Rust plugin server (`RpcConnection::serve_from_env` + `HostCaller`)**: Rust process plugins should use `photo_plugin::RpcConnection::serve_from_env(handler)` where `handler: Fn(HostCaller, String, Value) -> Result<Value, String> + Send + Sync + 'static`. It reads `PITTA_SOCKET`/`PITTA_TOKEN`, performs the optional loopback handshake, spawns a stdin-EOF watchdog thread (exiting cleanly with code `0` if the host dies), and dispatches incoming host requests across a bounded 16-worker pool so slow `background.run` jobs never block concurrent `ui.render` / `ui.event` calls. Inside handlers, use the cloneable `HostCaller` (`request`, `request_with_timeout`, `notify`, `is_closed`) to invoke `host.*` services safely from any thread. (`HostClient` remains available for backward compatibility / single-threaded scripts.)
- The executable must have its executable bit set (for example `chmod 755 plugin.py`) and must be listed in `[[files]]`; `pitta-pack` fills `[[files]]` automatically.
- A manifest declaring `driver = "process"` must include `[process]`; validation fails with `InvalidManifest` otherwise.
- The plugin must connect to `PITTA_SOCKET` itself. The host accepts the connection and waits up to `[process].timeout_ms` for it; if the process exits first or the timeout expires, the request fails.
- **Frame format**: each frame is a 4-byte big-endian unsigned integer length followed by that many bytes of UTF-8 JSON. The maximum frame size is 256 MiB; a zero-length or oversized length is invalid. Both directions use the same framing.
- **Loopback TCP handshake (Windows)**: when `PITTA_TOKEN` is present, the plugin's first frame must be a JSON-RPC request `{"jsonrpc":"2.0","id":<n>,"method":"pitta.handshake","params":{"token":"<PITTA_TOKEN>"}}`. The host compares the token in constant time, replies `{"result":{"ok":true}}` on success, and rejects the connection with error `-32001` (`握手鉴权失败`) otherwise. The host keeps listening until an authenticated connection arrives; the handshake read has a 5s timeout. Unix Domain Socket connections skip this handshake.
- **Bidirectional JSON-RPC 2.0**: the host sends requests to plugin methods (below) with an integer `id`; the plugin replies with the same `id`. The plugin may also send requests to the host's `host.*` services with its own integer `id`, and either side may send notifications (a `method` without `id`). Requests are answered with the same `id`; notifications get no response.
- The host matches responses by `id` and ignores responses with an unknown `id`. Do not write protocol bytes to `stdout`/`stderr`; use `host.log.write` or stderr for diagnostics.
- **Initialization handshake**: after the Socket connects, the first host request is `initialize` with `{ "protocolVersion": 2, "pluginId": "...", "pluginDir": "..." }`. The plugin must reply with a result object (conventionally `{ "protocolVersion": 2, "name": "...", "methods": [...] }`). If `initialize` fails, the host stops the process and aborts the request.
- On success the host returns `result` (or `null` when absent). If `error` is present, the host raises `PluginError::RuntimeFault` using `error.message`; standard JSON-RPC codes (`-32700`, `-32601`, `-32602`, `-32603`) are recommended. Errors returned by the host services use code `-32000`; transport limits and handshake rejection use `-32001`.

### Lifecycle, timeout, and errors

- **Lazy start**: the first request creates the Socket listener, spawns the process, waits for the plugin to connect, then sends `initialize`. Later requests reuse the process and connection. Disabling, uninstalling, or rescanning the plugin drops its clients and kills the process.
- **Timeout**: `[process].timeout_ms` (default `330000`, minimum `1`) bounds both the Socket connection wait and each host-to-plugin request. On timeout the host kills and reaps the process, removes the temporary Socket directory, returns `PluginError::RuntimeTimeout`, and starts a fresh process lazily on the next request.
- **Process failure**: spawn failure, Socket connect/accept failure, transport read/write failure, or the peer closing the connection returns `PluginError::RuntimeFault`; the host stops the process and restarts lazily on the next request.
- **JSON-RPC error**: a plugin error response returns `PluginError::RuntimeFault("插件 '<id>' 进程错误: <message>")`; the process stays running.
- **Host service calls**: `host.*` requests sent by the plugin are dispatched by the host on separate worker threads, up to 16 concurrent requests per connection; requests beyond that limit receive JSON-RPC error `-32001` (`宿主服务并发超限`). Do not send fire-and-forget requests expecting unbounded concurrency. While the plugin waits for a `host.*` response, host requests that arrive on the same connection are deferred in a queue (maximum 64). When the queue overflows, the oldest deferred request is dropped and the plugin answers it with error `-32001` (`宿主请求队列溢出`) if it had an `id`; dropped notifications get no response. Call `next_request` regularly so the host is not kept waiting.
- `host.inference.*` calls are forwarded to the broker with a 300s request cap; keep `[process].timeout_ms` large enough for the plugin's full request (including any inference) to finish.
- **Shutdown**: dropping `ProcessClient` or calling `shutdown()` kills/waits for the process and removes the temporary Socket directory. The host keeps the plugin's stdin pipe open so the plugin can detect host exit (EOF on stdin). In-memory state does not survive a timeout or crash.
- **UI timeouts**: UI slot rendering is additionally guarded by the `PluginRuntime` circuit breaker at `200ms` (the slot shows a fallback card and the plugin is marked faulted); background jobs time out at `30s`. UI methods must return well within `200ms`; do heavy work asynchronously and report progress through `HostEffect`.

### No sandbox

Native process plugins are not sandboxed. They run with the same OS user and privileges as Pitta and can read/write files, access the network, and spawn subprocesses directly. Manifest `permissions` and `HostEffect` permission checks still apply to effects returned through the UI protocol, but they are a contract and UI capability check, not an OS sandbox. Install only plugins you trust.

### Host services (plugin → host)

Plugins call host capabilities with regular JSON-RPC requests whose method starts with `host.`. The host injects `plugin_id` and `plugin_dir` into every request, so the plugin does not need to send them. Calls to `host.inference.*` are forwarded to the independent `photo-inference-broker` process (see below); the rest are handled in the host process.

| Method | Request params | Result | Notes |
|---|---|---|---|
| `host.inference.session.open` | `{ "model_path": "...", "model_sha256": "..."?, "ep": "auto" \| "cpu" \| "directml"? }` | `{ "handle_id": "...", "input_names": [...], "output_names": [...] }` | `model_path` is relative to `plugin_dir` or resolves inside `plugin_dir` (escape attempts rejected). `handle_id` is scoped to the calling `plugin_id`; `ep` is honored in session creation and cache keying. Requires `photo.read`. |
| `host.inference.session.run` | `{ "handle_id": "...", "inputs": [{ "name": "..."?, "shape": [u32...], "dtype": "f32" \| "i64" \| "u8", "data_b64": "..." }] }` | `{ "outputs": [{ "name": "...", "shape": [u32...], "dtype": "f32" \| "i64" \| "u8", "data_b64": "..." }] }` | `data_b64` is base64 of raw little-endian bytes (`f32`, `i64`, or `u8`). Handles are scoped to the calling `plugin_id`. Requires `photo.read`. |
| `host.inference.session.close` | `{ "handle_id": "..." }` | `null` | Drops the calling plugin's handle. The underlying session stays in the broker cache as an idle entry for LRU reuse. |
| `host.inference.plugin.release` | `{ "plugin_id": "...", "plugin_dir": "..." }` | `null` | Host-internal only. Sent when the last shared process handle closes: drops all handles owned by that plugin, evicts its vision/detector caches (even when `plugin_dir` is omitted) and idle sessions, and cancels running tasks. Plugin calls are rejected. |
| `host.inference.plugin.evict` | `{ "plugin_id": "...", "plugin_dir": "..." }` | `null` | Host-internal only. On-demand eviction with the same cleanup as `plugin.release` (used on disable/rescan/uninstall). Plugin calls are rejected. |
| `host.inference.cache.clear` | `{}` | `null` | Host-internal only. Clears broker vision/detector caches and idle ORT sessions; active handle sessions stay alive. Plugin calls are rejected. |
| `host.inference.task.cancel` | `{ "task_id": "..." }` | `null` | Host-internal only. Sets the cancel flag for an in-flight denoise/upscale task; broker stops before the next tile. Plugin calls are rejected. |
| `host.inference.vision.classify` | `{ "mode": "bioclip" \| "birdtrace", "image_png_b64": "...", "bbox": [x1,y1,x2,y2], "width": N, "height": N, "region": "..."? }` | `{ "taxon": TaxonMatch \| null, "classIndex": N \| null, "confidence": N \| null, "candidates": [TaxonCandidate], "failure": "none" \| "detection" \| "classification" \| "mapping" \| "assets" }` | High-level vision classification; `image_png_b64` (or validated `image_path`), normalized `bbox`, optional `region`. Host injects `host_data_dir`, `host_catalog_db`, and `plugin_settings_toml` (plugins cannot override). Requires `photo.read`. |
| `host.inference.vision.embed` | `{ "mode": "bioclip", "image_png_b64": "...", "bbox": [x1,y1,x2,y2], "width": N, "height": N, "region": "..."? }` | `{ "vector": [f32...] \| null }` | Image embedding for the given region. Host-injected context fields match `classify`. Requires `photo.read`. |
| `host.inference.vision.detect` | `{ "input": "letterbox", "input_size": N, "data_b64": "...", "score_floor": N, "pad_x": N, "pad_y": N, "scaled_w": N, "scaled_h": N }` | `{ "candidates": [{ "bbox": [x1,y1,x2,y2], "score": 0.9, "class": "bird" }] }` | Detector letterbox inference (`data_b64` is base64 little-endian f32 NCHW). Requires `photo.read`. |
| `host.inference.vision.denoise` | `{ "mode": "denoise", "image_png_b64": "...", "width": N, "height": N, "strength": N?, "task_id": "..."? }` | `{ "image_png_b64": "..." }` | Returns denoised PNG matching input dimensions. When `task_id` (`<plugin_id>\|...`) is set, broker emits `host.inference.task.progress` notifications and honors `host.inference.task.cancel`. Requires `photo.read`. |
| `host.inference.vision.upscale` | `{ "mode": "upscale", "image_png_b64": "...", "width": N, "height": N, "strength": N?, "task_id": "..."? }` | `{ "image_png_b64": "...", "width": N, "height": N }` | Returns upscaled PNG and dimensions. Supports the same `task_id` progress and cancellation as `denoise`. Requires `photo.read`. |
| `host.log.write` | `{ "level": "trace" \| "debug" \| "info" \| "warn" \| "error"?, "message": "..." }` | `null` | Default level is `info`; entries go to the host log tagged with the plugin ID. |
| `host.task.progress` | `{ "task_id": "...", "current": N?, "total": N?, "message": "..."? }` | `null` | Progress report for a plugin task; invokes the host progress listener (`set_task_progress_listener`) and renews the active `BackgroundJobTicket` heartbeat so long-running jobs do not time out. |
| `host.settings.get` | `{ "key": "..." }` | `{ "value": any }` | Reads `(plugin_id, key)` from `RecognitionHostContext.plugin_settings` (single source of truth), returning `{ "value": null }` when absent. |
| `host.settings.set` | `{ "key": "...", "value": any }` | `null` | Updates `(plugin_id, key)` in `RecognitionHostContext.plugin_settings` and triggers `set_settings_changed_listener` so `photo-ui` persists changes to `config.toml`. |
| `host.storage.get` | `{ "key": "..." }` | `{ "value": any }` | Durable per-plugin JSON storage under `<config_dir>/plugin-data/<plugin_id>/<key>.json` (`0o700` dir); missing keys return `{ "value": null }`. Keys allow `[A-Za-z0-9._-/]`. |
| `host.storage.set` | `{ "key": "...", "value": any }` | `null` | Atomically writes the JSON value (`0o600` sibling temp file -> `sync_all` -> `rename`). |
| `host.audio.recognize` | `{ "rel_path": string }` | `{ "predictions": [AudioPrediction...], "recognition": Recognition \| null }` | Runs the host audio recognizer on a relative path in the current folder, persists the recognition into folder/global DBs, and returns predictions. Requires **both** `photo.read` and `photo.write_metadata`. |
| `host.catalog.protection` | `{ "cn_name"?: string, "latin_name"?: string }` | `{ "cn_level": "class1" \| "class2" \| "sanyou" \| null, "iucn": string \| null, "latin_name": string \| null }` | Protection-list lookup backed by the host species catalog. Requires `photo.read`. |
| `host.library.observations` | `{}` | `{ "observations": [{ folder, rel_path, subject_index, sci_name, zh_name, observed_at, lat, lng, location_name, notes }] }` | Recognized-bird observations from the current folder's folder database. Requires `photo.read`. |
| `host.library.metadata` | `{ "rel_path": string }` | Full photo metadata JSON (EXIF summary, GPS, rating/flag/color_label, keywords, subjects, active auto tags, adjustments, crop, xmp, quality metrics, province, is_bird). | Photo metadata lookup backed by the current folder snapshot. Rejects absolute/`..` `rel_path`. Requires `photo.read`. |
| `host.library.global_stats` | `{ "source_filter"?: "all" \| "photos" \| "imported" }` | `{ total_photos, total_imported, folder_count, points[], species[], lifer[], provinces[] }` | Global photo/imported sighting statistics from `global.db` for map/atlas plugins. Requires `photo.read`. |
| `host.records.import` | `{ records: [{sci_name, zh_name, count, observed_at, lat?, lng?, location_name, province?, notes?, source, dedup_key, submission_id?}], deduplicate_against_photos, dry_run }` | Preview/commit summary with `rows[]`. | Historical checklist import into `global.db`. Requires `photo.read` (or `photo.write_metadata`) when `dry_run: true`, and **`photo.write_metadata`** when `dry_run: false`. |
| `host.library.list` | `{}` | `{ "folder": string \| null, "photos": [{ "rel_path", "base_name", "is_image", "date_taken", "file_size", "rating" (0-5), "flag" ("pick" \| "reject" \| null), "taxon_name", "subjects": [{ "display_name", "latin_name" }], "quality_score", "subject_sharpness", "head_sharpness", "aesthetic_score", "taxon_bbox" ([x1,y1,x2,y2] \| null), "is_bird": bool }] }` | Current folder photo list with metadata from the host library snapshot. Requires `photo.read`. |
| `host.asset.thumbnail` | `{ "rel_path": string, "max_side"?: N }` | `{ "image_png_b64": string, "width": N, "height": N }` | Decoded PNG thumbnail for a photo in the current folder. Rejects absolute/`..` `rel_path`. Requires `photo.read`. |
| `host.asset.render` | `{ "rel_path": string, "max_side"?: N }` | `{ "image_png_b64": string, "width": N, "height": N, "max_side": N }` | High-resolution rendered PNG (applying non-destructive adjustments/crop) for export/studio plugins; `max_side` is clamped up to `7680` px. Rejects absolute/`..` `rel_path`. Requires `photo.read`. |
| `host.ingest.open` | `{ "source"?: string }` | `{ "opened": bool }` | Requests the host to open its native card/folder ingest dialog (optionally targeting `source`). Requires `photo.read`. |
| `host.asset.list`, `host.asset.get` | Reserved | Reserved | Not wired yet; calls currently return a JSON-RPC error (`宿主 asset 服务尚未接入`). |

`host.inference.plugin.release`, `host.inference.plugin.evict`, `host.inference.cache.clear`, and `host.inference.task.cancel` are host-internal and reject plugin calls with a JSON-RPC error. `host.inference.task.progress` is a broker → host notification (below), not a plugin-callable host service; plugins report their own progress through `host.task.progress`. Any other `host.*` method, or a call with missing required params, returns a JSON-RPC error response; the plugin sees the error in the response to its request.

#### Independent inference service (`photo-inference-broker`)

- The host no longer links ONNX Runtime for plugin inference. An independent executable `photo-inference-broker` (`.exe` on Windows) owns the single ONNX Runtime environment and the session cache; it is shared by all plugins and by all host services that run inference.
- `host.inference.*` and `host.asset.*` require the manifest `permissions` to include `"photo.read"`; calls from a plugin without that permission are rejected by the host service layer.
- The host launches the broker lazily on the first `host.inference.*` call, passes `--socket <endpoint>` (Unix socket path or `tcp://ip:port`), and connects to the same length-prefixed JSON-RPC 2.0 framing described above. The broker holds one ORT environment. Physical sessions are cached by canonical model path (max 8, idle entries evicted LRU); each plugin gets its own opaque `handle_id`, and `host.inference.plugin.release` is sent when the plugin connection closes.
- On Unix the broker listens on a Unix Domain Socket inside a `0o700` temporary directory; on Windows it binds `127.0.0.1:0` itself, prints the actual endpoint on stdout as `PITTA_BROKER_ENDPOINT tcp://127.0.0.1:<port>` (avoiding a bind-then-drop port race), and both sides use the one-time token passed via the `PITTA_BROKER_TOKEN` environment variable for the same first-frame `pitta.handshake` authentication as plugin connections.
- **Cache eviction and lifecycle**: when a plugin process stops or its connection closes, the host calls `host.inference.plugin.release` with `{ "plugin_id", "plugin_dir" }`; the broker drops all that plugin's handles, evicts its vision/detector caches and idle sessions under `plugin_dir`, and cancels its running tasks. The host-internal `host.inference.plugin.evict` performs the same targeted eviction on demand, and `host.inference.cache.clear` clears the vision/detector caches and idle ORT sessions (active handles keep their sessions). Plugins cannot call these methods.
- **Tiled progress and cancellation**: `host.inference.vision.denoise` and `host.inference.vision.upscale` accept an optional `task_id` (host-generated format `<plugin_id>|<pid>-<seq>`; the host rejects a `task_id` that does not belong to the calling plugin). While tiled inference runs, the broker sends JSON-RPC notifications `host.inference.task.progress` with `{ "task_id", "current", "total" }` back to the host over the broker connection. The host-internal `host.inference.task.cancel` with `{ "task_id" }` asks the broker to cancel that task before the next tile.
- Broker binary lookup order: `PITTA_INFERENCE_BROKER` (explicit path override) → `photo-inference-broker` (or `.exe`) next to the running Pitta executable. Release packages copy the broker next to `pitta` / `pitta.exe`; a missing broker makes `host.inference.*` calls fail with an error that names the expected binary.
- `host.inference.vision.*` are high-level helpers on the broker: they use the broker's ORT/session layer and a plugin's bundled model assets to detect, classify, embed, denoise, or upscale without the plugin touching ORT directly. `photo-plugin-vision` is a thin client of these services: it handles `[process]` lifecycle and translates plugin-method requests into `host.inference.vision.*` calls.
- The broker's connect timeout is 15s; its inference request timeout is 300s, and `host.inference.vision.denoise` / `upscale` use a longer 900s timeout for tiled work. Host-side plugin request timeouts (`[process].timeout_ms`) still apply to the overall `ProcessClient` call, so keep the manifest timeout above the expected inference time.

### Plugin methods (host → plugin)

Method names are defined as constants in `photo_plugin::process`, except `METHOD_SCORE_QUALITY` (`"score_quality"`), which lives in `photo_recognize::quality_scorer`. Host wiring status below reflects the current migration state.

The `ctx.activePhoto` (`PhotoContextSummary`) summary also carries `takenAt`, `fileSize`, `mediaKind` (`image`/`video`/`audio`), and `mediaInfo` (`durationMs`, `width`, `height`, `sampleRate`, `channels`, `bitDepth`, `codec`, `bitrateKbps`).


| Method | Request params | Result | Host wiring status |
|---|---|---|---|
| `initialize` | `{ "protocolVersion": 2, "pluginId": "...", "pluginDir": "..." }` | `{ "protocolVersion": 2, "name": "...", "methods": [...] }` (other fields optional; `protocolVersion` is checked when present) | Wired: host sends it automatically after the Socket connects; failures stop the process and abort the request |
| `ui.render` | `{ "slotId": "...", "ctx": UiContextSnapshot, "event": null }` | `UiResponse`: `{ "tree": UiNode, "effects": [HostEffect, ...] }` | Wired: `ProcessExecutor::render_slot` |
| `ui.event` | `{ "slotId": "...", "ctx": UiContextSnapshot, "event": UiEvent }` | `UiResponse`: `{ "tree": UiNode, "effects": [HostEffect, ...] }` | Wired: `ProcessExecutor::render_slot` |
| `detect` | `{ "input": "letterbox", "input_size", "data_b64": "...", "score_floor", "pad_x", "pad_y", "scaled_w", "scaled_h" }` (`data_b64` is base64 little-endian f32 NCHW) | `{ "candidates": [{ "bbox": [x1,y1,x2,y2], "score": 0.9, "class": "bird" }] }` (letterbox pixel coordinates) | Wired: `ProcessDetector` (`recognize.detector`); `photo-plugin-vision --mode detect` forwards it to `host.inference.vision.detect` |
| `classify` | `{ "image_png_b64": "...", "bbox": [x1,y1,x2,y2], "width", "height", "region"? }` (`image_png_b64` is base64 PNG; bbox normalized) | `{ "taxon": TaxonMatch, "classIndex": 7, "confidence": 88.5, "candidates": [TaxonCandidate], "failure": "none" }` (`class_index` also accepted) | Wired: `ProcessClassifier` (`recognize.taxon_index`, `recognize.specialist`) |
| `embed` | `{ "image_png_b64": "...", "bbox": [x1,y1,x2,y2], "width", "height", "region"? }` | `{ "vector": [f32, ...] }` (or `null`) | Wired: `ProcessClassifier::embed_region` |
| `embed_image` | `{ "image_png_b64": "...", "width", "height", "bbox": [x1,y1,x2,y2] }` (`image_png_b64` is base64 PNG) | `{ "vector": [f32, ...] }` (L2 归一化后返回) | Wired: `BioClipVisualEncoder` process backend (`recognize.visual_embedder`) |
| `embed_text` | `{ "text": "..." }` | `{ "vector": [f32, ...] }` | Wired: `BioClipTextEncoder` process backend (`recognize.text_semantic`) |
| `score_quality` | `{ "image_png_b64": "...", "subject_bbox": [x1,y1,x2,y2] \| null, "is_bird": bool, "bif_embedding_margin": number \| null }` | `{ "subject_sharpness", "head_sharpness", "aesthetic_score", "quality_score", "is_in_flight" }` | Wired: `QualityScorerEngine` (`cull.quality_scorer`) in the recognition pipeline |
| `tag` | `{ "image_png_b64": "...", "width", "height", "subject_bbox", "is_bird", "detected_domains", "embedding", "embed_space", "bif_margin" }` (`image_png_b64` is base64 PNG) | `{ "tags": [{ "tag_key", "label", "namespace", "confidence", "status", "show_badge" }] }` (bare array also accepted) | Wired: process image-tagger adapter (`recognize.image_tagger`) |
| `denoise` | `{ "image_png_b64": "...", "width", "height", "strength", "task_id"? }` | `{ "image_png_b64": "..." }` | Wired: process denoiser adapter (`enhance.denoiser`) |
| `upscale` | `{ "image_png_b64": "...", "width", "height", "strength", "task_id"? }` | `{ "image_png_b64": "...", "width", "height" }` | Wired: process upscaler adapter (`enhance.upscaler`) |
| `audio.classify` | `{ "path", "samples_b64": "...", "sample_rate", "latitude", "longitude", "week_of_year", "min_confidence", "top_k" }` (`samples_b64` is base64 little-endian f32 PCM) | `{ "predictions": [{ "label", "confidence", "start", "end" }] }` (optional `latin_name`, `common_name`, `species_cn`; `start`/`end` in seconds or `start_ms`/`end_ms`; nested `segment` also accepted) | Wired: process audio adapter (`recognize.audio_classifier`) |
| `export` | Reserved | Reserved | Planned; not wired. Export currently uses declarative exporters and `HostEffect::WriteExportFiles` |

`ProcessExecutor::run_background` also sends the runtime-internal method `background.run` with `{ "jobId", "ctx" }` and expects `[HostEffect]`; this is outside the `process.rs` method constants and the current host wiring list above.

Field details:

- `classify`: `taxon` may be `null`; `candidates` entries use camelCase (`classIndex`, `confidence`, `taxon`); `failure` is `none`, `classification`, or `mapping` (any other value maps to `classification`). `class_index` is snake_case. All binary payloads use base64: `image_png_b64` (base64 PNG), `data_b64` (base64 little-endian f32), and `samples_b64` (base64 little-endian f32 PCM). Older numeric-array inputs (`image_png`, `data`, `samples`) may still be accepted as compatibility aliases; new plugins must send the base64 fields.
- `host.inference.vision.classify`: `failure` is one of `none`, `detection`, `classification`, `mapping`, or `assets`; `classIndex` is camelCase. The remaining result fields follow the `TaxonMatch` / `TaxonCandidate` shapes used by the plugin `classify` method.
- `host.inference.session.*`: `data_b64` is standard base64 of raw little-endian bytes; `shape` is the tensor shape in row-major order; `dtype` supports `"f32"`, `"i64"`, and `"u8"`.
- `tag`: `tag_key` is required; `label`, `namespace`, `confidence` (clamped `0..1`), `status` (`auto` / `confirmed` / `rejected`), and `show_badge` are optional. The result may be `{ "tags": [...] }` or a bare array.
- `denoise`: the returned PNG must decode to the same `width` and `height` as the input; otherwise the adapter returns an inference error.
- `upscale`: `width` and `height` must be integer scale multiples of the input (scale from the manifest `scale` field or inferred); the returned PNG must decode to those dimensions.
- `audio.classify`: `confidence` is clamped to `0..1`; `path` is sent even when `samples_b64` is present. `samples_b64` encodes little-endian `f32` PCM samples.

#### Request and response examples

Loopback TCP handshake (plugin → host, first frame; skipped on Unix Domain Sockets):

```json
{"jsonrpc":"2.0","id":0,"method":"pitta.handshake","params":{"token":"<PITTA_TOKEN>"}}
{"jsonrpc":"2.0","id":0,"result":{"ok":true}}
```

`initialize` exchange (host → plugin, then plugin → host):

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":2,"pluginId":"org.pitta.process-vision","pluginDir":"/home/user/.local/share/pitta/plugins/org.pitta.process-vision"}}
{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":2,"name":"org.pitta.process-vision","methods":["initialize","classify","embed"]}}
```

`classify` request and response (`image_png_b64` is base64 PNG bytes; `bbox` is normalized; `class_index` is snake_case while `taxon` and candidate objects are camelCase):

```json
{"jsonrpc":"2.0","id":2,"method":"classify","params":{"image_png_b64":"iVBORw0KGgo=","bbox":[0.1,0.2,0.8,0.9],"width":1600,"height":1200}}
```

```json
{"jsonrpc":"2.0","id":2,"result":{"taxon":{"taxonId":null,"cnName":"麻雀","latinName":"Passer montanus","cnLevel":"species","ranks":["动物界","脊索动物门","鸟纲","雀形目","雀科","麻雀属","麻雀"]},"class_index":7,"confidence":88.5,"candidates":[{"classIndex":8,"confidence":61.2,"taxon":{"taxonId":null,"cnName":"白头鹎","latinName":"Pycnonotus sinensis","cnLevel":"species","ranks":[]}}],"failure":"none"}}
```

`embed` request and response:

```json
{"jsonrpc":"2.0","id":3,"method":"embed","params":{"image_png_b64":"iVBORw0KGgo=","bbox":[0.1,0.2,0.8,0.9],"width":1600,"height":1200}}
{"jsonrpc":"2.0","id":3,"result":{"vector":[0.1,0.2,0.3,0.4]}}
```

A plugin calling a host service over the same Socket (plugin → host request, then host → plugin response):

```json
{"jsonrpc":"2.0","id":1,"method":"host.inference.vision.classify","params":{"mode":"bioclip","image_png_b64":"iVBORw0KGgo=","bbox":[0.1,0.2,0.8,0.9],"width":1600,"height":1200}}
{"jsonrpc":"2.0","id":1,"result":{"taxon":{"taxonId":null,"cnName":"麻雀","latinName":"Passer montanus","cnLevel":"species","ranks":[]},"classIndex":7,"confidence":88.5,"candidates":[],"failure":"none"}}
```

Tiled denoise/upscale request with progress and cancellation (plugin → host request, broker → host notifications, host → broker cancel):

```json
{"jsonrpc":"2.0","id":2,"method":"host.inference.vision.denoise","params":{"mode":"denoise","image_png_b64":"iVBORw0KGgo=","width":1600,"height":1200,"task_id":"pitta.enhance.scunet-psnr|1234-1"}}
{"jsonrpc":"2.0","method":"host.inference.task.progress","params":{"task_id":"pitta.enhance.scunet-psnr|1234-1","current":3,"total":12}}
{"jsonrpc":"2.0","id":7,"method":"host.inference.task.cancel","params":{"task_id":"pitta.enhance.scunet-psnr|1234-1"}}
```

`ui.render` request (`UiContextSnapshot` fields are camelCase) and response (`UiNode` and `HostEffect` use a snake_case `type` tag; see §3 and §4):

```json
{"jsonrpc":"2.0","id":4,"method":"ui.render","params":{"slotId":"process-vision.panel","ctx":{"slotId":"process-vision.panel","activeFolder":"/photos","selectedPaths":["a.jpg"],"writableDir":true,"activePhoto":{"relPath":"a.jpg","displayName":"a.jpg","speciesCn":"麻雀","speciesLatin":"Passer montanus","humanVerified":false,"rating":4,"gps":[32.0,118.7]},"settings":{}},"event":null}}
```

```json
{"jsonrpc":"2.0","id":4,"result":{"tree":{"type":"v_stack","gap":"sm","children":[{"type":"text","value":"Process Vision","style":"title","tone":"primary"},{"type":"button","id":"classify","label":"Classify","variant":"secondary"}]},"effects":[{"type":"notify","message":"Classified","is_error":false}]}}
```

`ui.event` uses the same shape with `event` set, for example `{"type":"click","id":"classify"}` or `{"type":"mount"}`. Event variants are `mount`, `context_changed`, `click`, `toggle_changed`, `select_changed`, `slider_changed`, `text_changed`, and `text_submitted`.

Additional Phase 3 host services & UI methods (see `photo-plugin::host_services`, `photo-plugin::ui_ir`, and reference workbench `external-plugins/pitta.recognition.workbench`):
- `ui.action_presentations`: batch dynamic `ActionPresentation` lookup (`visible`, `enabled`, `disabledReason`, `label`, `tooltip`, `badgeText`, `badgeTone`, `checked`, `busy`).
- `host.recognition.state` / `host.recognition.set_config` / `host.recognition.subject_crop` / `host.recognition.mutate_subject` / `host.recognition.quick_identify`: inspect active photo/recognition config/review queue, fetch subject crops, confirm/pick/manual-correct/delete subjects (with `photo.write_metadata`), and run transient in-memory Quick Identify without writing to `folder_db` or `global.db`.
- `host.catalog.search`: query the offline species catalog (`bird_catalog.db`) by Chinese name, Latin name, or pinyin initials.

JSON-RPC error response:

```json
{"jsonrpc":"2.0","id":5,"error":{"code":-32601,"message":"method not found: export"}}
```
