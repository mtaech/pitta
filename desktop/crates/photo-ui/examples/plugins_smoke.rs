//! 无头冒烟：ADR 0012 插件化能力包、IDEA 式插件管理页、Dynamic Plugins 热启停、
//! `.pp` 原子安装/SHA-256 校验/回滚/卸载、声明式 `UiNode` Slot 渲染、
//! 越界版本隔离与多版本 `file://` `registry.json` 解析验收。
//!
//! 跑法（无头，隔离配置与插件目录，零 AI 模型）：
//!   XDG_CONFIG_HOME=/tmp/pitta-smoke-plugins_smoke xvfb-run -a \
//!     cargo run -p photo-ui --example plugins_smoke
//! 全部通过退出码 0；任何一项失败退出码 1。

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Bounds, WindowBounds, WindowOptions, point, px, size};
use photo_config::BirdingWorkflowMode;
use photo_domain::{Capture, ImageFormat, RecognitionStatus, SourceFile};
use photo_plugin::{
    ExtensionPointId, PluginRegistry, PluginState, UiContextSnapshot, UiEvent, UiRenderOutcome,
    fetch_registry, installer::create_plugin_archive, load_map_layer_geojson, load_record_exporter,
    load_studio_template,
};
use photo_recognize::{RecognizeInput, RecognizeMode, Recognizer};
use photo_ui::actions::{Escape, OpenPlugins};
use photo_ui::state::engine_ops::plugins::{
    PluginDetailTab, PluginsDialogTab, install_plugin_from_path, rollback_plugin,
    set_birding_workflow_mode, toggle_plugin_enabled, uninstall_plugin, verify_plugin,
};
use photo_ui::state::{ActiveDialog, AppState};

const WIN_W: f32 = 1366.0;
const WIN_H: f32 = 768.0;

async fn pump(cx: &mut gpui_kit::AsyncApp, ms: u64) {
    cx.background_executor()
        .timer(Duration::from_millis(ms))
        .await;
}

fn render_frame(cx: &mut gpui_kit::AsyncApp, handle: gpui_kit::AnyWindowHandle) {
    let _ = cx.update(|cx| {
        let _ = handle.update(cx, |_view, window, cx| {
            window.render_frame(cx);
        });
    });
}

fn fire(
    cx: &mut gpui_kit::AsyncApp,
    handle: gpui_kit::AnyWindowHandle,
    action: Box<dyn gpui_kit::Action>,
) {
    let _ = cx.update(|cx| {
        let _ = handle.update(cx, |_view, window, cx| {
            window.dispatch_action(action, cx);
        });
    });
}

fn click(cx: &mut gpui_kit::AsyncApp, handle: gpui_kit::AnyWindowHandle, id: &str) -> bool {
    let id = id.to_string();
    cx.update(|cx| {
        handle
            .update(cx, |_view, window, cx| {
                window.render_frame(cx);
                let found = window
                    .try_find(id.clone())
                    .is_some_and(|snap| snap.visible());
                if found {
                    window.click(id, cx);
                    window.render_frame(cx);
                }
                found
            })
            .unwrap_or(false)
    })
}

fn bounds_of(
    cx: &mut gpui_kit::AsyncApp,
    handle: gpui_kit::AnyWindowHandle,
    id: &str,
) -> Option<Bounds<gpui_kit::Pixels>> {
    let id = id.to_string();
    cx.update(|cx| {
        handle
            .update(cx, |_view, window, cx| {
                window.render_frame(cx);
                let snap = window.try_find(id)?;
                if snap.visible() {
                    Some(snap.bounds())
                } else {
                    None
                }
            })
            .ok()
            .flatten()
    })
}

fn has_element(cx: &mut gpui_kit::AsyncApp, handle: gpui_kit::AnyWindowHandle, id: &str) -> bool {
    bounds_of(cx, handle, id).is_some()
}

/// 纯 Rust FIPS 180-4 SHA-256（避免 example 额外引入外部 crate）。
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        out.push_str(&format!("{word:08x}"));
    }
    out
}

