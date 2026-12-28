// 右工具轨：右栏面板槽（内置 + 扩展注册的 right tool_window）与底部抽屉开关。
import { View, token } from "nsh";
import { IconButton } from "../../kit";
import { HAIRLINE } from "../../kit/tokens";
import { registeredPanelsByKind } from "../plugins";
import { SHELL_SIZE } from "../style";
import { RIGHT_PANELS, type RightPanel } from "../state";

const PANEL_ICONS: Record<RightPanel, string> = {
  info: "info",
  adjust: "sliders",
  denoise: "sparkles",
  review: "scan",
  save: "save",
};

const BUILTIN_RIGHT_SLOTS = new Set(["info", "adjust", "denoise", "review", "save", "subject_review"]);

/** 右工具轨 32px：内置 4 面板槽、扩展 right tool_window 槽与底部抽屉开关。 */
export function ToolStripe(props: {
  active: RightPanel;
  activeExtra?: string | null;
  rightOpen: boolean;
  bottomOpen: boolean;
  onSelectPanel: (panel: RightPanel) => void;
  onSelectExtraPanel?: (slotId: string) => void;
  onToggleBottom: () => void;
}) {
  const extraPanels = () =>
    registeredPanelsByKind("tool_window").filter(
      (p) => (p.placement ?? "right") === "right" && !BUILTIN_RIGHT_SLOTS.has(p.slotId),
    );
  return (
    <View testID="tool-stripe" style={{ width: SHELL_SIZE.rightStripe, flexDirection: "column", alignItems: "center", gap: 4, paddingVertical: 6, backgroundColor: token("sidebar"), borderLeftWidth: HAIRLINE, borderStyle: "solid", borderColor: token("sidebar-border") }}>
      <Each of={RIGHT_PANELS} key={(p) => p.id}>
        {(p) => (
          <IconButton testID={"stripe-" + p().id} size="sm" icon={PANEL_ICONS[p().id]} label={p().label} selected={props.rightOpen && props.activeExtra == null && props.active === p().id} onPress={() => props.onSelectPanel(p().id)} />
        )}
      </Each>
      <Each of={extraPanels()} key={(p) => p.pluginId + ":" + p.slotId}>
        {(p) => {
          const badge = () => (p() as { badge?: string | boolean }).badge;
          const hasBadge = () => badge() === true || (typeof badge() === "string" && (badge() as string).trim().length > 0);
          return (
            <View style={{ position: "relative" }}>
              <IconButton
                testID={"stripe-ext-" + p().slotId}
                size="sm"
                icon="puzzle"
                label={p().title}
                selected={props.rightOpen && props.activeExtra === p().slotId}
                onPress={() => props.onSelectExtraPanel?.(p().slotId)}
              />
              <If when={hasBadge()}>
                <View
                  testID={"stripe-ext-badge-" + p().slotId}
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
          );
        }}
      </Each>
      <View style={{ flex: 1 }} />
      <IconButton testID="stripe-bottom" size="sm" icon="panelBottom" label="底部面板" selected={props.bottomOpen} onPress={() => props.onToggleBottom()} />
    </View>
  );
}
