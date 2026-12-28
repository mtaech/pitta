// 通用插件模态窗与全窗口快速识图工作台：
// - QuickIdentifyWorkspace 同时支持中心主视图页签（layoutMode="tab"，全宽全高暗房画布 + 336px 右侧识别与检索栏）与模态回退（layoutMode="modal"）。
// - ClassifierModelSelect 提供统一的识别模型下拉选择器（自动优选 / BirdTrace / BioCLIP 2.5 / 第三方模型插件）。
import { Clipboard, cleanup, effect, Image, keymap, Picker, Scroll, signal, Text, token, View } from "nsh";
import { Input } from "nsh/base";
import { Card, Popover } from "nsh-longbridge";
import { PluginApi, StateApi } from "pitta-native";
import { Badge, Button, EmptyState, Icon } from "../../kit";
import { cardShadow, floatingShadow, HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { suppressNextKeymapDispatchThisTurn } from "../keymap/dispatcher";
import { baseNameOf, fileUriToPath } from "../pathUtils";
import { cardSurface, textStyle } from "../style";
import {
  closeQuickIdentify,
  DEFAULT_CLASSIFIER_MODELS,
  legacyModeForClassifierModel,
  normalizeShell,
  openQuickIdentify,
  readClassifierModelCatalog,
  resetQuickIdentifyImage,
  shellUi,
  updateQuickIdentify,
  zoomQuickIdentify,
  type ClassifierModelOption,
  type Snapshot,
} from "../state";
import { subscribeStateBus } from "../stateBus";
import { applyUiHostEffects, clipboardHostApi } from "../plugins/hostApi";
import { BodyText, DialogFrame } from "./DialogFrame";
import { CircuitBreakerCard, findRegisteredDialog, uiNodeInstanceKey, UiNodeRenderer, type UiEvent, type UiNode } from "../plugins";

type SlotRenderResult =
  | { ok: true; node: UiNode; pluginId?: string; slotId?: string }
  | { ok: false; error: string; circuitOpen: boolean; permissionDenied?: boolean };

export type QuickIdentifyClassifierMode = "auto" | "birds_only" | "all_species";

export type QuickIdentifyCandidate = {
  cnName?: string;
  name?: string;
  latinName?: string;
  confidence?: number;
};

export type QuickIdentifySubject = {
  index: number;
  displayName: string;
  latinName?: string;
  confidence?: number | null;
  bbox?: [number, number, number, number];
  backend?: string | null;
  candidates: QuickIdentifyCandidate[];
};

export type QuickIdentifyResponse = {
  ok?: boolean;
  status?: string;
  error?: string;
  message?: string;
  taxonName?: string | null;
  latinName?: string | null;
  confidence?: number | null;
  bbox?: [number, number, number, number] | null;
  imageDataUri?: string | null;
  annotatedDataUri?: string | null;
  displayName?: string | null;
  sourcePath?: string | null;
  width?: number | null;
  height?: number | null;
  hasBirdTrace?: boolean;
  hasBioClip?: boolean;
  effectiveClassifierMode?: QuickIdentifyClassifierMode | string;
  effectiveClassifierModel?: string;
  effectiveRegion?: string;
  subjects?: QuickIdentifySubject[];
  candidates?: QuickIdentifyCandidate[];
};

export function formatRecognitionBackendLabel(backend: string | null | undefined): string | null {
  const raw = (backend ?? "").trim().toLowerCase();
  if (!raw) return null;
  if (raw.includes("birdtrace")) return "BirdTrace";
  if (raw.includes("bioclip")) return "BioCLIP";
  return backend!.trim();
}

export type ClassifierModelSelectProps = {
  testID: string;
  optionTestIDPrefix?: string;
  models: readonly ClassifierModelOption[];
  value: string;
  disabled?: boolean;
  size?: "sm" | "xs";
  fullWidth?: boolean;
  maxWidth?: number;
  align?: "start" | "end";
  onOpenChange?: (open: boolean) => void;
  onChange: (modelId: string) => void;
};

/** 统一识别模型下拉选择器：展示模型名称与右侧精简能力标签，兼容任意第三方分类模型插件。 */
export function ClassifierModelSelect(props: ClassifierModelSelectProps) {
  const menuOpen = signal(false);
  const setOpen = (next: boolean) => {
    if (menuOpen() === next) return;
    menuOpen.set(next);
    props.onOpenChange?.(next);
  };

  let lastCloseReq = shellUi.closePopoversRequest();
  effect(() => {
    const req = shellUi.closePopoversRequest();
    const paletteOpen = shellUi.commandPaletteOpen();
    if (paletteOpen || req !== lastCloseReq) {
      lastCloseReq = req;
      if (menuOpen()) setOpen(false);
    }
  });

  cleanup(() => {
    if (menuOpen()) {
      props.onOpenChange?.(false);
    }
  });

  const modelList = (): readonly ClassifierModelOption[] =>
    Array.isArray(props.models) && props.models.length > 0 ? props.models : DEFAULT_CLASSIFIER_MODELS;

  const selectedModel = (): ClassifierModelOption => {
    const list = modelList();
    const hit = list.find((m) => m.id === props.value);
    if (hit != null) return hit;
    if (props.value && props.value.trim().length > 0) {
      return { id: props.value, name: props.value };
    }
    return list[0] ?? DEFAULT_CLASSIFIER_MODELS[0];
  };

  const isXs = () => props.size === "xs";
  const isDisabled = () => props.disabled === true;

  return (
    <Popover
      open={menuOpen()}
      onOpenChange={(e) => {
        if (isDisabled() && e.open) return;
        setOpen(e.open);
      }}
      placement="bottom"
      align={props.align ?? "start"}
      closeOnEscape
      closeOnPressOutside
      style={{
        width: 224,
        padding: 4,
        borderRadius: RADIUS.outer,
        backgroundColor: token("popover"),
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("border"),
        boxShadow: floatingShadow(),
      }}
      trigger={
        <View
          testID={props.testID}
          accessible
          role="button"
          focusable={!isDisabled()}
          accessibilityLabel={"识别模型 " + selectedModel().name}
          accessibilityState={{ expanded: menuOpen(), disabled: isDisabled() }}
          style={{
            height: isXs() ? 22 : 26,
            width: props.fullWidth ? "100%" : undefined,
            maxWidth: props.maxWidth,
            paddingHorizontal: isXs() ? 6 : 8,
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "space-between",
            gap: isXs() ? 3 : 6,
            borderRadius: RADIUS.inner,
            opacity: isDisabled() ? 0.45 : 1,
            backgroundColor: menuOpen() ? token("selection") : token("pitta-button-secondary"),
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: menuOpen() ? token("primary") : token("border"),
          }}
          hoverStyle={
            isDisabled()
              ? undefined
              : { backgroundColor: menuOpen() ? token("selection") : token("pitta-button-secondary-hover") }
          }
        >
          <Text
            style={[
              { flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" },
              textStyle("caption", "foreground", "500"),
            ]}
          >
            {selectedModel().name}
          </Text>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexShrink: 0 }}>
            <If when={props.fullWidth === true && Boolean(selectedModel().scopeLabel)}>
              <Text style={textStyle("caption", "muted-foreground")}>{selectedModel().scopeLabel ?? ""}</Text>
            </If>
            <Icon name="chevronDown" size={11} color={token("muted-foreground")} />
          </View>
        </View>
      }
    >
      <View testID={props.testID + "-menu"} style={{ flexDirection: "column", gap: 2 }}>
        <Each of={modelList()} key={(m) => m.id}>
          {(m) => {
            const active = () => m().id === selectedModel().id;
            const optTestId = () => (props.optionTestIDPrefix ?? (props.testID + "-opt-")) + m().id;
            return (
              <View
                testID={optTestId()}
                accessible
                role="menuitemradio"
                focusable
                accessibilityLabel={m().name + (m().scopeLabel ? " " + m().scopeLabel : "")}
                accessibilityState={{ checked: active(), selected: active() }}
                onPress={() => {
                  setOpen(false);
                  props.onChange(m().id);
                }}
                style={{
                  height: 28,
                  paddingHorizontal: 8,
                  borderRadius: RADIUS.inner,
                  flexDirection: "row",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 8,
                  backgroundColor: active() ? token("selection") : "transparent",
                }}
                hoverStyle={{ backgroundColor: active() ? token("selection") : token("accent") }}
              >
                <View style={{ flex: 1, minWidth: 0, flexDirection: "row", alignItems: "center", gap: 6 }}>
                  <View style={{ width: 13, height: 13, alignItems: "center", justifyContent: "center", flexShrink: 0 }}>
                    <If when={active()}>
                      {() => <Icon name="check" size={12} color={token("primary")} />}
                    </If>
                  </View>
                  <Text
                    style={[
                      { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" },
                      textStyle("caption", "foreground", active() ? "600" : "400"),
                    ]}
                  >
                    {m().name}
                  </Text>
                </View>
                <If when={Boolean(m().scopeLabel)}>
                  <Text style={[{ flexShrink: 0 }, textStyle("caption", "muted-foreground")]}>
                    {m().scopeLabel ?? ""}
                  </Text>
                </If>
              </View>
            );
          }}
        </Each>
      </View>
    </Popover>
  );
}

let activeQuickIdentifyEscapeHandler: (() => boolean) | null = null;
let escapeConsumedThisTurn = false;

/** 尝试在快速识图内消费一层 Esc（取消拖拽画框 -> 清除手动框 -> 退出框选模式）；同轮次幂等防重入。 */
export function tryConsumeQuickIdentifyEscape(): boolean {
  if (escapeConsumedThisTurn) return true;
  if (activeQuickIdentifyEscapeHandler != null && activeQuickIdentifyEscapeHandler()) {
    escapeConsumedThisTurn = true;
    queueMicrotask(() => {
      escapeConsumedThisTurn = false;
    });
    return true;
  }
  return false;
}

const DEFAULT_PLUGIN_ID = "com.pitta.ext.recognition-workbench";
const MAX_FALLBACK_BYTES = 64 * 1024 * 1024;
const PREVIEW_BOX_W = 448;
const PREVIEW_BOX_H = 278;
const TAB_INITIAL_BOX_W = 920;
const TAB_INITIAL_BOX_H = 560;

const RECOGNITION_SLOTS = new Set([
  "quick_identify",
  "species_correct",
  "subject_review",
  "recognize_options",
  "recognition_settings",
  "recognition_card",
  "recognition_status",
]);

function resolvePluginId(pluginId: string | undefined, slotId: string): string {
  const trimmed = (pluginId ?? "").trim();
  if (trimmed.length > 0 && trimmed !== slotId && !RECOGNITION_SLOTS.has(trimmed)) {
    return trimmed;
  }
  if (RECOGNITION_SLOTS.has(slotId)) {
    return DEFAULT_PLUGIN_ID;
  }
  return trimmed;
}

/** 统一格式化置信度：photo-recognize / photo-domain 统一使用 `0..100` 百分数口径（如 `0.48` → `0.5%`）。 */
export function formatConfidence(value: number | null | undefined): string {
  if (typeof value !== "number" || !Number.isFinite(value)) return "";
  if (value > 0 && value < 0.1) return value.toFixed(2) + "%";
  return value.toFixed(1) + "%";
}

function arrayBufferToBase64(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer);
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  let out = "";
  const len = bytes.length;
  for (let i = 0; i < len; i += 3) {
    const b0 = bytes[i];
    const b1 = i + 1 < len ? bytes[i + 1] : 0;
    const b2 = i + 2 < len ? bytes[i + 2] : 0;
    const n = (b0 << 16) | (b1 << 8) | b2;
    out += alphabet[(n >> 18) & 63];
    out += alphabet[(n >> 12) & 63];
    out += i + 1 < len ? alphabet[(n >> 6) & 63] : "=";
    out += i + 2 < len ? alphabet[n & 63] : "=";
  }
  return out;
}

