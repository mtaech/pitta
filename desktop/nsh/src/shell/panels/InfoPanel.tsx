// 右栏信息面板（极简暗房风格，对齐 GPUI right_panel/info.rs）：
// 多选汇总条、EXIF 2x2 曝光四格与可折叠详情、文件概览、快捷标记、扩展检查器节、内置物种摘要、画质评估与关键词标签。
import { effect, Scroll, signal, Text, token, View } from "nsh";
import { Input } from "nsh-longbridge";
import { PluginApi, StateApi } from "pitta-native";
import { Button, EmptyState, Hint, Icon } from "../../kit";
import { cardShadow, HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { registeredPanelsByKind, type RegisteredPanel } from "../plugins/hostApi";
import { cardSurface, shellFocus, textStyle } from "../style";
import type { Snapshot } from "../state";
import { readBusSnapshot, subscribeStateBus, type StateEventSummary } from "../stateBus";
import { dispatchState } from "../zones/commands";

const QUICK_KEYWORD_CHIPS: readonly string[] = ["飞版", "呆版", "觅食", "水倒影"];

type ModelReadiness = {
  summary: string;
  ready: boolean;
};

function readModelReadiness(): ModelReadiness {
  try {
    const api = PluginApi as unknown as { recognitionState?: () => unknown };
    if (typeof api.recognitionState !== "function") {
      return { summary: "无本地模型", ready: false };
    }
    const raw = api.recognitionState();
    if (raw == null || typeof raw !== "object") {
      return { summary: "无本地模型", ready: false };
    }
    const rec = raw as Record<string, unknown>;
    const modelSummary = typeof rec.modelSummary === "string" && rec.modelSummary.trim().length > 0 ? rec.modelSummary.trim() : null;
    const modelsInstalled = rec.modelsInstalled === true;
    const modelsLoaded = rec.modelsLoaded === true;
    const providers = Array.isArray(rec.providers) ? rec.providers.length : 0;
    if (modelSummary != null) return { summary: modelSummary, ready: true };
    if (modelsLoaded) return { summary: "识别模型已加载", ready: true };
    if (modelsInstalled) return { summary: "识别模型已就绪", ready: true };
    if (providers > 0) return { summary: "识别插件就绪（" + String(providers) + " 项）", ready: true };
  } catch {
    // 忽略
  }
  return { summary: "无本地模型", ready: false };
}

function readShowBbox(): boolean {
  const bus = readBusSnapshot();
  if (typeof bus?.showBbox === "boolean") return bus.showBbox;
  try {
    const api = StateApi as unknown as { shell?: () => unknown };
    const raw = typeof api.shell === "function" ? api.shell() : null;
    if (raw != null && typeof raw === "object" && typeof (raw as Record<string, unknown>).showBbox === "boolean") {
      return (raw as Record<string, unknown>).showBbox === true;
    }
  } catch {
    // 忽略
  }
  return true;
}

function openExternalMedia(path: string): void {
  try {
    const api = PluginApi as unknown as { openExternal?: (p: string) => unknown };
    if (typeof api.openExternal === "function") {
      api.openExternal(path);
      return;
    }
  } catch {
    // 忽略
  }
  dispatchState({ kind: "OpenExternal", path });
}

/** 对焦点归一化坐标与形态。 */
export type FocusPointInfo = {
  x: number;
  y: number;
  shape: "point" | "circle" | "rectangle";
};

/** 多选汇总统计。 */
export type SelectionSummary = {
  count: number;
  picks: number;
  rejects: number;
  unflagged: number;
  totalBytes: number;
};

/** 选中照片的完整信息：StateApi.selectionInfo() 的返回形状。 */
export type SelectionInfo = {
  index: number;
  name: string;
  path: string;
  size: number | null;
  rating: number;
  flag: string | null;
  colorLabel: string;
  isVideo: boolean;
  mediaKind?: "image" | "video" | "audio" | "other";
  width?: number | null;
  height?: number | null;
  format?: string | null;
  camera?: string | null;
  lens?: string | null;
  focalLength?: string | null;
  aperture?: string | null;
  shutter?: string | null;
  iso?: string | null;
  dateTaken?: string | null;
  gpsLat?: number | null;
  gpsLng?: number | null;
  focusPoint?: FocusPointInfo | null;
  qualityScore?: number | null;
  subjectSharpness?: number | null;
  headSharpness?: number | null;
  aestheticScore?: number | null;
  selectedCount?: number;
  selectionSummary?: SelectionSummary | null;
  taxonName?: string | null;
  latinName?: string | null;
  recognitionStatus?: string | null;
  hasAdjustments?: boolean;
  keywords?: string[];
};

const FLAG_LABELS: Record<string, string> = { pick: "入选", reject: "淘汰" };
const COLOR_LABELS: Record<string, string> = {
  none: "无",
  red: "红",
  yellow: "黄",
  green: "绿",
  blue: "蓝",
  purple: "紫",
};

const COLOR_SWATCHES: readonly { id: string; label: string; tokenName: string | null }[] = [
  { id: "red", label: "红", tokenName: "color-label-red" },
  { id: "yellow", label: "黄", tokenName: "color-label-yellow" },
  { id: "green", label: "绿", tokenName: "color-label-green" },
  { id: "blue", label: "蓝", tokenName: "color-label-blue" },
  { id: "purple", label: "紫", tokenName: "color-label-purple" },
  { id: "none", label: "无", tokenName: null },
];

const FLAG_OPTIONS: readonly { value: "pick" | "reject" | "none"; label: string }[] = [
  { value: "pick", label: "入选" },
  { value: "reject", label: "淘汰" },
  { value: "none", label: "无" },
];

const RATING_VALUES: readonly number[] = [1, 2, 3, 4, 5];

const STATUS_LABELS: Record<string, string> = {
  pending: "待识别",
  running: "识别中",
  done: "已识别",
  recognized: "已识别",
  review: "待校核",
  needs_review: "待复核",
  verified: "已核验",
  confirmed: "已确认",
  unrecognized: "未识别",
  failed: "识别失败",
  error: "识别失败",
};

const MEDIA_KIND_LABELS: Record<string, string> = {
  video: "视频",
  audio: "音频",
  other: "媒体",
};

function optStr(v: unknown): string | null {
  if (typeof v !== "string") return null;
  const trimmed = v.trim();
  return trimmed.length > 0 ? trimmed : null;
}

function optNum(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) ? v : null;
}

