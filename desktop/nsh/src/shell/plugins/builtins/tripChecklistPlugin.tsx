// 内置可更新观鸟插件：单日观鸟行程与地区少见度（com.pitta.ext.trip-checklist）。
// 支持按拍摄日期汇总、县/市/省级少见度分级核对（珍稀/少见/新种优先，低置信轻提示，高置信常见默认采纳），
// 以及一键导出 eBird / 中国观鸟记录中心行程单、热更新县级名录包与发现第三方 taxonomy.rarity_provider 插件。
import { effect, Image, Scroll, signal, Text, token, View, type Component } from "nsh";
import * as PittaNative from "pitta-native";
import { PluginApi } from "pitta-native";
import { Badge, Button, CompositeInput, Dropdown, EmptyState, Icon, type BadgeTone, type DropdownOption } from "../../../kit";
import { floatingShadow, HAIRLINE, RADIUS, TEXT } from "../../../kit/tokens";
import { DialogFrame } from "../../dialogs/DialogFrame";
import { DialogInput, OptionChips } from "../../dialogs/common";
import { pickFolderDialog } from "../../folderPicker";
import { baseNameOf, stripExtendedWindowsPrefix } from "../../pathUtils";
import { shellUi } from "../../state";
import { subscribeStateBus } from "../../stateBus";
import { cardSurface, insetSurface, textStyle } from "../../style";
import { dispatchState } from "../../zones/commands";
import type { PittaHostApi } from "../hostApi";

export const PLUGIN_ID = "com.pitta.ext.trip-checklist";
export const LEGACY_ID = "pitta.bundled.trip-checklist";
export const TRIP_CENTER_SLOT = "trip_checklist";
export const TRIP_RARITY_MANAGER_SLOT = "trip_rarity_manager";

export type TripDateBucket = {
  date: string;
  photoCount: number;
  recognizedCount: number;
};

export type TripSample = {
  itemIndex: number;
  path: string;
  thumbPath: string | null;
  confidence: number;
};

export type TripSpeciesTier = "priority" | "low_confidence" | "common";

export type TripSpeciesRow = {
  speciesKey: string;
  name: string;
  latinName: string;
  enName: string;
  tier: TripSpeciesTier;
  priorityScore: number;
  cnProtection: string | null;
  iucn: string | null;
  isLifer: boolean;
  rarityLevel: string;
  rarityBadge: string | null;
  rarityCount: number;
  rarityScopeLabel: string | null;
  photoCount: number;
  suggestedCount: number;
  maxConfidence: number | null;
  lowConfidence: boolean;
  humanVerified: boolean;
  defaultIncluded: boolean;
  excluded: boolean;
  reasons: string[];
  samples: TripSample[];
};

export type TripSummaryPayload = {
  ok: boolean;
  error?: string;
  currentDir: string | null;
  isRemovable: boolean;
  activeDate: string;
  dates: TripDateBucket[];
  totalPhotos: number;
  totalRecognizedPhotos: number;
  startTime: string | null;
  endTime: string | null;
  durationMin: number | null;
  province: string | null;
  city: string | null;
  district: string | null;
  locationName: string | null;
  lat: number | null;
  lng: number | null;
  rarityScopeLevel: string;
  rarityScopeLabel: string | null;
  priorityCount: number;
  priorityUnverifiedCount: number;
  lowConfidenceCount: number;
  commonCount: number;
  excludedCount: number;
  species: TripSpeciesRow[];
  excluded: TripSpeciesRow[];
};

export type ExternalProviderInfo = {
  pluginId: string;
  name: string;
  version: string;
  priority: number;
  hasAsset?: boolean;
};

export type TripPluginStatus = {
  ok: boolean;
  pluginId: string;
  activeProviderId: string;
  activeProviderName: string;
  activeOrigin: string;
  hasOverridePack: boolean;
  assetVersion: number;
  assetSource: string;
  assetUpdatedAt: string;
  speciesCount: number;
  countyCount: number;
  cityCount: number;
  provinceCount: number;
  extensionPoint: string;
  externalRarityProviders: ExternalProviderInfo[];
  externalRecordExporters: ExternalProviderInfo[];
};

export type TripChecklistBridge = {
  status?: () => unknown;
  summary?: (params: unknown) => unknown;
  adminOptions?: (params: unknown) => unknown;
  decideSpecies?: (params: unknown) => unknown;
  exportChecklist?: (params: unknown) => unknown;
  installRarityPack?: (params: unknown) => unknown;
  resetRarityPack?: () => unknown;
};

let testBridgeOverride: TripChecklistBridge | null = null;

export function setTripChecklistBridgeForTest(bridge: TripChecklistBridge | null): void {
  testBridgeOverride = bridge;
}

export function getTripChecklistApi(): TripChecklistBridge | null {
  if (testBridgeOverride != null) return testBridgeOverride;
  const mod = (PittaNative as unknown as { TripChecklistApi?: TripChecklistBridge }).TripChecklistApi;
  return mod != null ? mod : null;
}

function strOrNull(v: unknown): string | null {
  return typeof v === "string" && v.trim().length > 0 ? v.trim() : null;
}

function numOrNull(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) ? v : null;
}

function numOr0(v: unknown): number {
  return typeof v === "number" && Number.isFinite(v) ? Math.max(0, Math.floor(v)) : 0;
}

function parseSamples(raw: unknown): TripSample[] {
  if (!Array.isArray(raw)) return [];
  const out: TripSample[] = [];
  for (const row of raw) {
    if (row == null || typeof row !== "object") continue;
    const o = row as Record<string, unknown>;
    const idx = numOrNull(o.itemIndex);
    if (idx == null) continue;
    const thumbRaw = strOrNull(o.thumbPath);
    out.push({
      itemIndex: Math.floor(idx),
      path: typeof o.path === "string" ? stripExtendedWindowsPrefix(o.path) : "",
      thumbPath: thumbRaw != null ? stripExtendedWindowsPrefix(thumbRaw) : null,
      confidence: numOr0(o.confidence),
    });
  }
  return out;
}

function parseSpeciesRows(raw: unknown): TripSpeciesRow[] {
  if (!Array.isArray(raw)) return [];
  const out: TripSpeciesRow[] = [];
  for (const item of raw) {
    if (item == null || typeof item !== "object") continue;
    const o = item as Record<string, unknown>;
    const key = strOrNull(o.speciesKey);
    const name = strOrNull(o.name);
    if (key == null || name == null) continue;
    const tierRaw = o.tier;
    const tier: TripSpeciesTier =
      tierRaw === "priority" || tierRaw === "low_confidence" || tierRaw === "common" ? tierRaw : "common";
    out.push({
      speciesKey: key,
      name,
      latinName: typeof o.latinName === "string" ? o.latinName : "",
      enName: typeof o.enName === "string" ? o.enName : "",
      tier,
      priorityScore: numOr0(o.priorityScore),
      cnProtection: strOrNull(o.cnProtection),
      iucn: strOrNull(o.iucn),
      isLifer: o.isLifer === true,
      rarityLevel: typeof o.rarityLevel === "string" ? o.rarityLevel : "unknown",
      rarityBadge: strOrNull(o.rarityBadge),
      rarityCount: numOr0(o.rarityCount),
      rarityScopeLabel: strOrNull(o.rarityScopeLabel),
      photoCount: numOr0(o.photoCount),
      suggestedCount: Math.max(1, numOr0(o.suggestedCount) || 1),
      maxConfidence: numOrNull(o.maxConfidence),
      lowConfidence: o.lowConfidence === true,
      humanVerified: o.humanVerified === true,
      defaultIncluded: o.defaultIncluded !== false,
      excluded: o.excluded === true,
      reasons: Array.isArray(o.reasons)
        ? (o.reasons as unknown[]).filter((x): x is string => typeof x === "string" && x.length > 0)
        : [],
      samples: parseSamples(o.samples),
    });
  }
  return out;
}

