// 单日观鸟行程与地区少见度内置插件测试：验证真实 App 端到端入口、县级名录热更新弹窗、桥接规范化与外部插件覆盖升级。
import { afterEach, expect, open, test } from "nsh/test";
import { Text, View } from "nsh";
import {
  activateBuiltinPlugins,
  createHostApi,
  findRegisteredPanel,
  resetExtensionRegistry,
  setBuiltinPluginEnabled,
} from "./src/shell/plugins";
import {
  PLUGIN_ID,
  readTripPluginStatus,
  readTripSummary,
  setTripChecklistBridgeForTest,
  TRIP_CENTER_SLOT,
  type TripPluginStatus,
  type TripSummaryPayload,
} from "./src/shell/plugins/builtins/tripChecklistPlugin";

const VIEWPORT = { width: 1366, height: 768, platform: "windows" as const };

type LayoutNode = {
  testID?: string;
  text?: string;
  hidden?: boolean;
  frame?: { x: number; y: number; width: number; height: number };
  children?: LayoutNode[];
};

function hasText(app: { texts(): string[] }, needle: string): boolean {
  return app.texts().some((t: string) => t.includes(needle));
}

afterEach(() => {
  setTripChecklistBridgeForTest(null);
  resetExtensionRegistry();
});

test("App 顶栏「行程单」页签直达真实 TripChecklistView 并展示内置 2748 区县名录与 taxonomy.rarity_provider 扩展点", async () => {
  const app = await open("./App.tsx", VIEWPORT);
  await app.waitFor("id:rail-view-trip", { timeout: 5000 });
  await app.press("id:rail-view-trip");
  await app.waitFor("id:trip-checklist-view", { timeout: 5000 });

  expect(app.shows("id:trip-toolbar")).toBe(true);
  expect(hasText(app, "省份")).toBe(true);
  expect(hasText(app, "地级市")).toBe(true);
  expect(hasText(app, "区/县")).toBe(true);
  expect(app.shows("id:trip-rarity-manager-btn")).toBe(true);

  await app.press("id:trip-rarity-manager-btn");
  await app.waitFor("id:trip-rarity-manager-dialog", { timeout: 3000 });
  expect(hasText(app, "地区少见度名录源")).toBe(true);
  expect(hasText(app, "区县: 2748")).toBe(true);
  expect(hasText(app, "物种: 1656")).toBe(true);
  expect(hasText(app, "taxonomy.rarity_provider")).toBe(true);
});

