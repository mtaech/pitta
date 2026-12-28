import { Scroll, signal, Text, token, View, type Component } from "nsh";
import { Button, Switch } from "nsh/base";
import { PluginApi, StateApi } from "pitta-native";

export const PLUGIN_ID = "com.pitta.ext.footprint-map";
export const LEGACY_ID = "pitta.bundled.footprint-map";

export interface PittaHostApi {
  version: "pitta-host-1.0";
  apiVersion: "1.0";
  snapshot(): unknown;
  shell(): unknown;
  dispatch(commandJson: string): unknown;
  notify(message: string, isError?: boolean): void;
  openCenterView(viewId: string): void;
  openToolWindow(slotId: string, placement?: string): void;
  openDialog(dialogId: string, pluginId?: string): void;
  closeDialog(): void;
  register(panel: Component): void;
  registerPanel(panel: {
    pluginId: string;
    legacyId?: string;
    slotId: string;
    title: string;
    kind: "tool_window" | "inspector_section" | "center_view" | "status_widget" | "popover" | "settings_page";
    placement?: string;
    order?: number;
    visibleWhen?: string;
    render: Component;
  }): void;
  registerAction(action: {
    pluginId: string;
    id: string;
    label: string;
    group?: string;
    shortcut?: string;
    priority?: number;
    visibleWhen?: string;
    enableWhen?: string;
    run: () => void;
  }): void;
  registerDialog(dialog: {
    pluginId: string;
    slotId: string;
    title: string;
    render: Component;
  }): void;
}

interface FootprintPoint {
  lat: number;
  lon: number;
  count: number;
}

interface FootprintSnapshot {
  total: number;
  points: FootprintPoint[];
}

function readBoolSetting(key: string, fallback: boolean): boolean {
  try {
    const res = PluginApi.settingsGet(PLUGIN_ID, key) as { ok?: boolean; value?: unknown } | null;
    if (res?.ok && typeof res.value === "boolean") return res.value;
  } catch {
    // Fall back to default when bridge is unavailable.
  }
  return fallback;
}

function readStringSetting(key: string, fallback: string): string {
  try {
    const res = PluginApi.settingsGet(PLUGIN_ID, key) as { ok?: boolean; value?: unknown } | null;
    if (res?.ok && typeof res.value === "string") return res.value;
  } catch {
    // Fall back to default when bridge is unavailable.
  }
  return fallback;
}

function readFootprintSnapshot(): FootprintSnapshot {
  try {
    const raw = StateApi.footprint() as { total?: unknown; points?: unknown } | null;
    const list = Array.isArray(raw?.points) ? (raw.points as FootprintPoint[]) : [];
    const total = typeof raw?.total === "number" ? raw.total : list.length;
    return { total, points: list };
  } catch {
    return { total: 0, points: [] };
  }
}

export default function activate(api: PittaHostApi) {
  const FootprintMapView: Component = () => {
    const snap = readFootprintSnapshot();
    const clustered = readBoolSetting("cluster_nearby_points", true);
    const sourceFilter = readStringSetting("source_filter", "all");
    return (
      <View testID="footprint-center-view" style={{ flex: 1, gap: 8, padding: 12, backgroundColor: token("background") }}>
        <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
          <Text style={{ fontSize: 14, fontWeight: "600", color: token("foreground") }}>
            足迹地图 ({snap.total})
          </Text>
          <Text style={{ fontSize: 12, color: token("muted-foreground") }}>
            聚合 {clustered ? "开" : "关"} | 来源 {sourceFilter}
          </Text>
        </View>
        <Scroll style={{ flex: 1 }} contentStyle={{ gap: 4 }}>
          <Each of={snap.points} key={(pt) => String(pt.lat) + "," + String(pt.lon)}>
            {(pt) => (
              <View
                style={{
                  flexDirection: "row",
                  justifyContent: "space-between",
                  paddingHorizontal: 10,
                  paddingVertical: 8,
                  borderRadius: 4,
                  borderWidth: 0.5,
                  borderStyle: "solid",
                  borderColor: token("pitta-row-border"),
                  backgroundColor: token("pitta-list"),
                }}
              >
                <Text style={{ fontSize: 13, color: token("foreground") }}>
                  {pt().lat.toFixed(3)}, {pt().lon.toFixed(3)}
                </Text>
                <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{pt().count} 张</Text>
              </View>
            )}
          </Each>
        </Scroll>
      </View>
    );
  };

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

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "view.open_map",
    label: "打开足迹地图",
    group: "CommandPalette",
    priority: 50,
    run: () => api.openCenterView("map"),
  });
}