const EMPTY_SUMMARY: TripSummaryPayload = {
  ok: true,
  currentDir: null,
  isRemovable: false,
  activeDate: "all",
  dates: [],
  totalPhotos: 0,
  totalRecognizedPhotos: 0,
  startTime: null,
  endTime: null,
  durationMin: null,
  province: null,
  city: null,
  district: null,
  locationName: null,
  lat: null,
  lng: null,
  rarityScopeLevel: "none",
  rarityScopeLabel: null,
  priorityCount: 0,
  priorityUnverifiedCount: 0,
  lowConfidenceCount: 0,
  commonCount: 0,
  excludedCount: 0,
  species: [],
  excluded: [],
};

export function readTripSummary(params: Record<string, unknown> = {}): TripSummaryPayload {
  const api = getTripChecklistApi();
  if (api == null || typeof api.summary !== "function") return EMPTY_SUMMARY;
  try {
    const raw = api.summary(params) as Record<string, unknown> | null;
    if (raw == null || typeof raw !== "object" || raw.ok !== true) {
      return { ...EMPTY_SUMMARY, ok: false, error: strOrNull(raw?.error) ?? undefined };
    }
    const dates: TripDateBucket[] = [];
    if (Array.isArray(raw.dates)) {
      for (const d of raw.dates) {
        if (d == null || typeof d !== "object") continue;
        const r = d as Record<string, unknown>;
        const date = strOrNull(r.date);
        if (date == null) continue;
        dates.push({
          date,
          photoCount: numOr0(r.photoCount),
          recognizedCount: numOr0(r.recognizedCount),
        });
      }
    }
    return {
      ok: true,
      currentDir: strOrNull(raw.currentDir),
      isRemovable: raw.isRemovable === true,
      activeDate: strOrNull(raw.activeDate) ?? "all",
      dates,
      totalPhotos: numOr0(raw.totalPhotos),
      totalRecognizedPhotos: numOr0(raw.totalRecognizedPhotos),
      startTime: strOrNull(raw.startTime),
      endTime: strOrNull(raw.endTime),
      durationMin: numOrNull(raw.durationMin),
      province: strOrNull(raw.province),
      city: strOrNull(raw.city),
      district: strOrNull(raw.district),
      locationName: strOrNull(raw.locationName),
      lat: numOrNull(raw.lat),
      lng: numOrNull(raw.lng),
      rarityScopeLevel: strOrNull(raw.rarityScopeLevel) ?? "none",
      rarityScopeLabel: strOrNull(raw.rarityScopeLabel),
      priorityCount: numOr0(raw.priorityCount),
      priorityUnverifiedCount: numOr0(raw.priorityUnverifiedCount),
      lowConfidenceCount: numOr0(raw.lowConfidenceCount),
      commonCount: numOr0(raw.commonCount),
      excludedCount: numOr0(raw.excludedCount),
      species: parseSpeciesRows(raw.species),
      excluded: parseSpeciesRows(raw.excluded),
    };
  } catch {
    return EMPTY_SUMMARY;
  }
}

export function readTripPluginStatus(): TripPluginStatus | null {
  const api = getTripChecklistApi();
  if (api == null || typeof api.status !== "function") return null;
  try {
    const raw = api.status() as Record<string, unknown> | null;
    if (raw == null || typeof raw !== "object" || raw.ok !== true) return null;
    const parseProviders = (arr: unknown): ExternalProviderInfo[] => {
      if (!Array.isArray(arr)) return [];
      const out: ExternalProviderInfo[] = [];
      for (const item of arr) {
        if (item == null || typeof item !== "object") continue;
        const p = item as Record<string, unknown>;
        const id = strOrNull(p.pluginId);
        if (id == null) continue;
        out.push({
          pluginId: id,
          name: strOrNull(p.name) ?? id,
          version: strOrNull(p.version) ?? "0.0.0",
          priority: typeof p.priority === "number" ? p.priority : 0,
          hasAsset: typeof p.hasAsset === "boolean" ? p.hasAsset : undefined,
        });
      }
      return out;
    };
    return {
      ok: true,
      pluginId: strOrNull(raw.pluginId) ?? PLUGIN_ID,
      activeProviderId: strOrNull(raw.activeProviderId) ?? PLUGIN_ID,
      activeProviderName: strOrNull(raw.activeProviderName) ?? "内置县级名录",
      activeOrigin: strOrNull(raw.activeOrigin) ?? "builtin",
      hasOverridePack: raw.hasOverridePack === true,
      assetVersion: numOr0(raw.assetVersion),
      assetSource: strOrNull(raw.assetSource) ?? "-",
      assetUpdatedAt: strOrNull(raw.assetUpdatedAt) ?? "-",
      speciesCount: numOr0(raw.speciesCount),
      countyCount: numOr0(raw.countyCount),
      cityCount: numOr0(raw.cityCount),
      provinceCount: numOr0(raw.provinceCount),
      extensionPoint: strOrNull(raw.extensionPoint) ?? "taxonomy.rarity_provider",
      externalRarityProviders: parseProviders(raw.externalRarityProviders),
      externalRecordExporters: parseProviders(raw.externalRecordExporters),
    };
  } catch {
    return null;
  }
}

function readAdminOptions(province: string, city: string): {
  provinces: string[];
  cities: string[];
  counties: string[];
} {
  const api = getTripChecklistApi();
  if (api == null || typeof api.adminOptions !== "function") {
    return { provinces: [], cities: [], counties: [] };
  }
  try {
    const raw = api.adminOptions({ province, city }) as Record<string, unknown> | null;
    if (raw == null || raw.ok !== true) return { provinces: [], cities: [], counties: [] };
    const toList = (v: unknown): string[] =>
      Array.isArray(v) ? (v as unknown[]).filter((s): s is string => typeof s === "string" && s.length > 0) : [];
    return {
      provinces: toList(raw.provinces),
      cities: toList(raw.cities),
      counties: toList(raw.counties),
    };
  } catch {
    return { provinces: [], cities: [], counties: [] };
  }
}

type CatalogHit = { cnName: string; latinName: string; family: string; protection: string | null };

function searchCatalogSafe(query: string): CatalogHit[] {
  try {
    const api = PluginApi as unknown as { catalogSearch?: (q: string, limit: number) => unknown };
    if (typeof api.catalogSearch !== "function") return [];
    const raw = api.catalogSearch(query, 12) as { items?: unknown } | null;
    if (raw == null || !Array.isArray(raw.items)) return [];
    const out: CatalogHit[] = [];
    for (const row of raw.items) {
      if (row == null || typeof row !== "object") continue;
      const r = row as { cnName?: unknown; latinName?: unknown; family?: unknown; protection?: unknown };
      if (typeof r.cnName !== "string" || r.cnName.trim().length === 0) continue;
      out.push({
        cnName: r.cnName.trim(),
        latinName: typeof r.latinName === "string" ? r.latinName.trim() : "",
        family: typeof r.family === "string" ? r.family.trim() : "",
        protection: typeof r.protection === "string" && r.protection.trim().length > 0 ? r.protection.trim() : null,
      });
    }
    return out;
  } catch {
    return [];
  }
}

function reasonBadgeTone(reason: string): BadgeTone {
  if (reason.includes("一级") || reason.includes("CR") || reason.includes("EN") || reason.includes("无记录")) {
    return "danger";
  }
  if (reason.includes("二级") || reason.includes("VU") || reason.includes("罕见") || reason.includes("低置信") || reason.includes("待复核")) {
    return "warning";
  }
  if (reason.includes("新种")) return "success";
  return "info";
}

function openSampleInPreview(sample: TripSample | null | undefined): void {
  if (sample == null || sample.itemIndex < 0) return;
  dispatchState({ kind: "SelectSingle", index: sample.itemIndex });
  dispatchState({ kind: "SetViewMode", mode: "preview" });
}

