// 轻工具栏（38px）：左侧目录上下文，中间四模式分段胶囊，右侧仅保留 AI 识别、显示与右栏收放。
import { effect, Scroll, signal, Text, View, token } from "nsh";
import { Popover, Separator } from "nsh-longbridge";
import { StateApi, TaskApi } from "pitta-native";
import { Badge, Button, Icon, IconButton } from "../../kit";
import { floatingShadow, HAIRLINE, RADIUS } from "../../kit/tokens";
import { ClassifierModelSelect } from "../dialogs/PluginModalDialog";
import { pathsEqual } from "../pathUtils";
import { getBuiltinHostApi } from "../plugins/hostApi";
import { registeredPanelsByKind } from "../plugins";
import { insetSurface, SHELL_SIZE, textStyle } from "../style";
import {
  normalizeShell,
  readClassifierModelCatalog,
  shellUi,
  withDockOpen,
  type ClassifierModelOption,
  type LightsOutMode,
  type ShellView,
  type Snapshot,
} from "../state";
import { subscribeStateBus, syncStateBusNow } from "../stateBus";
import { dispatchState, readShellRaw } from "./commands";

/** 顶栏事件回调，由 App 组装后传入。返回与上级没有历史命令，Shell 不传回调。 */
export type HeaderActions = {
  onToggleLeft: () => void;
  onBack?: () => void;
  onUp?: () => void;
  onRefresh?: () => void;
  onOpenCommandPalette: () => void;
  onToggleRight?: () => void;
};

/** 面包屑显示的目录：优先取快照 currentDir，缺失时回落 StateApi.shell() 原始字段。 */
export function headerDirectory(snapshot: Snapshot): string {
  if (typeof snapshot.currentDir === "string" && snapshot.currentDir.length > 0) return snapshot.currentDir;
  const raw = readShellRaw();
  const dir = raw?.currentDir;
  return typeof dir === "string" && dir.length > 0 ? dir : "";
}

/** 面包屑路径：显示完整目录，过长时由文本中间省略（ellipsis-middle）。 */
export function breadcrumbText(directory: string): string {
  return directory.length > 0 ? directory : "未打开目录";
}

/** 刷新当前目录：调 TaskApi.rescan()；未打开目录时没有可重扫的目录。 */
export function rescanDirectory(): unknown {
  try {
    return TaskApi.rescan();
  } catch {
    return { ok: false };
  }
}

/** 读取实时壳体快照：StateApi.shell() 失败时回落空快照。 */
export function readLiveSnapshot(): Snapshot {
  try {
    return normalizeShell(StateApi.shell() as Record<string, unknown>);
  } catch {
    return normalizeShell({});
  }
}

/** 检查某个目录是否在收藏目录列表中。 */
function isFavoriteDir(dir: string): boolean {
  if (dir.length === 0) return false;
  try {
    const api = StateApi as unknown as { directories?: () => unknown };
    if (typeof api.directories !== "function") return false;
    const raw = api.directories() as { favorites?: { path?: string }[] } | null;
    const favs = Array.isArray(raw?.favorites) ? raw!.favorites! : [];
    return favs.some((entry) => pathsEqual(entry?.path, dir));
  } catch {
    return false;
  }
}

const THEME_OPTIONS: readonly { value: "dark" | "light" | "system"; label: string }[] = [
  { value: "dark", label: "深色" },
  { value: "light", label: "浅色" },
  { value: "system", label: "跟随系统" },
];

const ACCENT_OPTIONS: readonly { value: string; label: string; swatchToken: string }[] = [
  { value: "system", label: "跟随", swatchToken: "primary" },
  { value: "moss", label: "林苔", swatchToken: "badge-success" },
  { value: "kingfisher", label: "翠羽", swatchToken: "badge-info" },
  { value: "sandstone", label: "暖岩", swatchToken: "badge-warning" },
  { value: "ink", label: "极简墨白", swatchToken: "foreground" },
];

const VIEWING_BG_OPTIONS: readonly { value: "follow_theme" | "black" | "charcoal" | "mid_gray" | "gray18"; label: string; swatchToken: string }[] = [
  { value: "follow_theme", label: "跟随", swatchToken: "zone-a-bg" },
  { value: "black", label: "纯黑", swatchToken: "zone-a-bg-black" },
  { value: "charcoal", label: "炭灰", swatchToken: "zone-a-bg-charcoal" },
  { value: "mid_gray", label: "中灰", swatchToken: "zone-a-bg-mid-gray" },
  { value: "gray18", label: "18%灰", swatchToken: "zone-a-bg-gray18" },
];

function swatchColor(name: string): string {
  return token(name as Parameters<typeof token>[0]) as string;
}

