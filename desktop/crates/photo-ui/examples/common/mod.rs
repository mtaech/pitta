//! 冒烟示例共用：把仓库根 external-plugins 中的官方业务插件复制到指定插件目录。
#![allow(dead_code)]

use std::path::{Path, PathBuf};

/// 复制 13 个 `pitta.bundled.*` 插件清单，返回复制数量。
pub fn stage_official_business_plugins(plugins_dir: &Path) -> usize {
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
    staged
}

/// 在临时目录构造只含官方业务插件的用户插件层，并设置 `PITTA_PLUGINS_DIR`。
pub fn isolated_business_plugins_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pt_{tag}_plugins_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let staged = stage_official_business_plugins(&dir);
    assert_eq!(staged, 13, "external-plugins 应包含 13 个官方业务插件");
    // SAFETY: 各冒烟都在单线程启动阶段调用本函数。
    unsafe {
        std::env::set_var("PITTA_PLUGINS_DIR", &dir);
    }
    dir
}

/// 将外部进程插件可执行文件复制到 `<plugins_dir>/<plugin_id>/bin/`，
/// 并在 Windows 上自动补齐 `.exe` 后缀并同步改写 `plugin.toml` 中的 `[process].command`。
pub fn install_plugin_binary(plugins_dir: &Path, plugin_id: &str, bin_name: &str) {
    let stem = bin_name.strip_suffix(".exe").unwrap_or(bin_name);
    let exe_suffix = std::env::consts::EXE_SUFFIX;
    let exe_name = format!("{stem}{exe_suffix}");
    let ext_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../external-plugins");
    let mut candidates = Vec::new();
    if let Ok(target_dir) = std::env::var("CARGO_TARGET_DIR") {
        let root = PathBuf::from(target_dir);
        candidates.push(root.join("debug").join(&exe_name));
        candidates.push(root.join("release").join(&exe_name));
    }
    candidates.push(ext_root.join("target/debug").join(&exe_name));
    candidates.push(ext_root.join("target/release").join(&exe_name));
    if let Ok(exe) = std::env::current_exe()
        && let Some(target_dir) = exe.parent().and_then(|p| p.parent())
    {
        candidates.push(target_dir.join(&exe_name));
    }
    let src = candidates.into_iter().find(|p| p.is_file()).unwrap_or_else(|| {
        panic!(
            "缺少 {exe_name} 构建产物，请先执行 `cargo build --manifest-path external-plugins/Cargo.toml --bins`"
        )
    });

    let plugin_dir = plugins_dir.join(plugin_id);
    let dst_dir = plugin_dir.join("bin");
    std::fs::create_dir_all(&dst_dir).unwrap();
    let dst = dst_dir.join(&exe_name);
    std::fs::copy(&src, &dst).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&dst).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&dst, perms).unwrap();
    }

    if !exe_suffix.is_empty() {
        let manifest_path = plugin_dir.join("plugin.toml");
        if manifest_path.is_file() {
            let content = std::fs::read_to_string(&manifest_path).unwrap();
            let mut in_process = false;
            let mut changed = false;
            let mut out = String::with_capacity(content.len() + 16);
            for line in content.split_inclusive('\n') {
                let trimmed = line.trim();
                if trimmed.starts_with('[') && !trimmed.starts_with("[[") {
                    in_process = trimmed == "[process]";
                } else if trimmed.starts_with("[[") {
                    in_process = false;
                } else if in_process && trimmed.starts_with("command") {
                    let expected_rel = format!("bin/{stem}");
                    let replaced_rel = format!("bin/{exe_name}");
                    if line.contains(&format!("\"{expected_rel}\"")) {
                        out.push_str(&line.replace(
                            &format!("\"{expected_rel}\""),
                            &format!("\"{replaced_rel}\""),
                        ));
                        changed = true;
                        continue;
                    } else if line.contains(&format!("\"{stem}\"")) {
                        out.push_str(
                            &line.replace(&format!("\"{stem}\""), &format!("\"{exe_name}\"")),
                        );
                        changed = true;
                        continue;
                    }
                }
                out.push_str(line);
            }
            if changed {
                std::fs::write(&manifest_path, out).unwrap();
            }
        }
    }
}

/// 在隔离插件目录中注入一个最小识别插件清单（含 `recognize.detector` 与
/// `recognize.visual_embedder` 扩展点），供冒烟测试验证识别插件安装/热插拔后的 UI 切换。
#[allow(dead_code)]
pub fn stage_mock_recognition_plugin(plugins_dir: &Path) {
    let dir = plugins_dir.join("pitta.test.mock-recognition");
    std::fs::create_dir_all(&dir).expect("创建 mock recognition 插件目录失败");
    let manifest = r#"schema = 1
id = "pitta.test.mock-recognition"
name = "Mock AI Recognition"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true
targets = ["desktop"]
permissions = ["photo.read"]
files = []

[process]
command = "bin/mock-rec"

[[extensions]]
point = "recognize.detector"
id = "mock-detector"
name = "Mock Detector"
driver = "process"

[[extensions]]
point = "recognize.visual_embedder"
id = "mock-embedder"
name = "Mock Embedder"
driver = "process"
"#;
    std::fs::write(dir.join("plugin.toml"), manifest)
        .expect("写入 mock recognition plugin.toml 失败");
}

