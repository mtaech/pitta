import { Scroll, signal, Text, token, View, type Component } from "nsh";
import { Switch } from "nsh/base";
import { PluginApi, StateApi } from "pitta-native";

export const PLUGIN_ID = "com.pitta.ext.birding-atlas";
export const LEGACY_ID = "pitta.bundled.birding-atlas";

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

interface SpeciesEntry {
  name: string;
  count: number;
}

interface SpeciesSnapshot {
  total: number;
  species: SpeciesEntry[];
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

function readSpeciesSnapshot(): SpeciesSnapshot {
  try {
    const raw = StateApi.species() as { total?: unknown; species?: unknown } | null;
    const list = Array.isArray(raw?.species) ? (raw.species as SpeciesEntry[]) : [];
    const total = typeof raw?.total === "number" ? raw.total : list.length;
    return { total, species: list };
  } catch {
    return { total: 0, species: [] };
  }
}

export default function activate(api: PittaHostApi) {
  const SpeciesAtlasView: Component = () => {
    const snap = readSpeciesSnapshot();
    const showLifer = readBoolSetting("show_lifer_badge", true);
    const showProtection = readBoolSetting("show_protection_badge", true);
    return (
      <View testID="atlas-center-view" style={{ flex: 1, gap: 8, padding: 12, backgroundColor: token("background") }}>
        <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
          <Text style={{ fontSize: 14, fontWeight: "600", color: token("foreground") }}>
            鸟种名录 ({snap.total})
          </Text>
          <Text style={{ fontSize: 12, color: token("muted-foreground") }}>
            新种徽标 {showLifer ? "开" : "关"} | 保护等级 {showProtection ? "开" : "关"}
          </Text>
        </View>
        <Scroll style={{ flex: 1 }} contentStyle={{ gap: 4 }}>
          <Each of={snap.species} key={(item) => item.name}>
            {(item) => (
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
                <Text style={{ fontSize: 13, color: token("foreground") }}>{item().name}</Text>
                <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{item().count} 张</Text>
              </View>
            )}
          </Each>
        </Scroll>
      </View>
    );
  };

  const AtlasSettingsPanel: Component = () => {
    const showLifer = signal(readBoolSetting("show_lifer_badge", true));
    const showProtection = signal(readBoolSetting("show_protection_badge", true));

    const toggleLifer = (checked: boolean) => {
      showLifer.set(checked);
      PluginApi.settingsSet(PLUGIN_ID, "show_lifer_badge", checked);
      api.notify("已更新个人新种徽标显示");
    };

    const toggleProtection = (checked: boolean) => {
      showProtection.set(checked);
      PluginApi.settingsSet(PLUGIN_ID, "show_protection_badge", checked);
      api.notify("已更新保护级别徽标显示");
    };

    return (
      <View testID="atlas-settings" style={{ gap: 10, padding: 12, backgroundColor: token("background") }}>
        <Text style={{ fontSize: 14, fontWeight: "600", color: token("foreground") }}>鸟种名录与保护设置</Text>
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
          <Text style={{ fontSize: 13, color: token("foreground") }}>缩略图显示个人新种徽标</Text>
          <Switch checked={showLifer()} onChange={(e) => toggleLifer(e.checked)} />
        </View>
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
          <Text style={{ fontSize: 13, color: token("foreground") }}>显示国家重点保护级别徽标</Text>
          <Switch checked={showProtection()} onChange={(e) => toggleProtection(e.checked)} />
        </View>
      </View>
    );
  };

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "species_atlas",
    title: "鸟种名录",
    kind: "center_view",
    order: 100,
    render: SpeciesAtlasView,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "atlas_settings",
    title: "鸟种名录与保护",
    kind: "settings_page",
    order: 30,
    render: AtlasSettingsPanel,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "view.open_atlas",
    label: "打开鸟种名录",
    group: "CommandPalette",
    priority: 50,
    run: () => api.openCenterView("species_atlas"),
  });
}