fn write_test_plugin_package(
    dir: &Path,
    archive_path: &Path,
    id: &str,
    version: &str,
    pitta_version: &str,
    label_text: &str,
) {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).expect("创建测试插件目录失败");

    let ui_json = serde_json::json!({
        "type": "v_stack",
        "gap": "sm",
        "children": [
            {
                "type": "h_stack",
                "gap": "xs",
                "align": "center",
                "children": [
                    { "type": "badge", "label": format!("v{version}"), "tone": "info" },
                    { "type": "text", "value": label_text, "style": "title", "tone": "primary" }
                ]
            },
            {
                "type": "key_value",
                "label": "槽位状态",
                "value": "声明式节点正常",
                "mono": false
            }
        ]
    });
    let ui_bytes = serde_json::to_vec_pretty(&ui_json).unwrap();
    std::fs::write(dir.join("ui_tree.json"), &ui_bytes).unwrap();

    let studio_json = serde_json::json!({
        "id": "smoke-card",
        "name": format!("冒烟卡片 v{version}"),
        "description": "测试出图工坊模板",
        "borderPx": 16,
        "showExif": true,
        "showSpecies": true
    });
    let studio_bytes = serde_json::to_vec_pretty(&studio_json).unwrap();
    std::fs::write(dir.join("studio_template.json"), &studio_bytes).unwrap();

    let exporter_json = serde_json::json!({
        "id": "smoke-csv",
        "name": format!("冒烟记录导出 v{version}"),
        "fileExtension": "csv",
        "delimiter": ",",
        "columns": ["species", "latin", "date"]
    });
    let exporter_bytes = serde_json::to_vec_pretty(&exporter_json).unwrap();
    std::fs::write(dir.join("exporter_template.json"), &exporter_bytes).unwrap();

    let toml_text = format!(
        r#"schema = 1
id = "{id}"
name = "冒烟扩展插件 {version}"
version = "{version}"
category = "view"
vendor = "Pitta Smoke"
summary = "用于验证扩展点、UiNode 渲染、SHA-256 与回滚"
pitta_version = "{pitta_version}"
license = "MIT"
commercial_ok = true
estimated_ram_mb = 4
targets = ["desktop"]
permissions = ["ui.panel", "photo.read"]

[[extensions]]
point = "ui.tool_window"
driver = "declarative_ui"
slot_id = "smoke.panel"
title = "冒烟面板"
placement = "right"
ui_file = "ui_tree.json"

[[extensions]]
point = "ui.inspector_section"
driver = "declarative_ui"
slot_id = "smoke.inspector"
title = "冒烟信息段"
ui_file = "ui_tree.json"

[[extensions]]
point = "studio.template"
driver = "declarative_json"
template_id = "smoke-card"
title = "冒烟卡片"
template_file = "studio_template.json"

[[extensions]]
point = "record.exporter"
driver = "declarative_template"
exporter_id = "smoke-csv"
title = "冒烟记录导出"
extension = "csv"
template_file = "exporter_template.json"

[[settings_schema]]
key = "enable_badge"
label = "显示扩展徽标"
kind = "toggle"
default_value = true

[[files]]
path = "ui_tree.json"
size_bytes = {}
sha256 = "{}"

[[files]]
path = "studio_template.json"
size_bytes = {}
sha256 = "{}"

[[files]]
path = "exporter_template.json"
size_bytes = {}
sha256 = "{}"
"#,
        ui_bytes.len(),
        sha256_hex(&ui_bytes),
        studio_bytes.len(),
        sha256_hex(&studio_bytes),
        exporter_bytes.len(),
        sha256_hex(&exporter_bytes),
    );
    std::fs::write(dir.join("plugin.toml"), toml_text).unwrap();

    create_plugin_archive(dir, archive_path).expect("打包测试 .pp 失败");
}

fn write_quarantine_plugin(plugins_dir: &Path, id: &str) {
    let dir = plugins_dir.join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let payload = b"future-plugin-data";
    let sha = sha256_hex(payload);
    std::fs::write(dir.join("data.bin"), payload).unwrap();
    let toml_text = format!(
        r#"schema = 1
id = "{id}"
name = "未来宿主插件"
version = "9.0.0"
category = "view"
pitta_version = ">=99.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "ui.inspector_section"
driver = "declarative_ui"

[[files]]
path = "data.bin"
size_bytes = {}
sha256 = "{sha}"
"#,
        payload.len()
    );
    std::fs::write(dir.join("plugin.toml"), toml_text).unwrap();
}

/// 把仓库根 external-plugins 中的 13 个官方业务插件复制到预装插件目录。
fn stage_official_business_plugins(plugins_dir: &Path) {
    let tpl_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../external-plugins");
    let mut staged = 0usize;
    for entry in std::fs::read_dir(&tpl_dir).unwrap() {
        let dir = entry.unwrap().path();
        let toml = dir.join("plugin.toml");
        if !toml.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&toml).unwrap();
        let Some(id) = text
            .lines()
            .find_map(|l| l.strip_prefix("id = \"").and_then(|r| r.strip_suffix('"')))
        else {
            continue;
        };
        if !id.starts_with("pitta.bundled.") {
            continue;
        }
        let dst = plugins_dir.join(id);
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::copy(&toml, dst.join("plugin.toml")).unwrap();
        staged += 1;
    }
    assert_eq!(staged, 13, "应预装 13 个官方业务插件");
}

