// 右栏调整：顶部直方图（绿/主题填充、四分格线、基线虚影与暗/亮溢出胶囊）、
// 内联裁切与拉直（比例预设、锁定、角度滑杆、垂直/水平翻转、三分线、输出像素）、
// 以及按 GPUI 分组（基础/光影/色彩）的七个色调滑杆（标签双击重置、切换照片前自动刷盘）。
import { Scroll, Text, View, cleanup, effect, signal, token } from "nsh";
import { Input, Slider } from "nsh-longbridge";
import { StateApi } from "pitta-native";
import { Button, EmptyState, Hint, Icon } from "../../kit";
import { CONTROLS } from "../../kit/sizes";
import { HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { getBuiltinHostApi } from "../plugins/hostApi";
import { cardSurface, textStyle } from "../style";
import { shellUi, type Snapshot } from "../state";
import { readBusSnapshot, subscribeStateBus } from "../stateBus";

/** 调整字段的稳定标识：与命令 SetAdjustField / ResetAdjustField 的 field 一致。 */
export type AdjustField = "exposure" | "contrast" | "saturation" | "shadows" | "highlights" | "temperature" | "tint";

/** 七个原始数值：StateApi.adjust() 的返回形状。 */
export type AdjustValues = Record<AdjustField, number>;

/** 单个字段的规格：标签、范围、步进与数值文案。 */
export type AdjustFieldSpec = {
  field: AdjustField;
  label: string;
  min: number;
  max: number;
  step: number;
  /** 0 = 中性；非中性时显示重置按钮。 */
  neutral: number;
  /** 值文案：曝光 `+0.30 EV`，其余 `+15`。 */
  format: (value: number) => string;
};

// 范围与步进对齐 photo-ui 的 AdjustField::range：曝光 ±3.0 EV / 0.3，其余 ±100 / 1。
export const ADJUST_FIELDS: AdjustFieldSpec[] = [
  { field: "exposure", label: "曝光", min: -3, max: 3, step: 0.3, neutral: 0, format: formatExposure },
  { field: "contrast", label: "对比度", min: -100, max: 100, step: 1, neutral: 0, format: formatTone },
  { field: "highlights", label: "高光", min: -100, max: 100, step: 1, neutral: 0, format: formatTone },
  { field: "shadows", label: "阴影", min: -100, max: 100, step: 1, neutral: 0, format: formatTone },
  { field: "saturation", label: "饱和度", min: -100, max: 100, step: 1, neutral: 0, format: formatTone },
  { field: "temperature", label: "色温", min: -100, max: 100, step: 1, neutral: 0, format: formatTone },
  { field: "tint", label: "色调", min: -100, max: 100, step: 1, neutral: 0, format: formatTone },
];

type AdjustGroup = { id: string; title: string; fields: AdjustFieldSpec[] };

// 对齐 pitta-model::adjust::AdjustGroup::ALL：基础(曝光/对比度)、光影(高光/阴影)、色彩(饱和度/色温/色调)。
const ADJUST_GROUPS: AdjustGroup[] = [
  { id: "basic", title: "基础", fields: ADJUST_FIELDS.slice(0, 2) },
  { id: "light", title: "光影", fields: ADJUST_FIELDS.slice(2, 4) },
  { id: "color", title: "色彩", fields: ADJUST_FIELDS.slice(4, 7) },
];

/** 裁切状态摘要（来自 StateApi.adjust().crop）。 */
export type AdjustCropState = {
  x: number;
  y: number;
  w: number;
  h: number;
  rotation: number;
  quarterTurns: number;
  flipH: boolean;
  flipV: boolean;
};

const DEFAULT_CROP: AdjustCropState = { x: 0, y: 0, w: 1, h: 1, rotation: 0, quarterTurns: 0, flipH: false, flipV: false };

function normalizeAdjustCrop(raw: unknown): AdjustCropState {
  if (raw == null || typeof raw !== "object") return { ...DEFAULT_CROP };
  const obj = raw as Record<string, unknown>;
  const c = obj.crop;
  if (c == null || typeof c !== "object") return { ...DEFAULT_CROP };
  const r = c as Record<string, unknown>;
  const num = (v: unknown, fb: number) => (typeof v === "number" && Number.isFinite(v) ? v : fb);
  return {
    x: Math.max(0, Math.min(1, num(r.x, 0))),
    y: Math.max(0, Math.min(1, num(r.y, 0))),
    w: Math.max(0.05, Math.min(1, num(r.w, 1))),
    h: Math.max(0.05, Math.min(1, num(r.h, 1))),
    rotation: Math.max(-45, Math.min(45, num(r.rotation, 0))),
    quarterTurns: Math.floor(num(r.quarterTurns, 0)) & 3,
    flipH: r.flipH === true,
    flipV: r.flipV === true,
  };
}

type AspectPreset = { id: string; label: string; ratio: number | null };

const ASPECT_PRESETS: AspectPreset[] = [
  { id: "original", label: "原图", ratio: -1 },
  { id: "free", label: "自由", ratio: null },
  { id: "1:1", label: "1:1", ratio: 1 },
  { id: "4:5", label: "4:5", ratio: 4 / 5 },
  { id: "5:7", label: "5:7", ratio: 5 / 7 },
  { id: "2:3", label: "2:3", ratio: 2 / 3 },
  { id: "4:3", label: "4:3", ratio: 4 / 3 },
  { id: "16:9", label: "16:9", ratio: 16 / 9 },
  { id: "16:10", label: "16:10", ratio: 16 / 10 },
  { id: "2.39:1", label: "2.39:1", ratio: 2.39 },
  { id: "custom", label: "自定义", ratio: -2 },
];

/** 按目标宽高比计算居中归一化裁切矩形（考虑照片自然尺寸与旋转）。 */
function computeAspectCropRect(ratio: number, origW: number, origH: number, quarterTurns: number): { x: number; y: number; w: number; h: number } {
  if (ratio === -1) return { x: 0, y: 0, w: 1, h: 1 };
  const swapped = (quarterTurns & 1) === 1;
  const ow = Math.max(1, swapped ? origH : origW);
  const oh = Math.max(1, swapped ? origW : origH);
  const imgAspect = ow / oh;
  let w = 1;
  let h = 1;
  if (ratio > imgAspect) {
    h = Math.max(0.05, Math.min(1, imgAspect / ratio));
  } else {
    w = Math.max(0.05, Math.min(1, ratio / imgAspect));
  }
  return { x: (1 - w) / 2, y: (1 - h) / 2, w, h };
}

type AdjustPresetItem = { name: string };

type AdjustShellExtras = {
  presets: AdjustPresetItem[];
  hasDenoiserPlugin: boolean;
  denoising: boolean;
  denoiseProgress: number | null;
  hasDenoisedPreview: boolean;
};

function readAdjustShellExtras(): AdjustShellExtras {
  const empty: AdjustShellExtras = {
    presets: [],
    hasDenoiserPlugin: false,
    denoising: false,
    denoiseProgress: null,
    hasDenoisedPreview: false,
  };
  try {
    const api = StateApi as unknown as { shell?: () => unknown };
    if (typeof api.shell !== "function") return empty;
    const raw = api.shell();
    if (raw == null || typeof raw !== "object" || typeof (raw as { then?: unknown }).then === "function") return empty;
    const o = raw as Record<string, unknown>;
    const presets: AdjustPresetItem[] = [];
    if (Array.isArray(o.adjustPresets)) {
      for (const item of o.adjustPresets) {
        if (item != null && typeof item === "object") {
          const name = typeof (item as { name?: unknown }).name === "string" ? (item as { name: string }).name.trim() : "";
          if (name.length > 0) presets.push({ name });
        } else if (typeof item === "string" && item.trim().length > 0) {
          presets.push({ name: item.trim() });
        }
      }
    }
    return {
      presets,
      hasDenoiserPlugin: o.hasDenoiserPlugin === true,
      denoising: o.denoising === true,
      denoiseProgress: typeof o.denoiseProgress === "number" && Number.isFinite(o.denoiseProgress) ? Math.max(0, Math.min(1, o.denoiseProgress)) : null,
      hasDenoisedPreview: o.hasDenoisedPreview === true,
    };
  } catch {
    return empty;
  }
}

function AdjustDenoiseJumpCard() {
  return (
    <View
      testID="adjust-denoise-jump"
      style={[
        cardSurface({ padding: 8, gap: 6 }),
        { flexDirection: "row", alignItems: "center", justifyContent: "space-between" },
      ]}
    >
      <View style={{ flexDirection: "row", alignItems: "center", gap: 6, flex: 1, minWidth: 0 }}>
        <Icon name="sparkles" size={13} color={token("primary")} />
        <Text
          style={[
            { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" },
            textStyle("caption", "foreground", "600"),
          ]}
        >
          {"AI 降噪"}
        </Text>
      </View>
      <Button
        testID="adjust-open-denoise-tab"
        label="打开降噪页"
        variant="secondary"
        size="sm"
        onPress={() => {
          shellUi.rightPanel.set("denoise");
          getBuiltinHostApi()?.openToolWindow("denoise", "right");
        }}
      />
    </View>
  );
}

const ADJUST_VIDEO_EXTS = new Set(["mp4", "mov", "mkv", "avi", "m4v", "webm", "mts"]);
const ADJUST_AUDIO_EXTS = new Set(["wav", "mp3", "flac", "aac", "ogg", "m4a", "opus", "wma"]);

function readSelectionMediaKind(): "image" | "video" | "audio" | "other" {
  try {
    const api = StateApi as unknown as { selectionInfo?: () => unknown };
    if (typeof api.selectionInfo !== "function") return "image";
    const raw = api.selectionInfo();
    if (raw == null || typeof raw !== "object" || typeof (raw as { then?: unknown }).then === "function") {
      return "image";
    }
    const r = raw as Record<string, unknown>;
    const mk = typeof r.mediaKind === "string" ? r.mediaKind.toLowerCase() : "";
    if (mk === "video" || mk === "audio" || mk === "image" || mk === "other") return mk;
    if (r.isVideo === true) return "video";
    const name = typeof r.name === "string" ? r.name : typeof r.path === "string" ? r.path : "";
    const dot = name.lastIndexOf(".");
    if (dot >= 0 && dot < name.length - 1) {
      const ext = name.slice(dot + 1).toLowerCase();
      if (ADJUST_VIDEO_EXTS.has(ext)) return "video";
      if (ADJUST_AUDIO_EXTS.has(ext)) return "audio";
    }
  } catch {
    // 忽略
  }
  return "image";
}

function readPrimaryDimensions(): { width: number; height: number } | null {
  try {
    const api = StateApi as unknown as { selectionInfo?: () => unknown };
    if (typeof api.selectionInfo !== "function") return null;
    const raw = api.selectionInfo();
    if (raw == null || typeof raw !== "object" || typeof (raw as { then?: unknown }).then === "function") return null;
    const r = raw as Record<string, unknown>;
    if (typeof r.width === "number" && r.width > 0 && typeof r.height === "number" && r.height > 0) {
      return { width: r.width, height: r.height };
    }
  } catch {
    // 忽略
  }
  return null;
}

/** 计算直方图暗部/亮部溢出百分比（首/末 bin 占比）。 */
export function computeClippingPercent(luma: number[]): { shadow: number; highlight: number } {
  if (!Array.isArray(luma) || luma.length === 0) return { shadow: 0, highlight: 0 };
  let total = 0;
  for (const v of luma) {
    if (typeof v === "number" && Number.isFinite(v) && v > 0) total += v;
  }
  if (total <= 0) return { shadow: 0, highlight: 0 };
  const low = Math.max(0, luma[0] ?? 0);
  const high = Math.max(0, luma[luma.length - 1] ?? 0);
  return {
    shadow: Math.max(0, Math.min(100, (low / total) * 100)),
    highlight: Math.max(0, Math.min(100, (high / total) * 100)),
  };
}

/** StateApi.adjust() 附带的复制/沿用可用性标记。 */
export type AdjustMeta = { hasClipboard: boolean; hasPrevious: boolean };

function normalizeAdjustMeta(raw: unknown): AdjustMeta {
  if (raw == null || typeof raw !== "object") return { hasClipboard: false, hasPrevious: false };
  const obj = raw as Record<string, unknown>;
  return {
    hasClipboard: obj.hasClipboard === true,
    hasPrevious: obj.hasPrevious === true,
  };
}

/** 曝光值文案：0 显示 `0.00 EV`，其余带符号保留两位小数。 */
export function formatExposure(value: number): string {
  if (!Number.isFinite(value) || value === 0) return "0.00 EV";
  return (value > 0 ? "+" : "") + value.toFixed(2) + " EV";
}

/** 整数档位文案：0 显示 `0`，其余带符号。 */
export function formatTone(value: number): string {
  const n = Number.isFinite(value) ? Math.round(value) : 0;
  if (n === 0) return "0";
  return (n > 0 ? "+" : "") + String(n);
}

export const DEFAULT_ADJUST: AdjustValues = { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 };

/** 把 StateApi.adjust() 的原始值规范化为 AdjustValues；缺字段或非数值回落为 0。 */
export function normalizeAdjust(raw: unknown): AdjustValues {
  const out: AdjustValues = { ...DEFAULT_ADJUST };
  if (raw == null || typeof raw !== "object") return out;
  const obj = raw as Record<string, unknown>;
  for (const spec of ADJUST_FIELDS) {
    const v = obj[spec.field];
    if (typeof v === "number" && Number.isFinite(v)) out[spec.field] = v;
  }
  return out;
}

/** 读取当前调整值；桥没有 adjust() 或抛错时返回全 0。测试 stub 返回的 Promise 由 watchAdjust 异步回填。 */
export function readAdjust(): AdjustValues {
  try {
    const api = StateApi as unknown as { adjust?: () => unknown };
    if (typeof api.adjust !== "function") return { ...DEFAULT_ADJUST };
    const raw = api.adjust();
    if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then === "function") {
      return { ...DEFAULT_ADJUST };
    }
    return normalizeAdjust(raw);
  } catch {
    return { ...DEFAULT_ADJUST };
  }
}

/** 读取当前调整值并在结果到达时回调：同步返回值立即回调，Promise（测试 stub）resolve 后回调。 */
export function watchAdjust(onValue: (v: AdjustValues) => void, onMeta?: (m: AdjustMeta) => void): void {
  try {
    const api = StateApi as unknown as { adjust?: () => unknown };
    if (typeof api.adjust !== "function") return;
    const raw = api.adjust();
    if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then === "function") {
      (raw as PromiseLike<unknown>).then(
        (v) => {
          onValue(normalizeAdjust(v));
          onMeta?.(normalizeAdjustMeta(v));
        },
        () => {},
      );
      return;
    }
    onValue(normalizeAdjust(raw));
    onMeta?.(normalizeAdjustMeta(raw));
  } catch {
    // 桥错误：忽略
  }
}

