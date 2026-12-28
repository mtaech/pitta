// 三栏专业摄影壳体：顶栏、三栏停靠工作区、状态栏与浮层。
// 状态快照来自 StateApi，事件通过 subscribe 刷新；方向键/命令键由 App 绑定。
import { signal, Text, token, View, type PressEvent } from "nsh";
import { DockArea } from "nsh/base";
import type { DockAreaLayout, DockInfo, DockPanel, DockTab } from "nsh/base";
import { Popover } from "nsh-longbridge";
import { Window } from "nsh/desktop";
import { TaskApi } from "pitta-native";
import { Icon, IconButton } from "../kit";
import { floatingShadow, HAIRLINE, RADIUS } from "../kit/tokens";
import { textStyle } from "./style";
import type { ActionName } from "./keymap";
import {
  CENTER_VIEW_KEY,
  isDockOpen,
  layoutFromPrefs,
  RIGHT_PANELS,
  shellUi,
  withDockOpen,
  type LeftPanel,
  type RightPanel,
  type ShellLayoutPrefs,
  type ShellView,
  type Snapshot,
  type ViewMode,
} from "./state";
import {
  CommandPalette,
  ContextMenu,
  Header,
  MenuBar,
  StatusBar,
  TaskCenter,
  TitleBar,
} from "./zones";
import { dispatchState } from "./zones/commands";
import { clearGridSelectionFromBackground } from "./views/GridView";
import { DockPanelContent } from "./panels";
import { findRegisteredPanel, registeredPanelsByKind } from "./plugins";

type ShellProps = {
  snapshot: Snapshot;
  viewMode: ViewMode;
  shellView: ShellView;
  leftOpen: boolean;
  rightOpen: boolean;
  bottomOpen: boolean;
  layout: DockAreaLayout;
  activeExtraRightPanel?: string | null;
  onLayoutChange: (next: DockAreaLayout) => void;
  onSelectView: (view: ShellView) => void;
  onToggleLeft: () => void;
  onToggleRight: () => void;
  onToggleBottom: () => void;
  onSelectRightPanel: (panel: RightPanel) => void;
  onSelectExtraRightPanel?: (slotId: string) => void;
  onExtraRightPanelChange?: (slotId: string | null) => void;
  onSelectLeftPanel?: (panel: LeftPanel) => void;
  onRequestClose?: () => void;
  onOpenTaskCenter: () => void;
  onOpenCommandPalette: () => void;
  onCloseTaskCenter: () => void;
  onCloseCommandPalette: () => void;
  onRunCommand?: (name: ActionName, shortcut: string) => void;
  onRunContextMenuItem?: (id: string) => void;
  onCloseContextMenu?: () => void;
};

function panelKeyOf(view: ShellView): string {
  if (view === "grid" || view === "") return CENTER_VIEW_KEY;
  if (view === "species_atlas") return "species";
  return view;
}

const LEFT_PANEL_IDS = ["left-explorer", "left-batch"];
const PREVIEW_ONLY_RIGHT_PANELS: ReadonlySet<RightPanel> = new Set(["adjust", "denoise", "save"]);
const BUILTIN_RIGHT_SLOTS = new Set(["info", "adjust", "denoise", "review", "save", "subject_review"]);

/** 调整、降噪、保存仅在预览视图（preview）生效。 */
export function isPreviewOnlyRightPanel(panel: RightPanel): boolean {
  return PREVIEW_ONLY_RIGHT_PANELS.has(panel);
}

/** 按当前主视图返回右侧栏可见页签：预览显示全部 5 页签，图库与其它视图仅保留「信息」「校核」。 */
export function visibleRightPanelsForView(view: ShellView): { id: RightPanel; label: string }[] {
  if (view === "preview") return RIGHT_PANELS;
  return RIGHT_PANELS.filter((p) => !PREVIEW_ONLY_RIGHT_PANELS.has(p.id));
}

/** 非照片浏览/修图视图（名录、足迹地图、快速识图、插件中心、幻灯片等）默认收起左右侧栏。 */
export function shouldCollapseSideDocksForView(view: ShellView): boolean {
  return view !== "grid" && view !== "preview";
}

const RIGHT_PANEL_ICONS: Record<RightPanel, string> = {
  info: "info",
  adjust: "sliders",
  denoise: "sparkles",
  review: "scan",
  save: "save",
};

