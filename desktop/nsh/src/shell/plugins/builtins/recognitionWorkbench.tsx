// 内置观鸟插件：AI 识别工作台（com.pitta.ext.recognition-workbench）。
// 单只焦点校核台：左手单手排手位 + 裁片特写 + 内联名录搜索 + 单张同种聚合排雷墙。
import { cleanup, effect, Image, Scroll, signal, Text, token, View, type Component } from "nsh";
import { Button, Input } from "nsh/base";
import { PluginApi, StateApi } from "pitta-native";
import { Badge } from "../../../kit";
import { cardShadow, HAIRLINE, RADIUS } from "../../../kit/tokens";
import { fileUriToPath } from "../../pathUtils";
import {
  DEFAULT_CLASSIFIER_MODELS,
  DEFAULT_SNAPSHOT,
  isReviewSuspectSubject,
  legacyModeForClassifierModel,
  normalizeClassifierModels,
  normalizeShell,
  resolveSelectedClassifierModel,
  reviewSubjectSpeciesKey,
  shellUi,
  type ClassifierModelOption,
  type Snapshot,
} from "../../state";
import { subscribeStateBus, type StateBusOptions } from "../../stateBus";
import { ClassifierModelSelect, formatConfidence, formatRecognitionBackendLabel } from "../../dialogs/PluginModalDialog";
import { computeBirdCropLayout } from "../../views/GridView";
import type { PittaHostApi } from "../hostApi";

export const PLUGIN_ID = "com.pitta.ext.recognition-workbench";
export const LEGACY_ID = "pitta.recognition.workbench";

interface NormBBox {
  x1: number;
  y1: number;
  x2: number;
  y2: number;
}

interface CandidateRow {
  displayName: string;
  latinName: string;
  confidence: number | null;
}

interface SubjectRow {
  index: number;
  displayName: string;
  latinName: string;
  bbox?: NormBBox | null;
  confidence: number | null;
  gapToRunnerUp?: number | null;
  verified: boolean;
  source: string;
  backend?: string | null;
  needsReview: boolean;
  candidates?: CandidateRow[];
}

interface DirectorySpeciesRow {
  cnName: string;
  latinName: string;
  count: number;
}

interface InstalledModelInfo {
  id: string;
  legacyId: string;
  name: string;
  version: string;
  sizeBytes: number;
  sizeLabel: string;
}

interface RecognitionSnapshot {
  activePhoto: {
    name: string;
    path: string;
    thumb?: string | null;
    width?: number | null;
    height?: number | null;
    taxonName: string;
    humanVerified: boolean;
    recognitionStatus: string;
    isLifer?: boolean;
    protection?: string | null;
  } | null;
  selectedSubjectIndex?: number | null;
  subjectCount: number;
  subjects: SubjectRow[];
  providers: string[];
  modelsLoaded: boolean;
  modelsInstalled: boolean;
  hasBirdTrace?: boolean;
  hasBioClip?: boolean;
  modelsInstalledCount: number;
  installedModels: InstalledModelInfo[];
  selectedClassifierModel?: string;
  classifierModels: ClassifierModelOption[];
  modelSummary: string | null;
  needsReviewCount: number;
  needsReviewPhotoCount: number;
  currentReviewPhotoPos: number | null;
  directorySpecies: DirectorySpeciesRow[];
}

interface SpeciesCluster {
  key: string;
  label: string;
  displayName: string;
  latinName: string;
  subjects: SubjectRow[];
  count: number;
  unverifiedCount: number;
  suspectCount: number;
  minConfidence: number | null;
}

interface CatalogItem {
  cnName: string;
  latinName: string;
  family: string;
  protection: "I" | "II" | null;
  hint?: string;
}

interface MutateResult {
  ok: boolean;
  action: string;
  message: string;
}

interface QuickIdentifyResult {
  ok: boolean;
  status: string;
  candidates: unknown[];
  message: string;
}

function readRecognitionState(): RecognitionSnapshot {
  try {
    const raw = PluginApi.recognitionState() as Partial<RecognitionSnapshot> | null;
    if (raw && typeof raw === "object") {
      return {
        activePhoto: raw.activePhoto ?? null,
        selectedSubjectIndex:
          typeof raw.selectedSubjectIndex === "number" ? raw.selectedSubjectIndex : null,
        subjectCount: typeof raw.subjectCount === "number" ? raw.subjectCount : 0,
        subjects: Array.isArray(raw.subjects) ? raw.subjects : [],
        providers: Array.isArray(raw.providers) ? raw.providers : [],
        modelsLoaded: Boolean(raw.modelsLoaded),
        modelsInstalled: Boolean(raw.modelsInstalled),
        hasBirdTrace: typeof raw.hasBirdTrace === "boolean" ? raw.hasBirdTrace : undefined,
        hasBioClip: typeof raw.hasBioClip === "boolean" ? raw.hasBioClip : undefined,
        modelsInstalledCount: typeof raw.modelsInstalledCount === "number" ? raw.modelsInstalledCount : 0,
        installedModels: Array.isArray(raw.installedModels) ? raw.installedModels : [],
        selectedClassifierModel:
          typeof raw.selectedClassifierModel === "string" && raw.selectedClassifierModel.trim().length > 0
            ? raw.selectedClassifierModel.trim()
            : undefined,
        classifierModels: normalizeClassifierModels(raw.classifierModels),
        modelSummary: typeof raw.modelSummary === "string" && raw.modelSummary.length > 0 ? raw.modelSummary : null,
        needsReviewCount: typeof raw.needsReviewCount === "number" ? raw.needsReviewCount : 0,
        needsReviewPhotoCount: typeof raw.needsReviewPhotoCount === "number" ? raw.needsReviewPhotoCount : 0,
        currentReviewPhotoPos:
          typeof raw.currentReviewPhotoPos === "number" ? raw.currentReviewPhotoPos : null,
        directorySpecies: Array.isArray(raw.directorySpecies) ? raw.directorySpecies : [],
      };
    }
  } catch {
    // 无桥接时回退到空快照
  }
  return {
    activePhoto: null,
    subjectCount: 0,
    subjects: [],
    providers: [],
    modelsLoaded: false,
    modelsInstalled: false,
    modelsInstalledCount: 0,
    installedModels: [],
    classifierModels: [...DEFAULT_CLASSIFIER_MODELS],
    modelSummary: null,
    needsReviewCount: 0,
    needsReviewPhotoCount: 0,
    currentReviewPhotoPos: null,
    directorySpecies: [],
  };
}

function displaySpeciesLabel(raw: string | null | undefined): string {
  const trimmed = (raw ?? "").trim();
  return trimmed.length > 0 && trimmed !== "<未识别>" ? trimmed : "未识别";
}

function aggregateSubjectsBySpecies(subjects: SubjectRow[]): SpeciesCluster[] {
  const map = new Map<string, SubjectRow[]>();
  for (const s of subjects) {
    const key = reviewSubjectSpeciesKey(s);
    const bucket = map.get(key);
    if (bucket) bucket.push(s);
    else map.set(key, [s]);
  }
  const clusters: SpeciesCluster[] = [];
  for (const [key, members] of map.entries()) {
    const sorted = members.slice().sort((a, b) => {
      const sa = isReviewSuspectSubject(a) ? 0 : 1;
      const sb = isReviewSuspectSubject(b) ? 0 : 1;
      if (sa !== sb) return sa - sb;
      const ca = typeof a.confidence === "number" && Number.isFinite(a.confidence) ? a.confidence : Number.POSITIVE_INFINITY;
      const cb = typeof b.confidence === "number" && Number.isFinite(b.confidence) ? b.confidence : Number.POSITIVE_INFINITY;
      if (ca !== cb) return ca - cb;
      return a.index - b.index;
    });
    const latinName = sorted.find((m) => m.latinName?.trim())?.latinName ?? "";
    const minConfidence = sorted.reduce<number | null>((acc, m) => {
      if (typeof m.confidence !== "number" || !Number.isFinite(m.confidence)) return acc;
      return acc == null ? m.confidence : Math.min(acc, m.confidence);
    }, null);
    clusters.push({
      key,
      label: displaySpeciesLabel(key),
      displayName: key,
      latinName,
      subjects: sorted,
      count: sorted.length,
      unverifiedCount: sorted.filter((m) => !m.verified).length,
      suspectCount: sorted.filter((m) => isReviewSuspectSubject(m)).length,
      minConfidence,
    });
  }
  clusters.sort((a, b) => {
    if (b.count !== a.count) return b.count - a.count;
    const ca = a.minConfidence ?? Number.POSITIVE_INFINITY;
    const cb = b.minConfidence ?? Number.POSITIVE_INFINITY;
    if (ca !== cb) return ca - cb;
    return a.displayName.localeCompare(b.displayName);
  });
  return clusters;
}

/** 聚合一组主体的高频备选物种（排除本组当前物种），供「统一改种」一键快选。 */
function aggregateGroupCandidates(
  subjects: readonly SubjectRow[],
  excludeSpeciesKey: string | null,
): CatalogItem[] {
  const map = new Map<string, { cnName: string; latinName: string; hits: number; maxConf: number }>();
  for (const s of subjects) {
    if (!Array.isArray(s.candidates)) continue;
    for (const c of s.candidates) {
      const cn = (c.displayName ?? "").trim();
      if (!cn || cn === "<未识别>") continue;
      if (excludeSpeciesKey && cn === excludeSpeciesKey) continue;
      const conf = typeof c.confidence === "number" && Number.isFinite(c.confidence) ? c.confidence : 0;
      const prev = map.get(cn);
      if (prev) {
        prev.hits += 1;
        prev.maxConf = Math.max(prev.maxConf, conf);
        if (!prev.latinName && c.latinName?.trim()) prev.latinName = c.latinName.trim();
      } else {
        map.set(cn, {
          cnName: cn,
          latinName: (c.latinName ?? "").trim(),
          hits: 1,
          maxConf: conf,
        });
      }
    }
  }
  return Array.from(map.values())
    .sort((a, b) => (b.hits !== a.hits ? b.hits - a.hits : b.maxConf - a.maxConf))
    .slice(0, 4)
    .map((x) => ({
      cnName: x.cnName,
      latinName: x.latinName,
      family: "",
      protection: null,
      hint: x.maxConf > 0 ? formatConfidence(x.maxConf) || undefined : undefined,
    }));
}

function recordRecentSpecies(cnName: string, latinName: string): void {
  const cn = cnName.trim();
  if (!cn) return;
  const latin = latinName.trim();
  const prev = shellUi.reviewRecentSpecies();
  const next = [{ cnName: cn, latinName: latin }, ...prev.filter((r) => r.cnName !== cn)].slice(0, 8);
  shellUi.reviewRecentSpecies.set(next);
}

function mergeSpeciesSuggestions(query: string, dirSpecies: DirectorySpeciesRow[]): CatalogItem[] {
  const trimmed = query.trim();
  const needle = trimmed.toLowerCase();
  const seen = new Set<string>();
  const out: CatalogItem[] = [];
  const pushUnique = (item: CatalogItem) => {
    const key = (item.cnName || "").trim() + "|" + (item.latinName || "").trim().toLowerCase();
    if (!item.cnName?.trim() || seen.has(key)) return;
    seen.add(key);
    out.push(item);
  };

  if (needle === "") {
    for (const r of shellUi.reviewRecentSpecies()) {
      pushUnique({ cnName: r.cnName, latinName: r.latinName, family: "", protection: null, hint: "最近" });
    }
    for (const d of dirSpecies) {
      pushUnique({
        cnName: d.cnName,
        latinName: d.latinName,
        family: "",
        protection: null,
        hint: "×" + String(d.count),
      });
    }
    if (out.length < 12) {
      for (const c of searchSpeciesCatalog("", 12)) {
        pushUnique(c);
      }
    }
    return out.slice(0, 16);
  }

  for (const r of shellUi.reviewRecentSpecies()) {
    if (r.cnName.toLowerCase().includes(needle) || r.latinName.toLowerCase().includes(needle)) {
      pushUnique({ cnName: r.cnName, latinName: r.latinName, family: "", protection: null, hint: "最近" });
    }
  }
  for (const d of dirSpecies) {
    if (d.cnName.toLowerCase().includes(needle) || d.latinName.toLowerCase().includes(needle)) {
      pushUnique({
        cnName: d.cnName,
        latinName: d.latinName,
        family: "",
        protection: null,
        hint: "×" + String(d.count),
      });
    }
  }
  for (const c of searchSpeciesCatalog(trimmed, 15)) {
    pushUnique(c);
  }
  return out.slice(0, 18);
}

