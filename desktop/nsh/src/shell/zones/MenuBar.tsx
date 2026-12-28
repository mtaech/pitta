// 顶部桌面菜单栏：纯通用宿主菜单（文件 / 视图 / 工具）+ 插件动态新建顶层菜单与按锚点插入菜单项。
import { effect, signal, Text, token, View } from "nsh";
import { Popover, Separator } from "nsh-longbridge";
import { Icon } from "../../kit";
import { floatingShadow, HAIRLINE, RADIUS } from "../../kit/tokens";
import { openDirectoryFlow, rescanDirectory } from "../keymap/handlers";
import { formatShortcutForPlatform } from "../platform";
import {
  BUILTIN_MENU_IDS,
  extensionRegistry,
  registeredPanelsByKind,
  resolveMenuEntries,
  resolveTopLevelMenus,
  type BuiltinMenuId,
  type ConditionContext,
  type ResolvedMenuEntry,
  type TopLevelMenuSpec,
} from "../plugins";
import { SHELL_SIZE, textStyle } from "../style";
import { shellUi, toggleGridBirdCrop, type ShellView, type Snapshot } from "../state";
import { dispatchState } from "./commands";

const CORE_CENTER_SLOTS = new Set(["grid", "preview", "slideshow", "plugins"]);

const BUILTIN_TOP_MENU_LABELS: Record<BuiltinMenuId, string> = {
  file: "文件",
  view: "视图",
  tools: "工具",
};

const BUILTIN_TOP_MENUS: readonly TopLevelMenuSpec[] = BUILTIN_MENU_IDS.map((id) => ({
  id,
  label: BUILTIN_TOP_MENU_LABELS[id],
  isBuiltin: true,
}));

function viewIdForSlot(slotId: string): ShellView {
  if (slotId === "species_atlas") return "species";
  return slotId;
}

function iconForCenterSlot(slotId: string): string {
  switch (slotId) {
    case "species":
    case "species_atlas":
      return "book";
    case "map":
      return "map";
    case "ebird":
      return "globe";
    case "birdreport":
      return "clipboardList";
    case "plugins":
      return "puzzle";
    default:
      return "puzzle";
  }
}

