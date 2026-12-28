// 五维观鸟名录与核验视图：总览 / 新鸟种(N) / 生涯鸟种 / 时间 / 地区。
// 优先对接 @stats-core 发布的 StateApi.birding* 契约；旧桥或故事测试环境平滑降级至 StateApi.species()。
// 严守 Pitta UI 规范：零中点、零硬编码 hex、字号 12/13/14px、边框 0/0.5px、1366x768 零溢出、仅聚焦卡片高亮主色「是」按钮。
import { cleanup, effect, Image, keymap, List, Scroll, signal, Text, token, View } from "nsh";
import { PluginApi, StateApi } from "pitta-native";
import { Badge, Button, CompositeInput, EmptyState, Icon } from "../../kit";
import { floatingShadow, HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import {
  decideBirdingSpecies,
  exportBirdingHtmlReportAsync,
  exportRecordsXlsx,
  exportRepresentativeMediaPack,
  overrideBirdingRecord,
  readBirdingConfirmed,
  readBirdingOverview,
  readBirdingPending,
  readBirdingRegions,
  readBirdingSpeciesDetail,
  readBirdingTimeline,
  shellUi,
  type BirdingConfirmedItem,
  type BirdingConfirmedResponse,
  type BirdingOverview,
  type BirdingPendingCard,
  type BirdingPendingResponse,
  type BirdingPhotoSample,
  type BirdingRegionsResponse,
  type BirdingSpeciesDetail,
  type BirdingSpeciesRecord,
  type BirdingTimelineResponse,
  type Snapshot,
} from "../state";
import { pickFolderDialog } from "../folderPicker";
import { baseNameOf } from "../pathUtils";
import { openPluginDialogBySlot } from "../plugins";
import { isHostedDialog } from "../dialogs/DialogHost";
import { suppressNextKeymapDispatchThisTurn } from "../keymap/dispatcher";
import { subscribeStateBus } from "../stateBus";
import { insetSurface, shellFocus, textStyle } from "../style";
import { dispatchState } from "../zones/commands";
import {
  buildConfirmedViewModel,
  buildOverviewViewModel,
  buildPendingViewModel,
  buildRegionsViewModel,
  buildSpeciesDetailViewModel,
  buildTimelineViewModel,
  chunkIntoRows,
  cleanDisplayPath,
  columnsForSpeciesWidth,
  computeBarHeightPx,
  computeRegionRatioPct,
  effectiveRecordCountOf,
  EMPTY_SPECIES,
  emptySpacerKeys,
  filterAndSortRegionSpecies,
  filterConfirmedItems,
  filterPendingCards,
  filterSpecies,
  formatCardStatsLine,
  formatRegionCountryMeta,
  formatRegionProvinceMeta,
  groupSpeciesByDate,
  groupSpeciesByLocation,
  hasBackendBirdingData,
  nextFocusIndex,
  nextRegionSort,
  nextSortMode,
  normalizeSpecies,
  protectionTone,
  regionPlaceBuckets,
  regionQuickFilterCounts,
  regionSortLabelOf,
  resolveDefaultSpeciesTab,
  sortLabelOf,
  type RegionSpeciesFilter,
  type RegionSpeciesSort,
  type SpeciesCategoryFilter,
  type SpeciesData,
  type SpeciesEntry,
  type SpeciesSample,
  type SpeciesSortMode,
  type SpeciesViewTab,
} from "./speciesViewModel";

export {
  filterSpecies,
  groupSpeciesByDate,
  groupSpeciesByLocation,
  normalizeSpecies,
  type SpeciesCategoryFilter,
  type SpeciesData,
  type SpeciesEntry,
  type SpeciesSample,
  type SpeciesSortMode,
  type SpeciesViewTab,
};

type CatalogCandidate = {
  cnName: string;
  latinName: string;
  family: string;
  protection: string | null;
};

type ReassignTarget =
  | { kind: "species"; speciesKey: string; displayName: string; fromBackend: boolean }
  | { kind: "record"; speciesKey: string; displayName: string; day: string; place: string };

/** 测试注入数据：设置后视图不再读取 StateApi.species() / birding*()。 */
const speciesOverride = signal<SpeciesData | null>(null);

/** 测试用：注入固定物种数据；传 null 恢复读取真实接口。 */
export function setSpeciesForTest(data: SpeciesData | null): void {
  speciesOverride.set(data);
}

/** 读取物种数据：接口缺失、抛错或返回异常时回落为空。 */
export function readSpecies(): SpeciesData {
  const overridden = speciesOverride();
  if (overridden != null) return overridden;
  try {
    const api = StateApi as unknown as { species?: () => unknown };
    if (typeof api.species !== "function") return EMPTY_SPECIES;
    return normalizeSpecies(api.species());
  } catch {
    return EMPTY_SPECIES;
  }
}

function readSampleThumbPath(sample: BirdingPhotoSample | null | undefined): string | null {
  if (sample == null) return null;
  const direct = cleanDisplayPath(sample.thumbPath);
  if (direct != null) return direct;
  if (typeof sample.itemIndex === "number" && sample.itemIndex >= 0) {
    try {
      const api = StateApi as unknown as { thumbnailPath?: (i: number) => unknown };
      if (typeof api.thumbnailPath === "function") {
        const p = api.thumbnailPath(sample.itemIndex);
        const cleaned = cleanDisplayPath(typeof p === "string" ? p : null);
        if (cleaned != null) return cleaned;
      }
    } catch {
      // 忽略缩略图路径读取异常
    }
  }
  return null;
}

function openSampleInPreview(sample: BirdingPhotoSample | null | undefined): void {
  if (sample == null || typeof sample.itemIndex !== "number" || sample.itemIndex < 0) return;
  dispatchState({ kind: "SelectSingle", index: sample.itemIndex });
  dispatchState({ kind: "SetViewMode", mode: "preview" });
}

function searchCatalogSafe(query: string): CatalogCandidate[] {
  try {
    const api = PluginApi as unknown as { catalogSearch?: (q: string, limit: number) => unknown };
    if (typeof api.catalogSearch !== "function") return [];
    const raw = api.catalogSearch(query, 12) as { items?: unknown } | null;
    if (raw == null || !Array.isArray(raw.items)) return [];
    const out: CatalogCandidate[] = [];
    for (const row of raw.items) {
      if (row == null || typeof row !== "object") continue;
      const rec = row as { cnName?: unknown; latinName?: unknown; family?: unknown; protection?: unknown };
      if (typeof rec.cnName !== "string" || rec.cnName.trim().length === 0) continue;
      out.push({
        cnName: rec.cnName.trim(),
        latinName: typeof rec.latinName === "string" ? rec.latinName.trim() : "",
        family: typeof rec.family === "string" ? rec.family.trim() : "",
        protection: typeof rec.protection === "string" && rec.protection.trim().length > 0 ? rec.protection.trim() : null,
      });
    }
    return out;
  } catch {
    return [];
  }
}

function todayCompactStamp(): string {
  const now = new Date();
  const y = String(now.getFullYear());
  const m = String(now.getMonth() + 1).padStart(2, "0");
  const d = String(now.getDate()).padStart(2, "0");
  return y + m + d;
}

function joinExportPath(dir: string | null | undefined, leaf: string): string {
  const base = typeof dir === "string" ? dir.trim().replace(/[\\/]+$/, "") : "";
  if (base.length === 0) return leaf;
  const sep = base.includes("\\") ? "\\" : "/";
  return base + sep + leaf;
}

/** 导出操作区紧凑复选开关芯片（0.5px 边框、无障碍 checked 态）。 */
function ExportPrivacyToggleChip(props: {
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
        height: 26,
        paddingHorizontal: 8,
        borderRadius: RADIUS.inner,
        flexDirection: "row",
        alignItems: "center",
        gap: 6,
        backgroundColor: props.checked ? token("selection") : token("pitta-button"),
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: props.checked ? token("primary") : token("border"),
      }}
      hoverStyle={{ backgroundColor: props.checked ? token("selection") : token("accent") }}
    >
      <View
        style={{
          width: 14,
          height: 14,
          borderRadius: 3,
          alignItems: "center",
          justifyContent: "center",
          backgroundColor: props.checked ? token("primary") : "transparent",
          borderWidth: props.checked ? 0 : HAIRLINE,
          borderStyle: "solid",
          borderColor: token("pitta-input"),
        }}
      >
        <If when={props.checked}>
          <Icon name="check" size={10} color={token("primary-foreground")} />
        </If>
      </View>
      <Text
        style={{
          fontSize: TEXT.caption,
          fontWeight: props.checked ? "600" : "400",
          color: props.checked ? token("primary") : token("foreground"),
        }}
      >
        {props.label}
      </Text>
    </View>
  );
}

/** 轻量无阴影卡片容器（0.5px 边框、4px 圆角、无左缘彩色竖条）。 */
function flatCardStyle(extra?: { padding?: number; gap?: number }) {
  return {
    flexDirection: "column" as const,
    padding: extra?.padding ?? 10,
    gap: extra?.gap ?? 6,
    borderRadius: RADIUS.inner,
    backgroundColor: token("card"),
    borderWidth: HAIRLINE,
    borderStyle: "solid" as const,
    borderColor: token("border"),
  };
}

/** 快捷键微键帽。 */
function KeyHint(props: { keys: string; label: string }) {
  return (
    <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexShrink: 0 }}>
      <View
        style={{
          paddingHorizontal: 5,
          paddingVertical: 1,
          borderRadius: RADIUS.inner,
          borderWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("border"),
          backgroundColor: token("background"),
        }}
      >
        <Text style={[textStyle("caption", "foreground", "500"), { fontVariant: ["tabular-nums"] }]}>
          {props.keys}
        </Text>
      </View>
      <Text style={textStyle("caption", "muted-foreground")}>{props.label}</Text>
    </View>
  );
}

/** 总览指标小卡（0.5px 边框、无左边缘彩条、tabular-nums）。 */
function OverviewStatCard(props: {
  testID: string;
  label: string;
  value: string;
  sub?: string;
  accent?: boolean;
  onPress?: () => void;
}) {
  return (
    <View
      testID={props.testID}
      accessible={props.onPress != null}
      role={props.onPress != null ? "button" : undefined}
      onPress={props.onPress}
      style={[
        flatCardStyle({ padding: 10, gap: 4 }),
        { flex: 1, minWidth: 0 },
      ]}
      hoverStyle={props.onPress != null ? { borderColor: token("primary") } : undefined}
    >
      <Text style={[textStyle("caption", "muted-foreground", "500"), { numberOfLines: 1, textOverflow: "ellipsis" }]}>
        {props.label}
      </Text>
      <Text
        style={[
          textStyle("body", props.accent ? "primary" : "foreground", "600"),
          { fontVariant: ["tabular-nums"], numberOfLines: 1, textOverflow: "ellipsis" },
        ]}
      >
        {props.value}
      </Text>
      <If when={props.sub != null && props.sub !== ""}>
        {() => (
          <Text style={[textStyle("caption", "muted-foreground"), { numberOfLines: 1, textOverflow: "ellipsis", fontVariant: ["tabular-nums"] }]}>
            {props.sub ?? ""}
          </Text>
        )}
      </If>
    </View>
  );
}

const SUB_SLOTS: readonly number[] = [0, 1, 2];

