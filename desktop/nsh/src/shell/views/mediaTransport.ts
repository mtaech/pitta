// 多模态视频与鸟声音频播放传输层纯函数（零副作用、可独立单测）：
// 路径转 file:// URI、十分位毫秒时钟、逐帧(1/25s)/秒级步进、倍速循环、A-B 区间状态机与声学遥测格式化。

export const VIDEO_FRAME_STEP_SEC = 1 / 25;
export const AUDIO_SKIP_STEP_SEC = 2;
export const MIN_AB_LOOP_SPAN_SEC = 0.15;

export const VIDEO_PLAYBACK_RATES = [0.25, 0.5, 1, 1.5, 2] as const;
export const AUDIO_PLAYBACK_RATES = [0.5, 0.75, 1, 1.25, 1.5] as const;

export type AbLoopRange = {
  a: number | null;
  b: number | null;
};

export const EMPTY_AB_LOOP: AbLoopRange = { a: null, b: null };

export type MediaProbeTelemetry = {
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

const PASSTHROUGH_URI_RE = /^(?:file|https?|asset|data):/i;
const WINDOWS_DRIVE_RE = /^([A-Za-z]:)(?:\/(.*))?$/;

function encodePathSegments(pathPart: string, preserveDots = false): string {
  return pathPart
    .split("/")
    .map((seg) => {
      if (seg.length === 0) return "";
      if (preserveDots && (seg === "." || seg === "..")) return seg;
      return encodeURIComponent(seg);
    })
    .join("/");
}

/**
 * 将本地绝对/盘符路径（如 `/a/b/c.mp4`、`G:/a/b.wav`、`G:\a\b.wav`）转换为合法 `file://` URI，
 * 安全编码空格、`#`、`?`、`%` 等特殊字符；对已带 `file:`、`http:`、`https:`、`asset:`、`data:` 的 URI 原样透传。
 */
export function pathToMediaUri(rawPath: string): string {
  if (typeof rawPath !== "string" || rawPath.trim().length === 0) {
    return "";
  }
  if (PASSTHROUGH_URI_RE.test(rawPath)) {
    return rawPath;
  }
  const normalized = rawPath.replace(/\\/g, "/");
  if (normalized.startsWith("//")) {
    const withoutSlashes = normalized.slice(2);
    const slashIdx = withoutSlashes.indexOf("/");
    if (slashIdx < 0) {
      return "file://" + encodeURIComponent(withoutSlashes);
    }
    const host = withoutSlashes.slice(0, slashIdx);
    const rest = withoutSlashes.slice(slashIdx);
    return "file://" + host + encodePathSegments(rest);
  }
  const winMatch = WINDOWS_DRIVE_RE.exec(normalized);
  if (winMatch != null) {
    const drive = winMatch[1];
    const rest = winMatch[2] ?? "";
    return rest.length > 0 ? `file:///${drive}/${encodePathSegments(rest)}` : `file:///${drive}/`;
  }
  if (normalized.startsWith("/")) {
    return "file://" + encodePathSegments(normalized);
  }
  return encodePathSegments(normalized, true);
}

function pad2(n: number): string {
  return n < 10 ? "0" + String(n) : String(n);
}

/**
 * 格式化媒体播放时钟（如 `01:24.3` 或 `01:24`，>=1h 自动扩展为 `HH:MM:SS`）。
 * 输入为 `null`、`undefined` 或 `NaN`/`Infinity` 时统一返回 `"00:00"`。
 */
export function formatMediaClock(sec: number | null | undefined, withTenths = false): string {
  if (sec == null || typeof sec !== "number" || !Number.isFinite(sec)) {
    return "00:00";
  }
  const clamped = Math.max(0, sec);
  if (withTenths) {
    const totalTenths = Math.round(clamped * 10);
    const tenths = totalTenths % 10;
    const wholeSec = Math.floor(totalTenths / 10);
    const s = wholeSec % 60;
    const totalMin = Math.floor(wholeSec / 60);
    const m = totalMin % 60;
    const h = Math.floor(totalMin / 60);
    if (h > 0) {
      return `${pad2(h)}:${pad2(m)}:${pad2(s)}.${tenths}`;
    }
    return `${pad2(m)}:${pad2(s)}.${tenths}`;
  }
  const wholeSec = Math.floor(clamped + 1e-7);
  const s = wholeSec % 60;
  const totalMin = Math.floor(wholeSec / 60);
  const m = totalMin % 60;
  const h = Math.floor(totalMin / 60);
  if (h > 0) {
    return `${pad2(h)}:${pad2(m)}:${pad2(s)}`;
  }
  return `${pad2(m)}:${pad2(s)}`;
}

/**
 * 按给定增量 `delta`（如逐帧 `±0.04s` 或音频 `±2s`）步进播放时间并夹紧到有效区间。
 * 若 `loopRange` 已闭合（`a != null && b != null`），步进范围同时约束在 `[a, b]` 内以便逐帧检视鸟类振翅选段。
 */
export function stepMediaTime(
  current: number,
  duration: number,
  delta: number,
  loopRange?: { a: number | null; b: number | null },
): number {
  const cur = Number.isFinite(current) ? Math.max(0, current) : 0;
  const step = Number.isFinite(delta) ? delta : 0;
  const hasDuration = Number.isFinite(duration) && duration >= 0;
  let minBound = 0;
  let maxBound = hasDuration ? duration : Number.POSITIVE_INFINITY;

  if (
    loopRange != null &&
    loopRange.a != null &&
    loopRange.b != null &&
    Number.isFinite(loopRange.a) &&
    Number.isFinite(loopRange.b)
  ) {
    const lo = Math.max(0, Math.min(loopRange.a, loopRange.b));
    const hi = Math.max(lo, Math.max(loopRange.a, loopRange.b));
    minBound = hasDuration ? Math.min(lo, duration) : lo;
    maxBound = hasDuration ? Math.min(hi, duration) : hi;
  }

  const raw = cur + step;
  const clamped = Math.min(maxBound, Math.max(minBound, raw));
  return Math.round(clamped * 1e6) / 1e6;
}

/**
 * 循环切换播放倍速：
 * - 视频：`0.25 -> 0.5 -> 1 -> 1.5 -> 2 -> 0.25`（适配高速振翅慢动作检视）
 * - 音频：`0.5 -> 0.75 -> 1 -> 1.25 -> 1.5 -> 0.5`（适配鸣禽快速颤音慢放辨识）
 */
export function nextPlaybackRate(current: number, kind: "video" | "audio"): number {
  const rates: readonly number[] = kind === "audio" ? AUDIO_PLAYBACK_RATES : VIDEO_PLAYBACK_RATES;
  if (!Number.isFinite(current)) return 1;
  const idx = rates.findIndex((r) => Math.abs(r - current) < 1e-3);
  if (idx < 0) return 1;
  return rates[(idx + 1) % rates.length];
}

/**
 * 推进 A-B 循环选段三态状态机：
 * `无选段 -> 记录 A 点 -> 记录 B 点（若 B < A 自动互换，并保证最小 0.15s 跨度） -> 清除选段`。
 */
export function advanceAbLoop(
  cur: { a: number | null; b: number | null },
  nowSec: number,
  duration: number,
): { a: number | null; b: number | null } {
  const hasDur = Number.isFinite(duration) && duration > 0;
  const clamp = (t: number): number => {
    const safe = Number.isFinite(t) ? Math.max(0, t) : 0;
    return hasDur ? Math.min(duration, safe) : safe;
  };
  const roundMs = (t: number): number => Math.round(t * 1000) / 1000;

  if (cur.a == null || !Number.isFinite(cur.a)) {
    return { a: roundMs(clamp(nowSec)), b: null };
  }
  if (cur.b == null || !Number.isFinite(cur.b)) {
    const first = clamp(cur.a);
    const second = clamp(nowSec);
    let start = Math.min(first, second);
    let end = Math.max(first, second);
    if (end - start < MIN_AB_LOOP_SPAN_SEC) {
      end = start + MIN_AB_LOOP_SPAN_SEC;
      if (hasDur && end > duration) {
        end = duration;
        start = Math.max(0, end - MIN_AB_LOOP_SPAN_SEC);
      }
    }
    return { a: roundMs(start), b: roundMs(end) };
  }
  return { a: null, b: null };
}

/**
 * 将指针在进度条/频谱画布内的局部 X 坐标换算为归一化跳转比例 `0..1`。
 */
export function seekRatioFromPointer(localX: number, width: number): number {
  if (!Number.isFinite(localX) || !Number.isFinite(width) || width <= 0) {
    return 0;
  }
  const ratio = localX / width;
  if (ratio <= 0) return 0;
  if (ratio >= 1) return 1;
  return ratio;
}

export function formatPlaybackRate(rate: number): string {
  if (!Number.isFinite(rate) || rate <= 0) return "1.0×";
  if (Math.abs(rate - Math.round(rate)) < 1e-3) {
    return `${rate.toFixed(1)}×`;
  }
  const twoDec = rate.toFixed(2);
  return (twoDec.endsWith("0") ? rate.toFixed(1) : twoDec) + "×";
}

export function abLoopButtonLabel(loop: AbLoopRange): string {
  if (loop.a == null) return "A-B";
  if (loop.b == null) return "A→…";
  return "循环中";
}

/** 从 `mediaSummary`（如 `"MP4 视频  00:12  1920x1080"`）提取兜底秒数，供未完成探测前使用。 */
export function parseSummaryDurationSec(summary: string | null | undefined): number {
  if (typeof summary !== "string" || summary.length === 0) return 0;
  const match = /(?:^|\s)(?:(\d{1,2}):)?(\d{2}):(\d{2})(?:\.(\d))?(?:\s|$)/.exec(summary);
  if (!match) return 0;
  const h = match[1] ? parseInt(match[1], 10) : 0;
  const m = parseInt(match[2], 10);
  const s = parseInt(match[3], 10);
  const tenths = match[4] ? parseInt(match[4], 10) / 10 : 0;
  const total = h * 3600 + m * 60 + s + tenths;
  return Number.isFinite(total) && total > 0 ? total : 0;
}

export function normalizeWaveformPeaks(raw: unknown, targetBars = 96): number[] {
  if (!Array.isArray(raw) || raw.length === 0 || targetBars <= 0) return [];
  const clean: number[] = [];
  for (const item of raw) {
    const v = typeof item === "number" && Number.isFinite(item) ? Math.max(0, Math.min(1, item)) : 0;
    clean.push(v);
  }
  if (clean.length === targetBars) return clean;
  const out: number[] = [];
  for (let i = 0; i < targetBars; i += 1) {
    const idx = Math.min(clean.length - 1, Math.floor((i * clean.length) / targetBars));
    out.push(clean[idx]);
  }
  return out;
}

function posNumOrNull(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) && v > 0 ? v : null;
}