type TierFilter = "all" | "priority" | "low_confidence" | "common";
type ProtocolChoice = "Stationary" | "Traveling" | "Incidental";

const PROTOCOL_OPTIONS: { value: ProtocolChoice; label: string }[] = [
  { value: "Stationary", label: "定点" },
  { value: "Traveling", label: "样线" },
  { value: "Incidental", label: "偶见" },
];

const BOOL_OPTIONS: { value: "yes" | "no"; label: string }[] = [
  { value: "yes", label: "是" },
  { value: "no", label: "否" },
];

function CompactSwitchPill(props: {
  testID: string;
  label: string;
  checked: boolean;
  onChange: (next: boolean) => void;
}) {
  return (
    <View
      testID={props.testID}
      accessible
      role="checkbox"
      accessibilityLabel={props.label}
      accessibilityState={{ checked: props.checked }}
      focusable
      onPress={() => props.onChange(!props.checked)}
      style={{
        height: 24,
        paddingHorizontal: 8,
        borderRadius: RADIUS.inner,
        flexDirection: "row",
        alignItems: "center",
        gap: 5,
        backgroundColor: props.checked ? token("selection") : token("pitta-button"),
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: props.checked ? token("primary") : token("border"),
      }}
      hoverStyle={{ backgroundColor: props.checked ? token("selection") : token("accent") }}
    >
      <View
        style={{
          width: 12,
          height: 12,
          borderRadius: 2,
          alignItems: "center",
          justifyContent: "center",
          backgroundColor: props.checked ? token("primary") : "transparent",
          borderWidth: props.checked ? 0 : HAIRLINE,
          borderStyle: "solid",
          borderColor: token("pitta-input"),
        }}
      >
        <If when={props.checked}>
          <Icon name="check" size={9} color={token("primary-foreground")} />
        </If>
      </View>
      <Text style={textStyle("caption", props.checked ? "primary" : "foreground", props.checked ? "600" : "400")}>
        {props.label}
      </Text>
    </View>
  );
}

/** 物种单行条目（同时支持重点核对、低置信轻提示与常见默认采纳）。 */
function TripSpeciesItemRow(props: {
  row: () => TripSpeciesRow;
  included: () => boolean;
  countValue: () => string;
  onToggleInclude: () => void;
  onChangeCount: (next: string) => void;
  onConfirm: () => void;
  onReassign: () => void;
  onExclude: () => void;
}) {
  const r = () => props.row();
  const mainSample = () => r().samples[0] ?? null;
  const thumb = () => mainSample()?.thumbPath ?? null;
  const isPriority = () => r().tier === "priority";
  const isLowConf = () => r().tier === "low_confidence";

  return (
    <View
      testID={"trip-species-row-" + r().speciesKey}
      style={[
        insetSurface({ padding: 6, gap: 6 }),
        {
          flexDirection: "row",
          alignItems: "center",
          opacity: props.included() ? 1 : 0.55,
        },
      ]}
    >
      {/* 勾选带出开关 */}
      <View
        testID={"trip-include-" + r().speciesKey}
        accessible
        role="checkbox"
        accessibilityLabel={r().name}
        accessibilityState={{ checked: props.included() }}
        focusable
        onPress={props.onToggleInclude}
        style={{
          width: 16,
          height: 16,
          borderRadius: 3,
          alignItems: "center",
          justifyContent: "center",
          flexShrink: 0,
          backgroundColor: props.included() ? token("primary") : "transparent",
          borderWidth: props.included() ? 0 : HAIRLINE,
          borderStyle: "solid",
          borderColor: token("pitta-input"),
        }}
      >
        <If when={props.included()}>
          <Icon name="check" size={10} color={token("primary-foreground")} />
        </If>
      </View>

      {/* 代表照缩略图（点击进预览） */}
      <View
        accessible
        role="button"
        accessibilityLabel={"查看 " + r().name}
        onPress={() => openSampleInPreview(mainSample())}
        style={{
          width: isPriority() ? 52 : 36,
          height: isPriority() ? 38 : 28,
          borderRadius: RADIUS.inner,
          overflow: "hidden",
          alignItems: "center",
          justifyContent: "center",
          backgroundColor: token("zone-a-well"),
          flexShrink: 0,
        }}
      >
        <If when={thumb() != null} else={<Icon name="image" size={14} color={token("muted-foreground")} />}>
          {() => (
            <Image
              src={thumb() ?? ""}
              style={{ width: "100%", height: "100%", objectFit: "cover" }}
            />
          )}
        </If>
      </View>

      {/* 物种名 + 标签 */}
      <View style={{ flex: 1, minWidth: 0, flexDirection: "column", gap: 2 }}>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
          <Text style={[textStyle("label", "foreground", "600"), { numberOfLines: 1, textOverflow: "ellipsis" }]}>
            {r().name}
          </Text>
          <If when={r().latinName.length > 0}>
            {() => (
              <Text style={[textStyle("caption", "muted-foreground"), { numberOfLines: 1, textOverflow: "ellipsis" }]}>
                {r().latinName}
              </Text>
            )}
          </If>
          <If when={r().humanVerified}>
            {() => <Badge tone="success" label="已核对" />}
          </If>
          <Each of={r().reasons} key={(rs) => rs}>
            {(rs) => <Badge tone={reasonBadgeTone(rs())} label={rs()} />}
          </Each>
        </View>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
          <Text style={[textStyle("caption", "muted-foreground"), { fontVariant: ["tabular-nums"] }]}>
            {String(r().photoCount) + " 张"}
          </Text>
          <If when={r().maxConfidence != null}>
            {() => (
              <Text style={[textStyle("caption", isLowConf() ? "warning" : "muted-foreground"), { fontVariant: ["tabular-nums"] }]}>
                {String(r().maxConfidence) + "%"}
              </Text>
            )}
          </If>
          <If when={r().tier === "common" && !r().humanVerified}>
            {() => <Text style={textStyle("caption", "muted-foreground")}>{"默认采纳"}</Text>}
          </If>
        </View>
      </View>

      {/* 数量调整（默认同框最大只数，支持 X） */}
      <View style={{ flexDirection: "row", alignItems: "center", gap: 2, flexShrink: 0 }}>
        <Button
          testID={"trip-count-dec-" + r().speciesKey}
          size="sm"
          variant="ghost"
          label="-"
          onPress={() => {
            const cur = props.countValue();
            if (cur === "X") {
              props.onChangeCount("1");
            } else {
              const n = Math.max(1, (parseInt(cur, 10) || 1) - 1);
              props.onChangeCount(String(n));
            }
          }}
        />
        <View
          style={{
            minWidth: 28,
            height: 22,
            paddingHorizontal: 4,
            alignItems: "center",
            justifyContent: "center",
            borderRadius: RADIUS.inner,
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("border"),
            backgroundColor: token("background"),
          }}
        >
          <Text
            testID={"trip-count-val-" + r().speciesKey}
            style={[textStyle("caption", "foreground", "600"), { fontVariant: ["tabular-nums"] }]}
          >
            {props.countValue()}
          </Text>
        </View>
        <Button
          testID={"trip-count-inc-" + r().speciesKey}
          size="sm"
          variant="ghost"
          label="+"
          onPress={() => {
            const cur = props.countValue();
            if (cur === "X") {
              props.onChangeCount("1");
            } else {
              const n = Math.min(9999, (parseInt(cur, 10) || 1) + 1);
              props.onChangeCount(String(n));
            }
          }}
        />
        <Button
          testID={"trip-count-x-" + r().speciesKey}
          size="sm"
          variant={props.countValue() === "X" ? "secondary" : "ghost"}
          label="X"
          onPress={() => props.onChangeCount(props.countValue() === "X" ? String(r().suggestedCount) : "X")}
        />
      </View>

      {/* 核对动作 */}
      <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexShrink: 0 }}>
        <If when={!r().humanVerified && (isPriority() || isLowConf())}>
          {() => (
            <Button
              testID={"trip-confirm-" + r().speciesKey}
              size="sm"
              variant={isPriority() ? "primary" : "secondary"}
              label="确认"
              onPress={props.onConfirm}
            />
          )}
        </If>
        <Button
          testID={"trip-reassign-" + r().speciesKey}
          size="sm"
          variant="ghost"
          label="改种"
          onPress={props.onReassign}
        />
        <Button
          testID={"trip-exclude-" + r().speciesKey}
          size="sm"
          variant="ghost"
          label="排除"
          onPress={props.onExclude}
        />
      </View>
    </View>
  );
}