/** 派发一条调整命令；失败不抛出。 */
export function dispatchAdjust(command: Record<string, unknown>): unknown {
  try {
    return StateApi.dispatch(JSON.stringify(command));
  } catch {
    return { ok: false };
  }
}

/** 一条已去抖、待派发的字段写入。 */
export type PendingAdjust = { field: AdjustField; raw: number };

/** 去抖间隔（毫秒）：拖动停止 350ms 后派发一次 SetAdjustField。 */
export const ADJUST_DEBOUNCE_MS = 350;

type TimerHandle = ReturnType<typeof setTimeout>;

/** 单字段去抖器：pending 记录最新值；到点只派发最后一次；flush 立即派发。 */
export function createAdjustDebouncer(dispatch: (p: PendingAdjust) => void, delay: number = ADJUST_DEBOUNCE_MS) {
  const pending = new Map<AdjustField, number>();
  const timers = new Map<AdjustField, TimerHandle>();
  const fire = (field: AdjustField) => {
    timers.delete(field);
    const raw = pending.get(field);
    if (raw === undefined) return;
    pending.delete(field);
    dispatch({ field, raw });
  };
  return {
    push(field: AdjustField, raw: number) {
      pending.set(field, raw);
      const old = timers.get(field);
      if (old !== undefined) clearTimeout(old);
      timers.set(field, setTimeout(() => fire(field), delay));
    },
    /** 立即派发某个字段的待发值；没有待发值时不动作。 */
    flush(field: AdjustField) {
      const old = timers.get(field);
      if (old !== undefined) clearTimeout(old);
      timers.delete(field);
      fire(field);
    },
    /** 立即派发所有待发字段（切换照片前刷盘，绝不静默丢弃编辑）。 */
    flushAll() {
      const fields = Array.from(pending.keys());
      for (const f of fields) {
        const old = timers.get(f);
        if (old !== undefined) clearTimeout(old);
        timers.delete(f);
        fire(f);
      }
    },
    /** 丢弃某字段的待发值（重置时用）。 */
    cancel(field: AdjustField) {
      const old = timers.get(field);
      if (old !== undefined) clearTimeout(old);
      timers.delete(field);
      pending.delete(field);
    },
    cancelAll() {
      for (const t of timers.values()) clearTimeout(t);
      timers.clear();
      pending.clear();
    },
    hasPending(field: AdjustField): boolean {
      return pending.has(field);
    },
  };
}