function SubjectCropThumb(props: {
  src: () => string;
  bbox: () => NormBBox | null | undefined;
  imgWidth: () => number | null | undefined;
  imgHeight: () => number | null | undefined;
  height: number;
  aspect: number;
  testID?: string;
}) {
  const layout = () => {
    const b = props.bbox();
    if (b == null) return null;
    return computeBirdCropLayout(b, props.imgWidth(), props.imgHeight(), props.aspect);
  };
  return (
    <View
      testID={props.testID}
      style={{
        width: "100%",
        height: props.height,
        borderRadius: RADIUS.inner,
        overflow: "hidden",
        backgroundColor: token("muted"),
        position: "relative",
        alignItems: "center",
        justifyContent: "center",
      }}
    >
      <If
        when={props.src() !== ""}
        else={<Text style={{ fontSize: 12, color: token("muted-foreground") }}>{"-"}</Text>}
      >
        {() => (
          <If
            when={layout() != null}
            else={
              <Image
                src={props.src()}
                accessible={false}
                style={{ width: "100%", height: "100%", objectFit: "contain", pointerEvents: "none" }}
              />
            }
          >
            {() => {
              const l = () => layout()!;
              return (
                <Image
                  src={props.src()}
                  accessible={false}
                  style={{
                    position: "absolute",
                    left: l().leftPct,
                    top: l().topPct,
                    width: l().widthPct,
                    height: l().heightPct,
                    pointerEvents: "none",
                  }}
                />
              );
            }}
          </If>
        )}
      </If>
    </View>
  );
}

function readSelectedPhotoName(api: PittaHostApi): string | null {
  try {
    const infoFn = (StateApi as unknown as { selectionInfo?: () => unknown }).selectionInfo;
    if (typeof infoFn === "function") {
      const info = infoFn() as { selectedFilenames?: unknown; selectedCount?: unknown; count?: unknown } | null;
      if (info && typeof info === "object") {
        if (Array.isArray(info.selectedFilenames) && typeof info.selectedFilenames[0] === "string" && info.selectedFilenames[0].length > 0) {
          return info.selectedFilenames[0];
        }
      }
    }
  } catch {
    // 忽略读取异常
  }
  try {
    const sh = api.shell() as { selectedFilenames?: unknown; selectedCount?: unknown; selected?: unknown; primaryName?: unknown } | null;
    if (sh && typeof sh === "object") {
      if (typeof sh.primaryName === "string" && sh.primaryName.length > 0) return sh.primaryName;
      if (Array.isArray(sh.selectedFilenames) && typeof sh.selectedFilenames[0] === "string" && sh.selectedFilenames[0].length > 0) {
        return sh.selectedFilenames[0];
      }
    }
  } catch {
    // 忽略读取异常
  }
  return null;
}

function searchSpeciesCatalog(query: string, limit = 12): CatalogItem[] {
  try {
    const res = PluginApi.catalogSearch(query, limit) as { items?: CatalogItem[] } | null;
    return Array.isArray(res?.items) ? res.items : [];
  } catch {
    return [];
  }
}

function subscribeState(onChange: () => void, options?: StateBusOptions): void {
  effect(() => {
    const unsub = subscribeStateBus(() => {
      onChange();
    }, options);
    if (unsub != null) {
      cleanup(unsub);
    }
  });
}

function cardStyle() {
  return {
    padding: 10,
    gap: 6,
    borderRadius: RADIUS.outer,
    borderWidth: HAIRLINE,
    borderStyle: "solid" as const,
    borderColor: token("border"),
    backgroundColor: token("card"),
    boxShadow: cardShadow(),
  };
}

function buttonStyle(primary = false) {
  return {
    paddingHorizontal: 10,
    paddingVertical: 5,
    borderRadius: 4,
    borderWidth: 0.5,
    borderStyle: "solid" as const,
    borderColor: token(primary ? "primary" : "border"),
    backgroundColor: token(primary ? "primary" : "pitta-button"),
  };
}

function protectionLabel(code: string | null | undefined): string | null {
  switch (code) {
    case "class1":
    case "I":
      return "一级保护";
    case "class2":
    case "II":
      return "二级保护";
    case "sanyou":
    case "三有":
      return "三有";
    default:
      return null;
  }
}

function activeSubjectOf(rec: RecognitionSnapshot): SubjectRow | null {
  if (rec.subjects.length === 0) return null;
  if (typeof rec.selectedSubjectIndex === "number") {
    const found = rec.subjects.find((s) => s.index === rec.selectedSubjectIndex);
    if (found != null) return found;
  }
  return rec.subjects[0];
}

function readShellSelectedSubjectIndex(api: PittaHostApi): number | null {
  try {
    const sh = api.shell() as { selectedSubjectIndex?: unknown } | null;
    if (sh && typeof sh.selectedSubjectIndex === "number" && Number.isFinite(sh.selectedSubjectIndex)) {
      return sh.selectedSubjectIndex;
    }
  } catch {
    // 忽略读取异常
  }
  return null;
}

function activeSubjectIndexOf(rec: RecognitionSnapshot, api: PittaHostApi): number {
  if (typeof rec.selectedSubjectIndex === "number") return rec.selectedSubjectIndex;
  const fromShell = readShellSelectedSubjectIndex(api);
  if (fromShell != null) return fromShell;
  return rec.subjects[0]?.index ?? 0;
}

function triggerDrawBoxRecognize(api: PittaHostApi): string {
  let viewMode = "grid";
  try {
    const sh = api.shell() as { viewMode?: unknown } | null;
    if (sh && typeof sh.viewMode === "string") viewMode = sh.viewMode;
  } catch {
    // ignore
  }
  if (viewMode !== "preview") {
    api.dispatch(JSON.stringify({ kind: "SetViewMode", mode: "preview" }));
  }
  api.dispatch(JSON.stringify({ kind: "ToggleRegionSelect", enabled: true }));
  const msg = "已进入预览框选识图，拖拽画框即可识别";
  api.notify(msg, false);
  return msg;
}

function resolveModelDisplayLabel(modelId: string, models: readonly ClassifierModelOption[]): string {
  const hit = models.find((m) => m.id === modelId);
  if (hit != null) return hit.name;
  return modelId || "自动优选";
}

function triggerReRecognizePhoto(
  api: PittaHostApi,
  classifierModel: string,
  models: readonly ClassifierModelOption[] = DEFAULT_CLASSIFIER_MODELS,
): string {
  const targetModel = classifierModel.trim() || "auto";
  try {
    const bridge = PluginApi as unknown as {
      reRecognizePhoto?: (requestJson: string) => { ok?: boolean; started?: boolean; status?: string; message?: string } | null;
    };
    if (typeof bridge.reRecognizePhoto === "function") {
      const res = bridge.reRecognizePhoto(
        JSON.stringify({
          classifierModel: targetModel,
          classifierMode: legacyModeForClassifierModel(targetModel),
        }),
      );
      const msg = res?.message || ("已触发重认（" + resolveModelDisplayLabel(targetModel, models) + "）");
      api.notify(msg, res?.ok === false);
      return msg;
    }
  } catch {
    // fallback to RecognizeSelected below
  }
  const fallback = api.dispatch(JSON.stringify({ kind: "RecognizeSelected" })) as {
    ok?: boolean;
    status?: string;
    message?: string;
    error?: string;
  } | null;
  const msg = fallback?.message || fallback?.error || "已触发重认当前照片";
  api.notify(msg, fallback?.ok === false && fallback?.status !== "no_model");
  return msg;
}