/** 名录源与热更新管理弹窗（展示内置县级名录、已安装的第三方 taxonomy.rarity_provider 插件，并支持本地/URL 热更新）。 */
function TripRarityManagerDialog(props: { onClose: () => void; onUpdated?: () => void }) {
  const status = signal<TripPluginStatus | null>(readTripPluginStatus());
  const packInput = signal("");
  const busy = signal(false);
  const feedback = signal("");
  const feedbackError = signal(false);

  const reloadStatus = () => {
    status.set(readTripPluginStatus());
  };

  const applyPack = () => {
    const raw = packInput().trim();
    if (raw.length === 0) {
      feedback.set("请输入本地 .json.gz 路径或更新地址");
      feedbackError.set(true);
      return;
    }
    const api = getTripChecklistApi();
    if (api == null || typeof api.installRarityPack !== "function") {
      feedback.set("当前环境不支持名录热更新");
      feedbackError.set(true);
      return;
    }
    busy.set(true);
    try {
      const payload = raw.startsWith("http://") || raw.startsWith("https://") ? { url: raw } : { path: raw };
      const res = api.installRarityPack(payload) as {
        ok?: boolean;
        error?: string;
        countyCount?: number;
        speciesCount?: number;
      } | null;
      if (res?.ok) {
        feedback.set(`已更新（${res.countyCount ?? 0} 区县 / ${res.speciesCount ?? 0} 种）`);
        feedbackError.set(false);
        packInput.set("");
        reloadStatus();
        props.onUpdated?.();
      } else {
        feedback.set(res?.error ?? "更新失败");
        feedbackError.set(true);
      }
    } finally {
      busy.set(false);
    }
  };

  const resetPack = () => {
    const api = getTripChecklistApi();
    if (api == null || typeof api.resetRarityPack !== "function") return;
    const res = api.resetRarityPack() as { ok?: boolean; error?: string } | null;
    if (res?.ok) {
      feedback.set("已恢复默认名录");
      feedbackError.set(false);
      reloadStatus();
      props.onUpdated?.();
    } else {
      feedback.set(res?.error ?? "恢复失败");
      feedbackError.set(true);
    }
  };

  return (
    <DialogFrame testID="trip-rarity-manager-dialog" title="地区少见度名录源" width={540} onClose={props.onClose}>
      <View style={{ flexDirection: "column", gap: 10 }}>
        <If when={status() != null} else={<EmptyState icon="book" title="未加载名录状态" />}>
          {() => {
            const st = () => status()!;
            return (
              <View style={cardSurface({ padding: 10, gap: 6 })}>
                <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                  <Text style={textStyle("label", "foreground", "600")}>{st().activeProviderName}</Text>
                  <Badge
                    tone={st().hasOverridePack ? "primary" : st().activeOrigin.startsWith("external_plugin") ? "success" : "info"}
                    label={st().hasOverridePack ? "热更新包" : st().activeOrigin.startsWith("external_plugin") ? "第三方扩展" : "内置"}
                  />
                </View>
                <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 12 }}>
                  <Text style={textStyle("caption", "muted-foreground")}>{"区县: " + String(st().countyCount)}</Text>
                  <Text style={textStyle("caption", "muted-foreground")}>{"地级市: " + String(st().cityCount)}</Text>
                  <Text style={textStyle("caption", "muted-foreground")}>{"省级: " + String(st().provinceCount)}</Text>
                  <Text style={textStyle("caption", "muted-foreground")}>{"物种: " + String(st().speciesCount)}</Text>
                  <Text style={textStyle("caption", "muted-foreground")}>{"版本: " + st().assetUpdatedAt}</Text>
                </View>
                <Text style={textStyle("caption", "muted-foreground")}>
                  {"扩展点: " + st().extensionPoint + " · 第三方扩展: " + String(st().externalRarityProviders.length)}
                </Text>
                <If when={st().externalRarityProviders.length > 0}>
                  {() => (
                    <View style={{ flexDirection: "column", gap: 4, marginTop: 4 }}>
                      <Each of={st().externalRarityProviders} key={(p) => p.pluginId}>
                        {(p) => (
                          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                            <Text style={textStyle("caption", "foreground")}>{p().name + " (" + p().pluginId + ")"}</Text>
                            <Badge tone="info" label={"v" + p().version + " · P" + String(p().priority)} />
                          </View>
                        )}
                      </Each>
                    </View>
                  )}
                </If>
              </View>
            );
          }}
        </If>

        <View style={cardSurface({ padding: 10, gap: 8 })}>
          <Text style={textStyle("label", "foreground", "600")}>{"更新县级名录包 (.json.gz)"}</Text>
          <DialogInput
            testID="trip-rarity-pack-input"
            value={packInput()}
            placeholder="本地路径或 HTTP(S) 地址"
            onChange={(v) => packInput.set(v)}
          />
          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
              <Button
                testID="trip-rarity-install-btn"
                size="sm"
                variant="primary"
                label="导入并热更新"
                busy={busy()}
                onPress={applyPack}
              />
              <If when={status()?.hasOverridePack === true}>
                {() => (
                  <Button
                    testID="trip-rarity-reset-btn"
                    size="sm"
                    variant="secondary"
                    label="恢复默认"
                    onPress={resetPack}
                  />
                )}
              </If>
            </View>
            <Button size="sm" variant="ghost" label="关闭" onPress={props.onClose} />
          </View>
          <If when={feedback().length > 0}>
            {() => (
              <Text
                testID="trip-rarity-feedback"
                style={textStyle("caption", feedbackError() ? "destructive" : "primary")}
              >
                {feedback()}
              </Text>
            )}
          </If>
        </View>
      </View>
    </DialogFrame>
  );
}