function finiteNumOrNull(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) ? v : null;
}

function strOrNull(v: unknown): string | null {
  return typeof v === "string" && v.trim().length > 0 ? v.trim() : null;
}

export function normalizeMediaProbe(raw: unknown): MediaProbeTelemetry | null {
  if (raw == null || typeof raw !== "object") return null;
  const rec = raw as Record<string, unknown>;
  if (rec.ok === false) return null;
  return {
    durationSec: posNumOrNull(rec.durationSec),
    width: posNumOrNull(rec.width),
    height: posNumOrNull(rec.height),
    fps: posNumOrNull(rec.fps),
    videoCodec: strOrNull(rec.videoCodec),
    audioCodec: strOrNull(rec.audioCodec),
    sampleRate: posNumOrNull(rec.sampleRate),
    channels: posNumOrNull(rec.channels),
    bitDepth: posNumOrNull(rec.bitDepth),
    bitrateKbps: posNumOrNull(rec.bitrateKbps),
    dominantFreqHz: posNumOrNull(rec.dominantFreqHz),
    peakDb: finiteNumOrNull(rec.peakDb),
    waveformPeaks: normalizeWaveformPeaks(rec.waveformPeaks, 96),
  };
}

/**
 * 格式化紧凑声学遥测摘要行（如 `48.0 kHz · 16-bit · 主频 4.2 kHz · 峰值 -2.8 dB`）；空字段显示 `"-"`。
 */