const STACK_OPTIONS: readonly { value: "none" | "by_file_name" | "by_time"; label: string }[] = [
  { value: "none", label: "不堆叠" },
  { value: "by_file_name", label: "同名" },
  { value: "by_time", label: "连拍" },
];

const LIGHTS_OUT_OPTIONS: readonly { value: LightsOutMode; label: string }[] = [
  { value: "off", label: "正常" },
  { value: "dim", label: "暗光" },
  { value: "blackout", label: "全黑" },
];

const AI_COUNTRY_OPTIONS: readonly { value: string; label: string }[] = [
  { value: "CN", label: "中国 (CN)" },
  { value: "GLOBAL", label: "全球" },
];

const AI_PROVINCE_OPTIONS: readonly { value: string; label: string }[] = [
  { value: "", label: "全国" },
  { value: "北京市", label: "北京" },
  { value: "天津市", label: "天津" },
  { value: "河北省", label: "河北" },
  { value: "山西省", label: "山西" },
  { value: "内蒙古自治区", label: "内蒙古" },
  { value: "辽宁省", label: "辽宁" },
  { value: "吉林省", label: "吉林" },
  { value: "黑龙江省", label: "黑龙江" },
  { value: "上海市", label: "上海" },
  { value: "江苏省", label: "江苏" },
  { value: "浙江省", label: "浙江" },
  { value: "安徽省", label: "安徽" },
  { value: "福建省", label: "福建" },
  { value: "江西省", label: "江西" },
  { value: "山东省", label: "山东" },
  { value: "河南省", label: "河南" },
  { value: "湖北省", label: "湖北" },
  { value: "湖南省", label: "湖南" },
  { value: "广东省", label: "广东" },
  { value: "广西壮族自治区", label: "广西" },
  { value: "海南省", label: "海南" },
  { value: "重庆市", label: "重庆" },
  { value: "四川省", label: "四川" },
  { value: "贵州省", label: "贵州" },
  { value: "云南省", label: "云南" },
  { value: "西藏自治区", label: "西藏" },
  { value: "陕西省", label: "陕西" },
  { value: "甘肃省", label: "甘肃" },
  { value: "青海省", label: "青海" },
  { value: "宁夏回族自治区", label: "宁夏" },
  { value: "新疆维吾尔自治区", label: "新疆" },
  { value: "台湾省", label: "台湾" },
  { value: "香港特别行政区", label: "香港" },
  { value: "澳门特别行政区", label: "澳门" },
];

function isRecognizeTaskRunning(snap: Snapshot): boolean {
  const list = Array.isArray(snap.tasks) ? snap.tasks : [];
  return list.some((t) => t.key === "recognize" && t.running !== false);
}

const CORE_CENTER_SLOTS = new Set(["grid", "preview", "slideshow", "quick_identify", "plugins"]);