/** 菜单下拉条目：左侧图标或勾选态 + 中文短名 + 右侧快捷键提示。 */
function MenuRow(props: {
  testID: string;
  label: string;
  icon?: string;
  checked?: boolean;
  disabled?: boolean;
  shortcut?: string;
  onPress: () => void;
}) {
  const disabled = () => props.disabled === true;
  const checked = () => props.checked === true;
  const shortcutText = () => (props.shortcut ? formatShortcutForPlatform(props.shortcut) : "");
  return (
    <View
      testID={props.testID}
      accessible
      role="menuitem"
      accessibilityLabel={props.label}
      accessibilityState={{ selected: checked(), disabled: disabled() }}
      focusable={!disabled()}
      onPress={() => {
        if (!disabled()) props.onPress();
      }}
      style={{
        height: 26,
        paddingHorizontal: 8,
        borderRadius: RADIUS.inner,
        flexDirection: "row",
        alignItems: "center",
        gap: 8,
        opacity: disabled() ? 0.45 : 1,
        backgroundColor: "transparent",
      }}
      hoverStyle={disabled() ? undefined : { backgroundColor: token("accent") }}
    >
      <View style={{ width: 14, height: 14, alignItems: "center", justifyContent: "center" }}>
        <If when={checked()}>
          {() => <Icon name="check" size={12} color={token("primary")} />}
        </If>
        <If when={!checked() && typeof props.icon === "string" && props.icon.length > 0}>
          {() => <Icon name={props.icon ?? ""} size={13} color={token("muted-foreground")} />}
        </If>
      </View>
      <Text
        style={[
          { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" },
          textStyle("caption", disabled() ? "muted-foreground" : "foreground", checked() ? "600" : "400"),
        ]}
      >
        {props.label}
      </Text>
      <If when={shortcutText().length > 0}>
        <Text style={[{ flexShrink: 0 }, textStyle("caption", "muted-foreground")]}>{shortcutText()}</Text>
      </If>
    </View>
  );
}

/** 顶层菜单按钮：纯文字紧凑按钮，展开或悬停时高亮。 */
function MenuTrigger(props: { testID: string; label: string; open: boolean }) {
  return (
    <View
      testID={props.testID}
      accessible
      role="menuitem"
      accessibilityLabel={props.label}
      accessibilityState={{ expanded: props.open }}
      focusable
      style={{
        height: 22,
        paddingHorizontal: 8,
        borderRadius: RADIUS.inner,
        alignItems: "center",
        justifyContent: "center",
        backgroundColor: props.open ? token("accent") : "transparent",
      }}
      hoverStyle={{ backgroundColor: token("accent") }}
    >
      <Text style={textStyle("caption", "foreground", props.open ? "600" : "400")}>
        {props.label}
      </Text>
    </View>
  );
}

type MenuDisplayNode =
  | { kind: "separator"; key: string }
  | { kind: "item"; key: string; entry: ResolvedMenuEntry };

/** 将已解析的菜单条目流规整为去重分割线 + 条目序列（不出现首尾或连续重复分割线）。 */
function buildDisplayNodes(entries: readonly ResolvedMenuEntry[]): MenuDisplayNode[] {
  const nodes: MenuDisplayNode[] = [];
  let sepIdx = 0;
  const pushSep = () => {
    if (nodes.length === 0) return;
    if (nodes[nodes.length - 1].kind === "separator") return;
    nodes.push({ kind: "separator", key: "sep-" + String(sepIdx++) });
  };
  for (const entry of entries) {
    if (entry.separatorBefore) pushSep();
    nodes.push({ kind: "item", key: "item-" + entry.id, entry });
    if (entry.separatorAfter) pushSep();
  }
  while (nodes.length > 0 && nodes[nodes.length - 1].kind === "separator") {
    nodes.pop();
  }
  return nodes;
}

const POPOVER_STYLE = () => ({
  width: 276,
  padding: 6,
  borderRadius: RADIUS.outer,
  backgroundColor: token("popover"),
  borderWidth: HAIRLINE,
  borderStyle: "solid" as const,
  borderColor: token("border"),
  boxShadow: floatingShadow(),
});

export type MenuBarProps = {
  snapshot: Snapshot;
  view: ShellView;
  leftOpen: boolean;
  rightOpen: boolean;
  bottomOpen: boolean;
  onSelectView: (view: ShellView) => void;
  onToggleLeft: () => void;
  onToggleRight: () => void;
  onToggleBottom: () => void;
  onOpenReview?: () => void;
  onOpenCommandPalette: () => void;
  onOpenTaskCenter: () => void;
  onRefresh?: () => void;
};

/** 28px 桌面顶部菜单栏：宿主仅内置 文件 / 视图 / 工具，其余菜单由已启用插件动态注册。 */
export function MenuBar(props: MenuBarProps) {
  const openMenu = signal<string | null>(null);

  let lastCloseReq = shellUi.closePopoversRequest();
  effect(() => {
    const req = shellUi.closePopoversRequest();
    const paletteOpen = shellUi.commandPaletteOpen();
    if (paletteOpen || req !== lastCloseReq) {
      lastCloseReq = req;
      if (openMenu() != null) openMenu.set(null);
    }
  });

  const closeMenu = () => openMenu.set(null);
  const runAndClose = (fn: () => void) => {
    closeMenu();
    fn();
  };
  const onOpenChange = (id: string) => (e: { open: boolean }) => {
    if (e.open) openMenu.set(id);
    else if (openMenu() === id) openMenu.set(null);
  };

  const hasDir = () => typeof props.snapshot.currentDir === "string" && props.snapshot.currentDir.length > 0;
  const hasSelection = () => props.snapshot.selected > 0;
  const previewDisabled = () => props.snapshot.items === 0;

  const conditionCtx = (): ConditionContext => {
    const reg = extensionRegistry();
    const activeIds = new Set<string>();
    for (const p of reg.panels) activeIds.add(p.pluginId);
    for (const a of reg.actions) activeIds.add(a.pluginId);
    for (const m of reg.menus) activeIds.add(m.pluginId);
    for (const it of reg.menuItems) activeIds.add(it.pluginId);
    return {
      hasSelection: hasSelection(),
      writableDir: hasDir() && props.snapshot.removableDir !== true,
      extensions: Array.from(activeIds),
    };
  };

  const registeredCenterViews = () =>
    registeredPanelsByKind("center_view").filter((p) => !CORE_CENTER_SLOTS.has(p.slotId));

  const builtinItemsFor = (menuId: string): ResolvedMenuEntry[] => {
    if (menuId === "file") {
      return [
        {
          id: "menu-file-open",
          testID: "menu-file-open",
          icon: "folder",
          label: "打开目录",
          shortcut: "Ctrl+O",
          run: () => void openDirectoryFlow(),
        },
        {
          id: "header-import",
          testID: "header-import",
          icon: "download",
          label: "导入照片",
          run: () => dispatchState({ kind: "OpenDialog", dialog: { kind: "import" } }),
        },
        {
          id: "menu-file-export",
          testID: "menu-file-export",
          icon: "upload",
          label: "导出照片",
          shortcut: "Ctrl+E",
          run: () => dispatchState({ kind: "OpenDialog", dialog: { kind: "export" } }),
        },
        {
          id: "menu-file-refresh",
          testID: "menu-file-refresh",
          icon: "refresh",
          label: "刷新目录",
          shortcut: "F5",
          separatorBefore: true,
          disabled: !hasDir(),
          run: () => (props.onRefresh ? props.onRefresh() : rescanDirectory()),
        },
        {
          id: "rail-settings",
          testID: "rail-settings",
          icon: "settings",
          label: "设置",
          shortcut: "Ctrl+,",
          separatorBefore: true,
          run: () => dispatchState({ kind: "OpenDialog", dialog: { kind: "settings" } }),
        },
      ];
    }

    if (menuId === "view") {
      const items: ResolvedMenuEntry[] = [
        {
          id: "menu-view-grid",
          testID: "menu-view-grid",
          icon: "grid",
          label: "图库",
          checked: props.view === "grid",
          run: () => props.onSelectView("grid"),
        },
        {
          id: "menu-view-preview",
          testID: "menu-view-preview",
          icon: "image",
          label: "预览",
          checked: props.view === "preview",
          disabled: previewDisabled(),
          run: () => props.onSelectView("preview"),
        },
      ];
      for (const p of registeredCenterViews()) {
        const targetView = viewIdForSlot(p.slotId);
        items.push({
          id: "menu-view-" + targetView,
          testID: "menu-view-" + targetView,
          icon: iconForCenterSlot(p.slotId),
          label: p.title,
          checked: props.view === targetView || props.view === p.slotId,
          run: () => props.onSelectView(targetView),
        });
      }
      items.push(
        {
          id: "menu-view-bird-crop",
          testID: "menu-view-bird-crop",
          icon: "scan",
          label: "主体裁切视图",
          shortcut: "Z",
          separatorBefore: true,
          checked: shellUi.gridBirdCrop(),
          run: () => toggleGridBirdCrop(),
        },
        {
          id: "menu-view-left-dock",
          testID: "menu-view-left-dock",
          icon: "panelLeft",
          label: "左侧栏",
          shortcut: "Ctrl+[",
          separatorBefore: true,
          checked: props.leftOpen,
          run: () => props.onToggleLeft(),
        },
        {
          id: "menu-view-right-dock",
          testID: "menu-view-right-dock",
          icon: "panelRight",
          label: "右侧栏",
          shortcut: "Ctrl+]",
          checked: props.rightOpen,
          run: () => props.onToggleRight(),
        },
        {
          id: "menu-view-bottom-dock",
          testID: "menu-view-bottom-dock",
          icon: "panelBottom",
          label: "底部任务日志",
          shortcut: "Ctrl+J",
          checked: props.bottomOpen,
          run: () => props.onToggleBottom(),
        },
      );
      return items;
    }

    if (menuId === "tools") {
      return [
        {
          id: "rail-view-plugins",
          testID: "rail-view-plugins",
          icon: "puzzle",
          label: "插件中心",
          shortcut: "Ctrl+Shift+X",
          checked: props.view === "plugins",
          run: () => props.onSelectView("plugins"),
        },
        {
          id: "header-command-palette",
          testID: "header-command-palette",
          icon: "search",
          label: "命令面板",
          shortcut: "Ctrl+K",
          separatorBefore: true,
          run: () => props.onOpenCommandPalette(),
        },
        {
          id: "menu-tools-tasks",
          testID: "menu-tools-tasks",
          icon: "terminal",
          label: "任务中心",
          shortcut: "Ctrl+Shift+T",
          run: () => props.onOpenTaskCenter(),
        },
      ];
    }

    return [];
  };

  const topMenus = () => resolveTopLevelMenus(BUILTIN_TOP_MENUS, conditionCtx());

  return (
    <View
      testID="menu-bar"
      role="menubar"
      accessibilityLabel="主菜单栏"
      style={{
        height: SHELL_SIZE.menuBar,
        flexDirection: "row",
        alignItems: "center",
        gap: 2,
        paddingHorizontal: 8,
        backgroundColor: token("pitta-title-bar"),
        borderBottomWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("border"),
      }}
    >
      <Each of={topMenus()} key={(m) => m.id}>
        {(menu) => {
          const menuId = () => menu().id;
          const isOpen = () => openMenu() === menuId();
          const nodes = () => buildDisplayNodes(resolveMenuEntries(menuId(), builtinItemsFor(menuId()), conditionCtx()));
          return (
            <Popover
              open={isOpen()}
              onOpenChange={onOpenChange(menuId())}
              placement="bottom"
              align="start"
              closeOnEscape
              closeOnPressOutside
              style={POPOVER_STYLE()}
              trigger={<MenuTrigger testID={"menu-" + menuId()} label={menu().label} open={isOpen()} />}
            >
              <View testID={"menu-" + menuId() + "-popover"} style={{ flexDirection: "column", gap: 2 }}>
                <If when={nodes().length === 0}>
                  {() => (
                    <View style={{ height: 26, paddingHorizontal: 8, justifyContent: "center" }}>
                      <Text style={textStyle("caption", "muted-foreground")}>{"暂无可用项"}</Text>
                    </View>
                  )}
                </If>
                <Each of={nodes()} key={(n) => n.key}>
                  {(node) => {
                    const cur = () => node();
                    return (
                      <View>
                        <If when={cur().kind === "separator"}>
                          {() => (
                            <Separator
                              testID={"menu-" + menuId() + "-" + cur().key}
                              style={{ height: HAIRLINE, marginVertical: 4, backgroundColor: token("border") }}
                            />
                          )}
                        </If>
                        <If when={cur().kind === "item"}>
                          {() => {
                            const item = (cur() as { kind: "item"; key: string; entry: ResolvedMenuEntry }).entry;
                            return (
                              <MenuRow
                                testID={item.testID ?? ("menu-item-" + item.id)}
                                icon={item.icon}
                                label={item.label}
                                shortcut={item.shortcut}
                                checked={item.checked}
                                disabled={item.disabled}
                                onPress={() => runAndClose(() => item.run())}
                              />
                            );
                          }}
                        </If>
                      </View>
                    );
                  }}
                </Each>
              </View>
            </Popover>
          );
        }}
      </Each>
    </View>
  );
}
