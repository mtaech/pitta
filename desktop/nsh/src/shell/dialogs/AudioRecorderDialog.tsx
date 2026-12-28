// 鸟鸣野录 / 桌面声学录音与照片声记工作站弹窗（com.pitta.ext.multimodal-media -> audio_recorder）。
// 严格遵循 Pitta 暗房界面规范：全 token 配色、紧凑间距（gap: 6, padding: 8）、零教程废话、
// 组件体与 effect 内零同步 signal.set、1366x760 与 1024x600 零溢出。
import { AudioPlayer, cleanup, computed, keymap, signal, Text, token, View } from "nsh";
import * as PittaNative from "pitta-native";
import { Badge, Button, CompositeInput, Icon, IconButton, SegmentedControl } from "../../kit";
import { HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { baseNameOf, dirNameOf, isImageFilePath } from "../pathUtils";
import { cardSurface, insetSurface, shellFocus, textStyle } from "../style";
import { DialogFrame } from "./DialogFrame";

export type RecorderScopeMode = "standalone" | "photo_memo";
export type HighPassOption = 0 | 250 | 500;
export type SampleRateOption = 48000 | 44100;

export type MediaCapabilitiesInfo = {
  ok: boolean;
  hasFfmpeg: boolean;
  hasFfprobe: boolean;
  recordBackends: string[];
  defaultSampleRate: number;
};

export type AudioInputDeviceItem = {
  id: string;
  label: string;
  isDefault: boolean;
  backend: string;
};

export type MediaProbeInfo = {
  ok: boolean;
  mediaKind: string;
  durationSec: number | null;
  width: number | null;
  height: number | null;
  fps: number | null;
  videoCodec: string | null;
  audioCodec: string | null;
  sampleRate: number | null;
  channels: number | null;
  bitDepth: number | null;
  bitrateKbps: number | null;
  dominantFreqHz: number | null;
  peakDb: number | null;
  waveformPeaks: number[];
};

export type RecordingStatusSnapshot = {
  ok: boolean;
  active: boolean;
  paused: boolean;
  sessionId: string;
  outputPath: string;
  relatedPhotoPath: string;
  elapsedMs: number;
  bytesWritten: number;
  sampleRate: number;
  channels: number;
  rmsDb: number | null;
  peakDb: number | null;
  levelNorm: number;
  clipping: boolean;
  livePeaks: number[];
  error: string;
};

export type SavedRecordingSummary = {
  savedPath: string;
  fileName: string;
  durationSec: number;
  sizeBytes: number;
  speciesCn?: string;
  speciesLatin?: string;
};

export type PhotoVoiceMemoItem = {
  path: string;
  name: string;
  durationSec: number;
  sizeBytes: number;
};

export type SelectedMediaContext = {
  index: number;
  path: string;
  name: string;
  mediaKind: "image" | "video" | "audio";
  taxonName: string | null;
  latinName: string | null;
};

export type CatalogSpeciesCandidate = {
  cnName: string;
  latinName: string;
};

export const WAVEFORM_BAR_COUNT = 48;

const DEFAULT_IDLE_STATUS: RecordingStatusSnapshot = {
  ok: true,
  active: false,
  paused: false,
  sessionId: "",
  outputPath: "",
  relatedPhotoPath: "",
  elapsedMs: 0,
  bytesWritten: 0,
  sampleRate: 48000,
  channels: 1,
  rmsDb: null,
  peakDb: null,
  levelNorm: 0,
  clipping: false,
  livePeaks: [],
  error: "",
};

/** 跨组件共享的实时录音状态摘要（供顶栏/状态栏胶囊与底栏工作台同步订阅）。 */
export const recorderLiveSummary = signal<RecordingStatusSnapshot>({ ...DEFAULT_IDLE_STATUS });

/** 录音后声记/目录变更递增计数，驱动底栏声记列表即时刷新。 */
export const voiceMemoRevision = signal<number>(0);

const pendingLaunchHint = signal<{ mode: RecorderScopeMode | null; photoPath: string | null }>({
  mode: null,
  photoPath: null,
});

/** 预设下一次打开鸟鸣录音弹窗的作用域与关联照片。 */
export function primeAudioRecorderLaunch(opts?: {
  mode?: RecorderScopeMode | null;
  photoPath?: string | null;
}): void {
  pendingLaunchHint.set({
    mode: opts?.mode ?? null,
    photoPath: typeof opts?.photoPath === "string" && opts.photoPath.trim().length > 0 ? opts.photoPath.trim() : null,
  });
}

export const getMediaStudio = (): Record<string, any> | null =>
  (PittaNative as Record<string, any>).MediaStudioApi ?? null;

export const getStateApi = (): Record<string, any> | null =>
  (PittaNative as Record<string, any>).StateApi ?? null;

export const getPluginApi = (): Record<string, any> | null =>
  (PittaNative as Record<string, any>).PluginApi ?? null;

export const getTaskApi = (): Record<string, any> | null =>
  (PittaNative as Record<string, any>).TaskApi ?? null;

function isPromiseLike(val: unknown): val is Promise<unknown> {
  return val != null && typeof (val as { then?: unknown }).then === "function";
}

function callNativeBridge(
  target: Record<string, any> | null,
  method: string,
  args: unknown[],
  onAsync?: (resolved: Record<string, any>) => void,
): Record<string, any> | null {
  if (target == null) return null;
  const member = target[method];
  if (member == null) return null;
  try {
    const raw = typeof member === "function" ? member(...args) : member;
    if (isPromiseLike(raw)) {
      raw
        .then((res) => {
          if (res != null && typeof res === "object") {
            onAsync?.(res as Record<string, any>);
          }
        })
        .catch(() => {});
      return null;
    }
    if (raw != null && typeof raw === "object") {
      return raw as Record<string, any>;
    }
    return null;
  } catch {
    return null;
  }
}

function clamp01(value: unknown): number {
  if (typeof value !== "number" || !Number.isFinite(value)) return 0;
  return Math.max(0, Math.min(1, value));
}

function finiteOrNull(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

/** 将本地文件路径安全编码为 AudioPlayer 支持的 file:// URI。 */
export function pathToAudioUri(rawPath: string): string {
  const trimmed = rawPath.trim();
  if (trimmed.length === 0) return "";
  if (/^(?:file|asset|https?):/i.test(trimmed)) return trimmed;
  const normalized = trimmed.replace(/\\/g, "/");
  if (/^[A-Za-z]:\//.test(normalized)) {
    const drive = normalized.slice(0, 2);
    const rest = normalized
      .slice(3)
      .split("/")
      .map((seg) => encodeURIComponent(seg))
      .join("/");
    return "file:///" + drive + "/" + rest;
  }
  const withLead = normalized.startsWith("/") ? normalized : "/" + normalized;
  const encoded = withLead
    .split("/")
    .map((seg, idx) => (idx === 0 ? "" : encodeURIComponent(seg)))
    .join("/");
  return "file://" + encoded;
}

/** 录音毫秒计时格式化：00:00.0（>= 1 小时显示 HH:MM:SS）。 */
export function formatRecorderTenths(elapsedMs: number): string {
  const safeMs = Math.max(0, Number.isFinite(elapsedMs) ? elapsedMs : 0);
  const totalTenths = Math.floor(safeMs / 100);
  const tenths = totalTenths % 10;
  const totalSec = Math.floor(totalTenths / 10);
  const sec = totalSec % 60;
  const totalMin = Math.floor(totalSec / 60);
  const min = totalMin % 60;
  const hrs = Math.floor(totalMin / 60);
  if (hrs > 0) {
    return (
      String(hrs).padStart(2, "0") +
      ":" +
      String(min).padStart(2, "0") +
      ":" +
      String(sec).padStart(2, "0")
    );
  }
  return String(min).padStart(2, "0") + ":" + String(sec).padStart(2, "0") + "." + String(tenths);
}

/** 短时长格式化：MM:SS。 */
export function formatCompactClock(seconds: number | null | undefined): string {
  if (typeof seconds !== "number" || !Number.isFinite(seconds) || seconds < 0) return "-";
  const whole = Math.max(0, Math.round(seconds));
  const min = Math.floor(whole / 60);
  const sec = whole % 60;
  return String(min).padStart(2, "0") + ":" + String(sec).padStart(2, "0");
}

/** 字节容量格式化。 */
export function formatMediaBytes(bytes: number | null | undefined): string {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes <= 0) return "0 KB";
  if (bytes < 1024) return String(Math.round(bytes)) + " B";
  if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(1) + " KB";
  return (bytes / (1024 * 1024)).toFixed(1) + " MB";
}

/** 重采样任意长度峰值序列为指定柱数的 0..1 数组。 */
export function resamplePeaks(peaks: readonly number[] | null | undefined, targetBars: number): number[] {
  const out = new Array<number>(targetBars).fill(0);
  if (!Array.isArray(peaks) || peaks.length === 0 || targetBars <= 0) return out;
  if (peaks.length === targetBars) {
    for (let i = 0; i < targetBars; i++) out[i] = clamp01(peaks[i]);
    return out;
  }
  for (let i = 0; i < targetBars; i++) {
    const start = Math.floor((i * peaks.length) / targetBars);
    const end = Math.max(start + 1, Math.floor(((i + 1) * peaks.length) / targetBars));
    let maxVal = 0;
    for (let j = start; j < end && j < peaks.length; j++) {
      const v = clamp01(peaks[j]);
      if (v > maxVal) maxVal = v;
    }
    out[i] = maxVal;
  }
  return out;
}

export function normalizeRecordingStatus(raw: Record<string, any> | null): RecordingStatusSnapshot {
  if (raw == null) return { ...DEFAULT_IDLE_STATUS, ok: false };
  const rawPeaks = Array.isArray(raw.livePeaks) ? raw.livePeaks : [];
  const livePeaks: number[] = [];
  for (const p of rawPeaks) {
    livePeaks.push(clamp01(p));
  }
  const rmsDb = finiteOrNull(raw.rmsDb);
  const peakDb = finiteOrNull(raw.peakDb);
  let levelNorm = typeof raw.levelNorm === "number" && Number.isFinite(raw.levelNorm) ? clamp01(raw.levelNorm) : 0;
  if (levelNorm === 0 && rmsDb != null) {
    levelNorm = clamp01((Math.max(-60, Math.min(0, rmsDb)) + 60) / 60);
  }
  return {
    ok: raw.ok !== false,
    active: raw.active === true,
    paused: raw.paused === true,
    sessionId: typeof raw.sessionId === "string" ? raw.sessionId : "",
    outputPath: typeof raw.outputPath === "string" ? raw.outputPath : "",
    relatedPhotoPath: typeof raw.relatedPhotoPath === "string" ? raw.relatedPhotoPath : "",
    elapsedMs: typeof raw.elapsedMs === "number" && Number.isFinite(raw.elapsedMs) ? Math.max(0, raw.elapsedMs) : 0,
    bytesWritten: typeof raw.bytesWritten === "number" && Number.isFinite(raw.bytesWritten) ? Math.max(0, raw.bytesWritten) : 0,
    sampleRate: typeof raw.sampleRate === "number" && raw.sampleRate > 0 ? raw.sampleRate : 48000,
    channels: typeof raw.channels === "number" && raw.channels > 0 ? raw.channels : 1,
    rmsDb,
    peakDb,
    levelNorm,
    clipping: raw.clipping === true,
    livePeaks,
    error: typeof raw.error === "string" ? raw.error : "",
  };
}

let globalStatusTimer: ReturnType<typeof setInterval> | null = null;

function stopGlobalStatusPoller(): void {
  if (globalStatusTimer != null) {
    clearInterval(globalStatusTimer);
    globalStatusTimer = null;
  }
}

export function pollRecordingStatusOnce(onSnapshot?: (snap: RecordingStatusSnapshot) => void): RecordingStatusSnapshot {
  const studio = getMediaStudio();
  if (studio == null || typeof studio.recordingStatus !== "function") {
    return recorderLiveSummary();
  }
  const raw = callNativeBridge(studio, "recordingStatus", [], (asyncRaw) => {
    const parsed = normalizeRecordingStatus(asyncRaw);
    recorderLiveSummary.set(parsed);
    if (!parsed.active) stopGlobalStatusPoller();
    onSnapshot?.(parsed);
  });
  if (raw != null) {
    const parsed = normalizeRecordingStatus(raw);
    recorderLiveSummary.set(parsed);
    if (!parsed.active) stopGlobalStatusPoller();
    onSnapshot?.(parsed);
    return parsed;
  }
  return recorderLiveSummary();
}

export function ensureGlobalRecordingPoller(): void {
  if (globalStatusTimer != null) return;
  globalStatusTimer = setInterval(() => {
    const snap = pollRecordingStatusOnce();
    if (!snap.active) {
      stopGlobalStatusPoller();
    }
  }, 200);
}

/** 读取当前打开的图库目录路径（无目录时返回空串）。 */
export function readCurrentLibraryDir(): string {
  const stateApi = getStateApi();
  const shell = callNativeBridge(stateApi, "shell", []);
  if (shell != null && typeof shell.currentDir === "string" && shell.currentDir.trim().length > 0) {
    return shell.currentDir.trim();
  }
  const dirs = callNativeBridge(stateApi, "directories", []);
  if (dirs != null && typeof dirs.currentDir === "string" && dirs.currentDir.trim().length > 0) {
    return dirs.currentDir.trim();
  }
  return "";
}

function classifyMediaPath(path: string, rawKind?: unknown, isVideoFlag?: unknown): "image" | "video" | "audio" {
  if (rawKind === "audio") return "audio";
  if (rawKind === "video" || isVideoFlag === true) return "video";
  const lower = path.toLowerCase();
  if (/\.(wav|mp3|flac|aac|ogg|m4a|opus|wma|aiff|aif)$/i.test(lower)) return "audio";
  if (/\.(mp4|mov|mkv|avi|m4v|webm|mts|m2ts)$/i.test(lower)) return "video";
  if (rawKind === "image" || isImageFilePath(path)) return "image";
  return "image";
}

/** 读取当前选中的媒体项（兼容 StateApi.selectionInfo 与 StateApi.shell 测试桩）。 */
export function readSelectedMediaContext(): SelectedMediaContext | null {
  const stateApi = getStateApi();
  const info = callNativeBridge(stateApi, "selectionInfo", []);
  if (info != null && typeof info.path === "string" && info.path.trim().length > 0) {
    const path = info.path.trim();
    const name = typeof info.name === "string" && info.name.trim().length > 0 ? info.name.trim() : baseNameOf(path);
    return {
      index: typeof info.index === "number" ? info.index : 0,
      path,
      name,
      mediaKind: classifyMediaPath(path, info.mediaKind, info.isVideo),
      taxonName: typeof info.taxonName === "string" && info.taxonName.trim().length > 0 ? info.taxonName.trim() : null,
      latinName: typeof info.latinName === "string" && info.latinName.trim().length > 0 ? info.latinName.trim() : null,
    };
  }
  const shell = callNativeBridge(stateApi, "shell", []);
  if (shell != null) {
    const selectedCount =
      typeof shell.selectedCount === "number"
        ? shell.selectedCount
        : typeof shell.selected === "number"
          ? shell.selected
          : 0;
    const names = Array.isArray(shell.selectedFilenames) ? shell.selectedFilenames : [];
    if (selectedCount > 0 && names.length > 0 && typeof names[0] === "string" && names[0].trim().length > 0) {
      const name = names[0].trim();
      const dir = typeof shell.currentDir === "string" ? shell.currentDir.trim().replace(/\/+$/, "") : "";
      const path = dir.length > 0 ? dir + "/" + name : name;
      return {
        index: 0,
        path,
        name,
        mediaKind: classifyMediaPath(path),
        taxonName: null,
        latinName: null,
      };
    }
  }
  return null;
}

/** 读取可用录音输入设备列表（无设备或无桥时安全回退「系统默认麦克风」）。 */
export function readAudioInputDevices(onAsync?: (devices: AudioInputDeviceItem[]) => void): AudioInputDeviceItem[] {
  const fallback: AudioInputDeviceItem[] = [
    { id: "", label: "系统默认麦克风", isDefault: true, backend: "auto" },
  ];
  const parseList = (raw: Record<string, any> | null): AudioInputDeviceItem[] => {
    if (raw == null || !Array.isArray(raw.devices) || raw.devices.length === 0) return fallback;
    const out: AudioInputDeviceItem[] = [];
    for (const entry of raw.devices) {
      if (entry == null || typeof entry !== "object") continue;
      const e = entry as Record<string, unknown>;
      const id = typeof e.id === "string" ? e.id : "";
      const rawLabel = typeof e.label === "string" && e.label.trim().length > 0 ? e.label.trim() : id || "系统默认麦克风";
      const label = rawLabel.length > 26 ? rawLabel.slice(0, 25) + "…" : rawLabel;
      out.push({
        id,
        label,
        isDefault: e.isDefault === true,
        backend: typeof e.backend === "string" ? e.backend : "auto",
      });
    }
    return out.length > 0 ? out : fallback;
  };
  const studio = getMediaStudio();
  const raw = callNativeBridge(studio, "listInputDevices", [], (resolved) => {
    onAsync?.(parseList(resolved));
  });
  return parseList(raw);
}

/** 读取媒体探测元数据（MediaStudioApi.probeMedia）。 */
export function readMediaProbe(path: string, onAsync?: (probe: MediaProbeInfo | null) => void): MediaProbeInfo | null {
  if (!path || path.trim().length === 0) return null;
  const parseProbe = (raw: Record<string, any> | null): MediaProbeInfo | null => {
    if (raw == null || raw.ok === false) return null;
    const peaks = Array.isArray(raw.waveformPeaks)
      ? raw.waveformPeaks.map((v: unknown) => clamp01(v))
      : [];
    return {
      ok: true,
      mediaKind: typeof raw.mediaKind === "string" ? raw.mediaKind : "audio",
      durationSec: finiteOrNull(raw.durationSec),
      width: finiteOrNull(raw.width),
      height: finiteOrNull(raw.height),
      fps: finiteOrNull(raw.fps),
      videoCodec: typeof raw.videoCodec === "string" && raw.videoCodec.length > 0 ? raw.videoCodec : null,
      audioCodec: typeof raw.audioCodec === "string" && raw.audioCodec.length > 0 ? raw.audioCodec : null,
      sampleRate: finiteOrNull(raw.sampleRate),
      channels: finiteOrNull(raw.channels),
      bitDepth: finiteOrNull(raw.bitDepth),
      bitrateKbps: finiteOrNull(raw.bitrateKbps),
      dominantFreqHz: finiteOrNull(raw.dominantFreqHz),
      peakDb: finiteOrNull(raw.peakDb),
      waveformPeaks: peaks,
    };
  };
  const raw = callNativeBridge(getMediaStudio(), "probeMedia", [path], (resolved) => {
    onAsync?.(parseProbe(resolved));
  });
  return parseProbe(raw);
}

/** 读取照片关联声记列表（MediaStudioApi.listPhotoVoiceMemos）。 */
export function readPhotoVoiceMemos(
  photoPath: string | null | undefined,
  onAsync?: (memos: PhotoVoiceMemoItem[]) => void,
): PhotoVoiceMemoItem[] {
  if (!photoPath || photoPath.trim().length === 0) return [];
  const parseMemos = (raw: Record<string, any> | null): PhotoVoiceMemoItem[] => {
    if (raw == null || !Array.isArray(raw.memos)) return [];
    const out: PhotoVoiceMemoItem[] = [];
    for (const item of raw.memos) {
      if (item == null || typeof item !== "object") continue;
      const m = item as Record<string, unknown>;
      const path = typeof m.path === "string" ? m.path.trim() : "";
      if (!path) continue;
      out.push({
        path,
        name: typeof m.name === "string" && m.name.trim().length > 0 ? m.name.trim() : baseNameOf(path),
        durationSec: typeof m.durationSec === "number" && Number.isFinite(m.durationSec) ? m.durationSec : 0,
        sizeBytes: typeof m.sizeBytes === "number" && Number.isFinite(m.sizeBytes) ? m.sizeBytes : 0,
      });
    }
    return out;
  };
  const raw = callNativeBridge(getMediaStudio(), "listPhotoVoiceMemos", [photoPath], (resolved) => {
    onAsync?.(parseMemos(resolved));
  });
  return parseMemos(raw);
}

/** 触发目录重扫并 drain 后台提交，使新生成的音频文件立刻出现在图库中。 */
export function triggerLibraryRescan(): void {
  const taskApi = getTaskApi();
  callNativeBridge(taskApi, "rescan", []);
  setTimeout(() => {
    callNativeBridge(taskApi, "drainCommits", []);
  }, 80);
}

/** 检索内置鸟种名录供录音时一键预标物种（PluginApi.catalogSearch）。 */
function queryInlineSpeciesCatalog(query: string, limit = 8): CatalogSpeciesCandidate[] {
  const pluginApi = getPluginApi();
  const raw = callNativeBridge(pluginApi, "catalogSearch", [query.trim(), limit]);
  if (raw == null || !Array.isArray(raw.items)) return [];
  const out: CatalogSpeciesCandidate[] = [];
  for (const row of raw.items) {
    if (row == null || typeof row !== "object") continue;
    const r = row as Record<string, unknown>;
    const cnName = typeof r.cnName === "string" ? r.cnName.trim() : "";
    const latinName = typeof r.latinName === "string" ? r.latinName.trim() : "";
    if (!cnName && !latinName) continue;
    out.push({ cnName: cnName || latinName, latinName });
    if (out.length >= limit) break;
  }
  return out;
}

/** 受控单实例 AudioPlayer 封装，确保切换曲目或卸载时 100% 释放底层音频句柄。 */
export function createAuditionController() {
  let player: AudioPlayer | null = null;
  let unsubs: Array<() => void> = [];
  const activePath = signal<string | null>(null);
  const playing = signal<boolean>(false);
  const positionSec = signal<number>(0);
  const durationSec = signal<number>(0);

  const disposeCurrent = () => {
    for (const off of unsubs) {
      try {
        off();
      } catch {
        // 忽略清理异常
      }
    }
    unsubs = [];
    if (player != null) {
      try {
        player.dispose();
      } catch {
        // 忽略销毁异常
      }
      player = null;
    }
  };

  const stop = () => {
    disposeCurrent();
    activePath.set(null);
    playing.set(false);
    positionSec.set(0);
    durationSec.set(0);
  };

  const toggle = (filePath: string) => {
    const clean = filePath.trim();
    if (!clean) return;
    if (activePath() === clean && player != null) {
      if (playing()) {
        try {
          player.pause();
        } catch {
          // 忽略暂停异常
        }
        playing.set(false);
      } else {
        playing.set(true);
        try {
          player.play().catch(() => {
            playing.set(false);
          });
        } catch {
          playing.set(false);
        }
      }
      return;
    }

    disposeCurrent();
    activePath.set(clean);
    positionSec.set(0);
    durationSec.set(0);
    const uri = pathToAudioUri(clean);
    try {
      const next = new AudioPlayer(uri);
      player = next;
      unsubs.push(
        next.on("load", () => {
          const d = next.duration;
          if (typeof d === "number" && Number.isFinite(d) && d > 0) {
            durationSec.set(d);
          }
        }),
      );
      unsubs.push(
        next.on("progress", () => {
          const cur = next.currentTime;
          if (typeof cur === "number" && Number.isFinite(cur) && cur >= 0) {
            positionSec.set(cur);
          }
          const d = next.duration;
          if (typeof d === "number" && Number.isFinite(d) && d > 0) {
            durationSec.set(d);
          }
        }),
      );
      unsubs.push(
        next.on("end", () => {
          playing.set(false);
          positionSec.set(0);
        }),
      );
      unsubs.push(
        next.on("error", () => {
          playing.set(false);
        }),
      );
      playing.set(true);
      next.play().catch(() => {
        playing.set(false);
      });
    } catch {
      player = null;
      playing.set(false);
    }
  };

  return {
    activePath,
    playing,
    positionSec,
    durationSec,
    toggle,
    stop,
  };
}

function mergeRollingBars(prev: readonly number[], status: RecordingStatusSnapshot): number[] {
  if (status.livePeaks.length >= 24) {
    if (status.livePeaks.length >= WAVEFORM_BAR_COUNT) {
      return status.livePeaks.slice(status.livePeaks.length - WAVEFORM_BAR_COUNT);
    }
    const pad = new Array<number>(WAVEFORM_BAR_COUNT - status.livePeaks.length).fill(0);
    return [...pad, ...status.livePeaks];
  }
  if (status.livePeaks.length > 0) {
    const merged = [...prev, ...status.livePeaks];
    return merged.slice(merged.length - WAVEFORM_BAR_COUNT);
  }
  if (status.active && !status.paused) {
    const merged = [...prev.slice(1), clamp01(status.levelNorm)];
    return merged;
  }
  return prev.slice();
}

export type AudioRecorderDialogProps = {
  onClose: () => void;
};

export function AudioRecorderDialog(props: AudioRecorderDialogProps) {
  const initialSelected = readSelectedMediaContext();
  const initialHint = pendingLaunchHint();
  const initialStatus = (() => {
    const studio = getMediaStudio();
    if (studio != null && typeof studio.recordingStatus === "function") {
      const raw = callNativeBridge(studio, "recordingStatus", []);
      if (raw != null) return normalizeRecordingStatus(raw);
    }
    return recorderLiveSummary();
  })();

  const initialPhotoPath: string | null =
    initialStatus.active && initialStatus.relatedPhotoPath.length > 0
      ? initialStatus.relatedPhotoPath
      : initialHint.photoPath != null
        ? initialHint.photoPath
        : initialSelected?.mediaKind === "image"
          ? initialSelected.path
          : null;

  const initialMode: RecorderScopeMode =
    initialStatus.active
      ? initialStatus.relatedPhotoPath.length > 0
        ? "photo_memo"
        : "standalone"
      : initialHint.mode === "photo_memo" && initialPhotoPath != null
        ? "photo_memo"
        : "standalone";

  const initialDevices = readAudioInputDevices((asyncDevs) => {
    devices.set(asyncDevs);
    if (!selectedDeviceId() && asyncDevs.length > 0) {
      const def = asyncDevs.find((d) => d.isDefault) ?? asyncDevs[0];
      selectedDeviceId.set(def.id);
    }
  });
  const defaultDev = initialDevices.find((d) => d.isDefault) ?? initialDevices[0] ?? { id: "", label: "系统默认麦克风", isDefault: true, backend: "auto" };

  const initialSpecies: CatalogSpeciesCandidate | null =
    initialMode === "photo_memo" && initialSelected?.taxonName
      ? { cnName: initialSelected.taxonName, latinName: initialSelected.latinName ?? "" }
      : null;

  const scopeMode = signal<RecorderScopeMode>(initialMode);
  const boundPhotoPath = signal<string | null>(initialPhotoPath);
  const devices = signal<AudioInputDeviceItem[]>(initialDevices);
  const selectedDeviceId = signal<string>(defaultDev.id);
  const sampleRate = signal<SampleRateOption>(
    initialStatus.active && initialStatus.sampleRate === 44100 ? 44100 : 48000,
  );
  const highPassHz = signal<HighPassOption>(250);
  const normalizeGain = signal<boolean>(true);

  const liveStatus = signal<RecordingStatusSnapshot>(initialStatus);
  const rollingBars = signal<number[]>(
    mergeRollingBars(new Array<number>(WAVEFORM_BAR_COUNT).fill(0), initialStatus),
  );
  const errorText = signal<string>(initialStatus.error);
  const busyAction = signal<boolean>(false);

  const speciesQuery = signal<string>("");
  const speciesHits = signal<CatalogSpeciesCandidate[]>(queryInlineSpeciesCatalog("", 8));
  const selectedSpecies = signal<CatalogSpeciesCandidate | null>(initialSpecies);
  const lastSaved = signal<SavedRecordingSummary | null>(null);

  const audition = createAuditionController();
  cleanup(() => audition.stop());

  let pollTimer: ReturnType<typeof setInterval> | null = null;
  const stopDialogPoller = () => {
    if (pollTimer != null) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
  };
  cleanup(stopDialogPoller);

  const applyStatusSnapshot = (snap: RecordingStatusSnapshot) => {
    liveStatus.set(snap);
    recorderLiveSummary.set(snap);
    rollingBars.set(mergeRollingBars(rollingBars(), snap));
    if (snap.error) errorText.set(snap.error);
    if (!snap.active) {
      stopDialogPoller();
    }
  };

  const startDialogPoller = () => {
    if (pollTimer != null) return;
    ensureGlobalRecordingPoller();
    pollTimer = setInterval(() => {
      const studio = getMediaStudio();
      if (studio == null || typeof studio.recordingStatus !== "function") return;
      const raw = callNativeBridge(studio, "recordingStatus", [], (asyncRaw) => {
        applyStatusSnapshot(normalizeRecordingStatus(asyncRaw));
      });
      if (raw != null) {
        applyStatusSnapshot(normalizeRecordingStatus(raw));
      }
    }, 100);
  };

  queueMicrotask(() => {
    pendingLaunchHint.set({ mode: null, photoPath: null });
    if (initialStatus.active) {
      recorderLiveSummary.set(initialStatus);
      startDialogPoller();
    }
  });

  cleanup(
    keymap.bind(
      "escape",
      () => {
        props.onClose();
      },
      { when: "always", passThrough: false },
    ),
  );

  const canUsePhotoMemo = computed(() => boundPhotoPath() != null && (boundPhotoPath() ?? "").length > 0);
  const isSessionActive = computed(() => liveStatus().active);
  const isSessionPaused = computed(() => liveStatus().active && liveStatus().paused);

  const targetSummaryText = computed(() => {
    if (scopeMode() === "photo_memo" && boundPhotoPath() != null) {
      const photoName = baseNameOf(boundPhotoPath()!);
      const dot = photoName.lastIndexOf(".");
      const stem = dot > 0 ? photoName.slice(0, dot) : photoName;
      return stem + "_声记_*.wav";
    }
    const dir = readCurrentLibraryDir();
    return dir.length > 0 ? baseNameOf(dir) + " / 鸟鸣_*.wav" : "~/Music/PittaRecordings";
  });

  const formatMetaText = computed(() => {
    const sr = isSessionActive() ? liveStatus().sampleRate : sampleRate();
    const khz = sr === 44100 ? "44.1 kHz" : (sr / 1000).toFixed(0) + " kHz";
    const sizeText = formatMediaBytes(liveStatus().bytesWritten);
    return khz + " / WAV / " + sizeText;
  });

  const stateBadgeSpec = computed((): { label: string; tone: "danger" | "warning" | "primary" | "neutral" } => {
    const st = liveStatus();
    if (st.active && st.clipping) return { label: "削波警告!", tone: "danger" };
    if (st.active && st.paused) return { label: "已暂停", tone: "warning" };
    if (st.active) return { label: "录音中", tone: "danger" };
    return { label: "待命", tone: "neutral" };
  });

  const vuPercent = computed(() => {
    const st = liveStatus();
    if (!st.active) return 0;
    if (st.levelNorm > 0) return Math.round(clamp01(st.levelNorm) * 100);
    if (st.rmsDb != null) {
      return Math.round(clamp01((Math.max(-60, Math.min(0, st.rmsDb)) + 60) / 60) * 100);
    }
    return 0;
  });

  const dbReadoutText = computed(() => {
    const st = liveStatus();
    if (!st.active) return "-";
    if (st.rmsDb != null && st.peakDb != null) {
      return st.rmsDb.toFixed(1) + " / " + st.peakDb.toFixed(1) + " dB";
    }
    if (st.rmsDb != null) return st.rmsDb.toFixed(1) + " dB";
    if (st.peakDb != null) return st.peakDb.toFixed(1) + " dB";
    return "-";
  });

  const onRefreshDevices = () => {
    const list = readAudioInputDevices((asyncList) => {
      devices.set(asyncList);
    });
    devices.set(list);
    if (!list.some((d) => d.id === selectedDeviceId())) {
      const def = list.find((d) => d.isDefault) ?? list[0];
      selectedDeviceId.set(def ? def.id : "");
    }
  };

  const onModeChange = (next: RecorderScopeMode) => {
    if (isSessionActive()) return;
    if (next === "photo_memo" && !canUsePhotoMemo()) return;
    scopeMode.set(next);
  };

  const onSpeciesSearch = (q: string) => {
    speciesQuery.set(q);
    speciesHits.set(queryInlineSpeciesCatalog(q, 8));
  };

  const handleStartRecording = () => {
    if (isSessionActive() || busyAction()) return;
    audition.stop();
    errorText.set("");
    lastSaved.set(null);

    const studio = getMediaStudio();
    if (studio == null || typeof studio.startRecording !== "function") {
      errorText.set("录音引擎未就绪");
      return;
    }

    const isMemo = scopeMode() === "photo_memo" && boundPhotoPath() != null;
    const libDir = readCurrentLibraryDir();
    const outDir = isMemo ? (dirNameOf(boundPhotoPath()!) ?? (libDir || undefined)) : libDir || undefined;
    const payload: Record<string, unknown> = {
      sampleRate: sampleRate(),
      channels: 1,
    };
    if (outDir) payload.outputDir = outDir;
    if (selectedDeviceId().length > 0) payload.deviceId = selectedDeviceId();
    if (isMemo && boundPhotoPath() != null) {
      payload.relatedPhotoPath = boundPhotoPath()!;
    } else {
      const sp = selectedSpecies();
      payload.filePrefix = sp?.cnName ? "鸟鸣_" + sp.cnName : "鸟鸣";
    }

    busyAction.set(true);
    const onStarted = (res: Record<string, any> | null) => {
      busyAction.set(false);
      if (res == null || res.ok === false) {
        errorText.set(typeof res?.error === "string" && res.error.length > 0 ? res.error : "无法启动录音");
        return;
      }
      const nextSnap: RecordingStatusSnapshot = {
        ...DEFAULT_IDLE_STATUS,
        ok: true,
        active: true,
        paused: false,
        sessionId: typeof res.sessionId === "string" ? res.sessionId : "",
        outputPath: typeof res.outputPath === "string" ? res.outputPath : "",
        relatedPhotoPath: isMemo && boundPhotoPath() != null ? boundPhotoPath()! : "",
        sampleRate: typeof res.sampleRate === "number" && res.sampleRate > 0 ? res.sampleRate : sampleRate(),
        channels: typeof res.channels === "number" && res.channels > 0 ? res.channels : 1,
      };
      rollingBars.set(new Array<number>(WAVEFORM_BAR_COUNT).fill(0.04));
      liveStatus.set(nextSnap);
      recorderLiveSummary.set(nextSnap);
      startDialogPoller();
    };

    const syncRes = callNativeBridge(studio, "startRecording", [JSON.stringify(payload)], (asyncRes) => {
      onStarted(asyncRes);
    });
    if (syncRes != null) {
      onStarted(syncRes);
    }
  };

  const handleTogglePause = () => {
    if (!isSessionActive() || busyAction()) return;
    const studio = getMediaStudio();
    if (studio == null) return;
    const method = isSessionPaused() ? "resumeRecording" : "pauseRecording";
    const targetPaused = !isSessionPaused();
    const applyToggle = (res: Record<string, any> | null) => {
      if (res != null && res.ok === false) {
        if (typeof res.error === "string" && res.error.length > 0) errorText.set(res.error);
        return;
      }
      const updated = { ...liveStatus(), paused: targetPaused };
      liveStatus.set(updated);
      recorderLiveSummary.set(updated);
    };
    const syncRes = callNativeBridge(studio, method, [], applyToggle);
    if (syncRes != null) applyToggle(syncRes);
  };

  const finishRecording = (discard: boolean) => {
    if (!isSessionActive() || busyAction()) return;
    const studio = getMediaStudio();
    if (studio == null || typeof studio.stopRecording !== "function") return;
    stopDialogPoller();
    busyAction.set(true);

    const sp = selectedSpecies();
    const reqPayload: Record<string, unknown> = {
      discard,
    };
    if (!discard) {
      if (sp?.cnName) reqPayload.speciesCn = sp.cnName;
      if (sp?.latinName) reqPayload.speciesLatin = sp.latinName;
      if (highPassHz() > 0) reqPayload.highPassHz = highPassHz();
      reqPayload.normalize = normalizeGain();
    }

    const onStopped = (res: Record<string, any> | null) => {
      busyAction.set(false);
      stopGlobalStatusPoller();
      const idleSnap = { ...DEFAULT_IDLE_STATUS };
      liveStatus.set(idleSnap);
      recorderLiveSummary.set(idleSnap);
      rollingBars.set(new Array<number>(WAVEFORM_BAR_COUNT).fill(0));

      if (res == null || res.ok === false) {
        errorText.set(typeof res?.error === "string" && res.error.length > 0 ? res.error : "录音保存失败");
        return;
      }
      if (discard || res.discarded === true) {
        errorText.set("");
        return;
      }

      const savedPath = typeof res.savedPath === "string" ? res.savedPath : "";
      const fileName =
        typeof res.fileName === "string" && res.fileName.length > 0
          ? res.fileName
          : baseNameOf(savedPath);
      lastSaved.set({
        savedPath,
        fileName,
        durationSec: typeof res.durationSec === "number" ? res.durationSec : 0,
        sizeBytes: typeof res.sizeBytes === "number" ? res.sizeBytes : 0,
        speciesCn: sp?.cnName,
        speciesLatin: sp?.latinName,
      });
      voiceMemoRevision.set(voiceMemoRevision() + 1);
      triggerLibraryRescan();
    };

    const syncRes = callNativeBridge(studio, "stopRecording", [JSON.stringify(reqPayload)], onStopped);
    if (syncRes != null) {
      onStopped(syncRes);
    }
  };

  const handleOpenSavedInPreview = () => {
    const saved = lastSaved();
    if (saved == null || !saved.savedPath) return;
    audition.stop();

    const stateApi = getStateApi();
    const taskApi = getTaskApi();
    const savedDir = dirNameOf(saved.savedPath);
    const curDir = readCurrentLibraryDir();
    if (!curDir && savedDir) {
      callNativeBridge(taskApi, "openDirectory", [JSON.stringify({ path: savedDir, recursive: false })]);
    } else {
      callNativeBridge(taskApi, "rescan", []);
    }
    callNativeBridge(taskApi, "drainCommits", []);

    const itemsRes = callNativeBridge(stateApi, "items", [0, 5000]);
    if (itemsRes != null && Array.isArray(itemsRes.items)) {
      const hit = itemsRes.items.find(
        (it: any) =>
          it != null &&
          (it.path === saved.savedPath || it.name === saved.fileName),
      );
      if (hit != null && typeof hit.index === "number") {
        callNativeBridge(stateApi, "dispatch", [JSON.stringify({ kind: "SelectSingle", index: hit.index })]);
      }
    }
    callNativeBridge(stateApi, "dispatch", [JSON.stringify({ kind: "SetViewMode", mode: "preview" })]);
    props.onClose();
  };

  const handleRecordNext = () => {
    audition.stop();
    lastSaved.set(null);
    errorText.set("");
  };

  return (
    <DialogFrame
      testID="audio-recorder-dialog"
      title="鸟鸣录音"
      size="lg"
      cancelLabel="关闭"
      hint={errorText()}
      onClose={() => {
        audition.stop();
        props.onClose();
      }}
      actions={
        <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
          <Button
            testID="recorder-btn-discard"
            size="sm"
            variant="ghost"
            icon="trash"
            label="丢弃"
            disabled={!isSessionActive() || busyAction()}
            onPress={() => finishRecording(true)}
          />
          <Button
            testID="recorder-btn-pause"
            size="sm"
            variant="secondary"
            label={isSessionPaused() ? "继续" : "暂停"}
            disabled={!isSessionActive() || busyAction()}
            onPress={handleTogglePause}
          />
          <Button
            testID="recorder-btn-stop"
            size="sm"
            variant="secondary"
            icon="check"
            label="完成保存"
            disabled={!isSessionActive() || busyAction()}
            onPress={() => finishRecording(false)}
          />
          <Button
            testID="recorder-btn-start"
            size="sm"
            variant="primary"
            icon="dot"
            label="开始录音"
            busy={busyAction() && !isSessionActive()}
            disabled={isSessionActive() || busyAction()}
            onPress={handleStartRecording}
          />
        </View>
      }
    >
      <View style={{ flexDirection: "column", gap: 6, minWidth: 0 }}>
        {/* 1. 录音作用域与存储目标栏 */}
        <View
          style={{
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 8,
            minWidth: 0,
          }}
        >
          <SegmentedControl<RecorderScopeMode>
            testID="recorder-mode-switch"
            ariaLabel="录音模式"
            value={scopeMode()}
            onChange={onModeChange}
            options={[
              { value: "standalone", label: "独立鸟鸣", disabled: isSessionActive() },
              { value: "photo_memo", label: "照片声记", disabled: !canUsePhotoMemo() || isSessionActive() },
            ]}
          />
          <View
            style={{
              flex: 1,
              minWidth: 0,
              flexDirection: "row",
              alignItems: "center",
              justifyContent: "flex-end",
              gap: 4,
            }}
          >
            <Icon
              name={scopeMode() === "photo_memo" ? "link" : "folder"}
              size={12}
              color={token("muted-foreground")}
            />
            <Text
              testID="recorder-target-summary"
              style={[
                textStyle("caption", "muted-foreground"),
                { flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis-middle" },
              ]}
            >
              {targetSummaryText()}
            </Text>
          </View>
        </View>

        {/* 2. 输入源与声学后处理参数区 */}
        <View style={insetSurface({ padding: 8, gap: 6 })}>
          <View
            style={{
              flexDirection: "row",
              flexWrap: "wrap",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 6,
            }}
          >
            <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 4, flex: 1, minWidth: 0 }}>
              <Text style={[textStyle("caption", "muted-foreground", "600"), { marginRight: 2 }]}>{"输入"}</Text>
              <Each of={devices()} key={(dev, idx) => dev.id + ":" + String(idx)}>
                {(dev, idx) => {
                  const active = () => selectedDeviceId() === dev().id;
                  return (
                    <Button
                      testID={"recorder-device-" + String(idx())}
                      size="sm"
                      variant={active() ? "primary" : "secondary"}
                      label={dev().label}
                      disabled={isSessionActive()}
                      onPress={() => selectedDeviceId.set(dev().id)}
                    />
                  );
                }}
              </Each>
              <IconButton
                testID="recorder-refresh-devices"
                size="sm"
                icon="refresh"
                label="刷新输入设备"
                disabled={isSessionActive()}
                onPress={onRefreshDevices}
              />
            </View>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexShrink: 0 }}>
              <Button
                testID="recorder-sr-48000"
                size="sm"
                variant={sampleRate() === 48000 ? "primary" : "secondary"}
                label="48 kHz"
                disabled={isSessionActive()}
                onPress={() => sampleRate.set(48000)}
              />
              <Button
                testID="recorder-sr-44100"
                size="sm"
                variant={sampleRate() === 44100 ? "primary" : "secondary"}
                label="44.1 kHz"
                disabled={isSessionActive()}
                onPress={() => sampleRate.set(44100)}
              />
            </View>
          </View>

          <View
            style={{
              flexDirection: "row",
              flexWrap: "wrap",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 6,
              paddingTop: 4,
              borderTopWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("pitta-row-border"),
            }}
          >
            <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
              <Text style={[textStyle("caption", "muted-foreground", "600"), { marginRight: 2 }]}>{"低切滤风噪"}</Text>
              <Button
                testID="recorder-hp-0"
                size="sm"
                variant={highPassHz() === 0 ? "primary" : "secondary"}
                label="关闭"
                onPress={() => highPassHz.set(0)}
              />
              <Button
                testID="recorder-hp-250"
                size="sm"
                variant={highPassHz() === 250 ? "primary" : "secondary"}
                label="250 Hz"
                onPress={() => highPassHz.set(250)}
              />
              <Button
                testID="recorder-hp-500"
                size="sm"
                variant={highPassHz() === 500 ? "primary" : "secondary"}
                label="500 Hz"
                onPress={() => highPassHz.set(500)}
              />
            </View>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
              <Text style={textStyle("caption", "muted-foreground", "600")}>{"自动增益归一"}</Text>
              <Button
                testID="recorder-normalize-toggle"
                size="sm"
                variant={normalizeGain() ? "primary" : "secondary"}
                label="-1 dBFS"
                onPress={() => normalizeGain.set(!normalizeGain())}
              />
            </View>
          </View>
        </View>

        {/* 3. 实时声学示波与电平舞台 */}
        <View
          testID="recorder-live-stage"
          style={{
            flexDirection: "column",
            padding: 8,
            gap: 6,
            borderRadius: RADIUS.outer,
            backgroundColor: token("zone-a-well"),
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: liveStatus().clipping ? token("pitta-danger") : token("border"),
          }}
        >
          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
            <View style={{ flexDirection: "row", alignItems: "baseline", gap: 8 }}>
              <Text
                testID="recorder-clock"
                style={{
                  fontSize: 20,
                  fontWeight: "700",
                  color: liveStatus().clipping
                    ? token("pitta-danger")
                    : isSessionActive() && !isSessionPaused()
                      ? token("primary")
                      : token("foreground"),
                  fontVariant: ["tabular-nums"],
                }}
              >
                {formatRecorderTenths(liveStatus().elapsedMs)}
              </Text>
              <Text
                testID="recorder-format-meta"
                style={[textStyle("caption", "muted-foreground"), { fontVariant: ["tabular-nums"] }]}
              >
                {formatMetaText()}
              </Text>
            </View>
            <Badge
              testID="recorder-state-badge"
              tone={stateBadgeSpec().tone}
              label={stateBadgeSpec().label}
            />
          </View>

          <View
            testID="recorder-live-waveform"
            style={{
              height: 52,
              flexDirection: "row",
              alignItems: "center",
              gap: 2,
              paddingHorizontal: 4,
              borderRadius: RADIUS.inner,
              backgroundColor: token("background"),
              borderWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("pitta-row-border"),
            }}
          >
            <Each of={rollingBars()} key="index">
              {(amp) => {
                const barH = () => Math.max(3, Math.round(clamp01(amp()) * 44));
                const barColor = () =>
                  liveStatus().clipping
                    ? token("pitta-danger")
                    : isSessionActive()
                      ? token("primary")
                      : token("muted-foreground");
                return (
                  <View
                    style={{
                      flex: 1,
                      height: barH(),
                      borderRadius: 1.5,
                      backgroundColor: barColor(),
                      opacity: isSessionActive() ? 0.92 : 0.3,
                    }}
                  />
                );
              }}
            </Each>
          </View>

          <View
            testID="recorder-vu-meter"
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: 8,
              height: 18,
            }}
          >
            <Text style={[textStyle("caption", "muted-foreground", "600"), { flexShrink: 0 }]}>{"电平"}</Text>
            <View
              style={{
                flex: 1,
                height: 6,
                borderRadius: 3,
                backgroundColor: token("pitta-slider"),
                overflow: "hidden",
              }}
            >
              <View
                testID="recorder-vu-fill"
                style={{
                  width: `${vuPercent()}%`,
                  height: 6,
                  borderRadius: 3,
                  backgroundColor: liveStatus().clipping
                    ? token("pitta-danger")
                    : (liveStatus().peakDb ?? -90) > -6
                      ? token("pitta-warning")
                      : token("primary"),
                }}
              />
            </View>
            <Text
              testID="recorder-vu-db"
              style={[
                textStyle("caption", liveStatus().clipping ? "danger" : "muted-foreground"),
                { minWidth: 120, textAlign: "right", flexShrink: 0, numberOfLines: 1, fontVariant: ["tabular-nums"] },
              ]}
            >
              {dbReadoutText()}
            </Text>
          </View>
        </View>

        {/* 4. 内联鸟种一键预标 */}
        <View style={insetSurface({ padding: 8, gap: 6 })}>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 6, minWidth: 0 }}>
            <Text style={[textStyle("caption", "muted-foreground", "600"), { flexShrink: 0 }]}>{"物种标注"}</Text>
            <View style={{ flex: 1, minWidth: 120 }}>
              <CompositeInput
                testID="recorder-species-search"
                size="sm"
                value={speciesQuery()}
                placeholder="检索鸟种名录"
                label="物种检索"
                onChange={onSpeciesSearch}
              />
            </View>
            <If when={selectedSpecies() != null}>
              {() => (
                <View
                  testID="recorder-species-selected"
                  style={{
                    height: 26,
                    paddingHorizontal: 8,
                    borderRadius: RADIUS.inner,
                    flexDirection: "row",
                    alignItems: "center",
                    gap: 4,
                    backgroundColor: token("selection"),
                    borderWidth: HAIRLINE,
                    borderStyle: "solid",
                    borderColor: token("primary"),
                    flexShrink: 0,
                  }}
                >
                  <Text style={textStyle("caption", "primary", "600")}>
                    {selectedSpecies()?.cnName ?? "-"}
                  </Text>
                  <View
                    testID="recorder-species-clear"
                    accessible
                    role="button"
                    focusable
                    accessibilityLabel="清除物种"
                    onPress={() => selectedSpecies.set(null)}
                    style={{ width: 16, height: 16, alignItems: "center", justifyContent: "center" }}
                    focusStyle={shellFocus()}
                  >
                    <Icon name="close" size={11} color={token("primary")} />
                  </View>
                </View>
              )}
            </If>
          </View>

          <If when={speciesHits().length > 0}>
            <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 4 }}>
              <Each of={speciesHits()} key={(sp, idx) => sp.cnName + ":" + sp.latinName + ":" + String(idx)}>
                {(sp, idx) => {
                  const picked = () => selectedSpecies()?.cnName === sp().cnName;
                  return (
                    <View
                      testID={"recorder-species-chip-" + String(idx())}
                      accessible
                      role="button"
                      focusable
                      accessibilityLabel={sp().cnName}
                      accessibilityState={{ selected: picked() }}
                      onPress={() =>
                        selectedSpecies.set(picked() ? null : { cnName: sp().cnName, latinName: sp().latinName })
                      }
                      style={{
                        height: 22,
                        paddingHorizontal: 7,
                        borderRadius: RADIUS.inner,
                        alignItems: "center",
                        justifyContent: "center",
                        backgroundColor: picked() ? token("selection") : token("card"),
                        borderWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: picked() ? token("primary") : token("border"),
                      }}
                      hoverStyle={{ backgroundColor: picked() ? token("selection") : token("accent") }}
                      focusStyle={shellFocus()}
                    >
                      <Text style={textStyle("caption", picked() ? "primary" : "foreground", picked() ? "600" : "400")}>
                        {sp().cnName}
                      </Text>
                    </View>
                  );
                }}
              </Each>
            </View>
          </If>
        </View>

        {/* 5. 保存后即时试听条 */}
        <If when={lastSaved() != null}>
          {() => {
            const saved = () => lastSaved()!;
            const isPlayingSaved = () => audition.activePath() === saved().savedPath && audition.playing();
            return (
              <View
                testID="recorder-last-saved"
                style={[
                  cardSurface({ padding: 8, gap: 6 }),
                  { flexDirection: "row", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between" },
                ]}
              >
                <View style={{ flexDirection: "row", alignItems: "center", gap: 6, flex: 1, minWidth: 0 }}>
                  <Button
                    testID="recorder-audition-play"
                    size="sm"
                    variant="primary"
                    icon="play"
                    label={isPlayingSaved() ? "暂停" : "试听"}
                    onPress={() => audition.toggle(saved().savedPath)}
                  />
                  <View style={{ flex: 1, minWidth: 0, flexDirection: "column", gap: 1 }}>
                    <Text
                      style={[
                        textStyle("label", "foreground", "600"),
                        { numberOfLines: 1, textOverflow: "ellipsis" },
                      ]}
                    >
                      {saved().fileName || "-"}
                    </Text>
                    <Text
                      style={[
                        textStyle("caption", "muted-foreground"),
                        { fontVariant: ["tabular-nums"], numberOfLines: 1 },
                      ]}
                    >
                      {formatCompactClock(saved().durationSec) +
                        " / " +
                        formatMediaBytes(saved().sizeBytes) +
                        (saved().speciesCn ? " / " + saved().speciesCn : "")}
                    </Text>
                  </View>
                </View>
                <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexShrink: 0 }}>
                  <Button
                    testID="recorder-open-in-preview"
                    size="sm"
                    variant="secondary"
                    label="在预览中打开"
                    onPress={handleOpenSavedInPreview}
                  />
                  <Button
                    testID="recorder-record-next"
                    size="sm"
                    variant="ghost"
                    label="继续录下一段"
                    onPress={handleRecordNext}
                  />
                </View>
              </View>
            );
          }}
        </If>
      </View>
    </DialogFrame>
  );
}