/** 新鸟种核验卡片（1 主图 + 3 小图固定槽位，高度严格对齐；仅当前聚焦卡片高亮主色「是」按钮）。 */
function PendingSpeciesCard(props: {
  card: () => BirdingPendingCard;
  flatIndex: () => number;
  focused: () => boolean;
  filtered: () => boolean;
  onFocusCard: () => void;
  onFilter: () => void;
  onConfirm: () => void;
  onRename: () => void;
  onExclude: () => void;
}) {
  const item = () => props.card();
  const idx = () => props.flatIndex();
  const mainSample = () => item().mainSample ?? item().samples[0] ?? null;
  const subSamples = () => {
    const extras = item().extraSamples;
    return extras.length > 0 ? extras.slice(0, 3) : item().samples.slice(1, 4);
  };
  const mainThumb = () => readSampleThumbPath(mainSample());
  const highlighted = () => props.focused() || props.filtered();
  const statsLine = () =>
    formatCardStatsLine(item().photoCount, item().days, item().confidence, item().firstDate ?? item().lastDate);

  return (
    <View
      testID={"species-row-" + String(idx())}
      accessible
      role="button"
      focusable
      accessibilityState={{ selected: highlighted() }}
      accessibilityLabel={item().name + " " + String(item().photoCount) + " 张"}
      onPress={() => {
        props.onFocusCard();
        props.onFilter();
      }}
      style={[
        flatCardStyle({ padding: 8, gap: 6 }),
        {
          flex: 1,
          minWidth: 0,
          backgroundColor: props.filtered() ? token("selection") : token("card"),
          borderWidth: highlighted() ? 0 : HAIRLINE,
          borderColor: token("border"),
          outlineWidth: highlighted() ? 2 : 0,
          outlineColor: highlighted() ? token("primary") : "transparent",
          outlineStyle: "solid",
          outlineOffset: -2,
        },
      ]}
      hoverStyle={{ borderColor: highlighted() ? "transparent" : token("zone-a-hover-border") }}
    >
      <View
        testID={"species-cover-" + String(idx())}
        accessible
        role="button"
        accessibilityLabel={"查看 " + item().name + " 代表照"}
        onPress={() => {
          props.onFocusCard();
          const ms = mainSample();
          if (ms != null && ms.itemIndex != null) {
            openSampleInPreview(ms);
          } else {
            props.onFilter();
          }
        }}
        style={{
          position: "relative",
          width: "100%",
          aspectRatio: 1.5,
          minHeight: 0,
          alignItems: "center",
          justifyContent: "center",
          overflow: "hidden",
          borderRadius: RADIUS.inner,
          backgroundColor: token("zone-a-well"),
        }}
      >
        <If when={mainThumb() != null} else={<Icon name="image" size={18} color={token("zone-a-ink-muted")} />}>
          {() => (
            <Image
              testID={"species-cover-img-" + String(idx())}
              src={mainThumb() ?? ""}
              style={{
                position: "absolute",
                top: 0,
                left: 0,
                right: 0,
                bottom: 0,
                objectFit: "cover",
              }}
            />
          )}
        </If>
        <View
          accessible={false}
          style={{
            position: "absolute",
            top: 6,
            left: 6,
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            gap: 3,
            pointerEvents: "none",
          }}
        >
          <View
            testID={"species-lifer-" + String(idx())}
            style={{
              height: 18,
              paddingHorizontal: 5,
              justifyContent: "center",
              borderRadius: RADIUS.inner,
              backgroundColor: token("pitta-success"),
            }}
          >
            <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("pitta-success-foreground") }}>{"新种"}</Text>
          </View>
          <If when={item().protection != null && (item().protection ?? "").length > 0}>
            {() => (
              <View
                testID={"species-protection-" + String(idx())}
                style={{
                  height: 18,
                  paddingHorizontal: 5,
                  justifyContent: "center",
                  borderRadius: RADIUS.inner,
                  backgroundColor:
                    protectionTone(item().protection ?? "") === "danger"
                      ? token("pitta-danger")
                      : token("pitta-warning"),
                }}
              >
                <Text
                  style={{
                    fontSize: TEXT.caption,
                    fontWeight: "600",
                    color:
                      protectionTone(item().protection ?? "") === "danger"
                        ? token("pitta-danger-foreground")
                        : token("pitta-warning-foreground"),
                  }}
                >
                  {item().protection ?? ""}
                </Text>
              </View>
            )}
          </If>
        </View>
      </View>

      <If when={subSamples().length > 0}>
      <View style={{ flexDirection: "row", alignItems: "center", gap: 4, height: 40 }}>
        <Each of={SUB_SLOTS} key={(slot) => String(slot)}>
          {(slot) => {
            const sub = () => subSamples()[slot()] ?? null;
            const subThumb = () => readSampleThumbPath(sub());
            return (
              <View
                testID={sub() != null ? "species-sub-" + String(idx()) + "-" + String(slot()) : undefined}
                accessible={sub() != null}
                role={sub() != null ? "button" : undefined}
                accessibilityLabel={sub() != null ? "预览 " + item().name + " 样本 " + String(slot() + 2) : undefined}
                onPress={() => {
                  const s = sub();
                  if (s != null) {
                    props.onFocusCard();
                    openSampleInPreview(s);
                  }
                }}
                style={{
                  flex: 1,
                  minWidth: 0,
                  height: 40,
                  position: "relative",
                  alignItems: "center",
                  justifyContent: "center",
                  overflow: "hidden",
                  borderRadius: RADIUS.inner,
                  backgroundColor: token("zone-a-well"),
                }}
              >
                <If
                  when={subThumb() != null}
                  else={
                    <If when={sub() != null}>
                      {() => <Icon name="image" size={13} color={token("zone-a-ink-muted")} />}
                    </If>
                  }
                >
                  {() => (
                    <Image
                      src={subThumb() ?? ""}
                      style={{
                        position: "absolute",
                        top: 0,
                        left: 0,
                        right: 0,
                        bottom: 0,
                        objectFit: "cover",
                      }}
                    />
                  )}
                </If>
              </View>
            );
          }}
        </Each>
      </View>
      </If>

      <View style={{ flexDirection: "column", gap: 2, paddingHorizontal: 2 }}>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 4, height: 19 }}>
          <Text
            testID={"species-name-" + String(idx())}
            style={[
              { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" },
              textStyle("label", "foreground", "600"),
            ]}
          >
            {item().name}
          </Text>
          <If when={item().family != null && (item().family ?? "").length > 0}>
            {() => <Badge testID={"species-family-" + String(idx())} label={item().family ?? ""} tone="neutral" />}
          </If>
        </View>
        <View style={{ height: 16, justifyContent: "center" }}>
          <Text
            testID={"species-latin-" + String(idx())}
            style={{
              fontSize: TEXT.caption,
              fontStyle: "italic",
              color: token("muted-foreground"),
              numberOfLines: 1,
              textOverflow: "ellipsis",
            }}
          >
            {item().latinName ?? ""}
          </Text>
        </View>
        <View style={{ height: 16, justifyContent: "center" }}>
          <Text
            testID={"species-count-" + String(idx())}
            style={[
              { fontVariant: ["tabular-nums"], numberOfLines: 1, textOverflow: "ellipsis" },
              textStyle("caption", "muted-foreground"),
            ]}
          >
            {statsLine()}
          </Text>
        </View>
      </View>

      <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
        <View style={{ flex: 1, minWidth: 0 }}>
          <Button
            testID={"species-confirm-" + String(idx())}
            label="是"
            size="sm"
            block
            variant={props.focused() ? "primary" : "secondary"}
            onPress={() => {
              props.onFocusCard();
              props.onConfirm();
            }}
          />
        </View>
        <View style={{ flex: 1, minWidth: 0 }}>
          <Button
            testID={"species-rename-" + String(idx())}
            label="改为"
            size="sm"
            block
            variant="secondary"
            onPress={() => {
              props.onFocusCard();
              props.onRename();
            }}
          />
        </View>
        <View style={{ flex: 1, minWidth: 0 }}>
          <Button
            testID={"species-exclude-" + String(idx())}
            label="不算"
            size="sm"
            block
            variant="ghost"
            onPress={() => {
              props.onFocusCard();
              props.onExclude();
            }}
          />
        </View>
      </View>
    </View>
  );
}

/** 生涯鸟种卡片（点击进入单物种日期+地点观鸟记录详情）。 */
function ConfirmedSpeciesCard(props: {
  item: () => BirdingConfirmedItem;
  flatIndex: () => number;
  onOpenDetail: () => void;
}) {
  const sp = () => props.item();
  const idx = () => props.flatIndex();
  const thumb = () => readSampleThumbPath(sp().mainSample);
  const statsText = () => {
    const parts: string[] = [String(sp().photoCount) + " 张"];
    if (sp().recordCount > 0) parts.push(String(sp().recordCount) + " 条记录");
    if (sp().days > 0) parts.push(String(sp().days) + " 天");
    return parts.join(" / ");
  };

  return (
    <View
      testID={"species-lifelist-row-" + String(idx())}
      accessible
      role="button"
      focusable
      accessibilityLabel={sp().name}
      onPress={props.onOpenDetail}
      style={[flatCardStyle({ padding: 8, gap: 6 }), { flex: 1, minWidth: 0 }]}
      hoverStyle={{ borderColor: token("primary") }}
      focusStyle={shellFocus()}
    >
      <View
        style={{
          position: "relative",
          width: "100%",
          aspectRatio: 1.5,
          minHeight: 0,
          alignItems: "center",
          justifyContent: "center",
          overflow: "hidden",
          borderRadius: RADIUS.inner,
          backgroundColor: token("zone-a-well"),
        }}
      >
        <If when={thumb() != null} else={<Icon name="image" size={18} color={token("zone-a-ink-muted")} />}>
          {() => (
            <Image
              src={thumb() ?? ""}
              style={{ position: "absolute", top: 0, left: 0, right: 0, bottom: 0, objectFit: "cover" }}
            />
          )}
        </If>
        <If when={sp().protection != null && (sp().protection ?? "").length > 0}>
          {() => (
            <View
              style={{
                position: "absolute",
                top: 6,
                left: 6,
                height: 18,
                paddingHorizontal: 5,
                justifyContent: "center",
                borderRadius: RADIUS.inner,
                backgroundColor:
                  protectionTone(sp().protection ?? "") === "danger"
                    ? token("pitta-danger")
                    : token("pitta-warning"),
              }}
            >
              <Text
                style={{
                  fontSize: TEXT.caption,
                  fontWeight: "600",
                  color:
                    protectionTone(sp().protection ?? "") === "danger"
                      ? token("pitta-danger-foreground")
                      : token("pitta-warning-foreground"),
                }}
              >
                {sp().protection ?? ""}
              </Text>
            </View>
          )}
        </If>
      </View>
      <View style={{ flexDirection: "column", gap: 2, paddingHorizontal: 2 }}>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 4, height: 19 }}>
          <Text
            style={[
              textStyle("label", "foreground", "600"),
              { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" },
            ]}
          >
            {sp().name}
          </Text>
          <If when={sp().family != null && (sp().family ?? "").length > 0}>
            {() => <Badge label={sp().family ?? ""} tone="neutral" />}
          </If>
        </View>
        <View style={{ height: 16, justifyContent: "center" }}>
          <Text
            style={{
              fontSize: TEXT.caption,
              fontStyle: "italic",
              color: token("muted-foreground"),
              numberOfLines: 1,
              textOverflow: "ellipsis",
            }}
          >
            {sp().latinName ?? ""}
          </Text>
        </View>
        <View style={{ height: 16, justifyContent: "center" }}>
          <Text
            style={[
              textStyle("caption", "muted-foreground"),
              { fontVariant: ["tabular-nums"], numberOfLines: 1, textOverflow: "ellipsis" },
            ]}
          >
            {statsText()}
          </Text>
        </View>
      </View>
    </View>
  );
}