/** 轻工具栏 38px：左段目录上下文，中段四模式胶囊，右段 AI 识别 + 显示 + 右栏收放。 */
export function Header(props: {
  snapshot: Snapshot;
  leftOpen: boolean;
  rightOpen: boolean;
  view?: ShellView;
  onSelectView?: (view: ShellView) => void;
  actions: HeaderActions;
}) {
  // 顶栏复用共享状态总线，零冗余 StateApi.shell() 读取。
  const busSnap = signal<Snapshot | null>(null);
  const displayOpen = signal(false);
  const aiOptionsOpen = signal(false);
  const aiModelMenuOpen = signal(false);
  const forceOverwrite = signal(false);
  const favVersion = signal(0);
  const asyncModels = signal<ClassifierModelOption[] | null>(null);
  const localSelectedModel = signal<string | null>(null);

  let lastCloseReq = shellUi.closePopoversRequest();
  effect(() => {
    const req = shellUi.closePopoversRequest();
    const paletteOpen = shellUi.commandPaletteOpen();
    if (paletteOpen || req !== lastCloseReq) {
      lastCloseReq = req;
      if (displayOpen()) displayOpen.set(false);
      if (aiOptionsOpen()) aiOptionsOpen.set(false);
      if (aiModelMenuOpen()) aiModelMenuOpen.set(false);
    }
  });

  effect(() => {
    const stop = subscribeStateBus(
      (ev, next) => {
        const domains = ev?.domains;
        if (Array.isArray(domains) && (domains.includes("library") || domains.includes("config"))) {
          favVersion.set(favVersion() + 1);
        }
        const prev = busSnap();
        if (
          prev == null ||
          prev.currentDir !== next.currentDir ||
          prev.lightsOut !== next.lightsOut ||
          prev.canGoBack !== next.canGoBack ||
          prev.canGoUp !== next.canGoUp ||
          prev.items !== next.items ||
          prev.selected !== next.selected ||
          prev.unrecognizedCount !== next.unrecognizedCount ||
          prev.stackMode !== next.stackMode ||
          prev.removableDir !== next.removableDir ||
          prev.skipRawOnRemovable !== next.skipRawOnRemovable ||
          isRecognizeTaskRunning(prev) !== isRecognizeTaskRunning(next) ||
          prev.settings?.theme !== next.settings?.theme ||
          prev.settings?.accentColor !== next.settings?.accentColor ||
          prev.settings?.viewingBackground !== next.settings?.viewingBackground ||
          prev.settings?.includeSubdirectories !== next.settings?.includeSubdirectories ||
          prev.settings?.autoAdvanceAfterMark !== next.settings?.autoAdvanceAfterMark ||
          prev.settings?.recognitionCountry !== next.settings?.recognitionCountry ||
          prev.settings?.recognitionRegion !== next.settings?.recognitionRegion ||
          prev.settings?.recognitionClassifierMode !== next.settings?.recognitionClassifierMode ||
          prev.settings?.recognitionClassifierModel !== next.settings?.recognitionClassifierModel ||
          prev.revision !== next.revision
        ) {
          if (prev?.settings?.recognitionClassifierModel !== next.settings?.recognitionClassifierModel) {
            localSelectedModel.set(null);
          }
          busSnap.set(next);
        }
      },
      { domains: ["library", "view", "config", "pipeline", "selection", "tasks", "plugins"] },
    );
    return stop ?? undefined;
  });

  const read = () => {
    const fromBus = busSnap();
    if (fromBus != null && fromBus.revision >= props.snapshot.revision) return fromBus;
    return props.snapshot;
  };
  const currentDir = () => headerDirectory(read());
  const favorited = () => {
    void favVersion();
    return isFavoriteDir(currentDir());
  };
  const canBack = () => typeof props.actions.onBack === "function" && read().canGoBack === true;
  const canUp = () => typeof props.actions.onUp === "function" && read().canGoUp === true;
  const canToggleRight = typeof props.actions.onToggleRight === "function";
  const hasItems = () => read().items > 0;
  const selected = () => read().selected;
  const unrecognized = () => read().unrecognizedCount ?? 0;
  const isRecognizing = () => isRecognizeTaskRunning(read());
  const aiLabel = () => {
    if (isRecognizing()) return "识别中";
    if (selected() > 0) return "识别选中 " + String(selected());
    if (unrecognized() > 0) return "AI 识别 " + String(unrecognized());
    return "AI 识别";
  };
  const aiScopeSummary = () => {
    if (!hasItems()) return "未打开目录";
    if (read().viewMode === "preview" || selected() > 0) {
      return "已选 " + String(Math.max(1, selected())) + " 张";
    }
    if (unrecognized() > 0 && !forceOverwrite()) {
      return "待识别 " + String(unrecognized()) + " 张";
    }
    return "共 " + String(read().items) + " 张";
  };
  const refresh = () => {
    if (typeof props.actions.onRefresh === "function") {
      props.actions.onRefresh();
      return;
    }
    rescanDirectory();
  };
  const toggleRight = () => {
    if (props.actions.onToggleRight) {
      props.actions.onToggleRight();
      return;
    }
    dispatchState({ kind: "RecomputePipeline" });
  };
  const dispatchRecognizeDefault = () => {
    if (!hasItems()) return;
    if (selected() > 0) {
      if (forceOverwrite()) {
        dispatchState({ kind: "RecognizeSelected", force: true });
      } else {
        dispatchState({ kind: "RecognizeSelected" });
      }
    } else if (forceOverwrite()) {
      dispatchState({ kind: "ReRecognizeAll", force: true });
    } else {
      dispatchState({ kind: "RecognizeAllUnrecognized" });
    }
    syncStateBusNow({ domains: ["tasks", "view"] });
  };
  const onAiPress = () => {
    if (isRecognizing()) return;
    dispatchRecognizeDefault();
  };
  const onToggleFavorite = () => {
    const dir = currentDir();
    if (dir.length === 0) return;
    dispatchState({ kind: "ToggleFavoriteDir", path: dir });
    favVersion.set(favVersion() + 1);
  };
  const theme = () => read().settings?.theme ?? "dark";
  const accentColor = () => {
    const raw = read().settings?.accentColor;
    return !raw || raw === "default" ? "moss" : raw;
  };
  const viewingBackground = () => read().settings?.viewingBackground ?? "follow_theme";
  const stackMode = () => read().stackMode ?? "none";
  const recursive = () => read().settings?.includeSubdirectories === true;
  const autoAdvance = () => read().settings?.autoAdvanceAfterMark === true;
  const lightsOut = () => read().lightsOut ?? "off";
  const recCountry = () => read().settings?.recognitionCountry ?? "CN";
  const recRegion = () => read().settings?.recognitionRegion ?? "";
  const classifierCatalog = () => {
    const syncCat = readClassifierModelCatalog(read(), (resolved) => {
      asyncModels.set(resolved.models);
    });
    return {
      models: asyncModels() ?? syncCat.models,
      selectedModel: localSelectedModel() ?? syncCat.selectedModel,
    };
  };
  const currentView = (): ShellView => props.view ?? (read().viewMode === "preview" ? "preview" : "grid");
  const selectView = (next: ShellView) => {
    if (props.onSelectView) {
      props.onSelectView(next);
      return;
    }
    if (next === "quick_identify") {
      shellUi.view.set("quick_identify");
      return;
    }
    if (next === "grid" || next === "preview" || next === "slideshow") {
      dispatchState({ kind: "SetViewMode", mode: next });
    }
  };
  const previewDisabled = () => read().items === 0;
  const quickIdentifyActive = () => {
    if (currentView() === "quick_identify") return true;
    const d = read().activeDialog;
    return d != null && d.kind === "pluginModal" && d.slotId === "quick_identify";
  };
  const registeredCenterViews = () =>
    registeredPanelsByKind("center_view").filter((p) => !CORE_CENTER_SLOTS.has(p.slotId));
  const showTripTab = () => {
    const list = registeredCenterViews();
    return list.some((p) => p.slotId === "trip_checklist");
  };
  const showSpeciesTab = () => {
    const list = registeredCenterViews();
    return list.length === 0 || list.some((p) => p.slotId === "species_atlas" || p.slotId === "species");
  };
  const showMapTab = () => {
    const list = registeredCenterViews();
    return list.length === 0 || list.some((p) => p.slotId === "map");
  };

  const modeSegmentStyle = (active: boolean, disabled?: boolean) => ({
    height: 22,
    paddingHorizontal: 8,
    flexDirection: "row" as const,
    alignItems: "center" as const,
    gap: 4,
    borderRadius: 2,
    opacity: disabled === true ? 0.45 : 1,
    backgroundColor: active ? token("pitta-tab-active") : "transparent",
    borderWidth: HAIRLINE,
    borderStyle: "solid" as const,
    borderColor: active ? token("border") : "transparent",
  });

  return (
    <View testID="header" style={{ height: SHELL_SIZE.header, flexDirection: "row", alignItems: "center", gap: 8, paddingHorizontal: 8, backgroundColor: token("pitta-title-bar"), borderBottomWidth: HAIRLINE, borderStyle: "solid", borderColor: token("border") }}>
      <View testID="header-left" style={{ flex: 1, minWidth: 0, flexDirection: "row", alignItems: "center", gap: 2 }}>
        <IconButton testID="header-toggle-left" size="sm" icon="panelLeft" label="左栏" selected={props.leftOpen} onPress={() => props.actions.onToggleLeft()} />
        <Separator orientation="vertical" style={{ width: HAIRLINE, height: 14, marginHorizontal: 4, backgroundColor: token("border") }} />
        <IconButton testID="header-back" size="sm" icon="arrowLeft" label="返回" disabled={!canBack()} onPress={() => props.actions.onBack?.()} />
        <IconButton testID="header-up" size="sm" icon="arrowUp" label="上级" disabled={!canUp()} onPress={() => props.actions.onUp?.()} />
        <View testID="header-breadcrumb" style={{ flexDirection: "row", alignItems: "center", gap: 4, marginLeft: 4, flexShrink: 1, minWidth: 0 }}>
          <Icon name="folder" size={12} color={token("muted-foreground")} />
          <Text testID="header-breadcrumb-text" style={[{ flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis-middle" }, textStyle("caption", "muted-foreground")]}>
            {breadcrumbText(currentDir())}
          </Text>
          <If when={currentDir().length > 0}>
            {() => (
              <IconButton
                testID="header-favorite"
                size="sm"
                icon="star"
                label={favorited() ? "取消收藏目录" : "收藏当前目录"}
                selected={favorited()}
                onPress={onToggleFavorite}
              />
            )}
          </If>
          <If when={read().removableDir === true}>
            {() => (
              <View
                testID="header-sd-badge"
                accessible
                role="button"
                accessibilityLabel={read().skipRawOnRemovable === true ? "SD 只读，当前跳过 RAW，点击切换" : "SD 只读，当前包含 RAW，点击切换"}
                onPress={() =>
                  dispatchState({
                    kind: "SetSetting",
                    key: "skip_raw_on_removable",
                    value: String(!(read().skipRawOnRemovable === true)),
                  })
                }
              >
                <Badge tone="warning" label={read().skipRawOnRemovable === true ? "SD 仅 JPEG" : "SD 只读"} />
              </View>
            )}
          </If>
          <IconButton testID="header-refresh" size="sm" icon="refresh" label="刷新" disabled={currentDir().length === 0} onPress={refresh} />
        </View>
      </View>
      <View
        testID="header-view-switcher"
        role="tablist"
        accessibilityLabel="视图空间"
        style={{
          flexShrink: 0,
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
          testID="rail-view-grid"
          accessible
          role="tab"
          focusable
          accessibilityLabel="图库"
          accessibilityState={{ selected: currentView() === "grid" }}
          onPress={() => selectView("grid")}
          style={modeSegmentStyle(currentView() === "grid")}
          hoverStyle={{ backgroundColor: currentView() === "grid" ? token("pitta-tab-active") : token("accent") }}
        >
          <Icon name="grid" size={12} color={currentView() === "grid" ? token("foreground") : token("muted-foreground")} />
          <Text style={textStyle("caption", currentView() === "grid" ? "foreground" : "muted-foreground", "500")}>{"图库"}</Text>
        </View>
        <View
          testID="rail-view-preview"
          accessible
          role="tab"
          focusable={!previewDisabled()}
          accessibilityLabel="预览"
          accessibilityState={{ selected: currentView() === "preview", disabled: previewDisabled() }}
          onPress={() => {
            if (!previewDisabled()) selectView("preview");
          }}
          style={modeSegmentStyle(currentView() === "preview", previewDisabled())}
          hoverStyle={previewDisabled() ? undefined : { backgroundColor: currentView() === "preview" ? token("pitta-tab-active") : token("accent") }}
        >
          <Icon name="image" size={12} color={currentView() === "preview" ? token("foreground") : token("muted-foreground")} />
          <Text style={textStyle("caption", currentView() === "preview" ? "foreground" : "muted-foreground", "500")}>{"预览"}</Text>
        </View>
        <View
          testID="header-quick-identify"
          accessible
          role="tab"
          focusable
          accessibilityLabel="快速识图"
          accessibilityState={{ selected: quickIdentifyActive() }}
          onPress={() => selectView("quick_identify")}
          style={modeSegmentStyle(quickIdentifyActive())}
          hoverStyle={{ backgroundColor: quickIdentifyActive() ? token("pitta-tab-active") : token("accent") }}
        >
          <Icon name="scan" size={12} color={quickIdentifyActive() ? token("foreground") : token("muted-foreground")} />
          <Text style={textStyle("caption", quickIdentifyActive() ? "foreground" : "muted-foreground", "500")}>{"快速识图"}</Text>
        </View>
        <If when={showTripTab()}>
          {() => {
            const active = () => currentView() === "trip_checklist";
            return (
              <View
                testID="rail-view-trip"
                accessible
                role="tab"
                focusable
                accessibilityLabel="行程单"
                accessibilityState={{ selected: active() }}
                onPress={() => {
                  const host = getBuiltinHostApi();
                  if (host != null) host.openCenterView("trip_checklist");
                  else shellUi.view.set("trip_checklist");
                }}
                style={modeSegmentStyle(active())}
                hoverStyle={{ backgroundColor: active() ? token("pitta-tab-active") : token("accent") }}
              >
                <Icon name="clipboardList" size={12} color={active() ? token("foreground") : token("muted-foreground")} />
                <Text style={textStyle("caption", active() ? "foreground" : "muted-foreground", "500")}>{"行程单"}</Text>
              </View>
            );
          }}
        </If>
        <If when={showSpeciesTab()}>
          {() => {
            const active = () => currentView() === "species" || currentView() === "species_atlas";
            return (
              <View
                testID="rail-view-species"
                accessible
                role="tab"
                focusable
                accessibilityLabel="名录"
                accessibilityState={{ selected: active() }}
                onPress={() => selectView("species")}
                style={modeSegmentStyle(active())}
                hoverStyle={{ backgroundColor: active() ? token("pitta-tab-active") : token("accent") }}
              >
                <Icon name="book" size={12} color={active() ? token("foreground") : token("muted-foreground")} />
                <Text style={textStyle("caption", active() ? "foreground" : "muted-foreground", "500")}>{"名录"}</Text>
              </View>
            );
          }}
        </If>
        <If when={showMapTab()}>
          {() => {
            const active = () => currentView() === "map";
            return (
              <View
                testID="rail-view-map"
                accessible
                role="tab"
                focusable
                accessibilityLabel="足迹"
                accessibilityState={{ selected: active() }}
                onPress={() => selectView("map")}
                style={modeSegmentStyle(active())}
                hoverStyle={{ backgroundColor: active() ? token("pitta-tab-active") : token("accent") }}
              >
                <Icon name="map" size={12} color={active() ? token("foreground") : token("muted-foreground")} />
                <Text style={textStyle("caption", active() ? "foreground" : "muted-foreground", "500")}>{"足迹"}</Text>
              </View>
            );
          }}
        </If>
      </View>
      <View testID="header-right" style={{ flex: 1, minWidth: 168, flexDirection: "row", alignItems: "center", justifyContent: "flex-end", gap: 4 }}>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 2 }}>
          <Button
            testID="header-ai"
            size="sm"
            label={aiLabel()}
            icon="sparkles"
            variant="primary"
            busy={isRecognizing()}
            disabled={!hasItems() || isRecognizing()}
            onPress={onAiPress}
          />
          <Popover
            open={aiOptionsOpen()}
            onOpenChange={(e) => {
              if (e.open) displayOpen.set(false);
              else aiModelMenuOpen.set(false);
              aiOptionsOpen.set(e.open);
            }}
            placement="bottom"
            align="end"
            closeOnEscape
            closeOnPressOutside={!aiModelMenuOpen()}
            style={{
              width: 268,
              padding: 10,
              borderRadius: RADIUS.outer,
              backgroundColor: token("popover"),
              borderWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("border"),
              boxShadow: floatingShadow(),
            }}
            trigger={
              <IconButton
                testID="header-ai-options"
                size="sm"
                icon="chevronDown"
                label="识别配置"
                selected={aiOptionsOpen()}
              />
            }
          >
            <View testID="header-ai-popover" style={{ flexDirection: "column", gap: 8 }}>
              <View style={insetSurface({ padding: 8, gap: 6 })}>
                <Text style={textStyle("caption", "muted-foreground", "600")}>{"识别地区"}</Text>
                <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                  <Each of={AI_COUNTRY_OPTIONS} key={(opt) => opt.value || "global"}>
                    {(opt) => (
                      <Button
                        testID={"header-ai-country-" + (opt().value === "GLOBAL" ? "global" : opt().value || "global")}
                        size="sm"
                        label={opt().label}
                        variant={recCountry() === opt().value ? "secondary" : "ghost"}
                        onPress={() => dispatchState({ kind: "SetSetting", key: "recognition_country", value: opt().value })}
                      />
                    )}
                  </Each>
                </View>
                <If when={recCountry() === "CN"}>
                  {() => (
                    <Scroll style={{ maxHeight: 112 }}>
                      <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 4, paddingTop: 2 }}>
                        <Each of={AI_PROVINCE_OPTIONS} key={(opt) => opt.value || "all"}>
                          {(opt) => (
                            <Button
                              testID={"header-ai-region-" + (opt().value || "all")}
                              size="sm"
                              label={opt().label}
                              variant={recRegion() === opt().value ? "secondary" : "ghost"}
                              onPress={() => dispatchState({ kind: "SetSetting", key: "recognition_region", value: opt().value })}
                            />
                          )}
                        </Each>
                      </View>
                    </Scroll>
                  )}
                </If>
              </View>
              <View style={insetSurface({ padding: 8, gap: 6 })}>
                <Text style={textStyle("caption", "muted-foreground", "600")}>{"识别模型"}</Text>
                <ClassifierModelSelect
                  testID="header-ai-model-select"
                  optionTestIDPrefix="header-ai-model-"
                  models={classifierCatalog().models}
                  value={classifierCatalog().selectedModel}
                  fullWidth
                  align="end"
                  onOpenChange={(open) => aiModelMenuOpen.set(open)}
                  onChange={(modelId) => {
                    localSelectedModel.set(modelId);
                    dispatchState({ kind: "SetSetting", key: "recognition_classifier_model", value: modelId });
                  }}
                />
              </View>
              <View style={[insetSurface({ padding: 8, gap: 0 }), { flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }]}>
                <Text style={textStyle("caption", "muted-foreground", "600")}>{"强制重认"}</Text>
                <Button
                  testID="header-ai-force"
                  size="sm"
                  label={forceOverwrite() ? "开" : "关"}
                  variant={forceOverwrite() ? "primary" : "secondary"}
                  onPress={() => forceOverwrite.set(!forceOverwrite())}
                />
              </View>
              <Separator style={{ height: HAIRLINE, backgroundColor: token("border") }} />
              <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                  <Text style={textStyle("caption", "muted-foreground")}>{aiScopeSummary()}</Text>
                  <If when={selected() > 0 && read().viewMode !== "preview"}>
                    {() => (
                      <Button
                        testID="header-ai-deselect"
                        size="sm"
                        variant="ghost"
                        label="取消选中"
                        onPress={() => dispatchState({ kind: "DeselectAll" })}
                      />
                    )}
                  </If>
                </View>
                <Button
                  testID="header-ai-start"
                  size="sm"
                  variant="primary"
                  label={isRecognizing() ? "识别中" : "开始识别"}
                  disabled={!hasItems() || isRecognizing()}
                  onPress={() => {
                    aiOptionsOpen.set(false);
                    dispatchRecognizeDefault();
                  }}
                />
              </View>
              <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                <Button
                  testID="header-ai-quick-identify"
                  size="sm"
                  variant="secondary"
                  icon="scan"
                  label="快速识图"
                  onPress={() => {
                    aiOptionsOpen.set(false);
                    selectView("quick_identify");
                  }}
                />
                <Button
                  testID="header-ai-open-review"
                  size="sm"
                  variant="ghost"
                  icon="layers"
                  label="主体校核"
                  onPress={() => {
                    aiOptionsOpen.set(false);
                    const host = getBuiltinHostApi();
                    if (host != null) {
                      host.openToolWindow("review", "right");
                    } else {
                      shellUi.rightPanel.set("review");
                      shellUi.layout.set(withDockOpen(shellUi.layout(), "right", true));
                    }
                  }}
                />
              </View>
            </View>
          </Popover>
        </View>
        <Popover
          open={displayOpen()}
          onOpenChange={(e) => {
            if (e.open) aiOptionsOpen.set(false);
            displayOpen.set(e.open);
          }}
          placement="bottom"
          align="end"
          closeOnEscape
          closeOnPressOutside
          style={{
            width: 356,
            padding: 10,
            borderRadius: RADIUS.outer,
            backgroundColor: token("popover"),
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("border"),
            boxShadow: floatingShadow(),
          }}
          trigger={
            <IconButton
              testID="header-display"
              size="sm"
              icon="eye"
              label="显示"
              selected={displayOpen()}
            />
          }
        >
          <View testID="header-display-popover" style={{ flexDirection: "column", gap: 8 }}>
            <View style={insetSurface({ padding: 8, gap: 6 })}>
              <Text style={textStyle("caption", "muted-foreground", "600")}>{"主题"}</Text>
              <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                <Each of={THEME_OPTIONS} key={(opt) => opt.value}>
                  {(opt) => (
                    <Button
                      testID={"display-theme-" + opt().value}
                      size="sm"
                      label={opt().label}
                      variant={theme() === opt().value ? "secondary" : "ghost"}
                      onPress={() => dispatchState({ kind: "SetSetting", key: "theme", value: opt().value })}
                    />
                  )}
                </Each>
              </View>
              <Text style={textStyle("caption", "muted-foreground", "600")}>{"主题色"}</Text>
              <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 4 }}>
                <Each of={ACCENT_OPTIONS} key={(opt) => opt.value}>
                  {(opt) => {
                    const active = () => accentColor() === opt().value;
                    return (
                      <View
                        testID={"display-accent-" + opt().value}
                        accessible
                        role="button"
                        accessibilityLabel={opt().label}
                        accessibilityState={{ selected: active() }}
                        onPress={() => dispatchState({ kind: "SetSetting", key: "accent_color", value: opt().value })}
                        style={{
                          height: 26,
                          paddingHorizontal: 7,
                          flexDirection: "row",
                          alignItems: "center",
                          gap: 5,
                          borderRadius: RADIUS.inner,
                          backgroundColor: active() ? token("selection") : token("pitta-button-secondary"),
                          borderWidth: HAIRLINE,
                          borderStyle: "solid",
                          borderColor: active() ? token("primary") : token("border"),
                        }}
                        hoverStyle={{ backgroundColor: token("pitta-button-secondary-hover") }}
                      >
                        <View
                          style={{
                            width: 11,
                            height: 11,
                            borderRadius: 2,
                            backgroundColor: swatchColor(opt().swatchToken),
                            borderWidth: HAIRLINE,
                            borderStyle: "solid",
                            borderColor: token("border"),
                            alignItems: "center",
                            justifyContent: "center",
                          }}
                        >
                          <If when={active()}>
                            <Icon name="check" size={9} color={token("primary-foreground")} />
                          </If>
                        </View>
                        <Text style={textStyle("caption", active() ? "foreground" : "muted-foreground", active() ? "600" : "400")}>
                          {opt().label}
                        </Text>
                      </View>
                    );
                  }}
                </Each>
              </View>
            </View>
            <View style={insetSurface({ padding: 8, gap: 6 })}>
              <Text style={textStyle("caption", "muted-foreground", "600")}>{"画布背景"}</Text>
              <View style={{ flexDirection: "row", flexWrap: "nowrap", alignItems: "center", gap: 4 }}>
                <Each of={VIEWING_BG_OPTIONS} key={(opt) => opt.value}>
                  {(opt) => {
                    const active = () => viewingBackground() === opt().value;
                    return (
                      <View
                        testID={"display-viewing-bg-" + opt().value}
                        accessible
                        role="button"
                        accessibilityLabel={opt().label}
                        accessibilityState={{ selected: active() }}
                        onPress={() => dispatchState({ kind: "SetSetting", key: "viewing_background", value: opt().value })}
                        style={{
                          height: 26,
                          paddingHorizontal: 6,
                          flexDirection: "row",
                          alignItems: "center",
                          gap: 4,
                          borderRadius: RADIUS.inner,
                          backgroundColor: active() ? token("selection") : token("pitta-button-secondary"),
                          borderWidth: HAIRLINE,
                          borderStyle: "solid",
                          borderColor: active() ? token("primary") : token("border"),
                        }}
                        hoverStyle={{ backgroundColor: token("pitta-button-secondary-hover") }}
                      >
                        <View
                          style={{
                            width: 11,
                            height: 11,
                            borderRadius: 2,
                            backgroundColor: swatchColor(opt().swatchToken),
                            borderWidth: HAIRLINE,
                            borderStyle: "solid",
                            borderColor: token("border"),
                            alignItems: "center",
                            justifyContent: "center",
                          }}
                        >
                          <If when={active()}>
                            <Icon name="check" size={9} color={token("primary")} />
                          </If>
                        </View>
                        <Text style={textStyle("caption", active() ? "foreground" : "muted-foreground", active() ? "600" : "400")}>
                          {opt().label}
                        </Text>
                      </View>
                    );
                  }}
                </Each>
              </View>
              <Text style={textStyle("caption", "muted-foreground", "600")}>{"熄灯模式"}</Text>
              <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                <Each of={LIGHTS_OUT_OPTIONS} key={(opt) => opt.value}>
                  {(opt) => (
                    <Button
                      testID={"display-lights-" + opt().value}
                      size="sm"
                      label={opt().label}
                      variant={lightsOut() === opt().value ? "secondary" : "ghost"}
                      onPress={() => dispatchState({ kind: "SetLightsOut", mode: opt().value })}
                    />
                  )}
                </Each>
              </View>
            </View>
            <View style={insetSurface({ padding: 8, gap: 6 })}>
              <Text style={textStyle("caption", "muted-foreground", "600")}>{"堆叠"}</Text>
              <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                <Each of={STACK_OPTIONS} key={(opt) => opt.value}>
                  {(opt) => (
                    <Button
                      testID={"display-stack-" + opt().value}
                      size="sm"
                      label={opt().label}
                      variant={stackMode() === opt().value ? "secondary" : "ghost"}
                      onPress={() => dispatchState({ kind: "SetStackMode", mode: opt().value })}
                    />
                  )}
                </Each>
              </View>
              <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                <Text style={textStyle("caption", "muted-foreground", "600")}>{"递归扫描"}</Text>
                <Button
                  testID="display-recursive"
                  size="sm"
                  label={recursive() ? "开" : "关"}
                  variant={recursive() ? "primary" : "secondary"}
                  onPress={() => dispatchState({ kind: "SetSetting", key: "include_subdirectories", value: String(!recursive()) })}
                />
              </View>
              <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                <Text style={textStyle("caption", "muted-foreground", "600")}>{"SD 跳过 RAW"}</Text>
                <Button
                  testID="display-skip-raw"
                  size="sm"
                  label={read().skipRawOnRemovable === true ? "开" : "关"}
                  variant={read().skipRawOnRemovable === true ? "primary" : "secondary"}
                  onPress={() => dispatchState({ kind: "SetSetting", key: "skip_raw_on_removable", value: String(!(read().skipRawOnRemovable === true)) })}
                />
              </View>
              <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                <Text style={textStyle("caption", "muted-foreground", "600")}>{"标记后前进"}</Text>
                <Button
                  testID="display-auto-advance"
                  size="sm"
                  label={autoAdvance() ? "开" : "关"}
                  variant={autoAdvance() ? "primary" : "secondary"}
                  onPress={() => dispatchState({ kind: "SetSetting", key: "auto_advance_after_mark", value: String(!autoAdvance()) })}
                />
              </View>
            </View>
          </View>
        </Popover>
        <IconButton testID="header-toggle-right" size="sm" icon="panelRight" label="右栏" selected={props.rightOpen} disabled={!canToggleRight} onPress={toggleRight} />
      </View>
    </View>
  );
}