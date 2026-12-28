// 内置观鸟插件：离线足迹地图（com.pitta.ext.footprint-map）。
// 中心视图委托复用现有 MapView，设置页读写 PluginApi.settings。
import { signal, Text, token, View, type Component } from "nsh";
import { Button, Switch } from "nsh/base";
import { PluginApi } from "pitta-native";
import { DEFAULT_SNAPSHOT, normalizeShell, shellUi, type Snapshot } from "../../state";
import { MapView } from "../../views/MapView";
import type { PittaHostApi } from "../hostApi";

export const PLUGIN_ID = "com.pitta.ext.footprint-map";
export const LEGACY_ID = "pitta.bundled.footprint-map";

function readBoolSetting(key: string, fallback: boolean): boolean {
  try {
    const res = PluginApi.settingsGet(PLUGIN_ID, key) as { ok?: boolean; value?: unknown } | null;
    if (res?.ok && typeof res.value === "boolean") return res.value;
  } catch {
    // 无桥接时回退默认值
  }
  return fallback;
}

function readStringSetting(key: string, fallback: string): string {
  try {
    const res = PluginApi.settingsGet(PLUGIN_ID, key) as { ok?: boolean; value?: unknown } | null;
    if (res?.ok && typeof res.value === "string") return res.value;
  } catch {
    // 无桥接时回退默认值
  }
  return fallback;
}

function readHostSnapshot(api: PittaHostApi): Snapshot {
  try {
    const raw = api.shell();
    if (raw != null && typeof raw === "object") {
      return normalizeShell(raw as Partial<Record<string, unknown>>);
    }
  } catch {
    // 忽略异常回退默认快照
  }
  return DEFAULT_SNAPSHOT;
}

export function activateFootprintMap(api: PittaHostApi): void {
  const FootprintMapView: Component = () => (
    <View testID="builtin-footprint-center-view" style={{ flex: 1, minHeight: 0, minWidth: 0 }}>
      <MapView
        snapshot={readHostSnapshot(api)}
        active={() => shellUi.view() === "map"}
      />
    </View>
  );

  const FootprintSettingsPanel: Component = () => {
    const cluster = signal(readBoolSetting("cluster_nearby_points", true));
    const sourceFilter = signal(readStringSetting("source_filter", "all"));

    const toggleCluster = (checked: boolean) => {
      cluster.set(checked);
      PluginApi.settingsSet(PLUGIN_ID, "cluster_nearby_points", checked);
      api.notify("已更新热点聚类设置");
    };

    const setSource = (src: string) => {
      sourceFilter.set(src);
      PluginApi.settingsSet(PLUGIN_ID, "source_filter", src);
      api.notify("已切换足迹来源: " + src);
    };

    const sources = [
      { id: "all", label: "全部足迹" },
      { id: "photos", label: "仅照片" },
      { id: "imported", label: "仅导入记录" },
    ];

    return (
      <View testID="footprint-settings" style={{ gap: 10, padding: 12, backgroundColor: token("background") }}>
        <Text style={{ fontSize: 14, fontWeight: "600", color: token("foreground") }}>热点聚类与足迹设置</Text>
        <View
          style={{
            flexDirection: "row",
            justifyContent: "space-between",
            alignItems: "center",
            padding: 10,
            borderRadius: 4,
            borderWidth: 0.5,
            borderStyle: "solid",
            borderColor: token("border"),
            backgroundColor: token("card"),
          }}
        >
          <Text style={{ fontSize: 13, color: token("foreground") }}>自动聚合邻近拍摄点</Text>
          <Switch checked={cluster()} onChange={(e) => toggleCluster(e.checked)} />
        </View>
        <View style={{ flexDirection: "row", gap: 6 }}>
          <Each of={sources} key={(s) => s.id}>
            {(s) => (
              <Button
                style={{
                  paddingHorizontal: 10,
                  paddingVertical: 5,
                  borderRadius: 4,
                  borderWidth: 0.5,
                  borderStyle: "solid",
                  borderColor: token(sourceFilter() === s().id ? "primary" : "border"),
                  backgroundColor: token(sourceFilter() === s().id ? "primary" : "pitta-button"),
                }}
                onPress={() => setSource(s().id)}
              >
                <Text
                  style={{
                    fontSize: 12,
                    color: token(sourceFilter() === s().id ? "primary-foreground" : "foreground"),
                  }}
                >
                  {s().label}
                </Text>
              </Button>
            )}
          </Each>
        </View>
      </View>
    );
  };

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "map",
    title: "足迹地图",
    kind: "center_view",
    order: 100,
    render: FootprintMapView,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "footprint_settings",
    title: "足迹地图设置",
    kind: "settings_page",
    order: 40,
    render: FootprintSettingsPanel,
  });

  const currentCenterPanel = (): string => {
    const c = shellUi.layout().center;
    return c.type === "tabs" ? (c.panels[c.activeIndex ?? 0] ?? "") : "";
  };

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "menu-birding-map",
    testID: "menu-birding-map",
    menuId: "birding",
    icon: "map",
    label: "足迹地图",
    anchor: "after:menu-birding-species",
    order: 10,
    checked: () => currentCenterPanel() === "map",
    run: () => api.openCenterView("map"),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "view.open_map",
    label: "打开足迹地图",
    group: "CommandPalette",
    priority: 50,
    run: () => api.openCenterView("map"),
  });
}
