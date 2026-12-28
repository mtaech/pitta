// 内置观鸟插件：eBird 观鸟记录（com.pitta.ext.ebird-sync）。
import { Text, token, View, type Component } from "nsh";
import { PluginApi } from "pitta-native";
import { Button } from "../../../kit";
import { TEXT } from "../../../kit/tokens";
import { shellUi } from "../../state";
import type { PittaHostApi } from "../hostApi";
import { SlotBridgeView } from "./SlotBridgeView";

export const PLUGIN_ID = "com.pitta.ext.ebird-sync";
export const LEGACY_ID = "pitta.bundled.ebird-sync";

export function activateEbirdSync(api: PittaHostApi): void {
  const EbirdCenterView: Component = () => (
    <SlotBridgeView
      pluginId={PLUGIN_ID}
      slotId="ebird"
      title="eBird 观鸟记录"
      testID="builtin-ebird-center-view"
      emptyText="eBird 观鸟记录暂不可用"
    />
  );

  const EbirdLinksSection: Component = () => (
    <View
      testID="builtin-ebird-links"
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
        未绑定清单
      </Text>
      <View style={{ flexShrink: 0 }}>
        <Button
          testID="builtin-ebird-bind-btn"
          label="绑定清单"
          variant="secondary"
          size="sm"
          onPress={() => api.openDialog("ebird.bind", PLUGIN_ID)}
        />
      </View>
    </View>
  );

  const EbirdBindDialog: Component = () => (
    <SlotBridgeView
      pluginId={PLUGIN_ID}
      slotId="ebird.bind"
      title="绑定 eBird 清单"
      testID="builtin-ebird-bind-dialog"
      emptyText="eBird 清单绑定暂不可用"
    />
  );

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "ebird",
    title: "eBird",
    kind: "center_view",
    order: 95,
    render: EbirdCenterView,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "ebird_links",
    title: "eBird 记录绑定",
    kind: "inspector_section",
    order: 95,
    render: EbirdLinksSection,
  });

  api.registerDialog({
    pluginId: PLUGIN_ID,
    slotId: "ebird.bind",
    title: "绑定 eBird 清单",
    render: EbirdBindDialog,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "view.open_ebird",
    label: "打开 eBird 观鸟记录",
    group: "CommandPalette",
    shortcut: "Alt+6",
    priority: 44,
    run: () => api.openCenterView("ebird"),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "ebird.sync_now",
    label: "同步 eBird 观鸟记录",
    group: "CommandPalette",
    priority: 39,
    run: () => {
      PluginApi.dispatchEvent(PLUGIN_ID, "ebird", JSON.stringify({ type: "click", id: "sync_now" }));
      api.notify("已触发 eBird 同步");
    },
  });

  const currentCenterPanel = (): string => {
    const c = shellUi.layout().center;
    return c.type === "tabs" ? (c.panels[c.activeIndex ?? 0] ?? "") : "";
  };

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "rail-view-ebird",
    testID: "rail-view-ebird",
    menuId: "birding",
    icon: "globe",
    label: "eBird",
    anchor: "after:menu-birding-map",
    order: 10,
    separatorBefore: true,
    checked: () => currentCenterPanel() === "ebird",
    run: () => api.openCenterView("ebird"),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "ebird.bind_selected",
    label: "绑定选中照片到 eBird 清单",
    group: "CommandPalette",
    priority: 37,
    enableWhen: "has_selection",
    run: () => api.openDialog("ebird.bind", PLUGIN_ID),
  });
}
