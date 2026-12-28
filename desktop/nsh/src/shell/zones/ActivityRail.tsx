// 左活动轨：一级视图切换（含动态注册的 center_view）、左栏面板与系统锚点。
import { View, token } from "nsh";
import { IconButton } from "../../kit";
import { HAIRLINE } from "../../kit/tokens";
import { registeredPanelsByKind } from "../plugins";
import { SHELL_SIZE } from "../style";
import { type LeftPanel, type ShellView } from "../state";
import { dispatchState } from "./commands";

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

const CORE_CENTER_SLOTS = new Set(["grid", "preview", "slideshow", "plugins"]);

/** 左活动轨 38px：上段一级视图切换（内置 + 扩展 center_view），下段系统锚点。 */
export function ActivityRail(props: {
  view: ShellView;
  items?: number;
  leftOpen?: boolean;
  leftPanel?: LeftPanel;
  onSelectLeftPanel?: (panel: LeftPanel) => void;
  onSelectView: (view: ShellView) => void;
}) {
  const isLeftSelected = (panel: LeftPanel) => (props.leftOpen ?? true) && props.leftPanel === panel;
  const previewDisabled = () => props.items === 0;
  const centerPanels = () => {
    const registered = registeredPanelsByKind("center_view").filter((p) => !CORE_CENTER_SLOTS.has(p.slotId));
    if (registered.length > 0) return registered;
    return [
      { pluginId: "builtin", slotId: "species_atlas", title: "名录" },
      { pluginId: "builtin", slotId: "map", title: "足迹地图" },
    ];
  };
  return (
    <View testID="activity-rail" style={{ width: SHELL_SIZE.leftRail, flexDirection: "column", alignItems: "center", gap: 4, paddingVertical: 6, backgroundColor: token("pitta-title-bar"), borderRightWidth: HAIRLINE, borderStyle: "solid", borderColor: token("sidebar-border") }}>
      <IconButton testID="rail-view-grid" size="sm" icon="grid" label="图库" selected={props.view === "grid"} onPress={() => props.onSelectView("grid")} />
      <IconButton testID="rail-view-preview" size="sm" icon="image" label="预览" selected={props.view === "preview"} disabled={previewDisabled()} onPress={() => props.onSelectView("preview")} />
      <Each of={centerPanels()} key={(p) => p.pluginId + ":" + p.slotId}>
        {(p) => {
          const targetView = () => viewIdForSlot(p().slotId);
          return (
            <IconButton
              testID={"rail-view-" + targetView()}
              size="sm"
              icon={iconForCenterSlot(p().slotId)}
              label={p().title}
              selected={props.view === targetView() || props.view === p().slotId}
              onPress={() => props.onSelectView(targetView())}
            />
          );
        }}
      </Each>
      <IconButton testID="rail-view-plugins" size="sm" icon="puzzle" label="插件中心" selected={props.view === "plugins"} onPress={() => props.onSelectView("plugins")} />
      <View style={{ width: 18, height: HAIRLINE, marginVertical: 4, backgroundColor: token("border") }} />
      {/* 左栏面板切换：宿主传入回调时可用，否则置灰。 */}
      <IconButton testID="rail-left-explorer" size="sm" icon="folder" label="资源与视图" selected={isLeftSelected("left-explorer")} disabled={props.onSelectLeftPanel == null} onPress={() => props.onSelectLeftPanel?.("left-explorer")} />
      <IconButton testID="rail-left-batch" size="sm" icon="layers" label="批处理" selected={isLeftSelected("left-batch")} disabled={props.onSelectLeftPanel == null} onPress={() => props.onSelectLeftPanel?.("left-batch")} />
      <View style={{ flex: 1 }} />
      <IconButton testID="rail-quick-identify" size="sm" icon="sparkles" label="快速识图" onPress={() => dispatchState({ kind: "OpenDialog", dialog: { kind: "pluginModal", pluginId: "com.pitta.ext.recognition-workbench", slotId: "quick_identify" } })} />
      <IconButton testID="rail-settings" size="sm" icon="settings" label="设置" onPress={() => dispatchState({ kind: "OpenDialog", dialog: { kind: "settings" } })} />
    </View>
  );
}