export function formatAcousticTelemetry(probe: MediaProbeTelemetry | null | undefined, kind: "video" | "audio"): string {
  if (probe == null) return "";
  if (kind === "video") {
    const parts: string[] = [];
    if (probe.fps != null) {
      parts.push(`${Number.isInteger(probe.fps) ? probe.fps : probe.fps.toFixed(1)} fps`);
    }
    if (probe.videoCodec != null) {
      parts.push(probe.videoCodec.toUpperCase());
    }
    if (probe.sampleRate != null) {
      parts.push(`${(probe.sampleRate / 1000).toFixed(1)} kHz`);
    }
    if (probe.peakDb != null) {
      parts.push(`峰值 ${probe.peakDb.toFixed(1)} dB`);
    }
    return parts.join(" · ");
  }
  const sr = probe.sampleRate != null ? `${(probe.sampleRate / 1000).toFixed(1)} kHz` : "-";
  const depth =
    probe.bitDepth != null
      ? `${Math.round(probe.bitDepth)}-bit`
      : probe.audioCodec != null
        ? probe.audioCodec.toUpperCase()
        : "-";
  const dom =
    probe.dominantFreqHz != null
      ? probe.dominantFreqHz >= 1000
        ? `主频 ${(probe.dominantFreqHz / 1000).toFixed(1)} kHz`
        : `主频 ${Math.round(probe.dominantFreqHz)} Hz`
      : "主频 -";
  const peak = probe.peakDb != null ? `峰值 ${probe.peakDb.toFixed(1)} dB` : "峰值 -";
  return `${sr} · ${depth} · ${dom} · ${peak}`;
}