test("TripChecklist 桥接层正确规范化三层分级、同框最大只数与第三方扩展提供者，并支持外部插件覆盖与启停隔离", () => {
  const mockSummary: TripSummaryPayload = {
    ok: true,
    currentDir: "F:/DCIM/100MSDCF",
    isRemovable: true,
    activeDate: "2026-12-28",
    dates: [{ date: "2026-12-28", photoCount: 120, recognizedCount: 98 }],
    totalPhotos: 120,
    totalRecognizedPhotos: 98,
    startTime: "07:10",
    endTime: "10:15",
    durationMin: 185,
    province: "江西省",
    city: "南昌市",
    district: "新建区",
    locationName: null,
    lat: 28.912,
    lng: 116.123,
    rarityScopeLevel: "county",
    rarityScopeLabel: "新建区",
    priorityCount: 1,
    priorityUnverifiedCount: 1,
    lowConfidenceCount: 1,
    commonCount: 1,
    excludedCount: 0,
    species: [
      {
        speciesKey: "ciconia boyciana",
        name: "东方白鹳",
        latinName: "Ciconia boyciana",
        enName: "Oriental Stork",
        tier: "priority",
        priorityScore: 105,
        cnProtection: "国家一级",
        iucn: "EN",
        isLifer: true,
        rarityLevel: "rare",
        rarityBadge: "新建区罕见(2)",
        rarityCount: 2,
        rarityScopeLabel: "新建区",
        photoCount: 12,
        suggestedCount: 3,
        maxConfidence: 95,
        lowConfidence: false,
        humanVerified: false,
        defaultIncluded: true,
        excluded: false,
        reasons: ["国家一级", "新建区罕见(2)", "新种"],
        samples: [],
      },
      {
        speciesKey: "lanius schach",
        name: "棕背伯劳",
        latinName: "Lanius schach",
        enName: "Long-tailed Shrike",
        tier: "low_confidence",
        priorityScore: 5,
        cnProtection: null,
        iucn: "LC",
        isLifer: false,
        rarityLevel: "common",
        rarityBadge: null,
        rarityCount: 616,
        rarityScopeLabel: "新建区",
        photoCount: 1,
        suggestedCount: 1,
        maxConfidence: 42,
        lowConfidence: true,
        humanVerified: false,
        defaultIncluded: true,
        excluded: false,
        reasons: ["低置信 42%"],
        samples: [],
      },
      {
        speciesKey: "pycnonotus sinensis",
        name: "白头鹎",
        latinName: "Pycnonotus sinensis",
        enName: "Light-vented Bulbul",
        tier: "common",
        priorityScore: 5,
        cnProtection: null,
        iucn: "LC",
        isLifer: false,
        rarityLevel: "common",
        rarityBadge: null,
        rarityCount: 597,
        rarityScopeLabel: "新建区",
        photoCount: 45,
        suggestedCount: 1,
        maxConfidence: 97,
        lowConfidence: false,
        humanVerified: false,
        defaultIncluded: true,
        excluded: false,
        reasons: [],
        samples: [],
      },
    ],
    excluded: [],
  };

  const mockStatus: TripPluginStatus = {
    ok: true,
    pluginId: PLUGIN_ID,
    activeProviderId: "community.jiangxi-rarity",
    activeProviderName: "江西观鸟会最新名录",
    activeOrigin: "external_plugin:community.jiangxi-rarity",
    hasOverridePack: false,
    assetVersion: 2,
    assetSource: "jx_birding_2026",
    assetUpdatedAt: "2026-12",
    speciesCount: 1680,
    countyCount: 2800,
    cityCount: 371,
    provinceCount: 34,
    extensionPoint: "taxonomy.rarity_provider",
    externalRarityProviders: [
      { pluginId: "community.jiangxi-rarity", name: "江西观鸟会最新名录", version: "2026.1", priority: 120, hasAsset: true },
    ],
    externalRecordExporters: [],
  };

  setTripChecklistBridgeForTest({
    status: () => mockStatus,
    summary: () => mockSummary,
  });

  const sum = readTripSummary({ date: "2026-12-28" });
  expect(sum.isRemovable).toBe(true);
  expect(sum.species.length).toBe(3);
  expect(sum.species[0].tier).toBe("priority");
  expect(sum.species[0].suggestedCount).toBe(3);
  expect(sum.species[1].tier).toBe("low_confidence");
  expect(sum.species[1].defaultIncluded).toBe(true);
  expect(sum.species[2].tier).toBe("common");
  expect(sum.species[2].suggestedCount).toBe(1);
  expect(sum.species[2].defaultIncluded).toBe(true);

  const st = readTripPluginStatus();
  expect(st?.activeProviderId).toBe("community.jiangxi-rarity");
  expect(st?.externalRarityProviders.length).toBe(1);

  // 验证内置插件可启停且可被第三方外部插件无缝覆盖升级
  resetExtensionRegistry();
  const api = createHostApi({});
  activateBuiltinPlugins(api);
  expect(findRegisteredPanel(TRIP_CENTER_SLOT, "center_view")?.pluginId).toBe(PLUGIN_ID);
  expect(findRegisteredPanel(TRIP_CENTER_SLOT, "center_view")?.source).toBe("builtin");

  setBuiltinPluginEnabled(PLUGIN_ID, false);
  expect(findRegisteredPanel(TRIP_CENTER_SLOT, "center_view")).toBeNull();
  setBuiltinPluginEnabled(PLUGIN_ID, true, api);
  expect(findRegisteredPanel(TRIP_CENTER_SLOT, "center_view")?.pluginId).toBe(PLUGIN_ID);

  api.registerPanel({
    pluginId: "community.trip-checklist-pro",
    slotId: TRIP_CENTER_SLOT,
    title: "第三方行程单增强版",
    kind: "center_view",
    render: () => (
      <View testID="external-trip-override">
        <Text>{"外部覆盖版"}</Text>
      </View>
    ),
  });
  expect(findRegisteredPanel(TRIP_CENTER_SLOT, "center_view")?.pluginId).toBe("community.trip-checklist-pro");
});