function parseQuickIdentifyResponse(raw: unknown): QuickIdentifyResponse | null {
  if (raw == null || typeof raw !== "object") return null;
  return raw as QuickIdentifyResponse;
}

function summarizeQuickIdentifyResult(res: QuickIdentifyResponse): string {
  if (res.status === "no_model") {
    return res.message && res.message.length > 0 ? res.message : "未安装本地识别模型权重，已安全降级";
  }
  if (res.ok === false) {
    return res.error || res.message || "识别失败";
  }
  if (res.status === "preview") {
    return res.message || "已加载图片预览";
  }
  const subjects = Array.isArray(res.subjects) ? res.subjects : [];
  if (subjects.length > 0) {
    const first = subjects[0];
    const conf = formatConfidence(first.confidence);
    return "首选结果 " + (first.displayName || "未知物种") + (conf ? " " + conf : "");
  }
  const candidates = Array.isArray(res.candidates) ? res.candidates : [];
  if (candidates.length > 0) {
    const top = candidates[0];
    const topName = top.cnName || top.name || "未知物种";
    const conf = formatConfidence(top.confidence);
    return "首选结果 " + topName + (conf ? " " + conf : "");
  }
  if (res.message && res.message.length > 0) return res.message;
  return "识别完成";
}

function renderSlotFromBridge(pluginId: string, slotId: string): SlotRenderResult {
  if (pluginId === "" || slotId === "") {
    return { ok: false, error: "无法打开此功能窗口", circuitOpen: false };
  }
  try {
    const api = PluginApi as unknown as { renderSlot?: (pluginId: string, slotId: string) => unknown };
    if (typeof api.renderSlot !== "function") {
      return { ok: false, error: "扩展界面接口不可用", circuitOpen: false };
    }
    const raw = api.renderSlot(pluginId, slotId) as Record<string, unknown> | null | undefined;
    if (raw != null && raw.ok === true && raw.node != null && typeof raw.node === "object") {
      return { ok: true, node: raw.node as UiNode, pluginId: typeof raw.pluginId === "string" ? raw.pluginId : pluginId, slotId };
    }
    return {
      ok: false,
      error: raw != null && typeof raw.error === "string" ? raw.error : "功能界面加载失败",
      circuitOpen: raw != null && raw.circuitOpen === true,
    };
  } catch (err) {
    return {
      ok: false,
      error: err instanceof Error ? err.message : "功能界面加载异常",
      circuitOpen: false,
    };
  }
}

function isDataUri(value: string | null | undefined): value is string {
  return typeof value === "string" && value.startsWith("data:");
}

function readLiveShellSnapshot(): Snapshot | null {
  try {
    const api = StateApi as unknown as { shell?: () => unknown };
    const raw = typeof api.shell === "function" ? api.shell() : null;
    if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then !== "function") {
      return normalizeShell(raw as Partial<Record<string, unknown>>);
    }
  } catch {
    // ignore
  }
  return null;
}

function fitPreviewDimensions(
  imgW: number | null | undefined,
  imgH: number | null | undefined,
  zoom: number,
  boxW: number,
  boxH: number,
  allowUpscaleToStage: boolean,
): { width: number; height: number } {
  const safeZoom = Number.isFinite(zoom) && zoom > 0 ? zoom : 1;
  const availW = Math.max(120, boxW > 0 ? boxW - 12 : PREVIEW_BOX_W);
  const availH = Math.max(90, boxH > 0 ? boxH - 12 : PREVIEW_BOX_H);
  if (typeof imgW === "number" && imgW > 0 && typeof imgH === "number" && imgH > 0) {
    const maxFitScale = allowUpscaleToStage && imgW >= 64 && imgH >= 64 ? 4 : 1;
    const scale = Math.min(availW / imgW, availH / imgH, maxFitScale);
    return {
      width: Math.max(120, Math.round(imgW * scale * safeZoom)),
      height: Math.max(90, Math.round(imgH * scale * safeZoom)),
    };
  }
  return {
    width: Math.round(availW * safeZoom),
    height: Math.round(availH * safeZoom),
  };
}

type CatalogSearchHit = {
  cnName: string;
  latinName: string;
  family?: string;
};

function searchQuickIdentifyCatalog(query: string, limit = 8): CatalogSearchHit[] {
  const trimmed = query.trim();
  if (!trimmed) return [];
  try {
    const api = PluginApi as unknown as { catalogSearch?: (q: string, lim: number) => unknown };
    if (typeof api.catalogSearch !== "function") return [];
    const raw = api.catalogSearch(trimmed, limit) as { items?: unknown } | null;
    if (!Array.isArray(raw?.items)) return [];
    const out: CatalogSearchHit[] = [];
    for (const entry of raw!.items) {
      if (entry == null || typeof entry !== "object") continue;
      const o = entry as Record<string, unknown>;
      const cnName = typeof o.cnName === "string" ? o.cnName.trim() : "";
      const latinName = typeof o.latinName === "string" ? o.latinName.trim() : "";
      if (!cnName && !latinName) continue;
      out.push({
        cnName: cnName || latinName,
        latinName,
        family: typeof o.family === "string" ? o.family.trim() : undefined,
      });
    }
    return out;
  } catch {
    return [];
  }
}