function extraRightPanelList() {
  return registeredPanelsByKind("tool_window").filter(
    (p) => (p.placement ?? "right") === "right" && !BUILTIN_RIGHT_SLOTS.has(p.slotId),
  );
}

/** 面板标签标题。 */
const PANEL_TITLES: Record<string, string> = {
  "left-explorer": "资源",
  "left-batch": "批处理",
  info: "信息",
  adjust: "调整",
  denoise: "降噪",
  review: "校核",
  save: "保存",
  console: "任务",
  grid: "图库",
  preview: "预览",
  slideshow: "幻灯片",
  quick_identify: "快速识图",
  species: "名录",
  species_atlas: "名录",
  map: "足迹地图",
  ebird: "eBird",
  birdreport: "观鸟记录",
  plugins: "插件中心",
};

function panelTitleOf(id: string): string {
  const known = PANEL_TITLES[id];
  if (known) return known;
  const center = findRegisteredPanel(id, "center_view");
  if (center) return center.title;
  const tool = findRegisteredPanel(id, "tool_window");
  if (tool) return tool.title;
  return id;
}

/** 让左、右停靠区的活动标签跟随当前视图的可见页签与工具轨选择。 */
function withActivePanels(
  layout: DockAreaLayout,
  shellView: ShellView,
  activeExtraRight?: string | null,
): DockAreaLayout {
  const visibleRightIds = visibleRightPanelsForView(shellView).map((p) => p.id);
  const extraIds = extraRightPanelList().map((p) => p.slotId);
  const allRightIds = [...visibleRightIds, ...extraIds];
  const leftIndex = Math.max(0, LEFT_PANEL_IDS.indexOf(shellUi.leftPanel()));
  const currentRight = shellUi.rightPanel();
  const fallbackRight = visibleRightIds.includes(currentRight) ? currentRight : "info";
  const rightTarget = activeExtraRight && allRightIds.includes(activeExtraRight) ? activeExtraRight : fallbackRight;
  const rightIndex = Math.max(0, allRightIds.indexOf(rightTarget));
  return {
    ...layout,
    left: layout.left ? { ...layout.left, layout: { type: "tabs", panels: LEFT_PANEL_IDS, activeIndex: leftIndex } } : layout.left,
    right: layout.right ? { ...layout.right, layout: { type: "tabs", panels: allRightIds, activeIndex: rightIndex } } : layout.right,
  };
}

/** 停靠区标签变化时，同步活动轨与工具轨的选择（含扩展右栏面板）。 */
function syncActivePanels(layout: DockAreaLayout, onExtraRightPanelChange?: (slotId: string | null) => void) {
  const left = layout.left?.layout;
  if (left != null && left.type === "tabs") {
    const id = left.panels[left.activeIndex ?? 0];
    if (id === "left-explorer" || id === "left-batch") shellUi.leftPanel.set(id);
  }
  const right = layout.right?.layout;
  if (right != null && right.type === "tabs") {
    const id = right.panels[right.activeIndex ?? 0];
    if (id === "info" || id === "adjust" || id === "denoise" || id === "review" || id === "save") {
      if (id === "review") {
        if (!shellUi.subjectReviewFocus()) {
          shellUi.subjectReviewFocus.set(true);
        }
        dispatchState({ kind: "SetShowBbox", enabled: true });
      } else if (shellUi.subjectReviewFocus()) {
        shellUi.subjectReviewFocus.set(false);
        shellUi.reviewInlineSearchOpen.set(false);
        shellUi.reviewClusterSpecies.set(null);
        shellUi.reviewCheckedIndices.set([]);
        shellUi.reviewGroupFocusMode.set(false);
      }
      shellUi.rightPanel.set(id);
      onExtraRightPanelChange?.(null);
    } else if (typeof id === "string" && id.length > 0) {
      if (shellUi.subjectReviewFocus()) {
        shellUi.subjectReviewFocus.set(false);
        shellUi.reviewInlineSearchOpen.set(false);
        shellUi.reviewClusterSpecies.set(null);
        shellUi.reviewCheckedIndices.set([]);
        shellUi.reviewGroupFocusMode.set(false);
      }
      onExtraRightPanelChange?.(id);
    }
  }
}