/** 没有选中照片时的提示。 */
export const ADJUST_EMPTY_HINT = "未选中照片";

/** 直方图数据结构（对应 StateApi.histogram()）。 */
export type HistogramData = { r: number[]; g: number[]; b: number[]; luma: number[] };

/** 直方图渲染柱数。 */
export const HISTOGRAM_BUCKETS = 48;

const HISTOGRAM_HEIGHT = 48;

function cleanBins(raw: unknown): number[] {
  if (!Array.isArray(raw)) return [];
  const out: number[] = [];
  for (const v of raw) {
    out.push(typeof v === "number" && Number.isFinite(v) && v > 0 ? v : 0);
  }
  return out;
}

/** 规范化 StateApi.histogram() 原始值；无效或空数据时返回 null。 */
export function normalizeHistogram(raw: unknown): HistogramData | null {
  if (raw == null || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const r = cleanBins(obj.r);
  const g = cleanBins(obj.g);
  const b = cleanBins(obj.b);
  const luma = cleanBins(obj.luma);
  const len = Math.max(r.length, g.length, b.length, luma.length);
  if (len === 0) return null;
  const pad = (arr: number[]) => {
    if (arr.length === len) return arr;
    const out = arr.slice(0, len);
    while (out.length < len) out.push(0);
    return out;
  };
  return { r: pad(r), g: pad(g), b: pad(b), luma: pad(luma) };
}

/** 将直方图通道数组降采样到 bucketCount 个柱，并按峰值归一化到 0..1。 */
export function downsampleHistogram(bins: number[], bucketCount: number): number[] {
  if (!Array.isArray(bins) || bins.length === 0 || !Number.isFinite(bucketCount) || bucketCount <= 0) {
    return [];
  }
  const count = Math.floor(bucketCount);
  if (count <= 0) return [];
  const n = bins.length;
  const raw: number[] = [];
  let peak = 0;
  for (let i = 0; i < count; i++) {
    const start = Math.floor((i * n) / count);
    const end = Math.max(start + 1, Math.floor(((i + 1) * n) / count));
    let sum = 0;
    let seen = 0;
    for (let j = start; j < end && j < n; j++) {
      const v = bins[j];
      sum += typeof v === "number" && Number.isFinite(v) && v > 0 ? v : 0;
      seen++;
    }
    const avg = seen > 0 ? sum / seen : 0;
    raw.push(avg);
    if (avg > peak) peak = avg;
  }
  if (peak <= 0) return raw.map(() => 0);
  return raw.map((v) => Math.max(0, Math.min(1, v / peak)));
}

let testHistogramOverride: { active: boolean; value: HistogramData | null } = { active: false, value: null };

/** 测试注入辅助：传入 undefined 清除覆盖，传入 null 或直方图对象强制覆盖。 */
export function setHistogramForTest(raw: unknown | undefined): void {
  if (raw === undefined) {
    testHistogramOverride = { active: false, value: null };
    return;
  }
  testHistogramOverride = { active: true, value: raw === null ? null : normalizeHistogram(raw) };
}

/** 同步读取当前直方图；桥缺失、返回 Promise 或抛错时返回 null。 */
export function readHistogram(): HistogramData | null {
  if (testHistogramOverride.active) return testHistogramOverride.value;
  try {
    const api = StateApi as unknown as { histogram?: () => unknown };
    if (typeof api.histogram !== "function") return null;
    const raw = api.histogram();
    if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then === "function") {
      return null;
    }
    return normalizeHistogram(raw);
  } catch {
    return null;
  }
}

/** 监听当前直方图：同步返回值立即回调，Promise（测试 stub）resolve 后回调。 */
export function watchHistogram(onValue: (h: HistogramData | null) => void): void {
  if (testHistogramOverride.active) {
    onValue(testHistogramOverride.value);
    return;
  }
  try {
    const api = StateApi as unknown as { histogram?: () => unknown };
    if (typeof api.histogram !== "function") {
      onValue(null);
      return;
    }
    const raw = api.histogram();
    if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then === "function") {
      (raw as PromiseLike<unknown>).then((v) => onValue(normalizeHistogram(v)), () => onValue(null));
      return;
    }
    onValue(normalizeHistogram(raw));
  } catch {
    onValue(null);
  }
}

type HistogramColumn = { luma: number; r: number; g: number; b: number };