/** 统一快速识图工作区：中心页签（layoutMode="tab"）占满全窗视口，模态回退（layoutMode="modal"）兼容既有弹窗契约。 */
export function QuickIdentifyWorkspace(props: { layoutMode?: "tab" | "modal" }) {
  const isTabMode = () => (props.layoutMode ?? "tab") === "tab";
  const qi = () => shellUi.quickIdentify();
  const status = signal<string>("");
  const qiPan = signal<{ x: number; y: number }>({ x: 0, y: 0 });
  const qiBoxSize = signal<{ width: number; height: number }>(
    (props.layoutMode ?? "tab") === "tab"
      ? { width: TAB_INITIAL_BOX_W, height: TAB_INITIAL_BOX_H }
      : { width: PREVIEW_BOX_W, height: PREVIEW_BOX_H },
  );

  const initialSnap = readLiveShellSnapshot();
  const initialCatalog = readClassifierModelCatalog(initialSnap, (resolved) => {
    qiModels.set(resolved.models);
    if (!userOverrodeModel) {
      qiClassifierModel.set(resolved.selectedModel);
    }
  });
  const qiModels = signal<ClassifierModelOption[]>(initialCatalog.models);
  const qiClassifierModel = signal<string>(initialCatalog.selectedModel);
  let userOverrodeModel = false;

  const qiGlobalRegion = signal<boolean>(false);
  const qiDrawBoxMode = signal<boolean>(false);
  const qiDrawBoxDraft = signal<{ x1: number; y1: number; x2: number; y2: number } | null>(null);
  const qiManualBbox = signal<[number, number, number, number] | null>(null);
  const qiSpeciesQuery = signal<string>("");

  let qiDrag: { active: boolean; startX: number; startY: number; originX: number; originY: number } = {
    active: false,
    startX: 0,
    startY: 0,
    originX: 0,
    originY: 0,
  };
  let qiBoxDrag: {
    active: boolean;
    startPx: number;
    startPy: number;
    startNx: number;
    startNy: number;
    lastNx: number;
    lastNy: number;
  } = {
    active: false,
    startPx: 0,
    startPy: 0,
    startNx: 0,
    startNy: 0,
    lastNx: 0,
    lastNy: 0,
  };

  effect(() => {
    const unsub = subscribeStateBus(
      (_ev, next) => {
        const cat = readClassifierModelCatalog(next, (resolved) => {
          qiModels.set(resolved.models);
          if (!userOverrodeModel) {
            qiClassifierModel.set(resolved.selectedModel);
          }
        });
        qiModels.set(cat.models);
        if (!userOverrodeModel) {
          qiClassifierModel.set(cat.selectedModel);
        }
      },
      { domains: ["config", "plugins", "pipeline"] },
    );
    return unsub ?? undefined;
  });

  const clampQiPan = (x: number, y: number, zoom: number) => {
    const box = qiBoxSize();
    const dims = fitPreviewDimensions(qi().imageWidth, qi().imageHeight, zoom, box.width, box.height, isTabMode());
    const maxX = Math.max(0, (dims.width - box.width) / 2 + 40);
    const maxY = Math.max(0, (dims.height - box.height) / 2 + 40);
    return {
      x: Math.max(-maxX, Math.min(maxX, x)),
      y: Math.max(-maxY, Math.min(maxY, y)),
    };
  };
  const resetQiPan = () => {
    qiDrag.active = false;
    qiBoxDrag.active = false;
    qiDrawBoxDraft.set(null);
    qiPan.set({ x: 0, y: 0 });
  };

  const probeHasBioClip = (): boolean | null => {
    try {
      const api = PluginApi as unknown as { recognitionState?: () => { hasBioClip?: unknown } | null };
      if (typeof api.recognitionState === "function") {
        const snap = api.recognitionState();
        if (snap != null && typeof snap.hasBioClip === "boolean") {
          return snap.hasBioClip;
        }
      }
    } catch {
      // ignore
    }
    return null;
  };

  const hasActiveLibraryPhoto = (): boolean => {
    try {
      const sApi = StateApi as unknown as {
        selectionInfo?: () => unknown;
        shell?: () => { selectedCount?: unknown; selected?: unknown } | null;
      };
      if (typeof sApi.selectionInfo === "function") {
        const info = sApi.selectionInfo() as { path?: unknown; name?: unknown } | null;
        if (info != null && typeof info === "object" && (typeof info.path === "string" || typeof info.name === "string")) {
          return true;
        }
      }
      if (typeof sApi.shell === "function") {
        const sh = sApi.shell();
        const cnt = typeof sh?.selectedCount === "number" ? sh.selectedCount : typeof sh?.selected === "number" ? sh.selected : 0;
        if (cnt > 0) return true;
      }
    } catch {
      // ignore
    }
    return false;
  };

  const applyToActivePhoto = (speciesCn: string, speciesLatin?: string | null) => {
    const cn = speciesCn.trim();
    if (!cn || cn === "未识别" || cn === "未知物种") return;
    try {
      const api = PluginApi as unknown as { mutateSubject?: (req: string) => { ok?: boolean; message?: string } | null };
      if (typeof api.mutateSubject !== "function") return;
      const res = api.mutateSubject(
        JSON.stringify({
          action: "correct",
          speciesCn: cn,
          speciesLatin: (speciesLatin ?? "").trim(),
          advancePhoto: false,
        }),
      );
      const msg = res?.message || ("已写入当前图：" + cn);
      updateQuickIdentify({ status: msg });
      status.set(msg);
    } catch (err) {
      const msg = err instanceof Error ? err.message : "写入当前图失败";
      updateQuickIdentify({ status: msg });
      status.set(msg);
    }
  };

  let disposed = false;
  let runSeq = 0;

  queueMicrotask(() => {
    if (!disposed) {
      openQuickIdentify();
    }
  });
  cleanup(() => {
    disposed = true;
    closeQuickIdentify();
  });

  const applyQuickIdentifyResponse = (
    res: QuickIdentifyResponse,
    seq: number,
    options?: { keepExistingPreview?: boolean },
  ) => {
    if (disposed || seq !== runSeq) return;
    const msg = summarizeQuickIdentifyResult(res);
    const cur = shellUi.quickIdentify();
    const nextImageUri = isDataUri(res.imageDataUri)
      ? res.imageDataUri
      : options?.keepExistingPreview
        ? cur.imageDataUri
        : cur.imageDataUri;
    const nextAnnotatedUri = isDataUri(res.annotatedDataUri)
      ? res.annotatedDataUri
      : res.status === "preview"
        ? null
        : cur.annotatedDataUri;
    updateQuickIdentify({
      busy: res.status === "preview" ? cur.busy : false,
      status: msg,
      imageDataUri: nextImageUri,
      annotatedDataUri: nextAnnotatedUri,
      displayName: res.displayName ?? cur.displayName,
      imagePath: res.sourcePath ?? cur.imagePath,
      imageWidth: typeof res.width === "number" && res.width > 0 ? res.width : cur.imageWidth,
      imageHeight: typeof res.height === "number" && res.height > 0 ? res.height : cur.imageHeight,
      selectedSubjectIndex: 0,
      lastResult: res.status === "preview" ? cur.lastResult : res,
    });
    status.set(msg);
  };

  const callQuickIdentifyBridge = (
    payload: Record<string, unknown>,
    options?: { previewOnly?: boolean; seq?: number },
  ) => {
    const isPreviewOnly = options?.previewOnly === true;
    const seq = options?.seq ?? (isPreviewOnly ? runSeq : ++runSeq);
    if (!isPreviewOnly) {
      updateQuickIdentify({ busy: true, status: "正在识别" });
      status.set("正在识别");
    }
    const api = PluginApi as unknown as {
      quickIdentifyAsync?: (req: string) => Promise<unknown>;
      quickIdentify?: (req: string) => unknown;
    };
    const reqJson = JSON.stringify({
      ...payload,
      previewOnly: isPreviewOnly ? true : undefined,
    });

    if (typeof api.quickIdentifyAsync === "function") {
      api
        .quickIdentifyAsync(reqJson)
        .then((raw) => {
          const res = parseQuickIdentifyResponse(raw);
          if (res == null) {
            if (!disposed && seq === runSeq && !isPreviewOnly) {
              updateQuickIdentify({ busy: false, status: "识别返回为空" });
              status.set("识别返回为空");
            }
            return;
          }
          if (isPreviewOnly) {
            if (!disposed && seq === runSeq && isDataUri(res.imageDataUri)) {
              updateQuickIdentify({
                imageDataUri: res.imageDataUri,
                displayName: res.displayName ?? shellUi.quickIdentify().displayName,
                imageWidth: typeof res.width === "number" && res.width > 0 ? res.width : null,
                imageHeight: typeof res.height === "number" && res.height > 0 ? res.height : null,
              });
            }
            return;
          }
          applyQuickIdentifyResponse(res, seq, { keepExistingPreview: true });
        })
        .catch((err) => {
          if (disposed || seq !== runSeq || isPreviewOnly) return;
          const msg = err instanceof Error ? err.message : "识别异常";
          updateQuickIdentify({ busy: false, status: msg });
          status.set(msg);
        });
      return;
    }

    if (isPreviewOnly) return;
    try {
      if (typeof api.quickIdentify !== "function") {
        updateQuickIdentify({ busy: false, status: "快速识图接口不可用" });
        status.set("快速识图接口不可用");
        return;
      }
      const res = parseQuickIdentifyResponse(api.quickIdentify(reqJson));
      if (res == null) {
        updateQuickIdentify({ busy: false, status: "识别失败" });
        status.set("识别失败");
        return;
      }
      applyQuickIdentifyResponse(res, seq, { keepExistingPreview: true });
    } catch (err) {
      const msg = err instanceof Error ? err.message : "识别异常";
      updateQuickIdentify({ busy: false, status: msg });
      status.set(msg);
    }
  };

  const runQuickIdentify = (override?: {
    path?: string;
    dataUri?: string;
    bytesBase64?: string;
    fileName?: string;
    source?: "file" | "clipboard";
    classifierModel?: string;
    classifierMode?: QuickIdentifyClassifierMode;
    useGlobalRegion?: boolean;
    bbox?: [number, number, number, number] | null;
  }) => {
    const cur = shellUi.quickIdentify();
    const payload: Record<string, unknown> = {};
    if (override?.bytesBase64) {
      payload.bytesBase64 = override.bytesBase64;
      if (override.fileName) payload.fileName = override.fileName;
    } else if (override?.dataUri) {
      payload.dataUri = override.dataUri;
      if (override.fileName) payload.fileName = override.fileName;
    } else if (override?.path) {
      payload.path = override.path;
    } else if (override?.source) {
      payload.source = override.source;
    } else {
      if (cur.imagePath) payload.path = cur.imagePath;
      if (cur.imageDataUri) payload.dataUri = cur.imageDataUri;
    }
    const effModel = (override?.classifierModel ?? qiClassifierModel()).trim() || "auto";
    payload.classifierModel = effModel;
    payload.classifierMode = override?.classifierMode ?? legacyModeForClassifierModel(effModel);
    const effGlobal = override?.useGlobalRegion ?? qiGlobalRegion();
    if (effGlobal) {
      payload.country = "GLOBAL";
      payload.region = "";
    }
    const effBbox = override != null && "bbox" in override ? override.bbox : qiManualBbox();
    if (effBbox != null) {
      payload.bbox = effBbox;
    }
    const seq = ++runSeq;
    if (
      typeof payload.path === "string" &&
      payload.path.length > 0 &&
      !payload.dataUri &&
      !payload.bytesBase64 &&
      !isDataUri(cur.imageDataUri)
    ) {
      callQuickIdentifyBridge({ path: payload.path }, { previewOnly: true, seq });
    }
    callQuickIdentifyBridge(payload, { seq });
  };

  const selectClassifierModel = (nextModelId: string) => {
    userOverrodeModel = true;
    qiClassifierModel.set(nextModelId);
    const cur = shellUi.quickIdentify();
    const hasLoadedImage = Boolean(cur.imageDataUri || cur.imagePath);
    if (hasLoadedImage) {
      runQuickIdentify({ classifierModel: nextModelId });
      return;
    }
    if (nextModelId === "pitta.classifier.bioclip25") {
      const prev = parseQuickIdentifyResponse(cur.lastResult);
      const hasBio = typeof prev?.hasBioClip === "boolean" ? prev.hasBioClip : probeHasBioClip();
      if (hasBio === false) {
        const msg = "需在插件管理安装 BioCLIP 2.5 全物种插件";
        updateQuickIdentify({ status: msg });
        status.set(msg);
      }
    }
  };

  const toggleGlobalRegion = () => {
    const next = !qiGlobalRegion();
    qiGlobalRegion.set(next);
    const cur = shellUi.quickIdentify();
    if (cur.imageDataUri || cur.imagePath) {
      runQuickIdentify({ useGlobalRegion: next });
    }
  };

  const loadLocalPathForQuickIdentify = (rawPath: string, explicitName?: string | null, statusPrefix = "正在加载 ") => {
    const path = fileUriToPath(rawPath) ?? rawPath.trim();
    if (path.length === 0) return;
    const name =
      typeof explicitName === "string" && explicitName.trim().length > 0
        ? explicitName.trim()
        : (baseNameOf(path) || path);
    qiManualBbox.set(null);
    qiDrawBoxDraft.set(null);
    updateQuickIdentify({
      imagePath: path,
      imageDataUri: null,
      annotatedDataUri: null,
      displayName: name,
      imageWidth: null,
      imageHeight: null,
      selectedSubjectIndex: 0,
      status: statusPrefix + name,
      lastResult: null,
    });
    status.set(statusPrefix + name);
    runQuickIdentify({ path, bbox: null });
  };

  const fallbackReadNshClipboard = async (): Promise<boolean> => {
    try {
      const cb = Clipboard as unknown as {
        readFiles?: () => Promise<string[]>;
        readImage?: () => Promise<{ url?: string; size?: { width?: number; height?: number } } | null>;
        readText?: () => Promise<string>;
      } | null;
      if (cb == null) return false;
      if (typeof cb.readFiles === "function") {
        const uris = await cb.readFiles();
        if (Array.isArray(uris)) {
          for (const uri of uris) {
            const path = fileUriToPath(uri);
            if (path != null) {
              loadLocalPathForQuickIdentify(path, null, "已从剪贴板读取 ");
              return true;
            }
          }
        }
      }
      if (typeof cb.readImage === "function") {
        const img = await cb.readImage();
        if (img != null && typeof img.url === "string" && img.url.length > 0) {
          let dataUri: string | null = isDataUri(img.url) ? img.url : null;
          if (dataUri == null && typeof fetch === "function") {
            const resp = await fetch(img.url);
            const buf = await resp.arrayBuffer();
            if (buf.byteLength > 0 && buf.byteLength <= MAX_FALLBACK_BYTES) {
              dataUri = "data:image/png;base64," + arrayBufferToBase64(buf);
            }
          }
          if (dataUri != null) {
            updateQuickIdentify({
              imageDataUri: dataUri,
              annotatedDataUri: null,
              imagePath: null,
              displayName: "剪贴板图片",
              imageWidth: typeof img.size?.width === "number" ? img.size.width : null,
              imageHeight: typeof img.size?.height === "number" ? img.size.height : null,
              selectedSubjectIndex: 0,
              status: "已从剪贴板读取图片",
              lastResult: null,
            });
            status.set("已从剪贴板读取图片");
            runQuickIdentify({ dataUri, fileName: "剪贴板图片" });
            return true;
          }
        }
      }
      if (typeof cb.readText === "function") {
        const text = await cb.readText();
        const path = fileUriToPath(text);
        if (path != null) {
          loadLocalPathForQuickIdentify(path, null, "已从剪贴板读取 ");
          return true;
        }
      }
    } catch {
      // 忽略系统剪贴板降级读取异常
    }
    return false;
  };

  const pasteQuickIdentifyImage = () => {
    const res = clipboardHostApi.readImage();
    const resolvedPath = res.path ? (fileUriToPath(res.path) ?? res.path) : null;
    if (res.ok && !res.empty && (res.dataUri || resolvedPath)) {
      const displayName = resolvedPath ? (baseNameOf(resolvedPath) || "剪贴板图片") : "剪贴板图片";
      qiManualBbox.set(null);
      qiDrawBoxDraft.set(null);
      updateQuickIdentify({
        imageDataUri: isDataUri(res.dataUri) ? res.dataUri : null,
        annotatedDataUri: null,
        imagePath: resolvedPath,
        displayName,
        imageWidth: res.width ?? null,
        imageHeight: res.height ?? null,
        selectedSubjectIndex: 0,
        status: "已从剪贴板读取图片",
        lastResult: null,
      });
      status.set("已从剪贴板读取图片");
      runQuickIdentify({
        path: resolvedPath ?? undefined,
        dataUri: res.dataUri ?? undefined,
        fileName: displayName,
        bbox: null,
      });
    } else if (!clipboardHostApi.available()) {
      fallbackReadNshClipboard()
        .then((ok) => {
          if (!ok && !disposed) {
            const msg = "剪贴板中未检测到图片";
            updateQuickIdentify({ status: msg });
            status.set(msg);
          }
        })
        .catch(() => {
          if (!disposed) {
            const msg = "剪贴板中未检测到图片";
            updateQuickIdentify({ status: msg });
            status.set(msg);
          }
        });
    } else {
      const msg = res.error ?? "剪贴板中未检测到图片";
      updateQuickIdentify({ status: msg });
      status.set(msg);
    }
  };

  const handleQuickIdentifyDrop = (e: {
    uris?: string[];
    files?: { name?: string; size?: number; arrayBuffer?: () => Promise<ArrayBuffer> }[];
  }) => {
    const uris = Array.isArray(e.uris) ? e.uris : [];
    for (const rawUri of uris) {
      const path = fileUriToPath(rawUri);
      if (path != null) {
        loadLocalPathForQuickIdentify(path, null, "正在加载 ");
        return;
      }
    }
    const firstFile = Array.isArray(e.files) && e.files.length > 0 ? e.files[0] : null;
    if (firstFile != null && typeof firstFile.arrayBuffer === "function") {
      const size = typeof firstFile.size === "number" ? firstFile.size : 0;
      if (size > MAX_FALLBACK_BYTES) {
        const msg = "所选文件超过 64 MB";
        updateQuickIdentify({ status: msg });
        status.set(msg);
        return;
      }
      const fileName = typeof firstFile.name === "string" && firstFile.name.length > 0 ? firstFile.name : "拖入图片";
      firstFile
        .arrayBuffer()
        .then((buf) => {
          if (disposed) return;
          const b64 = arrayBufferToBase64(buf);
          qiManualBbox.set(null);
          qiDrawBoxDraft.set(null);
          updateQuickIdentify({
            imagePath: null,
            imageDataUri: null,
            annotatedDataUri: null,
            displayName: fileName,
            imageWidth: null,
            imageHeight: null,
            selectedSubjectIndex: 0,
            status: "正在加载 " + fileName,
            lastResult: null,
          });
          status.set("正在加载 " + fileName);
          runQuickIdentify({ bytesBase64: b64, fileName, bbox: null });
        })
        .catch((err) => {
          if (disposed) return;
          const msg = err instanceof Error ? err.message : "读取拖入图片失败";
          updateQuickIdentify({ status: msg });
          status.set(msg);
        });
    }
  };

  const pickQuickIdentifyFile = async () => {
    try {
      const nativeApi = PluginApi as unknown as {
        pickImageFile?: () => Promise<unknown>;
      };
      if (typeof nativeApi.pickImageFile === "function") {
        const picked = (await nativeApi.pickImageFile()) as {
          ok?: unknown;
          cancelled?: unknown;
          path?: unknown;
          name?: unknown;
          error?: unknown;
        } | null;
        if (picked != null && picked.ok === true) {
          if (picked.cancelled === true) return;
          if (typeof picked.path === "string" && picked.path.length > 0) {
            const explicitName = typeof picked.name === "string" && picked.name.length > 0 ? picked.name : null;
            loadLocalPathForQuickIdentify(picked.path, explicitName, "正在加载 ");
            return;
          }
        }
      }

      const pickerApi = Picker as unknown as {
        pickFile?: () => Promise<unknown>;
        pickFiles?: () => Promise<unknown>;
      };
      const fn =
        typeof pickerApi.pickFiles === "function"
          ? pickerApi.pickFiles
          : typeof pickerApi.pickFile === "function"
            ? pickerApi.pickFile
            : null;
      if (fn == null) {
        const msg = "当前环境不支持文件选择器";
        updateQuickIdentify({ status: msg });
        status.set(msg);
        return;
      }
      const picked = await fn();
      const first = Array.isArray(picked) ? picked[0] : picked;
      if (first == null || typeof first !== "object") return;
      const fileObj = first as {
        path?: unknown;
        relativePath?: unknown;
        name?: unknown;
        status?: unknown;
        size?: unknown;
        file?: { arrayBuffer?: () => Promise<ArrayBuffer>; size?: number } | null;
      };
      const fileName = typeof fileObj.name === "string" && fileObj.name.length > 0 ? fileObj.name : "选中图片";
      if (typeof fileObj.path === "string" && fileObj.path.length > 0) {
        loadLocalPathForQuickIdentify(fileObj.path, fileName, "已选择文件 ");
        return;
      }
      if (fileObj.status === "tooLarge") {
        const msg = "所选文件过大，无法读取";
        updateQuickIdentify({ status: msg });
        status.set(msg);
        return;
      }
      if (fileObj.file != null && typeof fileObj.file.arrayBuffer === "function") {
        const size = typeof fileObj.size === "number" ? fileObj.size : fileObj.file.size ?? 0;
        if (size > MAX_FALLBACK_BYTES) {
          const msg = "所选文件超过 64 MB";
          updateQuickIdentify({ status: msg });
          status.set(msg);
          return;
        }
        const buf = await fileObj.file.arrayBuffer();
        const b64 = arrayBufferToBase64(buf);
        qiManualBbox.set(null);
        qiDrawBoxDraft.set(null);
        updateQuickIdentify({
          imagePath: null,
          imageDataUri: null,
          annotatedDataUri: null,
          displayName: fileName,
          imageWidth: null,
          imageHeight: null,
          selectedSubjectIndex: 0,
          status: "正在加载 " + fileName,
          lastResult: null,
        });
        status.set("正在加载 " + fileName);
        runQuickIdentify({ bytesBase64: b64, fileName, bbox: null });
        return;
      }
      const msg = "无法读取所选文件";
      updateQuickIdentify({ status: msg });
      status.set(msg);
    } catch (err) {
      const msg = err instanceof Error ? err.message : "选择文件失败";
      updateQuickIdentify({ status: msg });
      status.set(msg);
    }
  };

  let lastPickReq = qi().pickFileRequest;
  let lastPasteReq = qi().pasteRequest;
  let lastCenterReq = qi().centerRequest;
  let didAutoRunInitial = false;
  effect(() => {
    const state = qi();
    if (!didAutoRunInitial) {
      didAutoRunInitial = true;
      if ((state.imageDataUri || state.imagePath) && state.lastResult == null && !state.busy) {
        queueMicrotask(() => {
          if (!disposed) runQuickIdentify();
        });
      }
    }
    if (state.pickFileRequest !== lastPickReq) {
      lastPickReq = state.pickFileRequest;
      queueMicrotask(() => {
        pickQuickIdentifyFile().catch(() => {});
      });
    }
    if (state.pasteRequest !== lastPasteReq) {
      lastPasteReq = state.pasteRequest;
      if ((state.imageDataUri || state.imagePath) && !state.busy) {
        queueMicrotask(() => {
          if (!disposed) runQuickIdentify();
        });
      }
    }
    if (state.centerRequest !== lastCenterReq) {
      lastCenterReq = state.centerRequest;
      queueMicrotask(() => {
        if (!disposed) resetQiPan();
      });
    }
  });

  const isKeyBindingActive = (): boolean => {
    if (shellUi.commandPaletteOpen() || shellUi.taskCenterOpen() || shellUi.birdLookupOpen()) {
      return false;
    }
    if (!isTabMode()) return true;
    if (shellUi.view() !== "quick_identify") return false;
    const live = readLiveShellSnapshot();
    if (live?.contextMenu?.open === true) return false;
    if (live?.activeDialog != null) return false;
    return true;
  };

  const handleEscapeStep = (): boolean => {
    if (!isKeyBindingActive()) return false;
    if (qiBoxDrag.active || qiDrawBoxDraft() != null) {
      qiBoxDrag.active = false;
      qiDrawBoxDraft.set(null);
      return true;
    }
    if (qiManualBbox() != null) {
      qiManualBbox.set(null);
      if ((qi().imageDataUri || qi().imagePath) && !qi().busy) {
        runQuickIdentify({ bbox: null });
      }
      return true;
    }
    if (qiDrawBoxMode()) {
      qiDrawBoxMode.set(false);
      return true;
    }
    return false;
  };

  activeQuickIdentifyEscapeHandler = handleEscapeStep;
  cleanup(() => {
    if (activeQuickIdentifyEscapeHandler === handleEscapeStep) {
      activeQuickIdentifyEscapeHandler = null;
    }
  });

  const toggleDrawBoxShortcut = () => {
    if (!isKeyBindingActive() || qi().busy) return;
    suppressNextKeymapDispatchThisTurn();
    qiBoxDrag.active = false;
    qiDrawBoxDraft.set(null);
    qiDrawBoxMode.set(!qiDrawBoxMode());
  };

  cleanup(
    keymap.bind(
      {
        "m": toggleDrawBoxShortcut,
        "shift+b": toggleDrawBoxShortcut,
        "escape": () => {
          if (tryConsumeQuickIdentifyEscape()) {
            suppressNextKeymapDispatchThisTurn();
          }
        },
      },
      { when: "notEditing", passThrough: true },
    ),
  );

  const resultObj = () => parseQuickIdentifyResponse(qi().lastResult);
  const subjects = (): QuickIdentifySubject[] => {
    const r = resultObj();
    return Array.isArray(r?.subjects) ? r!.subjects! : [];
  };
  const selectedSubject = (): QuickIdentifySubject | null => {
    const list = subjects();
    if (list.length === 0) return null;
    const idx = qi().selectedSubjectIndex;
    return list.find((s) => s.index === idx) ?? list[0];
  };
  const activeCandidates = (): QuickIdentifyCandidate[] => {
    const sel = selectedSubject();
    if (sel != null && Array.isArray(sel.candidates) && sel.candidates.length > 0) {
      return sel.candidates.slice(0, 5);
    }
    const r = resultObj();
    return Array.isArray(r?.candidates) ? r!.candidates!.slice(0, 5) : [];
  };
  const displaySrc = (): string | null => {
    const state = qi();
    if (state.showBbox && isDataUri(state.annotatedDataUri)) {
      return state.annotatedDataUri;
    }
    if (isDataUri(state.imageDataUri)) {
      return state.imageDataUri;
    }
    return null;
  };
  const previewDims = () => {
    const box = qiBoxSize();
    return fitPreviewDimensions(qi().imageWidth, qi().imageHeight, qi().zoom, box.width, box.height, isTabMode());
  };
  const imageCanvasRect = () => {
    const box = qiBoxSize();
    const dims = previewDims();
    const pan = qiPan();
    return {
      left: (box.width - dims.width) / 2 + pan.x,
      top: (box.height - dims.height) / 2 + pan.y,
      width: Math.max(1, dims.width),
      height: Math.max(1, dims.height),
    };
  };
  const pointerToImageNorm = (px: number, py: number): { nx: number; ny: number } => {
    const rect = imageCanvasRect();
    return {
      nx: Math.max(0, Math.min(1, (px - rect.left) / rect.width)),
      ny: Math.max(0, Math.min(1, (py - rect.top) / rect.height)),
    };
  };
  const updateQiBoxDragAt = (px: number, py: number) => {
    if (!qiBoxDrag.active) return;
    const pt = pointerToImageNorm(px, py);
    qiBoxDrag.lastNx = pt.nx;
    qiBoxDrag.lastNy = pt.ny;
    qiDrawBoxDraft.set({
      x1: Math.min(qiBoxDrag.startNx, pt.nx),
      y1: Math.min(qiBoxDrag.startNy, pt.ny),
      x2: Math.max(qiBoxDrag.startNx, pt.nx),
      y2: Math.max(qiBoxDrag.startNy, pt.ny),
    });
  };
  const finishQiBoxDrag = (nxEnd: number, nyEnd: number) => {
    if (!qiBoxDrag.active) return;
    const x1 = Math.min(qiBoxDrag.startNx, nxEnd);
    const y1 = Math.min(qiBoxDrag.startNy, nyEnd);
    const x2 = Math.max(qiBoxDrag.startNx, nxEnd);
    const y2 = Math.max(qiBoxDrag.startNy, nyEnd);
    qiBoxDrag.active = false;
    qiDrawBoxDraft.set(null);
    if (x2 - x1 >= 0.01 && y2 - y1 >= 0.01) {
      const box: [number, number, number, number] = [x1, y1, x2, y2];
      qiManualBbox.set(box);
      qiDrawBoxMode.set(false);
      updateQuickIdentify({ showBbox: true });
      runQuickIdentify({ bbox: box });
    }
  };

  const hasQuickIdentifyErrorCard = () => {
    const st = resultObj()?.status;
    return st === "no_model" || st === "error" || st === "file_not_found" || st === "unsupported_format" || st === "empty";
  };

  const hasRecognitionPayload = () =>
    qi().busy ||
    selectedSubject() != null ||
    (resultObj()?.taxonName != null && resultObj()?.taxonName !== "") ||
    hasQuickIdentifyErrorCard() ||
    activeCandidates().length > 0;

  const catalogHits = () => searchQuickIdentifyCatalog(qiSpeciesQuery(), 8);

  return (
    <View
      testID="plugin-modal-node-v-stack"
      onFileDrop={handleQuickIdentifyDrop}
      style={
        isTabMode()
          ? { flex: 1, minHeight: 0, minWidth: 0, padding: 10, flexDirection: "column", gap: 8 }
          : { flexDirection: "column", gap: 8 }
      }
    >
      <View
        testID="quick-identify-controls"
        style={[
          cardSurface({ padding: 7, gap: 6 }),
          {
            flexShrink: 0,
            flexDirection: "column",
          },
        ]}
      >
        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6, flexWrap: "wrap" }}>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
            <Button testID="quick-identify-paste" label="粘贴图片" variant="secondary" size="sm" onPress={() => pasteQuickIdentifyImage()} />
            <Button testID="quick-identify-pick" label="选择文件" variant="secondary" size="sm" onPress={() => { pickQuickIdentifyFile().catch(() => {}); }} />
            <Button testID="quick-identify-run" label={qi().busy ? "识别中" : "开始识别"} variant="primary" size="sm" disabled={qi().busy} onPress={() => runQuickIdentify()} />
            <Button
              testID="quick-identify-clear"
              label="清空"
              variant="ghost"
              size="sm"
              onPress={() => {
                runSeq += 1;
                resetQiPan();
                qiManualBbox.set(null);
                qiDrawBoxMode.set(false);
                resetQuickIdentifyImage();
                status.set("");
              }}
            />
          </View>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
            <Button
              testID="quick-identify-toggle-bbox"
              label={qi().showBbox ? "检测框：开" : "检测框：关"}
              variant="ghost"
              size="sm"
              onPress={() => updateQuickIdentify({ showBbox: !qi().showBbox })}
            />
            <Button
              testID="quick-identify-zoom-out"
              label="缩小"
              variant="ghost"
              size="sm"
              onPress={() => {
                zoomQuickIdentify(0.8);
                qiPan.set(clampQiPan(qiPan().x, qiPan().y, qi().zoom));
              }}
            />
            <Text testID="quick-identify-zoom-label" style={textStyle("caption", "muted-foreground")}>
              {Math.round(qi().zoom * 100) + "%"}
            </Text>
            <Button
              testID="quick-identify-zoom-in"
              label="放大"
              variant="ghost"
              size="sm"
              onPress={() => {
                zoomQuickIdentify(1.25);
                qiPan.set(clampQiPan(qiPan().x, qiPan().y, qi().zoom));
              }}
            />
            <Button
              testID="quick-identify-zoom-reset"
              label="重置"
              variant="ghost"
              size="sm"
              onPress={() => {
                zoomQuickIdentify("reset");
                resetQiPan();
              }}
            />
            <Button
              testID="quick-identify-center"
              label="居中主体"
              variant="ghost"
              size="sm"
              onPress={() => {
                zoomQuickIdentify("reset");
                resetQiPan();
                updateQuickIdentify({ centerRequest: qi().centerRequest + 1 });
              }}
            />
          </View>
        </View>

        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6, flexWrap: "wrap" }}>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
            <Text style={textStyle("caption", "muted-foreground", "600")}>{"识别模型"}</Text>
            <ClassifierModelSelect
              testID="quick-identify-model-select"
              optionTestIDPrefix="quick-identify-model-opt-"
              models={qiModels()}
              value={qiClassifierModel()}
              disabled={qi().busy}
              onChange={selectClassifierModel}
            />
            <Button
              testID="quick-identify-region-toggle"
              label={qiGlobalRegion() ? "全球" : "当前地区"}
              variant={qiGlobalRegion() ? "primary" : "secondary"}
              size="sm"
              disabled={qi().busy}
              onPress={toggleGlobalRegion}
            />
          </View>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexWrap: "wrap" }}>
            <If when={qiManualBbox() != null}>
              <Button
                testID="quick-identify-clear-manual-box"
                label="全图重认"
                variant="ghost"
                size="sm"
                disabled={qi().busy}
                onPress={() => {
                  qiManualBbox.set(null);
                  runQuickIdentify({ bbox: null });
                }}
              />
            </If>
            <Button
              testID="quick-identify-draw-box"
              label={qiDrawBoxMode() ? "框选识图：开 (M)" : "框选识图 (M)"}
              variant={qiDrawBoxMode() ? "primary" : "secondary"}
              size="sm"
              disabled={qi().busy}
              onPress={() => {
                qiBoxDrag.active = false;
                qiDrawBoxDraft.set(null);
                qiDrawBoxMode.set(!qiDrawBoxMode());
              }}
            />
          </View>
        </View>
      </View>

      <View
        style={
          isTabMode()
            ? { flex: 1, minHeight: 0, minWidth: 0, flexDirection: "row", gap: 10 }
            : { flexDirection: "row", gap: 12, height: 312, minWidth: 0 }
        }
      >
        {/* 左侧暗房预览画布：支持滚轮光标锚点缩放、拖拽平移与 Shift+左键直接框选 */}
        <View
          testID="quick-identify-preview"
          style={{
            flex: isTabMode() ? 1 : 3,
            minWidth: 0,
            minHeight: 0,
            flexDirection: "column",
            borderRadius: RADIUS.outer,
            backgroundColor: token("zone-a-well"),
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("border"),
            boxShadow: cardShadow(),
            overflow: "hidden",
          }}
        >
          <View
            testID="quick-identify-canvas"
            onLayout={(e) => {
              const rawBounds = e?.bounds as {
                width?: number;
                height?: number;
                size?: { width?: number; height?: number };
              } | undefined;
              const w = rawBounds?.size?.width ?? rawBounds?.width ?? 0;
              const h = rawBounds?.size?.height ?? rawBounds?.height ?? 0;
              if (w > 0 && h > 0) qiBoxSize.set({ width: w, height: h });
            }}
            onWheel={(e) => {
              if (displaySrc() == null) return;
              const dy = e?.delta?.y ?? 0;
              if (!Number.isFinite(dy) || dy === 0) return;
              const factor = dy < 0 ? 1.2 : 1 / 1.2;
              const oldZoom = qi().zoom;
              const nextZoom = Math.max(0.25, Math.min(8, oldZoom * factor));
              if (Math.abs(nextZoom - oldZoom) < 1e-4) return;
              const box = qiBoxSize();
              const curX = e?.position?.x ?? box.width / 2;
              const curY = e?.position?.y ?? box.height / 2;
              const relX = curX - box.width / 2;
              const relY = curY - box.height / 2;
              const ratio = nextZoom / oldZoom;
              const curPan = qiPan();
              const nextX = relX - (relX - curPan.x) * ratio;
              const nextY = relY - (relY - curPan.y) * ratio;
              updateQuickIdentify({ zoom: nextZoom });
              qiPan.set(clampQiPan(nextX, nextY, nextZoom));
            }}
            onPressDown={(e) => {
              if (displaySrc() == null) return;
              const shiftHeld = (e as { modifiers?: { shift?: boolean } } | null | undefined)?.modifiers?.shift === true;
              if (qiDrawBoxMode() || shiftHeld) {
                const pt = pointerToImageNorm(e.position.x, e.position.y);
                qiBoxDrag = {
                  active: true,
                  startPx: e.position.x,
                  startPy: e.position.y,
                  startNx: pt.nx,
                  startNy: pt.ny,
                  lastNx: pt.nx,
                  lastNy: pt.ny,
                };
                qiDrawBoxDraft.set({ x1: pt.nx, y1: pt.ny, x2: pt.nx, y2: pt.ny });
                return;
              }
              qiDrag = {
                active: true,
                startX: e.position.x,
                startY: e.position.y,
                originX: qiPan().x,
                originY: qiPan().y,
              };
            }}
            onMouseMove={(e) => {
              if (qiBoxDrag.active) {
                if (e.pressedButton === null) {
                  finishQiBoxDrag(qiBoxDrag.lastNx, qiBoxDrag.lastNy);
                  return;
                }
                updateQiBoxDragAt(e.position.x, e.position.y);
                return;
              }
              if (!qiDrag.active) return;
              if (e.pressedButton == null) {
                qiDrag.active = false;
                return;
              }
              const nx = qiDrag.originX + (e.position.x - qiDrag.startX);
              const ny = qiDrag.originY + (e.position.y - qiDrag.startY);
              qiPan.set(clampQiPan(nx, ny, qi().zoom));
            }}
            onMouseUp={(e) => {
              if (qiBoxDrag.active) {
                const pt = e?.position != null
                  ? pointerToImageNorm(e.position.x, e.position.y)
                  : { nx: qiBoxDrag.lastNx, ny: qiBoxDrag.lastNy };
                finishQiBoxDrag(pt.nx, pt.ny);
                return;
              }
              qiDrag.active = false;
            }}
            onPanMove={(e) => {
              if (!qiBoxDrag.active) return;
              const tr = e?.translation;
              if (tr != null && Number.isFinite(tr.x) && Number.isFinite(tr.y)) {
                updateQiBoxDragAt(qiBoxDrag.startPx + tr.x, qiBoxDrag.startPy + tr.y);
              }
            }}
            onPanEnd={(e) => {
              if (!qiBoxDrag.active) return;
              if (e?.cancelled === true) {
                qiBoxDrag.active = false;
                qiDrawBoxDraft.set(null);
                return;
              }
              const tr = e?.translation;
              if (tr != null && Number.isFinite(tr.x) && Number.isFinite(tr.y)) {
                const pt = pointerToImageNorm(qiBoxDrag.startPx + tr.x, qiBoxDrag.startPy + tr.y);
                finishQiBoxDrag(pt.nx, pt.ny);
              } else {
                finishQiBoxDrag(qiBoxDrag.lastNx, qiBoxDrag.lastNy);
              }
            }}
            onTouchMove={(e) => {
              if (!qiBoxDrag.active) return;
              if (typeof e?.locationX === "number" && typeof e?.locationY === "number") {
                updateQiBoxDragAt(e.locationX, e.locationY);
              }
            }}
            onTouchEnd={(e) => {
              if (!qiBoxDrag.active) return;
              if (typeof e?.locationX === "number" && typeof e?.locationY === "number") {
                const pt = pointerToImageNorm(e.locationX, e.locationY);
                finishQiBoxDrag(pt.nx, pt.ny);
              } else {
                finishQiBoxDrag(qiBoxDrag.lastNx, qiBoxDrag.lastNy);
              }
            }}
            onMouseLeave={() => {
              qiDrag.active = false;
            }}
            style={{
              flex: 1,
              minHeight: isTabMode() ? 0 : PREVIEW_BOX_H,
              minWidth: 0,
              position: "relative",
              alignItems: "center",
              justifyContent: "center",
              overflow: "hidden",
              cursor: (qiDrawBoxMode() || qiDrawBoxDraft() != null) && displaySrc() != null ? "crosshair" : "default",
            }}
          >
            <If
              when={displaySrc() != null}
              else={
                <EmptyState
                  icon="sparkles"
                  title="快速识图"
                  action={
                    <View style={{ flexDirection: "row", gap: 6 }}>
                      <Button label="选择文件" variant="primary" size="sm" onPress={() => { pickQuickIdentifyFile().catch(() => {}); }} />
                      <Button label="粘贴图片" variant="secondary" size="sm" onPress={() => pasteQuickIdentifyImage()} />
                    </View>
                  }
                />
              }
            >
              {() => (
                <View style={{ position: "absolute", left: 0, top: 0, right: 0, bottom: 0, pointerEvents: "none" }}>
                  <Image
                    testID="quick-identify-image"
                    src={displaySrc()!}
                    style={{
                      position: "absolute",
                      left: imageCanvasRect().left,
                      top: imageCanvasRect().top,
                      width: previewDims().width,
                      height: previewDims().height,
                      borderRadius: RADIUS.inner,
                    }}
                  />
                  <If when={qiDrawBoxDraft() != null}>
                    {() => {
                      const d = () => qiDrawBoxDraft()!;
                      const rect = () => imageCanvasRect();
                      return (
                        <View
                          testID="quick-identify-draw-rect"
                          style={{
                            position: "absolute",
                            left: rect().left + d().x1 * rect().width,
                            top: rect().top + d().y1 * rect().height,
                            width: Math.max(2, (d().x2 - d().x1) * rect().width),
                            height: Math.max(2, (d().y2 - d().y1) * rect().height),
                            borderWidth: 2,
                            borderStyle: "solid",
                            borderColor: token("primary"),
                            backgroundColor: "rgba(59, 130, 246, 0.16)",
                            pointerEvents: "none",
                          }}
                        />
                      );
                    }}
                  </If>
                </View>
              )}
            </If>
          </View>
          <View
            style={{
              flexShrink: 0,
              flexDirection: "row",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 8,
              height: 26,
              paddingHorizontal: 10,
              backgroundColor: token("background"),
              borderTopWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("border"),
            }}
          >
            <Text style={[textStyle("caption", "foreground"), { flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }]}>
              {qi().displayName || (qi().imagePath ? baseNameOf(qi().imagePath!) : "未加载图片")}
            </Text>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 8, flexShrink: 0 }}>
              <If when={qiManualBbox() != null}>
                <Text style={textStyle("caption", "primary", "600")}>{"区域框选"}</Text>
              </If>
              <If when={qi().imageWidth != null && qi().imageHeight != null}>
                <Text style={textStyle("caption", "muted-foreground")}>
                  {String(qi().imageWidth) + " x " + String(qi().imageHeight)}
                </Text>
              </If>
            </View>
          </View>
        </View>

        {/* 右侧识别结果与物种检索栏：tab 模式固定 336px 可滚面板；modal 模式按需展开 */}
        <If when={isTabMode() || hasRecognitionPayload()}>
          <Scroll
            testID="quick-identify-results"
            style={
              isTabMode()
                ? { width: 336, flexShrink: 0, minHeight: 0 }
                : { flex: 2, minWidth: 0, minHeight: 0 }
            }
          >
            <View style={{ flexDirection: "column", gap: 8, paddingRight: 2 }}>
              <If when={qi().busy}>
                <Card style={cardSurface({ padding: 10, gap: 4 })}>
                  <Text style={textStyle("label", "foreground", "600")}>{"识别中"}</Text>
                </Card>
              </If>

              <If when={isTabMode() && !hasRecognitionPayload()}>
                <Card style={cardSurface({ padding: 10, gap: 4 })}>
                  <Text style={textStyle("label", "foreground", "600")}>{"识别结果"}</Text>
                  <Text style={textStyle("caption", "muted-foreground")}>{"加载图片后展示主体与候选物种"}</Text>
                </Card>
              </If>

              <If when={subjects().length > 1}>
                <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
                  <Each of={subjects()} key={(s) => String(s.index)}>
                    {(s) => (
                      <Button
                        testID={"quick-identify-subject-" + String(s().index)}
                        label={"#" + String(s().index + 1)}
                        size="sm"
                        variant={qi().selectedSubjectIndex === s().index ? "primary" : "secondary"}
                        onPress={() => updateQuickIdentify({ selectedSubjectIndex: s().index })}
                      />
                    )}
                  </Each>
                </View>
              </If>

              <If when={selectedSubject() != null}>
                {() => (
                  <Card
                    testID="quick-identify-primary-card"
                    style={cardSurface({ padding: 10, gap: 6 })}
                  >
                    <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                      <Text style={[textStyle("body", "foreground", "600"), { flexShrink: 1, minWidth: 0 }]}>
                        {"#" + String(selectedSubject()!.index + 1) + " " + selectedSubject()!.displayName}
                      </Text>
                      <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexShrink: 0 }}>
                        <If when={formatRecognitionBackendLabel(selectedSubject()!.backend) != null}>
                          <Badge label={formatRecognitionBackendLabel(selectedSubject()!.backend)!} tone="info" />
                        </If>
                        <If when={formatConfidence(selectedSubject()!.confidence) !== ""}>
                          <Badge label={formatConfidence(selectedSubject()!.confidence)} tone="success" />
                        </If>
                      </View>
                    </View>
                    <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                      <If
                        when={selectedSubject()!.latinName != null && selectedSubject()!.latinName !== ""}
                        else={<View />}
                      >
                        <Text style={[textStyle("caption", "muted-foreground"), { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }]}>
                          {selectedSubject()!.latinName ?? ""}
                        </Text>
                      </If>
                      <If when={hasActiveLibraryPhoto() && selectedSubject()!.displayName !== "未识别"}>
                        <Button
                          testID="quick-identify-apply-to-photo"
                          label="写入当前图"
                          variant="secondary"
                          size="sm"
                          onPress={() => applyToActivePhoto(selectedSubject()!.displayName, selectedSubject()!.latinName)}
                        />
                      </If>
                    </View>
                  </Card>
                )}
              </If>

              <If when={selectedSubject() == null && resultObj()?.taxonName != null && resultObj()?.taxonName !== ""}>
                <Card
                  testID="quick-identify-primary-card"
                  style={cardSurface({ padding: 10, gap: 6 })}
                >
                  <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <Text style={[textStyle("body", "foreground", "600"), { flexShrink: 1, minWidth: 0 }]}>
                      {resultObj()!.taxonName ?? ""}
                    </Text>
                    <If when={formatConfidence(resultObj()!.confidence) !== ""}>
                      <Badge label={formatConfidence(resultObj()!.confidence)} tone="success" />
                    </If>
                  </View>
                  <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                    <If
                      when={resultObj()!.latinName != null && resultObj()!.latinName !== ""}
                      else={<View />}
                    >
                      <Text style={[textStyle("caption", "muted-foreground"), { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }]}>
                        {resultObj()!.latinName ?? ""}
                      </Text>
                    </If>
                    <If when={hasActiveLibraryPhoto()}>
                      <Button
                        testID="quick-identify-apply-to-photo"
                        label="写入当前图"
                        variant="secondary"
                        size="sm"
                        onPress={() => applyToActivePhoto(resultObj()!.taxonName ?? "", resultObj()!.latinName)}
                      />
                    </If>
                  </View>
                </Card>
              </If>

              <If when={hasQuickIdentifyErrorCard()}>
                <Card
                  testID="quick-identify-error-card"
                  style={cardSurface({ padding: 10, gap: 4 })}
                >
                  <Text style={{ fontSize: TEXT.label, fontWeight: "600", color: resultObj()?.status === "no_model" ? token("foreground") : token("pitta-danger") }}>
                    {resultObj()?.status === "no_model" ? "未加载识别模型" : "识图失败"}
                  </Text>
                  <Text style={textStyle("caption", "muted-foreground")}>
                    {resultObj()?.error || resultObj()?.message || "请检查图片路径与模型插件状态"}
                  </Text>
                </Card>
              </If>

              <If when={activeCandidates().length > 0}>
                <View style={{ flexDirection: "column", gap: 4 }}>
                  <Text style={textStyle("caption", "muted-foreground", "600")}>{"候选物种"}</Text>
                  <Each of={activeCandidates()} key={(c) => (c.latinName ?? c.cnName ?? c.name ?? "cand")}>
                    {(c, idx) => (
                      <View
                        style={{
                          flexDirection: "row",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 6,
                          paddingHorizontal: 8,
                          paddingVertical: 6,
                          borderRadius: RADIUS.inner,
                          backgroundColor: token("card"),
                          borderWidth: HAIRLINE,
                          borderStyle: "solid",
                          borderColor: token("border"),
                          boxShadow: cardShadow(),
                        }}
                      >
                        <View style={{ flex: 1, minWidth: 0, flexDirection: "column", gap: 2 }}>
                          <Text style={[textStyle("label", "foreground"), { numberOfLines: 1, textOverflow: "ellipsis" }]}>
                            {c().cnName || c().name || "未知物种"}
                          </Text>
                          <If when={c().latinName != null && c().latinName !== ""}>
                            <Text style={[textStyle("caption", "muted-foreground"), { numberOfLines: 1, textOverflow: "ellipsis" }]}>
                              {c().latinName ?? ""}
                            </Text>
                          </If>
                        </View>
                        <If when={formatConfidence(c().confidence) !== ""}>
                          <Text style={textStyle("caption", "muted-foreground", "500")}>
                            {formatConfidence(c().confidence)}
                          </Text>
                        </If>
                        <If when={hasActiveLibraryPhoto() && Boolean(c().cnName || c().name)}>
                          <Button
                            testID={"quick-identify-apply-cand-" + String(idx())}
                            label="写入"
                            variant="ghost"
                            size="sm"
                            onPress={() => applyToActivePhoto((c().cnName || c().name) ?? "", c().latinName)}
                          />
                        </If>
                      </View>
                    )}
                  </Each>
                </View>
              </If>

              <If when={isTabMode()}>
                <Card style={cardSurface({ padding: 10, gap: 6 })}>
                  <Text style={textStyle("caption", "muted-foreground", "600")}>{"物种检索"}</Text>
                  <Input
                    testID="quick-identify-species-search"
                    value={qiSpeciesQuery()}
                    placeholder="搜索物种名录"
                    autoCapitalize="none"
                    autoCorrect={false}
                    onChange={(e) => qiSpeciesQuery.set(e.value)}
                    style={{
                      fontSize: TEXT.caption,
                      color: token("foreground"),
                      backgroundColor: token("pitta-input"),
                      borderWidth: HAIRLINE,
                      borderStyle: "solid",
                      borderColor: token("border"),
                      borderRadius: RADIUS.inner,
                      paddingHorizontal: 8,
                      paddingVertical: 5,
                    }}
                  />
                  <If when={catalogHits().length > 0}>
                    <View style={{ flexDirection: "column", gap: 4 }}>
                      <Each of={catalogHits()} key={(item) => item.cnName + ":" + item.latinName}>
                        {(item, idx) => (
                          <View
                            testID={"quick-identify-search-hit-" + String(idx())}
                            style={{
                              flexDirection: "row",
                              alignItems: "center",
                              justifyContent: "space-between",
                              gap: 6,
                              paddingHorizontal: 8,
                              paddingVertical: 5,
                              borderRadius: RADIUS.inner,
                              backgroundColor: token("background"),
                              borderWidth: HAIRLINE,
                              borderStyle: "solid",
                              borderColor: token("border"),
                            }}
                          >
                            <View style={{ flex: 1, minWidth: 0, flexDirection: "column", gap: 1 }}>
                              <Text style={[textStyle("caption", "foreground", "500"), { numberOfLines: 1, textOverflow: "ellipsis" }]}>
                                {item().cnName}
                              </Text>
                              <If when={item().latinName !== ""}>
                                <Text style={[textStyle("caption", "muted-foreground"), { numberOfLines: 1, textOverflow: "ellipsis" }]}>
                                  {item().latinName}
                                </Text>
                              </If>
                            </View>
                            <If when={hasActiveLibraryPhoto()}>
                              <Button
                                testID={"quick-identify-apply-search-" + String(idx())}
                                label="写入"
                                variant="ghost"
                                size="sm"
                                onPress={() => applyToActivePhoto(item().cnName, item().latinName)}
                              />
                            </If>
                          </View>
                        )}
                      </Each>
                    </View>
                  </If>
                </Card>
              </If>

              <If when={isTabMode() && qi().status !== "" && !hasQuickIdentifyErrorCard()}>
                <Text testID="quick-identify-status" style={textStyle("caption", "muted-foreground")}>
                  {qi().status}
                </Text>
              </If>
            </View>
          </Scroll>
        </If>
      </View>

      <If when={!isTabMode() && qi().status !== "" && !hasQuickIdentifyErrorCard()}>
        <Text testID="quick-identify-status" style={textStyle("caption", "muted-foreground")}>
          {qi().status}
        </Text>
      </If>
    </View>
  );
}

