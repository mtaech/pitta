//! 设置弹窗（对应 §11 与 §9.10）。
//!
//! 基于 gpui-component 的 Settings 系列组件（Settings / SettingPage / SettingGroup / SettingItem / SettingField）
//! 构建的现代化偏好设置界面，支持全分类搜索、明暗主题与调色板、网格列数与堆叠策略、
//! 识别引擎并发与对焦点优先级配置、快捷键速查表以及系统运行诊断。

use gpui_kit::assets::IconName as SharedIconName;
use gpui_kit::component::group_box::GroupBoxVariant;
use gpui_kit::component::setting::{
    RenderOptions, SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, Settings,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Input,
    select::Select,
    switch::Switch,
    tag::Tag,
    v_flex,
};
use gpui_kit::{
    App, Axis, Context, Entity, IntoElement, SharedString, Window, div, prelude::*, px,
};
use photo_config::{StackMode, ViewingBackground};

use crate::state::AppState;
pub use crate::state::SettingsTab;
use crate::theme::{ACCENT_PRESETS, BORDER_WIDTH, hex_to_rgba, prefers_dark_ink, resolve_seed};

/// 渲染设置弹窗（居中模态对话框 + gpui-component 设置架构）
pub fn render_settings_dialog(
    state: &AppState,
    _window: &mut Window,
    cx: &mut Context<AppState>,
) -> impl IntoElement {
    let app = cx.entity().clone();
    let has_any_recognition = state.plugin_manager.capabilities().has_any_recognition;

    let mut pages = vec![
        build_general_page(&app, state, cx),
        build_typography_page(&app, state, cx),
    ];
    pages.extend(build_plugin_settings_pages(&app, state));
    let shortcuts_ix = pages.len();
    pages.push(build_shortcuts_page(has_any_recognition));
    let about_ix = pages.len();
    pages.push(build_about_page());

    // 映射外部初始 Tab 到实际构造出的 Settings Page 索引
    let default_page_ix = match state.settings_tab {
        SettingsTab::General => 0,
        SettingsTab::Typography => 1,
        SettingsTab::Shortcuts => shortcuts_ix,
        SettingsTab::About => about_ix,
    };

    let settings = Settings::new("photo-tool-settings")
        .sidebar_width(px(185.))
        .sidebar_size_range(px(160.)..px(240.))
        .with_group_variant(GroupBoxVariant::Outline)
        .with_size(gpui_kit::component::Size::Medium)
        .default_selected_index(SelectIndex {
            page_ix: default_page_ix,
            group_ix: None,
        })
        .pages(pages);

    div()
        .id("settings-modal-overlay")
        .occlude()
        .absolute()
        .inset_0()
        .bg(cx.theme().overlay)
        .flex()
        .items_center()
        .justify_center()
        .child(
            // 居中模态设置弹窗（适配 1920×1080 与 1366×768 双断点）
            v_flex()
                .w(px(900.))
                .h(px(620.))
                .bg(cx.theme().popover)
                .rounded(cx.theme().radius_lg)
                .border(BORDER_WIDTH)
                .border_color(cx.theme().border)
                .shadow(crate::theme::overlay_shadow())
                .overflow_hidden()
                // ── 弹窗顶栏（44px） ──
                .child(
                    h_flex()
                        .w_full()
                        .h(px(44.))
                        .items_center()
                        .justify_between()
                        .px_4()
                        .bg(cx.theme().sidebar)
                        .border_b(BORDER_WIDTH)
                        .border_color(cx.theme().border)
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Icon::new(IconName::Settings)
                                        .size(px(16.))
                                        .text_color(cx.theme().primary),
                                )
                                .child(
                                    div()
                                        .font_semibold()
                                        .text_size(px(15.))
                                        .text_color(cx.theme().foreground)
                                        .child("偏好设置"),
                                ),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Button::new("settings-open-plugins")
                                        .secondary()
                                        .small()
                                        .icon(SharedIconName::Blocks)
                                        .label("插件管理")
                                        .tooltip("打开插件与扩展模块管理 (Ctrl+Shift+X)")
                                        .on_click(|_, window, cx| {
                                            window.dispatch_action(
                                                Box::new(crate::actions::OpenPlugins),
                                                cx,
                                            );
                                        }),
                                )
                                .child(
                                    Button::new("close-settings")
                                        .ghost()
                                        .small()
                                        .icon(IconName::Close)
                                        .tooltip("关闭 (Esc)")
                                        .on_click(cx.listener(|state, _, window, cx| {
                                            state.active_dialog = None;
                                            if let Some(focus) = state.focus_handle.clone() {
                                                window.on_next_frame(move |window, cx| {
                                                    focus.focus(window, cx)
                                                });
                                            }
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                // ── gpui-component Settings 主体容器 ──
                .child(
                    div()
                        .w_full()
                        .flex_1()
                        .overflow_hidden()
                        .bg(cx.theme().background)
                        .child(settings),
                ),
        )
}

// ─────────────────────────────────────────────────────────────────────────────
// 页面 1：通用与外观
// ─────────────────────────────────────────────────────────────────────────────

fn build_culling_group(app: &Entity<AppState>) -> SettingGroup {
    SettingGroup::new().title("浏览与筛片").items(vec![
        SettingItem::new(
            "标记后自动下一张",
            SettingField::render({
                let app = app.clone();
                move |options: &RenderOptions, _window: &mut Window, cx: &mut App| {
                    let checked = app.read(cx).app_config.auto_advance_after_mark;
                    let app = app.clone();
                    Switch::new("auto-advance-after-mark")
                        .accessibility_label("标记后自动下一张")
                        .with_size(options.size())
                        .checked(checked)
                        .on_change(move |value, _window, cx| {
                            app.update(cx, |state, cx| {
                                state.set_auto_advance_after_mark(*value, cx)
                            })
                        })
                }
            }),
        )
        .description("仅预览单选，按堆叠组前进；清除标记和多选不前进")
        .keywords(["筛片", "评分", "自动", "前进", "advance"]),
        SettingItem::new(
            "记住浏览位置",
            SettingField::render({
                let app = app.clone();
                move |options: &RenderOptions, _window: &mut Window, cx: &mut App| {
                    let checked = app.read(cx).app_config.remember_browse_position;
                    let app = app.clone();
                    Switch::new("remember-browse-position")
                        .accessibility_label("记住浏览位置")
                        .with_size(options.size())
                        .checked(checked)
                        .on_change(move |value, _window, cx| {
                            app.update(cx, |state, cx| {
                                state.set_remember_browse_position(*value, cx)
                            })
                        })
                }
            }),
        )
        .description("恢复各目录的照片、视图和子目录范围；关闭后清除位置记录")
        .keywords(["浏览", "位置", "恢复", "进度", "resume"]),
    ])
}

fn build_general_page(
    app: &Entity<AppState>,
    state: &AppState,
    _cx: &mut Context<AppState>,
) -> SettingPage {
    let accent_input = state.accent_input.clone();

    SettingPage::new("通用设置")
        .icon(Icon::new(SharedIconName::SlidersHorizontal))
        .description("自定义应用外观主题、照片网格布局与文件扫描方式")
        .default_open(true)
        .resettable(false)
        .group(build_culling_group(app))
        // ── 分组 1：界面风格与主题色 ──
        .group(
            SettingGroup::new()
                .title("外观与主题")
                .description("界面明暗对比度与强调色配置")
                .items(vec![
                    SettingItem::new(
                        "深色模式",
                        SettingField::switch(
                            |cx: &App| cx.theme().mode.is_dark(),
                            {
                                let app = app.clone();
                                move |val: bool, cx: &mut App| {
                                    app.update(cx, |state, cx| {
                                        state.app_config.theme = if val {
                                            photo_config::Theme::Dark
                                        } else {
                                            photo_config::Theme::Light
                                        };
                                        state.apply_theme(None, cx);
                                        cx.notify();
                                    });
                                }
                            },
                        ),
                    )
                    .description("切换浅色与深色界面模式。深色模式更突出照片明暗色彩并降低视觉疲劳")
                    .keywords(["深色", "浅色", "明暗", "主题", "暗黑", "亮色", "dark", "light", "theme"]),

                    SettingItem::new(
                        "自然主题强调色",
                        SettingField::render({
                            let app = app.clone();
                            move |_options: &RenderOptions, _window: &mut Window, cx: &mut App| {
                                let current = {
                                    let state = app.read(cx);
                                    resolve_seed(state.app_config.accent_color.as_deref())
                                };
                                let primary = cx.theme().primary;
                                let border = cx.theme().border;
                                let foreground = cx.theme().foreground;
                                let muted = cx.theme().muted_foreground;
                                let selection = cx.theme().selection;
                                let popover = cx.theme().popover;
                                let hover_bg = cx.theme().accent;
                                let radius = cx.theme().radius;
                                let mono = cx.theme().mono_font_family.clone();

                                h_flex()
                                    .w_full()
                                    .flex_wrap()
                                    .gap_2()
                                    .children(ACCENT_PRESETS.iter().map(|preset| {
                                        let selected = current.eq_ignore_ascii_case(preset.hex);
                                        let swatch = hex_to_rgba(preset.hex);
                                        let mark = if prefers_dark_ink(preset.hex) {
                                            gpui_kit::black()
                                        } else {
                                            gpui_kit::white()
                                        };
                                        let app = app.clone();
                                        let hex = preset.hex;

                                        h_flex()
                                            .id(SharedString::from(preset.hex))
                                            .items_center()
                                            .gap_2()
                                            .px_2p5()
                                            .py_1p5()
                                            .rounded(radius)
                                            .bg(if selected { selection } else { popover })
                                            .border(BORDER_WIDTH)
                                            .border_color(if selected {
                                                primary
                                            } else {
                                                border
                                            })
                                            .cursor_pointer()
                                            .when(!selected, |el| el.hover(move |s| s.bg(hover_bg)))
                                            .on_click(move |_, window, cx| {
                                                app.update(cx, |state, cx| {
                                                    state.set_accent(hex, Some(window), cx);
                                                    let hex_val = resolve_seed(
                                                        state.app_config.accent_color.as_deref(),
                                                    );
                                                    if let Some(input) = state.accent_input.clone() {
                                                        input.update(cx, |input_state, cx| {
                                                            input_state.set_value(
                                                                hex_val, window, cx,
                                                            );
                                                        });
                                                    }
                                                    cx.notify();
                                                });
                                            })
                                            .child(
                                                div()
                                                    .size(px(22.))
                                                    .flex_shrink_0()
                                                    .rounded(radius)
                                                    .bg(swatch)
                                                    .border(BORDER_WIDTH)
                                                    .border_color(if selected {
                                                        primary
                                                    } else {
                                                        border.opacity(0.8)
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .when(selected, move |this| {
                                                        this.child(
                                                            Icon::new(IconName::Check)
                                                                .size(px(12.))
                                                                .text_color(mark),
                                                        )
                                                    }),
                                            )
                                            .child(
                                                v_flex()
                                                    .gap_0p5()
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_medium()
                                                            .text_color(if selected {
                                                                foreground
                                                            } else {
                                                                foreground.opacity(0.9)
                                                            })
                                                            .child(preset.name),
                                                    )
                                                    .child(
                                                        div()
                                                            .font_family(mono.clone())
                                                            .text_xs()
                                                            .text_color(muted)
                                                            .child(preset.hex),
                                                    ),
                                            )
                                    }))
                            }
                        }),
                    )
                    .layout(Axis::Vertical)
                    .description("照片画布保持纯中性灰阶，外围壳体锚定深岩暗房 / 宣纸石纹，强调色仅驱动主动作与选中态")
                    .keywords([
                        "主题色", "调色板", "林苔", "翠羽", "暖岩", "极简墨白", "颜色", "色彩",
                        "palette", "accent", "color",
                    ]),

                    SettingItem::new(
                        "自定义色彩代码",
                        SettingField::render({
                            let app = app.clone();
                            let accent_input = accent_input.clone();
                            move |_options: &RenderOptions, _window: &mut Window, cx: &mut App| {
                                let app = app.clone();
                                let current_hex = resolve_seed(app.read(cx).app_config.accent_color.as_deref());
                                let swatch = hex_to_rgba(&current_hex);
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .size(px(22.))
                                            .rounded(cx.theme().radius)
                                            .bg(swatch)
                                            .border(BORDER_WIDTH)
                                            .border_color(cx.theme().border),
                                    )
                                    .when_some(accent_input.clone(), |this, input| {
                                        this.child(Input::new(&input).small().w(px(110.)))
                                    })
                                    .child(
                                        Button::new("btn-apply-accent")
                                            .small()
                                            .secondary()
                                            .label("应用")
                                            .on_click(move |_, window, cx| {
                                                app.update(cx, |state, cx| {
                                                    let hex = state
                                                        .accent_input
                                                        .as_ref()
                                                        .map(|input| input.read(cx).value().to_string())
                                                        .unwrap_or_default();
                                                    if state.set_accent(&hex, Some(window), cx) {
                                                        state.set_status_message(format!(
                                                             "主题色已设为 {hex}"
                                                        ));
                                                    } else {
                                                        state.set_status_message(
                                                            "主题色格式无效，请用 #RRGGBB",
                                                        );
                                                    }
                                                    cx.notify();
                                                });
                                            }),
                                    )
                            }
                        }),
                    )
                    .layout(Axis::Vertical)
                    .description("输入 #RRGGBB 格式十六进制代码并点击应用，算法将实时推导全套界面色阶")
                    .keywords(["自定义", "颜色代码", "十六进制", "hex", "seed", "custom"]),
                ]),
        )
        // ── 分组 2：照片网格与堆叠 ──
        .group(
            SettingGroup::new()
                .title("照片网格与堆叠")
                .description("缩略图卡片尺寸、排列密度与连拍照片归拢模式")
                .items(vec![
                    SettingItem::new(
                        "网格每行列数",
                        SettingField::render({
                            let app = app.clone();
                            move |options: &RenderOptions, _window: &mut Window, cx: &mut App| {
                                let current_cols = app.read(cx).grid_columns;
                                h_flex()
                                    .gap_1()
                                    .p_0p5()
                                    .rounded(cx.theme().radius)
                                    .bg(cx.theme().tab_bar)
                                    .border(BORDER_WIDTH)
                                    .border_color(cx.theme().border)
                                    .children([2, 3, 4, 5].map(|cols| {
                                        let is_active = cols == current_cols;
                                        let app = app.clone();
                                        Button::new(format!("col-{cols}"))
                                            .small()
                                            .with_size(options.size())
                                            .when(is_active, |b| b.secondary())
                                            .when(!is_active, |b| b.ghost())
                                            .label(format!("{cols} 列"))
                                            .on_click(move |_, window, cx| {
                                                app.update(cx, |state, cx| {
                                                    state.set_grid_columns(cols, cx);
                                                    // 同步筛选栏「每行列数」下拉的选中项
                                                    state.sync_grid_cols_select(window, cx);
                                                });
                                            })
                                    }))
                            }
                        }),
                    )
                    .layout(Axis::Vertical)
                    .description("每行显示列数（2–5 列）。列数少利于放大对比细节，列数多利于纵览海量素材")
                    .keywords(["列数", "网格", "缩略图", "尺寸", "grid", "column"]),

                    SettingItem::new(
                        "照片堆叠模式",
                        SettingField::render({
                            let app = app.clone();
                            move |options: &RenderOptions, _window: &mut Window, cx: &mut App| {
                                let current_mode = app.read(cx).app_config.stack_mode;
                                let modes = [
                                    (StackMode::None, "不堆叠"),
                                    (StackMode::ByFileName, "同名合并 (RAW+JPG)"),
                                    (StackMode::ByTime, "时间连拍 (≤2s)"),
                                ];
                                h_flex()
                                    .gap_1()
                                    .p_0p5()
                                    .rounded(cx.theme().radius)
                                    .bg(cx.theme().tab_bar)
                                    .border(BORDER_WIDTH)
                                    .border_color(cx.theme().border)
                                    .children(modes.map(|(mode, label)| {
                                        let is_active = mode == current_mode;
                                        let app = app.clone();
                                        Button::new(format!("stack-{mode:?}"))
                                            .small()
                                            .with_size(options.size())
                                            .when(is_active, |b| b.secondary())
                                            .when(!is_active, |b| b.ghost())
                                            .label(label)
                                            .on_click(move |_, _, cx| {
                                                app.update(cx, |state, cx| {
                                                    state.app_config.stack_mode = mode;
                                                    state.recompute_pipeline();
                                                    state.save_config();
                                                    cx.notify();
                                                });
                                            })
                                    }))
                            }
                        }),
                    )
                    .layout(Axis::Vertical)
                    .description("聚类模式下堆叠组底部提供格式徽标，可用 Q / E 键或点击直达激活特定文件")
                    .keywords(["堆叠", "连拍", "同名合并", "RAW", "JPG", "聚类", "stack", "cluster"]),

                    SettingItem::new(
                        "画布背景",
                        SettingField::render({
                            let app = app.clone();
                            move |options: &RenderOptions, _window: &mut Window, cx: &mut App| {
                                let current = app.read(cx).app_config.viewing_background;
                                let choices = [
                                    (ViewingBackground::FollowTheme, "跟随主题"),
                                    (ViewingBackground::Black, "纯黑"),
                                    (ViewingBackground::Charcoal, "深炭灰"),
                                    (ViewingBackground::MidGray, "中灰"),
                                    (ViewingBackground::Gray18, "18% 灰"),
                                ];
                                h_flex()
                                    .gap_1()
                                    .p_0p5()
                                    .rounded(cx.theme().radius)
                                    .bg(cx.theme().tab_bar)
                                    .border(BORDER_WIDTH)
                                    .border_color(cx.theme().border)
                                    .children(choices.map(|(bg, label)| {
                                        let is_active = bg == current;
                                        let app = app.clone();
                                        Button::new(format!("viewing-bg-{label}"))
                                            .small()
                                            .with_size(options.size())
                                            .when(is_active, |b| b.secondary())
                                            .when(!is_active, |b| b.ghost())
                                            .label(label)
                                            .on_click(move |_, _, cx| {
                                                app.update(cx, |state, cx| {
                                                    state.set_viewing_background(bg, cx);
                                                });
                                            })
                                    }))
                            }
                        }),
                    )
                    .layout(Axis::Vertical)
                    .description(
                        "默认跟随当前明暗主题；需要看高光或对曝光时可手动切换纯黑 / 深炭灰 / 中灰 / 18% 灰",
                    )
                    .keywords([
                        "画布", "显示", "背景", "底色", "跟随", "主题", "18%", "中性灰", "高光",
                        "曝光", "auto", "follow", "theme", "canvas", "background",
                    ]),
                ]),
        )
        // ── 分组 3：目录扫描 ──
        .group(
            SettingGroup::new()
                .title("文件扫描")
                .description("控制照片目录遍历与检索深度")
                .items(vec![
                    SettingItem::new(
                        "包含递归子目录",
                        SettingField::switch(
                            {
                                let app = app.clone();
                                move |cx: &App| app.read(cx).app_config.include_subdirectories
                            },
                            {
                                let app = app.clone();
                                move |val: bool, cx: &mut App| {
                                    app.update(cx, |state, cx| {
                                        state.app_config.include_subdirectories = val;
                                        state.save_config();
                                        if let Some(dir) = state.current_dir.clone() {
                                            let entity = cx.entity().clone();
                                            crate::state::engine_ops::defer_entity_action(
                                                cx,
                                                entity,
                                                move |entity, cx| {
                                                    // 用**开关的新值**重扫：以前这里硬编码 true，
                                                    // 关掉「包含递归子目录」也还是递归扫，开关像失灵
                                                    crate::state::engine_ops::start_scan(
                                                        entity, dir, val, cx,
                                                    );
                                                },
                                            );
                                        }
                                        cx.notify();
                                    });
                                }
                            },
                        )
                        .default_value(false),
                    )
                    .description("开启后递归扫描当前文件夹及其所有嵌套子文件夹中的照片，关闭时仅扫描当前单层")
                    .keywords(["子目录", "递归", "扫描", "文件夹", "subdirectories", "scan"]),
                    SettingItem::new(
                        "可移动设备上跳过 RAW",
                        SettingField::switch(
                            {
                                let app = app.clone();
                                move |cx: &App| app.read(cx).app_config.skip_raw_on_removable
                            },
                            {
                                let app = app.clone();
                                move |val: bool, cx: &mut App| {
                                    app.update(cx, |state, cx| {
                                        state.app_config.skip_raw_on_removable = val;
                                        state.save_config();
                                        // 立刻按新值重扫当前视图（沿用视图的递归模式，不读配置默认值）
                                        if let Some(dir) = state.current_dir.clone() {
                                            let recursive = state.scan_recursive;
                                            let entity = cx.entity().clone();
                                            crate::state::engine_ops::defer_entity_action(
                                                cx,
                                                entity,
                                                move |entity, cx| {
                                                    crate::state::engine_ops::start_scan(
                                                        entity, dir, recursive, cx,
                                                    );
                                                },
                                            );
                                        }
                                        cx.notify();
                                    });
                                }
                            },
                        )
                        .default_value(true),
                    )
                    .description(
                        "SD 卡 / CF / CFexpress / 读卡器等可移动设备上打开目录时默认不扫描 RAW，只浏览 JPG（卡上 RAW 解码与缩略图很慢，且多只是 JPG 的备份）；固定盘不受影响",
                    )
                    .keywords(["RAW", "SD卡", "CF", "CFexpress", "读卡器", "跳过", "removable", "card", "jpg"]),
                ]),
        )
}

fn build_typography_page(
    app: &Entity<AppState>,
    state: &AppState,
    _cx: &mut Context<AppState>,
) -> SettingPage {
    let font_input = state.font_input.clone();
    let font_select = state.font_select.clone();

    SettingPage::new("界面字体")
        .icon(Icon::new(SharedIconName::Type))
        .description("全局文本与标签渲染字体、自定义字体应用与排印样张")
        .default_open(true)
        .resettable(false)
        .group(
            SettingGroup::new()
                .title("字体配置")
                .description("选择全局渲染字体或输入本机已安装字体名称")
                .items(vec![
                    SettingItem::new(
                        "全局界面字体",
                        SettingField::render({
                            let font_select = font_select.clone();
                            move |_options: &RenderOptions, _window: &mut Window, _cx: &mut App| {
                                div()
                                    .w_full()
                                    .when_some(font_select.clone(), |this, select| {
                                        this.child(
                                            Select::new(&select)
                                                .w_full()
                                                .max_w(px(520.))
                                                .search_placeholder("搜索已安装字体名称 (支持中英文)...")
                                                .placeholder("点击选择或搜索本机已安装字体...")
                                                .menu_max_h(px(320.)),
                                        )
                                    })
                            }
                        }),
                    )
                    .layout(Axis::Vertical)
                    .description("基于 gpui-component 的 Select 组件构建，下拉菜单垂直精准对齐。汇集常用推荐预设与操作系统全部已安装字体，内置实时中英文搜索过滤，选择后全窗口即刻生效")
                    .keywords(["字体", "字号", "font", "family", "typeface", "typography", "渲染", "搜索", "select"]),

                    SettingItem::new(
                        "自定义字体名称",
                        SettingField::render({
                            let app = app.clone();
                            let font_input = font_input.clone();
                            move |_options: &RenderOptions, _window: &mut Window, _cx: &mut App| {
                                let app_apply = app.clone();
                                let app_sync = app.clone();
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .gap_2()
                                    .when_some(font_input.clone(), |this, input| {
                                        this.child(Input::new(&input).small().w(px(280.)))
                                    })
                                    .child(
                                        Button::new("btn-apply-font")
                                            .small()
                                            .primary()
                                            .label("应用字体")
                                            .on_click(move |_, window, cx| {
                                                app_apply.update(cx, |state, cx| {
                                                    let custom_font = state
                                                        .font_input
                                                        .as_ref()
                                                        .map(|input| input.read(cx).value().to_string())
                                                        .unwrap_or_default();
                                                    let trimmed = custom_font.trim();
                                                    if !trimmed.is_empty() {
                                                        state.set_font_family(trimmed, Some(window), cx);
                                                        state.sync_font_select(window, cx);
                                                        state.set_status_message(format!(
                                                            "全局字体已设为 {trimmed}"
                                                        ));
                                                    } else {
                                                        state.set_status_message("字体名称不能为空");
                                                    }
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("btn-sync-font")
                                            .small()
                                            .ghost()
                                            .label("填入当前字体")
                                            .tooltip("将当前生效的字体名称填入输入框")
                                            .on_click(move |_, window, cx| {
                                                app_sync.update(cx, |state, cx| {
                                                    let current = state.app_config.font_family.clone();
                                                    if let Some(input) = state.font_input.clone() {
                                                        input.update(cx, |s, cx| {
                                                            s.set_value(current, window, cx);
                                                        });
                                                    }
                                                    cx.notify();
                                                });
                                            }),
                                    )
                            }
                        }),
                    )
                    .layout(Axis::Vertical)
                    .description("输入本机操作系统已安装的任意字体家族名称（如 Source Han Sans CN、Fira Code、Cascadia Code、霞鹜文楷等）并点击应用")
                    .keywords(["自定义字体", "字体名", "已安装字体", "custom font", "typeface"]),
                ]),
        )
        .group(
            SettingGroup::new()
                .title("排印效果实时样张")
                .description("当前字体的中文、西文标点及相机 EXIF 数字排印效果（随字体设定实时更新）")
                .items(vec![
                    SettingItem::render({
                        let app = app.clone();
                        move |_options, _window, cx| {
                            let current_font = app.read(cx).app_config.font_family.clone();
                            let font_family_sh = crate::theme::resolve_font(Some(&current_font));
                            let primary = cx.theme().primary;
                            let border = cx.theme().border;
                            let muted = cx.theme().muted_foreground;
                            let fg = cx.theme().foreground;

                            v_flex()
                                .w_full()
                                .p_4()
                                .gap_3()
                                .bg(cx.theme().popover)
                                .rounded(cx.theme().radius)
                                .border(BORDER_WIDTH)
                                .border_color(border)
                                .font_family(font_family_sh)
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            h_flex()
                                                .items_center()
                                                .gap_2()
                                                .child(Tag::primary().small().child("实时渲染"))
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_semibold()
                                                        .text_color(primary)
                                                        .child(format!("生效字体：{current_font}")),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(muted)
                                                .child("字体排印标尺"),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .items_baseline()
                                        .gap_3()
                                        .child(
                                            div()
                                                .text_2xl()
                                                .font_bold()
                                                .text_color(fg)
                                                .child("永"),
                                        )
                                        .child(
                                            div()
                                                .text_base()
                                                .font_semibold()
                                                .text_color(fg)
                                                .child("红嘴蓝鹊在苍翠枝头啼鸣，鸟羽光泽明暗分明"),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(fg.opacity(0.85))
                                        .child("The quick brown fox jumps over the lazy dog. Pack my box with five dozen liquor jugs."),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_3()
                                        .py_1p5()
                                        .px_2p5()
                                        .rounded(cx.theme().radius)
                                        .bg(cx.theme().background.opacity(0.6))
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_medium()
                                                .text_color(muted)
                                                .child("参数样张："),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_medium()
                                                .text_color(fg)
                                                .child("1/2000s / f/2.8 / ISO 400 / 400mm / +0.7 EV"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_medium()
                                                .text_color(primary)
                                                .child("98.5% 物种匹配 (Confirmed)"),
                                        ),
                                )
                        }
                    })
                    .keywords(["预览", "排印", "效果", "样张", "preview", "typography", "永"]),
                ]),
        )
}

// ─────────────────────────────────────────────────────────────────────────────
// 页面 3：快捷键指南
// ─────────────────────────────────────────────────────────────────────────────

fn build_shortcuts_page(has_any_recognition: bool) -> SettingPage {
    let mut browse_items = vec![
        shortcut_item(
            "切换照片 / 跳至首尾",
            "← / → / Home / End",
            "在网格与预览视图中切换上一张、下一张，或快速跳至首张 / 末张",
            &[
                "导航",
                "方向键",
                "上一张",
                "下一张",
                "首张",
                "末张",
                "left",
                "right",
                "Home",
                "End",
            ],
        ),
        shortcut_item(
            "视图切换（网格 / 预览）",
            "G / 双击",
            "在缩略图网格视图与单张大图全屏预览模式之间无缝切换",
            &[
                "视图", "网格", "预览", "大图", "双击", "G", "grid", "preview",
            ],
        ),
        shortcut_item(
            "预览缩放",
            "= / -",
            "在单张预览模式下放大或缩小画面",
            &["缩放", "放大", "缩小", "zoom", "=", "-"],
        ),
        shortcut_item(
            "幻灯片全屏放映 / 暂停",
            "S / Space",
            "按 S 全屏自动轮播放映当前目录照片，空格键暂停或继续播放",
            &["幻灯片", "放映", "全屏", "空格", "slideshow", "S", "Space"],
        ),
    ];
    if has_any_recognition {
        browse_items.push(shortcut_item(
            "主体检测框叠加",
            "V",
            "在大图预览中开关主体检测框与插件预览标注显示",
            &["检测框", "YOLO", "标注", "box", "V"],
        ));
    }
    browse_items.extend([
        shortcut_item(
            "相机硬件对焦点叠加",
            "F",
            "在大图预览中叠加显示拍摄时相机使用的硬件对焦点框",
            &["对焦点", "对焦", "相机", "focus", "F"],
        ),
        shortcut_item(
            "剪切溢出高光/暗部警告",
            "O",
            "高光过曝以红色斑马纹高亮，暗部欠曝以蓝色高亮",
            &["剪切", "溢出", "过曝", "欠曝", "警告", "斑马纹", "clipping", "O"],
        ),
        shortcut_item(
            "对焦峰值叠加（细节 / 边缘）",
            "Shift+P",
            "在预览中循环切换合焦像素高亮（细节模式查羽丝与眼神光，边缘模式查轮廓），支持切换颜色与灵敏度",
            &["对焦", "峰值", "清晰度", "羽丝", "眼神光", "peaking", "focus", "Shift+P"],
        ),
        shortcut_item(
            "暗部提亮（仅预览）",
            "Shift+S",
            "一键在预览层强拉暗部审视逆光/暗背景飞鸟，绝不修改已保存的调整参数与导出结果",
            &["暗部", "提亮", "逆光", "仅预览", "shadow", "boost", "Shift+S"],
        ),
        shortcut_item(
            "按住对比原图（Before / After）",
            "\\ (按住)",
            "预览已调色、裁切或降噪照片时按住反斜杠临时对比未处理原图",
            &["对比", "原图", "before", "after", "反斜杠", "\\"],
        ),
    ]);
    if has_any_recognition {
        browse_items.push(shortcut_item(
            "快速手动物种修正",
            "Shift+K",
            "打开快速物种修正弹窗：支持中文名、拉丁学名、拼音首字母检索及非鸟生物自由输入，并保护人工核实记录",
            &["修正", "物种", "拼音", "人工核实", "species", "correct", "Shift+K"],
        ));
    }
    browse_items.extend([
        shortcut_item(
            "堆叠内切换激活照片",
            "Q / E",
            "在当前选中的堆叠照片组中前后切换激活的文件（RAW / JPEG）",
            &["堆叠", "切换", "RAW", "JPEG", "Q", "E"],
        ),
        shortcut_item(
            "聚焦图库实时检索框",
            "Ctrl+F",
            "聚焦筛选栏实时搜索框，按文件名、物种、镜头或关键词检索",
            &["搜索", "检索", "过滤", "search", "Ctrl+F"],
        ),
        shortcut_item(
            "双图同步对比模式",
            "C",
            "在预览模式下并排对比两张照片（单选连拍自动配对相邻帧）",
            &["对比", "双图", "连拍", "compare", "C"],
        ),
    ]);
    if has_any_recognition {
        browse_items.push(shortcut_item(
            "主体框放大居中",
            "Z",
            "把识别出的主体框放大到视口 70% 并居中（网格态先切单图；无检测框时只提示）",
            &["主体", "检测框", "居中", "放大", "审焦", "subject", "Z"],
        ));
    }
    browse_items.push(shortcut_item(
        "熄灯模式",
        "L",
        "淡出顶栏与侧栏，只留照片（再按一次恢复；不重排布局，画面尺寸不变）",
        &["熄灯", "暗房", "沉浸", "lights out", "dim", "L"],
    ));

    let mut mark_items = vec![
        shortcut_item(
            "1–5 星评级 / 清除评级",
            "1–5 / 0",
            "数字键 1 到 5 快速设定星级，数字键 0 清除星级",
            &[
                "评级", "评分", "星级", "星", "rate", "star", "1", "2", "3", "4", "5", "0",
            ],
        ),
        shortcut_item(
            "五色彩色标签",
            "6 / 7 / 8 / 9 / Ctrl+6",
            "6 红、7 黄、8 绿、9 蓝、Ctrl+6 紫色标签",
            &[
                "色标", "标签", "红", "黄", "绿", "蓝", "紫", "color", "label",
            ],
        ),
        shortcut_item(
            "旗标标记（入选 / 淘汰 / 清除）",
            "P / X / U",
            "P 入选 (Pick)、X 淘汰 (Reject)、U 清除旗标 (Unflag)",
            &[
                "旗标", "入选", "淘汰", "清除", "pick", "reject", "unflag", "P", "X", "U",
            ],
        ),
    ];
    if has_any_recognition {
        mark_items.push(shortcut_item(
            "AI 识别所选照片",
            "B",
            "对当前选中的单张或批量照片运行 AI 识别管线",
            &["识别", "鸟种", "AI", "recognize", "B"],
        ));
        mark_items.push(shortcut_item(
            "识别全部未识别 / 重新识别全部",
            "Ctrl+B / Ctrl+Shift+B",
            "Ctrl+B 批量识别当前目录全部未识别照片；Ctrl+Shift+B 对目录内照片重新识别",
            &["批量", "识别", "全部", "重新识别", "Ctrl+B", "Ctrl+Shift+B"],
        ));
    }
    let (mark_title, mark_desc) = if has_any_recognition {
        (
            "评级、色标、旗标与识别",
            "星级评分、五色标签、旗标及 AI 识别触发",
        )
    } else {
        ("评级、色标与旗标", "星级评分、五色标签与旗标标记")
    };

    let mut global_items = vec![
        shortcut_item(
            "打开命令面板",
            "Ctrl+K / Ctrl+Shift+P",
            "快速模糊搜索并执行宿主内置命令、筛选视图与插件动作",
            &[
                "命令面板",
                "搜索",
                "快捷命令",
                "command",
                "palette",
                "Ctrl+K",
                "Ctrl+Shift+P",
            ],
        ),
        shortcut_item(
            "打开插件管理",
            "Ctrl+Shift+X",
            "打开插件管理工作台，浏览插件市场、管理已安装扩展与配置",
            &[
                "插件",
                "扩展",
                "市场",
                "plugins",
                "extensions",
                "Ctrl+Shift+X",
            ],
        ),
        shortcut_item(
            "打开应用设置",
            "Ctrl+,",
            "在任意上下文打开应用设置与快捷键指南窗口",
            &["设置", "偏好", "settings", "Ctrl+,"],
        ),
    ];
    if has_any_recognition {
        global_items.push(shortcut_item(
            "打开快速识图 / 粘贴识图",
            "Ctrl+Shift+Q / Ctrl+V",
            "Ctrl+Shift+Q 打开快速识图窗口；Ctrl+V 直接粘贴剪贴板截图或图片文件临时识图（不写入个人名录）",
            &["快速识图", "识图", "粘贴", "剪贴板", "微信", "quick", "paste", "Ctrl+Shift+Q", "Ctrl+V"],
        ));
    }
    global_items.extend([
        shortcut_item(
            "复制当前照片到剪贴板",
            "Ctrl+C",
            "将当前选中照片复制到系统剪贴板（文本框聚焦时优先复制文本）",
            &["复制", "剪贴板", "copy", "Ctrl+C"],
        ),
        shortcut_item(
            "全选 / 取消全选",
            "Ctrl+A / Ctrl+D",
            "选中当前筛选结果中的全部照片或清除选中",
            &["全选", "取消全选", "选择", "select", "Ctrl+A", "Ctrl+D"],
        ),
        shortcut_item(
            "删除到系统回收站",
            "Delete / Backspace",
            "将所选照片安全移动至系统回收站（同名 XMP / RAW 伴侣文件联动）",
            &["删除", "回收站", "delete", "backspace", "trash"],
        ),
        shortcut_item(
            "撤销操作",
            "Ctrl+Z",
            "撤销上一次批量重命名/移动/复制、参数调整或误删主体",
            &["撤销", "undo", "Ctrl+Z"],
        ),
        shortcut_item(
            "左栏 / 右栏 / 底部面板显隐",
            "Ctrl+[ / Ctrl+] / Ctrl+J",
            "Ctrl+[ 切换左侧导航栏，Ctrl+] 切换右侧检查器，Ctrl+J 切换底部任务与插件面板",
            &[
                "侧边栏",
                "底部面板",
                "折叠",
                "展开",
                "面板",
                "dock",
                "sidebar",
                "Ctrl+[",
                "Ctrl+]",
                "Ctrl+J",
            ],
        ),
        shortcut_item(
            "切换右侧检查器页签",
            if has_any_recognition {
                "Alt+1 / Alt+2 / Alt+R"
            } else {
                "Alt+1 / Alt+2"
            },
            if has_any_recognition {
                "Alt+1 信息栏、Alt+2 调色调整栏、Alt+R 主体校核台"
            } else {
                "Alt+1 信息栏、Alt+2 调色调整栏"
            },
            if has_any_recognition {
                &["右栏", "信息", "调整", "校核", "Alt+1", "Alt+2", "Alt+R"]
            } else {
                &["右栏", "信息", "调整", "Alt+1", "Alt+2"]
            },
        ),
        shortcut_item(
            "打开 / 切换任务中心",
            "Ctrl+Shift+T",
            "查看后台导出、插件下载与扫描任务进度",
            &["任务", "任务中心", "后台", "进度", "task", "Ctrl+Shift+T"],
        ),
        shortcut_item(
            "打开照片目录 / 重新扫描",
            "Ctrl+O / F5",
            "Ctrl+O 切换本地照片目录；F5 刷新并重新扫描当前目录与元数据缓存",
            &[
                "打开", "目录", "刷新", "重扫", "rescan", "refresh", "Ctrl+O", "F5",
            ],
        ),
        shortcut_item(
            "打开导入工作区",
            "Ctrl+Shift+I",
            "打开三栏极简暗房导入窗口，支持存储卡扫描、筛选、去重与复制/移动/添加",
            &["导入", "存储卡", "复制", "移动", "import", "Ctrl+Shift+I"],
        ),
        shortcut_item(
            "导出照片 / 保存到电脑",
            "Ctrl+E / Ctrl+Shift+S",
            "Ctrl+E 打开导出照片弹窗；Ctrl+Shift+S 启动存储卡「保存到电脑」复制任务",
            &["导出", "保存", "复制", "export", "Ctrl+E", "Ctrl+Shift+S"],
        ),
        shortcut_item(
            "关闭弹窗 / 优先级取消",
            "Esc",
            "按优先级依次关闭当前弹窗、取消框选或退出特殊浏览模式",
            &["退出", "取消", "关闭", "esc", "escape"],
        ),
    ]);

    let page = SettingPage::new("快捷键指南")
        .icon(Icon::new(SharedIconName::Keyboard))
        .description("支持全键盘操作。可在左侧搜索框输入动作名称或按键快速定位")
        .resettable(false)
        .group(
            SettingGroup::new()
                .title("浏览与视图导航")
                .description("照片切换、缩放审焦与预览叠加开关")
                .items(browse_items),
        )
        .group(
            SettingGroup::new()
                .title(mark_title)
                .description(mark_desc)
                .items(mark_items),
        )
        .group(
            SettingGroup::new()
                .title("调色与裁切（CropOverlay）")
                .description("曝光微调、参数复制粘贴与独立裁切拉直上下文")
                .items(vec![
                    shortcut_item(
                        "进入 / 确认裁切与拉直",
                        "R",
                        "在预览态进入裁切拉直模式；裁切态按 R 或 Enter 确认应用，Esc 取消",
                        &["裁切", "拉直", "构图", "crop", "R", "Enter"],
                    ),
                    shortcut_item(
                        "曝光微调（±0.3 EV / ±0.9 EV）",
                        "[ / ] / Shift+[ / Shift+]",
                        "[ / ] 单档微调 ±0.3 EV，按住 Shift 加速三档 ±0.9 EV",
                        &["曝光", "微调", "调色", "exposure", "[", "]"],
                    ),
                    shortcut_item(
                        "复制 / 粘贴调整参数",
                        "Ctrl+Shift+C / Ctrl+Shift+V",
                        "复制当前照片的非破坏性调色参数并批量粘贴至其他所选照片",
                        &["调色", "复制", "粘贴", "参数", "adjustments", "Ctrl+Shift+C", "Ctrl+Shift+V"],
                    ),
                    shortcut_item(
                        "构图参考线切换 / 翻转方向",
                        "O / Shift+O",
                        "裁切态按 O 循环构图辅助线，Shift+O 翻转黄金螺旋/对角线方向",
                        &["裁切", "参考线", "三分法", "黄金分割", "crop", "O", "Shift+O"],
                    ),
                    shortcut_item(
                        "翻转横竖构图 / 锁定宽高比",
                        "X / A",
                        "裁切态按 X 切换横幅/竖幅裁切框，按 A 切换宽高比锁定",
                        &["裁切", "横竖", "宽高比", "锁定", "crop", "X", "A"],
                    ),
                    shortcut_item(
                        "参考线显隐 / 重置裁切",
                        "H / Ctrl+Alt+R",
                        "裁切态按 H 循环参考线显隐策略（始终 / 自动 / 隐藏），Ctrl+Alt+R 重置裁切框",
                        &["裁切", "参考线", "重置", "crop", "H", "Ctrl+Alt+R"],
                    ),
                ]),
        )
        .group(
            SettingGroup::new()
                .title("选择、面板与全局快捷键")
                .description("命令面板、插件管理、侧栏/底栏切换与文件操作")
                .items(global_items),
        )
        .group(
            SettingGroup::new()
                .title("导入工作区（ImportDialog / ImportGrid）")
                .description("导入窗口独立键盘上下文，支持全键盘审阅、连选与四层 Esc 退出")
                .items(vec![
                    shortcut_item(
                        "定位照片（网格 / 预览）",
                        "← / → / ↑ / ↓ / Home / End",
                        "在导入网格或单张预览中移动焦点照片，Home / End 跳转首尾",
                        &["导入", "方向键", "导航", "定位", "import", "left", "right", "up", "down"],
                    ),
                    shortcut_item(
                        "区间连选",
                        "Shift + 方向键 / Shift + 点击",
                        "从锚点位置连续勾选到目标照片（或点击复选角标批量勾选区间）",
                        &["导入", "连选", "多选", "区间", "import", "Shift"],
                    ),
                    shortcut_item(
                        "切换当前项勾选",
                        "Space",
                        "勾选或取消勾选当前聚焦的照片组（含配对 RAW 与 XMP）",
                        &["导入", "勾选", "空格", "import", "space"],
                    ),
                    shortcut_item(
                        "切换单张高清预览",
                        "Enter / G / 双击",
                        "在导入网格与单张高清预览之间切换，支持原比例适配与预取下一张",
                        &["导入", "预览", "单张", "双击", "import", "Enter", "G"],
                    ),
                    shortcut_item(
                        "全选 / 清空 / 反选",
                        "Ctrl+A / Ctrl+D / Ctrl+I",
                        "对当前筛选结果执行全选、清空或反选（仅影响可见照片）",
                        &["导入", "全选", "清空", "反选", "import", "Ctrl+A", "Ctrl+D", "Ctrl+I"],
                    ),
                    shortcut_item(
                        "执行导入 / 确认移动",
                        "Ctrl+Enter",
                        "按当前模式提交导入（移动模式先进入安全确认条，再按确认）",
                        &["导入", "提交", "开始", "执行", "import", "Ctrl+Enter"],
                    ),
                    shortcut_item(
                        "四层渐进退出",
                        "Esc",
                        "依次执行：输入框失焦回网格 / 取消移动确认 / 退出单张预览 / 取消导入或关闭窗口",
                        &["导入", "退出", "取消", "返回", "import", "Esc"],
                    ),
                ]),
        );

    if has_any_recognition {
        page.group(
            SettingGroup::new()
                .title("主体校核台（SubjectReview）")
                .description("校核面板聚焦时启用独立键位上下文，数字键不修改照片星级")
                .items(vec![
                    shortcut_item(
                        "打开主体校核",
                        "Shift+R",
                        "打开或聚焦右侧主体校核面板",
                        &["校核", "主体", "复核", "review", "Shift+R"],
                    ),
                    shortcut_item(
                        "切换主体",
                        "← / →",
                        "在校核台内切换上一只或下一只主体",
                        &[
                            "校核",
                            "主体",
                            "切换",
                            "上一只",
                            "下一只",
                            "subject",
                            "left",
                            "right",
                        ],
                    ),
                    shortcut_item(
                        "选定 Top-5 候选",
                        "1–5",
                        "直接改判为对应候选物种并标为已确认",
                        &["校核", "候选", "改判", "top5", "1", "2", "3", "4", "5"],
                    ),
                    shortcut_item(
                        "确认当前主体",
                        "Enter",
                        "标为已确认并跳至下一只待复核主体",
                        &["校核", "确认", "verified", "Enter"],
                    ),
                    shortcut_item(
                        "删除当前主体",
                        "Delete / Backspace",
                        "删除误检主体（确认后支持 Ctrl+Z 撤销）",
                        &["校核", "删除", "误检", "Delete", "Backspace"],
                    ),
                    shortcut_item(
                        "名录搜索手定",
                        "/",
                        "打开名录搜索，按中文名或学名手动指定物种",
                        &["校核", "名录", "搜索", "手定", "catalog", "/"],
                    ),
                    shortcut_item(
                        "复核队列翻页",
                        "N / P",
                        "跳至复核队列下一张或上一张照片",
                        &["校核", "复核队列", "下一张", "上一张", "N", "P"],
                    ),
                    shortcut_item(
                        "退出校核台焦点",
                        "Esc",
                        "退出校核台焦点并返回照片浏览态",
                        &["校核", "退出", "返回", "Esc"],
                    ),
                ]),
        )
    } else {
        page
    }
}

fn shortcut_item(
    title: &'static str,
    key: &'static str,
    description: &'static str,
    keywords: &[&'static str],
) -> SettingItem {
    SettingItem::new(
        title,
        SettingField::render(move |_options, _window, cx| {
            div()
                .px_2()
                .py_0p5()
                .rounded(cx.theme().radius)
                .bg(cx.theme().tab_bar)
                .border(BORDER_WIDTH)
                .border_color(cx.theme().border)
                .font_family(cx.theme().mono_font_family.clone())
                .text_xs()
                .font_semibold()
                .text_color(cx.theme().foreground)
                .child(key)
        }),
    )
    .description(description)
    .keywords(keywords.iter().copied())
}

// ─────────────────────────────────────────────────────────────────────────────
// 页面 4：关于与诊断
// ─────────────────────────────────────────────────────────────────────────────

fn build_about_page() -> SettingPage {
    SettingPage::new("关于与诊断")
        .icon(Icon::new(IconName::Info))
        .description("Pitta 应用版本、架构设计与系统诊断日志")
        .resettable(false)
        .group(
            SettingGroup::new().item(SettingItem::render(|_options, _window, cx| {
                h_flex()
                    .w_full()
                    .p_4()
                    .gap_4()
                    .items_center()
                    .child(
                        Icon::new(IconName::Frame)
                            .size(px(36.))
                            .text_color(cx.theme().primary),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                h_flex()
                                    .items_baseline()
                                    .gap_2()
                                    .child(
                                        div()
                                            .font_bold()
                                            .text_lg()
                                            .text_color(cx.theme().foreground)
                                            .child("Pitta"),
                                    )
                                    .child(
                                        Tag::primary()
                                            .small()
                                            .child(format!("v{}", env!("CARGO_PKG_VERSION"))),
                                    ),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(
                                        "高性能照片快速筛选与 AI 智能识别工具（基于 GPUI 原生架构）",
                                    ),
                            ),
                    )
                    .into_any_element()
            })),
        )
        .group(
            SettingGroup::new()
                .title("核心架构与技术栈")
                .description("纯 Rust 原生高性能技术选型")
                .items(vec![
                    SettingItem::new(
                        "界面系统",
                        SettingField::render(|_options, _window, _cx| {
                            Tag::secondary().small().child("GPUI (Zed) + gpui-kit")
                        }),
                    )
                    .description("基于 GPU 硬件加速的声明式原生渲染管道，高刷低延迟，丝滑流畅")
                    .keywords(["GPUI", "Zed", "渲染", "GPU", "界面"]),

                    SettingItem::new(
                        "核心文件引擎",
                        SettingField::render(|_options, _window, _cx| {
                            Tag::secondary().small().child("photo-engine (全同步)")
                        }),
                    )
                    .description("多线程并行扫描、磁盘紧凑缓存、SQLite 文件夹元数据索引与安全回收站")
                    .keywords(["photo-engine", "引擎", "SQLite", "缓存"]),

                    SettingItem::new(
                        "AI 物种识别管线",
                        SettingField::render(|_options, _window, _cx| {
                            Tag::secondary().small().child("YOLO26 + ONNX Runtime")
                        }),
                    )
                    .description("主体检测 + BioCLIP 全物种零样本分类 + 名录补充")
                    .keywords(["ONNX", "YOLO", "AI", "识别", "模型"]),

                    SettingItem::new(
                        "RAW 与元数据后端",
                        SettingField::render(|_options, _window, _cx| {
                            Tag::secondary().small().child("ExifTool + FlashRaw")
                        }),
                    )
                    .description("ExifTool -stay_open 进程池提取完整 EXIF/对焦点；FlashRaw 纯 Rust 解码 RAW 并兜底基础元数据")
                    .keywords(["ExifTool", "FlashRaw", "RAW", "EXIF", "元数据"]),
                ]),
        )
        .group(
            SettingGroup::new()
                .title("系统诊断与日志")
                .description("本地运行日志排查与问题追踪")
                .items(vec![
                    SettingItem::new(
                        "日志存储目录",
                        SettingField::render(|_options, _window, cx| {
                            let path = crate::logging::log_dir();
                            div()
                                .text_xs()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_color(cx.theme().muted_foreground)
                                .child(path.display().to_string())
                        }),
                    )
                    .layout(Axis::Vertical)
                    .description("系统自动滚动日切，保留最近 14 天日志；可通过 PHOTO_LOG_LEVEL 环境变量调整详细级别")
                    .keywords(["日志", "log", "目录", "排错", "诊断"]),

                    SettingItem::render(|options, _window, _cx| {
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_sm()
                                    .child("快捷查看日志排查问题"),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("open-log-dir")
                                            .secondary()
                                            .with_size(options.size())
                                            .icon(IconName::FolderOpen)
                                            .label("打开日志目录")
                                            .on_click(|_, _, cx| {
                                                let dir = crate::logging::log_dir().clone();
                                                cx.background_executor()
                                                    .spawn(async move {
                                                        let _ = open::that(&dir);
                                                    })
                                                    .detach();
                                            }),
                                    )
                                    .child(
                                        Button::new("open-log-file")
                                            .secondary()
                                            .with_size(options.size())
                                            .icon(IconName::ExternalLink)
                                            .label("查看今日日志")
                                            .on_click(|_, _, cx| {
                                                let file = crate::logging::today_log_file();
                                                cx.background_executor()
                                                    .spawn(async move {
                                                        let _ = open::that(&file);
                                                    })
                                                    .detach();
                                            }),
                                    ),
                            )
                            .into_any_element()
                    })
                    .keywords(["打开日志", "日志文件", "today log", "log file"]),
                ]),
        )
}

/// 根据已安装且满足 `visible_when` 条件的插件 `ui.settings_page` 绑定生成设置二级页面。
fn build_plugin_settings_pages(app: &Entity<AppState>, state: &AppState) -> Vec<SettingPage> {
    let caps = state.plugin_manager.capabilities();
    let mut bindings = caps
        .bindings_for(photo_plugin::ExtensionPointId::UiSettingsPage)
        .into_iter()
        .filter(|b| state.evaluate_visible_when(b.decl.visible_when(), false))
        .collect::<Vec<_>>();
    bindings.sort_by(|a, b| {
        let sa = a
            .decl
            .get_str("slot_id")
            .or_else(|| a.decl.get_str("page_id"))
            .unwrap_or(&a.plugin_id);
        let sb = b
            .decl
            .get_str("slot_id")
            .or_else(|| b.decl.get_str("page_id"))
            .unwrap_or(&b.plugin_id);
        a.decl
            .order()
            .cmp(&b.decl.order())
            .then_with(|| {
                b.decl
                    .priority
                    .unwrap_or(0)
                    .cmp(&a.decl.priority.unwrap_or(0))
            })
            .then_with(|| a.plugin_id.cmp(&b.plugin_id))
            .then_with(|| sa.cmp(sb))
    });

    bindings
        .into_iter()
        .map(|b| {
            let pid = b.plugin_id.clone();
            let sid = b
                .decl
                .get_str("slot_id")
                .or_else(|| b.decl.get_str("page_id"))
                .unwrap_or(&b.plugin_id)
                .to_string();
            let title = b
                .decl
                .get_str("title")
                .or_else(|| b.decl.get_str("label"))
                .unwrap_or(&b.plugin_name)
                .to_string();
            let description = b
                .decl
                .get_str("description")
                .unwrap_or("")
                .trim()
                .to_string();
            let icon = crate::views::plugin_ui::map_plugin_icon(b.decl.get_str("icon"));
            let driver = b.decl.driver.clone();

            let mut page = SettingPage::new(title)
                .icon(Icon::new(icon))
                .resettable(false);
            if !description.is_empty() {
                page = page.description(description);
            }

            let app_c = app.clone();
            let pid_c = pid.clone();
            let sid_c = sid.clone();
            page.group(SettingGroup::new().items(vec![SettingItem::render(
                move |_options, window, cx| {
                    let pid_render = pid_c.clone();
                    let sid_render = sid_c.clone();
                    let driver_render = driver.clone();
                    let inner = app_c.update(cx, |state, cx| {
                        let schema = state
                            .plugin_manager
                            .registry
                            .get(&pid_render)
                            .map(|p| p.manifest.settings_schema.clone())
                            .unwrap_or_default();
                        let use_schema = driver_render.as_deref() == Some("declarative_schema")
                            || (!matches!(
                                driver_render.as_deref(),
                                Some("process" | "declarative_ui")
                            ) && !schema.is_empty());
                        if use_schema {
                            crate::views::plugin_ui::ensure_plugin_settings_inputs(
                                &pid_render,
                                &schema,
                                state,
                                window,
                                cx,
                            );
                            crate::views::plugin_ui::render_plugin_settings_form(
                                &pid_render,
                                &schema,
                                state,
                                cx,
                            )
                        } else {
                            crate::views::plugin_ui::render_plugin_slot_inspector(
                                &pid_render,
                                &sid_render,
                                state,
                                window,
                                cx,
                            )
                        }
                    });
                    div()
                        .id(SharedString::from(format!(
                            "settings-plugin-page-{pid_c}-{sid_c}"
                        )))
                        .w_full()
                        .child(inner)
                        .into_any_element()
                },
            )]))
        })
        .collect()
}