fn main() {
    photo_ui::app::prepare_headless_smoke();

    let root = std::env::temp_dir().join(format!("pt_plugins_smoke_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let cfg_dir = root.join("cfg");
    let data_dir = root.join("data_isolated");
    let plugins_dir = root.join("plugins_isolated");
    let build_dir = root.join("build");
    for d in [&cfg_dir, &data_dir, &plugins_dir, &build_dir] {
        std::fs::create_dir_all(d).expect("创建插件冒烟隔离目录失败");
    }
    stage_official_business_plugins(&data_dir.join("plugins"));

    // SAFETY: GPUI 启动前单线程设置隔离目录（无 models/ 目录，确保零 AI 启动）
    unsafe {
        std::env::set_var("PHOTO_CONFIG_DIR", &cfg_dir);
        std::env::set_var("PHOTO_DATA_DIR", &data_dir);
        std::env::set_var("PITTA_PLUGINS_DIR", &plugins_dir);
    }

    let plugins_dir_run = plugins_dir.clone();
    let build_dir_run = build_dir.clone();
    let root_for_clean = root.clone();

    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    app.run(move |cx| {
        gpui_kit::component::init(cx);
        photo_ui::theme::apply(None, false, None, None, cx);
        AppState::register_keybindings(cx);

        let window_options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(WIN_W), px(WIN_H)),
            })),
            titlebar: None,
            ..Default::default()
        };

        let open_task = cx.open_window(window_options, move |window, cx| {
            let state = cx.new(|cx| AppState::build(window, cx));
            let handle = window.window_handle();
            photo_ui::app::focus_root(&state, window, cx);

            let task_state = state.clone();
            cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
                let mut failures = 0usize;
                macro_rules! check {
                    ($name:expr, $cond:expr) => {
                        if $cond {
                            println!("OK: {}", $name);
                        } else {
                            eprintln!("FAIL: {}", $name);
                            failures += 1;
                        }
                    };
                }
                macro_rules! read_state {
                    ($f:expr) => {
                        async_cx.update(|cx| $f(task_state.read(cx)))
                    };
                }

                pump(async_cx, 300).await;
                render_frame(async_cx, handle);

                // ── 1) 零 AI 启动：无 models/、零识别扩展正常启动 ──
                let (has_ai, business_count) = read_state!(|s: &AppState| {
                    (
                        s.plugin_manager.capabilities().has_any_recognition,
                        s.plugin_manager
                            .registry
                            .plugins
                            .keys()
                            .filter(|id| id.starts_with("pitta.bundled."))
                            .count(),
                    )
                });
                check!(
                    format!("零 AI 启动干净（has_any_recognition={has_ai}, business={business_count}）"),
                    !has_ai && business_count == 13
                );

                // ── 2) IDEA 式 plugins-dialog 几何尺寸、零裁剪与页签切换 ──
                fire(async_cx, handle, Box::new(OpenPlugins));
                pump(async_cx, 200).await;
                render_frame(async_cx, handle);

                let dlg_bounds = bounds_of(async_cx, handle, "plugins-dialog");
                let dlg_fits = dlg_bounds.is_some_and(|b| {
                    let x = f32::from(b.origin.x);
                    let y = f32::from(b.origin.y);
                    let w = f32::from(b.size.width);
                    let h = f32::from(b.size.height);
                    x >= -0.5
                        && y >= -0.5
                        && w > 400.0
                        && h > 300.0
                        && w <= 1040.5
                        && h <= 640.5
                        && x + w <= WIN_W + 0.5
                        && y + h <= WIN_H + 0.5
                });
                check!(
                    format!("plugins-dialog 渲染且适配 1366×768（w<=1040, h<=640）: {dlg_bounds:?}"),
                    read_state!(|s: &AppState| s.active_dialog == Some(ActiveDialog::Plugins))
                        && dlg_fits
                );

                let c_inst = click(async_cx, handle, "plugins-tab-installed");
                pump(async_cx, 120).await;
                check!(
                    "切换到已安装页签 plugins-tab-installed",
                    c_inst
                        && read_state!(|s: &AppState| s.plugins_ui.tab
                            == PluginsDialogTab::Installed)
                );

                let c_mkt = click(async_cx, handle, "plugins-tab-marketplace");
                pump(async_cx, 120).await;
                check!(
                    "切回市场页签 plugins-tab-marketplace",
                    c_mkt
                        && read_state!(|s: &AppState| s.plugins_ui.tab
                            == PluginsDialogTab::Marketplace)
                );

                // 切回已安装并遍历右栏 4 个详情子页签（概览 / 扩展点与权限 / 插件配置 / 文件与校验）
                let _ = click(async_cx, handle, "plugins-tab-installed");
                async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| {
                        s.plugins_ui.selected_id = Some("pitta.bundled.birding-atlas".into());
                        cx.notify();
                    });
                });
                pump(async_cx, 120).await;
                render_frame(async_cx, handle);

                for (tab_id, expected_tab) in [
                    ("plugin-detail-tab-overview", PluginDetailTab::Overview),
                    ("plugin-detail-tab-extensions", PluginDetailTab::Extensions),
                    ("plugin-detail-tab-settings", PluginDetailTab::Settings),
                    ("plugin-detail-tab-files", PluginDetailTab::Files),
                ] {
                    let clicked = click(async_cx, handle, tab_id);
                    pump(async_cx, 80).await;
                    render_frame(async_cx, handle);
                    check!(
                        format!("点击详情页签 {tab_id} 切到 {expected_tab:?} 且插件弹窗保持就位"),
                        clicked
                            && read_state!(|s: &AppState| s.plugins_ui.detail_tab == expected_tab)
                            && has_element(async_cx, handle, "plugins-dialog")
                    );
                }

                // 关闭插件弹窗以便检查主工作台活动轨与视图降级
                fire(async_cx, handle, Box::new(Escape));
                pump(async_cx, 150).await;
                render_frame(async_cx, handle);

                // ── 3) 内置插件热启停（Dynamic Plugins）：禁用 footprint-map & birding-atlas ──
                // 先切到 Enabled 保证两者初始均启用，以便测 ViewMode::Map 回退与双轨显隐
                async_cx.update(|cx| {
                    set_birding_workflow_mode(task_state.clone(), BirdingWorkflowMode::Enabled, cx);
                });
                pump(async_cx, 150).await;
                render_frame(async_cx, handle);

                let rails_on = has_element(
                    async_cx,
                    handle,
                    "rail-plugin-view-pitta.bundled.footprint-map-map",
                ) && has_element(
                    async_cx,
                    handle,
                    "rail-plugin-view-pitta.bundled.birding-atlas-species_atlas",
                ) && has_element(
                    async_cx,
                    handle,
                    "rail-plugin-view-pitta.bundled.birdreport-sync-birdreport",
                ) && has_element(
                    async_cx,
                    handle,
                    "rail-plugin-view-pitta.bundled.ebird-sync-ebird",
                );
                let has_taggers_on =
                    read_state!(|s: &AppState| s.plugin_manager.capabilities().has_image_taggers);
                let bif_view_id = "left-smart-view-plugin-pitta.bundled.bird-pose-tagger-pose_in_flight";
                let bif_view_on = has_element(async_cx, handle, bif_view_id);
                check!(
                    "启用观鸟工作流后图片标签器与飞版快捷视图就绪",
                    has_taggers_on && bif_view_on
                );

                // 热启停 bird-pose-tagger：验证飞版快捷视图随标签器插件实时显隐
                async_cx.update(|cx| {
                    toggle_plugin_enabled(
                        task_state.clone(),
                        "pitta.bundled.bird-pose-tagger".into(),
                        true,
                        cx,
                    );
                });
                for _ in 0..30 {
                    pump(async_cx, 50).await;
                    render_frame(async_cx, handle);
                    if !has_element(async_cx, handle, bif_view_id) {
                        break;
                    }
                }
                let bif_view_off = !has_element(async_cx, handle, bif_view_id);
                async_cx.update(|cx| {
                    toggle_plugin_enabled(
                        task_state.clone(),
                        "pitta.bundled.bird-pose-tagger".into(),
                        true,
                        cx,
                    );
                });
                pump(async_cx, 150).await;
                render_frame(async_cx, handle);
                let bif_view_restored = has_element(async_cx, handle, bif_view_id);
                check!(
                    "热启停 bird-pose-tagger 后飞版快捷视图实时显隐",
                    bif_view_off && bif_view_restored
                );

                let c_br = click(
                    async_cx,
                    handle,
                    "rail-plugin-view-pitta.bundled.birdreport-sync-birdreport",
                );
                pump(async_cx, 150).await;
                render_frame(async_cx, handle);
                let in_br = read_state!(|s: &AppState| {
                    s.active_plugin_center_view
                        .as_deref()
                        .is_some_and(|v| v.ends_with("::birdreport"))
                });
                check!(
                    "点击 rail-plugin-view-pitta.bundled.birdreport-sync-birdreport 可切入观鸟记录中心中心视图",
                    c_br && in_br
                );

                // 热启停 birdreport-sync：禁用后隐藏侧边栏图标并清除活动中心视图
                async_cx.update(|cx| {
                    toggle_plugin_enabled(
                        task_state.clone(),
                        photo_plugin::BUNDLED_BIRDREPORT_SYNC_ID.into(),
                        true,
                        cx,
                    );
                });
                for _ in 0..30 {
                    pump(async_cx, 50).await;
                    render_frame(async_cx, handle);
                    if !has_element(
                        async_cx,
                        handle,
                        "rail-plugin-view-pitta.bundled.birdreport-sync-birdreport",
                    ) {
                        break;
                    }
                }
                let br_off = !has_element(
                    async_cx,
                    handle,
                    "rail-plugin-view-pitta.bundled.birdreport-sync-birdreport",
                ) && read_state!(|s: &AppState| s.active_plugin_center_view.is_none());
                async_cx.update(|cx| {
                    toggle_plugin_enabled(
                        task_state.clone(),
                        photo_plugin::BUNDLED_BIRDREPORT_SYNC_ID.into(),
                        true,
                        cx,
                    );
                });
                pump(async_cx, 150).await;
                render_frame(async_cx, handle);
                let br_restored = has_element(
                    async_cx,
                    handle,
                    "rail-plugin-view-pitta.bundled.birdreport-sync-birdreport",
                );
                check!(
                    "热启停 birdreport-sync 后侧边栏图标实时隐显并清除活动中心视图",
                    br_off && br_restored
                );

                let c_eb = click(
                    async_cx,
                    handle,
                    "rail-plugin-view-pitta.bundled.ebird-sync-ebird",
                );
                pump(async_cx, 150).await;
                render_frame(async_cx, handle);
                let in_eb = read_state!(|s: &AppState| {
                    s.active_plugin_center_view
                        .as_deref()
                        .is_some_and(|v| v.ends_with("::ebird"))
                });
                check!(
                    "点击 rail-plugin-view-pitta.bundled.ebird-sync-ebird 可切入 eBird 中心视图",
                    c_eb && in_eb
                );

                // 热启停 ebird-sync：禁用后隐藏侧边栏图标并清除活动中心视图
                async_cx.update(|cx| {
                    toggle_plugin_enabled(
                        task_state.clone(),
                        photo_plugin::BUNDLED_EBIRD_SYNC_ID.into(),
                        true,
                        cx,
                    );
                });
                for _ in 0..30 {
                    pump(async_cx, 50).await;
                    render_frame(async_cx, handle);
                    if !has_element(
                        async_cx,
                        handle,
                        "rail-plugin-view-pitta.bundled.ebird-sync-ebird",
                    ) {
                        break;
                    }
                }
                let eb_off = !has_element(
                    async_cx,
                    handle,
                    "rail-plugin-view-pitta.bundled.ebird-sync-ebird",
                ) && read_state!(|s: &AppState| s.active_plugin_center_view.is_none());
                async_cx.update(|cx| {
                    toggle_plugin_enabled(
                        task_state.clone(),
                        photo_plugin::BUNDLED_EBIRD_SYNC_ID.into(),
                        true,
                        cx,
                    );
                });
                pump(async_cx, 150).await;
                render_frame(async_cx, handle);
                let eb_restored = has_element(
                    async_cx,
                    handle,
                    "rail-plugin-view-pitta.bundled.ebird-sync-ebird",
                );
                check!(
                    "热启停 ebird-sync 后侧边栏图标实时隐显并清除活动中心视图",
                    eb_off && eb_restored
                );

                let c_map = click(
                    async_cx,
                    handle,
                    "rail-plugin-view-pitta.bundled.footprint-map-map",
                );
                pump(async_cx, 150).await;
                render_frame(async_cx, handle);
                let in_map = read_state!(|s: &AppState| {
                    s.active_plugin_center_view
                        .as_deref()
                        .is_some_and(|v| v.ends_with("::map"))
                });
                check!(
                    "启用外部业务插件后足迹地图中心视图可从左栏切入",
                    rails_on && c_map && in_map
                );

                // 禁用 footprint-map 与 birding-atlas
                async_cx.update(|cx| {
                    toggle_plugin_enabled(
                        task_state.clone(),
                        "pitta.bundled.footprint-map".into(),
                        true,
                        cx,
                    );
                    toggle_plugin_enabled(
                        task_state.clone(),
                        "pitta.bundled.birding-atlas".into(),
                        true,
                        cx,
                    );
                });
                pump(async_cx, 200).await;
                render_frame(async_cx, handle);

                let rails_off = !has_element(
                    async_cx,
                    handle,
                    "rail-plugin-view-pitta.bundled.footprint-map-map",
                ) && !has_element(
                    async_cx,
                    handle,
                    "rail-plugin-view-pitta.bundled.birding-atlas-species_atlas",
                );
                let fell_back = read_state!(|s: &AppState| s.active_plugin_center_view.is_none());
                check!(
                    "禁用 footprint-map 与 birding-atlas 后两轨即刻消失且活动中心视图清除",
                    rails_off && fell_back
                );

                // 免重启重新启用，验证双轨即刻恢复
                async_cx.update(|cx| {
                    toggle_plugin_enabled(
                        task_state.clone(),
                        "pitta.bundled.footprint-map".into(),
                        true,
                        cx,
                    );
                    toggle_plugin_enabled(
                        task_state.clone(),
                        "pitta.bundled.birding-atlas".into(),
                        true,
                        cx,
                    );
                });
                pump(async_cx, 200).await;
                render_frame(async_cx, handle);
                let rails_restored = has_element(
                    async_cx,
                    handle,
                    "rail-plugin-view-pitta.bundled.footprint-map-map",
                ) && has_element(
                    async_cx,
                    handle,
                    "rail-plugin-view-pitta.bundled.birding-atlas-species_atlas",
                );
                check!("免重启重新启用后两轨即刻恢复", rails_restored);

                // ── 4) 离线 .pp 安装 + SHA-256 校验 + UiNode Slot 渲染 + 升级 + .backup 回滚 + 卸载 ──
                let plugin_id = "org.pitta.smoke-test";
                let pack_v1 = build_dir_run.join("smoke-v1.pp");
                let pack_v2 = build_dir_run.join("smoke-v2.pp");
                write_test_plugin_package(
                    &build_dir_run.join("src_v1"),
                    &pack_v1,
                    plugin_id,
                    "1.0.0",
                    ">=0.2.0, <2.0.0",
                    "冒烟工具面板 v1",
                );
                write_test_plugin_package(
                    &build_dir_run.join("src_v2"),
                    &pack_v2,
                    plugin_id,
                    "2.0.0",
                    ">=0.2.0, <2.0.0",
                    "冒烟工具面板 v2",
                );

                async_cx.update(|cx| {
                    install_plugin_from_path(task_state.clone(), pack_v1.clone(), true, cx);
                });
                for _ in 0..30 {
                    pump(async_cx, 50).await;
                    render_frame(async_cx, handle);
                    if read_state!(|s: &AppState| {
                        s.plugin_manager
                            .registry
                            .get(plugin_id)
                            .is_some_and(|p| p.is_enabled() && p.manifest.version == "1.0.0")
                    }) {
                        break;
                    }
                }

                let (v1_active, has_caps) = read_state!(|s: &AppState| {
                    let ver_ok = s
                        .plugin_manager
                        .registry
                        .get(plugin_id)
                        .is_some_and(|p| p.is_enabled() && p.manifest.version == "1.0.0");
                    let caps = s.plugin_manager.capabilities();
                    let tool_ok = !caps.bindings_for(ExtensionPointId::UiToolWindow).is_empty();
                    let insp_ok = !caps
                        .bindings_for(ExtensionPointId::UiInspectorSection)
                        .is_empty();
                    let studio_ok = !caps.bindings_for(ExtensionPointId::StudioTemplate).is_empty();
                    let exp_ok = !caps.bindings_for(ExtensionPointId::RecordExporter).is_empty();
                    (ver_ok, tool_ok && insp_ok && studio_ok && exp_ok)
                });
                check!(
                    "离线安装 v1.0.0 .pp 成功并挂载 4 类扩展点",
                    v1_active && has_caps
                );

                // 运行声明式 UiNode Slot 渲染，确认无 200ms 超时或降级卡
                let render_ok = async_cx.update(|cx| {
                    task_state.update(cx, |s, _cx| {
                        let outcome = s.plugin_runtime.render_slot(
                            plugin_id,
                            "smoke.panel",
                            UiContextSnapshot::default(),
                            Some(UiEvent::Mount),
                        );
                        matches!(outcome, UiRenderOutcome::Ok { elapsed_ms, .. } if elapsed_ms < 200)
                    })
                });
                let stripe_btn_id = "stripe-plugin-org.pitta.smoke-test-smoke.panel";
                let has_stripe_btn = has_element(async_cx, handle, stripe_btn_id);
                let clicked_stripe = has_stripe_btn && click(async_cx, handle, stripe_btn_id);
                pump(async_cx, 200).await;
                render_frame(async_cx, handle);
                let tool_window_active = read_state!(|s: &AppState| {
                    s.active_plugin_tool_windows.right.as_deref()
                        == Some("org.pitta.smoke-test::smoke.panel")
                });
                let no_fallback_card = !has_element(async_cx, handle, "plugin-slot-fallback");
                check!(
                    format!("声明式 UiNode Slot 在 200ms 内正常渲染且无熔断卡 (stripe={has_stripe_btn}, active={tool_window_active})"),
                    render_ok && clicked_stripe && tool_window_active && no_fallback_card
                );

                // SHA-256 完整性校验
                async_cx.update(|cx| {
                    verify_plugin(task_state.clone(), plugin_id.into(), cx);
                });
                pump(async_cx, 150).await;
                let sha_ok = read_state!(|s: &AppState| {
                    s.plugin_manager
                        .verify_plugin_files(plugin_id)
                        .is_ok_and(|res| res.len() == 3 && res.iter().all(|r| r.ok))
                });
                check!("SHA-256 逐文件完整性校验全数通过", sha_ok);

                // 升级至 v2.0.0 并检查 .backup
                async_cx.update(|cx| {
                    install_plugin_from_path(task_state.clone(), pack_v2.clone(), true, cx);
                });
                pump(async_cx, 250).await;
                render_frame(async_cx, handle);
                let v2_with_backup = read_state!(|s: &AppState| {
                    s.plugin_manager.registry.get(plugin_id).is_some_and(|p| {
                        p.is_enabled() && p.manifest.version == "2.0.0" && p.has_backup
                    })
                });
                check!("升级至 v2.0.0 并自动生成 .backup 回滚快照", v2_with_backup);

                // 通过 .backup 回滚至 v1.0.0
                async_cx.update(|cx| {
                    rollback_plugin(task_state.clone(), plugin_id.into(), cx);
                });
                for _ in 0..30 {
                    pump(async_cx, 50).await;
                    render_frame(async_cx, handle);
                    if read_state!(|s: &AppState| {
                        s.plugin_manager
                            .registry
                            .get(plugin_id)
                            .is_some_and(|p| p.is_enabled() && p.manifest.version == "1.0.0")
                    }) {
                        break;
                    }
                }
                let rolled_back_v1 = read_state!(|s: &AppState| {
                    s.plugin_manager
                        .registry
                        .get(plugin_id)
                        .is_some_and(|p| p.is_enabled() && p.manifest.version == "1.0.0")
                });
                check!("通过 .backup 单步回滚至 v1.0.0 成功", rolled_back_v1);

                // 卸载清理
                async_cx.update(|cx| {
                    uninstall_plugin(task_state.clone(), plugin_id.into(), cx);
                });
                for _ in 0..30 {
                    pump(async_cx, 50).await;
                    render_frame(async_cx, handle);
                    if read_state!(|s: &AppState| {
                        s.plugin_manager.registry.get(plugin_id).is_none()
                            && !plugins_dir_run.join(plugin_id).exists()
                    }) {
                        break;
                    }
                }
                let uninstalled = read_state!(|s: &AppState| {
                    s.plugin_manager.registry.get(plugin_id).is_none()
                        && !plugins_dir_run.join(plugin_id).exists()
                });
                check!("热卸载插件并清理磁盘目录成功", uninstalled);

                // ── 5) 宿主升级越界隔离（Post-Upgrade Quarantine）+ 保留 plugins.settings ──
                let quarantine_id = "pitta.future.quarantine";
                write_quarantine_plugin(&plugins_dir_run, quarantine_id);
                let preset_cfg: photo_config::PluginsConfig = serde_json::from_str(
                    r#"{"settings":{"pitta.future.quarantine":{"preservedKey":"keep-me","threshold":42}}}"#,
                )
                .unwrap();
                async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| {
                        s.app_config.plugins.settings = preset_cfg.settings;
                        s.rescan_plugins(cx);
                    });
                });
                fire(async_cx, handle, Box::new(OpenPlugins));
                pump(async_cx, 200).await;
                render_frame(async_cx, handle);

                let (is_quarantined, settings_kept, banner_shown) = (
                    read_state!(|s: &AppState| {
                        matches!(
                            s.plugin_manager.registry.get(quarantine_id).map(|p| &p.state),
                            Some(PluginState::Incompatible { .. })
                        )
                    }),
                    read_state!(|s: &AppState| {
                        s.app_config
                            .plugins
                            .settings
                            .get(quarantine_id)
                            .and_then(|t| t.get("preservedKey"))
                            .and_then(|v| v.as_str())
                            == Some("keep-me")
                    }),
                    has_element(async_cx, handle, "plugins-quarantine-banner"),
                );
                check!(
                    format!(
                        "越界插件自动进入 Incompatible 隔离态并显示 plugins-quarantine-banner、保留 settings (q={is_quarantined}, keep={settings_kept}, banner={banner_shown})"
                    ),
                    is_quarantined && settings_kept && banner_shown
                );

                // 清理越界插件以便第 6 步验证不误报红点
                let _ = std::fs::remove_dir_all(plugins_dir_run.join(quarantine_id));
                async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| s.rescan_plugins(cx));
                });

                // ── 6) 多版本 file:// registry.json：当前宿主命中 1.0.0 而非更高 pittaVersion 的 1.1.0 ──
                let host_ver = photo_plugin::host_version();
                let next_major = (host_ver.major + 1).max(2);
                let future_pitta_req = format!(
                    ">={}.{}.0, <{next_major}.0.0",
                    host_ver.major,
                    host_ver.minor + 1
                );
                let compat_pitta_req = format!(
                    ">={}.{}.0, <{next_major}.0.0",
                    host_ver.major,
                    host_ver.minor
                );
                let reg_path = build_dir_run.join("registry.json");
                let reg_json = serde_json::json!({
                    "schema": 1,
                    "updatedAt": "2026-12-17",
                    "mirrors": [format!("file://{}/", build_dir_run.display())],
                    "bundles": [],
                    "plugins": [{
                        "id": "pitta.test.multirelease",
                        "name": "Multi Release Test",
                        "category": "recognition",
                        "targets": ["desktop"],
                        "license": "MIT",
                        "commercialOk": true,
                        "releases": [
                            {
                                "version": "1.1.0",
                                "pittaVersion": future_pitta_req,
                                "archive": "v1.1.0.pp",
                                "sizeBytes": 128,
                                "sha256": ""
                            },
                            {
                                "version": "1.0.0",
                                "pittaVersion": compat_pitta_req,
                                "archive": "v1.0.0.pp",
                                "sizeBytes": 128,
                                "sha256": ""
                            }
                        ]
                    }]
                });
                std::fs::write(&reg_path, serde_json::to_string_pretty(&reg_json).unwrap()).unwrap();

                let fetched = fetch_registry(&format!("file://{}", reg_path.display()))
                    .expect("读取 file:// registry.json 失败");

                // 安装 1.0.0 对应的轻量本地插件以验证不误报 1.1.0 更新红点
                let multi_pack = build_dir_run.join("multi-1.0.0.pp");
                write_test_plugin_package(
                    &build_dir_run.join("src_multi"),
                    &multi_pack,
                    "pitta.test.multirelease",
                    "1.0.0",
                    &compat_pitta_req,
                    "多版本解析验证",
                );
                async_cx.update(|cx| {
                    install_plugin_from_path(task_state.clone(), multi_pack.clone(), true, cx);
                });
                pump(async_cx, 200).await;

                let (resolved_ver, skipped_ver, no_false_alert) = async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| {
                        s.plugins_ui.remote_registry = fetched.clone();
                        cx.notify();
                        let res = s.plugin_manager.resolve_remote_registry(&fetched);
                        let first = res.first().and_then(|r| r.resolved.as_ref());
                        let ver = first.map(|r| r.release.version.clone());
                        let skipped = first.and_then(|r| r.skipped_newer_version.clone());
                        let alerts = s.plugin_alert_count();
                        (ver, skipped, alerts == 0)
                    })
                });
                check!(
                    format!(
                        "多版本 file:// registry.json 精准挑选 1.0.0 且不误报 1.1.0 更新红点 (resolved={resolved_ver:?}, skipped={skipped_ver:?}, no_false_alert={no_false_alert})"
                    ),
                    resolved_ver.as_deref() == Some("1.0.0")
                        && skipped_ver.as_deref() == Some("1.1.0")
                        && no_false_alert
                );

                // ── 7) 可选真实 E2E A：真实 SDK .pp（pitta-pack 产物）──
                if let Some(sdk_pack_os) = std::env::var_os("PITTA_SMOKE_SDK_PACK") {
                    let sdk_pack = PathBuf::from(sdk_pack_os);
                    let sdk_id = "org.pitta.sample-field-notes";
                    async_cx.update(|cx| {
                        install_plugin_from_path(task_state.clone(), sdk_pack.clone(), true, cx);
                    });
                    pump(async_cx, 250).await;
                    render_frame(async_cx, handle);

                    let (sdk_ok, sdk_sha_ok, loaders_ok) = read_state!(|s: &AppState| {
                        let inst = s.plugin_manager.registry.get(sdk_id);
                        let active = inst.is_some_and(|p| p.is_enabled());
                        let sha_ok = s
                            .plugin_manager
                            .verify_plugin_files(sdk_id)
                            .is_ok_and(|res| !res.is_empty() && res.iter().all(|r| r.ok));
                        let loaders = inst.and_then(|p| p.install_dir.as_ref()).is_some_and(|dir| {
                            load_studio_template(&dir.join("studio_template.json")).is_ok()
                                && load_record_exporter(&dir.join("exporter_template.json")).is_ok()
                                && load_map_layer_geojson(&dir.join("layer.geojson")).is_ok()
                        });
                        (active, sha_ok, loaders)
                    });
                    let sdk_render_ok = async_cx.update(|cx| {
                        task_state.update(cx, |s, _cx| {
                            let outcome = s.plugin_runtime.render_slot(
                                sdk_id,
                                "sample-field-notes.panel",
                                UiContextSnapshot::default(),
                                Some(UiEvent::Mount),
                            );
                            matches!(outcome, UiRenderOutcome::Ok { elapsed_ms, .. } if elapsed_ms < 200)
                        })
                    });
                    let sdk_clicked = click(
                        async_cx,
                        handle,
                        "stripe-plugin-org.pitta.sample-field-notes-sample-field-notes.panel",
                    );
                    pump(async_cx, 150).await;
                    render_frame(async_cx, handle);
                    let sdk_no_fallback = !has_element(async_cx, handle, "plugin-slot-fallback");

                    async_cx.update(|cx| {
                        uninstall_plugin(task_state.clone(), sdk_id.into(), cx);
                    });
                    pump(async_cx, 200).await;
                    let sdk_uninstalled = read_state!(|s: &AppState| {
                        s.plugin_manager.registry.get(sdk_id).is_none()
                    });
                    check!(
                        format!(
                            "真实 SDK .pp E2E (active={sdk_ok}, sha={sdk_sha_ok}, loaders={loaders_ok}, render={sdk_render_ok}, click={sdk_clicked}, no_fallback={sdk_no_fallback}, uninstall={sdk_uninstalled})"
                        ),
                        sdk_ok
                            && sdk_sha_ok
                            && loaders_ok
                            && sdk_render_ok
                            && sdk_clicked
                            && sdk_no_fallback
                            && sdk_uninstalled
                    );
                }

                // ── 8) 可选真实 E2E B：--profile bird 独立专精防误检守卫（零 BioCLIP + 真实权重 + 实拍样本）──
                if let Some(bird_root_os) = std::env::var_os("PITTA_SMOKE_BIRD_DIR") {
                    let bird_root = PathBuf::from(bird_root_os);
                    let photos_root = std::env::var_os("PITTA_SMOKE_BOOTSTRAP_DIR")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| {
                            Path::new(env!("CARGO_MANIFEST_DIR"))
                                .join("../../data/evaluation/bootstrap/photos")
                        });
                    let reg = PluginRegistry::scan(
                        None,
                        None,
                        Some(&bird_root),
                        &photo_config::PluginsConfig::default(),
                        false,
                        1,
                    );
                    let data_dir = bird_root.join("data");
                    let catalog_db = data_dir.join("bird_catalog.db");
                    let mut rec = Recognizer::from_registry(&reg, &data_dir, &catalog_db, "CN")
                        .expect("from_registry 加载 --profile bird 失败");
                    let standalone_mode_ok =
                        !rec.has_general_classifier() && rec.is_standalone_specialist_mode();

                    let make_capture = |name: &str| {
                        let p = photos_root.join(name);
                        let meta = std::fs::metadata(&p).unwrap();
                        Capture {
                            base_name: p.file_stem().unwrap().to_string_lossy().into(),
                            source_files: vec![SourceFile {
                                path: p,
                                format: ImageFormat::Jpeg,
                                file_size: Some(meta.len()),
                            }],
                            primary_index: 0,
                        }
                    };

                    let mut all_names: Vec<String> = std::fs::read_dir(&photos_root)
                        .unwrap()
                        .filter_map(|e| e.ok())
                        .filter_map(|e| {
                            let name = e.file_name().to_string_lossy().to_string();
                            name.ends_with(".jpg").then_some(name)
                        })
                        .collect();
                    all_names.sort();

                    let mut bird_total = 0usize;
                    let mut bird_hits = 0usize;
                    let mut non_bird_total = 0usize;
                    let mut bird_backend_ok = true;
                    let mut false_confirmed = 0usize;
                    let mut false_review = 0usize;

                    for sample in &all_names {
                        let cap = make_capture(sample);
                        let out = rec
                            .recognize_input(
                                RecognizeInput::Capture(&cap),
                                RecognizeMode::Auto { focus_override: None },
                                None,
                            )
                            .expect("样本推理失败");
                        let is_bird = sample.starts_with("birds-");
                        println!(
                            "  [{}] {sample:<36} => status={:?}, taxon={:?}, conf={:?}, backend={:?}",
                            if is_bird { "bird" } else { "non-bird" },
                            out.status,
                            out.taxon.as_ref().map(|t| &t.cn_name),
                            out.confidence,
                            out.backend
                        );
                        if is_bird {
                            bird_total += 1;
                            if out.status == RecognitionStatus::Confirmed && out.taxon.is_some() {
                                bird_hits += 1;
                            }
                            if out.taxon.is_some()
                                && out.backend.as_deref() != Some("pitta.classifier.birdtrace")
                            {
                                bird_backend_ok = false;
                            }
                        } else {
                            non_bird_total += 1;
                            match out.status {
                                RecognitionStatus::Confirmed => false_confirmed += 1,
                                RecognitionStatus::NeedsReview => false_review += 1,
                                RecognitionStatus::Unrecognized => {}
                            }
                        }
                    }
                    check!(
                        format!(
                            "真实 --profile bird 独立守卫 E2E (standalone={standalone_mode_ok}, bird_hits={bird_hits}/{bird_total}, backend_ok={bird_backend_ok}, false_confirmed={false_confirmed}/{non_bird_total}, false_review={false_review}/{non_bird_total})"
                        ),
                        standalone_mode_ok && bird_hits >= 5 && bird_backend_ok && false_confirmed <= 1
                    );
                }

                // 清理临时目录
                let _ = std::fs::remove_dir_all(&root_for_clean);

                if failures > 0 {
                    eprintln!("{failures} 项失败");
                    std::process::exit(1);
                }
                println!("全部通过");
                std::process::exit(0);
            })
            .detach();

            state
        });
        cx.spawn(async move |_: &mut gpui_kit::AsyncApp| {
            open_task.await.expect("打开窗口失败");
        })
        .detach();
    });
}