/** 停靠区布局：中心标签随活动轨视图切换，保留既有左/右/底标签与扩展面板。 */
export function layoutForView(view: ShellView, prefs: ShellLayoutPrefs, base?: DockAreaLayout): DockAreaLayout {
  const next = base != null ? base : layoutFromPrefs(prefs);
  const key = panelKeyOf(view);
  const centerPanels = [key];
  const center = next.center.type === "tabs" ? { ...next.center, panels: centerPanels, activeIndex: 0 } : { type: "tabs" as const, panels: centerPanels, activeIndex: 0 };
  const visibleRightIds = visibleRightPanelsForView(view).map((p) => p.id);
  const extraIds = extraRightPanelList().map((p) => p.slotId);
  const allRightIds = [...visibleRightIds, ...extraIds];

  const leftActive = next.left?.layout?.type === "tabs" ? (next.left.layout.activeIndex ?? 0) : 0;
  const clampedLeftActive = Math.max(0, Math.min(LEFT_PANEL_IDS.length - 1, leftActive));

  const rightActive = next.right?.layout?.type === "tabs" ? (next.right.layout.activeIndex ?? 0) : 0;
  const clampedRightActive = Math.max(0, Math.min(allRightIds.length - 1, rightActive));

  const bottomPanels =
    next.bottom?.layout?.type === "tabs" && next.bottom.layout.panels.length > 0
      ? next.bottom.layout.panels
      : ["console"];
  const bottomActive = next.bottom?.layout?.type === "tabs" ? (next.bottom.layout.activeIndex ?? 0) : 0;
  const clampedBottomActive = Math.max(0, Math.min(bottomPanels.length - 1, bottomActive));

  const collapseSideDocks = shouldCollapseSideDocksForView(view);

  return {
    ...next,
    center,
    left: {
      layout: { type: "tabs", panels: LEFT_PANEL_IDS, activeIndex: clampedLeftActive },
      size: prefs.leftWidth,
      open: collapseSideDocks ? false : prefs.leftOpen,
      collapsible: true,
    },
    right: {
      layout: { type: "tabs", panels: allRightIds, activeIndex: clampedRightActive },
      size: prefs.rightWidth,
      open: collapseSideDocks ? false : prefs.rightOpen,
      collapsible: true,
    },
    bottom: {
      layout: { type: "tabs", panels: bottomPanels, activeIndex: clampedBottomActive },
      size: prefs.bottomHeight,
      open: prefs.bottomOpen,
      collapsible: true,
    },
  };
}

function callWindowAction(action: "minimize" | "maximize" | "close") {
  try {
    const win = Window.get("main");
    if (!win) return;
    if (action === "minimize") win.minimize();
    else if (action === "maximize") {
      const mode = win.state()?.mode;
      win.setMode(mode === "maximized" ? "normal" : "maximized");
    } else if (action === "close") {
      win.close();
    }
  } catch {
    // 平台或测试环境不支持时忽略
  }
}

/** 安全调用 TaskApi 目录历史导航（兼容缺少方法的测试 stub）。 */
function callTaskNavigation(method: "navigateBack" | "navigateUp") {
  try {
    const api = TaskApi as unknown as Record<string, unknown>;
    const fn = api[method];
    if (typeof fn === "function") fn();
  } catch {
    // 桥未就绪或 stub 缺失时忽略
  }
}

/** 关灯模式下的非画布外框透明度。 */
function chromeOpacityOf(mode: Snapshot["lightsOut"]): number {
  if (mode === "blackout") return 0.15;
  if (mode === "dim") return 0.45;
  return 1;
}

/** 关灯模式下的壳体背景 token。 */
function shellBackgroundOf(mode: Snapshot["lightsOut"]): string {
  if (mode === "blackout") return token("zone-a-blackout-bg");
  if (mode === "dim") return token("zone-a-dim-bg");
  return token("background");
}