function buildHistogramColumns(data: HistogramData, bucketCount: number): HistogramColumn[] {
  const luma = downsampleHistogram(data.luma, bucketCount);
  const r = downsampleHistogram(data.r, bucketCount);
  const g = downsampleHistogram(data.g, bucketCount);
  const b = downsampleHistogram(data.b, bucketCount);
  const cols: HistogramColumn[] = [];
  for (let i = 0; i < bucketCount; i++) {
    cols.push({
      luma: luma[i] ?? 0,
      r: r[i] ?? 0,
      g: g[i] ?? 0,
      b: b[i] ?? 0,
    });
  }
  return cols;
}

/** 直方图区块：空态显示提示，有数据时绘制绿/主题填充、四分格线、基线虚影与暗/亮溢出胶囊。 */
function HistogramSection(props: { data: HistogramData | null; baseline?: HistogramData | null }) {
  const cols = () => (props.data != null ? buildHistogramColumns(props.data, HISTOGRAM_BUCKETS) : []);
  const baseLuma = () => (props.baseline != null ? downsampleHistogram(props.baseline.luma, HISTOGRAM_BUCKETS) : []);
  const clipping = () => (props.data != null ? computeClippingPercent(props.data.luma) : { shadow: 0, highlight: 0 });
  return (
    <View
      testID="adjust-histogram"
      style={cardSurface({ padding: 10, gap: 6 })}
    >
      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
        <Text style={textStyle("caption", "foreground", "600")}>直方图</Text>
        <If when={props.data != null}>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
            <View
              testID="adjust-clipping-shadow"
              style={{
                paddingHorizontal: 5,
                paddingVertical: 1,
                borderRadius: RADIUS.inner,
                backgroundColor: clipping().shadow > 1 ? token("selection") : token("background"),
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: clipping().shadow > 1 ? token("pitta-info") : token("border"),
              }}
            >
              <Text style={{ fontSize: TEXT.caption, color: clipping().shadow > 1 ? token("pitta-info") : token("muted-foreground"), fontVariant: ["tabular-nums"] }}>
                {"暗 " + clipping().shadow.toFixed(1) + "%"}
              </Text>
            </View>
            <View
              testID="adjust-clipping-highlight"
              style={{
                paddingHorizontal: 5,
                paddingVertical: 1,
                borderRadius: RADIUS.inner,
                backgroundColor: clipping().highlight > 1 ? token("selection") : token("background"),
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: clipping().highlight > 1 ? token("pitta-warning") : token("border"),
              }}
            >
              <Text style={{ fontSize: TEXT.caption, color: clipping().highlight > 1 ? token("pitta-warning") : token("muted-foreground"), fontVariant: ["tabular-nums"] }}>
                {"亮 " + clipping().highlight.toFixed(1) + "%"}
              </Text>
            </View>
          </View>
        </If>
      </View>
      <If
        when={props.data != null}
        else={
          <View
            testID="adjust-histogram-empty"
            style={{
              height: HISTOGRAM_HEIGHT,
              alignItems: "center",
              justifyContent: "center",
              borderRadius: RADIUS.inner,
              borderWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("pitta-row-border"),
              backgroundColor: token("background"),
            }}
          >
            <Text style={textStyle("caption", "muted-foreground")}>暂无直方图</Text>
          </View>
        }
      >
        <View
          testID="adjust-histogram-chart"
          accessible
          accessibilityLabel="直方图"
          style={{
            position: "relative",
            height: HISTOGRAM_HEIGHT,
            flexDirection: "row",
            alignItems: "flex-end",
            gap: 1,
            paddingHorizontal: 2,
            paddingTop: 2,
            borderRadius: RADIUS.inner,
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("pitta-row-border"),
            backgroundColor: token("background"),
            overflow: "hidden",
          }}
        >
          {/* 四分参考竖线 */}
          <View accessible={false} style={{ position: "absolute", left: "25%", top: 0, bottom: 0, width: HAIRLINE, backgroundColor: token("border"), opacity: 0.65 }} />
          <View accessible={false} style={{ position: "absolute", left: "50%", top: 0, bottom: 0, width: HAIRLINE, backgroundColor: token("border"), opacity: 0.85 }} />
          <View accessible={false} style={{ position: "absolute", left: "75%", top: 0, bottom: 0, width: HAIRLINE, backgroundColor: token("border"), opacity: 0.65 }} />
          <Each of={cols()} key="index">
            {(col, index) => (
              <View
                testID={"adjust-histogram-bar-" + String(index())}
                accessible={false}
                style={{
                  flex: 1,
                  minWidth: 0,
                  height: HISTOGRAM_HEIGHT - 2,
                  position: "relative",
                }}
              >
                <If when={baseLuma().length > 0}>
                  <View
                    accessible={false}
                    style={{
                      position: "absolute",
                      left: 0,
                      right: 0,
                      bottom: 0,
                      height: Math.round((baseLuma()[index()] ?? 0) * (HISTOGRAM_HEIGHT - 4)),
                      backgroundColor: token("muted-foreground"),
                      opacity: 0.22,
                    }}
                  />
                </If>
                <View
                  accessible={false}
                  style={{
                    position: "absolute",
                    left: 0,
                    right: 0,
                    bottom: 0,
                    height: Math.round(col().r * (HISTOGRAM_HEIGHT - 4)),
                    backgroundColor: token("chart-5"),
                    opacity: 0.28,
                  }}
                />
                <View
                  accessible={false}
                  style={{
                    position: "absolute",
                    left: 0,
                    right: 0,
                    bottom: 0,
                    height: Math.round(col().b * (HISTOGRAM_HEIGHT - 4)),
                    backgroundColor: token("chart-3"),
                    opacity: 0.28,
                  }}
                />
                <View
                  accessible={false}
                  style={{
                    position: "absolute",
                    left: 0,
                    right: 0,
                    bottom: 0,
                    height: Math.round(col().g * (HISTOGRAM_HEIGHT - 4)),
                    backgroundColor: token("pitta-success"),
                    opacity: 0.42,
                  }}
                />
                <View
                  accessible={false}
                  style={{
                    position: "absolute",
                    left: 0,
                    right: 0,
                    bottom: 0,
                    height: Math.round(col().luma * (HISTOGRAM_HEIGHT - 4)),
                    backgroundColor: token("primary"),
                    opacity: 0.65,
                  }}
                />
              </View>
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}

function sameAdjust(a: AdjustValues, b: AdjustValues): boolean {
  for (const spec of ADJUST_FIELDS) {
    if (a[spec.field] !== b[spec.field]) return false;
  }
  return true;
}

function sameBins(a: number[], b: number[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

function sameHistogram(a: HistogramData | null, b: HistogramData | null): boolean {
  if (a === b) return true;
  if (a == null || b == null) return false;
  return sameBins(a.luma, b.luma) && sameBins(a.r, b.r) && sameBins(a.g, b.g) && sameBins(a.b, b.b);
}

/** 读取当前选中照片的身份键，用于对直方图与调整值请求去重。 */
function readSelectionKey(selected: number): string {
  if (selected <= 0) return "none";
  try {
    const api = StateApi as unknown as { selectionInfo?: () => unknown };
    if (typeof api.selectionInfo !== "function") return String(selected) + ":unknown";
    const raw = api.selectionInfo();
    if (raw == null || typeof raw !== "object" || typeof (raw as { then?: unknown }).then === "function") {
      return String(selected) + ":unknown";
    }
    const rec = raw as { index?: unknown; path?: unknown };
    const idx = typeof rec.index === "number" && Number.isFinite(rec.index) ? String(rec.index) : "";
    const path = typeof rec.path === "string" ? rec.path : "";
    return String(selected) + ":" + idx + ":" + path;
  } catch {
    return String(selected) + ":unknown";
  }
}

/** 仅在面板激活时挂载的调整面板主体：非激活时完全不订阅、不请求直方图、不挂载 240 个柱节点。 */
function AdjustPanelActive(props: { snapshot: Snapshot; histogram?: HistogramData | null }) {
  let alive = true;
  const initialBus = readBusSnapshot();
  const initialSelected = initialBus != null ? initialBus.selected : props.snapshot.selected;

  // 首次读取 StateApi.adjust()：同步值直接作初始值，异步 Promise（测试 stub）落回信号。
  let pendingAsyncAdjust: PromiseLike<unknown> | null = null;
  let initAdjust: AdjustValues = { ...DEFAULT_ADJUST };
  let initMeta: AdjustMeta = { hasClipboard: false, hasPrevious: false };
  let initCrop: AdjustCropState = { ...DEFAULT_CROP };
  try {
    const api = StateApi as unknown as { adjust?: () => unknown };
    if (typeof api.adjust === "function") {
      const raw = api.adjust();
      if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then === "function") {
        pendingAsyncAdjust = raw as PromiseLike<unknown>;
      } else {
        initAdjust = normalizeAdjust(raw);
        initMeta = normalizeAdjustMeta(raw);
        initCrop = normalizeAdjustCrop(raw);
      }
    }
  } catch {
    // 桥错误：回落全 0
  }
  const values = signal<AdjustValues>(initAdjust);
  const adjustMeta = signal<AdjustMeta>(initMeta);
  const cropState = signal<AdjustCropState>(initCrop);
  const selectedAspect = signal<string>("original");
  const customRatioW = signal<string>("3");
  const customRatioH = signal<string>("2");
  const presetName = signal<string>("");
  const shellExtras = signal<AdjustShellExtras>(readAdjustShellExtras());
  const photoDims = signal<{ width: number; height: number } | null>(readPrimaryDimensions());
  const selectionMediaKind = signal<"image" | "video" | "audio" | "other">(readSelectionMediaKind());
  if (pendingAsyncAdjust != null) {
    pendingAsyncAdjust.then(
      (v) => {
        if (!alive) return;
        const next = normalizeAdjust(v);
        if (!sameAdjust(values(), next)) values.set(next);
        const nextMeta = normalizeAdjustMeta(v);
        if (nextMeta.hasClipboard !== adjustMeta().hasClipboard || nextMeta.hasPrevious !== adjustMeta().hasPrevious) {
          adjustMeta.set(nextMeta);
        }
        cropState.set(normalizeAdjustCrop(v));
      },
      () => {},
    );
  }

  // 首次读取直方图：仅在有选中照片时读取；异步 Promise stub 到达后更新信号。
  let pendingAsyncHistogram: PromiseLike<unknown> | null = null;
  let initHist: HistogramData | null = null;
  if (props.histogram !== undefined) {
    initHist = props.histogram;
  } else if (initialSelected > 0) {
    if (testHistogramOverride.active) {
      initHist = testHistogramOverride.value;
    } else {
      try {
        const api = StateApi as unknown as { histogram?: () => unknown };
        if (typeof api.histogram === "function") {
          const raw = api.histogram();
          if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then === "function") {
            pendingAsyncHistogram = raw as PromiseLike<unknown>;
          } else {
            initHist = normalizeHistogram(raw);
          }
        }
      } catch {
        // 桥错误：保持 null
      }
    }
  }
  const histogram = signal<HistogramData | null>(initHist);
  const baselineHist = signal<HistogramData | null>(
    initHist != null && sameAdjust(initAdjust, DEFAULT_ADJUST) ? initHist : null,
  );
  if (pendingAsyncHistogram != null) {
    pendingAsyncHistogram.then(
      (v) => {
        if (!alive) return;
        const next = normalizeHistogram(v);
        if (!sameHistogram(histogram(), next)) histogram.set(next);
        if (next != null && baselineHist() == null && sameAdjust(values(), DEFAULT_ADJUST)) {
          baselineHist.set(next);
        }
      },
      () => {
        if (alive && histogram() !== null) histogram.set(null);
      },
    );
  }

  // 正在去抖、尚未提交的拖动值：只保存在界面侧，不进入 StateApi。
  const local = signal<Partial<AdjustValues>>({});
  const debouncer = createAdjustDebouncer((p) => {
    dispatchAdjust({ kind: "SetAdjustField", field: p.field, raw: p.raw });
  });
  // 面板失活或销毁时刷盘待提交编辑，避免丢失最后一次拖动
  let histRetryTimer: ReturnType<typeof setTimeout> | null = null;
  const clearHistRetry = () => {
    if (histRetryTimer != null) {
      clearTimeout(histRetryTimer);
      histRetryTimer = null;
    }
  };
  const scheduleHistRetry = () => {
    clearHistRetry();
    if (props.histogram !== undefined || !alive) return;
    histRetryTimer = setTimeout(() => {
      histRetryTimer = null;
      if (!alive || histogram() !== null) return;
      watchHistogram((h) => {
        if (!alive || h == null) return;
        if (!sameHistogram(histogram(), h)) histogram.set(h);
        if (baselineHist() == null && sameAdjust(values(), DEFAULT_ADJUST)) {
          baselineHist.set(h);
        }
      });
    }, 120);
  };
  if (props.histogram === undefined && initialSelected > 0 && initHist == null && pendingAsyncHistogram == null) {
    scheduleHistRetry();
  }
  cleanup(() => {
    alive = false;
    clearHistRetry();
    debouncer.flushAll();
  });

  // 直方图与调整值去重键：(selectedCount, selectedIndex/path, previewRevision)。
  let previewRev = 0;
  let lastSelKey = readSelectionKey(initialSelected);
  let lastHistKey = initialSelected > 0 ? lastSelKey + "|p:" + String(previewRev) : "none";

  // 仅订阅与调整/直方图相关的域，复用共享状态总线，零冗余 StateApi.shell() 读取。
  effect(() => {
    const stop = subscribeStateBus(
      (ev, snap) => {
        if (!alive) return;
        const isPreview = Array.isArray(ev.domains) && ev.domains.includes("preview");
        if (isPreview) previewRev += 1;
        const nextSel = snap.selected;
        const nextSelKey = readSelectionKey(nextSel);
        const selChanged = nextSelKey !== lastSelKey;
        lastSelKey = nextSelKey;

        if (nextSel <= 0) {
          debouncer.flushAll();
          if (Object.keys(local()).length > 0) local.set({});
          if (props.histogram === undefined && histogram() !== null) histogram.set(null);
          baselineHist.set(null);
          photoDims.set(null);
          selectionMediaKind.set("image");
          lastHistKey = "none";
          if (selChanged || isPreview) {
            watchAdjust(
              (v) => {
                if (!alive) return;
                if (!sameAdjust(values(), v)) values.set(v);
              },
              (m) => {
                if (!alive) return;
                adjustMeta.set(m);
              },
            );
          }
          return;
        }

        if (selChanged) {
          // 快速切图前先刷盘旧照片的待提交编辑，绝不静默丢弃
          debouncer.flushAll();
          if (Object.keys(local()).length > 0) local.set({});
          baselineHist.set(null);
          photoDims.set(readPrimaryDimensions());
          selectionMediaKind.set(readSelectionMediaKind());
        }

        if (selChanged || isPreview) {
          shellExtras.set(readAdjustShellExtras());
          watchAdjust(
            (v) => {
              if (!alive) return;
              if (!sameAdjust(values(), v)) values.set(v);
              try {
                const api = StateApi as unknown as { adjust?: () => unknown };
                if (typeof api.adjust === "function") {
                  const raw = api.adjust();
                  if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then !== "function") {
                    cropState.set(normalizeAdjustCrop(raw));
                  }
                }
              } catch {
                // 忽略
              }
              if (isPreview && Object.keys(local()).length > 0) {
                const cur = local();
                let pruned: Partial<AdjustValues> | null = null;
                for (const spec of ADJUST_FIELDS) {
                  if (cur[spec.field] !== undefined && !debouncer.hasPending(spec.field)) {
                    if (pruned == null) pruned = { ...cur };
                    delete pruned[spec.field];
                  }
                }
                if (pruned != null) local.set(pruned);
              }
            },
            (m) => {
              if (!alive) return;
              adjustMeta.set(m);
            },
          );
        }

        if (props.histogram !== undefined) {
          if (!sameHistogram(histogram(), props.histogram)) histogram.set(props.histogram);
        } else {
          const nextHistKey = nextSelKey + "|p:" + String(previewRev);
          if (nextHistKey !== lastHistKey || histogram() === null) {
            lastHistKey = nextHistKey;
            watchHistogram((h) => {
              if (!alive) return;
              if (!sameHistogram(histogram(), h)) histogram.set(h);
              if (h != null) {
                clearHistRetry();
                if (baselineHist() == null && sameAdjust(values(), DEFAULT_ADJUST)) {
                  baselineHist.set(h);
                }
              } else {
                scheduleHistRetry();
              }
            });
          }
        }
      },
      { domains: ["selection", "preview", "library", "config", "tasks"] },
    );
    return stop ?? undefined;
  });

  // 选中数直接派生自共享总线快照（无事件时回落 props.snapshot，兼容独立测试入口 adjust-entry.tsx）。
  const selectedCount = (): number => {
    const fromBus = readBusSnapshot();
    return fromBus != null ? fromBus.selected : props.snapshot.selected;
  };

  // 显示值：未提交的拖动值优先，否则取 StateApi 的值。两路值必须都读取，nsh 才能在这两路变化时刷新。
  const shown = (field: AdjustField): number => {
    const pend = local()[field];
    const base = values()[field];
    return pend !== undefined ? pend : base;
  };
  const disabled = () => selectedCount() <= 0;
  const isUnsupportedMedia = () => selectionMediaKind() === "video" || selectionMediaKind() === "audio";
  const applyCustomAspect = () => {
    const rw = Number(customRatioW().trim());
    const rh = Number(customRatioH().trim());
    if (!Number.isFinite(rw) || !Number.isFinite(rh) || rw <= 0 || rh <= 0) return;
    const dims = photoDims() ?? { width: 4000, height: 3000 };
    const rect = computeAspectCropRect(rw / rh, dims.width, dims.height, cropState().quarterTurns);
    cropState.set({ ...cropState(), ...rect });
    dispatchAdjust({ kind: "SetCropRect", ...rect });
  };
  const onSlide = (spec: AdjustFieldSpec, raw: number) => {
    const v = Number.isFinite(raw) ? raw : spec.neutral;
    local.set({ ...local(), [spec.field]: v });
    debouncer.push(spec.field, v);
  };
  const onResetField = (spec: AdjustFieldSpec) => {
    debouncer.cancel(spec.field);
    local.set({ ...local(), [spec.field]: spec.neutral });
    dispatchAdjust({ kind: "ResetAdjustField", field: spec.field });
  };
  const onResetAll = () => {
    debouncer.cancelAll();
    const next: Partial<AdjustValues> = {};
    for (const s of ADJUST_FIELDS) next[s.field] = s.neutral;
    local.set(next);
    dispatchAdjust({ kind: "ResetAllAdjustments" });
  };
  const lastLabelClick = new Map<string, number>();
  const onLabelPress = (spec: AdjustFieldSpec) => {
    const now = Date.now();
    const prev = lastLabelClick.get(spec.field) ?? 0;
    lastLabelClick.set(spec.field, now);
    if (now - prev <= 350 && shown(spec.field) !== spec.neutral) {
      onResetField(spec);
    }
  };
  let lastAngleClick = 0;
  const onAngleLabelPress = () => {
    const now = Date.now();
    const prev = lastAngleClick;
    lastAngleClick = now;
    if (now - prev <= 350) {
      cropState.set({ ...cropState(), rotation: 0 });
      dispatchAdjust({ kind: "SetCropRotation", angle: 0 });
    }
  };
  const onSelectAspect = (preset: AspectPreset) => {
    selectedAspect.set(preset.id);
    if (preset.ratio === null || preset.ratio === -2) return;
    const dims = photoDims() ?? { width: 4000, height: 3000 };
    const rect = computeAspectCropRect(preset.ratio, dims.width, dims.height, cropState().quarterTurns);
    cropState.set({ ...cropState(), ...rect });
    dispatchAdjust({ kind: "SetCropRect", ...rect });
  };
  const cropOutputLabel = () => {
    const dims = photoDims();
    if (dims == null) return null;
    const c = cropState();
    const swapped = (c.quarterTurns & 1) === 1;
    const ow = swapped ? dims.height : dims.width;
    const oh = swapped ? dims.width : dims.height;
    return String(Math.round(ow * c.w)) + " × " + String(Math.round(oh * c.h)) + " px";
  };

  return (
    <View style={{ flex: 1, minHeight: 0, flexDirection: "column", backgroundColor: token("background") }}>
      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "flex-end", gap: 8, paddingHorizontal: 10, paddingVertical: 6, borderBottomWidth: HAIRLINE, borderStyle: "solid", borderColor: token("border") }}>
        <Button testID="adjust-reset-all" label="全部重置" variant="ghost" size="sm" disabled={disabled() || isUnsupportedMedia() || !ADJUST_FIELDS.some((s) => shown(s.field) !== s.neutral)} onPress={onResetAll} />
      </View>
      <If
        when={!disabled()}
        else={
          <View style={{ paddingHorizontal: 8, paddingVertical: 12, gap: 10 }}>
            <EmptyState testID="adjust-empty" icon="sliders" title={ADJUST_EMPTY_HINT} />
            <AdjustDenoiseJumpCard />
          </View>
        }
      >
        <If
          when={!isUnsupportedMedia()}
          else={
            <View style={{ paddingHorizontal: 12, paddingVertical: 12 }}>
              <EmptyState
                testID="adjust-unsupported-media"
                icon="sliders"
                title={selectionMediaKind() === "video" ? "视频不支持调色与裁切" : "音频不支持调色与裁切"}
              />
            </View>
          }
        >
        <Scroll testID="adjust-scroll" style={{ flex: 1, minHeight: 0, flexDirection: "column" }} contentStyle={{ flexDirection: "column", gap: 8, padding: 8 }}>
          <HistogramSection data={histogram()} baseline={baselineHist()} />
          <View testID="adjust-presets" style={cardSurface({ padding: 10, gap: 6 })}>
            <Text style={textStyle("caption", "foreground", "600")}>{"调色预设"}</Text>
            <If when={shellExtras().presets.length > 0}>
              <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
                <Each of={shellExtras().presets} key={(p) => p.name}>
                  {(p) => (
                    <View
                      style={{
                        flexDirection: "row",
                        alignItems: "center",
                        gap: 2,
                        borderRadius: RADIUS.inner,
                        borderWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: token("border"),
                        backgroundColor: token("background"),
                        paddingLeft: 6,
                        paddingRight: 2,
                        height: 22,
                      }}
                    >
                      <View
                        testID={"adjust-preset-apply-" + p().name}
                        accessible
                        role="button"
                        accessibilityLabel={"应用预设 " + p().name}
                        onPress={() => {
                          dispatchAdjust({ kind: "ApplyAdjustPreset", name: p().name });
                          watchAdjust((v) => { if (alive) values.set(v); });
                        }}
                        style={{ justifyContent: "center" }}
                      >
                        <Text style={textStyle("caption", "foreground")}>{p().name}</Text>
                      </View>
                      <View
                        testID={"adjust-preset-delete-" + p().name}
                        accessible
                        role="button"
                        accessibilityLabel={"删除预设 " + p().name}
                        onPress={() => {
                          dispatchAdjust({ kind: "DeleteAdjustPreset", name: p().name });
                          shellExtras.set(readAdjustShellExtras());
                        }}
                        style={{ width: 16, height: 16, alignItems: "center", justifyContent: "center" }}
                      >
                        <Text style={textStyle("caption", "muted-foreground")}>{"×"}</Text>
                      </View>
                    </View>
                  )}
                </Each>
              </View>
            </If>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
              <View style={{ flex: 1, minWidth: 0 }}>
                <Input
                  testID="adjust-preset-name"
                  value={presetName()}
                  placeholder="预设名"
                  accessibilityLabel="调色预设名"
                  autoCorrect={false}
                  onChange={(e) => presetName.set(e.value)}
                  style={{ height: 24 }}
                  inputStyle={{ fontSize: TEXT.caption, color: token("foreground") }}
                />
              </View>
              <Button
                testID="adjust-preset-save"
                label="保存"
                variant="secondary"
                size="sm"
                disabled={presetName().trim().length === 0}
                onPress={() => {
                  const name = presetName().trim();
                  if (!name) return;
                  dispatchAdjust({ kind: "SaveAdjustPreset", name });
                  presetName.set("");
                  shellExtras.set(readAdjustShellExtras());
                }}
              />
            </View>
          </View>
          <AdjustDenoiseJumpCard />
          <View
            testID="adjust-reuse-bar"
            style={cardSurface({ padding: 10, gap: 6 })}
          >
            <Text style={textStyle("caption", "foreground", "600")}>{"复用与批量"}</Text>
            <View style={{ flexDirection: "row", gap: 4 }}>
              <Button
                testID="adjust-copy"
                label="复制"
                variant="secondary"
                size="sm"
                disabled={disabled()}
                onPress={() => {
                  dispatchAdjust({ kind: "CopyAdjustments" });
                  watchAdjust(() => {}, (m) => { if (alive) adjustMeta.set(m); });
                }}
              />
              <Button
                testID="adjust-paste"
                label="粘贴"
                variant="secondary"
                size="sm"
                disabled={disabled() || !adjustMeta().hasClipboard}
                onPress={() => dispatchAdjust({ kind: "PasteAdjustments" })}
              />
              <Button
                testID="adjust-reuse-previous"
                label="沿用前张"
                variant="secondary"
                size="sm"
                disabled={disabled() || !adjustMeta().hasPrevious}
                onPress={() => dispatchAdjust({ kind: "ReusePreviousAdjustments" })}
              />
            </View>
            <If when={selectedCount() > 1}>
              {() => (
                <Button
                  testID="adjust-apply-selection"
                  label={"套用到选中 " + String(selectedCount()) + " 张"}
                  variant="secondary"
                  size="sm"
                  block
                  onPress={() => dispatchAdjust({ kind: "ApplyAdjustmentsToSelection" })}
                />
              )}
            </If>
          </View>
          <View
            testID="adjust-crop-bar"
            style={cardSurface({ padding: 10, gap: 6 })}
          >
            <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 4 }}>
              <Text style={textStyle("caption", "foreground", "600")}>{"裁切与拉直"}</Text>
              <If when={cropOutputLabel() != null}>
                <Text testID="adjust-crop-readout" style={{ fontSize: TEXT.caption, color: token("muted-foreground"), fontVariant: ["tabular-nums"] }}>
                  {cropOutputLabel()!}
                </Text>
              </If>
            </View>
            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
              <Button
                testID="adjust-crop-enter"
                label="裁切 (R)"
                variant="secondary"
                size="sm"
                disabled={disabled()}
                onPress={() => dispatchAdjust({ kind: "EnterCropMode" })}
              />
              <Button
                testID="adjust-crop-lock"
                label="锁定"
                variant="secondary"
                size="sm"
                disabled={disabled()}
                onPress={() => dispatchAdjust({ kind: "ToggleCropAspectLock" })}
              />
              <Button
                testID="adjust-crop-guide"
                label="三分线"
                variant="secondary"
                size="sm"
                disabled={disabled()}
                onPress={() => dispatchAdjust({ kind: "CycleCropGuide" })}
              />
              <Button
                testID="adjust-crop-reset"
                label="重置"
                variant="ghost"
                size="sm"
                disabled={disabled()}
                onPress={() => {
                  selectedAspect.set("original");
                  cropState.set({ ...DEFAULT_CROP });
                  dispatchAdjust({ kind: "ResetCrop" });
                }}
              />
            </View>
            <View testID="adjust-aspect-pills" style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
              <Each of={ASPECT_PRESETS} key={(p) => p.id}>
                {(p) => {
                  const active = () => selectedAspect() === p().id;
                  return (
                    <View
                      testID={"adjust-aspect-" + p().id}
                      accessible
                      role="button"
                      focusable
                      accessibilityLabel={"比例 " + p().label}
                      accessibilityState={{ selected: active() }}
                      onPress={() => onSelectAspect(p())}
                      style={{
                        height: 22,
                        paddingHorizontal: 6,
                        alignItems: "center",
                        justifyContent: "center",
                        borderRadius: RADIUS.inner,
                        backgroundColor: active() ? token("selection") : token("pitta-button"),
                        borderWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: active() ? token("primary") : token("border"),
                      }}
                      hoverStyle={{ backgroundColor: active() ? token("selection") : token("accent") }}
                    >
                      <Text style={{ fontSize: TEXT.caption, fontWeight: active() ? "600" : "400", color: active() ? token("primary") : token("foreground") }}>
                        {p().label}
                      </Text>
                    </View>
                  );
                }}
              </Each>
            </View>
            <If when={selectedAspect() === "custom"}>
              <View testID="adjust-custom-aspect" style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                <View style={{ width: 48 }}>
                  <Input
                    testID="adjust-custom-ratio-w"
                    value={customRatioW()}
                    placeholder="宽"
                    accessibilityLabel="自定义比例宽"
                    autoCapitalize="none"
                    autoCorrect={false}
                    onChange={(e) => customRatioW.set(e.value)}
                    style={{ height: 24 }}
                    inputStyle={{ fontSize: TEXT.caption, color: token("foreground") }}
                  />
                </View>
                <Text style={textStyle("caption", "muted-foreground")}>{":"}</Text>
                <View style={{ width: 48 }}>
                  <Input
                    testID="adjust-custom-ratio-h"
                    value={customRatioH()}
                    placeholder="高"
                    accessibilityLabel="自定义比例高"
                    autoCapitalize="none"
                    autoCorrect={false}
                    onChange={(e) => customRatioH.set(e.value)}
                    style={{ height: 24 }}
                    inputStyle={{ fontSize: TEXT.caption, color: token("foreground") }}
                  />
                </View>
                <Button
                  testID="adjust-custom-aspect-apply"
                  label="应用"
                  variant="secondary"
                  size="sm"
                  disabled={disabled()}
                  onPress={applyCustomAspect}
                />
              </View>
            </If>
            <View style={{ flexDirection: "column", gap: 2 }}>
              <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                <View onPress={onAngleLabelPress} tooltip={<Hint label="双击角度归零" />}>
                  <Text style={textStyle("caption", "foreground")}>{"角度"}</Text>
                </View>
                <Text testID="adjust-crop-angle-value" style={{ fontSize: TEXT.caption, color: cropState().rotation !== 0 ? token("primary") : token("muted-foreground"), fontVariant: ["tabular-nums"] }}>
                  {(cropState().rotation > 0 ? "+" : "") + cropState().rotation.toFixed(1) + "°"}
                </Text>
              </View>
              <Slider
                testID="adjust-crop-angle"
                value={cropState().rotation}
                min={-45}
                max={45}
                step={0.5}
                disabled={disabled()}
                accessibilityLabel="角度"
                onChange={(e) => {
                  const angle = typeof e.value === "number" ? e.value : e.value[0];
                  const nextAngle = Number.isFinite(angle) ? Math.max(-45, Math.min(45, angle)) : 0;
                  cropState.set({ ...cropState(), rotation: nextAngle });
                  dispatchAdjust({ kind: "SetCropRotation", angle: nextAngle });
                }}
              />
            </View>
            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
              <Button
                testID="adjust-rotate-ccw"
                label="左旋"
                variant="secondary"
                size="sm"
                disabled={disabled()}
                onPress={() => dispatchAdjust({ kind: "Rotate90Ccw" })}
              />
              <Button
                testID="adjust-rotate-cw"
                label="右旋"
                variant="secondary"
                size="sm"
                disabled={disabled()}
                onPress={() => dispatchAdjust({ kind: "Rotate90Cw" })}
              />
              <Button
                testID="adjust-flip-h"
                label="水平翻转"
                variant="secondary"
                size="sm"
                disabled={disabled()}
                onPress={() => dispatchAdjust({ kind: "FlipHorizontal" })}
              />
              <Button
                testID="adjust-flip-v"
                label="垂直翻转"
                variant="secondary"
                size="sm"
                disabled={disabled()}
                onPress={() => dispatchAdjust({ kind: "FlipVertical" })}
              />
              <Button
                testID="adjust-flip-orientation"
                label="翻转方向 (X)"
                variant="secondary"
                size="sm"
                disabled={disabled()}
                onPress={() => dispatchAdjust({ kind: "FlipCropOrientation" })}
              />
            </View>
          </View>
          <View testID="adjust-fields" style={{ flexDirection: "column", gap: 8 }}>
            <Each of={ADJUST_GROUPS} key={(g) => g.id}>
              {(g) => (
                <View testID={"adjust-group-" + g().id} style={cardSurface({ padding: 10, gap: 6 })}>
                  <Text style={textStyle("caption", "foreground", "600")}>{g().title}</Text>
                  <Each of={g().fields} key={(s) => s.field}>
                    {(s) => {
                      // Each 的回调只按行执行一次：所有随信号变化的值都在 JSX 里直接读 shown()，不先存进局部常量。
                      const spec = s();
                      return (
                        <View testID={"adjust-row-" + spec.field} style={{ flexDirection: "column", gap: 2, paddingVertical: 2, minHeight: CONTROLS.rowHeight }}>
                          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                            <View onPress={() => onLabelPress(spec)} tooltip={<Hint label="双击重置" />}>
                              <Text style={textStyle("label", "foreground")}>{spec.label}</Text>
                            </View>
                            <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
                              <Text testID={"adjust-value-" + spec.field} style={{ fontSize: TEXT.caption, color: shown(spec.field) !== spec.neutral ? token("primary") : token("muted-foreground"), fontVariant: ["tabular-nums"] }}>
                                {spec.format(shown(spec.field))}
                              </Text>
                              <View
                                testID={"adjust-reset-" + spec.field}
                                accessible
                                role="button"
                                accessibilityLabel={"重置" + spec.label}
                                accessibilityState={{ disabled: shown(spec.field) === spec.neutral }}
                                disabled={shown(spec.field) === spec.neutral}
                                focusable={shown(spec.field) !== spec.neutral}
                                onPress={() => onResetField(spec)}
                                style={{ paddingHorizontal: 6, height: 20, alignItems: "center", justifyContent: "center", borderRadius: RADIUS.inner, opacity: shown(spec.field) !== spec.neutral ? 1 : 0.4 }}
                                hoverStyle={{ backgroundColor: token("accent") }}
                                activeStyle={{ backgroundColor: token("pitta-button-active") }}
                              >
                                <Text style={{ fontSize: TEXT.caption, color: token("primary") }}>重置</Text>
                              </View>
                            </View>
                          </View>
                          <Slider
                            testID={"adjust-slider-" + spec.field}
                            value={shown(spec.field)}
                            min={spec.min}
                            max={spec.max}
                            step={spec.step}
                            disabled={disabled()}
                            accessibilityLabel={spec.label}
                            onChange={(e) => onSlide(spec, typeof e.value === "number" ? e.value : e.value[0])}
                          />
                        </View>
                      );
                    }}
                  </Each>
                </View>
              )}
            </Each>
          </View>
        </Scroll>
        </If>
      </If>
    </View>
  );
}

/** 右栏调整面板：默认激活（兼容独立测试入口），在壳体内由 active() 门控隐藏零开销。 */
export function AdjustPanel(props: { snapshot: Snapshot; histogram?: HistogramData | null; active?: () => boolean }) {
  const isActive = () => (props.active ? props.active() : true);
  return (
    <View testID="panel-adjust" style={{ flex: 1, minHeight: 0, flexDirection: "column" }}>
      <If when={isActive()}>
        {() => <AdjustPanelActive snapshot={props.snapshot} histogram={props.histogram} />}
      </If>
    </View>
  );
}