/// 移除 [`stage_mock_recognition_plugin`] 注入的模拟识别插件。
#[allow(dead_code)]
pub fn remove_mock_recognition_plugin(plugins_dir: &Path) {
    let dir = plugins_dir.join("pitta.test.mock-recognition");
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("移除 mock recognition 插件目录失败");
    }
}

/// 在隔离插件目录中注入官方无权重「AI 识别工作台」进程插件（清单 + 可执行文件）。
#[allow(dead_code)]
pub fn stage_recognition_workbench_plugin(plugins_dir: &Path) {
    let ext_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../external-plugins");
    let manifest_src = ext_root.join("pitta.recognition.workbench/plugin.toml");
    assert!(
        manifest_src.is_file(),
        "缺少 pitta.recognition.workbench/plugin.toml：{}",
        manifest_src.display()
    );

    let exe_suffix = std::env::consts::EXE_SUFFIX;
    let stem = "photo-plugin-recognition-workbench";
    let exe_name = format!("{stem}{exe_suffix}");
    let mut candidates = Vec::new();
    if let Ok(target_dir) = std::env::var("CARGO_TARGET_DIR") {
        let root = PathBuf::from(target_dir);
        candidates.push(root.join("debug").join(&exe_name));
        candidates.push(root.join("release").join(&exe_name));
    }
    candidates.push(ext_root.join("target/debug").join(&exe_name));
    candidates.push(ext_root.join("target/release").join(&exe_name));
    if let Ok(cur) = std::env::current_exe()
        && let Some(profile_dir) = cur.parent().and_then(|p| p.parent())
    {
        candidates.push(profile_dir.join(&exe_name));
    }
    let bin_src = candidates
        .into_iter()
        .find(|p| p.is_file())
        .expect("缺少 photo-plugin-recognition-workbench 构建产物，请先 cargo build --manifest-path external-plugins/Cargo.toml --bin photo-plugin-recognition-workbench");

    let plugin_dir = plugins_dir.join("pitta.recognition.workbench");
    let bin_dir = plugin_dir.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("创建 workbench 插件 bin 目录失败");
    let dst_bin = bin_dir.join(&exe_name);
    std::fs::copy(&bin_src, &dst_bin).expect("复制 workbench 可执行文件失败");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&dst_bin).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&dst_bin, perms).unwrap();
    }

    let mut manifest = std::fs::read_to_string(&manifest_src).unwrap();
    if !exe_suffix.is_empty() {
        manifest = manifest.replace(&format!("\"bin/{stem}\""), &format!("\"bin/{exe_name}\""));
    }
    std::fs::write(plugin_dir.join("plugin.toml"), manifest)
        .expect("写入 workbench plugin.toml 失败");
}

/// 移除 [`stage_recognition_workbench_plugin`] 注入的识别工作台插件。
#[allow(dead_code)]
pub fn remove_recognition_workbench_plugin(plugins_dir: &Path) {
    let dir = plugins_dir.join("pitta.recognition.workbench");
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("移除 recognition workbench 插件目录失败");
    }
}