function optScalarStr(v: unknown): string | null {
  if (typeof v === "string") {
    const trimmed = v.trim();
    return trimmed.length > 0 ? trimmed : null;
  }
  if (typeof v === "number" && Number.isFinite(v)) return String(v);
  return null;
}

function normalizeKeywords(raw: unknown): string[] {
  if (!Array.isArray(raw)) return [];
  const out: string[] = [];
  for (const item of raw) {
    const s = optStr(item);
    if (s != null) out.push(s);
  }
  return out;
}

function normalizeMediaKind(raw: unknown, isVideo: boolean): "image" | "video" | "audio" | "other" {
  if (raw === "image" || raw === "video" || raw === "audio" || raw === "other") return raw;
  return isVideo ? "video" : "image";
}

function normalizeFocusPoint(raw: unknown): FocusPointInfo | null {
  if (raw == null || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const x = optNum(obj.x);
  const y = optNum(obj.y);
  if (x == null || y == null) return null;
  const shape = obj.shape === "circle" || obj.shape === "rectangle" ? obj.shape : "point";
  return { x, y, shape };
}

function normalizeSelectionSummary(raw: unknown): SelectionSummary | null {
  if (raw == null || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const count = optNum(obj.count);
  if (count == null || count <= 1) return null;
  return {
    count: Math.floor(count),
    picks: Math.max(0, Math.floor(optNum(obj.picks) ?? 0)),
    rejects: Math.max(0, Math.floor(optNum(obj.rejects) ?? 0)),
    unflagged: Math.max(0, Math.floor(optNum(obj.unflagged) ?? 0)),
    totalBytes: Math.max(0, optNum(obj.totalBytes) ?? 0),
  };
}

/** 把 StateApi.selectionInfo() 的原始值规范化为 SelectionInfo；没有选中时返回 null。 */
export function normalizeSelectionInfo(raw: unknown): SelectionInfo | null {
  if (raw == null || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  if (typeof obj.index !== "number" || !Number.isFinite(obj.index)) return null;
  const isVideo = obj.isVideo === true;
  return {
    index: obj.index,
    name: typeof obj.name === "string" ? obj.name : "",
    path: typeof obj.path === "string" ? obj.path : "",
    size: optNum(obj.size),
    rating: typeof obj.rating === "number" && Number.isFinite(obj.rating) ? obj.rating : 0,
    flag: typeof obj.flag === "string" ? obj.flag : null,
    colorLabel: typeof obj.colorLabel === "string" ? obj.colorLabel : "none",
    isVideo,
    mediaKind: normalizeMediaKind(obj.mediaKind, isVideo),
    width: optNum(obj.width),
    height: optNum(obj.height),
    format: optStr(obj.format),
    camera: optStr(obj.camera),
    lens: optStr(obj.lens),
    focalLength: optScalarStr(obj.focalLength),
    aperture: optScalarStr(obj.aperture),
    shutter: optScalarStr(obj.shutter),
    iso: optScalarStr(obj.iso),
    dateTaken: optStr(obj.dateTaken),
    gpsLat: optNum(obj.gpsLat),
    gpsLng: optNum(obj.gpsLng),
    focusPoint: normalizeFocusPoint(obj.focusPoint),
    qualityScore: optNum(obj.qualityScore),
    subjectSharpness: optNum(obj.subjectSharpness),
    headSharpness: optNum(obj.headSharpness),
    aestheticScore: optNum(obj.aestheticScore),
    selectedCount: Math.max(1, Math.floor(optNum(obj.selectedCount) ?? 1)),
    selectionSummary: normalizeSelectionSummary(obj.selectionSummary),
    taxonName: optStr(obj.taxonName),
    latinName: optStr(obj.latinName),
    recognitionStatus: optStr(obj.recognitionStatus),
    hasAdjustments: obj.hasAdjustments === true,
    keywords: normalizeKeywords(obj.keywords),
  };
}

/** 读取当前第一张选中照片的信息；桥不可用或抛错时返回 null。 */
export function readSelectionInfo(): SelectionInfo | null {
  try {
    const api = StateApi as unknown as { selectionInfo?: () => unknown };
    if (typeof api.selectionInfo !== "function") return null;
    return normalizeSelectionInfo(api.selectionInfo());
  } catch {
    return null;
  }
}

/** 字节大小转可读文本。 */
export function formatFileSize(size: number | null): string {
  if (size == null || !Number.isFinite(size) || size < 0) return "未知";
  if (size < 1024) return String(size) + " B";
  const kb = size / 1024;
  if (kb < 1024) return kb.toFixed(kb >= 100 ? 0 : 1) + " KB";
  const mb = kb / 1024;
  if (mb < 1024) return mb.toFixed(mb >= 100 ? 0 : 1) + " MB";
  return (mb / 1024).toFixed(2) + " GB";
}

function formatAperture(raw: string | null | undefined): string | null {
  const s = optStr(raw);
  if (s == null) return null;
  return s.startsWith("f") || s.startsWith("F") ? s : "f/" + s;
}

function formatDateTaken(raw: string | null | undefined): string | null {
  const s = optStr(raw);
  if (s == null) return null;
  const m = /^(\d{4})[:\-](\d{2})[:\-](\d{2})[ T](\d{2}:\d{2}:\d{2})(.*)$/.exec(s);
  if (m) return m[1] + "-" + m[2] + "-" + m[3] + " " + m[4] + m[5];
  return s;
}

function formatFocusPoint(fp: FocusPointInfo | null | undefined): string | null {
  if (fp == null) return null;
  const shape = fp.shape === "circle" ? "圆" : fp.shape === "rectangle" ? "框" : "点";
  const xPct = Math.round(fp.x * 100);
  const yPct = Math.round(fp.y * 100);
  return shape + " (" + String(xPct) + "%, " + String(yPct) + "%)";
}

function formatBadgeLabel(info: SelectionInfo): string | null {
  const fmt = optStr(info.format);
  if (fmt != null && fmt.toUpperCase() !== "OTHER") return fmt.toUpperCase();
  const base = info.path.length > 0 ? info.path : info.name;
  const dot = base.lastIndexOf(".");
  if (dot >= 0 && dot < base.length - 1) {
    const ext = base.slice(dot + 1).trim();
    if (ext.length > 0 && ext.length <= 8) return ext.toUpperCase();
  }
  return null;
}

function isNonImageMedia(info: SelectionInfo): boolean {
  return info.isVideo || info.mediaKind === "video" || info.mediaKind === "audio";
}

function formatResolution(info: SelectionInfo): string {
  if (isNonImageMedia(info)) {
    const kind = info.mediaKind ?? (info.isVideo ? "video" : "other");
    return MEDIA_KIND_LABELS[kind] ?? "媒体";
  }
  if (info.width != null && info.height != null && info.width > 0 && info.height > 0) {
    return String(Math.round(info.width)) + " × " + String(Math.round(info.height));
  }
  return "未知分辨率";
}

function formatGps(info: SelectionInfo): string | null {
  if (info.gpsLat == null || info.gpsLng == null) return null;
  return info.gpsLat.toFixed(5) + ", " + info.gpsLng.toFixed(5);
}

/** 保留导出纯函数以兼容既有引用；面板 UI 不再渲染冗余键值行。 */
export function selectionRows(info: SelectionInfo): { label: string; value: string }[] {
  return [
    { label: "文件名", value: info.name.length > 0 ? info.name : "未命名" },
    { label: "路径", value: info.path.length > 0 ? info.path : "未知" },
    { label: "大小", value: formatFileSize(info.size) },
    { label: "评分", value: String(info.rating) },
    { label: "旗标", value: info.flag != null ? (FLAG_LABELS[info.flag] ?? info.flag) : "无" },
    { label: "色标", value: COLOR_LABELS[info.colorLabel] ?? info.colorLabel },
    { label: "类型", value: info.isVideo ? "视频" : "照片" },
  ];
}

function sameKeywords(a?: string[], b?: string[]): boolean {
  const la = a ?? [];
  const lb = b ?? [];
  if (la.length !== lb.length) return false;
  for (let i = 0; i < la.length; i += 1) {
    if (la[i] !== lb[i]) return false;
  }
  return true;
}

function sameFocusPoint(a?: FocusPointInfo | null, b?: FocusPointInfo | null): boolean {
  if (a === b) return true;
  if (a == null || b == null) return false;
  return a.x === b.x && a.y === b.y && a.shape === b.shape;
}

function sameSelectionSummary(a?: SelectionSummary | null, b?: SelectionSummary | null): boolean {
  if (a === b) return true;
  if (a == null || b == null) return false;
  return (
    a.count === b.count &&
    a.picks === b.picks &&
    a.rejects === b.rejects &&
    a.unflagged === b.unflagged &&
    a.totalBytes === b.totalBytes
  );
}

function sameSelectionInfo(a: SelectionInfo | null, b: SelectionInfo | null): boolean {
  if (a === b) return true;
  if (a == null || b == null) return false;
  return (
    a.index === b.index &&
    a.name === b.name &&
    a.path === b.path &&
    a.size === b.size &&
    a.rating === b.rating &&
    a.flag === b.flag &&
    a.colorLabel === b.colorLabel &&
    a.isVideo === b.isVideo &&
    a.mediaKind === b.mediaKind &&
    a.width === b.width &&
    a.height === b.height &&
    a.format === b.format &&
    a.camera === b.camera &&
    a.lens === b.lens &&
    a.focalLength === b.focalLength &&
    a.aperture === b.aperture &&
    a.shutter === b.shutter &&
    a.iso === b.iso &&
    a.dateTaken === b.dateTaken &&
    a.gpsLat === b.gpsLat &&
    a.gpsLng === b.gpsLng &&
    sameFocusPoint(a.focusPoint, b.focusPoint) &&
    a.qualityScore === b.qualityScore &&
    a.subjectSharpness === b.subjectSharpness &&
    a.headSharpness === b.headSharpness &&
    a.aestheticScore === b.aestheticScore &&
    a.selectedCount === b.selectedCount &&
    sameSelectionSummary(a.selectionSummary, b.selectionSummary) &&
    a.taxonName === b.taxonName &&
    a.latinName === b.latinName &&
    a.recognitionStatus === b.recognitionStatus &&
    a.hasAdjustments === b.hasAdjustments &&
    sameKeywords(a.keywords, b.keywords)
  );
}

function exifDetailRows(info: SelectionInfo): { label: string; value: string; mono: boolean; tooltip?: string }[] {
  const rows: { label: string; value: string; mono: boolean; tooltip?: string }[] = [];
  if (info.camera != null) rows.push({ label: "相机", value: info.camera, mono: false, tooltip: info.camera });
  if (info.lens != null) rows.push({ label: "镜头", value: info.lens, mono: false, tooltip: info.lens });
  const dt = formatDateTaken(info.dateTaken);
  if (dt != null) rows.push({ label: "时间", value: dt, mono: true });
  const gps = formatGps(info);
  if (gps != null) rows.push({ label: "位置", value: gps, mono: true, tooltip: gps });
  const fp = formatFocusPoint(info.focusPoint);
  if (fp != null) rows.push({ label: "对焦", value: fp, mono: true });
  return rows;
}

function hasQualityMetrics(info: SelectionInfo): boolean {
  return (
    info.qualityScore != null ||
    info.subjectSharpness != null ||
    info.headSharpness != null ||
    info.aestheticScore != null
  );
}

function sectionFirstStyle() {
  return { ...cardSurface({ padding: 6, gap: 2 }), paddingVertical: 4 };
}

function sectionStyle() {
  return { ...cardSurface({ padding: 6, gap: 2 }), paddingVertical: 4 };
}

type MonoTone = "neutral" | "primary" | "success" | "warning" | "danger";

function monoBadgeColors(tone: MonoTone) {
  switch (tone) {
    case "primary":
      return {
        bg: token("selection"),
        border: token("primary"),
        fg: token("primary"),
      };
    case "success":
      return {
        bg: token("muted"),
        border: token("border"),
        fg: token("pitta-success"),
      };
    case "warning":
      return {
        bg: token("muted"),
        border: token("border"),
        fg: token("pitta-warning"),
      };
    case "danger":
      return {
        bg: token("muted"),
        border: token("border"),
        fg: token("pitta-danger"),
      };
    default:
      return {
        bg: token("background"),
        border: token("border"),
        fg: token("muted-foreground"),
      };
  }
}

function MonoBadge(props: { label: string; tone?: MonoTone; testID?: string }) {
  const tone = () => props.tone ?? "neutral";
  return (
    <View
      testID={props.testID}
      accessible
      role="text"
      accessibilityLabel={props.label}
      style={{
        flexShrink: 0,
        paddingHorizontal: 6,
        paddingVertical: 1,
        borderRadius: RADIUS.inner,
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        backgroundColor: monoBadgeColors(tone()).bg,
        borderColor: monoBadgeColors(tone()).border,
      }}
    >
      <Text
        style={{
          fontSize: TEXT.caption,
          fontWeight: tone() === "primary" ? "600" : "500",
          color: monoBadgeColors(tone()).fg,
          fontVariant: ["tabular-nums"],
        }}
      >
        {props.label}
      </Text>
    </View>
  );
}

function SectionHeader(props: { title: string; trailing?: any }) {
  return (
    <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
      <Text style={textStyle("caption", "foreground", "600")}>{props.title}</Text>
      <If when={props.trailing != null}>
        {() => <View style={{ flexShrink: 0, flexDirection: "row", alignItems: "center", gap: 4 }}>{props.trailing}</View>}
      </If>
    </View>
  );
}

function CompactKvRow(props: { label: string; value: string; mono?: boolean; tooltip?: string; testID?: string }) {
  return (
    <View
      testID={props.testID}
      style={{
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "space-between",
        gap: 8,
        minHeight: 20,
      }}
    >
      <Text style={[textStyle("caption", "muted-foreground"), { flexShrink: 0 }]}>{props.label}</Text>
      <If
        when={props.tooltip != null && props.tooltip.length > 0}
        else={
          <Text
            style={{
              flex: 1,
              minWidth: 0,
              fontSize: TEXT.caption,
              color: token("foreground"),
              textAlign: "right",
              numberOfLines: 1,
              textOverflow: "ellipsis",
              fontVariant: props.mono ? ["tabular-nums"] : undefined,
            }}
          >
            {props.value}
          </Text>
        }
      >
        {() => (
          <View style={{ flex: 1, minWidth: 0 }} tooltip={<Hint label={props.tooltip!} />}>
            <Text
              style={{
                fontSize: TEXT.caption,
                color: token("foreground"),
                textAlign: "right",
                numberOfLines: 1,
                textOverflow: "ellipsis",
                fontVariant: props.mono ? ["tabular-nums"] : undefined,
              }}
            >
              {props.value}
            </Text>
          </View>
        )}
      </If>
    </View>
  );
}

function ExposureCell(props: { label: string; value: string | null | undefined; testID: string }) {
  const hasVal = () => props.value != null && props.value.length > 0;
  return (
    <View
      testID={props.testID}
      style={{
        flex: 1,
        minWidth: 0,
        paddingHorizontal: 6,
        paddingVertical: 2,
        borderRadius: RADIUS.inner,
        backgroundColor: token("background"),
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("pitta-row-border"),
        flexDirection: "column",
        gap: 1,
      }}
    >
      <Text style={textStyle("caption", "muted-foreground")}>{props.label}</Text>
      <Text
        style={{
          fontSize: TEXT.caption,
          fontWeight: hasVal() ? "600" : "400",
          color: hasVal() ? token("foreground") : token("muted-foreground"),
          fontVariant: ["tabular-nums"],
          numberOfLines: 1,
          textOverflow: "ellipsis",
        }}
      >
        {hasVal() ? props.value! : "-"}
      </Text>
    </View>
  );
}

function CompactFlagSegmented(props: {
  value: "pick" | "reject" | "none";
  onChange: (next: "pick" | "reject" | "none") => void;
}) {
  return (
    <View
      testID="info-flag-segment"
      accessible
      role="radiogroup"
      accessibilityLabel="旗标"
      style={{
        flexDirection: "row",
        alignItems: "center",
        padding: 2,
        gap: 2,
        borderRadius: RADIUS.inner,
        backgroundColor: token("pitta-tab-track"),
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("border"),
      }}
    >
      <Each of={FLAG_OPTIONS} key={(opt) => opt.value}>
        {(opt) => {
          const active = () => props.value === opt().value;
          return (
            <View
              testID={"info-flag-segment-" + opt().value}
              accessible
              role="radio"
              focusable
              accessibilityLabel={opt().label}
              accessibilityState={{ checked: active(), selected: active() }}
              onPress={() => {
                if (!active()) props.onChange(opt().value);
              }}
              style={{
                flex: 1,
                minWidth: 0,
                height: 22,
                borderRadius: 2,
                alignItems: "center",
                justifyContent: "center",
                backgroundColor: active() ? token("pitta-tab-active") : "transparent",
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: active() ? token("border") : "transparent",
              }}
              hoverStyle={{ backgroundColor: active() ? token("pitta-tab-active") : token("accent") }}
              focusStyle={shellFocus()}
            >
              <Text
                style={{
                  fontSize: TEXT.caption,
                  fontWeight: "500",
                  color: active() ? token("foreground") : token("muted-foreground"),
                }}
              >
                {opt().label}
              </Text>
            </View>
          );
        }}
      </Each>
    </View>
  );
}

function MultiSelectBanner(props: { summary: SelectionSummary }) {
  return (
    <View
      style={{
        flexShrink: 0,
        paddingHorizontal: 8,
        paddingTop: 8,
      }}
    >
      <View
        testID="rp-multi-select-banner"
        style={{
          flexDirection: "column",
          gap: 4,
          paddingHorizontal: 10,
          paddingVertical: 8,
          borderRadius: RADIUS.outer,
          backgroundColor: token("selection"),
          borderWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("primary"),
          boxShadow: cardShadow(),
        }}
      >
        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
          <Text style={[textStyle("caption", "foreground", "600"), { flexShrink: 1, minWidth: 0, numberOfLines: 1 }]}>
            {"已选 " + String(props.summary.count) + " 张"}
          </Text>
          <Text style={{ fontSize: TEXT.caption, color: token("muted-foreground"), fontVariant: ["tabular-nums"], flexShrink: 0 }}>
            {formatFileSize(props.summary.totalBytes)}
          </Text>
        </View>
        <If when={props.summary.picks > 0 || props.summary.rejects > 0 || props.summary.unflagged > 0}>
          {() => (
            <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 8 }}>
              <If when={props.summary.picks > 0}>
                {() => (
                  <Text style={{ fontSize: TEXT.caption, color: token("color-pick"), fontVariant: ["tabular-nums"] }}>
                    {"入选 " + String(props.summary.picks)}
                  </Text>
                )}
              </If>
              <If when={props.summary.rejects > 0}>
                {() => (
                  <Text style={{ fontSize: TEXT.caption, color: token("color-reject"), fontVariant: ["tabular-nums"] }}>
                    {"淘汰 " + String(props.summary.rejects)}
                  </Text>
                )}
              </If>
              <If when={props.summary.unflagged > 0}>
                {() => (
                  <Text style={{ fontSize: TEXT.caption, color: token("muted-foreground"), fontVariant: ["tabular-nums"] }}>
                    {"未标 " + String(props.summary.unflagged)}
                  </Text>
                )}
              </If>
            </View>
          )}
        </If>
      </View>
    </View>
  );
}

function InspectorCard(props: { panel: RegisteredPanel }) {
  const Comp = props.panel.render;
  return (
    <View testID={"info-inspector-" + props.panel.slotId} style={sectionStyle()}>
      <SectionHeader title={props.panel.title} />
      <Comp />
    </View>
  );
}

function InspectorSectionItem(props: { panel: RegisteredPanel; divided: boolean }) {
  const Comp = props.panel.render;
  return (
    <View
      testID={"info-inspector-" + props.panel.slotId}
      style={{
        flexDirection: "column",
        gap: 2,
        ...(props.divided
          ? {
              paddingTop: 3,
              borderTopWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("pitta-row-border"),
            }
          : {}),
      }}
    >
      <SectionHeader title={props.panel.title} />
      <Comp />
    </View>
  );
}

function speciesStatusTone(status: string): MonoTone {
  if (status === "verified" || status === "confirmed") return "success";
  if (status === "review" || status === "needs_review") return "warning";
  if (status === "failed" || status === "error") return "danger";
  return "neutral";
}

function qualityScoreTone(score: number): MonoTone {
  if (score >= 75) return "success";
  if (score >= 50) return "primary";
  return "warning";
}

const SELECTION_INFO_DOMAINS = new Set(["selection", "library", "pipeline", "metadata"]);

function InfoPanelActive() {
  const allInspectorPanels = () => registeredPanelsByKind("inspector_section");
  const earlyInspectors = () => allInspectorPanels().filter((p) => (p.order ?? 0) < 50);
  const lateInspectors = (nonImage: boolean) =>
    allInspectorPanels().filter((p) => (p.order ?? 0) >= 50 && (nonImage || p.slotId !== "media_info"));
  const hasRecognitionCard = () => allInspectorPanels().some((p) => p.slotId === "recognition_card");

  const info = signal<SelectionInfo | null>(readSelectionInfo());
  const exifExpanded = signal(true);
  const keywordInput = signal("");
  const showBbox = signal(readShowBbox());
  let modelReadinessInitialized = !hasRecognitionCard();
  const modelReadiness = signal<ModelReadiness>(
    modelReadinessInitialized ? readModelReadiness() : { summary: "无本地模型", ready: false },
  );
  const refresh = (ev?: StateEventSummary) => {
    const domains = ev?.domains;
    if (!Array.isArray(domains) || domains.some((d) => SELECTION_INFO_DOMAINS.has(d))) {
      const next = readSelectionInfo();
      if (!sameSelectionInfo(info(), next)) info.set(next);
    }
    showBbox.set(readShowBbox());
    if (!hasRecognitionCard() && (!modelReadinessInitialized || !Array.isArray(domains) || domains.includes("plugins"))) {
      modelReadinessInitialized = true;
      modelReadiness.set(readModelReadiness());
    }
  };
  effect(() => {
    const stop = subscribeStateBus(refresh, { domains: ["selection", "library", "pipeline", "metadata", "preview", "view", "plugins"] });
    return stop ?? undefined;
  });

  const addKeyword = (rawKw: string) => {
    const kw = rawKw.trim();
    if (kw.length === 0) return;
    dispatchState({ kind: "AddKeyword", keyword: kw });
    keywordInput.set("");
    refresh();
  };

  const removeKeyword = (kw: string) => {
    if (kw.length === 0) return;
    dispatchState({ kind: "RemoveKeyword", keyword: kw });
    refresh();
  };

  const toggleQuickChip = (chip: string) => {
    const existing = info()?.keywords ?? [];
    if (existing.includes(chip)) {
      removeKeyword(chip);
    } else {
      addKeyword(chip);
    }
  };

  const flagValue = (): "pick" | "reject" | "none" => {
    const f = info()?.flag;
    return f === "pick" || f === "reject" ? f : "none";
  };

  return (
    <If
      when={info() != null}
      else={
        <View style={{ flex: 1, minHeight: 0, alignItems: "center", justifyContent: "center" }}>
          <EmptyState testID="info-empty" icon="info" title="未选中照片" />
        </View>
      }
    >
      {() => {
        const cur = () => info()!;
        const nonImage = () => isNonImageMedia(cur());
        const detailRows = () => exifDetailRows(cur());
        const keywords = () => cur().keywords ?? [];
        const hasSpecies = () => cur().taxonName != null || cur().latinName != null || cur().recognitionStatus != null;
        const badgeLabel = () => formatBadgeLabel(cur());
        const summary = () => cur().selectionSummary ?? null;
        return (
          <View style={{ flex: 1, minHeight: 0, flexDirection: "column", backgroundColor: token("background") }}>
            <If when={summary() != null && summary()!.count > 1}>
              {() => <MultiSelectBanner summary={summary()!} />}
            </If>
            <Scroll style={{ flex: 1, minHeight: 0 }} contentStyle={{ paddingHorizontal: 6, paddingVertical: 3 }}>
              <View testID="info-list" style={{ flexDirection: "column", gap: 3 }}>
                <If when={!nonImage()}>
                  {() => (
                    <View testID="info-exif-section" style={sectionFirstStyle()}>
                      <SectionHeader
                        title="EXIF"
                        trailing={
                          detailRows().length > 0 ? (
                            <View
                              testID="info-exif-toggle"
                              accessible
                              role="button"
                              focusable
                              accessibilityLabel={exifExpanded() ? "收起详情" : "展开详情"}
                              onPress={() => exifExpanded.set(!exifExpanded())}
                              style={{ paddingHorizontal: 4, paddingVertical: 1, borderRadius: RADIUS.inner }}
                              hoverStyle={{ backgroundColor: token("accent") }}
                              focusStyle={shellFocus()}
                            >
                              <Text style={textStyle("caption", "muted-foreground")}>
                                {exifExpanded() ? "收起" : "详情"}
                              </Text>
                            </View>
                          ) : null
                        }
                      />
                      <View testID="info-exif-grid" style={{ flexDirection: "column", gap: 4 }}>
                        <View style={{ flexDirection: "row", gap: 4 }}>
                          <ExposureCell testID="info-exif-focal" label="焦距" value={cur().focalLength} />
                          <ExposureCell testID="info-exif-aperture" label="光圈" value={formatAperture(cur().aperture)} />
                        </View>
                        <View style={{ flexDirection: "row", gap: 4 }}>
                          <ExposureCell testID="info-exif-shutter" label="快门" value={cur().shutter} />
                          <ExposureCell testID="info-exif-iso" label="ISO" value={cur().iso} />
                        </View>
                      </View>
                      <If when={exifExpanded() && detailRows().length > 0}>
                        {() => (
                          <View testID="info-exif-details" style={{ flexDirection: "column", gap: 3, paddingTop: 2 }}>
                            <Each of={detailRows()} key={(r) => r.label}>
                              {(r) => (
                                <CompactKvRow
                                  testID={"info-exif-row-" + r().label}
                                  label={r().label}
                                  value={r().value}
                                  mono={r().mono}
                                  tooltip={r().tooltip}
                                />
                              )}
                            </Each>
                          </View>
                        )}
                      </If>
                    </View>
                  )}
                </If>

                <View testID="info-overview" style={nonImage() ? sectionFirstStyle() : sectionStyle()}>
                  <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                    <View
                      style={{ flex: 1, minWidth: 0 }}
                      tooltip={<Hint label={cur().path.length > 0 ? cur().path : (cur().name.length > 0 ? cur().name : "未命名")} />}
                    >
                      <Text
                        testID="info-overview-name"
                        style={{
                          fontSize: TEXT.caption,
                          fontWeight: "600",
                          color: token("foreground"),
                          numberOfLines: 1,
                          textOverflow: "ellipsis-middle",
                        }}
                      >
                        {cur().name.length > 0 ? cur().name : "未命名"}
                      </Text>
                    </View>
                    <View style={{ flexShrink: 0, flexDirection: "row", alignItems: "center", gap: 4 }}>
                      <If when={cur().hasAdjustments === true}>
                        {() => <MonoBadge testID="info-adjusted-badge" label="已调" tone="primary" />}
                      </If>
                      <If when={badgeLabel() != null}>
                        {() => <MonoBadge testID="info-format-badge" label={badgeLabel()!} tone="neutral" />}
                      </If>
                    </View>
                  </View>
                  <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <Text
                      testID="info-overview-resolution"
                      style={{
                        flex: 1,
                        minWidth: 0,
                        fontSize: TEXT.caption,
                        color: token("muted-foreground"),
                        fontVariant: ["tabular-nums"],
                        numberOfLines: 1,
                        textOverflow: "ellipsis",
                      }}
                    >
                      {formatResolution(cur())}
                    </Text>
                    <Text
                      testID="info-overview-size"
                      style={{
                        flexShrink: 0,
                        fontSize: TEXT.caption,
                        color: token("muted-foreground"),
                        fontVariant: ["tabular-nums"],
                      }}
                    >
                      {formatFileSize(cur().size)}
                    </Text>
                  </View>
                  <If when={cur().size === 0}>
                    {() => (
                      <Text testID="info-empty-source" style={{ fontSize: TEXT.caption, color: token("pitta-danger") }}>
                        {"空文件 (0 B)"}
                      </Text>
                    )}
                  </If>
                  <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 6, paddingTop: 2 }}>
                    <If when={!nonImage()}>
                      <Button
                        testID="info-toggle-bbox"
                        label={showBbox() ? "隐藏检测框" : "显示检测框"}
                        variant="secondary"
                        size="sm"
                        onPress={() => {
                          dispatchState({ kind: "ToggleBbox" });
                          showBbox.set(!showBbox());
                        }}
                      />
                    </If>
                    <If when={nonImage()}>
                      <Button
                        testID="info-open-external"
                        label="外部播放"
                        variant="secondary"
                        size="sm"
                        onPress={() => openExternalMedia(cur().path)}
                      />
                    </If>
                  </View>
                </View>

                <View testID="info-marks-section" style={sectionStyle()}>
                  <SectionHeader
                    title="标记"
                    trailing={
                      cur().rating > 0 ? (
                        <View
                          testID="info-rate-clear"
                          accessible
                          role="button"
                          focusable
                          accessibilityLabel="清除评分"
                          onPress={() => {
                            dispatchState({ kind: "SetRating", rating: 0 });
                            refresh();
                          }}
                          style={{ paddingHorizontal: 4, paddingVertical: 1, borderRadius: RADIUS.inner }}
                          hoverStyle={{ backgroundColor: token("accent") }}
                          focusStyle={shellFocus()}
                        >
                          <Text style={textStyle("caption", "muted-foreground")}>{"清除评分"}</Text>
                        </View>
                      ) : null
                    }
                  />

                  <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <Text style={[textStyle("caption", "muted-foreground"), { flexShrink: 0 }]}>{"评分"}</Text>
                    <View style={{ flexDirection: "row", alignItems: "center", gap: 1 }}>
                      <Each of={RATING_VALUES} key={(star) => String(star)}>
                        {(star) => {
                          const lit = () => cur().rating >= star();
                          return (
                            <View
                              testID={"info-rate-" + String(star())}
                              accessible
                              role="button"
                              focusable
                              accessibilityLabel={"评分 " + String(star()) + " 星"}
                              accessibilityState={{ selected: lit() }}
                              onPress={() => {
                                const nextRating = cur().rating === star() ? 0 : star();
                                dispatchState({ kind: "SetRating", rating: nextRating });
                                refresh();
                              }}
                              style={{
                                width: 22,
                                height: 22,
                                borderRadius: RADIUS.inner,
                                alignItems: "center",
                                justifyContent: "center",
                              }}
                              hoverStyle={{ backgroundColor: token("accent") }}
                              focusStyle={shellFocus()}
                            >
                              <Text
                                style={{
                                  fontSize: TEXT.body,
                                  fontWeight: "600",
                                  color: lit() ? token("color-rating") : token("muted-foreground"),
                                  opacity: lit() ? 1 : 0.45,
                                }}
                              >
                                {lit() ? "★" : "☆"}
                              </Text>
                            </View>
                          );
                        }}
                      </Each>
                    </View>
                  </View>

                  <CompactFlagSegmented
                    value={flagValue()}
                    onChange={(next) => {
                      const flag = next === "pick" || next === "reject" ? next : null;
                      dispatchState({ kind: "SetFlag", flag });
                      refresh();
                    }}
                  />

                  <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <Text style={[textStyle("caption", "muted-foreground"), { flexShrink: 0 }]}>{"色标"}</Text>
                    <View testID="info-color-swatches" style={{ flexDirection: "row", alignItems: "center", gap: 3 }}>
                      <Each of={COLOR_SWATCHES} key={(sw) => sw.id}>
                        {(sw) => {
                          const selected = () => cur().colorLabel === sw().id;
                          return (
                            <View
                              testID={"info-color-" + sw().id}
                              accessible
                              role="button"
                              focusable
                              accessibilityLabel={"色标 " + sw().label}
                              accessibilityState={{ selected: selected() }}
                              onPress={() => {
                                const target = selected() && sw().id !== "none" ? "none" : sw().id;
                                dispatchState({ kind: "SetColorLabel", label: target });
                                refresh();
                              }}
                              style={{
                                width: 22,
                                height: 22,
                                padding: 2,
                                borderRadius: RADIUS.inner,
                                borderWidth: HAIRLINE,
                                borderStyle: "solid",
                                borderColor: selected() ? token("primary") : "transparent",
                                backgroundColor: selected() ? token("selection") : "transparent",
                                alignItems: "center",
                                justifyContent: "center",
                              }}
                              hoverStyle={{ backgroundColor: selected() ? token("selection") : token("accent") }}
                              focusStyle={shellFocus()}
                            >
                              <If
                                when={sw().tokenName != null}
                                else={
                                  <View
                                    style={{
                                      width: 14,
                                      height: 14,
                                      borderRadius: 2,
                                      borderWidth: HAIRLINE,
                                      borderStyle: "solid",
                                      borderColor: token("border"),
                                      alignItems: "center",
                                      justifyContent: "center",
                                    }}
                                  >
                                    <Icon name="close" size={10} color={token("muted-foreground")} />
                                  </View>
                                }
                              >
                                {() => (
                                  <View
                                    style={{
                                      width: 14,
                                      height: 14,
                                      borderRadius: 2,
                                      backgroundColor: String(token(sw().tokenName as Parameters<typeof token>[0])),
                                      borderWidth: HAIRLINE,
                                      borderStyle: "solid",
                                      borderColor: token("border"),
                                    }}
                                  />
                                )}
                              </If>
                            </View>
                          );
                        }}
                      </Each>
                    </View>
                  </View>
                </View>

                <Each of={earlyInspectors()} key={(p) => p.pluginId + ":" + p.slotId}>
                  {(p) => <InspectorCard panel={p()} />}
                </Each>

                <If when={!hasRecognitionCard()}>
                  {() => (
                    <View testID="info-species-section" style={sectionStyle()}>
                      <SectionHeader
                        title="物种信息"
                        trailing={
                          cur().recognitionStatus != null ? (
                            <MonoBadge
                              testID="info-species-status"
                              label={STATUS_LABELS[cur().recognitionStatus!] ?? cur().recognitionStatus!}
                              tone={speciesStatusTone(cur().recognitionStatus!)}
                            />
                          ) : (
                            <MonoBadge
                              testID="info-model-status"
                              label={modelReadiness().summary}
                              tone={modelReadiness().ready ? "success" : "neutral"}
                            />
                          )
                        }
                      />
                      <If when={hasSpecies()}>
                        <View style={{ flexDirection: "column", gap: 2 }}>
                          <If when={cur().taxonName != null}>
                            {() => (
                              <Text testID="info-species-name" style={[textStyle("label", "foreground", "600"), { numberOfLines: 1, textOverflow: "ellipsis" }]}>
                                {cur().taxonName!}
                              </Text>
                            )}
                          </If>
                          <If when={cur().latinName != null}>
                            {() => (
                              <Text
                                testID="info-species-latin"
                                style={{
                                  fontSize: TEXT.caption,
                                  fontStyle: "italic",
                                  color: token("muted-foreground"),
                                  numberOfLines: 1,
                                  textOverflow: "ellipsis",
                                }}
                              >
                                {cur().latinName!}
                              </Text>
                            )}
                          </If>
                        </View>
                      </If>
                    </View>
                  )}
                </If>

                <If when={!nonImage() && hasQualityMetrics(cur())}>
                  {() => (
                    <View testID="info-quality-section" style={sectionStyle()}>
                      <SectionHeader
                        title="画质评估"
                        trailing={
                          cur().qualityScore != null ? (
                            <MonoBadge
                              testID="info-quality-score"
                              label={cur().qualityScore!.toFixed(0)}
                              tone={qualityScoreTone(cur().qualityScore!)}
                            />
                          ) : null
                        }
                      />
                      <View style={{ flexDirection: "column", gap: 3 }}>
                        <If when={cur().subjectSharpness != null}>
                          {() => <CompactKvRow testID="info-quality-subject-sharpness" label="主体锐度" value={cur().subjectSharpness!.toFixed(1)} mono />}
                        </If>
                        <If when={cur().headSharpness != null}>
                          {() => <CompactKvRow testID="info-quality-head-sharpness" label="头部锐度" value={cur().headSharpness!.toFixed(1)} mono />}
                        </If>
                        <If when={cur().aestheticScore != null}>
                          {() => <CompactKvRow testID="info-quality-aesthetic" label="美学构图" value={cur().aestheticScore!.toFixed(1)} mono />}
                        </If>
                      </View>
                    </View>
                  )}
                </If>

                <View testID="info-keywords-section" style={sectionStyle()}>
                  <SectionHeader
                    title="标签与关键词"
                    trailing={
                      <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                        <If when={keywords().length > 0}>
                          <MonoBadge label={String(keywords().length)} tone="neutral" />
                        </If>
                        <Button
                          testID="info-tag-run"
                          label="打标"
                          variant="secondary"
                          size="sm"
                          onPress={() => dispatchState({ kind: "RunImageTaggers" })}
                        />
                      </View>
                    }
                  />
                  <If when={keywords().length > 0}>
                    <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
                      <Each of={keywords()} key={(kw) => kw}>
                        {(kw) => (
                          <View
                            testID={"info-keyword-" + kw()}
                            style={{
                              flexDirection: "row",
                              alignItems: "center",
                              gap: 4,
                              paddingHorizontal: 6,
                              paddingVertical: 2,
                              borderRadius: RADIUS.inner,
                              backgroundColor: token("background"),
                              borderWidth: HAIRLINE,
                              borderStyle: "solid",
                              borderColor: token("border"),
                            }}
                          >
                            <Text style={textStyle("caption", "foreground")}>{kw()}</Text>
                            <View
                              testID={"info-keyword-remove-" + kw()}
                              accessible
                              role="button"
                              focusable
                              accessibilityLabel={"移除关键词 " + kw()}
                              onPress={() => removeKeyword(kw())}
                              style={{ paddingHorizontal: 2 }}
                            >
                              <Icon name="close" size={10} color={token("muted-foreground")} />
                            </View>
                          </View>
                        )}
                      </Each>
                    </View>
                  </If>
                  <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                    <Input
                      testID="info-keyword-input"
                      size="sm"
                      value={keywordInput()}
                      placeholder="添加关键词"
                      autoCorrect={false}
                      onChange={(e) => keywordInput.set(e.value)}
                      onSubmit={() => addKeyword(keywordInput())}
                      style={{
                        flex: 1,
                        minWidth: 0,
                        height: 24,
                        paddingHorizontal: 8,
                        borderRadius: RADIUS.inner,
                        backgroundColor: token("pitta-button"),
                        borderWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: token("pitta-input"),
                      }}
                      inputStyle={{
                        fontSize: TEXT.caption,
                        color: token("foreground"),
                        placeholderColor: token("muted-foreground"),
                      }}
                    />
                    <Button
                      testID="info-keyword-add"
                      label="添加"
                      variant="secondary"
                      size="sm"
                      disabled={keywordInput().trim().length === 0}
                      onPress={() => addKeyword(keywordInput())}
                    />
                  </View>
                  <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
                    <Each of={QUICK_KEYWORD_CHIPS} key={(chip) => chip}>
                      {(chip) => {
                        const active = () => keywords().includes(chip());
                        return (
                          <View
                            testID={"info-keyword-chip-" + chip()}
                            accessible
                            role="button"
                            focusable
                            accessibilityLabel={"关键词 " + chip()}
                            accessibilityState={{ selected: active() }}
                            onPress={() => toggleQuickChip(chip())}
                            style={{
                              height: 20,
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
                            <Text style={{ fontSize: TEXT.caption, color: active() ? token("primary") : token("muted-foreground") }}>
                              {"+ " + chip()}
                            </Text>
                          </View>
                        );
                      }}
                    </Each>
                  </View>
                </View>

                <If when={lateInspectors(nonImage()).length > 0}>
                  {() => (
                    <View style={sectionStyle()}>
                      <Each of={lateInspectors(nonImage())} key={(p) => p.pluginId + ":" + p.slotId}>
                        {(p, index) => <InspectorSectionItem panel={p()} divided={index() > 0} />}
                      </Each>
                    </View>
                  )}
                </If>
              </View>
            </Scroll>
          </View>
        );
      }}
    </If>
  );
}

/** 右栏信息面板：仅在激活时订阅状态总线并渲染详情与扩展检查器卡片。 */
export function InfoPanel(props: { snapshot: Snapshot; active?: () => boolean }) {
  const isActive = () => (props.active ? props.active() : true);
  return (
    <View testID="panel-info" style={{ flex: 1, minHeight: 0, flexDirection: "column" }}>
      <If when={isActive()}>
        {() => <InfoPanelActive />}
      </If>
    </View>
  );
}