/** 壳体根组件：所有分区都在 1366×768 与 1024×600 内排布，无横向滚动。 */
export function Shell(props: ShellProps) {
  const extraRightMenuOpen = signal(false);
  const chromeOpacity = () => chromeOpacityOf(props.snapshot.lightsOut);
  const canGoBack = () => props.snapshot.canGoBack === true;
  const canGoUp = () => props.snapshot.canGoUp === true;
  const deselectGridOnOutsidePress = (e?: PressEvent) => {
    if (props.shellView === "grid" && props.viewMode === "grid") {
      clearGridSelectionFromBackground(e);
    }
  };
  return (
    <View testID="shell" style={{ width: "100%", height: "100%", flex: 1, minWidth: 0, minHeight: 0, flexDirection: "column", backgroundColor: shellBackgroundOf(props.snapshot.lightsOut), overflow: "hidden" }}>
      <If when={props.snapshot.clientTitleBar === true}>
        <TitleBar
          title="Pitta"
          leftOpen={props.leftOpen}
          rightOpen={props.rightOpen}
          onToggleLeft={props.onToggleLeft}
          onToggleRight={props.onToggleRight}
          onToggleTitleBar={() => dispatchState({ kind: "SetClientTitleBar", enabled: false })}
          onMinimize={() => callWindowAction("minimize")}
          onMaximize={() => callWindowAction("maximize")}
          onClose={() => {
            if (typeof props.onRequestClose === "function") {
              props.onRequestClose();
            } else {
              callWindowAction("close");
            }
          }}
        />
      </If>
      <View
        testID="shell-chrome-top"
        focusable={false}
        onPress={deselectGridOnOutsidePress}
        style={{ flexShrink: 0, flexDirection: "column", opacity: chromeOpacity() }}
        hoverStyle={{ opacity: 1 }}
      >
        <MenuBar
          snapshot={props.snapshot}
          view={props.shellView}
          leftOpen={props.leftOpen}
          rightOpen={props.rightOpen}
          bottomOpen={props.bottomOpen}
          onSelectView={props.onSelectView}
          onToggleLeft={props.onToggleLeft}
          onToggleRight={props.onToggleRight}
          onToggleBottom={props.onToggleBottom}
          onOpenReview={() => {
            if (props.rightOpen && props.activeExtraRightPanel == null && shellUi.rightPanel() === "review") return;
            props.onSelectRightPanel("review");
          }}
          onOpenCommandPalette={props.onOpenCommandPalette}
          onOpenTaskCenter={props.onOpenTaskCenter}
        />
        <Header
          snapshot={props.snapshot}
          leftOpen={props.leftOpen}
          rightOpen={props.rightOpen}
          view={props.shellView}
          onSelectView={props.onSelectView}
          actions={{
            onToggleLeft: props.onToggleLeft,
            onBack: () => {
              if (canGoBack()) callTaskNavigation("navigateBack");
            },
            onUp: () => {
              if (canGoUp()) callTaskNavigation("navigateUp");
            },
            onOpenCommandPalette: props.onOpenCommandPalette,
            onToggleRight: props.onToggleRight,
          }}
        />
      </View>
      <View testID="shell-body" style={{ flex: 1, minHeight: 0, flexDirection: "row" }}>
        <View testID="shell-main" style={{ flex: 1, minWidth: 0, minHeight: 0, flexDirection: "column" }}>
          <View testID="dock-area" style={{ flex: 1, minHeight: 0, minWidth: 0, flexDirection: "column" }}>
            <DockArea
              style={{ flex: 1, minHeight: 0, minWidth: 0 }}
              locked={true}
              layout={withActivePanels(props.layout, props.shellView, props.activeExtraRightPanel)}
              onLayoutChange={(event) => {
                syncActivePanels(event.layout, props.onExtraRightPanelChange);
                shellUi.layout.set(event.layout);
                props.onLayoutChange(event.layout);
              }}
              panels={[
                { id: "left-explorer", closable: false, zoomable: false },
                { id: "left-batch", closable: false, zoomable: false },
                { id: "info", closable: false, zoomable: false },
                { id: "adjust", closable: false, zoomable: false },
                { id: "denoise", closable: false, zoomable: false },
                { id: "save", closable: false, zoomable: false },
                { id: "review", closable: false, zoomable: false },
                { id: "console", closable: false, zoomable: false },
                ...extraRightPanelList().map((p) => ({ id: p.slotId, closable: false, zoomable: false })),
              ]}
              renderPanel={(panel: DockPanel) => {
                const isSideOrBottomDock =
                  panel.id === "left-explorer" ||
                  panel.id === "left-batch" ||
                  panel.id === "info" ||
                  panel.id === "adjust" ||
                  panel.id === "denoise" ||
                  panel.id === "review" ||
                  panel.id === "save" ||
                  panel.id === "console" ||
                  extraRightPanelList().some((p) => p.slotId === panel.id);
                const clearsGridSelectionOnPress = panel.id === "left-explorer" || panel.id === "console";
                return (
                  <View
                    testID={"dock-panel-wrap-" + panel.id}
                    focusable={false}
                    onPress={clearsGridSelectionOnPress ? deselectGridOnOutsidePress : undefined}
                    style={{
                      flex: 1,
                      minHeight: 0,
                      minWidth: 0,
                      flexDirection: "column",
                      opacity: isSideOrBottomDock ? chromeOpacity() : 1,
                    }}
                    hoverStyle={isSideOrBottomDock ? { opacity: 1 } : undefined}
                  >
                    <DockPanelContent id={panel.id} snapshot={props.snapshot} />
                  </View>
                );
              }}
              renderDock={(info: DockInfo) => {
                if (info.placement === "left") {
                  return (
                    <View
                      testID="dock-header-left"
                      style={{
                        height: 32,
                        flexDirection: "row",
                        alignItems: "center",
                        gap: 4,
                        paddingHorizontal: 8,
                        backgroundColor: token("sidebar"),
                        borderBottomWidth: HAIRLINE,
                        borderRightWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: token("sidebar-border"),
                        opacity: chromeOpacity(),
                      }}
                      hoverStyle={{ opacity: 1 }}
                    >
                      <View
                        style={{
                          flexDirection: "row",
                          alignItems: "center",
                          gap: 2,
                          padding: 2,
                          borderRadius: RADIUS.inner,
                          backgroundColor: token("pitta-tab-track"),
                          borderWidth: HAIRLINE,
                          borderStyle: "solid",
                          borderColor: token("border"),
                        }}
                      >
                        <View
                          testID="dock-tab-left-explorer"
                          accessible
                          role="tab"
                          focusable
                          accessibilityLabel="资源"
                          accessibilityState={{ selected: shellUi.leftPanel() === "left-explorer" }}
                          onPress={() => props.onSelectLeftPanel?.("left-explorer")}
                          style={{
                            height: 20,
                            paddingHorizontal: 8,
                            borderRadius: 2,
                            alignItems: "center",
                            justifyContent: "center",
                            backgroundColor: shellUi.leftPanel() === "left-explorer" ? token("pitta-tab-active") : "transparent",
                            borderWidth: HAIRLINE,
                            borderStyle: "solid",
                            borderColor: shellUi.leftPanel() === "left-explorer" ? token("border") : "transparent",
                          }}
                          hoverStyle={{ backgroundColor: shellUi.leftPanel() === "left-explorer" ? token("pitta-tab-active") : token("accent") }}
                        >
                          <Text style={textStyle("caption", shellUi.leftPanel() === "left-explorer" ? "foreground" : "muted-foreground", "500")}>
                            {"资源"}
                          </Text>
                        </View>
                        <View
                          testID="dock-tab-left-batch"
                          accessible
                          role="tab"
                          focusable
                          accessibilityLabel="批处理"
                          accessibilityState={{ selected: shellUi.leftPanel() === "left-batch" }}
                          onPress={() => props.onSelectLeftPanel?.("left-batch")}
                          style={{
                            height: 20,
                            paddingHorizontal: 8,
                            borderRadius: 2,
                            alignItems: "center",
                            justifyContent: "center",
                            backgroundColor: shellUi.leftPanel() === "left-batch" ? token("pitta-tab-active") : "transparent",
                            borderWidth: HAIRLINE,
                            borderStyle: "solid",
                            borderColor: shellUi.leftPanel() === "left-batch" ? token("border") : "transparent",
                          }}
                          hoverStyle={{ backgroundColor: shellUi.leftPanel() === "left-batch" ? token("pitta-tab-active") : token("accent") }}
                        >
                          <Text style={textStyle("caption", shellUi.leftPanel() === "left-batch" ? "foreground" : "muted-foreground", "500")}>
                            {"批处理"}
                          </Text>
                        </View>
                      </View>
                    </View>
                  );
                }
                if (info.placement === "right") {
                  const extras = extraRightPanelList();
                  const visibleRightPanels = () => visibleRightPanelsForView(props.shellView);
                  const anyExtraBadge = extras.some((p) => {
                    const b = (p as { badge?: string | boolean }).badge;
                    return b === true || (typeof b === "string" && b.trim().length > 0);
                  });
                  return (
                    <View
                      testID="dock-header-right"
                      style={{
                        height: 32,
                        flexDirection: "row",
                        alignItems: "center",
                        gap: 3,
                        paddingHorizontal: 4,
                        backgroundColor: token("sidebar"),
                        borderBottomWidth: HAIRLINE,
                        borderLeftWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: token("sidebar-border"),
                        opacity: chromeOpacity(),
                      }}
                      hoverStyle={{ opacity: 1 }}
                    >
                      <View
                        role="tablist"
                        accessibilityLabel="检查器面板"
                        style={{
                          flex: 1,
                          minWidth: 0,
                          flexDirection: "row",
                          alignItems: "center",
                          gap: 1,
                          padding: 2,
                          borderRadius: RADIUS.inner,
                          backgroundColor: token("pitta-tab-track"),
                          borderWidth: HAIRLINE,
                          borderStyle: "solid",
                          borderColor: token("border"),
                        }}
                      >
                        <Each of={visibleRightPanels()} key={(p) => p.id}>
                          {(p) => {
                            const active = () => props.activeExtraRightPanel == null && shellUi.rightPanel() === p().id;
                            return (
                              <View
                                testID={"stripe-" + p().id}
                                accessible
                                role="tab"
                                focusable
                                accessibilityLabel={p().label}
                                accessibilityState={{ selected: active() }}
                                onPress={() => {
                                  if (active()) return;
                                  props.onSelectRightPanel(p().id);
                                }}
                                style={{
                                  flex: 1,
                                  minWidth: 0,
                                  height: 20,
                                  paddingHorizontal: 2,
                                  flexDirection: "row",
                                  alignItems: "center",
                                  justifyContent: "center",
                                  gap: 2,
                                  borderRadius: 2,
                                  backgroundColor: active() ? token("pitta-tab-active") : "transparent",
                                  borderWidth: HAIRLINE,
                                  borderStyle: "solid",
                                  borderColor: active() ? token("border") : "transparent",
                                }}
                                hoverStyle={{ backgroundColor: active() ? token("pitta-tab-active") : token("accent") }}
                              >
                                <If when={extras.length === 0 && visibleRightPanels().length < 5}>
                                  <Icon name={RIGHT_PANEL_ICONS[p().id]} size={11} color={active() ? token("foreground") : token("muted-foreground")} />
                                </If>
                                <Text style={[{ numberOfLines: 1 }, textStyle("caption", active() ? "foreground" : "muted-foreground", "500")]}>
                                  {p().label}
                                </Text>
                              </View>
                            );
                          }}
                        </Each>
                      </View>
                      <If when={extras.length > 0}>
                        {() => (
                          <Popover
                            open={extraRightMenuOpen()}
                            onOpenChange={(e) => extraRightMenuOpen.set(e.open)}
                            placement="bottom"
                            align="end"
                            closeOnEscape
                            closeOnPressOutside
                            style={{
                              width: 196,
                              padding: 6,
                              borderRadius: RADIUS.outer,
                              backgroundColor: token("popover"),
                              borderWidth: HAIRLINE,
                              borderStyle: "solid",
                              borderColor: token("border"),
                              boxShadow: floatingShadow(),
                            }}
                            trigger={
                              <View style={{ position: "relative" }}>
                                <IconButton
                                  testID="stripe-ext-more"
                                  size="sm"
                                  icon="moreHorizontal"
                                  label="扩展面板"
                                  selected={extraRightMenuOpen() || props.activeExtraRightPanel != null}
                                />
                                <If when={anyExtraBadge}>
                                  <View
                                    style={{
                                      position: "absolute",
                                      top: 3,
                                      right: 3,
                                      width: 5,
                                      height: 5,
                                      borderRadius: 999,
                                      backgroundColor: token("primary"),
                                    }}
                                  />
                                </If>
                              </View>
                            }
                          >
                            <View style={{ flexDirection: "column", gap: 2 }}>
                              <Each of={extras} key={(p) => p.pluginId + ":" + p.slotId}>
                                {(p) => {
                                  const selected = () => props.activeExtraRightPanel === p().slotId;
                                  const b = () => (p() as { badge?: string | boolean }).badge;
                                  const hasBadge = () => b() === true || (typeof b() === "string" && (b() as string).trim().length > 0);
                                  return (
                                    <View
                                      testID={"stripe-ext-" + p().slotId}
                                      accessible
                                      role="menuitem"
                                      accessibilityLabel={p().title}
                                      accessibilityState={{ selected: selected() }}
                                      focusable
                                      onPress={() => {
                                        extraRightMenuOpen.set(false);
                                        if (!selected()) props.onSelectExtraRightPanel?.(p().slotId);
                                      }}
                                      style={{
                                        height: 28,
                                        paddingHorizontal: 8,
                                        borderRadius: RADIUS.inner,
                                        flexDirection: "row",
                                        alignItems: "center",
                                        gap: 8,
                                        backgroundColor: selected() ? token("selection") : "transparent",
                                      }}
                                      hoverStyle={{ backgroundColor: token("accent") }}
                                    >
                                      <Icon name="puzzle" size={14} color={selected() ? token("primary") : token("muted-foreground")} />
                                      <Text style={[{ flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }, textStyle("caption", "foreground", selected() ? "600" : "400")]}>
                                        {p().title}
                                      </Text>
                                      <If when={hasBadge()}>
                                        <View
                                          testID={"stripe-ext-badge-" + p().slotId}
                                          style={{ width: 5, height: 5, borderRadius: 999, backgroundColor: token("primary") }}
                                        />
                                      </If>
                                    </View>
                                  );
                                }}
                              </Each>
                            </View>
                          </Popover>
                        )}
                      </If>
                    </View>
                  );
                }
                if (info.placement === "bottom") {
                  return (
                    <View
                      testID="dock-header-bottom"
                      style={{
                        height: 32,
                        flexDirection: "row",
                        alignItems: "center",
                        paddingHorizontal: 10,
                        backgroundColor: token("sidebar"),
                        borderTopWidth: HAIRLINE,
                        borderBottomWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: token("border"),
                        opacity: chromeOpacity(),
                      }}
                      hoverStyle={{ opacity: 1 }}
                    >
                      <Text style={textStyle("caption", "foreground", "600")}>{"任务与日志"}</Text>
                    </View>
                  );
                }
                return <View />;
              }}
              renderTab={(tab: DockTab) => (
                <Text style={textStyle("label", tab.active ? "foreground" : "muted-foreground", tab.active ? "600" : "400")}>{panelTitleOf(tab.panel)}</Text>
              )}
              tabBarStyle={{ display: "none" }}
              tabStyle={{ height: 28, paddingHorizontal: 10 }}
              contentStyle={{ flex: 1, minHeight: 0, flexDirection: "column" }}
              groupStyle={{ flex: 1, minHeight: 0, minWidth: 0 }}
              dockStyle={{ minHeight: 0, backgroundColor: token("background") }}
            />
          </View>
        </View>
      </View>
      <View
        testID="shell-chrome-bottom"
        focusable={false}
        onPress={deselectGridOnOutsidePress}
        style={{ flexShrink: 0, opacity: chromeOpacity() }}
        hoverStyle={{ opacity: 1 }}
      >
        <StatusBar
          snapshot={props.snapshot}
          onOpenTasks={props.onOpenTaskCenter}
          bottomOpen={props.bottomOpen}
          onToggleBottom={props.onToggleBottom}
        />
      </View>
      <CommandPalette open={shellUi.commandPaletteOpen()} onClose={props.onCloseCommandPalette} onExecute={(name, shortcut) => props.onRunCommand?.(name, shortcut)} />
      <TaskCenter open={shellUi.taskCenterOpen()} snapshot={props.snapshot} onClose={props.onCloseTaskCenter} />
      <ContextMenu
        menu={props.snapshot.contextMenu ?? null}
        onSelectItem={(id) => {
          if (props.onRunContextMenuItem) props.onRunContextMenuItem(id);
          else dispatchState({ kind: "RunContextMenuItem", id });
        }}
        onHoverIndex={(index) => {
          const current = props.snapshot.contextMenu?.selected ?? 0;
          const delta = index - current;
          if (delta !== 0) {
            dispatchState({ kind: "MoveContextMenuSelection", delta });
          }
        }}
        onClose={() => {
          if (props.onCloseContextMenu) props.onCloseContextMenu();
          else dispatchState({ kind: "CloseContextMenu" });
        }}
      />
    </View>
  );
}

/** 在停靠区布局上切换某个停靠区的开合。 */
export function toggleDock(layout: DockAreaLayout, placement: "left" | "right" | "bottom"): DockAreaLayout {
  const open = isDockOpen(layout, placement);
  return withDockOpen(layout, placement, !open);
}

/** 活动轨选中的视图切换为 ViewMode 视图名。 */
export function viewModeForView(view: ShellView): ViewMode {
  if (view === "preview") return "preview";
  if (view === "slideshow") return "slideshow";
  return "grid";
}