/// 注入 Phase 2 扩展 UI 冒烟插件（纯声明式 `UiNode` + 4 个新 `ActionGroupId` + `ui.popover` / `ui.settings_page` / `ui.status_widget` / `ui.smart_filter`）。
#[allow(dead_code)]
pub fn stage_mock_phase2_ui_plugin(plugins_dir: &Path) {
    let dir = plugins_dir.join("pitta.test.phase2-ui");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("创建 Phase 2 mock 插件目录失败");

    let ui_popover = serde_json::json!({
        "type": "v_stack",
        "gap": "sm",
        "children": [
            {
                "type": "segmented",
                "id": "p2_seg",
                "value": "bird",
                "options": [
                    { "value": "bird", "label": "鸟类" },
                    { "value": "all", "label": "全物种" }
                ]
            },
            {
                "type": "combobox",
                "id": "p2_cmb",
                "label": "名录区域",
                "value": "cn",
                "placeholder": "请选择",
                "search_placeholder": "筛选地区…",
                "clearable": true,
                "options": [
                    { "value": "cn", "label": "中国" },
                    { "value": "global", "label": "全球" }
                ]
            },
            {
                "type": "tabs",
                "id": "p2_tabs",
                "active": "t1",
                "tabs": [
                    {
                        "id": "t1",
                        "label": "概览",
                        "badge": "2",
                        "content": {
                            "type": "grid",
                            "columns": 2,
                            "gap": "sm",
                            "children": [
                                {
                                    "type": "card",
                                    "id": "p2_card_1",
                                    "title": "主卡片",
                                    "subtitle": "状态正常",
                                    "badges": [{ "label": "就绪", "tone": "success" }],
                                    "active": true,
                                    "children": [
                                        { "type": "text", "text": "Phase2 卡片内容", "style": "caption", "tone": "muted" }
                                    ]
                                },
                                {
                                    "type": "card",
                                    "id": "p2_card_2",
                                    "title": "次卡片",
                                    "children": []
                                }
                            ]
                        }
                    },
                    {
                        "id": "t2",
                        "label": "空态",
                        "content": {
                            "type": "empty_state",
                            "icon": "sparkles",
                            "title": "暂无明细"
                        }
                    }
                ]
            },
            {
                "type": "table",
                "id": "p2_tbl",
                "selectable": true,
                "empty_text": "空表",
                "columns": [
                    { "key": "k", "label": "项", "width_px": 90.0 },
                    { "key": "v", "label": "值", "mono": true }
                ],
                "rows": [
                    {
                        "id": "r1",
                        "cells": ["引擎", "BirdTrace"],
                        "badge": { "label": "ON", "tone": "accent" }
                    }
                ]
            },
            {
                "type": "empty_state",
                "icon": "info",
                "title": "空态预览组件",
                "description": "全部 7 个 Phase2 UiNode 变体就位",
                "action": { "id": "p2_empty_btn", "label": "确认", "variant": "secondary" }
            }
        ]
    });
    std::fs::write(
        dir.join("ui_tree.json"),
        serde_json::to_string_pretty(&ui_popover).unwrap(),
    )
    .expect("写入 ui_tree.json 失败");

    let manifest = r#"schema = 1
id = "pitta.test.phase2-ui"
name = "Phase 2 Extension UI"
version = "1.0.0"
category = "view"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true
targets = ["desktop"]
permissions = ["ui.panel", "photo.read"]
files = []

[[extensions]]
point = "ui.popover"
slot_id = "p2_popover"
driver = "declarative_ui"
ui_file = "ui_tree.json"
title = "Phase2 浮层"
width = 300

[[extensions]]
point = "ui.settings_page"
page_id = "p2_settings"
title = "Phase2 扩展设置"
description = "验证插件设置页自动并入一级设置导航"
icon = "sliders"
driver = "declarative_schema"
order = 10

[[extensions]]
point = "ui.status_widget"
slot_id = "p2_status_widget"
label = "P2 微件"
icon = "cpu"
popover_slot = "p2_popover"

[[extensions]]
point = "ui.smart_filter"
filter_id = "p2_unrec"
title = "P2 未识别"
predicate = "recognition_status:unrecognized"
icon = "sparkles"

[[settings_schema]]
key = "auto_run"
label = "自动触发"
kind = "toggle"
default_value = true

[[settings_schema]]
key = "mode"
label = "运行模式"
kind = "select"
default_value = "fast"
options = [{ value = "fast", label = "快速" }, { value = "deep", label = "深度" }]

[[actions]]
id = "p2.header.main"
label = "P2 主识别"
add_to_group = "header_primary_toolbar"
kind = "split_button"
variant = "primary"
icon = "sparkles"
popover_slot = "p2_popover"
dynamic_presentation = true
priority = 100

[[actions]]
id = "p2.header.sel_only"
label = "选中可见"
add_to_group = "header_primary_toolbar"
variant = "secondary"
icon = "check"
visible_when = "has_selection"
enable_when = "has_selection"
priority = 50

[[actions]]
id = "p2.rail.quick"
label = "P2 活动轨"
add_to_group = "activity_rail_bottom"
icon = "scan"
popover_slot = "p2_popover"

[[actions]]
id = "p2.hud.overlay"
label = "P2 叠加"
add_to_group = "preview_bottom_hud"
icon = "eye"
visible_when = "view_preview"

[[actions]]
id = "p2.status.chip"
label = "P2 状态"
add_to_group = "status_bar_right"
icon = "info"

[[actions]]
id = "p2.ctx.act"
label = "P2 右键动作"
add_to_group = "photo_context_menu"
icon = "tag"
visible_when = "has_selection"

[[actions]]
id = "p2.cmd.act"
label = "P2 命令面板"
add_to_group = "command_palette"
visible_when = "has_items"
"#;
    std::fs::write(dir.join("plugin.toml"), manifest).expect("写入 Phase 2 plugin.toml 失败");
}

/// 移除 [`stage_mock_phase2_ui_plugin`] 注入的模拟插件。
#[allow(dead_code)]
pub fn remove_mock_phase2_ui_plugin(plugins_dir: &Path) {
    let dir = plugins_dir.join("pitta.test.phase2-ui");
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("移除 Phase 2 mock 插件目录失败");
    }
}