/** 五维物种名录与核验视图。 */
export function SpeciesView(props: { snapshot: Snapshot; active?: () => boolean }) {
  const isActive = () => (props.active ? props.active() : true);
  const legacyData = signal<SpeciesData>(readSpecies());
  const backendOverview = signal<BirdingOverview | null>(speciesOverride() == null ? readBirdingOverview() : null);
  const backendPending = signal<BirdingPendingResponse | null>(speciesOverride() == null ? readBirdingPending() : null);
  const backendConfirmed = signal<BirdingConfirmedResponse | null>(speciesOverride() == null ? readBirdingConfirmed() : null);
  const timelineYear = signal<number>(0);
  const backendTimeline = signal<BirdingTimelineResponse | null>(speciesOverride() == null ? readBirdingTimeline(0) : null);
  const selectedCountry = signal<string>("");
  const selectedProvince = signal<string>("");
  const selectedPlace = signal<string>("");
  const regionSpeciesFilter = signal<RegionSpeciesFilter>("all");
  const regionSpeciesSort = signal<RegionSpeciesSort>("records");
  const regionSelectorCollapsed = signal<boolean>(false);
  let regionsReqSeq = 1;
  let regionsMounted = false;
  const initialRegions =
    speciesOverride() == null
      ? readBirdingRegions("", "", (asyncRes) => {
          if (regionsReqSeq !== 1 || asyncRes == null) return;
          if (regionsMounted) {
            backendRegions.set(asyncRes);
          } else {
            queueMicrotask(() => {
              if (regionsReqSeq === 1) backendRegions.set(asyncRes);
            });
          }
        })
      : null;
  const backendRegions = signal<BirdingRegionsResponse | null>(initialRegions);
  regionsMounted = true;
  const loadRegions = (country: string, province: string) => {
    if (speciesOverride() != null) return;
    const seq = ++regionsReqSeq;
    const syncRes = readBirdingRegions(country, province, (asyncRes) => {
      if (seq === regionsReqSeq && asyncRes != null) {
        backendRegions.set(asyncRes);
      }
    });
    if (syncRes != null) {
      backendRegions.set(syncRes);
    }
  };

  const data = () => speciesOverride() ?? legacyData();
  const useBackend = () =>
    speciesOverride() == null &&
    (hasBackendBirdingData(backendOverview(), backendPending(), backendConfirmed()) || data().species.length === 0);
  const overviewVm = () => buildOverviewViewModel(useBackend() ? backendOverview() : null, data());
  const pendingVm = () => buildPendingViewModel(useBackend() ? backendPending() : null, data());
  const confirmedVm = () => buildConfirmedViewModel(useBackend() ? backendConfirmed() : null, data());
  const timelineVm = () => buildTimelineViewModel(useBackend() ? backendTimeline() : null, data(), timelineYear());
  const regionsVm = () =>
    buildRegionsViewModel(
      useBackend() ? backendRegions() : null,
      data(),
      selectedCountry(),
      selectedProvince(),
    );

  const viewTab = signal<SpeciesViewTab>(resolveDefaultSpeciesTab(pendingVm().pendingCount));
  const query = signal<string>("");
  const sortMode = signal<SpeciesSortMode>("count");
  const activeFilter = signal<string | null>(props.snapshot.activeSpeciesFilter ?? null);
  const focusedIndex = signal<number>(0);
  const containerWidth = signal<number>(828);
  const rejectedExpanded = signal<boolean>(false);

  // 单物种详情下钻状态（记住来源页签，返回时回到原页签）
  const detailKey = signal<string | null>(null);
  const detailBackend = signal<BirdingSpeciesDetail | null>(null);
  const detailReturnTab = signal<SpeciesViewTab>("lifelist");
  const detailVm = () => {
    const key = detailKey();
    if (key == null) return null;
    return buildSpeciesDetailViewModel(useBackend() ? detailBackend() : null, key, data());
  };

  // 时间 Tab 月份下钻
  const selectedMonth = signal<number | null>(null);

  // 报告与记录导出状态
  const exportStatus = signal<string>("");
  const fuzzSensitive = signal<boolean>(true);
  const customExportDir = signal<string | null>(null);
  const exportBusy = signal<boolean>(false);

  // 改派弹窗状态（同时支持物种级「改为」与单条记录级「改派」）
  const reassignTarget = signal<ReassignTarget | null>(null);
  const reassignQuery = signal<string>("");
  const reassignCandidates = signal<CatalogCandidate[]>([]);

  const refreshAll = () => {
    legacyData.set(readSpecies());
    if (speciesOverride() == null) {
      backendOverview.set(readBirdingOverview());
      backendPending.set(readBirdingPending());
      backendConfirmed.set(readBirdingConfirmed());
      backendTimeline.set(readBirdingTimeline(timelineYear()));
      loadRegions(selectedCountry(), selectedProvince());
      const dk = detailKey();
      if (dk != null) {
        detailBackend.set(readBirdingSpeciesDetail(dk));
      }
    }
  };

  let dirtyWhileHidden = false;

  effect(() => {
    if (isActive() && dirtyWhileHidden) {
      dirtyWhileHidden = false;
      refreshAll();
    }
  });

  effect(() => {
    const stop = subscribeStateBus(
      (_ev, nextSnap) => {
        const nextFilter = nextSnap.activeSpeciesFilter ?? null;
        if (activeFilter() !== nextFilter) {
          activeFilter.set(nextFilter);
        }
        if (!isActive()) {
          dirtyWhileHidden = true;
          return;
        }
        dirtyWhileHidden = false;
        refreshAll();
      },
      { domains: ["library", "lifer", "pipeline", "view"] },
    );
    return stop ?? undefined;
  });

  // 同步物种核验台与改派模态框激活态到壳体，使根键位上下文栈压入 SpeciesPending / SpeciesModal 屏蔽 PhotoBrowser。
  let speciesMounted = true;
  effect(() => {
    const modalOn = isActive() && reassignTarget() != null;
    const pendingOn = isActive() && viewTab() === "pending";
    queueMicrotask(() => {
      if (!speciesMounted) return;
      if (shellUi.speciesModalOpen() !== modalOn) shellUi.speciesModalOpen.set(modalOn);
      if (shellUi.speciesPendingActive() !== pendingOn) shellUi.speciesPendingActive.set(pendingOn);
    });
  });
  cleanup(() => {
    speciesMounted = false;
    if (shellUi.speciesModalOpen()) shellUi.speciesModalOpen.set(false);
    if (shellUi.speciesPendingActive()) shellUi.speciesPendingActive.set(false);
  });

  const cols = () => columnsForSpeciesWidth(containerWidth());
  const filteredPending = () => filterPendingCards(pendingVm().pending, query());
  const pendingRows = () => chunkIntoRows(filteredPending(), cols());
  const filteredConfirmed = () => filterConfirmedItems(confirmedVm().species, query(), sortMode());
  const confirmedRows = () => chunkIntoRows(filteredConfirmed(), cols());
  const filteredRegionSpecies = () =>
    filterAndSortRegionSpecies(regionsVm().species, {
      query: query(),
      place: selectedPlace(),
      filter: regionSpeciesFilter(),
      sort: regionSpeciesSort(),
    });
  const regionSpeciesRows = () =>
    filteredRegionSpecies().map((item, idx) => ({ item, rank: idx + 1 }));

  const totalSpeciesDisplay = () => {
    if (speciesOverride() != null || !pendingVm().fromBackend) {
      return data().total;
    }
    return overviewVm().confirmedSpeciesCount + overviewVm().pendingSpeciesCount;
  };

  const hasAnyData = () =>
    totalSpeciesDisplay() > 0 ||
    data().species.length > 0 ||
    pendingVm().pending.length > 0 ||
    pendingVm().rejected.length > 0 ||
    confirmedVm().species.length > 0;

  const clampFocus = (idx: number): number => {
    const len = filteredPending().length;
    if (len <= 0) return 0;
    return Math.max(0, Math.min(len - 1, idx));
  };

  const toggleSpeciesFilter = (name: string) => {
    const next = activeFilter() === name ? null : name;
    activeFilter.set(next);
    dispatchState({ kind: "SetSpeciesFilter", species: next });
  };

  const clearSpeciesFilter = () => {
    activeFilter.set(null);
    dispatchState({ kind: "SetSpeciesFilter", species: null });
  };

  const openSpeciesDetail = (speciesKey: string) => {
    detailReturnTab.set(viewTab());
    detailKey.set(speciesKey);
    if (speciesOverride() == null) {
      detailBackend.set(readBirdingSpeciesDetail(speciesKey));
    }
    viewTab.set("lifelist");
  };

  const clearSpeciesDetail = () => {
    detailKey.set(null);
    detailBackend.set(null);
  };

  const closeSpeciesDetail = () => {
    const returnTo = detailReturnTab();
    clearSpeciesDetail();
    if (returnTo !== "lifelist") {
      viewTab.set(returnTo);
    }
  };

  const detailBackLabel = () => {
    const origin = detailReturnTab();
    if (origin === "region") return "返回地区";
    if (origin === "timeline") return "返回时间";
    if (origin === "overview") return "返回总览";
    return "返回生涯鸟种";
  };

  const handleConfirmPending = (card: BirdingPendingCard) => {
    if (pendingVm().fromBackend) {
      const res = decideBirdingSpecies({ action: "accept", speciesKey: card.speciesKey });
      if (res == null) {
        dispatchState({ kind: "ConfirmSpecies", species: card.name });
      }
    } else {
      dispatchState({ kind: "ConfirmSpecies", species: card.name });
    }
    refreshAll();
  };

  const handleRejectPending = (card: BirdingPendingCard) => {
    if (pendingVm().fromBackend) {
      const res = decideBirdingSpecies({ action: "reject", speciesKey: card.speciesKey });
      if (res == null) {
        dispatchState({ kind: "ExcludeSpecies", species: card.name });
      }
    } else {
      dispatchState({ kind: "ExcludeSpecies", species: card.name });
    }
    refreshAll();
  };

  const handleUnreject = (speciesKey: string) => {
    decideBirdingSpecies({ action: "unreject", speciesKey });
    refreshAll();
  };

  const handleExcludeRecord = (rec: BirdingSpeciesRecord) => {
    overrideBirdingRecord({
      action: "exclude",
      speciesKey: rec.speciesKey,
      day: rec.day,
      place: rec.place,
    });
    refreshAll();
  };

  const handleClearOverride = (speciesKey: string, day: string, place: string) => {
    overrideBirdingRecord({ action: "clear", speciesKey, day, place });
    refreshAll();
  };

  const openReassignModal = (target: ReassignTarget) => {
    reassignTarget.set(target);
    reassignQuery.set("");
    reassignCandidates.set(searchCatalogSafe(""));
  };

  const closeReassignModal = () => {
    reassignTarget.set(null);
    reassignQuery.set("");
    reassignCandidates.set([]);
  };

  const onReassignQueryChange = (val: string) => {
    reassignQuery.set(val);
    reassignCandidates.set(searchCatalogSafe(val));
  };

  const submitReassign = (targetName: string, targetLatin?: string) => {
    const tgt = reassignTarget();
    const cleaned = targetName.trim();
    if (!tgt || cleaned.length === 0) return;
    const latin = targetLatin && targetLatin.trim().length > 0 ? targetLatin.trim() : undefined;
    if (tgt.kind === "species") {
      if (tgt.fromBackend) {
        const res = decideBirdingSpecies({
          action: "reassign",
          speciesKey: tgt.speciesKey,
          targetSpecies: cleaned,
          targetLatin: latin,
        });
        if (res == null) {
          const payload: Record<string, unknown> = {
            kind: "RenameSpecies",
            species: tgt.displayName,
            targetSpecies: cleaned,
          };
          if (latin) payload.targetLatin = latin;
          dispatchState(payload);
        }
      } else {
        const payload: Record<string, unknown> = {
          kind: "RenameSpecies",
          species: tgt.displayName,
          targetSpecies: cleaned,
        };
        if (latin) payload.targetLatin = latin;
        dispatchState(payload);
      }
    } else {
      overrideBirdingRecord({
        action: "reassign",
        speciesKey: tgt.speciesKey,
        day: tgt.day,
        place: tgt.place,
        targetSpecies: cleaned,
        targetLatin: latin,
      });
    }
    closeReassignModal();
    refreshAll();
  };

  const selectYear = (year: number) => {
    timelineYear.set(year);
    selectedMonth.set(null);
    if (speciesOverride() == null) {
      backendTimeline.set(readBirdingTimeline(year));
    }
  };

  const selectRegion = (country: string, province: string) => {
    selectedCountry.set(country);
    selectedProvince.set(province);
    selectedPlace.set("");
    regionSelectorCollapsed.set(false);
    loadRegions(country, province);
  };

  const effectiveExportDir = (): string | null =>
    customExportDir() ?? props.snapshot.currentDir ?? props.snapshot.settings?.lastDirectory ?? null;

  const handlePickExportDir = async () => {
    try {
      const folder = await pickFolderDialog({
        title: "选择导出目录",
        initialDir: effectiveExportDir() ?? undefined,
      });
      if (folder != null && folder.trim().length > 0) {
        customExportDir.set(folder.trim());
        exportStatus.set("");
      }
    } catch {
      exportStatus.set("无法选择导出目录");
    }
  };

  const handleExportHtmlReport = async () => {
    if (exportBusy()) return;
    exportBusy.set(true);
    try {
      const dir = customExportDir();
      const res = await exportBirdingHtmlReportAsync({
        scope: "confirmed",
        fuzzSensitive: fuzzSensitive(),
        ...(dir ? { outputPath: joinExportPath(dir, "pitta-birding-report-" + todayCompactStamp() + ".html") } : {}),
      });
      if (res == null) {
        exportStatus.set("当前环境未就绪");
      } else if (res.ok) {
        exportStatus.set("已导出 " + String(res.speciesCount ?? 0) + " 种");
      } else {
        exportStatus.set(res.error ?? "导出失败");
      }
    } finally {
      exportBusy.set(false);
    }
  };

  const handleExportRecordsXlsx = async () => {
    if (exportBusy()) return;
    exportBusy.set(true);
    try {
      const destPath = joinExportPath(effectiveExportDir(), "pitta-birdreport-" + todayCompactStamp() + ".xlsx");
      const res = await exportRecordsXlsx({
        destPath,
        scope: "confirmed",
        fuzzSensitive: fuzzSensitive(),
      });
      if (res == null) {
        exportStatus.set("当前环境未就绪");
      } else if (res.ok) {
        exportStatus.set("已导出 " + String(res.rows) + " 条记录");
      } else {
        exportStatus.set(res.error ?? "导出失败");
      }
    } finally {
      exportBusy.set(false);
    }
  };

  const handleExportMediaPack = async () => {
    if (exportBusy()) return;
    exportBusy.set(true);
    try {
      const destDir = joinExportPath(effectiveExportDir(), "pitta-media-pack-" + todayCompactStamp());
      const res = await exportRepresentativeMediaPack({
        destDir,
        fuzzSensitive: fuzzSensitive(),
      });
      if (res == null) {
        exportStatus.set("当前环境未就绪");
      } else if (res.ok) {
        exportStatus.set("已打包 " + String(res.exportedFiles) + " 张 / " + String(res.speciesCount) + " 种");
      } else {
        exportStatus.set(res.error ?? "打包失败");
      }
    } finally {
      exportBusy.set(false);
    }
  };

  const onKeyDown = (e: { key: string }) => {
    if (reassignTarget() != null) {
      if (e.key === "Escape") closeReassignModal();
      return;
    }
    if (e.key === "Escape") {
      if (detailKey() != null) {
        closeSpeciesDetail();
        return;
      }
      if (activeFilter() != null) {
        clearSpeciesFilter();
      }
      return;
    }
    if (viewTab() !== "pending") return;
    const list = filteredPending();
    if (list.length === 0) return;
    const cur = clampFocus(focusedIndex());
    if (
      e.key === "ArrowRight" ||
      e.key === "ArrowLeft" ||
      e.key === "ArrowDown" ||
      e.key === "ArrowUp" ||
      e.key === "Home" ||
      e.key === "End"
    ) {
      focusedIndex.set(nextFocusIndex(cur, e.key, list.length, cols()));
    } else if (e.key === "Enter") {
      handleConfirmPending(list[cur]);
    } else if (e.key === "r" || e.key === "R") {
      openReassignModal({
        kind: "species",
        speciesKey: list[cur].speciesKey,
        displayName: list[cur].name,
        fromBackend: pendingVm().fromBackend,
      });
    } else if (e.key === "x" || e.key === "X") {
      handleRejectPending(list[cur]);
    } else if (e.key === " " || e.key === "Space") {
      const sample = list[cur].mainSample ?? list[cur].samples[0] ?? null;
      if (sample != null && sample.itemIndex != null) openSampleInPreview(sample);
      else toggleSpeciesFilter(list[cur].name);
    }
  };

  // 组件渲染期绑定物种核验快捷键，激活态命中时抑制根分发器二次触发，阻断穿透后台图库且切入页签即刻生效。
  const canHandleSpeciesShortcut = () =>
    isActive() &&
    !shellUi.commandPaletteOpen() &&
    !shellUi.taskCenterOpen() &&
    !shellUi.birdLookupOpen() &&
    !isHostedDialog(props.snapshot.activeDialog ?? null);

  cleanup(
    keymap.bind(
      "escape",
      () => {
        if (!canHandleSpeciesShortcut()) return;
        if (reassignTarget() != null) {
          suppressNextKeymapDispatchThisTurn();
          closeReassignModal();
          return;
        }
        if (detailKey() != null) {
          suppressNextKeymapDispatchThisTurn();
          closeSpeciesDetail();
        } else if (activeFilter() != null) {
          suppressNextKeymapDispatchThisTurn();
          clearSpeciesFilter();
        }
      },
      { when: "always", passThrough: true },
    ),
  );

  const stepPendingKey = (key: string) => () => {
    if (!canHandleSpeciesShortcut() || reassignTarget() != null || viewTab() !== "pending") return;
    const list = filteredPending();
    if (list.length === 0) return;
    suppressNextKeymapDispatchThisTurn();
    const cur = clampFocus(focusedIndex());
    focusedIndex.set(nextFocusIndex(cur, key, list.length, cols()));
  };

  cleanup(
    keymap.bind(
      {
        right: stepPendingKey("ArrowRight"),
        left: stepPendingKey("ArrowLeft"),
        down: stepPendingKey("ArrowDown"),
        up: stepPendingKey("ArrowUp"),
        home: stepPendingKey("Home"),
        end: stepPendingKey("End"),
        enter: () => {
          if (!canHandleSpeciesShortcut() || reassignTarget() != null || viewTab() !== "pending") return;
          const list = filteredPending();
          if (list.length === 0) return;
          suppressNextKeymapDispatchThisTurn();
          handleConfirmPending(list[clampFocus(focusedIndex())]);
        },
        r: () => {
          if (!canHandleSpeciesShortcut() || reassignTarget() != null || viewTab() !== "pending") return;
          const list = filteredPending();
          if (list.length === 0) return;
          suppressNextKeymapDispatchThisTurn();
          const item = list[clampFocus(focusedIndex())];
          openReassignModal({
            kind: "species",
            speciesKey: item.speciesKey,
            displayName: item.name,
            fromBackend: pendingVm().fromBackend,
          });
        },
        x: () => {
          if (!canHandleSpeciesShortcut() || reassignTarget() != null || viewTab() !== "pending") return;
          const list = filteredPending();
          if (list.length === 0) return;
          suppressNextKeymapDispatchThisTurn();
          handleRejectPending(list[clampFocus(focusedIndex())]);
        },
        space: () => {
          if (!canHandleSpeciesShortcut() || reassignTarget() != null || viewTab() !== "pending") return;
          const list = filteredPending();
          if (list.length === 0) return;
          suppressNextKeymapDispatchThisTurn();
          const item = list[clampFocus(focusedIndex())];
          const sample = item.mainSample ?? item.samples[0] ?? null;
          if (sample != null && sample.itemIndex != null) openSampleInPreview(sample);
          else toggleSpeciesFilter(item.name);
        },
      },
      { when: "notEditing", passThrough: true },
    ),
  );

  const activeMonthBucket = () => {
    const tl = timelineVm();
    const chosen = selectedMonth();
    if (chosen != null) {
      return tl.months.find((m) => m.month === chosen) ?? null;
    }
    return tl.months.find((m) => m.newSpeciesCount > 0) ?? null;
  };

  const selectedCountryObj = () => {
    const reg = regionsVm();
    const cName = reg.selectedCountry ?? selectedCountry();
    if (!cName) return null;
    return reg.countries.find((c) => c.country === cName) ?? null;
  };

  const pendingTabLabel = () => {
    const n = pendingVm().pendingCount;
    return n > 0 ? "新鸟种(" + String(n) + ")" : "新鸟种";
  };

  const activeMatchCount = () => {
    if (viewTab() === "pending") return filteredPending().length;
    if (viewTab() === "lifelist") return filteredConfirmed().length;
    if (viewTab() === "region") return filteredRegionSpecies().length;
    return totalSpeciesDisplay();
  };

  return (
    <View
      testID="species-view"
      accessible
      focusable
      accessibilityLabel="物种名录"
      onKeyDown={onKeyDown}
      onLayout={(e) => {
        const rawBounds = e?.bounds as { width?: number; size?: { width?: number } } | undefined;
        const w = rawBounds?.size?.width ?? rawBounds?.width ?? 0;
        if (w > 0 && Math.abs(w - containerWidth()) >= 8) {
          containerWidth.set(w);
        }
      }}
      style={{
        flex: 1,
        minHeight: 0,
        minWidth: 0,
        position: "relative",
        flexDirection: "column",
        backgroundColor: token("background"),
      }}
    >
      <View
        testID="species-header"
        style={{
          flexDirection: "row",
          flexWrap: "wrap",
          alignItems: "center",
          gap: 8,
          paddingHorizontal: 12,
          paddingVertical: 8,
          borderBottomWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("border"),
          backgroundColor: token("background"),
        }}
      >
        <Text style={[{ flexShrink: 0 }, textStyle("body", "foreground", "600")]}>{"物种名录"}</Text>
        <Text
          testID="species-total"
          style={[{ flexShrink: 0, fontVariant: ["tabular-nums"] }, textStyle("caption", "muted-foreground", "500")]}
        >
          {"共 " + String(totalSpeciesDisplay()) + " 种"}
        </Text>
        <If when={query().trim().length > 0 && hasAnyData()}>
          <Text
            testID="species-match-count"
            style={[{ flexShrink: 0, fontVariant: ["tabular-nums"] }, textStyle("caption", "muted-foreground")]}
          >
            {"匹配 " + String(activeMatchCount()) + " 种"}
          </Text>
        </If>
        <If when={activeFilter() != null && activeFilter() !== ""}>
          <View
            testID="species-active-filter"
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: 4,
              paddingHorizontal: 6,
              paddingVertical: 2,
              borderRadius: RADIUS.inner,
              backgroundColor: token("selection"),
              borderWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("primary"),
            }}
          >
            <Text style={textStyle("caption", "primary", "600")}>{"筛选: " + (activeFilter() ?? "")}</Text>
            <Button testID="species-clear-filter" label="清除" size="sm" variant="ghost" onPress={clearSpeciesFilter} />
          </View>
        </If>
        <View style={{ flex: 1, minWidth: 0 }} />
        <Button
          testID="species-bird-lookup-btn"
          label="鸟名速查"
          icon="book"
          size="sm"
          variant="ghost"
          onPress={() => openPluginDialogBySlot("bird_lookup")}
        />
        <If when={viewTab() === "lifelist" && detailKey() == null}>
          <Button
            testID="species-sort-toggle"
            label={sortLabelOf(sortMode())}
            size="sm"
            variant="secondary"
            disabled={!hasAnyData()}
            onPress={() => sortMode.set(nextSortMode(sortMode()))}
          />
        </If>
        <CompositeInput
          testID="species-search"
          size="sm"
          width={176}
          value={query()}
          placeholder="搜索物种 / 拉丁名"
          label="搜索物种"
          disabled={!hasAnyData()}
          onChange={(v) => query.set(v)}
        />
      </View>

      <View
        testID="species-tabs"
        style={{
          flexDirection: "row",
          flexWrap: "wrap",
          alignItems: "center",
          gap: 4,
          paddingHorizontal: 12,
          paddingVertical: 6,
          borderBottomWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("border"),
          backgroundColor: token("pitta-list"),
        }}
      >
        <Button
          testID="species-tab-overview"
          label="总览"
          size="sm"
          variant={viewTab() === "overview" ? "primary" : "ghost"}
          onPress={() => {
            clearSpeciesDetail();
            viewTab.set("overview");
          }}
        />
        <Button
          testID="species-tab-pending"
          label={pendingTabLabel()}
          size="sm"
          variant={viewTab() === "pending" ? "primary" : "ghost"}
          onPress={() => {
            clearSpeciesDetail();
            viewTab.set("pending");
          }}
        />
        <Button
          testID="species-tab-lifelist"
          label={"生涯鸟种(" + String(confirmedVm().total) + ")"}
          size="sm"
          variant={viewTab() === "lifelist" ? "primary" : "ghost"}
          onPress={() => {
            clearSpeciesDetail();
            viewTab.set("lifelist");
          }}
        />
        <Button
          testID="species-tab-timeline"
          label="时间"
          size="sm"
          variant={viewTab() === "timeline" ? "primary" : "ghost"}
          onPress={() => {
            clearSpeciesDetail();
            viewTab.set("timeline");
          }}
        />
        <Button
          testID="species-tab-region"
          label="地区"
          size="sm"
          variant={viewTab() === "region" ? "primary" : "ghost"}
          onPress={() => {
            clearSpeciesDetail();
            viewTab.set("region");
          }}
        />
      </View>

      <If
        when={hasAnyData()}
        else={
          <View testID="species-empty" style={{ flex: 1, minHeight: 0, alignItems: "center", justifyContent: "center" }}>
            <EmptyState testID="species-empty-state" icon="book" title="暂无物种记录" />
          </View>
        }
      >
        {/* Tab 1: 总览 */}
        <If when={viewTab() === "overview"}>
          {() => {
            const ov = () => overviewVm();
            return (
              <Scroll
                testID="species-overview-panel"
                style={{ flex: 1, minHeight: 0 }}
                contentStyle={{ flexDirection: "column", padding: 12, gap: 10 }}
              >
                <View style={{ flexDirection: "row", alignItems: "stretch", gap: 8 }}>
                  <OverviewStatCard
                    testID="overview-stat-confirmed"
                    label="已确认生涯鸟种"
                    value={String(ov().confirmedSpeciesCount)}
                    onPress={() => viewTab.set("lifelist")}
                  />
                  <OverviewStatCard
                    testID="overview-stat-pending"
                    label="待核验新鸟种"
                    value={String(ov().pendingSpeciesCount)}
                    accent={ov().pendingSpeciesCount > 0}
                    onPress={() => viewTab.set("pending")}
                  />
                  <OverviewStatCard
                    testID="overview-stat-year"
                    label={String(ov().currentYear) + " 新增"}
                    value={String(ov().thisYearNewSpeciesCount)}
                    onPress={() => viewTab.set("timeline")}
                  />
                  <OverviewStatCard
                    testID="overview-stat-protected"
                    label="国家保护鸟种"
                    value={String(ov().protectedSpeciesCount)}
                    sub={"一级 " + String(ov().class1Count) + " / 二级 " + String(ov().class2Count)}
                  />
                </View>

                <View style={{ flexDirection: "row", alignItems: "stretch", gap: 8 }}>
                  <OverviewStatCard testID="overview-stat-days" label="观鸟天数" value={String(ov().totalDays)} />
                  <OverviewStatCard testID="overview-stat-places" label="观鸟地点" value={String(ov().totalPlaces)} onPress={() => viewTab.set("region")} />
                  <OverviewStatCard testID="overview-stat-photos" label="识别照片" value={String(ov().totalPhotos)} />
                  <OverviewStatCard testID="overview-stat-rejected" label="已排除" value={String(ov().rejectedSpeciesCount)} onPress={() => { rejectedExpanded.set(true); viewTab.set("pending"); }} />
                </View>

                <View style={[flatCardStyle({ padding: 10, gap: 8 }), { flexDirection: "row", flexWrap: "wrap", alignItems: "center" }]}>
                  <If when={ov().pendingSpeciesCount > 0}>
                    <Button
                      testID="overview-goto-pending"
                      size="sm"
                      variant="primary"
                      label={"核验新鸟种 (" + String(ov().pendingSpeciesCount) + ")"}
                      onPress={() => viewTab.set("pending")}
                    />
                  </If>
                  <Button
                    testID="overview-open-lookup"
                    size="sm"
                    variant="secondary"
                    icon="book"
                    label="鸟名速查词典"
                    onPress={() => openPluginDialogBySlot("bird_lookup")}
                  />
                  <ExportPrivacyToggleChip
                    testID="overview-fuzz-sensitive"
                    label="保护种位置模糊"
                    checked={fuzzSensitive()}
                    onChange={(next) => {
                      fuzzSensitive.set(next);
                      if (exportStatus() !== "") exportStatus.set("");
                    }}
                  />
                  <Button
                    testID="overview-export-html"
                    size="sm"
                    variant="secondary"
                    icon="upload"
                    label="导出离线报告"
                    disabled={exportBusy()}
                    onPress={() => {
                      handleExportHtmlReport().catch(() => {});
                    }}
                  />
                  <Button
                    testID="overview-export-xlsx"
                    size="sm"
                    variant="secondary"
                    icon="upload"
                    label="记录中心 XLSX"
                    disabled={exportBusy()}
                    onPress={() => {
                      handleExportRecordsXlsx().catch(() => {});
                    }}
                  />
                  <Button
                    testID="overview-export-media-pack"
                    size="sm"
                    variant="secondary"
                    icon="image"
                    label="代表照打包"
                    disabled={exportBusy()}
                    onPress={() => {
                      handleExportMediaPack().catch(() => {});
                    }}
                  />
                  <Button
                    testID="overview-export-dir"
                    size="sm"
                    variant="ghost"
                    icon="folder"
                    label={customExportDir() != null ? "目录: " + (baseNameOf(customExportDir()!) || customExportDir()!) : "导出目录"}
                    disabled={exportBusy()}
                    onPress={() => {
                      handlePickExportDir().catch(() => {});
                    }}
                  />
                  <If when={exportStatus().length > 0}>
                    <Text testID="overview-export-status" style={textStyle("caption", "muted-foreground")}>
                      {exportStatus()}
                    </Text>
                  </If>
                </View>

                <If when={ov().recentSpecies.length > 0}>
                  {() => (
                    <View style={flatCardStyle({ padding: 10, gap: 8 })}>
                      <Text style={textStyle("label", "foreground", "600")}>{"近期记录鸟种"}</Text>
                      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 6 }}>
                        <Each of={ov().recentSpecies} key={(s) => s.speciesKey}>
                          {(sp, rIdx) => (
                            <Button
                              testID={"overview-recent-" + String(rIdx())}
                              size="sm"
                              variant="secondary"
                              label={sp().name + " / " + String(sp().photoCount) + " 张"}
                              onPress={() => openSpeciesDetail(sp().speciesKey)}
                            />
                          )}
                        </Each>
                      </View>
                    </View>
                  )}
                </If>
              </Scroll>
            );
          }}
        </If>

        {/* Tab 2: 新鸟种(N) 核验卡片墙 + 已排除折叠区 */}
        <If when={viewTab() === "pending"}>
          {() => (
            <View style={{ flex: 1, minHeight: 0, flexDirection: "column" }}>
              <If
                when={filteredPending().length > 0 || pendingVm().rejected.length > 0}
                else={
                  <View testID="species-no-match" style={{ flex: 1, minHeight: 0, alignItems: "center", justifyContent: "center" }}>
                    <EmptyState
                      testID="species-no-match-state"
                      icon="search"
                      title={query().trim().length > 0 ? "没有匹配的物种" : "暂无待核验新鸟种"}
                      action={
                        query().trim().length > 0 ? (
                          <Button label="清空" variant="secondary" size="sm" onPress={() => query.set("")} />
                        ) : undefined
                      }
                    />
                  </View>
                }
              >
                <Scroll
                  testID="species-list"
                  style={{ flex: 1, minHeight: 0 }}
                  contentStyle={{ flexDirection: "column", padding: 12, gap: 10 }}
                >
                  <If
                    when={filteredPending().length > 0}
                    else={
                      <View testID="species-no-match" style={{ paddingVertical: 24, alignItems: "center", justifyContent: "center" }}>
                        <EmptyState
                          testID="species-no-match-state"
                          icon="check"
                          title={query().trim().length > 0 ? "没有匹配的物种" : "待核验新鸟种已全部处理"}
                          action={
                            query().trim().length > 0 ? (
                              <Button label="清空" variant="secondary" size="sm" onPress={() => query.set("")} />
                            ) : undefined
                          }
                        />
                      </View>
                    }
                  >
                    <Each of={pendingRows()} key={(r) => r.map((x) => x.item.speciesKey).join("\u0001")}>
                      {(row) => (
                        <View style={{ flexDirection: "row", alignItems: "stretch", gap: 10 }}>
                          <Each of={row()} key={(x) => x.item.speciesKey}>
                            {(entry) => (
                              <PendingSpeciesCard
                                card={() => entry().item}
                                flatIndex={() => entry().flatIndex}
                                focused={() => clampFocus(focusedIndex()) === entry().flatIndex}
                                filtered={() => activeFilter() === entry().item.name}
                                onFocusCard={() => focusedIndex.set(entry().flatIndex)}
                                onFilter={() => toggleSpeciesFilter(entry().item.name)}
                                onConfirm={() => handleConfirmPending(entry().item)}
                                onRename={() =>
                                  openReassignModal({
                                    kind: "species",
                                    speciesKey: entry().item.speciesKey,
                                    displayName: entry().item.name,
                                    fromBackend: pendingVm().fromBackend,
                                  })
                                }
                                onExclude={() => handleRejectPending(entry().item)}
                              />
                            )}
                          </Each>
                          <Each of={emptySpacerKeys(row().length, cols())} key={(k) => String(k)}>
                            {() => <View style={{ flex: 1, minWidth: 0 }} />}
                          </Each>
                        </View>
                      )}
                    </Each>
                  </If>

                  <If when={pendingVm().rejected.length > 0}>
                    {() => (
                      <View testID="species-rejected-section" style={flatCardStyle({ padding: 8, gap: 8 })}>
                        <View
                          testID="species-rejected-toggle"
                          accessible
                          role="button"
                          focusable
                          accessibilityLabel={"已排除 " + String(pendingVm().rejected.length)}
                          onPress={() => rejectedExpanded.set(!rejectedExpanded())}
                          style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8, paddingVertical: 2 }}
                        >
                          <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
                            <Icon name={rejectedExpanded() ? "chevronDown" : "chevronRight"} size={14} color={token("muted-foreground")} />
                            <Text style={textStyle("label", "muted-foreground", "600")}>
                              {"已排除 (" + String(pendingVm().rejected.length) + ")"}
                            </Text>
                          </View>
                        </View>
                        <If when={rejectedExpanded()}>
                          {() => (
                            <View style={{ flexDirection: "column", gap: 4 }}>
                              <Each of={pendingVm().rejected} key={(r) => r.speciesKey}>
                                {(rej, rIdx) => (
                                  <View
                                    testID={"species-rejected-row-" + String(rIdx())}
                                    style={[
                                      insetSurface({ padding: 8, gap: 0 }),
                                      { flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 },
                                    ]}
                                  >
                                    <View style={{ flex: 1, minWidth: 0, flexDirection: "row", alignItems: "center", gap: 8 }}>
                                      <Text style={[textStyle("label", "foreground", "500"), { numberOfLines: 1, textOverflow: "ellipsis" }]}>
                                        {rej().name}
                                      </Text>
                                      <If when={rej().latinName != null && (rej().latinName ?? "").length > 0}>
                                        {() => (
                                          <Text style={{ fontSize: TEXT.caption, fontStyle: "italic", color: token("muted-foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}>
                                            {rej().latinName ?? ""}
                                          </Text>
                                        )}
                                      </If>
                                      <Text style={[textStyle("caption", "muted-foreground"), { fontVariant: ["tabular-nums"] }]}>
                                        {String(rej().photoCount) + " 张"}
                                      </Text>
                                    </View>
                                    <Button
                                      testID={"species-unreject-" + String(rIdx())}
                                      size="sm"
                                      variant="secondary"
                                      label="撤销排除"
                                      onPress={() => handleUnreject(rej().speciesKey)}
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
              </If>

              <If when={filteredPending().length > 0}>
                {() => (
                  <View
                    testID="species-shortcut-bar"
                    style={{
                      height: 28,
                      flexShrink: 0,
                      flexDirection: "row",
                      flexWrap: "wrap",
                      alignItems: "center",
                      columnGap: 12,
                      rowGap: 4,
                      paddingHorizontal: 12,
                      borderTopWidth: HAIRLINE,
                      borderStyle: "solid",
                      borderColor: token("border"),
                      backgroundColor: token("sidebar"),
                    }}
                  >
                    <KeyHint keys="Enter" label="确认" />
                    <KeyHint keys="R" label="改为" />
                    <KeyHint keys="X" label="不算" />
                    <KeyHint keys="Space" label="预览" />
                    <KeyHint keys="方向键" label="切换" />
                    <KeyHint keys="Esc" label="退出" />
                  </View>
                )}
              </If>
            </View>
          )}
        </If>

        {/* Tab 3: 生涯鸟种 + 单物种观鸟记录详情 */}
        <If when={viewTab() === "lifelist"}>
          {() => (
            <If
              when={detailKey() != null && detailVm() != null}
              else={
                <If
                  when={filteredConfirmed().length > 0}
                  else={
                    <View testID="species-lifelist-empty" style={{ flex: 1, minHeight: 0, alignItems: "center", justifyContent: "center" }}>
                      <EmptyState
                        icon="book"
                        title={query().trim().length > 0 ? "没有匹配的生涯鸟种" : "暂无已确认生涯鸟种"}
                        action={
                          query().trim().length > 0 ? (
                            <Button label="清空" variant="secondary" size="sm" onPress={() => query.set("")} />
                          ) : undefined
                        }
                      />
                    </View>
                  }
                >
                  <Scroll
                    testID="species-lifelist"
                    style={{ flex: 1, minHeight: 0 }}
                    contentStyle={{ flexDirection: "column", padding: 12, gap: 10 }}
                  >
                    <Each of={confirmedRows()} key={(r) => r.map((x) => x.item.speciesKey).join("\u0001")}>
                      {(row) => (
                        <View style={{ flexDirection: "row", alignItems: "stretch", gap: 10 }}>
                          <Each of={row()} key={(x) => x.item.speciesKey}>
                            {(entry) => (
                              <ConfirmedSpeciesCard
                                item={() => entry().item}
                                flatIndex={() => entry().flatIndex}
                                onOpenDetail={() => openSpeciesDetail(entry().item.speciesKey)}
                              />
                            )}
                          </Each>
                          <Each of={emptySpacerKeys(row().length, cols())} key={(k) => String(k)}>
                            {() => <View style={{ flex: 1, minWidth: 0 }} />}
                          </Each>
                        </View>
                      )}
                    </Each>
                  </Scroll>
                </If>
              }
            >
              {() => {
                const det = () => detailVm()!;
                return (
                  <Scroll
                    testID="species-detail-view"
                    style={{ flex: 1, minHeight: 0 }}
                    contentStyle={{ flexDirection: "column", padding: 12, gap: 10 }}
                  >
                    <View style={[flatCardStyle({ padding: 10, gap: 6 })]}>
                      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                        <Button
                          testID="species-detail-back"
                          size="sm"
                          icon="arrowLeft"
                          label={detailBackLabel()}
                          variant="ghost"
                          onPress={closeSpeciesDetail}
                        />
                        <Button
                          testID="species-detail-filter"
                          size="sm"
                          label="在网格筛选"
                          variant="secondary"
                          onPress={() => toggleSpeciesFilter(det().name)}
                        />
                      </View>
                      <View style={{ flexDirection: "row", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                        <Text testID="species-detail-name" style={textStyle("body", "foreground", "600")}>
                          {det().name}
                        </Text>
                        <If when={det().latinName != null && (det().latinName ?? "").length > 0}>
                          {() => (
                            <Text style={{ fontSize: TEXT.caption, fontStyle: "italic", color: token("muted-foreground") }}>
                              {det().latinName ?? ""}
                            </Text>
                          )}
                        </If>
                        <If when={det().family != null && (det().family ?? "").length > 0}>
                          {() => <Badge label={det().family ?? ""} tone="neutral" />}
                        </If>
                        <If when={det().protection != null && (det().protection ?? "").length > 0}>
                          {() => <Badge label={det().protection ?? ""} tone={protectionTone(det().protection ?? "")} />}
                        </If>
                      </View>
                      <Text style={[textStyle("caption", "muted-foreground"), { fontVariant: ["tabular-nums"] }]}>
                        {String(det().photoCount) +
                          " 张 / " +
                          String(det().records.length) +
                          " 条记录 / " +
                          String(det().days) +
                          " 天"}
                      </Text>
                    </View>

                    <View style={flatCardStyle({ padding: 10, gap: 6 })}>
                      <Text style={textStyle("label", "foreground", "600")}>{"观鸟记录（按日期 / 地点）"}</Text>
                      <If
                        when={det().records.length > 0}
                        else={<Text style={textStyle("caption", "muted-foreground")}>{"暂无记录"}</Text>}
                      >
                        <Each of={det().records} key={(r) => r.day + "\u0001" + r.place}>
                          {(rec, rIdx) => (
                            <View
                              testID={"species-record-row-" + String(rIdx())}
                              style={[
                                insetSurface({ padding: 8, gap: 6 }),
                                { flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 },
                              ]}
                            >
                              <View style={{ flex: 1, minWidth: 0, flexDirection: "column", gap: 2 }}>
                                <Text
                                  style={[
                                    textStyle("label", "foreground", "600"),
                                    { fontVariant: ["tabular-nums"], numberOfLines: 1, textOverflow: "ellipsis" },
                                  ]}
                                >
                                  {(rec().day || "日期未知") + " / " + (rec().place || "未记录地点")}
                                </Text>
                                <Text style={[textStyle("caption", "muted-foreground"), { fontVariant: ["tabular-nums"] }]}>
                                  {String(rec().photoCount) +
                                    " 张" +
                                    (rec().province ? " / " + rec().province : "") +
                                    (rec().maxConfidence != null ? " / " + String(rec().maxConfidence) + "%" : "")}
                                </Text>
                              </View>
                              <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexShrink: 0 }}>
                                <Button
                                  testID={"species-record-reassign-" + String(rIdx())}
                                  size="sm"
                                  variant="secondary"
                                  label="改派"
                                  onPress={() =>
                                    openReassignModal({
                                      kind: "record",
                                      speciesKey: rec().speciesKey,
                                      displayName: det().name,
                                      day: rec().day,
                                      place: rec().place,
                                    })
                                  }
                                />
                                <Button
                                  testID={"species-record-exclude-" + String(rIdx())}
                                  size="sm"
                                  variant="ghost"
                                  label="排除"
                                  onPress={() => handleExcludeRecord(rec())}
                                />
                              </View>
                            </View>
                          )}
                        </Each>
                      </If>
                    </View>

                    <If when={det().overrides.length > 0}>
                      {() => (
                        <View testID="species-detail-overrides" style={flatCardStyle({ padding: 10, gap: 6 })}>
                          <Text style={textStyle("label", "muted-foreground", "600")}>
                            {"已修正记录 (" + String(det().overrides.length) + ")"}
                          </Text>
                          <Each of={det().overrides} key={(ov) => ov.day + "\u0001" + ov.place}>
                            {(ov, oIdx) => (
                              <View
                                testID={"species-override-row-" + String(oIdx())}
                                style={[
                                  insetSurface({ padding: 8, gap: 0 }),
                                  { flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 },
                                ]}
                              >
                                <Text style={[textStyle("caption", "muted-foreground"), { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }]}>
                                  {ov().day +
                                    " / " +
                                    (ov().place || "未记录地点") +
                                    " / " +
                                    (ov().action === "excluded" ? "已排除" : "改派为 " + (ov().targetDisplay ?? ov().targetSpeciesKey ?? ""))}
                                </Text>
                                <Button
                                  testID={"species-override-clear-" + String(oIdx())}
                                  size="sm"
                                  variant="secondary"
                                  label="恢复"
                                  onPress={() => handleClearOverride(ov().speciesKey, ov().day, ov().place)}
                                />
                              </View>
                            )}
                          </Each>
                        </View>
                      )}
                    </If>
                  </Scroll>
                );
              }}
            </If>
          )}
        </If>

        {/* Tab 4: 时间（1-12 月柱状图 + 月份下钻） */}
        <If when={viewTab() === "timeline"}>
          {() => {
            const tl = () => timelineVm();
            const bucket = () => activeMonthBucket();
            const legacyDateGroups = () => groupSpeciesByDate(filterSpecies(data().species, query()));
            return (
              <Scroll
                testID="species-timeline-list"
                style={{ flex: 1, minHeight: 0 }}
                contentStyle={{ flexDirection: "column", padding: 12, gap: 10 }}
              >
                <View style={flatCardStyle({ padding: 10, gap: 10 })}>
                  <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <Text style={[textStyle("label", "foreground", "600"), { fontVariant: ["tabular-nums"] }]}>
                      {String(tl().year) + " 年新增个人新种 (" + String(tl().yearTotalNewSpecies) + " 种)"}
                    </Text>
                    <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 4 }}>
                      <Each of={tl().availableYears} key={(y) => String(y)}>
                        {(yr) => (
                          <Button
                            testID={"species-year-" + String(yr())}
                            size="sm"
                            label={String(yr())}
                            variant={tl().year === yr() ? "primary" : "secondary"}
                            onPress={() => selectYear(yr())}
                          />
                        )}
                      </Each>
                    </View>
                  </View>

                  <View
                    testID="species-timeline-chart"
                    style={{
                      flexDirection: "row",
                      alignItems: "flex-end",
                      gap: 6,
                      height: 128,
                      paddingTop: 12,
                      paddingHorizontal: 4,
                    }}
                  >
                    <Each of={tl().months} key={(m) => String(m.month)}>
                      {(m) => {
                        const isSelected = () => bucket()?.month === m().month;
                        const barH = () => computeBarHeightPx(m().newSpeciesCount, tl().maxMonthCount, 84);
                        return (
                          <View
                            testID={"species-month-bar-" + String(m().month)}
                            accessible
                            role="button"
                            focusable
                            accessibilityLabel={String(m().month) + "月 新增 " + String(m().newSpeciesCount) + " 种"}
                            onPress={() => selectedMonth.set(m().month)}
                            style={{
                              flex: 1,
                              minWidth: 0,
                              height: "100%",
                              flexDirection: "column",
                              alignItems: "center",
                              justifyContent: "flex-end",
                              gap: 4,
                            }}
                          >
                            <Text
                              style={[
                                textStyle("caption", isSelected() ? "primary" : "muted-foreground", isSelected() ? "600" : "400"),
                                { fontVariant: ["tabular-nums"] },
                              ]}
                            >
                              {m().newSpeciesCount > 0 ? String(m().newSpeciesCount) : ""}
                            </Text>
                            <View
                              style={{
                                width: "100%",
                                maxWidth: 28,
                                height: barH(),
                                borderRadius: RADIUS.inner,
                                backgroundColor:
                                  isSelected()
                                    ? token("primary")
                                    : m().newSpeciesCount > 0
                                      ? token("chart-2")
                                      : token("muted"),
                              }}
                            />
                            <Text
                              style={[
                                textStyle("caption", isSelected() ? "foreground" : "muted-foreground", isSelected() ? "600" : "400"),
                                { fontVariant: ["tabular-nums"] },
                              ]}
                            >
                              {String(m().month) + "月"}
                            </Text>
                          </View>
                        );
                      }}
                    </Each>
                  </View>
                </View>

                <If when={bucket() != null}>
                  {() => (
                    <View testID="species-month-drilldown" style={flatCardStyle({ padding: 10, gap: 8 })}>
                      <Text style={[textStyle("label", "foreground", "600"), { fontVariant: ["tabular-nums"] }]}>
                        {String(tl().year) +
                          " 年 " +
                          String(bucket()!.month) +
                          " 月新增新种 (" +
                          String(bucket()!.newSpeciesCount) +
                          ")"}
                      </Text>
                      <If
                        when={bucket()!.species.length > 0}
                        else={<Text style={textStyle("caption", "muted-foreground")}>{"本月无新增个人新种"}</Text>}
                      >
                        <View style={{ flexDirection: "column", gap: 4 }}>
                          <Each of={bucket()!.species} key={(s) => s.speciesKey}>
                            {(sp, mIdx) => (
                              <View
                                testID={"species-month-item-" + String(mIdx())}
                                accessible
                                role="button"
                                focusable
                                onPress={() => openSpeciesDetail(sp().speciesKey)}
                                style={[
                                  insetSurface({ padding: 8, gap: 0 }),
                                  { flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 },
                                ]}
                                hoverStyle={{ borderColor: token("primary") }}
                              >
                                <View style={{ flex: 1, minWidth: 0, flexDirection: "row", alignItems: "center", gap: 8 }}>
                                  <Text style={[textStyle("label", "foreground", "600"), { numberOfLines: 1, textOverflow: "ellipsis" }]}>
                                    {sp().name}
                                  </Text>
                                  <If when={sp().latinName != null && (sp().latinName ?? "").length > 0}>
                                    {() => (
                                      <Text style={{ fontSize: TEXT.caption, fontStyle: "italic", color: token("muted-foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}>
                                        {sp().latinName ?? ""}
                                      </Text>
                                    )}
                                  </If>
                                </View>
                                <Text style={[textStyle("caption", "muted-foreground"), { flexShrink: 0, fontVariant: ["tabular-nums"] }]}>
                                  {[sp().firstDate, sp().place, String(sp().photoCount) + " 张"]
                                    .filter((x): x is string => typeof x === "string" && x.length > 0)
                                    .join(" / ")}
                                </Text>
                              </View>
                            )}
                          </Each>
                        </View>
                      </If>
                    </View>
                  )}
                </If>

                <If when={!tl().fromBackend && legacyDateGroups().length > 0}>
                  {() => (
                    <View style={{ flexDirection: "column", gap: 8 }}>
                      <Each of={legacyDateGroups()} key={(g) => g.key}>
                        {(group) => (
                          <View style={flatCardStyle({ padding: 10, gap: 8 })}>
                            <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                              <Text style={[textStyle("label", "foreground", "600"), { fontVariant: ["tabular-nums"] }]}>
                                {group().key}
                              </Text>
                              <Text style={[textStyle("caption", "muted-foreground"), { fontVariant: ["tabular-nums"] }]}>
                                {String(group().species.length) + " 种 / " + String(group().photoCount) + " 张"}
                              </Text>
                            </View>
                            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 6 }}>
                              <Each of={group().species} key={(s) => s.name}>
                                {(sp) => (
                                  <Button
                                    label={sp().name + " " + String(sp().count)}
                                    size="sm"
                                    variant={activeFilter() === sp().name ? "primary" : "secondary"}
                                    onPress={() => toggleSpeciesFilter(sp().name)}
                                  />
                                )}
                              </Each>
                            </View>
                          </View>
                        )}
                      </Each>
                    </View>
                  )}
                </If>
              </Scroll>
            );
          }}
        </If>

        {/* Tab 5: 地区（仿中国观鸟记录中心：地区级联下钻 + 结构化鸟种列表） */}
        <If when={viewTab() === "region"}>
          {() => {
            const reg = () => regionsVm();
            const curCountry = () => selectedCountryObj();
            const activeCountryName = () => reg().selectedCountry ?? (selectedCountry() || null);
            const activeProvName = () => reg().selectedProvince ?? (selectedProvince() || null);
            const activePlaceName = () => (selectedPlace().trim().length > 0 ? selectedPlace().trim() : null);
            const currentProvObj = () => {
              const c = curCountry();
              const pName = activeProvName();
              if (!c || !pName) return null;
              return c.provinces.find((p) => p.province === pName) ?? null;
            };
            const placeBuckets = () =>
              activeProvName() != null
                ? regionPlaceBuckets(reg().species, currentProvObj()?.places ?? [])
                : [];
            const quickCounts = () => regionQuickFilterCounts(reg().species, activePlaceName());
            const maxCountrySpecies = () =>
              reg().countries.reduce((m, c) => (c.speciesCount > m ? c.speciesCount : m), 0);
            const maxProvSpecies = () =>
              (curCountry()?.provinces ?? []).reduce((m, p) => (p.speciesCount > m ? p.speciesCount : m), 0);
            const hasSelectorContent = () =>
              (activeCountryName() == null && reg().countries.length > 0) ||
              (activeCountryName() != null && activeProvName() == null && (curCountry()?.provinces.length ?? 0) > 0) ||
              (activeProvName() != null && placeBuckets().length > 0);
            const showFamilyCol = () => containerWidth() >= 580;
            const showDateCol = () => containerWidth() >= 520;
            const showPlaceCol = () => containerWidth() >= 720;
            const legacyLocs = () => groupSpeciesByLocation(filterSpecies(data().species, query()));

            return (
              <If
                when={reg().fromBackend}
                else={
                  <Scroll
                    testID="species-region-list"
                    style={{ flex: 1, minHeight: 0 }}
                    contentStyle={{ flexDirection: "column", padding: 12, gap: 8 }}
                  >
                    <View style={[flatCardStyle({ padding: 6, gap: 6 }), { flexDirection: "row", flexWrap: "wrap", alignItems: "center" }]}>
                      <Button
                        testID="species-region-root"
                        size="sm"
                        label="全部地区"
                        variant="primary"
                        onPress={() => selectRegion("", "")}
                      />
                    </View>
                    <Each of={legacyLocs()} key={(g) => g.key}>
                      {(group) => (
                        <View style={[flatCardStyle({ padding: 0, gap: 0 }), { overflow: "hidden" }]}>
                          <View
                            style={{
                              flexDirection: "row",
                              alignItems: "center",
                              justifyContent: "space-between",
                              gap: 8,
                              paddingHorizontal: 10,
                              paddingVertical: 8,
                              borderBottomWidth: HAIRLINE,
                              borderStyle: "solid",
                              borderColor: token("border"),
                              backgroundColor: token("pitta-list"),
                            }}
                          >
                            <View style={{ flexDirection: "row", alignItems: "center", gap: 6, flex: 1, minWidth: 0 }}>
                              <Icon name="map" size={14} color={token("muted-foreground")} />
                              <Text
                                style={[
                                  textStyle("label", "foreground", "600"),
                                  { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" },
                                ]}
                              >
                                {group().key}
                              </Text>
                            </View>
                            <Text style={[textStyle("caption", "muted-foreground"), { fontVariant: ["tabular-nums"] }]}>
                              {String(group().species.length) + " 种 / " + String(group().photoCount) + " 张"}
                            </Text>
                          </View>
                          <Each of={group().species} key={(s) => s.name}>
                            {(sp, spIdx) => (
                              <View
                                accessible
                                role="button"
                                focusable
                                onPress={() => toggleSpeciesFilter(sp().name)}
                                style={{
                                  flexDirection: "row",
                                  alignItems: "center",
                                  gap: 8,
                                  paddingHorizontal: 10,
                                  paddingVertical: 6,
                                  borderTopWidth: spIdx() > 0 ? HAIRLINE : 0,
                                  borderStyle: "solid",
                                  borderColor: token("border"),
                                  backgroundColor: activeFilter() === sp().name ? token("selection") : "transparent",
                                }}
                                hoverStyle={{ backgroundColor: token("accent") }}
                              >
                                <Text
                                  style={[
                                    textStyle("caption", "muted-foreground"),
                                    { width: 28, textAlign: "right", fontVariant: ["tabular-nums"] },
                                  ]}
                                >
                                  {String(spIdx() + 1)}
                                </Text>
                                <View style={{ flex: 1, minWidth: 0, flexDirection: "column", gap: 1 }}>
                                  <Text style={[textStyle("label", "foreground", "600"), { numberOfLines: 1, textOverflow: "ellipsis" }]}>
                                    {sp().name}
                                  </Text>
                                  <If when={sp().latinName != null && (sp().latinName ?? "").length > 0}>
                                    {() => (
                                      <Text style={{ fontSize: TEXT.caption, fontStyle: "italic", color: token("muted-foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}>
                                        {sp().latinName ?? ""}
                                      </Text>
                                    )}
                                  </If>
                                </View>
                                <Text style={[textStyle("caption", "muted-foreground"), { fontVariant: ["tabular-nums"] }]}>
                                  {String(sp().count) + " 张"}
                                </Text>
                              </View>
                            )}
                          </Each>
                        </View>
                      )}
                    </Each>
                  </Scroll>
                }
              >
                <View
                  testID="species-region-list"
                  style={{ flex: 1, minHeight: 0, minWidth: 0, flexDirection: "column", padding: 12, gap: 8 }}
                >
                  {/* 地区面包屑导航栏 */}
                  <View
                    style={[
                      flatCardStyle({ padding: 6, gap: 6 }),
                      { flexShrink: 0, flexDirection: "row", flexWrap: "wrap", alignItems: "center" },
                    ]}
                  >
                    <Button
                      testID="species-region-root"
                      size="sm"
                      label="全部地区"
                      variant={activeCountryName() == null ? "primary" : "ghost"}
                      onPress={() => selectRegion("", "")}
                    />
                    <If when={activeCountryName() != null}>
                      {() => (
                        <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                          <Text style={textStyle("caption", "muted-foreground")}>{"/"}</Text>
                          <Button
                            testID="species-region-crumb-country"
                            size="sm"
                            label={activeCountryName() ?? ""}
                            variant={activeProvName() == null ? "primary" : "ghost"}
                            onPress={() => selectRegion(activeCountryName() ?? "", "")}
                          />
                        </View>
                      )}
                    </If>
                    <If when={activeProvName() != null}>
                      {() => (
                        <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                          <Text style={textStyle("caption", "muted-foreground")}>{"/"}</Text>
                          <Button
                            testID="species-region-crumb-province"
                            size="sm"
                            label={activeProvName() ?? ""}
                            variant={activePlaceName() == null ? "primary" : "ghost"}
                            onPress={() => selectedPlace.set("")}
                          />
                        </View>
                      )}
                    </If>
                    <If when={activePlaceName() != null}>
                      {() => (
                        <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                          <Text style={textStyle("caption", "muted-foreground")}>{"/"}</Text>
                          <Text testID="species-region-crumb-place" style={textStyle("label", "foreground", "600")}>
                            {activePlaceName() ?? ""}
                          </Text>
                        </View>
                      )}
                    </If>
                    <View style={{ flex: 1, minWidth: 0 }} />
                    <If when={hasSelectorContent()}>
                      <Button
                        testID="species-region-toggle-selector"
                        size="sm"
                        variant="ghost"
                        icon={regionSelectorCollapsed() ? "chevronDown" : "chevronUp"}
                        label={regionSelectorCollapsed() ? "展开地区" : "收起地区"}
                        onPress={() => regionSelectorCollapsed.set(!regionSelectorCollapsed())}
                      />
                    </If>
                  </View>

                  {/* 地区层级列表：国家 -> 省州 -> 地点 */}
                  <If when={!regionSelectorCollapsed() && activeCountryName() == null && reg().countries.length > 0}>
                    {() => (
                      <View style={[flatCardStyle({ padding: 0, gap: 0 }), { flexShrink: 0, overflow: "hidden" }]}>
                        <Each of={reg().countries} key={(c) => c.country}>
                          {(c, cIdx) => {
                            const ratioPct = () => computeRegionRatioPct(c().speciesCount, maxCountrySpecies());
                            const metaText = () => formatRegionCountryMeta(c());
                            return (
                              <View
                                testID={"species-country-" + String(cIdx())}
                                accessible
                                role="button"
                                focusable
                                onPress={() => selectRegion(c().country, "")}
                                style={{
                                  flexDirection: "column",
                                  gap: 4,
                                  paddingHorizontal: 10,
                                  paddingVertical: 7,
                                  borderTopWidth: cIdx() > 0 ? HAIRLINE : 0,
                                  borderStyle: "solid",
                                  borderColor: token("border"),
                                }}
                                hoverStyle={{ backgroundColor: token("accent") }}
                              >
                                <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                                  <Text
                                    style={[
                                      textStyle("caption", "muted-foreground"),
                                      { width: 24, textAlign: "right", flexShrink: 0, fontVariant: ["tabular-nums"] },
                                    ]}
                                  >
                                    {"#" + String(cIdx() + 1)}
                                  </Text>
                                  <Icon name="globe" size={13} color={token("muted-foreground")} />
                                  <Text style={[textStyle("label", "foreground", "600"), { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }]}>
                                    {c().country}
                                  </Text>
                                  <Text style={[textStyle("caption", "primary", "600"), { flexShrink: 0, fontVariant: ["tabular-nums"] }]}>
                                    {String(c().speciesCount) + " 种"}
                                  </Text>
                                  <If when={metaText().length > 0}>
                                    {() => (
                                      <Text style={[textStyle("caption", "muted-foreground"), { flexShrink: 0, fontVariant: ["tabular-nums"] }]}>
                                        {metaText()}
                                      </Text>
                                    )}
                                  </If>
                                  <Icon name="chevronRight" size={12} color={token("muted-foreground")} />
                                </View>
                                <View style={{ width: "100%", height: 2, borderRadius: 1, backgroundColor: token("muted"), overflow: "hidden" }}>
                                  <View style={{ width: `${ratioPct()}%`, height: 2, borderRadius: 1, backgroundColor: token("primary") }} />
                                </View>
                              </View>
                            );
                          }}
                        </Each>
                      </View>
                    )}
                  </If>

                  <If when={!regionSelectorCollapsed() && activeCountryName() != null && activeProvName() == null && curCountry() != null}>
                    {() => (
                      <View style={[flatCardStyle({ padding: 0, gap: 0 }), { flexShrink: 0, overflow: "hidden" }]}>
                        <Scroll style={{ maxHeight: 168 }} contentStyle={{ flexDirection: "column" }}>
                          <Each of={curCountry()!.provinces} key={(p) => p.province}>
                            {(prov, pIdx) => {
                              const ratioPct = () => computeRegionRatioPct(prov().speciesCount, maxProvSpecies());
                              const metaText = () => formatRegionProvinceMeta(prov());
                              return (
                                <View
                                  testID={"species-province-" + String(pIdx())}
                                  accessible
                                  role="button"
                                  focusable
                                  onPress={() => selectRegion(prov().country, prov().province)}
                                  style={{
                                    flexDirection: "column",
                                    gap: 4,
                                    paddingHorizontal: 10,
                                    paddingVertical: 7,
                                    borderTopWidth: pIdx() > 0 ? HAIRLINE : 0,
                                    borderStyle: "solid",
                                    borderColor: token("border"),
                                  }}
                                  hoverStyle={{ backgroundColor: token("accent") }}
                                >
                                  <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                                    <Text
                                      style={[
                                        textStyle("caption", "muted-foreground"),
                                        { width: 24, textAlign: "right", flexShrink: 0, fontVariant: ["tabular-nums"] },
                                      ]}
                                    >
                                      {"#" + String(pIdx() + 1)}
                                    </Text>
                                    <Icon name="map" size={13} color={token("muted-foreground")} />
                                    <Text style={[textStyle("label", "foreground", "600"), { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }]}>
                                      {prov().province}
                                    </Text>
                                    <Text style={[textStyle("caption", "primary", "600"), { flexShrink: 0, fontVariant: ["tabular-nums"] }]}>
                                      {String(prov().speciesCount) + " 种"}
                                    </Text>
                                    <If when={metaText().length > 0}>
                                      {() => (
                                        <Text style={[textStyle("caption", "muted-foreground"), { flexShrink: 0, fontVariant: ["tabular-nums"] }]}>
                                          {metaText()}
                                        </Text>
                                      )}
                                    </If>
                                    <Icon name="chevronRight" size={12} color={token("muted-foreground")} />
                                  </View>
                                  <View style={{ width: "100%", height: 2, borderRadius: 1, backgroundColor: token("muted"), overflow: "hidden" }}>
                                    <View style={{ width: `${ratioPct()}%`, height: 2, borderRadius: 1, backgroundColor: token("primary") }} />
                                  </View>
                                </View>
                              );
                            }}
                          </Each>
                        </Scroll>
                      </View>
                    )}
                  </If>

                  <If when={!regionSelectorCollapsed() && activeProvName() != null && placeBuckets().length > 0}>
                    {() => (
                      <View
                        testID="species-region-places"
                        style={[
                          flatCardStyle({ padding: 6, gap: 6 }),
                          { flexShrink: 0, flexDirection: "row", flexWrap: "wrap", alignItems: "center" },
                        ]}
                      >
                        <Button
                          testID="species-place-all"
                          size="sm"
                          label={"全部地点 (" + String(reg().species.length) + ")"}
                          variant={activePlaceName() == null ? "primary" : "secondary"}
                          onPress={() => selectedPlace.set("")}
                        />
                        <Each of={placeBuckets()} key={(b) => b.place}>
                          {(bucket, bIdx) => (
                            <Button
                              testID={"species-place-" + String(bIdx())}
                              size="sm"
                              label={bucket().place + " (" + String(bucket().speciesCount) + ")"}
                              variant={activePlaceName() === bucket().place ? "primary" : "secondary"}
                              onPress={() =>
                                selectedPlace.set(activePlaceName() === bucket().place ? "" : bucket().place)
                              }
                            />
                          )}
                        </Each>
                      </View>
                    )}
                  </If>

                  {/* 仿观鸟记录中心：所见鸟种结构化表格列表 */}
                  <If when={reg().species.length > 0}>
                    {() => (
                      <View
                        testID="species-region-species"
                        style={[
                          flatCardStyle({ padding: 0, gap: 0 }),
                          { flex: 1, minHeight: 0, minWidth: 0, overflow: "hidden" },
                        ]}
                      >
                        {/* 列表工具条：计数 + 快速筛选（全部在最左） + 排序 */}
                        <View
                          style={{
                            flexShrink: 0,
                            flexDirection: "row",
                            flexWrap: "wrap",
                            alignItems: "center",
                            gap: 6,
                            paddingHorizontal: 10,
                            paddingVertical: 7,
                            borderBottomWidth: HAIRLINE,
                            borderStyle: "solid",
                            borderColor: token("border"),
                          }}
                        >
                          <Text
                            testID="species-region-count"
                            style={[textStyle("label", "foreground", "600"), { flexShrink: 0, fontVariant: ["tabular-nums"] }]}
                          >
                            {(() => {
                              const shown = regionSpeciesRows().length;
                              const total = reg().species.length;
                              return shown === total
                                ? "所见鸟种 (" + String(total) + ")"
                                : "所见鸟种 (" + String(shown) + " / " + String(total) + ")";
                            })()}
                          </Text>
                          <Button
                            testID="species-region-filter-all"
                            size="sm"
                            label={"全部 (" + String(quickCounts().all) + ")"}
                            variant={regionSpeciesFilter() === "all" ? "primary" : "ghost"}
                            onPress={() => regionSpeciesFilter.set("all")}
                          />
                          <Button
                            testID="species-region-filter-protected"
                            size="sm"
                            label={"保护种 (" + String(quickCounts().protectedCount) + ")"}
                            variant={regionSpeciesFilter() === "protected" ? "primary" : "ghost"}
                            onPress={() => regionSpeciesFilter.set("protected")}
                          />
                          <Button
                            testID="species-region-filter-photos"
                            size="sm"
                            label={"有照片 (" + String(quickCounts().withPhotosCount) + ")"}
                            variant={regionSpeciesFilter() === "withPhotos" ? "primary" : "ghost"}
                            onPress={() => regionSpeciesFilter.set("withPhotos")}
                          />
                          <View style={{ flex: 1, minWidth: 0 }} />
                          <Button
                            testID="species-region-sort"
                            size="sm"
                            variant="secondary"
                            label={regionSortLabelOf(regionSpeciesSort())}
                            onPress={() => regionSpeciesSort.set(nextRegionSort(regionSpeciesSort()))}
                          />
                        </View>

                        {/* 固定表头（点击列头切换排序） */}
                        <View
                          testID="species-region-table-header"
                          style={{
                            flexShrink: 0,
                            height: 28,
                            flexDirection: "row",
                            alignItems: "center",
                            gap: 8,
                            paddingHorizontal: 10,
                            borderBottomWidth: HAIRLINE,
                            borderStyle: "solid",
                            borderColor: token("border"),
                            backgroundColor: token("pitta-list"),
                          }}
                        >
                          <Text
                            style={[
                              textStyle("caption", "muted-foreground", "500"),
                              { width: 32, textAlign: "right", flexShrink: 0, fontVariant: ["tabular-nums"] },
                            ]}
                          >
                            {"#"}
                          </Text>
                          <View
                            accessible
                            role="button"
                            onPress={() => regionSpeciesSort.set("name")}
                            style={{ flex: 1, minWidth: 0 }}
                          >
                            <Text
                              style={[
                                textStyle(
                                  "caption",
                                  regionSpeciesSort() === "name" ? "primary" : "muted-foreground",
                                  regionSpeciesSort() === "name" ? "600" : "500",
                                ),
                                { numberOfLines: 1, textOverflow: "ellipsis" },
                              ]}
                            >
                              {"物种"}
                            </Text>
                          </View>
                          <If when={showFamilyCol()}>
                            <View
                              accessible
                              role="button"
                              onPress={() => regionSpeciesSort.set("taxonomy")}
                              style={{ width: 84, flexShrink: 0 }}
                            >
                              <Text
                                style={[
                                  textStyle(
                                    "caption",
                                    regionSpeciesSort() === "taxonomy" ? "primary" : "muted-foreground",
                                    regionSpeciesSort() === "taxonomy" ? "600" : "500",
                                  ),
                                  { numberOfLines: 1, textOverflow: "ellipsis" },
                                ]}
                              >
                                {"科"}
                              </Text>
                            </View>
                          </If>
                          <View
                            accessible
                            role="button"
                            onPress={() => regionSpeciesSort.set("records")}
                            style={{ width: 58, flexShrink: 0, alignItems: "flex-end" }}
                          >
                            <Text
                              style={[
                                textStyle(
                                  "caption",
                                  regionSpeciesSort() === "records" ? "primary" : "muted-foreground",
                                  regionSpeciesSort() === "records" ? "600" : "500",
                                ),
                              ]}
                            >
                              {"记录"}
                            </Text>
                          </View>
                          <View
                            accessible
                            role="button"
                            onPress={() => regionSpeciesSort.set("photos")}
                            style={{ width: 56, flexShrink: 0, alignItems: "flex-end" }}
                          >
                            <Text
                              style={[
                                textStyle(
                                  "caption",
                                  regionSpeciesSort() === "photos" ? "primary" : "muted-foreground",
                                  regionSpeciesSort() === "photos" ? "600" : "500",
                                ),
                              ]}
                            >
                              {"照片"}
                            </Text>
                          </View>
                          <If when={showDateCol()}>
                            <View
                              accessible
                              role="button"
                              onPress={() => regionSpeciesSort.set("firstDate")}
                              style={{ width: 84, flexShrink: 0, alignItems: "flex-end" }}
                            >
                              <Text
                                style={[
                                  textStyle(
                                    "caption",
                                    regionSpeciesSort() === "firstDate" ? "primary" : "muted-foreground",
                                    regionSpeciesSort() === "firstDate" ? "600" : "500",
                                  ),
                                ]}
                              >
                                {"首见日期"}
                              </Text>
                            </View>
                          </If>
                          <If when={showPlaceCol()}>
                            <View style={{ width: 124, flexShrink: 0 }}>
                              <Text
                                style={[
                                  textStyle("caption", "muted-foreground", "500"),
                                  { numberOfLines: 1, textOverflow: "ellipsis" },
                                ]}
                              >
                                {"观测地点"}
                              </Text>
                            </View>
                          </If>
                          <View style={{ width: 12, flexShrink: 0 }} />
                        </View>

                        {/* 虚拟化鸟种列表主体 */}
                        <If
                          when={regionSpeciesRows().length > 0}
                          else={
                            <View style={{ flex: 1, minHeight: 0, alignItems: "center", justifyContent: "center", paddingVertical: 20 }}>
                              <EmptyState
                                icon="search"
                                title="没有匹配的鸟种"
                                action={
                                  <Button
                                    label="清空筛选"
                                    size="sm"
                                    variant="secondary"
                                    onPress={() => {
                                      regionSpeciesFilter.set("all");
                                      selectedPlace.set("");
                                      query.set("");
                                    }}
                                  />
                                }
                              />
                            </View>
                          }
                        >
                          <List
                            testID="species-region-table-list"
                            each={regionSpeciesRows()}
                            estimatedItemSize={46}
                            keyExtractor={(row: { item: BirdingConfirmedItem; rank: number }) => row.item.speciesKey}
                            style={{ flex: 1, minHeight: 0, minWidth: 0 }}
                          >
                            {(row) => {
                              const sp = () => row().item;
                              const idx = () => row().rank - 1;
                              const recCount = () => effectiveRecordCountOf(sp());
                              const placeText = () =>
                                sp().places.length > 0 ? sp().places.slice(0, 2).join(" / ") : "—";
                              return (
                                <View
                                  testID={"species-region-sp-" + String(idx())}
                                  accessible
                                  role="button"
                                  focusable
                                  accessibilityLabel={sp().name + " " + String(recCount()) + " 次记录"}
                                  onPress={() => openSpeciesDetail(sp().speciesKey)}
                                  style={{
                                    flexDirection: "row",
                                    alignItems: "center",
                                    gap: 8,
                                    paddingHorizontal: 10,
                                    paddingVertical: 6,
                                    borderBottomWidth: HAIRLINE,
                                    borderStyle: "solid",
                                    borderColor: token("border"),
                                  }}
                                  hoverStyle={{ backgroundColor: token("accent") }}
                                  focusStyle={shellFocus()}
                                >
                                  <Text
                                    style={[
                                      textStyle("caption", "muted-foreground"),
                                      { width: 32, textAlign: "right", flexShrink: 0, fontVariant: ["tabular-nums"] },
                                    ]}
                                  >
                                    {String(row().rank)}
                                  </Text>
                                  <View style={{ flex: 1, minWidth: 0, flexDirection: "column", gap: 1 }}>
                                    <View style={{ flexDirection: "row", alignItems: "center", gap: 6, minWidth: 0 }}>
                                      <Text
                                        style={[
                                          textStyle("label", "foreground", "600"),
                                          { flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" },
                                        ]}
                                      >
                                        {sp().name}
                                      </Text>
                                      <If when={sp().protection != null && (sp().protection ?? "").length > 0}>
                                        {() => (
                                          <Badge
                                            label={sp().protection ?? ""}
                                            tone={protectionTone(sp().protection ?? "")}
                                          />
                                        )}
                                      </If>
                                    </View>
                                    <If when={sp().latinName != null && (sp().latinName ?? "").length > 0}>
                                      {() => (
                                        <Text
                                          style={{
                                            fontSize: TEXT.caption,
                                            fontStyle: "italic",
                                            color: token("muted-foreground"),
                                            numberOfLines: 1,
                                            textOverflow: "ellipsis",
                                          }}
                                        >
                                          {sp().latinName ?? ""}
                                        </Text>
                                      )}
                                    </If>
                                  </View>
                                  <If when={showFamilyCol()}>
                                    <Text
                                      style={[
                                        textStyle("caption", "muted-foreground"),
                                        { width: 84, flexShrink: 0, numberOfLines: 1, textOverflow: "ellipsis" },
                                      ]}
                                    >
                                      {sp().family ?? "—"}
                                    </Text>
                                  </If>
                                  <Text
                                    style={[
                                      textStyle("caption", "foreground", "600"),
                                      { width: 58, textAlign: "right", flexShrink: 0, fontVariant: ["tabular-nums"] },
                                    ]}
                                  >
                                    {String(recCount()) + " 次"}
                                  </Text>
                                  <Text
                                    style={[
                                      textStyle("caption", "muted-foreground"),
                                      { width: 56, textAlign: "right", flexShrink: 0, fontVariant: ["tabular-nums"] },
                                    ]}
                                  >
                                    {sp().photoCount > 0 ? String(sp().photoCount) + " 张" : "—"}
                                  </Text>
                                  <If when={showDateCol()}>
                                    <Text
                                      style={[
                                        textStyle("caption", "muted-foreground"),
                                        { width: 84, textAlign: "right", flexShrink: 0, fontVariant: ["tabular-nums"] },
                                      ]}
                                    >
                                      {sp().firstDate ?? sp().lastDate ?? "—"}
                                    </Text>
                                  </If>
                                  <If when={showPlaceCol()}>
                                    <Text
                                      style={[
                                        textStyle("caption", "muted-foreground"),
                                        { width: 124, flexShrink: 0, numberOfLines: 1, textOverflow: "ellipsis" },
                                      ]}
                                    >
                                      {placeText()}
                                    </Text>
                                  </If>
                                  <Icon name="chevronRight" size={12} color={token("muted-foreground")} />
                                </View>
                              );
                            }}
                          </List>
                        </If>
                      </View>
                    )}
                  </If>
                </View>
              </If>
            );
          }}
        </If>
      </If>

      {/* 就地「改为 / 改派」弹窗 */}
      <If when={reassignTarget() != null}>
        {() => {
          const tgt = () => reassignTarget()!;
          return (
            <View
              style={{
                position: "absolute",
                top: 0,
                left: 0,
                right: 0,
                bottom: 0,
                alignItems: "center",
                justifyContent: "center",
                backgroundColor: token("pitta-overlay"),
                padding: 16,
              }}
            >
              <View
                testID="species-rename-modal"
                style={[
                  flatCardStyle({ padding: 12, gap: 10 }),
                  {
                    width: "100%",
                    maxWidth: 380,
                    boxShadow: floatingShadow(),
                  },
                ]}
              >
                <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                  <Text style={[textStyle("body", "foreground", "600"), { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }]}>
                    {(() => {
                      const t = tgt();
                      return t.kind === "record"
                        ? "改派记录: " + t.displayName + " (" + t.day + ")"
                        : "修改物种: " + t.displayName;
                    })()}
                  </Text>
                  <View
                    accessible
                    role="button"
                    focusable
                    accessibilityLabel="关闭"
                    onPress={closeReassignModal}
                    style={{ width: 22, height: 22, borderRadius: RADIUS.inner, alignItems: "center", justifyContent: "center" }}
                    hoverStyle={{ backgroundColor: token("accent") }}
                    focusStyle={shellFocus()}
                  >
                    <Icon name="close" size={14} color={token("muted-foreground")} />
                  </View>
                </View>

                <CompositeInput
                  testID="species-rename-input"
                  size="sm"
                  value={reassignQuery()}
                  placeholder="输入目标物种名或搜索名录"
                  label="目标物种"
                  onChange={onReassignQueryChange}
                />

                <If when={reassignCandidates().length > 0}>
                  {() => (
                    <Scroll style={{ maxHeight: 180 }} contentStyle={{ flexDirection: "column", gap: 4 }}>
                      <Each of={reassignCandidates()} key={(c) => c.cnName + ":" + c.latinName}>
                        {(cand, cIdx) => (
                          <View
                            testID={"species-rename-cand-" + String(cIdx())}
                            accessible
                            role="button"
                            focusable
                            onPress={() => submitReassign(cand().cnName, cand().latinName)}
                            style={[
                              insetSurface({ padding: 8, gap: 2 }),
                              { flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 },
                            ]}
                            hoverStyle={{ backgroundColor: token("selection"), borderColor: token("primary") }}
                            focusStyle={shellFocus()}
                          >
                            <View style={{ flex: 1, minWidth: 0, flexDirection: "column", gap: 1 }}>
                              <Text style={[textStyle("caption", "foreground", "600"), { numberOfLines: 1, textOverflow: "ellipsis" }]}>
                                {cand().cnName}
                              </Text>
                              <If when={cand().latinName.length > 0}>
                                <Text
                                  style={{
                                    fontSize: TEXT.caption,
                                    fontStyle: "italic",
                                    color: token("muted-foreground"),
                                    numberOfLines: 1,
                                    textOverflow: "ellipsis",
                                  }}
                                >
                                  {cand().latinName}
                                </Text>
                              </If>
                            </View>
                            <If when={cand().family.length > 0}>
                              <Badge label={cand().family} tone="neutral" />
                            </If>
                          </View>
                        )}
                      </Each>
                    </Scroll>
                  )}
                </If>

                <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "flex-end", gap: 6 }}>
                  <Button testID="species-rename-cancel" label="取消" size="sm" variant="secondary" onPress={closeReassignModal} />
                  <Button
                    testID="species-rename-submit"
                    label="确认"
                    size="sm"
                    variant="primary"
                    disabled={reassignQuery().trim().length === 0}
                    onPress={() => submitReassign(reassignQuery())}
                  />
                </View>
              </View>
            </View>
          );
        }}
      </If>
    </View>
  );
}
