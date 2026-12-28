/** 筛选栏：搜索、选片四态、筛选开关、语义检索栏、相似顶条与排布控件。 */
import { cleanup, linkedSignal, signal, Text, token, View } from "nsh";
import { ToggleGroup, ToggleGroupItem, Separator } from "nsh-longbridge";
import { StateApi, TaskApi } from "pitta-native";
import { Badge, Button, CompositeInput, Dropdown, IconButton } from "../../kit";
import type { DropdownOption } from "../../kit";
import { cardShadow, HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import {
  buildSemanticVlmIndex,
  encodeSemanticVlmQuery,
  formatSemanticModelButtonLabel,
  getSemanticVlmApi,
  openSemanticVlmManagerDialog,
  refreshSemanticVlmStatus,
  semanticVlmLiveStatus,
} from "../plugins/builtins/semanticVlmPlugin";
import { SHELL_SIZE, textStyle } from "../style";
import { shellUi, toggleGridBirdCrop, type Snapshot } from "../state";
import { syncStateBusNow } from "../stateBus";
import { dispatchState } from "./commands";

/** 8 个高频观鸟语义快捷芯片（与 photo_engine::semantic_search::SemanticChip 严格对齐）。 */
const SEMANTIC_CHIPS: readonly { key: string; label: string }[] = [
  { key: "in_flight", label: "飞版" },
  { key: "flock", label: "群鸟" },
  { key: "sharp_focus", label: "精焦" },
  { key: "telephoto_close_up", label: "长焦特写" },
  { key: "wide_habitat", label: "广角生境" },
  { key: "backlit", label: "逆光" },
  { key: "feeding_nesting", label: "育雏喂食" },
  { key: "water_wetland", label: "水鸟湿地" },
];

const SIMILARITY_THRESHOLDS: readonly { value: number; label: string }[] = [
  { value: 0.55, label: "≥55%" },
  { value: 0.7, label: "≥70%" },
  { value: 0.8, label: "≥80%" },
];

type SemanticShellMeta = {
  semanticChips: string[];
  embeddingCount: number;
  extractingEmbeddings: boolean;
  similarityActive: boolean;
  similarityRefName: string | null;
  similarityThreshold: number;
  hasEmbedderPlugin: boolean;
};

function readSemanticShellMeta(): SemanticShellMeta {
  const empty: SemanticShellMeta = {
    semanticChips: [],
    embeddingCount: 0,
    extractingEmbeddings: false,
    similarityActive: false,
    similarityRefName: null,
    similarityThreshold: 0.55,
    hasEmbedderPlugin: false,
  };
  try {
    const api = StateApi as unknown as { shell?: () => unknown };
    if (typeof api.shell !== "function") return empty;
    const raw = api.shell();
    if (raw == null || typeof raw !== "object" || typeof (raw as { then?: unknown }).then === "function") return empty;
    const o = raw as Record<string, unknown>;
    return {
      semanticChips: Array.isArray(o.semanticChips)
        ? (o.semanticChips as unknown[]).filter((s): s is string => typeof s === "string" && s.length > 0)
        : [],
      embeddingCount: typeof o.embeddingCount === "number" && Number.isFinite(o.embeddingCount) ? Math.max(0, Math.floor(o.embeddingCount)) : 0,
      extractingEmbeddings: o.extractingEmbeddings === true,
      similarityActive: o.similarityActive === true,
      similarityRefName: typeof o.similarityRefName === "string" && o.similarityRefName.trim().length > 0 ? o.similarityRefName.trim() : null,
      similarityThreshold: typeof o.similarityThreshold === "number" && Number.isFinite(o.similarityThreshold) ? o.similarityThreshold : 0.55,
      hasEmbedderPlugin: o.hasEmbedderPlugin === true,
    };
  } catch {
    return empty;
  }
}

function callTaskMethod(name: "extractEmbeddings" | "cancelExtractEmbeddings"): boolean {
  try {
    const api = TaskApi as unknown as Record<string, unknown>;
    const fn = api[name];
    if (typeof fn === "function") {
      fn();
      return true;
    }
  } catch {
    // 忽略旧桥或 stub 缺失
  }
  return false;
}

type FormatFilter = "all" | "jpeg" | "raw";
type FlagFilter = "all" | "pick" | "reject" | "unflagged";
type RecognitionFilter = "all" | "confirmed" | "needs_review" | "unrecognized";
type ColorFilter = "all" | "red" | "yellow" | "green" | "blue" | "purple";

const FORMAT_OPTIONS: readonly { value: FormatFilter; label: string }[] = [
  { value: "all", label: "全部" },
  { value: "jpeg", label: "JPEG" },
  { value: "raw", label: "RAW" },
];

const FLAG_OPTIONS: readonly { value: FlagFilter; label: string }[] = [
  { value: "all", label: "全部" },
  { value: "pick", label: "入选" },
  { value: "reject", label: "淘汰" },
  { value: "unflagged", label: "未标记" },
];

const RECOGNITION_OPTIONS: readonly { value: RecognitionFilter; label: string }[] = [
  { value: "all", label: "全部" },
  { value: "confirmed", label: "已确认" },
  { value: "needs_review", label: "待复核" },
  { value: "unrecognized", label: "未识别" },
];

const COLOR_OPTIONS: readonly { value: Exclude<ColorFilter, "all">; label: string; tokenName: string }[] = [
  { value: "red", label: "红", tokenName: "chart-5" },
  { value: "yellow", label: "黄", tokenName: "chart-1" },
  { value: "green", label: "绿", tokenName: "chart-2" },
  { value: "blue", label: "蓝", tokenName: "chart-3" },
  { value: "purple", label: "紫", tokenName: "chart-4" },
];

function readShellExtraFilters(): {
  formatFilter: FormatFilter | null;
  flagFilter: FlagFilter | null;
  recognitionFilter: RecognitionFilter | null;
  colorFilter: ColorFilter | null;
} {
  try {
    const api = StateApi as unknown as { shell?: () => unknown };
    if (typeof api.shell !== "function") {
      return { formatFilter: null, flagFilter: null, recognitionFilter: null, colorFilter: null };
    }
    const raw = api.shell();
    if (raw == null || typeof raw !== "object" || typeof (raw as { then?: unknown }).then === "function") {
      return { formatFilter: null, flagFilter: null, recognitionFilter: null, colorFilter: null };
    }
    const o = raw as Record<string, unknown>;
    const f = o.formatFilter;
    const formatFilter: FormatFilter | null = f === "jpeg" || f === "raw" || f === "all" ? f : null;
    const fl = o.flagFilter;
    const flagFilter: FlagFilter | null =
      fl === "pick" || fl === "reject" || fl === "unflagged" || fl === "all"
        ? fl
        : o.unflaggedFilter === true
          ? "unflagged"
          : null;
    const rec = o.recognitionFilter;
    const recognitionFilter: RecognitionFilter | null =
      rec === "confirmed" || rec === "needs_review" || rec === "unrecognized" || rec === "all" ? rec : null;
    const col = o.colorFilter;
    const colorFilter: ColorFilter | null =
      col === "red" || col === "yellow" || col === "green" || col === "blue" || col === "purple" || col === "all"
        ? col
        : null;
    return { formatFilter, flagFilter, recognitionFilter, colorFilter };
  } catch {
    return { formatFilter: null, flagFilter: null, recognitionFilter: null, colorFilter: null };
  }
}

function isCommandAccepted(res: unknown): boolean {
  return res != null && typeof res === "object" && (res as { ok?: unknown }).ok === true;
}

function syncAfterSemanticDispatch(res: unknown, domains: string[]): void {
  if (isCommandAccepted(res)) {
    syncStateBusNow({ domains });
    return;
  }
  if (res != null && (typeof res === "object" || typeof res === "function") && typeof (res as { then?: unknown }).then === "function") {
    void (res as PromiseLike<unknown>).then(
      (resolved) => {
        if (isCommandAccepted(resolved)) {
          syncStateBusNow({ domains });
        }
      },
      () => {},
    );
  }
}

type ActiveChip = {
  id: string;
  label: string;
  onClear: () => void;
};

/** 最低评分筛选选项。 */
const MIN_RATING_OPTIONS: readonly { rating: number; label: string }[] = [
  { rating: 0, label: "全部" },
  { rating: 1, label: "≥1★" },
  { rating: 2, label: "≥2★" },
  { rating: 3, label: "≥3★" },
  { rating: 4, label: "≥4★" },
  { rating: 5, label: "≥5★" },
];

/** 媒体类型下拉选项。 */
const MEDIA_OPTIONS: DropdownOption[] = [
  { value: "all", label: "全部" },
  { value: "image", label: "图片" },
  { value: "video", label: "视频" },
  { value: "audio", label: "音频" },
];

/** 排序下拉的稳定标识与中文名，对应 photo-domain SortBy。 */
const SORT_OPTIONS: DropdownOption[] = [
  { value: "file_name", label: "文件名" },
  { value: "date_taken", label: "拍摄时间" },
  { value: "file_size", label: "文件大小" },
  { value: "rating", label: "评分" },
  { value: "modified", label: "修改时间" },
];

/** 网格列数下拉。 */
const COLUMN_OPTIONS: DropdownOption[] = [
  { value: "2", label: "2 列" },
  { value: "3", label: "3 列" },
  { value: "4", label: "4 列" },
  { value: "5", label: "5 列" },
  { value: "6", label: "6 列" },
];

const STACK_CYCLE: readonly ("none" | "by_file_name" | "by_time")[] = ["none", "by_file_name", "by_time"];

function nextStackMode(current: string | undefined): "none" | "by_file_name" | "by_time" {
  const idx = STACK_CYCLE.indexOf((current ?? "none") as "none" | "by_file_name" | "by_time");
  return STACK_CYCLE[(idx + 1) % STACK_CYCLE.length];
}

function stackModeLabel(mode: string | undefined): string {
  switch (mode) {
    case "by_file_name":
      return "按名堆叠";
    case "by_time":
      return "按时堆叠";
    default:
      return "不堆叠";
  }
}

/** 筛选栏 36px：搜索、媒体类型、核心选片四态、语义与筛选开关、右侧排布。 */
export function FilterBar(props: { snapshot: Snapshot }) {
  const query = linkedSignal(() => props.snapshot.searchQuery ?? "");
  const moreOpen = signal(false);
  const localFormat = signal<FormatFilter>("all");
  const localFlag = signal<FlagFilter>("all");
  const localRecognition = signal<RecognitionFilter>("all");
  const localColor = signal<ColorFilter>("all");

  const activeFilter = () => props.snapshot.hasActiveFilter === true;
  const semanticOpen = () => props.snapshot.semanticBarOpen === true;
  const semanticMeta = () => {
    void props.snapshot.revision;
    void props.snapshot.tasks;
    return readSemanticShellMeta();
  };
  const semanticModelLabel = () =>
    formatSemanticModelButtonLabel(semanticVlmLiveStatus(), semanticMeta().hasEmbedderPlugin);
  const embedTask = () =>
    Array.isArray(props.snapshot.tasks)
      ? props.snapshot.tasks.find((t) => (t.key === "embedding" || t.key === "embeddings" || t.key === "semantic") && t.running === true) ?? null
      : null;
  const isExtracting = () =>
    semanticMeta().extractingEmbeddings || embedTask() != null || semanticVlmLiveStatus().indexing;
  const embedProgressText = () => {
    const t = embedTask();
    if (t != null && typeof t.done === "number" && typeof t.total === "number" && t.total > 0) {
      return String(t.done) + "/" + String(t.total);
    }
    const vlmSt = semanticVlmLiveStatus();
    if (vlmSt.indexing && vlmSt.indexTotal > 0) {
      return String(vlmSt.indexDone) + "/" + String(vlmSt.indexTotal);
    }
    return "提取中";
  };
  const extractButtonSpec = (): {
    label: string;
    variant: "primary" | "secondary" | "ghost";
    forceRebuild: boolean;
  } => {
    const vlmSt = semanticVlmLiveStatus();
    const meta = semanticMeta();
    if (
      vlmSt.ready &&
      (meta.embeddingCount === 0 || (vlmSt.totalPhotos > 0 && vlmSt.indexedPhotos === 0))
    ) {
      return { label: "建立语义索引", variant: "primary", forceRebuild: false };
    }
    if (vlmSt.unindexedPhotos > 0 && vlmSt.indexedPhotos > 0) {
      return {
        label: `补全索引 (${vlmSt.indexedPhotos}/${vlmSt.totalPhotos})`,
        variant: "secondary",
        forceRebuild: false,
      };
    }
    if (
      (vlmSt.ready || vlmSt.indexedPhotos > 0 || vlmSt.totalPhotos > 0) &&
      (vlmSt.indexedPhotos > 0 || meta.embeddingCount > 0)
    ) {
      const count = vlmSt.indexedPhotos > 0 ? vlmSt.indexedPhotos : meta.embeddingCount;
      return { label: `已索引 ${count} · 重建`, variant: "ghost", forceRebuild: true };
    }
    if (meta.embeddingCount > 0) {
      return {
        label: "提取语义向量 (" + String(meta.embeddingCount) + ")",
        variant: "ghost",
        forceRebuild: true,
      };
    }
    return { label: "提取语义向量", variant: "ghost", forceRebuild: false };
  };
  const minRating = () => {
    const r = props.snapshot.minRating;
    return typeof r === "number" && Number.isFinite(r) ? Math.max(0, Math.min(5, Math.floor(r))) : 0;
  };
  const speciesFilter = () => props.snapshot.activeSpeciesFilter ?? null;
  const locationFilter = () => props.snapshot.activeLocationFilter ?? null;
  const extraShell = () => {
    void props.snapshot.revision;
    return readShellExtraFilters();
  };
  const formatFilter = (): FormatFilter => extraShell().formatFilter ?? localFormat();
  const flagFilter = (): FlagFilter => {
    const fromShell = extraShell().flagFilter;
    if (fromShell != null) return fromShell;
    if (props.snapshot.quickFilter === "pick") return "pick";
    return localFlag();
  };
  const recognitionFilter = (): RecognitionFilter => {
    const fromShell = extraShell().recognitionFilter;
    if (fromShell != null) return fromShell;
    if (props.snapshot.quickFilter === "review") return "needs_review";
    if (props.snapshot.quickFilter === "unrecognized") return "unrecognized";
    return localRecognition();
  };
  const colorFilter = (): ColorFilter => extraShell().colorFilter ?? localColor();

  let vlmDebounceTimer: ReturnType<typeof setTimeout> | null = null;
  let hasEncodedVlmQuery = false;
  const cancelVlmDebounce = () => {
    if (vlmDebounceTimer != null) {
      clearTimeout(vlmDebounceTimer);
      vlmDebounceTimer = null;
    }
  };
  cleanup(cancelVlmDebounce);

  const shouldAutoEncodeVlm = () =>
    semanticOpen() || semanticVlmLiveStatus().ready;

  let wasIndexing = false;
  queueMicrotask(() => {
    refreshSemanticVlmStatus();
  });
  const indexPollTimer = setInterval(() => {
    const extractingNow = isExtracting() || semanticVlmLiveStatus().indexing;
    if (!extractingNow && !wasIndexing) {
      return;
    }
    try {
      const drainFn = (TaskApi as unknown as { drainCommits?: () => unknown }).drainCommits;
      if (typeof drainFn === "function") {
        drainFn();
      }
    } catch {
      // 忽略无任务桥环境
    }
    const latest = refreshSemanticVlmStatus();
    syncStateBusNow({ domains: ["tasks", "pipeline", "view"] });
    const stillIndexing = latest.indexing || readSemanticShellMeta().extractingEmbeddings;
    if (wasIndexing && !stillIndexing) {
      wasIndexing = false;
      const trimmedQuery = query().trim();
      if (trimmedQuery.length > 0 && latest.ready && getSemanticVlmApi() != null) {
        hasEncodedVlmQuery = true;
        encodeSemanticVlmQuery(trimmedQuery);
      }
    } else {
      wasIndexing = stillIndexing;
    }
  }, 400);
  cleanup(() => clearInterval(indexPollTimer));

  const applyFormat = (next: FormatFilter) => {
    const res = dispatchState({ kind: "SetFormatFilter", format: next });
    if (isCommandAccepted(res) || extraShell().formatFilter == null) localFormat.set(next);
  };
  const applyFlag = (next: FlagFilter) => {
    const res = dispatchState({ kind: "SetFlagFilter", flag: next });
    if (isCommandAccepted(res)) {
      localFlag.set(next);
      return;
    }
    if (next === "pick" || next === "all") {
      dispatchState({ kind: "SetQuickFilter", filter: next });
    }
    localFlag.set(next);
  };
  const applyRecognition = (next: RecognitionFilter) => {
    const res = dispatchState({ kind: "SetRecognitionFilter", status: next });
    if (isCommandAccepted(res)) {
      localRecognition.set(next);
      return;
    }
    if (next === "needs_review") {
      dispatchState({ kind: "SetQuickFilter", filter: "review" });
    } else if (next === "unrecognized") {
      dispatchState({ kind: "SetQuickFilter", filter: "unrecognized" });
    } else if (next === "all") {
      dispatchState({ kind: "SetQuickFilter", filter: "all" });
    }
    localRecognition.set(next);
  };
  const applyColor = (next: ColorFilter) => {
    const res = dispatchState({ kind: "SetColorFilter", color: next });
    if (isCommandAccepted(res) || extraShell().colorFilter == null) localColor.set(next);
  };
  const clearAll = () => {
    cancelVlmDebounce();
    localFormat.set("all");
    localFlag.set("all");
    localRecognition.set("all");
    localColor.set("all");
    if (hasEncodedVlmQuery) {
      hasEncodedVlmQuery = false;
      encodeSemanticVlmQuery("");
    }
    dispatchState({ kind: "ClearAllFilters" });
  };

  const onSearch = (value: string) => {
    query.set(value);
    cancelVlmDebounce();
    const trimmed = value.trim();
    if (value === "") {
      dispatchState({ kind: "ClearSearchQuery" });
      if (hasEncodedVlmQuery || ((semanticOpen() || semanticVlmLiveStatus().ready) && getSemanticVlmApi() != null)) {
        hasEncodedVlmQuery = false;
        encodeSemanticVlmQuery("");
      }
    } else {
      dispatchState({ kind: "SetSearchQuery", query: value });
      if (trimmed.length > 0 && shouldAutoEncodeVlm() && getSemanticVlmApi() != null) {
        vlmDebounceTimer = setTimeout(() => {
          vlmDebounceTimer = null;
          hasEncodedVlmQuery = true;
          encodeSemanticVlmQuery(trimmed);
        }, 160);
      }
    }
  };

  const runImmediateVlmSearch = () => {
    cancelVlmDebounce();
    const raw = query();
    const trimmed = raw.trim();
    if (trimmed === "") {
      dispatchState({ kind: "ClearSearchQuery" });
      hasEncodedVlmQuery = false;
      encodeSemanticVlmQuery("");
      return;
    }
    if ((props.snapshot.searchQuery ?? "") !== raw) {
      dispatchState({ kind: "SetSearchQuery", query: raw });
    }
    hasEncodedVlmQuery = true;
    encodeSemanticVlmQuery(trimmed);
  };

  const mediaKind = () => props.snapshot.mediaKind ?? "all";
  const mediaValue = () => (MEDIA_OPTIONS.some((o) => o.value === mediaKind()) ? mediaKind() : "all");

  const quickFilter = () => props.snapshot.quickFilter ?? (activeFilter() ? "" : "all");

  const sortBy = () => props.snapshot.sortBy ?? "file_name";
  const direction = () => (props.snapshot.sortDirection === "desc" ? "desc" : "asc");
  const sortValue = () => (SORT_OPTIONS.some((o) => o.value === sortBy()) ? sortBy() : "file_name");

  const stackMode = () => props.snapshot.stackMode ?? "none";

  const columns = () => String(props.snapshot.columns ?? 4);
  const columnValue = () => (COLUMN_OPTIONS.some((o) => o.value === columns()) ? columns() : "4");

  const activeChips = (): ActiveChip[] => {
    const chips: ActiveChip[] = [];
    const q = (props.snapshot.searchQuery ?? "").trim();
    if (q.length > 0) {
      chips.push({ id: "search", label: "搜索: " + q, onClear: () => onSearch("") });
    }
    if (mediaKind() !== "all") {
      const mLabel = MEDIA_OPTIONS.find((o) => o.value === mediaKind())?.label ?? mediaKind();
      chips.push({ id: "media", label: "类型: " + mLabel, onClear: () => dispatchState({ kind: "SetMediaKind", mediaKind: "all" }) });
    }
    if (formatFilter() !== "all") {
      const fLabel = FORMAT_OPTIONS.find((o) => o.value === formatFilter())?.label ?? formatFilter();
      chips.push({ id: "format", label: "格式: " + fLabel, onClear: () => applyFormat("all") });
    }
    if (flagFilter() !== "all") {
      const flLabel = FLAG_OPTIONS.find((o) => o.value === flagFilter())?.label ?? flagFilter();
      chips.push({ id: "flag", label: "旗标: " + flLabel, onClear: () => applyFlag("all") });
    }
    if (recognitionFilter() !== "all") {
      const rLabel = RECOGNITION_OPTIONS.find((o) => o.value === recognitionFilter())?.label ?? recognitionFilter();
      chips.push({ id: "recog", label: "识别: " + rLabel, onClear: () => applyRecognition("all") });
    }
    if (colorFilter() !== "all") {
      const cLabel = COLOR_OPTIONS.find((o) => o.value === colorFilter())?.label ?? colorFilter();
      chips.push({ id: "color", label: "色标: " + cLabel, onClear: () => applyColor("all") });
    }
    if (minRating() > 0) {
      chips.push({ id: "rating", label: "星级: ≥" + String(minRating()) + "★", onClear: () => dispatchState({ kind: "SetMinRating", rating: 0 }) });
    }
    if (speciesFilter() != null) {
      chips.push({ id: "species", label: "物种: " + (speciesFilter() ?? ""), onClear: () => dispatchState({ kind: "SetSpeciesFilter", species: null }) });
    }
    if (locationFilter() != null) {
      chips.push({ id: "location", label: "地点: " + (locationFilter() ?? ""), onClear: () => dispatchState({ kind: "SetLocationFilter", location: null }) });
    }
    return chips;
  };

  const hasExtraActive = () =>
    minRating() > 0 ||
    mediaKind() !== "all" ||
    quickFilter() !== "all" ||
    formatFilter() !== "all" ||
    flagFilter() !== "all" ||
    recognitionFilter() !== "all" ||
    colorFilter() !== "all" ||
    speciesFilter() != null ||
    locationFilter() != null;

  return (
    <View testID="filter-bar" style={{ flexDirection: "column", backgroundColor: token("sidebar"), borderBottomWidth: HAIRLINE, borderStyle: "solid", borderColor: token("border") }}>
      <View style={{ minHeight: SHELL_SIZE.filterBar, flexDirection: "row", flexWrap: "wrap", alignItems: "center", columnGap: 4, rowGap: 4, paddingHorizontal: 8, paddingVertical: 4 }}>
        <CompositeInput
          testID="filter-search"
          size="sm"
          width={156}
          minWidth={132}
          focusTrigger={shellUi.focusSearchRequest()}
          value={query()}
          placeholder="搜索"
          label="搜索"
          onChange={onSearch}
        />
        <Dropdown
          testID="filter-media"
          size="sm"
          items={MEDIA_OPTIONS}
          value={mediaValue()}
          placeholder="全部"
          onChange={(value) => dispatchState({ kind: "SetMediaKind", mediaKind: value })}
        />
        <ToggleGroup
          testID="filter-triage-track"
          size="xs"
          spacing={0.5}
          accessibilityLabel="选片筛选"
          value={quickFilter() !== "" ? [quickFilter()] : []}
          onChange={(e) => {
            const next = e.value[0] ?? quickFilter();
            if (next != null && next !== "") dispatchState({ kind: "SetQuickFilter", filter: next });
          }}
          style={{
            padding: 2,
            gap: 2,
            borderRadius: RADIUS.inner,
            backgroundColor: token("pitta-tab-track"),
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("border"),
          }}
        >
          <Each
            of={[
              { id: "filter-all", key: "all", label: "全部" },
              { id: "filter-pick", key: "pick", label: "入选" },
              { id: "filter-review", key: "review", label: "待复核" },
              { id: "filter-unrecognized", key: "unrecognized", label: "未识别" },
            ]}
            key={(item) => item.key}
          >
            {(item) => (
              <ToggleGroupItem
                testID={item().id}
                value={item().key}
                accessibilityLabel={item().label}
                style={{
                  height: 22,
                  paddingHorizontal: 8,
                  borderRadius: 2,
                  backgroundColor: quickFilter() === item().key ? token("pitta-tab-active") : "transparent",
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: quickFilter() === item().key ? token("border") : "transparent",
                }}
                labelStyle={{
                  fontSize: TEXT.caption,
                  fontWeight: "500",
                  color: quickFilter() === item().key ? token("foreground") : token("muted-foreground"),
                }}
              >
                {item().label}
              </ToggleGroupItem>
            )}
          </Each>
        </ToggleGroup>
        <View style={{ flexGrow: 1, minWidth: 0 }} />
        <Button
          testID="filter-semantic"
          size="sm"
          label="语义"
          variant={semanticOpen() ? "secondary" : "ghost"}
          onPress={() => {
            const res = dispatchState({ kind: "ToggleSemanticBar" });
            syncAfterSemanticDispatch(res, ["view"]);
          }}
        />
        <Button
          testID="filter-more"
          size="sm"
          label="筛选"
          icon="sliders"
          variant={moreOpen() || hasExtraActive() ? "secondary" : "ghost"}
          onPress={() => moreOpen.set(!moreOpen())}
        />
        <Separator orientation="vertical" style={{ width: HAIRLINE, height: 14, marginHorizontal: 2, backgroundColor: token("border") }} />
        <Dropdown testID="filter-sort" size="sm" items={SORT_OPTIONS} value={sortValue()} placeholder="排序" onChange={(value) => dispatchState({ kind: "SetSortBy", by: value })} />
        {/* 方向切换：SetSort 需要同时带当前排序方式。 */}
        <Button
          testID="filter-dir"
          size="sm"
          icon={direction() === "desc" ? "arrowDown" : "arrowUp"}
          hint={direction() === "desc" ? "降序" : "升序"}
          variant="ghost"
          onPress={() => dispatchState({ kind: "SetSort", by: sortBy(), direction: direction() === "desc" ? "asc" : "desc" })}
        />
        <Button
          testID="filter-stack"
          size="sm"
          label={stackModeLabel(stackMode())}
          variant={stackMode() !== "none" ? "secondary" : "ghost"}
          onPress={() => dispatchState({ kind: "SetStackMode", mode: nextStackMode(stackMode()) })}
        />
        <IconButton
          testID="grid-bird-crop-toggle"
          size="sm"
          icon="scan"
          label={shellUi.gridBirdCrop() ? "关闭鸟体裁切 (Z)" : "鸟体裁切 (Z)"}
          selected={shellUi.gridBirdCrop()}
          onPress={() => toggleGridBirdCrop()}
        />
        <Dropdown testID="filter-columns" size="sm" items={COLUMN_OPTIONS} value={columnValue()} placeholder="列数" onChange={(value) => dispatchState({ kind: "SetGridColumns", columns: Number(value) })} />
      </View>
      <If when={semanticMeta().similarityActive}>
        {() => (
          <View
            testID="filter-similarity-bar"
            style={{
              flexDirection: "row",
              flexWrap: "wrap",
              alignItems: "center",
              columnGap: 6,
              rowGap: 4,
              paddingHorizontal: 8,
              paddingBottom: 4,
            }}
          >
            <Badge
              testID="filter-similarity-ref"
              tone="primary"
              label={"相似: " + (semanticMeta().similarityRefName ?? "当前照片")}
            />
            <Each of={SIMILARITY_THRESHOLDS} key={(th) => String(th.value)}>
              {(th) => (
                <Button
                  testID={"filter-similarity-th-" + String(Math.round(th().value * 100))}
                  size="sm"
                  label={th().label}
                  variant={Math.abs(semanticMeta().similarityThreshold - th().value) < 0.04 ? "secondary" : "ghost"}
                  onPress={() => dispatchState({ kind: "SetSimilarityThreshold", threshold: th().value })}
                />
              )}
            </Each>
            <View style={{ flexGrow: 1, minWidth: 0 }} />
            <Button
              testID="filter-similarity-exit"
              size="sm"
              icon="close"
              label="退出"
              variant="ghost"
              onPress={() => dispatchState({ kind: "ExitSimilaritySearch" })}
            />
          </View>
        )}
      </If>
      <If when={semanticOpen()}>
        {() => {
          queueMicrotask(() => {
            refreshSemanticVlmStatus();
          });
          const statusTimer = setInterval(() => {
            if (semanticVlmLiveStatus().downloading) {
              refreshSemanticVlmStatus();
            }
          }, 250);
          cleanup(() => clearInterval(statusTimer));

          return (
            <View
              testID="filter-semantic-bar"
              style={{
                flexDirection: "row",
                flexWrap: "wrap",
                alignItems: "center",
                columnGap: 4,
                rowGap: 4,
                marginHorizontal: 8,
                marginBottom: 6,
                paddingHorizontal: 8,
                paddingVertical: 6,
                borderRadius: RADIUS.inner,
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: token("border"),
                backgroundColor: token("card"),
                boxShadow: cardShadow(),
              }}
            >
              <Each of={SEMANTIC_CHIPS} key={(chip) => chip.key}>
                {(chip) => {
                  const active = () => semanticMeta().semanticChips.includes(chip().key);
                  return (
                    <Button
                      testID={"filter-semantic-chip-" + chip().key}
                      size="sm"
                      label={chip().label}
                      variant={active() ? "primary" : "ghost"}
                      onPress={() => dispatchState({ kind: "ToggleSemanticChip", chip: chip().key })}
                    />
                  );
                }}
              </Each>
              <Separator orientation="vertical" style={{ width: HAIRLINE, height: 14, marginHorizontal: 2, backgroundColor: token("border") }} />
              <Button
                testID="filter-find-similar"
                size="sm"
                label="相似画面"
                variant="secondary"
                onPress={() => dispatchState({ kind: "FindSimilar" })}
              />
              <If
                when={!isExtracting()}
                else={
                  <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                    <Text testID="filter-embed-progress" style={textStyle("caption", "primary", "500")}>
                      {embedProgressText()}
                    </Text>
                    <Button
                      testID="filter-embed-cancel"
                      size="sm"
                      label="取消"
                      variant="ghost"
                      onPress={() => {
                        callTaskMethod("cancelExtractEmbeddings");
                        refreshSemanticVlmStatus();
                      }}
                    />
                  </View>
                }
              >
                <Button
                  testID="filter-extract-embeddings"
                  size="sm"
                  label={extractButtonSpec().label}
                  variant={extractButtonSpec().variant}
                  onPress={() => {
                    const spec = extractButtonSpec();
                    const api = getSemanticVlmApi();
                    if (api != null && typeof api.buildIndex === "function") {
                      buildSemanticVlmIndex(spec.forceRebuild);
                      return;
                    }
                    if (!callTaskMethod("extractEmbeddings")) {
                      dispatchState({ kind: "ExtractEmbeddings" });
                    }
                  }}
                />
              </If>
              <Button
                testID="filter-semantic-model"
                size="sm"
                label={semanticModelLabel()}
                variant={semanticVlmLiveStatus().downloading ? "primary" : "secondary"}
                onPress={() => openSemanticVlmManagerDialog()}
              />
              <Separator orientation="vertical" style={{ width: HAIRLINE, height: 14, marginHorizontal: 2, backgroundColor: token("border") }} />
              <CompositeInput
                testID="filter-semantic-query"
                size="sm"
                width={196}
                minWidth={156}
                value={query()}
                placeholder="自然语言搜画面"
                label="语义描述检索"
                onChange={onSearch}
              />
              <Button
                testID="filter-semantic-search-btn"
                size="sm"
                label="语义搜"
                variant="secondary"
                onPress={runImmediateVlmSearch}
              />
            </View>
          );
        }}
      </If>
      <If when={activeChips().length > 0}>
        {() => (
          <View
            testID="filter-active-chips"
            style={{
              flexDirection: "row",
              flexWrap: "wrap",
              alignItems: "center",
              columnGap: 4,
              rowGap: 4,
              paddingHorizontal: 8,
              paddingBottom: 4,
            }}
          >
            <Each of={activeChips()} key={(chip) => chip.id}>
              {(chip) => (
                <Button
                  testID={"filter-chip-" + chip().id}
                  size="sm"
                  icon="close"
                  label={chip().label}
                  variant="secondary"
                  onPress={() => chip().onClear()}
                />
              )}
            </Each>
            <View style={{ flexGrow: 1, minWidth: 0 }} />
            <Button
              testID="filter-chips-clear-all"
              size="sm"
              label="清空"
              variant="ghost"
              onPress={clearAll}
            />
          </View>
        )}
      </If>
      <If when={moreOpen()}>
        {() => (
          <View
            testID="filter-more-panel"
            style={{
              flexDirection: "column",
              gap: 6,
              marginHorizontal: 8,
              marginBottom: 6,
              paddingHorizontal: 8,
              paddingVertical: 6,
              borderRadius: RADIUS.inner,
              borderWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("border"),
              backgroundColor: token("card"),
              boxShadow: cardShadow(),
            }}
          >
            <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", columnGap: 4, rowGap: 4 }}>
              <Text style={textStyle("caption", "muted-foreground", "600")}>{"星级"}</Text>
              <Each of={MIN_RATING_OPTIONS} key={(opt) => String(opt.rating)}>
                {(opt) => (
                  <Button
                    testID={"filter-min-rating-" + String(opt().rating)}
                    size="sm"
                    label={opt().label}
                    variant={minRating() === opt().rating ? "secondary" : "ghost"}
                    onPress={() => dispatchState({ kind: "SetMinRating", rating: opt().rating })}
                  />
                )}
              </Each>
              <Separator orientation="vertical" style={{ width: HAIRLINE, height: 14, marginHorizontal: 2, backgroundColor: token("border") }} />
              <Text style={textStyle("caption", "muted-foreground", "600")}>{"格式"}</Text>
              <Each of={FORMAT_OPTIONS} key={(opt) => opt.value}>
                {(opt) => (
                  <Button
                    testID={"filter-format-" + opt().value}
                    size="sm"
                    label={opt().label}
                    variant={formatFilter() === opt().value ? "secondary" : "ghost"}
                    onPress={() => applyFormat(opt().value)}
                  />
                )}
              </Each>
            </View>
            <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", columnGap: 4, rowGap: 4 }}>
              <Text style={textStyle("caption", "muted-foreground", "600")}>{"旗标"}</Text>
              <Each of={FLAG_OPTIONS} key={(opt) => opt.value}>
                {(opt) => (
                  <Button
                    testID={"filter-flag-" + opt().value}
                    size="sm"
                    label={opt().label}
                    variant={flagFilter() === opt().value ? "secondary" : "ghost"}
                    onPress={() => applyFlag(opt().value)}
                  />
                )}
              </Each>
              <Separator orientation="vertical" style={{ width: HAIRLINE, height: 14, marginHorizontal: 2, backgroundColor: token("border") }} />
              <Text style={textStyle("caption", "muted-foreground", "600")}>{"识别"}</Text>
              <Each of={RECOGNITION_OPTIONS} key={(opt) => opt.value}>
                {(opt) => (
                  <Button
                    testID={"filter-recognition-" + opt().value}
                    size="sm"
                    label={opt().label}
                    variant={recognitionFilter() === opt().value ? "secondary" : "ghost"}
                    onPress={() => applyRecognition(opt().value)}
                  />
                )}
              </Each>
            </View>
            <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", columnGap: 6, rowGap: 4 }}>
              <Text style={textStyle("caption", "muted-foreground", "600")}>{"色标"}</Text>
              <Each of={COLOR_OPTIONS} key={(opt) => opt.value}>
                {(opt) => {
                  const active = () => colorFilter() === opt().value;
                  return (
                    <View
                      testID={"filter-color-" + opt().value}
                      accessible
                      role="button"
                      focusable
                      accessibilityLabel={"色标 " + opt().label}
                      accessibilityState={{ selected: active() }}
                      onPress={() => applyColor(active() ? "all" : opt().value)}
                      style={{
                        height: 22,
                        paddingHorizontal: 6,
                        flexDirection: "row",
                        alignItems: "center",
                        gap: 4,
                        borderRadius: RADIUS.inner,
                        backgroundColor: active() ? token("selection") : "transparent",
                        borderWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: active() ? token("primary") : "transparent",
                      }}
                      hoverStyle={{ backgroundColor: token("accent") }}
                    >
                      <View
                        style={{
                          width: 8,
                          height: 8,
                          borderRadius: 4,
                          backgroundColor: String(token(opt().tokenName as Parameters<typeof token>[0])),
                        }}
                      />
                      <Text style={textStyle("caption", active() ? "primary" : "foreground", "500")}>
                        {opt().label}
                      </Text>
                    </View>
                  );
                }}
              </Each>
              <View style={{ flexGrow: 1, minWidth: 0 }} />
              <Button
                testID="filter-clear-all"
                size="sm"
                label="清空"
                variant="ghost"
                onPress={clearAll}
              />
            </View>
          </View>
        )}
      </If>
    </View>
  );
}
