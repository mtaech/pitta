// 内置观鸟插件：鸟种名录（com.pitta.ext.birding-atlas）。
// 中心视图委托复用现有 SpeciesView，设置页读写 PluginApi.settings。
import { signal, Text, token, View, type Component } from "nsh";
import { Switch } from "nsh/base";
import { PluginApi } from "pitta-native";
import { BirdLookupDialog } from "../../dialogs/BirdLookupDialog";
import { DEFAULT_SNAPSHOT, normalizeShell, shellUi, type Snapshot } from "../../state";
import { SpeciesView } from "../../views/SpeciesView";
import type { PittaHostApi } from "../hostApi";

export const PLUGIN_ID = "com.pitta.ext.birding-atlas";
export const LEGACY_ID = "pitta.bundled.birding-atlas";

function readBoolSetting(key: string, fallback: boolean): boolean {
  try {
    const res = PluginApi.settingsGet(PLUGIN_ID, key) as { ok?: boolean; value?: unknown } | null;
    if (res?.ok && typeof res.value === "boolean") return res.value;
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

export function activateBirdingAtlas(api: PittaHostApi): void {
  const SpeciesAtlasView: Component = () => (
    <View testID="builtin-atlas-center-view" style={{ flex: 1, minHeight: 0, minWidth: 0 }}>
      <SpeciesView
        snapshot={readHostSnapshot(api)}
        active={() => shellUi.view() === "species" || shellUi.view() === "species_atlas"}
      />
    </View>
  );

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

  const currentCenterPanel = (): string => {
    const c = shellUi.layout().center;
    return c.type === "tabs" ? (c.panels[c.activeIndex ?? 0] ?? "") : "";
  };

  const BirdLookupModal: Component = () => (
    <BirdLookupDialog onClose={() => api.closeDialog()} />
  );

  api.registerDialog({
    pluginId: PLUGIN_ID,
    slotId: "bird_lookup",
    title: "鸟名速查",
    selfFramed: true,
    render: BirdLookupModal,
  });

  api.registerMenu({
    pluginId: PLUGIN_ID,
    id: "birding",
    label: "观鸟",
    anchor: "before:tools",
    order: 20,
  });

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "header-bird-lookup",
    testID: "header-bird-lookup",
    menuId: "birding",
    icon: "book",
    label: "鸟名速查词典",
    shortcut: "Ctrl+Shift+D",
    order: 10,
    run: () => api.openDialog("bird_lookup", PLUGIN_ID),
  });

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "menu-birding-species",
    testID: "menu-birding-species",
    menuId: "birding",
    icon: "book",
    label: "物种名录与新鸟种核验",
    order: 20,
    separatorBefore: true,
    checked: () => currentCenterPanel() === "species",
    run: () => api.openCenterView("species_atlas"),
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
