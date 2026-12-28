// 内置观鸟插件：观鸟记录中心（com.pitta.ext.birdreport-sync）。
import { Text, token, View, type Component } from "nsh";
import { PluginApi } from "pitta-native";
import { Button } from "../../../kit";
import { TEXT } from "../../../kit/tokens";
import { shellUi } from "../../state";
import type { PittaHostApi } from "../hostApi";
import { SlotBridgeView } from "./SlotBridgeView";

export const PLUGIN_ID = "com.pitta.ext.birdreport-sync";
export const LEGACY_ID = "pitta.bundled.birdreport-sync";

export function activateBirdreportSync(api: PittaHostApi): void {
  const BirdreportCenterView: Component = () => (
    <SlotBridgeView
      pluginId={PLUGIN_ID}
      slotId="birdreport"
      title="观鸟记录中心"
      testID="builtin-birdreport-center-view"
      emptyText="观鸟记录中心暂不可用"
    />
  );

  const BirdreportLinksSection: Component = () => (
    <View
      testID="builtin-birdreport-links"
      style={{
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "space-between",
        gap: 6,
        minWidth: 0,
      }}
    >
      <Text
        style={{
          flex: 1,
          minWidth: 0,
          fontSize: TEXT.caption,
          color: token("muted-foreground"),
          numberOfLines: 1,
          textOverflow: "ellipsis",
        }}
      >
        未绑定记录
      </Text>
      <View style={{ flexShrink: 0 }}>
        <Button
          testID="builtin-birdreport-bind-btn"
          label="绑定记录"
          variant="secondary"
          size="sm"
          onPress={() => api.openDialog("birdreport.bind", PLUGIN_ID)}
        />
      </View>
    </View>
  );

  const BirdreportBindDialog: Component = () => (
    <SlotBridgeView
      pluginId={PLUGIN_ID}
      slotId="birdreport.bind"
      title="绑定观鸟记录"
      testID="builtin-birdreport-bind-dialog"
      emptyText="观鸟记录绑定暂不可用"
    />
  );

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "birdreport",
    title: "观鸟记录中心",
    kind: "center_view",
    order: 100,
    render: BirdreportCenterView,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "birdreport_links",
    title: "观鸟记录中心绑定",
    kind: "inspector_section",
    order: 100,
    render: BirdreportLinksSection,
  });

  api.registerDialog({
    pluginId: PLUGIN_ID,
    slotId: "birdreport.bind",
    title: "绑定观鸟记录",
    render: BirdreportBindDialog,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "view.open_birdreport",
    label: "打开观鸟记录中心",
    group: "CommandPalette",
    shortcut: "Alt+5",
    priority: 45,
    run: () => api.openCenterView("birdreport"),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "birdreport.sync_now",
    label: "同步观鸟记录中心",
    group: "CommandPalette",
    priority: 40,
    run: () => {
      PluginApi.dispatchEvent(PLUGIN_ID, "birdreport", JSON.stringify({ type: "click", id: "sync_now" }));
      api.notify("已触发观鸟记录中心同步");
    },
  });

  const currentCenterPanel = (): string => {
    const c = shellUi.layout().center;
    return c.type === "tabs" ? (c.panels[c.activeIndex ?? 0] ?? "") : "";
  };

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "rail-view-birdreport",
    testID: "rail-view-birdreport",
    menuId: "birding",
    icon: "clipboardList",
    label: "观鸟记录中心",
    anchor: "after:menu-birding-map",
    order: 20,
    checked: () => currentCenterPanel() === "birdreport",
    run: () => api.openCenterView("birdreport"),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "birdreport.bind_selected",
    label: "绑定选中照片到观鸟记录",
    group: "CommandPalette",
    priority: 38,
    enableWhen: "has_selection",
    run: () => api.openDialog("birdreport.bind", PLUGIN_ID),
  });
}