/** 主视图：本次观鸟行程核对与导出工作台。 */
export function TripChecklistView(props: { api?: PittaHostApi }) {
  const initial = readTripSummary();
  const selectedDate = signal<string>(initial.activeDate);
  const tierFilter = signal<TierFilter>("all");
  const province = signal<string>(initial.province ?? "");
  const city = signal<string>(initial.city ?? "");
  const district = signal<string>(initial.district ?? "");
  const summary = signal<TripSummaryPayload>(initial);
  const pluginStatus = signal<TripPluginStatus | null>(readTripPluginStatus());
  const excludedExpanded = signal(false);
  const commonExpanded = signal(true);
  const rarityManagerOpen = signal(false);

  // 物种带出与数量微调表（key = speciesKey）
  const includedMap = signal<Record<string, boolean>>({});
  const countMap = signal<Record<string, string>>({});
  const noteMap = signal<Record<string, string>>({});

  // 行程级元数据表单（自动从 summary 回填，用户可随时覆盖）
  const locationName = signal(initial.locationName ?? "");
  const startTime = signal(initial.startTime ?? "");
  const endTime = signal(initial.endTime ?? "");
  const latText = signal(initial.lat != null ? initial.lat.toFixed(5) : "");
  const lngText = signal(initial.lng != null ? initial.lng.toFixed(5) : "");
  const protocol = signal<ProtocolChoice>("Stationary");
  const distanceKm = signal("");
  const observers = signal("1");
  const allObsReported = signal(true);
  const fuzzSensitive = signal(true);
  const recordToLedger = signal(initial.isRemovable);
  const comments = signal("");
  const outputDir = signal<string | null>(null);
  const exportBusy = signal(false);
  const exportFeedback = signal("");
  const exportError = signal(false);

  // 改种弹窗状态
  const reassignTarget = signal<TripSpeciesRow | null>(null);
  const reassignQuery = signal("");
  const reassignHits = signal<CatalogHit[]>([]);

  let lastHydratedSignature = `${initial.currentDir ?? ""}|${initial.activeDate}`;

  const refreshSummary = (overrides?: {
    date?: string;
    province?: string;
    city?: string;
    district?: string;
    preserveForm?: boolean;
  }) => {
    const req: Record<string, unknown> = {};
    const d = overrides?.date !== undefined ? overrides.date : selectedDate();
    const p = overrides?.province !== undefined ? overrides.province : province();
    const c = overrides?.city !== undefined ? overrides.city : city();
    const dist = overrides?.district !== undefined ? overrides.district : district();
    if (d.length > 0) req.date = d;
    if (p.length > 0) req.province = p;
    if (c.length > 0) req.city = c;
    if (dist.length > 0) req.district = dist;

    const next = readTripSummary(req);
    summary.set(next);
    if (selectedDate() === "" || overrides?.date !== undefined) {
      selectedDate.set(next.activeDate);
    }

    const sig = `${next.currentDir ?? ""}|${next.activeDate}`;
    const switchedTrip = sig !== lastHydratedSignature;
    if (switchedTrip && !overrides?.preserveForm) {
      lastHydratedSignature = sig;
      province.set(next.province ?? "");
      city.set(next.city ?? "");
      district.set(next.district ?? "");
      locationName.set(next.locationName ?? "");
      startTime.set(next.startTime ?? "");
      endTime.set(next.endTime ?? "");
      latText.set(next.lat != null ? next.lat.toFixed(5) : "");
      lngText.set(next.lng != null ? next.lng.toFixed(5) : "");
      recordToLedger.set(next.isRemovable);
      includedMap.set({});
      countMap.set({});
      noteMap.set({});
      exportFeedback.set("");
    }
  };

  effect(() => {
    const stop = subscribeStateBus(
      () => {
        if (shellUi.view() === TRIP_CENTER_SLOT) {
          refreshSummary({ preserveForm: true });
        }
      },
      { domains: ["library", "pipeline", "lifer", "config"] },
    );
    return stop ?? undefined;
  });

  const adminOpts = () => readAdminOptions(province(), city());
  const provinceOptions = (): DropdownOption[] => [
    { value: "", label: "省份" },
    ...adminOpts().provinces.map((p) => ({ value: p, label: p })),
  ];
  const cityOptions = (): DropdownOption[] => [
    { value: "", label: "地级市" },
    ...adminOpts().cities.map((c) => ({ value: c, label: c })),
  ];
  const countyOptions = (): DropdownOption[] => [
    { value: "", label: "区/县" },
    ...adminOpts().counties.map((d) => ({ value: d, label: d })),
  ];

  const isIncluded = (row: TripSpeciesRow): boolean => {
    const v = includedMap()[row.speciesKey];
    return typeof v === "boolean" ? v : row.defaultIncluded;
  };
  const countOf = (row: TripSpeciesRow): string =>
    countMap()[row.speciesKey] ?? String(row.suggestedCount);

  const toggleInclude = (row: TripSpeciesRow) => {
    const cur = isIncluded(row);
    includedMap.set({ ...includedMap(), [row.speciesKey]: !cur });
  };
  const setCount = (row: TripSpeciesRow, next: string) => {
    countMap.set({ ...countMap(), [row.speciesKey]: next });
  };

  const runDecide = (action: "confirm" | "exclude" | "unexclude" | "reassign", row: TripSpeciesRow, target?: CatalogHit) => {
    const api = getTripChecklistApi();
    if (api == null || typeof api.decideSpecies !== "function") return;
    const payload: Record<string, unknown> = {
      action,
      speciesKey: row.speciesKey,
      date: summary().activeDate,
    };
    if (target != null) {
      payload.targetSpecies = target.cnName;
      payload.targetLatin = target.latinName;
    }
    const res = api.decideSpecies(payload) as { ok?: boolean; error?: string } | null;
    if (res?.ok) {
      refreshSummary({ preserveForm: true });
    } else if (res?.error) {
      props.api?.notify(res.error, true);
    }
  };

  const openReassign = (row: TripSpeciesRow) => {
    reassignTarget.set(row);
    reassignQuery.set("");
    reassignHits.set(searchCatalogSafe(""));
  };

  const updateReassignQuery = (q: string) => {
    reassignQuery.set(q);
    reassignHits.set(searchCatalogSafe(q));
  };

  const selectedSpeciesForExport = () =>
    summary().species.filter((r) => isIncluded(r));

  const priorityRows = () => summary().species.filter((r) => r.tier === "priority");
  const lowConfRows = () => summary().species.filter((r) => r.tier === "low_confidence");
  const commonRows = () => summary().species.filter((r) => r.tier === "common");

  const handlePickOutputDir = async () => {
    try {
      const picked = await pickFolderDialog({
        title: "选择导出目录",
        initialDir: outputDir() ?? summary().currentDir ?? undefined,
      });
      if (picked != null && picked.trim().length > 0) {
        outputDir.set(picked.trim());
      }
    } catch {
      // 忽略取消
    }
  };

  const runExport = (format: "ebird_csv" | "birdreport_xlsx" | "birdreport_csv" | "html_report") => {
    const api = getTripChecklistApi();
    if (api == null || typeof api.exportChecklist !== "function") {
      exportFeedback.set("导出桥接未就绪");
      exportError.set(true);
      return;
    }
    const selected = selectedSpeciesForExport();
    if (selected.length === 0) {
      exportFeedback.set("未勾选可导出鸟种");
      exportError.set(true);
      return;
    }
    exportBusy.set(true);
    try {
      const latNum = parseFloat(latText().trim());
      const lngNum = parseFloat(lngText().trim());
      const distNum = parseFloat(distanceKm().trim());
      const obsNum = Math.max(1, parseInt(observers().trim(), 10) || 1);
      const res = api.exportChecklist({
        format,
        date: summary().activeDate,
        startTime: startTime().trim() || undefined,
        endTime: endTime().trim() || undefined,
        locationName: locationName().trim(),
        province: province().trim(),
        city: city().trim(),
        district: district().trim(),
        lat: Number.isFinite(latNum) ? latNum : undefined,
        lng: Number.isFinite(lngNum) ? lngNum : undefined,
        protocol: protocol(),
        observers: obsNum,
        allObsReported: allObsReported(),
        distanceKm: Number.isFinite(distNum) && distNum > 0 ? distNum : undefined,
        comments: comments().trim() || undefined,
        fuzzSensitive: fuzzSensitive(),
        recordToLedger: recordToLedger(),
        outputDir: outputDir() ?? undefined,
        items: selected.map((r) => ({
          name: r.name,
          latinName: r.latinName,
          enName: r.enName,
          count: countOf(r),
          note: noteMap()[r.speciesKey] ?? undefined,
          included: true,
        })),
      }) as { ok?: boolean; error?: string; outputPath?: string; rows?: number; ledgerInserted?: number } | null;

      if (res?.ok) {
        const fileName = res.outputPath ? baseNameOf(res.outputPath) : "";
        const ledgerPart = (res.ledgerInserted ?? 0) > 0 ? ` · 入账 ${res.ledgerInserted}` : "";
        exportFeedback.set(`已导出 ${fileName}（${res.rows ?? selected.length} 种${ledgerPart}）`);
        exportError.set(false);
      } else {
        exportFeedback.set(res?.error ?? "导出失败");
        exportError.set(true);
      }
    } finally {
      exportBusy.set(false);
    }
  };

  return (
    <View
      testID="trip-checklist-view"
      style={{ flex: 1, minHeight: 0, minWidth: 0, flexDirection: "column", backgroundColor: token("background") }}
    >
      {/* 顶栏：日期分桶 + 省市县少见度范围 + 名录源 */}
      <View
        testID="trip-toolbar"
        style={{
          flexDirection: "row",
          flexWrap: "wrap",
          alignItems: "center",
          gap: 6,
          paddingHorizontal: 10,
          paddingVertical: 6,
          backgroundColor: token("sidebar"),
          borderBottomWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("border"),
        }}
      >
        <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexWrap: "wrap" }}>
          <Each of={summary().dates} key={(d) => d.date}>
            {(d) => {
              const active = () => summary().activeDate === d().date;
              return (
                <Button
                  testID={"trip-date-" + d().date}
                  size="sm"
                  variant={active() ? "primary" : "secondary"}
                  label={`${d().date} (${d().recognizedCount}/${d().photoCount})`}
                  onPress={() => refreshSummary({ date: d().date })}
                />
              );
            }}
          </Each>
          <If when={summary().dates.length > 1}>
            {() => (
              <Button
                testID="trip-date-all"
                size="sm"
                variant={summary().activeDate === "all" ? "primary" : "ghost"}
                label="全部日期"
                onPress={() => refreshSummary({ date: "all" })}
              />
            )}
          </If>
          <If when={summary().isRemovable}>
            {() => <Badge testID="trip-removable-badge" tone="warning" label="读卡器会话" />}
          </If>
        </View>

        <View style={{ flexGrow: 1, minWidth: 0 }} />

        <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexWrap: "wrap" }}>
          <Dropdown
            testID="trip-region-province"
            size="sm"
            items={provinceOptions()}
            value={province()}
            placeholder="省份"
            onChange={(v) => {
              province.set(v);
              city.set("");
              district.set("");
              refreshSummary({ province: v, city: "", district: "", preserveForm: true });
            }}
          />
          <Dropdown
            testID="trip-region-city"
            size="sm"
            items={cityOptions()}
            value={city()}
            placeholder="地级市"
            onChange={(v) => {
              city.set(v);
              district.set("");
              refreshSummary({ city: v, district: "", preserveForm: true });
            }}
          />
          <Dropdown
            testID="trip-region-county"
            size="sm"
            items={countyOptions()}
            value={district()}
            placeholder="区/县"
            onChange={(v) => {
              district.set(v);
              refreshSummary({ district: v, preserveForm: true });
            }}
          />
          <If when={summary().rarityScopeLabel != null}>
            {() => (
              <Badge
                testID="trip-rarity-scope-badge"
                tone="info"
                label={"名录: " + (summary().rarityScopeLabel ?? "-")}
              />
            )}
          </If>
          <Button
            testID="trip-rarity-manager-btn"
            size="sm"
            variant="ghost"
            icon="sliders"
            label="名录源"
            onPress={() => rarityManagerOpen.set(true)}
          />
          <Button
            testID="trip-refresh-btn"
            size="sm"
            variant="ghost"
            icon="refresh"
            label="刷新"
            onPress={() => refreshSummary({ preserveForm: true })}
          />
        </View>
      </View>

      {/* 主体：左核对清单 + 右行程单导出面板 */}
      <If
        when={summary().species.length > 0 || summary().excluded.length > 0}
        else={
          <View style={{ flex: 1, alignItems: "center", justifyContent: "center", padding: 24 }}>
            <EmptyState
              testID="trip-empty"
              icon="sparkles"
              title={summary().currentDir == null ? "未打开目录" : "当前日期暂无识别鸟种"}
              action={
                summary().currentDir != null ? (
                  <Button
                    testID="trip-empty-recognize-btn"
                    size="sm"
                    variant="primary"
                    label="识别全部照片"
                    onPress={() => {
                      const taskApi = (PittaNative as unknown as { TaskApi?: { recognizeAll?: (f: boolean) => unknown } }).TaskApi;
                      taskApi?.recognizeAll?.(false);
                    }}
                  />
                ) : undefined
              }
            />
          </View>
        }
      >
        {() => (
          <View style={{ flex: 1, minHeight: 0, flexDirection: "row", gap: 8, padding: 8 }}>
            {/* 左栏：三层分级鸟种清单 */}
            <View style={{ flex: 1.6, minWidth: 0, minHeight: 0, flexDirection: "column", gap: 8 }}>
              {/* 筛选芯片条（「全部」排最左） */}
              <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexWrap: "wrap" }}>
                <Button
                  testID="trip-filter-all"
                  size="sm"
                  variant={tierFilter() === "all" ? "primary" : "secondary"}
                  label={"全部 (" + String(summary().species.length) + ")"}
                  onPress={() => tierFilter.set("all")}
                />
                <Button
                  testID="trip-filter-priority"
                  size="sm"
                  variant={tierFilter() === "priority" ? "primary" : "secondary"}
                  label={"重点核对 (" + String(summary().priorityCount) + ")"}
                  onPress={() => tierFilter.set("priority")}
                />
                <Button
                  testID="trip-filter-low"
                  size="sm"
                  variant={tierFilter() === "low_confidence" ? "primary" : "secondary"}
                  label={"低置信 (" + String(summary().lowConfidenceCount) + ")"}
                  onPress={() => tierFilter.set("low_confidence")}
                />
                <Button
                  testID="trip-filter-common"
                  size="sm"
                  variant={tierFilter() === "common" ? "primary" : "secondary"}
                  label={"常见种 (" + String(summary().commonCount) + ")"}
                  onPress={() => tierFilter.set("common")}
                />
                <View style={{ flexGrow: 1 }} />
                <Text testID="trip-selected-count" style={[textStyle("caption", "muted-foreground"), { fontVariant: ["tabular-nums"] }]}>
                  {"将导出 " + String(selectedSpeciesForExport().length) + " / " + String(summary().species.length) + " 种"}
                </Text>
              </View>

              <Scroll style={{ flex: 1, minHeight: 0 }} contentStyle={{ flexDirection: "column", gap: 8, paddingBottom: 12 }}>
                {/* 分区 1：重点核对（保护种 / 地区无记录·罕见·少见 / 个人新种） */}
                <If when={(tierFilter() === "all" || tierFilter() === "priority") && priorityRows().length > 0}>
                  {() => (
                    <View testID="trip-section-priority" style={cardSurface({ padding: 8, gap: 6 })}>
                      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
                        <Text style={textStyle("label", "foreground", "600")}>
                          {"重点核对 (" + String(priorityRows().length) + ")"}
                        </Text>
                        <If when={summary().priorityUnverifiedCount > 0}>
                          {() => <Badge tone="warning" label={"待核 " + String(summary().priorityUnverifiedCount)} />}
                        </If>
                      </View>
                      <Each of={priorityRows()} key={(r) => r.speciesKey}>
                        {(r) => (
                          <TripSpeciesItemRow
                            row={r}
                            included={() => isIncluded(r())}
                            countValue={() => countOf(r())}
                            onToggleInclude={() => toggleInclude(r())}
                            onChangeCount={(n) => setCount(r(), n)}
                            onConfirm={() => runDecide("confirm", r())}
                            onReassign={() => openReassign(r())}
                            onExclude={() => runDecide("exclude", r())}
                          />
                        )}
                      </Each>
                    </View>
                  )}
                </If>

                {/* 分区 2：低置信轻提示（允许直接带出） */}
                <If when={(tierFilter() === "all" || tierFilter() === "low_confidence") && lowConfRows().length > 0}>
                  {() => (
                    <View testID="trip-section-low" style={cardSurface({ padding: 8, gap: 6 })}>
                      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
                        <Text style={textStyle("label", "foreground", "600")}>
                          {"低置信提示 (" + String(lowConfRows().length) + ")"}
                        </Text>
                        <Badge tone="warning" label="默认带出" />
                      </View>
                      <Each of={lowConfRows()} key={(r) => r.speciesKey}>
                        {(r) => (
                          <TripSpeciesItemRow
                            row={r}
                            included={() => isIncluded(r())}
                            countValue={() => countOf(r())}
                            onToggleInclude={() => toggleInclude(r())}
                            onChangeCount={(n) => setCount(r(), n)}
                            onConfirm={() => runDecide("confirm", r())}
                            onReassign={() => openReassign(r())}
                            onExclude={() => runDecide("exclude", r())}
                          />
                        )}
                      </Each>
                    </View>
                  )}
                </If>

                {/* 分区 3：高置信常见种（默认采纳） */}
                <If when={(tierFilter() === "all" || tierFilter() === "common") && commonRows().length > 0}>
                  {() => (
                    <View testID="trip-section-common" style={cardSurface({ padding: 8, gap: 6 })}>
                      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
                        <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
                          <Text style={textStyle("label", "foreground", "600")}>
                            {"高置信常见种 (" + String(commonRows().length) + ")"}
                          </Text>
                          <Badge tone="success" label="默认采纳" />
                        </View>
                        <Button
                          size="sm"
                          variant="ghost"
                          label={commonExpanded() ? "收起" : "展开"}
                          onPress={() => commonExpanded.set(!commonExpanded())}
                        />
                      </View>
                      <If when={commonExpanded()}>
                        {() => (
                          <View style={{ flexDirection: "column", gap: 4 }}>
                            <Each of={commonRows()} key={(r) => r.speciesKey}>
                              {(r) => (
                                <TripSpeciesItemRow
                                  row={r}
                                  included={() => isIncluded(r())}
                                  countValue={() => countOf(r())}
                                  onToggleInclude={() => toggleInclude(r())}
                                  onChangeCount={(n) => setCount(r(), n)}
                                  onConfirm={() => runDecide("confirm", r())}
                                  onReassign={() => openReassign(r())}
                                  onExclude={() => runDecide("exclude", r())}
                                />
                              )}
                            </Each>
                          </View>
                        )}
                      </If>
                    </View>
                  )}
                </If>

                {/* 已排除物种折叠区 */}
                <If when={summary().excluded.length > 0}>
                  {() => (
                    <View testID="trip-section-excluded" style={cardSurface({ padding: 8, gap: 6 })}>
                      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
                        <Text style={textStyle("caption", "muted-foreground", "600")}>
                          {"已排除 (" + String(summary().excluded.length) + ")"}
                        </Text>
                        <Button
                          size="sm"
                          variant="ghost"
                          label={excludedExpanded() ? "收起" : "展开"}
                          onPress={() => excludedExpanded.set(!excludedExpanded())}
                        />
                      </View>
                      <If when={excludedExpanded()}>
                        {() => (
                          <View style={{ flexDirection: "column", gap: 4 }}>
                            <Each of={summary().excluded} key={(r) => r.speciesKey}>
                              {(r) => (
                                <View style={[insetSurface({ padding: 6 }), { flexDirection: "row", alignItems: "center", justifyContent: "space-between" }]}>
                                  <Text style={textStyle("caption", "muted-foreground")}>
                                    {r().name + " · " + String(r().photoCount) + " 张"}
                                  </Text>
                                  <Button
                                    testID={"trip-unexclude-" + r().speciesKey}
                                    size="sm"
                                    variant="secondary"
                                    label="恢复"
                                    onPress={() => runDecide("unexclude", r())}
                                  />
                                </View>
                              )}
                            </Each>
                          </View>
                        )}
                      </If>
                    </View>
                  )}
                </If>
              </Scroll>
            </View>

            {/* 右栏：行程单元数据与一键导出 */}
            <View style={{ flex: 1, minWidth: 280, maxWidth: 390, minHeight: 0, flexDirection: "column" }}>
              <Scroll style={{ flex: 1, minHeight: 0 }} contentStyle={{ flexDirection: "column", gap: 8, paddingBottom: 12 }}>
                <View testID="trip-export-panel" style={cardSurface({ padding: 10, gap: 8 })}>
                  <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
                    <Text style={textStyle("label", "foreground", "600")}>{"观鸟行程单"}</Text>
                    <Text style={[textStyle("caption", "muted-foreground"), { fontVariant: ["tabular-nums"] }]}>
                      {summary().activeDate}
                    </Text>
                  </View>

                  <View style={{ flexDirection: "column", gap: 6 }}>
                    <Text style={textStyle("caption", "muted-foreground")}>{"观测地点"}</Text>
                    <DialogInput
                      testID="trip-meta-location"
                      value={locationName()}
                      placeholder="观测点名称"
                      onChange={(v) => locationName.set(v)}
                    />
                  </View>

                  <View style={{ flexDirection: "row", gap: 6 }}>
                    <View style={{ flex: 1, gap: 4 }}>
                      <Text style={textStyle("caption", "muted-foreground")}>{"开始时间"}</Text>
                      <DialogInput
                        testID="trip-meta-start"
                        value={startTime()}
                        placeholder="HH:MM"
                        onChange={(v) => startTime.set(v)}
                      />
                    </View>
                    <View style={{ flex: 1, gap: 4 }}>
                      <Text style={textStyle("caption", "muted-foreground")}>{"结束时间"}</Text>
                      <DialogInput
                        testID="trip-meta-end"
                        value={endTime()}
                        placeholder="HH:MM"
                        onChange={(v) => endTime.set(v)}
                      />
                    </View>
                    <View style={{ width: 64, gap: 4 }}>
                      <Text style={textStyle("caption", "muted-foreground")}>{"人数"}</Text>
                      <DialogInput
                        testID="trip-meta-observers"
                        value={observers()}
                        placeholder="1"
                        onChange={(v) => observers.set(v)}
                      />
                    </View>
                  </View>

                  <View style={{ flexDirection: "row", gap: 6 }}>
                    <View style={{ flex: 1, gap: 4 }}>
                      <Text style={textStyle("caption", "muted-foreground")}>{"纬度"}</Text>
                      <DialogInput
                        testID="trip-meta-lat"
                        value={latText()}
                        placeholder="-"
                        onChange={(v) => latText.set(v)}
                      />
                    </View>
                    <View style={{ flex: 1, gap: 4 }}>
                      <Text style={textStyle("caption", "muted-foreground")}>{"经度"}</Text>
                      <DialogInput
                        testID="trip-meta-lng"
                        value={lngText()}
                        placeholder="-"
                        onChange={(v) => lngText.set(v)}
                      />
                    </View>
                  </View>

                  <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <Text style={textStyle("caption", "muted-foreground")}>{"观测方式"}</Text>
                    <OptionChips
                      testID="trip-meta-protocol"
                      label="观测方式"
                      value={protocol()}
                      options={PROTOCOL_OPTIONS}
                      onChange={(v) => protocol.set(v)}
                    />
                  </View>

                  <If when={protocol() === "Traveling"}>
                    {() => (
                      <View style={{ flexDirection: "column", gap: 4 }}>
                        <Text style={textStyle("caption", "muted-foreground")}>{"样线距离 (km)"}</Text>
                        <DialogInput
                          testID="trip-meta-distance"
                          value={distanceKm()}
                          placeholder="0.0"
                          onChange={(v) => distanceKm.set(v)}
                        />
                      </View>
                    )}
                  </If>

                  <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <Text style={textStyle("caption", "muted-foreground")}>{"完整清单"}</Text>
                    <OptionChips
                      testID="trip-meta-complete"
                      label="完整清单"
                      value={allObsReported() ? "yes" : "no"}
                      options={BOOL_OPTIONS}
                      onChange={(v) => allObsReported.set(v === "yes")}
                    />
                  </View>

                  <View style={{ flexDirection: "column", gap: 4 }}>
                    <Text style={textStyle("caption", "muted-foreground")}>{"行程备注"}</Text>
                    <DialogInput
                      testID="trip-meta-comments"
                      value={comments()}
                      placeholder="-"
                      onChange={(v) => comments.set(v)}
                    />
                  </View>

                  <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 6 }}>
                    <CompactSwitchPill
                      testID="trip-opt-fuzz"
                      label="保护种脱敏"
                      checked={fuzzSensitive()}
                      onChange={(v) => fuzzSensitive.set(v)}
                    />
                    <CompactSwitchPill
                      testID="trip-opt-ledger"
                      label="记入本地台账"
                      checked={recordToLedger()}
                      onChange={(v) => recordToLedger.set(v)}
                    />
                    <Button
                      testID="trip-opt-dir"
                      size="sm"
                      variant="ghost"
                      icon="folder"
                      label={outputDir() != null ? baseNameOf(outputDir()!) || outputDir()! : "导出目录"}
                      onPress={() => void handlePickOutputDir()}
                    />
                  </View>

                  {/* 导出动作区 */}
                  <View style={{ flexDirection: "column", gap: 6, marginTop: 4 }}>
                    <View style={{ flexDirection: "row", gap: 6 }}>
                      <View style={{ flex: 1 }}>
                        <Button
                          testID="trip-export-ebird"
                          size="sm"
                          variant="primary"
                          icon="upload"
                          label="导出 eBird CSV"
                          block
                          busy={exportBusy()}
                          disabled={selectedSpeciesForExport().length === 0}
                          onPress={() => runExport("ebird_csv")}
                        />
                      </View>
                      <View style={{ flex: 1 }}>
                        <Button
                          testID="trip-export-birdreport-xlsx"
                          size="sm"
                          variant="primary"
                          icon="upload"
                          label="记录中心 XLSX"
                          block
                          busy={exportBusy()}
                          disabled={selectedSpeciesForExport().length === 0}
                          onPress={() => runExport("birdreport_xlsx")}
                        />
                      </View>
                    </View>
                    <View style={{ flexDirection: "row", gap: 6 }}>
                      <View style={{ flex: 1 }}>
                        <Button
                          testID="trip-export-birdreport-csv"
                          size="sm"
                          variant="secondary"
                          label="记录中心 CSV"
                          block
                          busy={exportBusy()}
                          disabled={selectedSpeciesForExport().length === 0}
                          onPress={() => runExport("birdreport_csv")}
                        />
                      </View>
                      <View style={{ flex: 1 }}>
                        <Button
                          testID="trip-export-html"
                          size="sm"
                          variant="secondary"
                          label="离线 HTML"
                          block
                          busy={exportBusy()}
                          disabled={selectedSpeciesForExport().length === 0}
                          onPress={() => runExport("html_report")}
                        />
                      </View>
                    </View>
                  </View>

                  <If when={exportFeedback().length > 0}>
                    {() => (
                      <Text
                        testID="trip-export-feedback"
                        style={textStyle("caption", exportError() ? "destructive" : "primary")}
                      >
                        {exportFeedback()}
                      </Text>
                    )}
                  </If>

                  <If when={(pluginStatus()?.externalRecordExporters.length ?? 0) > 0}>
                    {() => (
                      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4, marginTop: 2 }}>
                        <Text style={textStyle("caption", "muted-foreground")}>{"已扩展导出器:"}</Text>
                        <Each of={pluginStatus()!.externalRecordExporters} key={(e) => e.pluginId}>
                          {(e) => <Badge tone="info" label={e().name} />}
                        </Each>
                      </View>
                    )}
                  </If>
                </View>
              </Scroll>
            </View>
          </View>
        )}
      </If>

      {/* 物种改判浮层 */}
      <If when={reassignTarget() != null}>
        {() => (
          <View
            testID="trip-reassign-backdrop"
            style={{
              position: "absolute",
              top: 0,
              left: 0,
              right: 0,
              bottom: 0,
              alignItems: "center",
              justifyContent: "center",
              backgroundColor: "rgba(0,0,0,0.45)",
              zIndex: 50,
            }}
          >
            <View
              testID="trip-reassign-modal"
              style={{
                width: 420,
                maxHeight: 440,
                padding: 12,
                gap: 8,
                borderRadius: RADIUS.outer,
                backgroundColor: token("card"),
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: token("border"),
                boxShadow: floatingShadow(),
              }}
            >
              <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
                <Text style={textStyle("label", "foreground", "600")}>
                  {"改判：" + (reassignTarget()?.name ?? "")}
                </Text>
                <Button size="sm" variant="ghost" label="关闭" onPress={() => reassignTarget.set(null)} />
              </View>
              <CompositeInput
                testID="trip-reassign-search"
                size="sm"
                value={reassignQuery()}
                placeholder="中文名 / 拼音 / 学名 / eBird 码"
                label="搜索目标鸟种"
                onChange={updateReassignQuery}
              />
              <Scroll style={{ maxHeight: 280 }} contentStyle={{ flexDirection: "column", gap: 4 }}>
                <Each of={reassignHits()} key={(h) => h.cnName + "|" + h.latinName}>
                  {(h) => (
                    <View
                      testID={"trip-reassign-opt-" + h().cnName}
                      accessible
                      role="button"
                      focusable
                      onPress={() => {
                        const target = reassignTarget();
                        if (target != null) {
                          runDecide("reassign", target, h());
                          reassignTarget.set(null);
                        }
                      }}
                      style={[
                        insetSurface({ padding: 6 }),
                        { flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 },
                      ]}
                      hoverStyle={{ backgroundColor: token("selection") }}
                    >
                      <View style={{ flex: 1, minWidth: 0 }}>
                        <Text style={textStyle("label", "foreground", "500")}>{h().cnName}</Text>
                        <Text style={textStyle("caption", "muted-foreground")}>{h().latinName}</Text>
                      </View>
                      <If when={h().protection != null}>
                        {() => <Badge tone="warning" label={h().protection ?? ""} />}
                      </If>
                    </View>
                  )}
                </Each>
              </Scroll>
            </View>
          </View>
        )}
      </If>

      {/* 名录源热更新弹窗 */}
      <If when={rarityManagerOpen()}>
        {() => (
          <TripRarityManagerDialog
            onClose={() => rarityManagerOpen.set(false)}
            onUpdated={() => {
              pluginStatus.set(readTripPluginStatus());
              refreshSummary({ preserveForm: true });
            }}
          />
        )}
      </If>
    </View>
  );
}