export function PluginModalDialog(props: { pluginId?: string; slotId?: string; onClose: () => void }) {
  const slotId = () => props.slotId ?? "";
  const pluginId = () => resolvePluginId(props.pluginId, slotId());
  const isQuickIdentify = () => slotId() === "quick_identify";
  const registered = () => (isQuickIdentify() ? null : findRegisteredDialog(props.pluginId, props.slotId));

  const initial = !isQuickIdentify() && registered() == null ? renderSlotFromBridge(pluginId(), slotId()) : null;
  const node = signal<UiNode | null>(initial != null && initial.ok ? initial.node : null);
  const error = signal<string>(initial != null && !initial.ok ? initial.error : "");
  const circuitOpen = signal<boolean>(initial != null && !initial.ok && initial.circuitOpen);
  const status = signal<string>("");

  const reload = () => {
    const next = renderSlotFromBridge(pluginId(), slotId());
    if (next.ok) {
      node.set(next.node);
      error.set("");
      circuitOpen.set(false);
    } else {
      node.set(null);
      error.set(next.error);
      circuitOpen.set(next.circuitOpen);
    }
  };

  const handleEvent = (ev: UiEvent) => {
    try {
      const api = PluginApi as unknown as {
        dispatchEvent?: (pluginId: string, slotId: string, eventJson: string) => unknown;
      };
      if (typeof api.dispatchEvent !== "function") {
        status.set("当前环境未提供 PluginApi.dispatchEvent。");
        return;
      }
      const res = api.dispatchEvent(pluginId(), slotId(), JSON.stringify(ev)) as {
        ok?: unknown;
        error?: unknown;
        circuitOpen?: unknown;
        permissionDenied?: unknown;
        node?: unknown;
        effects?: unknown;
      } | null | undefined;
      if (res == null || res.ok !== true) {
        error.set(res != null && typeof res.error === "string" ? res.error : "事件处理失败。");
        circuitOpen.set(res != null && res.circuitOpen === true);
        if (res != null && res.permissionDenied === true) {
          node.set(null);
        }
        return;
      }
      if (res.node != null && typeof res.node === "object") {
        node.set(res.node as UiNode);
      }
      if (Array.isArray(res.effects) && res.effects.length > 0) {
        applyUiHostEffects(pluginId(), res.effects);
        for (const eff of res.effects) {
          if (eff != null && typeof eff === "object") {
            const e = eff as { type?: unknown; message?: unknown };
            if (e.type === "close_dialog") {
              props.onClose();
              return;
            }
            if (e.type === "notify" && typeof e.message === "string") {
              status.set(e.message);
            }
          }
        }
      }
    } catch (err) {
      error.set(err instanceof Error ? err.message : "事件派发异常。");
    }
  };

  const title = () => (isQuickIdentify() ? "快速识图" : (registered()?.title ?? "扩展功能"));
  const hint = () => {
    if (isQuickIdentify()) return undefined;
    return status() !== "" ? status() : undefined;
  };
  const selfFramedRegistered = () => {
    const reg = registered();
    return !isQuickIdentify() && reg != null && reg.selfFramed === true ? reg : null;
  };

  return (
    <If
      when={selfFramedRegistered() != null}
      else={
        <DialogFrame
          testID="plugin-modal-dialog"
          title={title()}
          size={isQuickIdentify() ? "xl" : "md"}
          hint={hint()}
          onClose={() => props.onClose()}
        >
          <If when={isQuickIdentify()}>
            {() => <QuickIdentifyWorkspace layoutMode="modal" />}
          </If>

          <If when={!isQuickIdentify()}>
            <Scroll style={{ maxHeight: 480, flexShrink: 1, minHeight: 0 }}>
              <Each of={registered() != null ? [registered()!] : []} key={(r) => r.pluginId + ":" + r.slotId}>
                {(reg) => {
                  const Comp = reg().render;
                  return <Comp />;
                }}
              </Each>
              <If when={registered() == null}>
                <Each of={node() != null ? [node()!] : []} key={(n) => uiNodeInstanceKey(n)}>
                  {(cur) => (
                    <UiNodeRenderer
                      node={cur()}
                      pluginId={pluginId() !== "" ? pluginId() : undefined}
                      onEvent={handleEvent}
                      testIDPrefix="plugin-modal-node"
                    />
                  )}
                </Each>
                <If when={node() == null && error() !== ""}>
                  <CircuitBreakerCard
                    testID="plugin-modal-circuit"
                    pluginId={pluginId() !== "" ? pluginId() : undefined}
                    slotId={slotId() !== "" ? slotId() : undefined}
                    error={error()}
                    circuitOpen={circuitOpen()}
                    onReset={reload}
                  />
                </If>
                <If when={node() == null && error() === ""}>
                  <BodyText testID="plugin-modal-note">{"当前暂无可显示内容"}</BodyText>
                </If>
              </If>
            </Scroll>
          </If>
        </DialogFrame>
      }
    >
      {() => {
        const Comp = selfFramedRegistered()!.render;
        return <Comp />;
      }}
    </If>
  );
}