export function activateRecognitionWorkbench(api: PittaHostApi): void {
  const SubjectReviewPanel: Component = () => {
    const readDefaultModelFromHost = (r: RecognitionSnapshot): string => {
      try {
        const rawShell = api.shell();
        const norm = rawShell != null && typeof rawShell === "object" ? normalizeShell(rawShell as Partial<Record<string, unknown>>) : null;
        return resolveSelectedClassifierModel(
          r.selectedClassifierModel,
          norm?.settings?.recognitionClassifierModel,
          norm?.settings?.recognitionClassifierMode,
        );
      } catch {
        return r.selectedClassifierModel ?? "auto";
      }
    };
    const initialRec = readRecognitionState();
    const rec = signal<RecognitionSnapshot>(initialRec);
    const fallbackName = signal<string | null>(readSelectedPhotoName(api));
    const statusText = signal("");
    const searchQuery = signal("");
    const searchActiveIdx = signal(0);
    const batchSearchOpen = signal(false);
    const batchSearchCatalogReq = signal(-1);
    const reRecogModel = signal<string>(readDefaultModelFromHost(initialRec));
    let userPickedReRecogModel = false;
    let lastPhotoPath = rec().activePhoto?.path ?? "";

    const searchTargetMode = (): "single" | "batch" =>
      batchSearchOpen() && batchSearchCatalogReq() === shellUi.catalogSearchRequest()
        ? "batch"
        : "single";

    const searchResults = () =>
      shellUi.reviewInlineSearchOpen()
        ? mergeSpeciesSuggestions(searchQuery(), rec().directorySpecies)
        : [];

    const refresh = () => {
      const next = readRecognitionState();
      const nextPath = next.activePhoto?.path ?? "";
      if (nextPath !== lastPhotoPath) {
        lastPhotoPath = nextPath;
        batchSearchOpen.set(false);
        shellUi.reviewCheckedIndices.set([]);
        shellUi.reviewInlineSearchOpen.set(false);
        const curCluster = shellUi.reviewClusterSpecies();
        if (
          curCluster != null &&
          curCluster !== "" &&
          !next.subjects.some((s) => reviewSubjectSpeciesKey(s) === curCluster)
        ) {
          shellUi.reviewClusterSpecies.set(null);
          shellUi.reviewGroupFocusMode.set(false);
        }
      }
      rec.set(next);
      if (!userPickedReRecogModel) {
        reRecogModel.set(readDefaultModelFromHost(next));
      }
      fallbackName.set(readSelectedPhotoName(api));
    };

    subscribeState(refresh, {
      domains: ["selection", "library", "metadata", "pipeline", "plugins", "preview", "config"],
    });

    const activeName = () => rec().activePhoto?.name || fallbackName();
    const photoThumbSrc = () => rec().activePhoto?.thumb || rec().activePhoto?.path || "";
    const clusters = () => aggregateSubjectsBySpecies(rec().subjects);
    const recognizedSpeciesCount = () =>
      clusters().filter((c) => c.key !== "<未识别>").length;
    const suspectSubjects = () => rec().subjects.filter((s) => isReviewSuspectSubject(s));
    const suspectCount = () => suspectSubjects().length;
    const unverifiedCount = () => rec().subjects.filter((s) => !s.verified).length;

    const activeCluster = (): SpeciesCluster | null => {
      const list = clusters();
      if (list.length === 0) return null;
      const key = shellUi.reviewClusterSpecies();
      if (key == null) return null;
      if (key === "") return list[0];
      return list.find((c) => c.key === key) ?? null;
    };

    const filterKind = (): "all" | "suspect" | "species" => {
      if (shellUi.reviewClusterSpecies() != null) return "species";
      if (shellUi.reviewNeedsReviewOnly()) return "suspect";
      return "all";
    };

    const visibleSubjects = (): SubjectRow[] => {
      const fk = filterKind();
      if (fk === "species") {
        return activeCluster()?.subjects ?? [];
      }
      if (fk === "suspect") {
        return suspectSubjects();
      }
      return rec().subjects;
    };

    const focusedSubject = (): SubjectRow | null => {
      const vis = visibleSubjects();
      const all = rec().subjects;
      if (all.length === 0) return null;
      const idx = activeSubjectIndexOf(rec(), api);
      if (vis.length > 0) {
        return vis.find((s) => s.index === idx) ?? vis[0];
      }
      return all.find((s) => s.index === idx) ?? all[0];
    };

    const validCheckedIndices = (): number[] => {
      const visSet = new Set(visibleSubjects().map((s) => s.index));
      return shellUi.reviewCheckedIndices().filter((i) => visSet.has(i));
    };

    /** 批量操作目标：有勾选子集时作用于勾选集，否则作用于当前筛选分组全部个体。 */
    const batchTargetSubjects = (): SubjectRow[] => {
      const checked = validCheckedIndices();
      const vis = visibleSubjects();
      if (checked.length > 0) {
        const set = new Set(checked);
        return vis.filter((s) => set.has(s.index));
      }
      return vis;
    };

    const batchTargetIndices = (): number[] =>
      batchTargetSubjects()
        .map((s) => s.index)
        .sort((a, b) => a - b);
    const batchUnverifiedCount = () => batchTargetSubjects().filter((s) => !s.verified).length;
    const batchGroupQuickCandidates = () =>
      aggregateGroupCandidates(
        batchTargetSubjects(),
        filterKind() === "species" ? (activeCluster()?.key ?? null) : null,
      );

    /** 多鸟照片只要本张仍有其他未核实主体，就不提前跳往下一张照片。 */
    const shouldAdvancePhotoAfter = (actingIndices: readonly number[]): boolean => {
      const all = rec().subjects;
      if (all.length <= 1) return true;
      const acting = new Set(actingIndices);
      return !all.some((s) => !acting.has(s.index) && !s.verified);
    };

    const ensureShowBbox = () => {
      try {
        const sh = api.shell() as { showBbox?: unknown } | null;
        if (sh && sh.showBbox !== true) {
          api.dispatch(JSON.stringify({ kind: "SetShowBbox", enabled: true }));
        }
      } catch {
        // 忽略读取异常
      }
    };

    const selectFilterAll = () => {
      ensureShowBbox();
      shellUi.reviewInlineSearchOpen.set(false);
      shellUi.reviewNeedsReviewOnly.set(false);
      shellUi.reviewClusterSpecies.set(null);
      shellUi.reviewCheckedIndices.set([]);
      shellUi.reviewGroupFocusMode.set(true);
    };

    const selectFilterSuspect = () => {
      ensureShowBbox();
      shellUi.reviewInlineSearchOpen.set(false);
      if (filterKind() === "suspect") {
        selectFilterAll();
        return;
      }
      shellUi.reviewClusterSpecies.set(null);
      shellUi.reviewNeedsReviewOnly.set(true);
      shellUi.reviewCheckedIndices.set([]);
      const first = suspectSubjects()[0];
      if (first != null) {
        api.dispatch(JSON.stringify({ kind: "SelectSubject", index: first.index }));
      }
      shellUi.reviewGroupFocusMode.set(true);
      refresh();
    };

    const selectFilterSpecies = (speciesKey: string) => {
      ensureShowBbox();
      shellUi.reviewInlineSearchOpen.set(false);
      if (filterKind() === "species" && activeCluster()?.key === speciesKey) {
        selectFilterAll();
        return;
      }
      shellUi.reviewNeedsReviewOnly.set(false);
      shellUi.reviewClusterSpecies.set(speciesKey);
      shellUi.reviewCheckedIndices.set([]);
      const targetCluster = clusters().find((c) => c.key === speciesKey);
      const first = targetCluster?.subjects[0];
      if (first != null) {
        api.dispatch(JSON.stringify({ kind: "SelectSubject", index: first.index }));
      }
      shellUi.reviewGroupFocusMode.set(true);
      refresh();
    };

    const selectSubject = (subjectIndex: number) => {
      ensureShowBbox();
      shellUi.reviewGroupFocusMode.set(false);
      if (searchTargetMode() === "batch" && shellUi.reviewInlineSearchOpen()) {
        shellUi.reviewInlineSearchOpen.set(false);
      }
      api.dispatch(JSON.stringify({ kind: "SelectSubject", index: subjectIndex }));
      refresh();
    };

    const toggleCheckedSubject = (subjectIndex: number) => {
      ensureShowBbox();
      const cur = validCheckedIndices();
      const exists = cur.includes(subjectIndex);
      const next = exists ? cur.filter((i) => i !== subjectIndex) : [...cur, subjectIndex];
      shellUi.reviewCheckedIndices.set(next);
      shellUi.reviewGroupFocusMode.set(next.length > 0);
    };

    const confirmSubject = (subjectIndex: number) => {
      const res = PluginApi.mutateSubject(
        JSON.stringify({
          action: "confirm",
          subjectIndex,
          advancePhoto: shouldAdvancePhotoAfter([subjectIndex]),
        }),
      ) as MutateResult;
      shellUi.reviewGroupFocusMode.set(false);
      statusText.set(res?.message || "已确认");
      api.notify(res?.message || "已确认", !res?.ok);
      refresh();
    };

    const confirmBatchTargets = () => {
      const targets = batchTargetIndices();
      if (targets.length === 0) return;
      const res = PluginApi.mutateSubject(
        JSON.stringify({
          action: "confirm_batch",
          subjectIndices: targets,
          advancePhoto: shouldAdvancePhotoAfter(targets),
        }),
      ) as MutateResult;
      shellUi.reviewCheckedIndices.set([]);
      statusText.set(res?.message || "已确认");
      api.notify(res?.message || "已确认", !res?.ok);
      refresh();
      if (filterKind() === "suspect" && suspectCount() === 0 && rec().subjects.length > 0) {
        selectFilterAll();
      }
    };

    const confirmAllSubjects = () => {
      const res = PluginApi.mutateSubject(
        JSON.stringify({ action: "confirm_all" }),
      ) as MutateResult;
      shellUi.reviewCheckedIndices.set([]);
      statusText.set(res?.message || "已确认本张");
      api.notify(res?.message || "已确认本张", !res?.ok);
      refresh();
    };

    const pickCandidate = (subjectIndex: number, candidateIndex: number) => {
      const res = PluginApi.mutateSubject(
        JSON.stringify({
          action: "correct",
          subjectIndex,
          candidateIndex,
          advancePhoto: shouldAdvancePhotoAfter([subjectIndex]),
        }),
      ) as MutateResult;
      shellUi.reviewGroupFocusMode.set(false);
      statusText.set(res?.message || "已改判");
      api.notify(res?.message || "已改判", !res?.ok);
      refresh();
    };

    const applySpeciesChoice = (item: CatalogItem, mode: "single" | "batch" = searchTargetMode()) => {
      const r = rec();
      if (mode === "batch" && r.subjects.length > 0) {
        const targets = batchTargetIndices();
        if (targets.length === 0) return;
        const wasCluster = filterKind() === "species" ? activeCluster()?.key ?? null : null;
        const wasWholeCluster =
          wasCluster != null &&
          validCheckedIndices().length === 0;
        const advance = shouldAdvancePhotoAfter(targets);
        const res = PluginApi.mutateSubject(
          JSON.stringify({
            action: "correct_batch",
            subjectIndices: targets,
            speciesCn: item.cnName,
            speciesLatin: item.latinName,
            advancePhoto: advance,
          }),
        ) as MutateResult;
        recordRecentSpecies(item.cnName, item.latinName);
        shellUi.reviewInlineSearchOpen.set(false);
        shellUi.reviewCheckedIndices.set([]);
        searchQuery.set("");
        statusText.set(res?.message || item.cnName);
        api.notify(res?.message || "已改为 " + item.cnName, !res?.ok);
        refresh();
        if (!advance) {
          const targetKey = item.cnName.trim();
          const hasTargetCluster = rec().subjects.some((s) => reviewSubjectSpeciesKey(s) === targetKey);
          if (wasWholeCluster && hasTargetCluster) {
            shellUi.reviewClusterSpecies.set(targetKey);
            shellUi.reviewGroupFocusMode.set(true);
          } else if (
            (wasWholeCluster && !hasTargetCluster && visibleSubjects().length === 0) ||
            (filterKind() === "suspect" && suspectCount() === 0)
          ) {
            selectFilterAll();
          }
        }
        return;
      }

      const curFocus = focusedSubject();
      const subjectIndex = curFocus ? curFocus.index : r.subjects.length > 0 ? activeSubjectIndexOf(r, api) : 0;
      const advance = r.subjects.length > 0 ? shouldAdvancePhotoAfter([subjectIndex]) : true;
      const res = PluginApi.mutateSubject(
        JSON.stringify({
          action: "correct",
          subjectIndex,
          speciesCn: item.cnName,
          speciesLatin: item.latinName,
          advancePhoto: advance,
        }),
      ) as MutateResult;
      recordRecentSpecies(item.cnName, item.latinName);
      shellUi.reviewInlineSearchOpen.set(false);
      shellUi.reviewGroupFocusMode.set(false);
      searchQuery.set("");
      statusText.set(res?.message || item.cnName);
      api.notify(res?.message || "已修正为 " + item.cnName, !res?.ok);
      refresh();
      if (!advance && filterKind() === "species") {
        const curKey = shellUi.reviewClusterSpecies();
        if (curKey != null && curKey !== "" && !rec().subjects.some((s) => reviewSubjectSpeciesKey(s) === curKey)) {
          shellUi.reviewClusterSpecies.set(item.cnName.trim());
          shellUi.reviewGroupFocusMode.set(true);
        }
      } else if (!advance && filterKind() === "suspect" && suspectCount() === 0) {
        selectFilterAll();
      }
    };

    const deleteSubject = (subjectIndex: number) => {
      const res = PluginApi.mutateSubject(
        JSON.stringify({
          action: "delete",
          subjectIndex,
          force: true,
          advancePhoto: shouldAdvancePhotoAfter([subjectIndex]),
        }),
      ) as MutateResult;
      shellUi.reviewCheckedIndices.set(shellUi.reviewCheckedIndices().filter((i) => i !== subjectIndex));
      statusText.set(res?.message || "已删除");
      api.notify(res?.message || "已删除", !res?.ok);
      refresh();
    };

    const deleteBatchTargets = () => {
      const targets = batchTargetIndices();
      if (targets.length === 0) return;
      const res = PluginApi.mutateSubject(
        JSON.stringify({
          action: "delete_batch",
          subjectIndices: targets,
          advancePhoto: shouldAdvancePhotoAfter(targets),
        }),
      ) as MutateResult;
      shellUi.reviewCheckedIndices.set([]);
      statusText.set(res?.message || "已删除");
      api.notify(res?.message || "已删除", !res?.ok);
      refresh();
      if (visibleSubjects().length === 0 && rec().subjects.length > 0) {
        selectFilterAll();
      }
    };

    const openInlineSearch = (mode: "single" | "batch" = "single") => {
      searchQuery.set("");
      searchActiveIdx.set(0);
      if (mode === "batch") {
        batchSearchCatalogReq.set(shellUi.catalogSearchRequest());
        batchSearchOpen.set(true);
        shellUi.reviewInlineSearchOpen.set(true);
      } else {
        batchSearchOpen.set(false);
        shellUi.reviewInlineSearchOpen.set(true);
        shellUi.catalogSearchRequest.set(shellUi.catalogSearchRequest() + 1);
      }
    };

    const toggleInlineSearch = (mode: "single" | "batch") => {
      if (shellUi.reviewInlineSearchOpen() && searchTargetMode() === mode) {
        batchSearchOpen.set(false);
        shellUi.reviewInlineSearchOpen.set(false);
        return;
      }
      openInlineSearch(mode);
    };

    const onSearchInput = (q: string) => {
      searchQuery.set(q);
      searchActiveIdx.set(0);
    };

    const onSearchKeyDown = (e: { key?: string; preventDefault?: () => void }) => {
      const key = e.key ?? "";
      const list = searchResults();
      const customQ = searchQuery().trim();
      if (key === "ArrowDown" && list.length > 0) {
        e.preventDefault?.();
        searchActiveIdx.set((searchActiveIdx() + 1) % list.length);
      } else if (key === "ArrowUp" && list.length > 0) {
        e.preventDefault?.();
        searchActiveIdx.set((searchActiveIdx() - 1 + list.length) % list.length);
      } else if (key === "Enter" && list.length > 0) {
        e.preventDefault?.();
        const picked = list[Math.min(searchActiveIdx(), list.length - 1)];
        if (picked) applySpeciesChoice(picked);
      } else if (key === "Enter" && customQ !== "") {
        e.preventDefault?.();
        applySpeciesChoice({ cnName: customQ, latinName: "", family: "", protection: null });
      } else if (key === "Escape") {
        e.preventDefault?.();
        shellUi.reviewInlineSearchOpen.set(false);
      }
    };

    const chipStyle = (active: boolean, warning = false) => ({
      height: 22,
      maxWidth: "100%" as const,
      paddingHorizontal: 7,
      paddingVertical: 0,
      alignItems: "center" as const,
      justifyContent: "center" as const,
      borderRadius: 4,
      borderWidth: HAIRLINE,
      borderStyle: "solid" as const,
      borderColor: token(active ? (warning ? "pitta-warning" : "primary") : warning ? "pitta-warning" : "border"),
      backgroundColor: token(active ? "selection" : "pitta-button"),
    });

    const photoSummaryText = () => {
      const total = rec().subjects.length;
      if (total <= 0) return "0 只";
      const sp = recognizedSpeciesCount();
      if (total === 1) return "1 只";
      return sp > 0 ? "共 " + String(total) + " 只 · " + String(sp) + " 种" : "共 " + String(total) + " 只";
    };

    const queueText = () => {
      const r = rec();
      if (r.needsReviewPhotoCount <= 0) return "已核清";
      const pos = r.currentReviewPhotoPos != null ? String(r.currentReviewPhotoPos) + "/" : "";
      return "待复核 " + pos + String(r.needsReviewPhotoCount);
    };

    const groupScopeTitle = () => {
      const checked = validCheckedIndices();
      if (checked.length > 0) return "已选";
      if (filterKind() === "species") return activeCluster()?.label ?? "当前组";
      if (filterKind() === "suspect") return "疑似";
      return "全部";
    };

    const groupScopeCountText = () => {
      const checked = validCheckedIndices();
      const vis = visibleSubjects();
      if (checked.length > 0) {
        return " " + String(checked.length) + "/" + String(vis.length) + " 只";
      }
      return " · " + String(vis.length) + " 只";
    };

    const kbdCap = (label: string, accent = false) => (
      <View
        style={{
          minWidth: 18,
          height: 18,
          paddingHorizontal: 4,
          borderRadius: 3,
          alignItems: "center",
          justifyContent: "center",
          backgroundColor: token(accent ? "primary" : "muted"),
        }}
      >
        <Text style={{ fontSize: 11, fontWeight: "600", color: token(accent ? "primary-foreground" : "muted-foreground") }}>
          {label}
        </Text>
      </View>
    );

    const inlineSearchBlock = (mode: "single" | "batch") => (
      <If when={shellUi.reviewInlineSearchOpen() && searchTargetMode() === mode}>
        <View testID="rw-inline-search" style={{ ...cardStyle(), padding: 8, gap: 6 }}>
          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
            <Text style={{ fontSize: 11, fontWeight: "600", color: token("primary") }}>
              {mode === "batch"
                ? "统一改种（" + String(batchTargetIndices().length) + " 只）"
                : "单只改种" + (focusedSubject() != null ? " #" + String(focusedSubject()!.index + 1) : "")}
            </Text>
            <Button
              testID="rw-inline-search-close"
              style={{ height: 18, paddingHorizontal: 5, borderRadius: 3, alignItems: "center", justifyContent: "center" }}
              onPress={() => shellUi.reviewInlineSearchOpen.set(false)}
            >
              <Text style={{ fontSize: 11, color: token("muted-foreground") }}>{"收起"}</Text>
            </Button>
          </View>
          <If when={mode === "batch" && batchGroupQuickCandidates().length > 0}>
            <View testID="rw-batch-quick-candidates" style={{ flexDirection: "column", gap: 3 }}>
              <Each of={batchGroupQuickCandidates()} key={(c) => c.cnName}>
                {(cand) => (
                  <Button
                    testID={"rw-batch-quick-cand-" + cand().cnName}
                    style={{
                      flexDirection: "row",
                      justifyContent: "space-between",
                      alignItems: "center",
                      gap: 6,
                      paddingHorizontal: 6,
                      paddingVertical: 3,
                      borderRadius: 4,
                      borderWidth: HAIRLINE,
                      borderStyle: "solid",
                      borderColor: token("primary"),
                      backgroundColor: token("selection"),
                    }}
                    onPress={() => applySpeciesChoice(cand(), "batch")}
                  >
                    <Text
                      style={{
                        flex: 1,
                        minWidth: 0,
                        fontSize: 11,
                        fontWeight: "600",
                        color: token("primary"),
                        numberOfLines: 1,
                        textOverflow: "ellipsis",
                      }}
                    >
                      {cand().cnName}
                    </Text>
                    <If when={Boolean(cand().hint)}>
                      <Text style={{ flexShrink: 0, fontSize: 11, color: token("muted-foreground") }}>
                        {cand().hint ?? ""}
                      </Text>
                    </If>
                  </Button>
                )}
              </Each>
            </View>
          </If>
          <Input
            testID="rw-inline-search-input"
            autoFocus
            value={searchQuery()}
            placeholder="搜索物种（中文 / 拉丁 / 拼音）"
            autoCapitalize="none"
            autoCorrect={false}
            onChange={(e) => onSearchInput(e.value)}
            onKeyDown={onSearchKeyDown}
            style={{
              fontSize: 12,
              color: token("foreground"),
              backgroundColor: token("pitta-input"),
              borderWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("primary"),
              borderRadius: 4,
              paddingHorizontal: 8,
              paddingVertical: 5,
            }}
          />
          <Scroll style={{ maxHeight: 156 }} contentStyle={{ gap: 3 }}>
            <Each of={searchResults()} key={(item) => item.cnName + ":" + item.latinName}>
              {(item, idx) => {
                const isActive = () => idx() === searchActiveIdx();
                return (
                  <Button
                    testID={"rw-inline-search-item-" + String(idx())}
                    style={{
                      flexDirection: "row",
                      justifyContent: "space-between",
                      alignItems: "center",
                      gap: 6,
                      paddingHorizontal: 6,
                      paddingVertical: 4,
                      borderRadius: 4,
                      borderWidth: HAIRLINE,
                      borderStyle: "solid",
                      borderColor: token(isActive() ? "primary" : "border"),
                      backgroundColor: token(isActive() ? "selection" : "pitta-button"),
                    }}
                    onPress={() => applySpeciesChoice(item(), mode)}
                  >
                    <Text style={{ flexShrink: 0, maxWidth: "62%", fontSize: 12, fontWeight: "500", color: token("foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}>
                      {item().cnName}
                    </Text>
                    <Text style={{ flex: 1, minWidth: 0, textAlign: "right", fontSize: 12, color: token("muted-foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}>
                      {item().hint || item().latinName || ""}
                    </Text>
                  </Button>
                );
              }}
            </Each>
            <If
              when={
                searchQuery().trim() !== "" &&
                !searchResults().some((x) => x.cnName === searchQuery().trim())
              }
            >
              <Button
                testID="rw-inline-search-custom"
                style={{
                  flexDirection: "row",
                  justifyContent: "space-between",
                  alignItems: "center",
                  gap: 6,
                  paddingHorizontal: 6,
                  paddingVertical: 4,
                  borderRadius: 4,
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: token("primary"),
                  backgroundColor: token("selection"),
                }}
                onPress={() =>
                  applySpeciesChoice(
                    { cnName: searchQuery().trim(), latinName: "", family: "", protection: null },
                    mode,
                  )
                }
              >
                <Text style={{ flex: 1, minWidth: 0, fontSize: 12, fontWeight: "600", color: token("primary"), numberOfLines: 1, textOverflow: "ellipsis" }}>
                  {"采用「" + searchQuery().trim() + "」"}
                </Text>
                <Text style={{ flexShrink: 0, fontSize: 11, color: token("muted-foreground") }}>
                  {"自定义物种"}
                </Text>
              </Button>
            </If>
          </Scroll>
        </View>
      </If>
    );

    return (
      <View
        testID="rw-subject-review"
        style={{ flex: 1, minHeight: 0, gap: 6, padding: 8, backgroundColor: token("background") }}
      >
        {/* 顶部紧凑总计与视图跟随栏 */}
        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 4, flexWrap: "wrap" }}>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 6, flexShrink: 1, minWidth: 0 }}>
            <Text testID="rw-photo-total-summary" style={{ fontSize: 12, fontWeight: "600", color: token("foreground") }}>
              {photoSummaryText()}
            </Text>
            <Text testID="rw-review-queue-status" style={{ fontSize: 11, color: token("muted-foreground") }}>
              {queueText()}
            </Text>
          </View>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
            <Button
              testID="rw-toggle-follow"
              style={chipStyle(shellUi.reviewFollowSubject())}
              onPress={() => shellUi.reviewFollowSubject.set(!shellUi.reviewFollowSubject())}
            >
              <Text style={{ fontSize: 11, color: token(shellUi.reviewFollowSubject() ? "primary" : "foreground") }}>
                {"跟随"}
              </Text>
            </Button>
            <If when={unverifiedCount() >= 2}>
              <Button
                testID="rw-btn-confirm-all"
                style={chipStyle(false)}
                onPress={confirmAllSubjects}
              >
                <Text style={{ fontSize: 11, color: token("pitta-success"), fontWeight: "600" }}>
                  {"全确认 " + String(unverifiedCount())}
                </Text>
              </Button>
            </If>
          </View>
        </View>

        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 4, flexWrap: "wrap" }}>
          <Text testID="rw-subject-review-photo" style={{ flex: 1, minWidth: 0, fontSize: 11, color: token("muted-foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}>
            {activeName() ?? "未选中照片"}
          </Text>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexShrink: 0 }}>
            <Button
              testID="rw-draw-box-recognize"
              style={chipStyle(false)}
              onPress={() => {
                statusText.set(triggerDrawBoxRecognize(api));
              }}
            >
              <Text style={{ fontSize: 11, fontWeight: "500", color: token("foreground") }}>
                {"框选识图"}
              </Text>
            </Button>
            <ClassifierModelSelect
              testID="rw-model-select"
              optionTestIDPrefix="rw-model-opt-"
              models={rec().classifierModels}
              value={reRecogModel()}
              size="xs"
              maxWidth={112}
              align="end"
              onChange={(modelId) => {
                userPickedReRecogModel = true;
                reRecogModel.set(modelId);
              }}
            />
            <Button
              testID="rw-rerecognize-photo"
              style={chipStyle(false)}
              onPress={() => {
                const msg = triggerReRecognizePhoto(api, reRecogModel(), rec().classifierModels);
                statusText.set(msg);
                refresh();
              }}
            >
              <Text style={{ fontSize: 11, fontWeight: "600", color: token("primary") }}>
                {"重认本图"}
              </Text>
            </Button>
          </View>
        </View>
        <If when={activeName() == null && rec().subjects.length === 0}>
          {inlineSearchBlock("single")}
        </If>

        {/* 多鸟常驻分类汇总与筛选胶囊条：「全部」最左 ->「疑似」-> 各鸟种计数，点击直接联动主图成组高亮 */}
        <If when={rec().subjects.length > 1}>
          <View testID="rw-species-filter-bar" style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
            <Button
              testID="rw-filter-all"
              style={chipStyle(filterKind() === "all")}
              onPress={selectFilterAll}
            >
              <Text
                style={{
                  fontSize: 11,
                  fontWeight: filterKind() === "all" ? "600" : "500",
                  color: token(filterKind() === "all" ? "primary" : "foreground"),
                }}
              >
                {"全部 " + String(rec().subjects.length)}
              </Text>
            </Button>
            <If when={suspectCount() > 0 || filterKind() === "suspect"}>
              <Button
                testID="rw-toggle-needs-review-only"
                style={chipStyle(filterKind() === "suspect", true)}
                onPress={selectFilterSuspect}
              >
                <Text
                  style={{
                    fontSize: 11,
                    fontWeight: filterKind() === "suspect" ? "600" : "500",
                    color: token("pitta-warning"),
                  }}
                >
                  {"疑似 " + String(suspectCount())}
                </Text>
              </Button>
            </If>
            <Each of={clusters()} key={(c) => c.key}>
              {(c) => {
                const isActive = () => filterKind() === "species" && activeCluster()?.key === c().key;
                const allVerified = () => c().unverifiedCount === 0;
                const hasSuspect = () => c().suspectCount > 0;
                const fgTone = () =>
                  isActive()
                    ? "primary"
                    : allVerified()
                      ? "pitta-success"
                      : hasSuspect()
                        ? "pitta-warning"
                        : "foreground";
                return (
                  <Button
                    testID={"rw-cluster-tab-" + c().key}
                    accessibilityLabel={c().label + " ×" + String(c().count) + (allVerified() ? " ✓" : "")}
                    style={{
                      ...chipStyle(isActive(), !isActive() && hasSuspect() && c().key === "<未识别>"),
                      flexDirection: "row",
                      gap: 3,
                    }}
                    onPress={() => selectFilterSpecies(c().key)}
                  >
                    <Text
                      style={{
                        flexShrink: 1,
                        minWidth: 0,
                        fontSize: 11,
                        fontWeight: isActive() ? "600" : "400",
                        color: token(fgTone()),
                        numberOfLines: 1,
                        textOverflow: "ellipsis",
                      }}
                    >
                      {c().label}
                    </Text>
                    <Text
                      style={{
                        flexShrink: 0,
                        fontSize: 11,
                        fontWeight: "600",
                        color: token(fgTone()),
                      }}
                    >
                      {"×" + String(c().count) + (allVerified() ? " ✓" : "")}
                    </Text>
                  </Button>
                );
              }}
            </Each>
          </View>
        </If>

        {/* 无主体框照片态 */}
        <If when={activeName() != null && rec().subjects.length === 0}>
          <View testID="rw-subject-review-empty-boxes" style={cardStyle()}>
            <Text style={{ fontSize: 12, color: token("muted-foreground") }}>
              {"当前照片暂无主体框"}
            </Text>
            <View style={{ flexDirection: "row", gap: 6 }}>
              <Button
                testID="rw-subject-review-manual-species"
                style={buttonStyle(true)}
                onPress={() => openInlineSearch("single")}
              >
                <Text style={{ fontSize: 12, color: token("primary-foreground") }}>{"手动标注物种 F"}</Text>
              </Button>
            </View>
            {inlineSearchBlock("single")}
          </View>
        </If>

        {/* 主体滚动工作区：成组统一操作栏 + 分组裁片速览网格 + 当前单只精修卡 */}
        <If when={rec().subjects.length > 0}>
          <Scroll style={{ flex: 1, minHeight: 0 }} contentStyle={{ gap: 6 }}>
            {/* 当前分组批量操作栏（多鸟或分组/疑似筛选激活时展示：一键统一改种 / 统一确认 / 删误检） */}
            <If when={rec().subjects.length > 1 && visibleSubjects().length > 0}>
              <View
                testID="rw-group-action-bar"
                style={{
                  ...cardStyle(),
                  padding: 7,
                  gap: 5,
                }}
              >
                <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 4, flexWrap: "wrap" }}>
                  <View style={{ flexDirection: "row", alignItems: "center", gap: 2, flex: 1, minWidth: 72 }}>
                    <Text
                      testID="rw-group-scope-label"
                      style={{
                        flexShrink: 1,
                        minWidth: 0,
                        fontSize: 12,
                        fontWeight: "600",
                        color: token("foreground"),
                        numberOfLines: 1,
                        textOverflow: "ellipsis",
                      }}
                    >
                      {groupScopeTitle()}
                    </Text>
                    <Text
                      testID="rw-group-scope-count"
                      style={{
                        flexShrink: 0,
                        fontSize: 12,
                        fontWeight: "600",
                        color: token("foreground"),
                      }}
                    >
                      {groupScopeCountText()}
                    </Text>
                    <If when={validCheckedIndices().length > 0}>
                      <Button
                        testID="rw-group-clear-checked"
                        style={{ height: 18, paddingHorizontal: 4, borderRadius: 3, alignItems: "center", justifyContent: "center", flexShrink: 0 }}
                        onPress={() => {
                          shellUi.reviewCheckedIndices.set([]);
                          shellUi.reviewGroupFocusMode.set(filterKind() !== "all");
                        }}
                      >
                        <Text style={{ fontSize: 11, color: token("muted-foreground") }}>{"清空"}</Text>
                      </Button>
                    </If>
                  </View>
                  <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexWrap: "wrap" }}>
                    <Button
                      testID="rw-btn-batch-correct"
                      style={chipStyle(shellUi.reviewInlineSearchOpen() && searchTargetMode() === "batch")}
                      onPress={() => toggleInlineSearch("batch")}
                    >
                      <Text
                        style={{
                          fontSize: 11,
                          fontWeight: "600",
                          color: token(
                            shellUi.reviewInlineSearchOpen() && searchTargetMode() === "batch"
                              ? "primary"
                              : "foreground",
                          ),
                        }}
                      >
                        {"统一改种"}
                      </Text>
                    </Button>
                    <If when={batchUnverifiedCount() > 0}>
                      <Button
                        testID="rw-cluster-confirm-group"
                        style={{
                          height: 22,
                          paddingHorizontal: 7,
                          alignItems: "center",
                          justifyContent: "center",
                          borderRadius: 4,
                          backgroundColor: token("primary"),
                        }}
                        onPress={confirmBatchTargets}
                      >
                        <Text style={{ fontSize: 11, fontWeight: "600", color: token("primary-foreground") }}>
                          {"统一确认 " + String(batchUnverifiedCount())}
                        </Text>
                      </Button>
                    </If>
                    <If
                      when={
                        validCheckedIndices().length > 0 ||
                        filterKind() === "suspect" ||
                        (filterKind() === "species" && activeCluster()?.key === "<未识别>")
                      }
                    >
                      <Button
                        testID="rw-btn-batch-delete"
                        style={chipStyle(false)}
                        onPress={deleteBatchTargets}
                      >
                        <Text style={{ fontSize: 11, color: token("pitta-danger") }}>{"批量删"}</Text>
                      </Button>
                    </If>
                  </View>
                </View>

                {inlineSearchBlock("batch")}

                {/* 分组内个体裁片矩阵（限高内滚，确保下方单只精修卡同屏可见）：点卡片聚焦单颗精修，点右上勾选框自由组合批量目标 */}
                <If when={visibleSubjects().length > 1}>
                  <Scroll
                    style={{ maxHeight: 132 }}
                    contentStyle={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}
                  >
                    <Each of={visibleSubjects()} key={(s) => s.index}>
                      {(s) => {
                        const isSel = () =>
                          !shellUi.reviewGroupFocusMode() && focusedSubject()?.index === s().index;
                        const isChecked = () => validCheckedIndices().includes(s().index);
                        const suspect = () => isReviewSuspectSubject(s());
                        return (
                          <View
                            style={{
                              width: "31.5%",
                              position: "relative",
                              borderRadius: RADIUS.inner,
                              borderWidth: isSel() ? 1.5 : HAIRLINE,
                              borderStyle: "solid",
                              borderColor: token(
                                isSel() || isChecked()
                                  ? "primary"
                                  : s().verified
                                    ? "pitta-success"
                                    : suspect()
                                      ? "pitta-warning"
                                      : "border",
                              ),
                              backgroundColor: token(isSel() ? "selection" : "card"),
                              overflow: "hidden",
                            }}
                          >
                            <Button
                              testID={"rw-subject-pill-" + String(s().index)}
                              style={{ padding: 3, gap: 2 }}
                              onPress={() => selectSubject(s().index)}
                            >
                              <SubjectCropThumb
                                src={photoThumbSrc}
                                bbox={() => s().bbox}
                                imgWidth={() => rec().activePhoto?.width}
                                imgHeight={() => rec().activePhoto?.height}
                                height={48}
                                aspect={1.35}
                              />
                              <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center", gap: 2 }}>
                                <Text
                                  style={{
                                    fontSize: 10,
                                    fontWeight: isSel() ? "700" : "600",
                                    color: token(isSel() ? "primary" : "foreground"),
                                    numberOfLines: 1,
                                  }}
                                >
                                  {"#" + String(s().index + 1)}
                                </Text>
                                <Text
                                  style={{
                                    flex: 1,
                                    minWidth: 0,
                                    textAlign: "right",
                                    fontSize: 10,
                                    color: token(
                                      s().verified
                                        ? "pitta-success"
                                        : suspect()
                                          ? "pitta-warning"
                                          : "muted-foreground",
                                    ),
                                    numberOfLines: 1,
                                    textOverflow: "ellipsis",
                                  }}
                                >
                                  {s().verified
                                    ? "✓"
                                    : filterKind() === "species"
                                      ? formatConfidence(s().confidence) || "-"
                                      : displaySpeciesLabel(s().displayName)}
                                </Text>
                              </View>
                            </Button>
                            <Button
                              testID={"rw-subject-check-" + String(s().index)}
                              accessibilityLabel={"勾选主体 #" + String(s().index + 1)}
                              onPress={() => toggleCheckedSubject(s().index)}
                              style={{
                                position: "absolute",
                                top: 4,
                                right: 4,
                                width: 15,
                                height: 15,
                                borderRadius: 3,
                                borderWidth: HAIRLINE,
                                borderStyle: "solid",
                                borderColor: token(isChecked() ? "primary" : "border"),
                                backgroundColor: token(isChecked() ? "primary" : "popover"),
                                alignItems: "center",
                                justifyContent: "center",
                              }}
                            >
                              <Text
                                style={{
                                  fontSize: 10,
                                  fontWeight: "700",
                                  color: token(isChecked() ? "primary-foreground" : "muted-foreground"),
                                }}
                              >
                                {isChecked() ? "✓" : ""}
                              </Text>
                            </Button>
                          </View>
                        );
                      }}
                    </Each>
                  </Scroll>
                </If>
              </View>
            </If>

            <If when={visibleSubjects().length === 0}>
              <View style={cardStyle()}>
                <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{"当前筛选下无待处理个体"}</Text>
                <Button style={chipStyle(false)} onPress={selectFilterAll}>
                  <Text style={{ fontSize: 12, color: token("primary") }}>{"显示全部 " + String(rec().subjects.length) + " 只"}</Text>
                </Button>
              </View>
            </If>

            {/* 当前单只焦点精修卡：随时可单颗确认、点选候选 1..5、单颗搜种 F 或删除 X */}
            <If when={visibleSubjects().length > 0 && focusedSubject() != null}>
              {(() => {
                const s = focusedSubject;
                const topCandidates = () => (Array.isArray(s()?.candidates) ? s()!.candidates!.slice(0, 5) : []);
                const isMulti = () => rec().subjects.length > 1;
                return (
                  <View testID={"rw-subject-card-" + String(s()?.index ?? 0)} style={cardStyle()}>
                    <View style={{ position: "relative" }}>
                      <SubjectCropThumb
                        testID="rw-subject-crop"
                        src={photoThumbSrc}
                        bbox={() => s()?.bbox}
                        imgWidth={() => rec().activePhoto?.width}
                        imgHeight={() => rec().activePhoto?.height}
                        height={isMulti() ? 112 : 148}
                        aspect={isMulti() ? 1.85 : 1.5}
                      />
                      <View style={{ position: "absolute", top: 6, left: 6, flexDirection: "row", alignItems: "center", gap: 4 }}>
                        <Badge label={"单只 #" + String((s()?.index ?? 0) + 1)} tone="neutral" />
                        <If when={formatRecognitionBackendLabel(s()?.backend) != null}>
                          <Badge label={formatRecognitionBackendLabel(s()?.backend)!} tone="info" />
                        </If>
                      </View>
                      <View style={{ position: "absolute", top: 6, right: 6 }}>
                        <Badge
                          label={
                            s()?.verified === true
                              ? "已核实"
                              : isReviewSuspectSubject(s()!)
                                ? "疑似"
                                : "未核实"
                          }
                          tone={
                            s()?.verified === true
                              ? "success"
                              : isReviewSuspectSubject(s()!)
                                ? "warning"
                                : "neutral"
                          }
                        />
                      </View>
                    </View>

                    <View style={{ gap: 2 }}>
                      <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
                        <Text style={{ flex: 1, minWidth: 0, fontSize: 14, fontWeight: "600", color: token("foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}>
                          {displaySpeciesLabel(s()?.displayName)}
                        </Text>
                        <Text style={{ flexShrink: 0, fontSize: 12, color: token("muted-foreground") }}>
                          {formatConfidence(s()?.confidence) || "-"}
                        </Text>
                      </View>
                      <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
                        <Text style={{ flex: 1, minWidth: 0, fontSize: 11, color: token("muted-foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}>
                          {s()?.latinName || "-"}
                        </Text>
                        <If when={typeof s()?.gapToRunnerUp === "number" && Number.isFinite(s()?.gapToRunnerUp)}>
                          <Text style={{ flexShrink: 0, fontSize: 11, color: token("muted-foreground") }}>
                            {"+" + (s()?.gapToRunnerUp ?? 0).toFixed(1) + "%"}
                          </Text>
                        </If>
                      </View>
                    </View>

                    {inlineSearchBlock("single")}

                    <If when={topCandidates().length > 0}>
                      <View style={{ gap: 3 }}>
                        <Each of={topCandidates()} key={(cand, idx) => String(idx) + ":" + (cand.latinName || cand.displayName)}>
                          {(cand, idx) => (
                            <Button
                              testID={"rw-cand-" + String(s()?.index ?? 0) + "-" + String(idx() + 1)}
                              style={{
                                flexDirection: "row",
                                justifyContent: "space-between",
                                alignItems: "center",
                                gap: 6,
                                paddingHorizontal: 6,
                                paddingVertical: 4,
                                borderRadius: 4,
                                borderWidth: HAIRLINE,
                                borderStyle: "solid",
                                borderColor: token("border"),
                                backgroundColor: token("pitta-button"),
                              }}
                              onPress={() => {
                                const cur = s();
                                if (cur != null) pickCandidate(cur.index, idx());
                              }}
                            >
                              <View style={{ flexDirection: "row", alignItems: "center", gap: 6, flex: 1, minWidth: 0 }}>
                                {kbdCap(String(idx() + 1))}
                                <Text style={{ flex: 1, minWidth: 0, fontSize: 12, color: token("foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}>
                                  {cand().displayName || cand().latinName || "-"}
                                </Text>
                              </View>
                              <Text style={{ flexShrink: 0, fontSize: 12, color: token("muted-foreground") }}>
                                {formatConfidence(cand().confidence) || "-"}
                              </Text>
                            </Button>
                          )}
                        </Each>
                      </View>
                    </If>

                    <View style={{ flexDirection: "row", gap: 6 }}>
                      <Button
                        testID="rw-btn-confirm"
                        style={{ ...buttonStyle(true), flex: 1, alignItems: "center" }}
                        onPress={() => {
                          const cur = s();
                          if (cur != null) confirmSubject(cur.index);
                        }}
                      >
                        <Text style={{ fontSize: 12, color: token("primary-foreground") }}>{"确认 ␣"}</Text>
                      </Button>
                      <Button
                        testID="rw-btn-search"
                        style={{ ...buttonStyle(), alignItems: "center" }}
                        onPress={() => toggleInlineSearch("single")}
                      >
                        <Text style={{ fontSize: 12, color: token("foreground") }}>{"改种 F"}</Text>
                      </Button>
                      <Button
                        testID={"rw-subject-delete-" + String(s()?.index ?? 0)}
                        style={{ ...buttonStyle(), alignItems: "center" }}
                        onPress={() => {
                          const cur = s();
                          if (cur != null) deleteSubject(cur.index);
                        }}
                      >
                        <Text style={{ fontSize: 12, color: token("pitta-danger") }}>{"删除 X"}</Text>
                      </Button>
                    </View>
                  </View>
                );
              })()}
            </If>
          </Scroll>
        </If>

        <If when={statusText() !== ""}>
          <Text style={{ fontSize: 11, color: token("muted-foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}>
            {statusText()}
          </Text>
        </If>
        <Text testID="rw-keymap-hint" style={{ fontSize: 11, color: token("muted-foreground") }}>
          {"A/D 切鸟  Q/E 切图  C 疑似  1-5 候选  ␣ 确认  X 删除"}
        </Text>
      </View>
    );
  };

  const RecognitionCardPanel: Component = () => {
    const rec = signal<RecognitionSnapshot>(readRecognitionState());
    const expanded = signal(false);
    subscribeState(() => rec.set(readRecognitionState()), {
      domains: ["selection", "library", "metadata", "pipeline", "plugins"],
    });

    const primarySubj = () => activeSubjectOf(rec());
    const clusters = () => aggregateSubjectsBySpecies(rec().subjects);
    const recognizedSpeciesCount = () => clusters().filter((c) => c.key !== "<未识别>").length;
    const suspectCount = () => rec().subjects.filter((s) => isReviewSuspectSubject(s)).length;
    const unverifiedCount = () => rec().subjects.filter((s) => !s.verified).length;
    const protText = () => protectionLabel(rec().activePhoto?.protection);
    const topCandidates = () => {
      const s = primarySubj();
      return s != null && Array.isArray(s.candidates) ? s.candidates.slice(0, 5) : [];
    };
    const verifiedBadge = (): { label: string; tone: "success" | "warning" | "neutral" } => {
      const subjects = rec().subjects;
      if (subjects.length > 1) {
        if (suspectCount() > 0) return { label: "疑似 " + String(suspectCount()), tone: "warning" };
        if (unverifiedCount() > 0) return { label: "待核 " + String(unverifiedCount()), tone: "neutral" };
        return { label: "已核实", tone: "success" };
      }
      const ap = rec().activePhoto;
      const ps = primarySubj();
      if (ap?.humanVerified || ps?.verified) return { label: "已核实", tone: "success" };
      if (ps?.needsReview || ap?.recognitionStatus === "NeedsReview") return { label: "待复核", tone: "warning" };
      if (ap?.taxonName) return { label: "未核实", tone: "neutral" };
      return { label: "未识别", tone: "neutral" };
    };
    const jumpToReviewGroup = (opts: { suspect?: boolean; speciesKey?: string | null }) => {
      shellUi.reviewInlineSearchOpen.set(false);
      shellUi.reviewCheckedIndices.set([]);
      if (opts.suspect) {
        shellUi.reviewClusterSpecies.set(null);
        shellUi.reviewNeedsReviewOnly.set(true);
      } else if (opts.speciesKey != null) {
        shellUi.reviewNeedsReviewOnly.set(false);
        shellUi.reviewClusterSpecies.set(opts.speciesKey);
      } else {
        shellUi.reviewNeedsReviewOnly.set(false);
        shellUi.reviewClusterSpecies.set(null);
      }
      shellUi.reviewGroupFocusMode.set(true);
      api.openToolWindow("subject_review", "right");
    };
    const confirmAllFromCard = () => {
      const res = PluginApi.mutateSubject(JSON.stringify({ action: "confirm_all" })) as MutateResult;
      api.notify(res?.message || "已确认本张", !res?.ok);
      rec.set(readRecognitionState());
    };
    const pickCandidate = (subjectIndex: number, candidateIndex: number) => {
      const res = PluginApi.mutateSubject(
        JSON.stringify({ action: "correct", subjectIndex, candidateIndex }),
      ) as MutateResult;
      api.notify(res?.message || "已改判", !res?.ok);
      rec.set(readRecognitionState());
    };
    const secondaryBtnStyle = () => ({
      flexShrink: 0,
      height: 24,
      alignItems: "center" as const,
      justifyContent: "center" as const,
      paddingHorizontal: 8,
      borderRadius: 4,
      borderWidth: 0.5,
      borderStyle: "solid" as const,
      borderColor: token("border"),
      backgroundColor: token("pitta-button-secondary"),
    });
    const metaLine = () => {
      const parts: string[] = [];
      const ps = primarySubj();
      if (ps?.latinName) parts.push(ps.latinName);
      const conf = formatConfidence(ps?.confidence);
      if (conf) parts.push(conf);
      if (typeof ps?.gapToRunnerUp === "number" && Number.isFinite(ps.gapToRunnerUp)) {
        parts.push("+" + ps.gapToRunnerUp.toFixed(1) + "%");
      }
      return parts.join(" ");
    };
    const isMulti = () => rec().subjects.length > 1;
    const headerTitle = () => {
      if (isMulti()) {
        const total = rec().subjects.length;
        const sp = recognizedSpeciesCount();
        return sp > 0 ? "共 " + String(total) + " 只 · " + String(sp) + " 种" : "共 " + String(total) + " 只";
      }
      return primarySubj()?.displayName || rec().activePhoto?.taxonName || "暂无识别结果";
    };
    const hasDetail = () =>
      isMulti() || metaLine() !== "" || topCandidates().length > 0;
    return (
      <View testID="rw-recognition-card" style={{ flexDirection: "column", gap: 6 }}>
        <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center", gap: 4 }}>
          <Text
            style={{
              flex: 1,
              minWidth: 0,
              fontSize: isMulti() || rec().activePhoto?.taxonName ? 13 : 12,
              fontWeight: isMulti() || rec().activePhoto?.taxonName ? "600" : "400",
              color: isMulti() || rec().activePhoto?.taxonName ? token("foreground") : token("muted-foreground"),
              numberOfLines: 1,
              textOverflow: "ellipsis",
            }}
          >
            {headerTitle()}
          </Text>
          <If when={!isMulti() && formatRecognitionBackendLabel(primarySubj()?.backend) != null}>
            <Badge label={formatRecognitionBackendLabel(primarySubj()?.backend)!} tone="info" />
          </If>
          <If when={rec().activePhoto?.isLifer === true}>
            <Badge label="新种" tone="primary" />
          </If>
          <If when={protText() != null}>
            <Badge label={protText()!} tone="warning" />
          </If>
          <If
            when={isMulti() && suspectCount() > 0}
            else={<Badge label={verifiedBadge().label} tone={verifiedBadge().tone} />}
          >
            <Button
              testID="rw-card-suspect-badge"
              onPress={() => jumpToReviewGroup({ suspect: true })}
              style={{
                height: 20,
                paddingHorizontal: 6,
                alignItems: "center",
                justifyContent: "center",
                borderRadius: 4,
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: token("pitta-warning"),
                backgroundColor: token("pitta-button"),
              }}
            >
              <Text style={{ fontSize: 11, fontWeight: "600", color: token("pitta-warning") }}>
                {"疑似 " + String(suspectCount())}
              </Text>
            </Button>
          </If>
        </View>

        {/* 展开态：多鸟展示各物种计数与疑似胶囊（点击直达校核并高亮对应框），单鸟展示候选列表 */}
        <If when={expanded() && hasDetail()}>
          <If
            when={isMulti()}
            else={
              <View testID="rw-card-details" style={{ flexDirection: "column", gap: 4 }}>
                <If when={metaLine() !== ""}>
                  <Text
                    style={{
                      fontSize: 12,
                      color: token("muted-foreground"),
                      numberOfLines: 1,
                      textOverflow: "ellipsis",
                    }}
                  >
                    {metaLine()}
                  </Text>
                </If>
                <If when={topCandidates().length > 0}>
                  <View testID="rw-card-candidates" style={{ gap: 2 }}>
                    <Each of={topCandidates()} key={(cand, idx) => String(idx) + ":" + (cand.latinName || cand.displayName)}>
                      {(cand, idx) => (
                        <Button
                          style={{
                            flexDirection: "row",
                            justifyContent: "space-between",
                            alignItems: "center",
                            paddingHorizontal: 6,
                            paddingVertical: 2,
                            borderRadius: 4,
                            borderWidth: 0.5,
                            borderStyle: "solid",
                            borderColor: token("border"),
                            backgroundColor: token("pitta-button"),
                          }}
                          onPress={() => pickCandidate(primarySubj()!.index, idx())}
                        >
                          <Text style={{ flex: 1, minWidth: 0, fontSize: 12, color: token("foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}>
                            {cand().displayName || cand().latinName || "-"}
                          </Text>
                          <Text style={{ flexShrink: 0, fontSize: 12, color: token("muted-foreground") }}>
                            {formatConfidence(cand().confidence)}
                          </Text>
                        </Button>
                      )}
                    </Each>
                  </View>
                </If>
              </View>
            }
          >
            <View testID="rw-card-species-summary" style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
              <If when={suspectCount() > 0}>
                <Button
                  testID="rw-card-suspect-chip"
                  onPress={() => jumpToReviewGroup({ suspect: true })}
                  style={{
                    height: 20,
                    maxWidth: "100%",
                    paddingHorizontal: 6,
                    alignItems: "center",
                    justifyContent: "center",
                    borderRadius: 4,
                    borderWidth: HAIRLINE,
                    borderStyle: "solid",
                    borderColor: token("pitta-warning"),
                    backgroundColor: token("pitta-button"),
                  }}
                >
                  <Text style={{ fontSize: 11, fontWeight: "600", color: token("pitta-warning"), numberOfLines: 1 }}>
                    {"疑似 " + String(suspectCount())}
                  </Text>
                </Button>
              </If>
              <Each of={clusters()} key={(c) => c.key}>
                {(c) => (
                  <Button
                    testID={"rw-card-cluster-" + c().key}
                    onPress={() => jumpToReviewGroup({ speciesKey: c().key })}
                    style={{
                      height: 20,
                      maxWidth: "100%",
                      paddingHorizontal: 6,
                      alignItems: "center",
                      justifyContent: "center",
                      borderRadius: 4,
                      borderWidth: HAIRLINE,
                      borderStyle: "solid",
                      borderColor: token("border"),
                      backgroundColor: token("pitta-button"),
                    }}
                  >
                    <Text
                      style={{
                        fontSize: 11,
                        color: token(
                          c().unverifiedCount === 0
                            ? "pitta-success"
                            : c().suspectCount > 0
                              ? "pitta-warning"
                              : "foreground",
                        ),
                        numberOfLines: 1,
                        textOverflow: "ellipsis",
                      }}
                    >
                      {c().label + " ×" + String(c().count) + (c().unverifiedCount === 0 ? " ✓" : "")}
                    </Text>
                  </Button>
                )}
              </Each>
            </View>
          </If>
        </If>
        <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
          <Button
            testID="rw-card-open-review"
            style={{ ...secondaryBtnStyle(), paddingHorizontal: 6 }}
            onPress={() =>
              isMulti()
                ? jumpToReviewGroup({})
                : api.openToolWindow("subject_review", "right")
            }
          >
            <Text style={{ fontSize: 12, color: token("foreground"), numberOfLines: 1 }}>主体校核</Text>
          </Button>
          <If
            when={isMulti()}
            else={
              <Button style={{ ...secondaryBtnStyle(), paddingHorizontal: 6 }} onPress={() => api.openDialog("species_correct", PLUGIN_ID)}>
                <Text style={{ fontSize: 12, color: token("foreground"), numberOfLines: 1 }}>修正物种</Text>
              </Button>
            }
          >
            <If when={unverifiedCount() > 0}>
              <Button testID="rw-card-confirm-all" style={{ ...secondaryBtnStyle(), paddingHorizontal: 6 }} onPress={confirmAllFromCard}>
                <Text style={{ fontSize: 12, color: token("pitta-success"), numberOfLines: 1 }}>
                  {"全确认 " + String(unverifiedCount())}
                </Text>
              </Button>
            </If>
          </If>
          <Button
            testID="rw-card-draw-box"
            style={{ ...secondaryBtnStyle(), paddingHorizontal: 6 }}
            onPress={() => {
              triggerDrawBoxRecognize(api);
            }}
          >
            <Text style={{ fontSize: 12, color: token("foreground"), numberOfLines: 1 }}>框选</Text>
          </Button>
          <Button
            testID="rw-card-rerecognize"
            style={{ ...secondaryBtnStyle(), paddingHorizontal: 6 }}
            onPress={() => {
              triggerReRecognizePhoto(api, rec().selectedClassifierModel ?? "auto", rec().classifierModels);
              rec.set(readRecognitionState());
            }}
          >
            <Text style={{ fontSize: 12, color: token("foreground"), numberOfLines: 1 }}>重认</Text>
          </Button>
          <If when={hasDetail()}>
            <Button
              testID="rw-card-toggle-details"
              style={{
                flexShrink: 0,
                height: 24,
                alignItems: "center",
                justifyContent: "center",
                paddingHorizontal: 6,
                borderRadius: 4,
                borderWidth: 0.5,
                borderStyle: "solid",
                borderColor: token(expanded() ? "primary" : "border"),
                backgroundColor: token(expanded() ? "selection" : "pitta-button-secondary"),
              }}
              onPress={() => expanded.set(!expanded())}
            >
              <Text style={{ fontSize: 12, color: token(expanded() ? "primary" : "foreground"), numberOfLines: 1 }}>
                {expanded() ? "收起" : isMulti() ? "各鸟种" : "详情"}
              </Text>
            </Button>
          </If>
        </View>
      </View>
    );
  };

  const RecognitionSettingsPanel: Component = () => {
    const rec = signal<RecognitionSnapshot>(readRecognitionState());
    subscribeState(() => rec.set(readRecognitionState()), {
      domains: ["library", "metadata", "pipeline", "plugins", "config"],
    });
    return (
      <View testID="rw-recognition-settings" style={{ gap: 8, padding: 12, backgroundColor: token("background") }}>
        <Text style={{ fontSize: 14, fontWeight: "600", color: token("foreground") }}>AI 识别设置</Text>
        <View style={cardStyle()}>
          <Text style={{ fontSize: 13, color: token("foreground") }}>
            {"当前提供方: " + (rec().providers.length > 0 ? rec().providers.join(", ") : (rec().modelSummary ?? "无活跃识别模型"))}
          </Text>
          <If when={rec().installedModels.length > 0}>
            <Text style={{ fontSize: 12, color: token("muted-foreground") }}>
              {"已安装模型: " + rec().installedModels.map((m) => m.name + (m.sizeLabel ? " " + m.sizeLabel : "")).join(", ")}
            </Text>
          </If>
          <Text style={{ fontSize: 12, color: token("muted-foreground") }}>
            {"待复核主体: " + String(rec().needsReviewCount)}
          </Text>
        </View>
      </View>
    );
  };

  const RecognitionStatusWidget: Component = () => {
    const rec = signal<RecognitionSnapshot>(readRecognitionState());
    subscribeState(() => rec.set(readRecognitionState()), {
      domains: ["library", "metadata", "pipeline", "plugins", "config"],
    });
    const widgetLabel = () => {
      if (rec().needsReviewCount > 0) return "AI 待复核 " + String(rec().needsReviewCount);
      if (rec().modelsLoaded || rec().modelsInstalled) return "AI 识别就绪";
      return "AI 识别 待复核 0";
    };
    return (
      <Button
        testID="rw-status-widget"
        style={{
          height: 18,
          paddingHorizontal: 6,
          paddingVertical: 0,
          alignItems: "center",
          justifyContent: "center",
          borderRadius: 4,
          borderWidth: 0.5,
          borderStyle: "solid",
          borderColor: token("border"),
          backgroundColor: token("pitta-button"),
        }}
        onPress={() => api.openToolWindow("subject_review", "right")}
      >
        <Text style={{ fontSize: 12, color: token("foreground") }}>
          {widgetLabel()}
        </Text>
      </Button>
    );
  };

  const RecognizeOptionsPopover: Component = () => {
    const rec = signal<RecognitionSnapshot>(readRecognitionState());
    subscribeState(() => rec.set(readRecognitionState()), {
      domains: ["library", "metadata", "pipeline", "plugins", "config"],
    });
    return (
      <View testID="rw-recognize-options" style={{ width: 300, gap: 8, padding: 12, backgroundColor: token("popover") }}>
        <Text style={{ fontSize: 14, fontWeight: "600", color: token("popover-foreground") }}>识别配置</Text>
        <Text style={{ fontSize: 12, color: token("muted-foreground") }}>
          {"模型状态: " + (rec().modelsLoaded ? "已加载" : (rec().modelSummary ?? (rec().modelsInstalled ? "已安装（待按需加载）" : "未加载（将使用降级模式）")))}
        </Text>
        <View style={{ flexDirection: "row", gap: 6 }}>
          <Button style={buttonStyle(true)} onPress={() => api.openDialog("quick_identify", PLUGIN_ID)}>
            <Text style={{ fontSize: 12, color: token("primary-foreground") }}>快速识图</Text>
          </Button>
          <Button style={buttonStyle()} onPress={() => api.openToolWindow("subject_review", "right")}>
            <Text style={{ fontSize: 12, color: token("foreground") }}>主体校核</Text>
          </Button>
        </View>
      </View>
    );
  };

  const QuickIdentifyDialog: Component = () => {
    const pathInput = signal("");
    const resultMsg = signal("请输入图片路径后执行快速识图");

    const runIdentify = () => {
      const raw = pathInput().trim();
      const normalized = fileUriToPath(raw) ?? raw;
      const res = PluginApi.quickIdentify(
        JSON.stringify({ path: normalized }),
      ) as QuickIdentifyResult;
      const msg = res?.message || res?.status || "已完成";
      resultMsg.set(msg);
      api.notify(msg, !res?.ok && res?.status !== "no_model");
    };

    return (
      <View testID="rw-dialog-quick-identify" style={{ gap: 8, padding: 12, backgroundColor: token("card") }}>
        <Text style={{ fontSize: 14, fontWeight: "600", color: token("foreground") }}>快速识图</Text>
        <Input
          value={pathInput()}
          placeholder="图片路径"
          autoCapitalize="none"
          autoCorrect={false}
          onChange={(e) => pathInput.set(e.value)}
          style={{
            fontSize: 13,
            color: token("foreground"),
            backgroundColor: token("pitta-input"),
            borderWidth: 0.5,
            borderStyle: "solid",
            borderColor: token("border"),
            borderRadius: 4,
            paddingHorizontal: 8,
            paddingVertical: 6,
          }}
        />
        <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{resultMsg()}</Text>
        <View style={{ flexDirection: "row", gap: 6 }}>
          <Button style={buttonStyle(true)} onPress={runIdentify}>
            <Text style={{ fontSize: 12, color: token("primary-foreground") }}>开始识别</Text>
          </Button>
          <Button style={buttonStyle()} onPress={() => api.closeDialog()}>
            <Text style={{ fontSize: 12, color: token("foreground") }}>关闭</Text>
          </Button>
        </View>
      </View>
    );
  };

  const SpeciesCorrectDialog: Component = () => {
    const rec = readRecognitionState();
    const query = signal("");
    const activeIdx = signal(0);
    const results = signal<CatalogItem[]>(mergeSpeciesSuggestions("", rec.directorySpecies));
    const feedback = signal("");

    const doSearch = (q: string) => {
      query.set(q);
      results.set(mergeSpeciesSuggestions(q, readRecognitionState().directorySpecies));
      activeIdx.set(0);
    };

    const applyCorrection = (item: CatalogItem) => {
      const latest = readRecognitionState();
      const subjectIndex = latest.subjects.length > 0 ? activeSubjectIndexOf(latest, api) : 0;
      const res = PluginApi.mutateSubject(
        JSON.stringify({
          action: "correct",
          subjectIndex,
          speciesCn: item.cnName,
          speciesLatin: item.latinName,
        }),
      ) as MutateResult;
      recordRecentSpecies(item.cnName, item.latinName);
      feedback.set(res?.message || item.cnName);
      api.notify(res?.message || "已修正为 " + item.cnName, !res?.ok);
      if (res?.ok !== false) {
        api.closeDialog();
      }
    };

    const onKeyDown = (e: { key?: string; preventDefault?: () => void }) => {
      const key = e.key ?? "";
      const list = results();
      const customQ = query().trim();
      if (key === "ArrowDown" && list.length > 0) {
        e.preventDefault?.();
        activeIdx.set((activeIdx() + 1) % list.length);
      } else if (key === "ArrowUp" && list.length > 0) {
        e.preventDefault?.();
        activeIdx.set((activeIdx() - 1 + list.length) % list.length);
      } else if (key === "Enter" && list.length > 0) {
        e.preventDefault?.();
        const picked = list[Math.min(activeIdx(), list.length - 1)];
        if (picked) applyCorrection(picked);
      } else if (key === "Enter" && customQ !== "") {
        e.preventDefault?.();
        applyCorrection({ cnName: customQ, latinName: "", family: "", protection: null });
      }
    };

    return (
      <View testID="rw-dialog-species-correct" style={{ gap: 8, padding: 4, backgroundColor: token("card") }}>
        <Input
          autoFocus
          value={query()}
          placeholder="搜索物种（中文 / 拉丁 / 拼音）"
          autoCapitalize="none"
          autoCorrect={false}
          onChange={(e) => doSearch(e.value)}
          onKeyDown={onKeyDown}
          style={{
            fontSize: 13,
            color: token("foreground"),
            backgroundColor: token("pitta-input"),
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("border"),
            borderRadius: 4,
            paddingHorizontal: 8,
            paddingVertical: 6,
          }}
        />
        <Scroll style={{ maxHeight: 240 }} contentStyle={{ gap: 4 }}>
          <Each of={results()} key={(item) => item.cnName + ":" + item.latinName}>
            {(item, idx) => {
              const isActive = () => idx() === activeIdx();
              return (
                <Button
                  style={{
                    ...cardStyle(),
                    padding: 8,
                    borderColor: token(isActive() ? "primary" : "border"),
                    backgroundColor: token(isActive() ? "selection" : "card"),
                  }}
                  onPress={() => applyCorrection(item())}
                >
                  <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                    <Text style={{ flexShrink: 0, maxWidth: "62%", fontSize: 13, fontWeight: "500", color: token("foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}>
                      {item().cnName}
                    </Text>
                    <Text style={{ flex: 1, minWidth: 0, textAlign: "right", fontSize: 12, color: token("muted-foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}>
                      {item().hint || item().latinName}
                    </Text>
                  </View>
                </Button>
              );
            }}
          </Each>
          <If
            when={
              query().trim() !== "" &&
              !results().some((x) => x.cnName === query().trim())
            }
          >
            <Button
              testID="rw-species-correct-custom"
              style={{
                ...cardStyle(),
                padding: 8,
                borderColor: token("primary"),
                backgroundColor: token("selection"),
              }}
              onPress={() =>
                applyCorrection({ cnName: query().trim(), latinName: "", family: "", protection: null })
              }
            >
              <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                <Text style={{ flex: 1, minWidth: 0, fontSize: 13, fontWeight: "600", color: token("primary"), numberOfLines: 1, textOverflow: "ellipsis" }}>
                  {"采用「" + query().trim() + "」"}
                </Text>
                <Text style={{ flexShrink: 0, fontSize: 12, color: token("muted-foreground") }}>
                  {"自定义物种"}
                </Text>
              </View>
            </Button>
          </If>
        </Scroll>
        <If when={feedback() !== ""}>
          <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{feedback()}</Text>
        </If>
      </View>
    );
  };

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "subject_review",
    title: "校核",
    kind: "tool_window",
    placement: "right",
    order: 10,
    visibleWhen: "has_extension:recognize.*",
    render: SubjectReviewPanel,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "recognition_card",
    title: "物种识别",
    kind: "inspector_section",
    order: 10,
    visibleWhen: "has_extension:recognize.*",
    render: RecognitionCardPanel,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "recognition_settings",
    title: "AI 识别",
    kind: "settings_page",
    order: 20,
    visibleWhen: "has_extension:recognize.*",
    render: RecognitionSettingsPanel,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "recognition_status",
    title: "AI 识别",
    kind: "status_widget",
    order: 10,
    visibleWhen: "has_extension:recognize.*",
    render: RecognitionStatusWidget,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "recognize_options",
    title: "识别配置",
    kind: "popover",
    order: 10,
    visibleWhen: "has_extension:recognize.*",
    render: RecognizeOptionsPopover,
  });

  api.registerDialog({
    pluginId: PLUGIN_ID,
    slotId: "quick_identify",
    title: "快速识图",
    render: QuickIdentifyDialog,
  });

  api.registerDialog({
    pluginId: PLUGIN_ID,
    slotId: "species_correct",
    title: "修正物种",
    render: SpeciesCorrectDialog,
  });

  const readSelectionContext = () => {
    let selected = 0;
    let viewMode = "grid";
    try {
      const sh = api.shell() as { selectedCount?: unknown; selected?: unknown; viewMode?: unknown } | null;
      if (sh && typeof sh === "object") {
        if (typeof sh.selectedCount === "number") selected = sh.selectedCount;
        else if (typeof sh.selected === "number") selected = sh.selected;
        if (typeof sh.viewMode === "string") viewMode = sh.viewMode;
      } else {
        const snap = api.snapshot() as { selectedCount?: unknown; selected?: unknown; viewMode?: unknown } | null;
        if (snap && typeof snap === "object") {
          if (typeof snap.selectedCount === "number") selected = snap.selectedCount;
          else if (typeof snap.selected === "number") selected = snap.selected;
          if (typeof snap.viewMode === "string") viewMode = snap.viewMode;
        }
      }
    } catch {
      // 忽略异常回退默认值
    }
    return { selected, viewMode };
  };

  const dispatchRecognize = (kind: "RecognizeSelected" | "RecognizeAllUnrecognized") => {
    const res = api.dispatch(JSON.stringify({ kind })) as { ok?: boolean; started?: boolean; status?: string; message?: string; error?: string } | null;
    const msg = res?.message || res?.error || (kind === "RecognizeSelected" ? "已触发识别选中照片" : "已触发识别未识别照片");
    api.notify(msg, res?.ok === false && res?.status !== "no_model");
  };

  const runHeaderRecognize = () => {
    const { selected, viewMode } = readSelectionContext();
    dispatchRecognize(viewMode === "preview" || selected > 0 ? "RecognizeSelected" : "RecognizeAllUnrecognized");
  };

  const runSelectedOrAllRecognize = () => {
    const { selected } = readSelectionContext();
    dispatchRecognize(selected > 0 ? "RecognizeSelected" : "RecognizeAllUnrecognized");
  };

  const runSelectedRecognize = () => {
    dispatchRecognize("RecognizeSelected");
  };

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "recognize_main",
    label: "AI 识别",
    group: "HeaderPrimaryToolbar",
    priority: 1,
    visibleWhen: "has_extension:recognize.*",
    enableWhen: "has_items",
    run: runHeaderRecognize,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "import_quick_identify",
    label: "快速识图",
    group: "HeaderImportMenu",
    shortcut: "Ctrl+Shift+Q",
    visibleWhen: "has_extension:recognize.*",
    run: () => api.openDialog("quick_identify", PLUGIN_ID),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "grid_recognize",
    label: "AI 识别",
    group: "GridActionBar",
    priority: 1,
    visibleWhen: "has_extension:recognize.*",
    enableWhen: "has_items",
    run: runSelectedOrAllRecognize,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "preview_review",
    label: "校核",
    group: "PreviewBottomHud",
    shortcut: "Shift+R",
    priority: 30,
    visibleWhen: "has_extension:recognize.*",
    run: () => api.openToolWindow("subject_review", "right"),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "ctx_recognize",
    label: "识别这一张",
    group: "PhotoContextMenu",
    visibleWhen: "has_extension:recognize.*",
    enableWhen: "has_selection",
    run: runSelectedRecognize,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "ctx_correct_species",
    label: "修正物种",
    group: "PhotoContextMenu",
    shortcut: "Shift+K",
    visibleWhen: "has_extension:recognize.*",
    enableWhen: "has_selection",
    run: () => api.openDialog("species_correct", PLUGIN_ID),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "cmd_recognize",
    label: "AI 物种识别",
    group: "CommandPalette",
    shortcut: "B",
    visibleWhen: "has_extension:recognize.*",
    enableWhen: "has_items",
    run: runSelectedOrAllRecognize,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "cmd_needs_review",
    label: "快捷视图 待复核主体",
    group: "CommandPalette",
    visibleWhen: "has_extension:recognize.*",
    run: () => {
      api.dispatch(JSON.stringify({ kind: "SetQuickFilter", filter: "review" }));
    },
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "cmd_open_review",
    label: "打开右栏主体校核面板",
    group: "CommandPalette",
    shortcut: "Alt+R",
    visibleWhen: "has_extension:recognize.*",
    run: () => api.openToolWindow("subject_review", "right"),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "cmd_quick_identify",
    label: "快速识图",
    group: "CommandPalette",
    shortcut: "Ctrl+Shift+Q",
    visibleWhen: "has_extension:recognize.*",
    run: () => api.openDialog("quick_identify", PLUGIN_ID),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "cmd_correct_species",
    label: "修正物种",
    group: "CommandPalette",
    shortcut: "Shift+K",
    visibleWhen: "has_extension:recognize.*",
    enableWhen: "has_selection",
    run: () => api.openDialog("species_correct", PLUGIN_ID),
  });

  const readShellSnap = (): Snapshot => {
    try {
      const raw = api.shell();
      if (raw != null && typeof raw === "object") {
        return normalizeShell(raw as Partial<Record<string, unknown>>);
      }
    } catch {
      // 忽略异常回退默认快照
    }
    return DEFAULT_SNAPSHOT;
  };
  const isRecognizeRunning = (): boolean => {
    const list = readShellSnap().tasks;
    return Array.isArray(list) && list.some((t) => t.key === "recognize" && t.running !== false);
  };

  api.registerMenu({
    pluginId: PLUGIN_ID,
    id: "recognize",
    label: "识别",
    anchor: "before:tools",
    order: 10,
  });

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "menu-recognize-unrecognized",
    testID: "menu-recognize-unrecognized",
    menuId: "recognize",
    icon: "sparkles",
    label: "识别未识别照片",
    order: 10,
    disabled: () => readShellSnap().items <= 0 || isRecognizeRunning(),
    run: () => api.dispatch(JSON.stringify({ kind: "RecognizeAllUnrecognized" })),
  });

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "menu-recognize-selected",
    testID: "menu-recognize-selected",
    menuId: "recognize",
    icon: "sparkles",
    label: "识别选中照片",
    order: 20,
    enableWhen: "has_selection",
    disabled: () => isRecognizeRunning(),
    run: () => api.dispatch(JSON.stringify({ kind: "RecognizeSelected" })),
  });

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "menu-recognize-force",
    testID: "menu-recognize-force",
    menuId: "recognize",
    icon: "refresh",
    label: "强制重新识别全部",
    order: 30,
    disabled: () => readShellSnap().items <= 0 || isRecognizeRunning(),
    run: () => api.dispatch(JSON.stringify({ kind: "ReRecognizeAll", force: true })),
  });

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "rail-quick-identify",
    testID: "rail-quick-identify",
    menuId: "recognize",
    icon: "scan",
    label: "快速识图",
    order: 40,
    separatorBefore: true,
    run: () => api.openDialog("quick_identify", PLUGIN_ID),
  });

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "menu-recognize-review",
    testID: "menu-recognize-review",
    menuId: "recognize",
    icon: "layers",
    label: "主体校核台",
    shortcut: "Alt+R",
    order: 50,
    run: () => api.openToolWindow("subject_review", "right"),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "status_review_queue",
    label: "待复核",
    group: "StatusBarRight",
    visibleWhen: "has_extension:recognize.*",
    run: () => {
      const rec = readRecognitionState();
      const hits = searchSpeciesCatalog("", 5);
      api.notify("待复核 " + String(rec.needsReviewCount) + " 项，名录示例 " + String(hits.length) + " 种");
    },
  });
}