/** 激活内置可更新观鸟插件：单日观鸟行程与地区少见度。 */
export function activateTripChecklist(api: PittaHostApi): void {
  const CenterComp: Component = () => <TripChecklistView api={api} />;
  const ManagerDialogComp: Component = () => (
    <TripRarityManagerDialog onClose={() => api.closeDialog()} />
  );

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: TRIP_CENTER_SLOT,
    title: "行程单",
    kind: "center_view",
    order: 35,
    render: CenterComp,
  });

  api.registerDialog({
    pluginId: PLUGIN_ID,
    slotId: TRIP_RARITY_MANAGER_SLOT,
    title: "地区少见度名录源",
    render: ManagerDialogComp,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "view.open_trip_checklist",
    label: "打开本次观鸟行程单",
    group: "CommandPalette",
    shortcut: "Alt+4",
    priority: 52,
    run: () => api.openCenterView(TRIP_CENTER_SLOT),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "trip.manage_rarity_pack",
    label: "管理地区少见度名录包",
    group: "CommandPalette",
    priority: 41,
    run: () => api.openDialog(TRIP_RARITY_MANAGER_SLOT, PLUGIN_ID),
  });

  const currentCenterPanel = (): string => {
    const c = shellUi.layout().center;
    return c.type === "tabs" ? (c.panels[c.activeIndex ?? 0] ?? "") : "";
  };

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "rail-view-trip-checklist",
    testID: "rail-view-trip-checklist",
    menuId: "birding",
    icon: "clipboardList",
    label: "本次行程单",
    anchor: "before:menu-birding-species",
    order: 5,
    checked: () => currentCenterPanel() === TRIP_CENTER_SLOT || shellUi.view() === TRIP_CENTER_SLOT,
    run: () => api.openCenterView(TRIP_CENTER_SLOT),
  });
}
