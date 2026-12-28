// 视频与鸟声音频多模态主预览舞台：
// 支持内嵌原生 <Video> 播放（0.25×~2× 振翅慢放、±1帧逐帧步进、A-B 循环、一键抓帧入库）
// 与鸟鸣 <AudioPlayer> 同步声纹频谱舞台（动态播放游标、A-B 选段裁剪、300Hz 低切降噪、一键唤起鸟鸣录音），
// 同时 100% 兼容原有海报/频谱预览、物种标注、双击外部播放与底部紧凑 HUD。
import {
  AudioPlayer,
  Canvas,
  cleanup,
  computed,
  effect,
  Image,
  MediaSession,
  signal,
  Text,
  token,
  View,
  Video,
  type CanvasRenderingContext2D,
  type CanvasSize,
  type PressEvent,
  type VideoRef,
} from "nsh";
import * as PittaNative from "pitta-native";
import { Icon } from "../../kit";
import { HAIRLINE, hudShadow, RADIUS, TEXT } from "../../kit/tokens";
import { shellFocus, textStyle, type ViewingCanvasTokens } from "../style";
import {
  abLoopButtonLabel,
  advanceAbLoop,
  AUDIO_SKIP_STEP_SEC,
  EMPTY_AB_LOOP,
  formatAcousticTelemetry,
  formatMediaClock,
  formatPlaybackRate,
  nextPlaybackRate,
  normalizeMediaProbe,
  parseSummaryDurationSec,
  pathToMediaUri,
  seekRatioFromPointer,
  stepMediaTime,
  VIDEO_FRAME_STEP_SEC,
  type AbLoopRange,
  type MediaProbeTelemetry,
} from "./mediaTransport";

const DOUBLE_CLICK_MS = 350;

const getMediaStudio = (): Record<string, any> | null =>
  (PittaNative as Record<string, any>).MediaStudioApi ?? null;
const getTaskApi = (): Record<string, any> | null =>
  (PittaNative as Record<string, any>).TaskApi ?? null;
const getStateApi = (): Record<string, any> | null =>
  (PittaNative as Record<string, any>).StateApi ?? null;

async function resolveBridgeResult(raw: unknown): Promise<Record<string, any> | null> {
  try {
    const val =
      raw != null && typeof (raw as { then?: unknown }).then === "function"
        ? await (raw as PromiseLike<unknown>)
        : raw;
    if (val == null) return null;
    if (typeof val === "string") {
      const parsed = JSON.parse(val);
      return parsed != null && typeof parsed === "object" ? (parsed as Record<string, any>) : null;
    }
    return typeof val === "object" ? (val as Record<string, any>) : null;
  } catch {
    return null;
  }
}

function fileBaseName(rawPath: string | null | undefined): string {
  if (typeof rawPath !== "string" || rawPath.length === 0) return "-";
  const slash = rawPath.replace(/\\/g, "/");
  const idx = slash.lastIndexOf("/");
  return idx >= 0 ? slash.slice(idx + 1) || rawPath : rawPath;
}

function readLayoutWidth(e: { bounds?: { size?: { width?: number }; width?: number } } | null | undefined): number {
  const sw = e?.bounds?.size?.width;
  if (typeof sw === "number" && Number.isFinite(sw) && sw > 0) return sw;
  const bw = e?.bounds?.width;
  if (typeof bw === "number" && Number.isFinite(bw) && bw > 0) return bw;
  return 0;
}

export type MediaPreviewKind = "video" | "audio";

export type MediaPreviewItem = {
  index: number;
  name?: string;
  path?: string;
  mediaKind: MediaPreviewKind;
  mediaSummary?: string | null;
  taxonName?: string | null;
  mediaPreviewPath?: string | null;
  mediaPreviewLoading?: boolean;
  mediaPreviewFailed?: boolean;
};

type ItemPlaybackSession = {
  key: string;
  playing: boolean;
  currentTime: number;
  loadedDuration: number;
  rate: number;
  abLoop: AbLoopRange;
  videoMounted: boolean;
  videoLoaded: boolean;
  fallbackNotice: string | null;
  feedback: string | null;
  busyAction: "capture" | "trim" | "highpass" | null;
  probe: MediaProbeTelemetry | null;
};

function createInitialSession(key: string): ItemPlaybackSession {
  return {
    key,
    playing: false,
    currentTime: 0,
    loadedDuration: 0,
    rate: 1,
    abLoop: EMPTY_AB_LOOP,
    videoMounted: false,
    videoLoaded: false,
    fallbackNotice: null,
    feedback: null,
    busyAction: null,
    probe: null,
  };
}

export function MediaPreviewStage(props: {
  item: () => MediaPreviewItem;
  thumbBackdrop: () => string | null;
  canvas: () => ViewingCanvasTokens;
  lightsOut: () => string;
  onRequestMediaPreview: (item: MediaPreviewItem) => void;
  onPlayExternal: (item: MediaPreviewItem) => void;
  onOpenSpeciesCorrect: () => void;
  onBackGrid: () => void;
  onPrev: () => void;
  onNext: () => void;
  onContextMenu: (e: { pagePosition?: { x?: number; y?: number } }) => void;
}) {
  let lastRequestedPath = "";
  let lastProbedKey = "";
  let lastCanvasPressAt = 0;
  let stageCanvasWidth = 0;
  let timelineWidth = 0;
  let videoRef: VideoRef | null = null;

  let activeAudio: {
    key: string;
    uri: string;
    player: AudioPlayer;
    unsubs: Array<() => void>;
  } | null = null;
  let syntheticClockTimer: ReturnType<typeof setInterval> | null = null;

  // 按媒体项 key 隔离会话状态：切换照片时通过 computed 即时派生干净初值，零同步 signal.set。
  const sessionState = signal<ItemPlaybackSession>(createInitialSession(""));
  const volume = signal<number>(1);
  const muted = signal<boolean>(false);
  const loopEnabled = signal<boolean>(false);

  const itemKey = computed(() => {
    const cur = props.item();
    return `${cur.index}:${cur.mediaKind}:${cur.path ?? ""}`;
  });

  const active = computed(() => {
    const key = itemKey();
    const s = sessionState();
    return s.key === key ? s : createInitialSession(key);
  });

  const patchSession = (targetKey: string, patch: Partial<ItemPlaybackSession>) => {
    sessionState.update((prev) => {
      const base = prev.key === targetKey ? prev : createInitialSession(targetKey);
      return { ...base, ...patch, key: targetKey };
    });
  };

  const stopSyntheticClock = () => {
    if (syntheticClockTimer != null) {
      clearInterval(syntheticClockTimer);
      syntheticClockTimer = null;
    }
  };

  const clearMediaSessionSafe = () => {
    try {
      MediaSession.playbackState = "none";
      MediaSession.metadata = null;
      MediaSession.setActionHandler("play", null);
      MediaSession.setActionHandler("pause", null);
      MediaSession.setActionHandler("stop", null);
    } catch {
      // 无 mediaSession 权限或无头测试环境下静默跳过
    }
  };

  const disposeActiveAudio = () => {
    stopSyntheticClock();
    if (!activeAudio) return;
    const prev = activeAudio;
    activeAudio = null;
    for (const unsub of prev.unsubs) {
      try {
        unsub();
      } catch {
        // ignore
      }
    }
    try {
      prev.player.pause();
    } catch {
      // ignore
    }
    try {
      prev.player.dispose();
    } catch {
      // ignore
    }
  };

  cleanup(() => {
    videoRef = null;
    disposeActiveAudio();
    clearMediaSessionSafe();
  });

  const isAudio = () => props.item().mediaKind === "audio";
  const kindLabel = () => (isAudio() ? "音频" : "视频");
  const fileName = () => {
    const cur = props.item();
    return cur.name && cur.name.length > 0 ? cur.name : kindLabel();
  };
  const mediaUri = computed(() => pathToMediaUri(props.item().path ?? ""));
  const speciesName = () => {
    const raw = (props.item().taxonName ?? "").trim();
    return raw.length > 0 ? raw : null;
  };
  const speciesBtnLabel = () => (speciesName() != null ? "修正物种" : "标注物种");
  const previewSrc = () => {
    const cur = props.item();
    if (cur.mediaPreviewPath && cur.mediaPreviewPath.length > 0) return cur.mediaPreviewPath;
    const thumb = props.thumbBackdrop();
    return thumb && thumb.length > 0 ? thumb : "";
  };
  const isLoading = () => {
    const cur = props.item();
    if (cur.mediaPreviewFailed) return false;
    if (cur.mediaPreviewLoading) return true;
    return !cur.mediaPreviewPath;
  };
  const placeholderText = () => {
    const cur = props.item();
    if (cur.mediaPreviewFailed) return "无法生成预览";
    return isAudio() ? "生成频谱中" : "提取海报中";
  };
  const loadingPillText = () => (isAudio() ? "生成频谱中" : "提取海报中");
  const summaryText = () => (props.item().mediaSummary ?? "").trim();
  const hudOpacity = () => (props.lightsOut() === "blackout" ? 0 : props.lightsOut() === "dim" ? 0.2 : 1);

  const playing = () => active().playing;
  const currentTime = () => active().currentTime;
  const rate = () => active().rate;
  const abLoop = () => active().abLoop;
  const hasAbRange = () => abLoop().a != null && abLoop().b != null;
  const videoActive = () => !isAudio() && active().videoMounted;
  const videoLoaded = () => active().videoLoaded;
  const fallbackNotice = () => active().fallbackNotice;
  const feedbackText = () => active().feedback;
  const busyAction = () => active().busyAction;
  const probeData = () => active().probe;
  const waveformPeaks = () => probeData()?.waveformPeaks ?? [];

  const effectiveDuration = computed(() => {
    const s = active();
    const probed = s.probe?.durationSec ?? 0;
    if (probed > 0 && Number.isFinite(probed)) return probed;
    if (s.loadedDuration > 0 && Number.isFinite(s.loadedDuration)) return s.loadedDuration;
    return parseSummaryDurationSec(props.item().mediaSummary);
  });

  const acousticTelemetry = computed(() =>
    formatAcousticTelemetry(probeData(), isAudio() ? "audio" : "video"),
  );

  const progressRatio = computed(() => {
    const dur = effectiveDuration();
    if (!(dur > 0)) return 0;
    return Math.max(0, Math.min(1, currentTime() / dur));
  });

  const progressPctStr = () => `${(progressRatio() * 100).toFixed(2)}%`;

  // 游标限制在 0..99.4% 内，确保 2px 竖线在 overflow:hidden 画布最右端也绝不越界触发 clipped。
  const playheadPctStr = () => `${Math.min(99.4, progressRatio() * 99.4).toFixed(2)}%`;

  const abBandMetrics = computed(() => {
    const loop = abLoop();
    const dur = effectiveDuration();
    if (loop.a == null || !(dur > 0)) return null;
    const startPct = Math.max(0, Math.min(99.4, (loop.a / dur) * 100));
    if (loop.b == null) {
      return { left: `${startPct.toFixed(2)}%`, width: "0.4%", closed: false };
    }
    const endPct = Math.max(startPct, Math.min(100, (loop.b / dur) * 100));
    return {
      left: `${startPct.toFixed(2)}%`,
      width: `${Math.max(0.5, endPct - startPct).toFixed(2)}%`,
      closed: true,
    };
  });

  const clockLabel = computed(() => {
    const cur = formatMediaClock(currentTime(), true);
    const dur = effectiveDuration();
    const total = dur > 0 ? formatMediaClock(dur, true) : "00:00.0";
    return `${cur} / ${total}`;
  });

  const muteButtonLabel = () => {
    if (muted() || volume() <= 0.01) return "静音";
    if (volume() < 0.75) return "50%";
    return "100%";
  };

  // 切换到新媒体项：释放旧音频实例、按路径去重请求海报/频谱生成，并异步探测声学遥测与 96 段波形峰值。
  effect(() => {
    const cur = props.item();
    const key = itemKey();
    const p = cur.path ?? "";

    if (activeAudio != null && activeAudio.key !== key) {
      disposeActiveAudio();
    } else if (!isAudio()) {
      stopSyntheticClock();
    }
    if (isAudio()) {
      videoRef = null;
    }

    if (!p) return;

    if (!cur.mediaPreviewPath && !cur.mediaPreviewFailed && !cur.mediaPreviewLoading && lastRequestedPath !== p) {
      lastRequestedPath = p;
      props.onRequestMediaPreview(cur);
    }

    if (lastProbedKey !== key) {
      lastProbedKey = key;
      queueMicrotask(() => {
        if (itemKey() !== key) return;
        const studio = getMediaStudio();
        if (!studio || typeof studio.probeMedia !== "function") return;
        void resolveBridgeResult(studio.probeMedia(p)).then((res) => {
          if (itemKey() !== key) return;
          const normalized = normalizeMediaProbe(res);
          if (normalized != null) {
            patchSession(key, { probe: normalized });
          }
        });
      });
    }
  });

  const syncMediaSession = (isPlaying: boolean) => {
    try {
      MediaSession.metadata = {
        title: fileName(),
        artist: speciesName() ?? "Pitta",
      };
      MediaSession.playbackState = isPlaying ? "playing" : "paused";
    } catch {
      // ignore when capability is absent
    }
  };

  const startSyntheticAudioClock = (targetKey: string) => {
    stopSyntheticClock();
    syntheticClockTimer = setInterval(() => {
      if (itemKey() !== targetKey || !playing()) {
        stopSyntheticClock();
        return;
      }
      const dur = effectiveDuration();
      if (!(dur > 0)) return;
      const dt = 0.08 * rate();
      const loop = abLoop();
      let next = currentTime() + dt;
      if (loop.a != null && loop.b != null && next >= loop.b) {
        patchSession(targetKey, { currentTime: loop.a });
        return;
      }
      if (next >= dur) {
        if (loopEnabled()) {
          patchSession(targetKey, { currentTime: 0 });
        } else {
          stopSyntheticClock();
          patchSession(targetKey, { currentTime: dur, playing: false });
        }
        return;
      }
      patchSession(targetKey, { currentTime: Math.round(next * 1000) / 1000 });
    }, 80);
  };

  const ensureAudioPlayer = (targetKey: string): AudioPlayer | null => {
    const uri = mediaUri();
    if (!uri) return null;
    if (activeAudio && activeAudio.key === targetKey && activeAudio.uri === uri) {
      return activeAudio.player;
    }
    disposeActiveAudio();
    try {
      const effVol = muted() ? 0 : Math.max(0, Math.min(1, volume()));
      const effRate = Math.max(0.5, Math.min(2, rate()));
      const player = new AudioPlayer(uri, {
        volume: effVol,
        rate: effRate,
        loop: loopEnabled() && abLoop().a == null,
      });
      const unsubs: Array<() => void> = [];
      unsubs.push(
        player.on("load", ({ duration }) => {
          if (itemKey() !== targetKey) return;
          if (Number.isFinite(duration) && duration > 0) {
            patchSession(targetKey, { loadedDuration: duration });
          }
        }),
      );
      unsubs.push(
        player.on("progress", ({ currentTime: ct, duration }) => {
          if (itemKey() !== targetKey) return;
          let t = Number.isFinite(ct) && ct >= 0 ? ct : 0;
          const dur = Number.isFinite(duration) && duration > 0 ? duration : 0;
          const loop = abLoop();
          if (loop.a != null && loop.b != null && t >= loop.b) {
            t = loop.a;
            try {
              player.seek(loop.a);
            } catch {
              // ignore
            }
          }
          const probedDur = active().probe?.durationSec ?? 0;
          if (probedDur > 0 && t >= probedDur) {
            if (loopEnabled()) {
              t = 0;
              try {
                player.seek(0);
              } catch {
                // ignore
              }
            } else {
              try {
                player.pause();
              } catch {
                // ignore
              }
              patchSession(targetKey, { currentTime: probedDur, playing: false });
              syncMediaSession(false);
              return;
            }
          }
          patchSession(targetKey, {
            currentTime: t,
            ...(dur > 0 ? { loadedDuration: dur } : {}),
          });
        }),
      );
      unsubs.push(
        player.on("end", () => {
          if (itemKey() !== targetKey) return;
          const loop = abLoop();
          if (loop.a != null && loop.b != null) {
            try {
              player.seek(loop.a);
              void player.play().catch(() => {});
            } catch {
              // ignore
            }
            patchSession(targetKey, { currentTime: loop.a, playing: true });
            return;
          }
          if (loopEnabled()) {
            try {
              player.seek(0);
              void player.play().catch(() => {});
            } catch {
              // ignore
            }
            patchSession(targetKey, { currentTime: 0, playing: true });
            return;
          }
          patchSession(targetKey, { playing: false });
          syncMediaSession(false);
        }),
      );
      unsubs.push(
        player.on("error", (err) => {
          if (itemKey() !== targetKey) return;
          if (err?.code === "unavailable") {
            if (playing()) startSyntheticAudioClock(targetKey);
            return;
          }
          stopSyntheticClock();
          patchSession(targetKey, {
            playing: false,
            fallbackNotice: "内嵌播放不可用",
          });
        }),
      );
      activeAudio = { key: targetKey, uri, player, unsubs };
      return player;
    } catch {
      return null;
    }
  };

  const pauseCurrentPlayback = () => {
    const key = itemKey();
    stopSyntheticClock();
    if (isAudio()) {
      try {
        activeAudio?.player.pause();
      } catch {
        // ignore
      }
    }
    patchSession(key, { playing: false });
    syncMediaSession(false);
  };

  const seekToTime = (targetSec: number, autoPlayAudio = false) => {
    const key = itemKey();
    const dur = effectiveDuration();
    const clamped = dur > 0 ? Math.max(0, Math.min(dur, targetSec)) : Math.max(0, targetSec);
    if (isAudio()) {
      const player = ensureAudioPlayer(key);
      if (player != null) {
        try {
          player.seek(clamped);
        } catch {
          // ignore
        }
        if (autoPlayAudio && !playing()) {
          patchSession(key, { currentTime: clamped, playing: true, fallbackNotice: null });
          syncMediaSession(true);
          void player.play().catch((err: { code?: string } | undefined) => {
            if (itemKey() !== key) return;
            if (err?.code === "unavailable" || err == null) {
              startSyntheticAudioClock(key);
              return;
            }
            patchSession(key, { playing: false, fallbackNotice: "内嵌播放不可用" });
          });
          return;
        }
      } else if (autoPlayAudio) {
        patchSession(key, { currentTime: clamped, playing: true });
        startSyntheticAudioClock(key);
        return;
      }
      patchSession(key, { currentTime: clamped });
      return;
    }
    patchSession(key, { videoMounted: true, currentTime: clamped });
    try {
      videoRef?.seek(clamped);
    } catch {
      // ignore
    }
  };

  const handleTogglePlay = () => {
    const key = itemKey();
    if (playing()) {
      pauseCurrentPlayback();
      return;
    }
    const dur = effectiveDuration();
    const loop = abLoop();
    let resumeAt = currentTime();
    if (loop.a != null && loop.b != null && (resumeAt < loop.a || resumeAt >= loop.b)) {
      resumeAt = loop.a;
    } else if (dur > 0 && resumeAt >= dur - 0.02) {
      resumeAt = 0;
    }

    if (isAudio()) {
      patchSession(key, { playing: true, currentTime: resumeAt, fallbackNotice: null });
      syncMediaSession(true);
      const player = ensureAudioPlayer(key);
      if (!player) {
        startSyntheticAudioClock(key);
        return;
      }
      try {
        if (resumeAt > 0 || player.currentTime > 0) {
          player.seek(resumeAt);
        }
      } catch {
        // ignore
      }
      void player.play().catch((err: { code?: string } | undefined) => {
        if (itemKey() !== key) return;
        if (err?.code === "unavailable") {
          startSyntheticAudioClock(key);
          return;
        }
        stopSyntheticClock();
        patchSession(key, { playing: false, fallbackNotice: "内嵌播放不可用" });
      });
      return;
    }

    patchSession(key, {
      videoMounted: true,
      playing: true,
      currentTime: resumeAt,
      fallbackNotice: null,
    });
    syncMediaSession(true);
    try {
      if (resumeAt !== currentTime()) {
        videoRef?.seek(resumeAt);
      }
    } catch {
      // ignore
    }
  };

  const handleStepFrameOrSec = (delta: number, pauseForFrame: boolean) => {
    const key = itemKey();
    const next = stepMediaTime(currentTime(), effectiveDuration(), delta, abLoop());
    if (pauseForFrame) {
      stopSyntheticClock();
      patchSession(key, { videoMounted: true, playing: false, currentTime: next });
      try {
        videoRef?.seek(next);
      } catch {
        // ignore
      }
      syncMediaSession(false);
      return;
    }
    seekToTime(next, false);
  };

  const handleCycleRate = () => {
    const key = itemKey();
    const next = nextPlaybackRate(rate(), isAudio() ? "audio" : "video");
    patchSession(key, { rate: next });
    if (isAudio() && activeAudio?.key === key) {
      try {
        activeAudio.player.rate = Math.max(0.5, Math.min(2, next));
      } catch {
        // ignore
      }
    }
  };

  const handleAdvanceAb = () => {
    const key = itemKey();
    const next = advanceAbLoop(abLoop(), currentTime(), effectiveDuration());
    patchSession(key, { abLoop: next });
    if (isAudio() && activeAudio?.key === key) {
      try {
        activeAudio.player.loop = loopEnabled() && next.a == null;
      } catch {
        // ignore
      }
    }
    if (next.a != null && next.b != null) {
      const cur = currentTime();
      if (cur < next.a || cur > next.b) {
        seekToTime(next.a, false);
      }
    }
  };

  const handleToggleLoop = () => {
    const next = !loopEnabled();
    loopEnabled.set(next);
    if (isAudio() && activeAudio != null) {
      try {
        activeAudio.player.loop = next && abLoop().a == null;
      } catch {
        // ignore
      }
    }
  };

  const handleCycleVolume = () => {
    let nextMuted = false;
    let nextVol = 1;
    if (muted() || volume() <= 0.01) {
      nextMuted = false;
      nextVol = 1;
    } else if (volume() >= 0.85) {
      nextMuted = false;
      nextVol = 0.5;
    } else {
      nextMuted = true;
      nextVol = 0;
    }
    muted.set(nextMuted);
    if (!nextMuted) volume.set(nextVol);
    if (isAudio() && activeAudio != null) {
      try {
        activeAudio.player.volume = nextMuted ? 0 : nextVol;
      } catch {
        // ignore
      }
    }
  };

  const handleTimelinePress = (e: Partial<PressEvent>) => {
    const localX = e?.position?.x ?? (timelineWidth > 0 ? timelineWidth * 0.5 : 0);
    const ratio = seekRatioFromPointer(localX, timelineWidth > 0 ? timelineWidth : 320);
    const dur = effectiveDuration();
    if (dur > 0) {
      seekToTime(ratio * dur, false);
    }
  };

  const handleCanvasPress = (e: Partial<PressEvent>) => {
    const now = Date.now();
    if ((e?.clickCount ?? 0) >= 2 || now - lastCanvasPressAt <= DOUBLE_CLICK_MS) {
      lastCanvasPressAt = 0;
      pauseCurrentPlayback();
      props.onPlayExternal(props.item());
      return;
    }
    lastCanvasPressAt = now;
    if (isAudio()) {
      const dur = effectiveDuration();
      if (dur > 0 && stageCanvasWidth > 0 && typeof e?.position?.x === "number") {
        const ratio = seekRatioFromPointer(e.position.x, stageCanvasWidth);
        seekToTime(ratio * dur, true);
      } else {
        handleTogglePlay();
      }
      return;
    }
    handleTogglePlay();
  };

  const triggerLibraryRescan = () => {
    try {
      const taskApi = getTaskApi();
      if (taskApi && typeof taskApi.rescan === "function") {
        taskApi.rescan();
      }
    } catch {
      // ignore bridge errors in isolated tests
    }
  };

  const handleCaptureVideoFrame = () => {
    const key = itemKey();
    const path = props.item().path ?? "";
    if (!path || busyAction() != null) return;
    const studio = getMediaStudio();
    if (!studio || typeof studio.captureVideoFrame !== "function") {
      patchSession(key, { feedback: "抓帧不可用" });
      return;
    }
    patchSession(key, { busyAction: "capture", feedback: null });
    const payload = JSON.stringify({ videoPath: path, timeSec: currentTime() });
    void resolveBridgeResult(studio.captureVideoFrame(payload)).then((res) => {
      if (itemKey() !== key) return;
      if (res && res.ok !== false && (res.fileName || res.savedPath)) {
        triggerLibraryRescan();
        const name = typeof res.fileName === "string" && res.fileName.length > 0
          ? res.fileName
          : fileBaseName(typeof res.savedPath === "string" ? res.savedPath : "");
        patchSession(key, { busyAction: null, feedback: `已抓帧 ${name}` });
      } else {
        patchSession(key, {
          busyAction: null,
          feedback: typeof res?.error === "string" && res.error.length > 0 ? res.error : "抓帧失败",
        });
      }
    });
  };

  const handleTrimAudioClip = () => {
    const key = itemKey();
    const path = props.item().path ?? "";
    const loop = abLoop();
    if (!path || loop.a == null || loop.b == null || busyAction() != null) return;
    const studio = getMediaStudio();
    if (!studio || typeof studio.processAudioClip !== "function") {
      patchSession(key, { feedback: "裁剪不可用" });
      return;
    }
    patchSession(key, { busyAction: "trim", feedback: null });
    const payload = JSON.stringify({
      sourcePath: path,
      startSec: loop.a,
      endSec: loop.b,
      normalize: true,
      outputSuffix: "选段",
    });
    void resolveBridgeResult(studio.processAudioClip(payload)).then((res) => {
      if (itemKey() !== key) return;
      if (res && res.ok !== false && (res.fileName || res.savedPath)) {
        triggerLibraryRescan();
        const name = typeof res.fileName === "string" && res.fileName.length > 0
          ? res.fileName
          : fileBaseName(typeof res.savedPath === "string" ? res.savedPath : "");
        patchSession(key, { busyAction: null, feedback: `已保存 ${name}` });
      } else {
        patchSession(key, {
          busyAction: null,
          feedback: typeof res?.error === "string" && res.error.length > 0 ? res.error : "裁剪失败",
        });
      }
    });
  };

  const handleHighPassAudio = () => {
    const key = itemKey();
    const path = props.item().path ?? "";
    if (!path || busyAction() != null) return;
    const studio = getMediaStudio();
    if (!studio || typeof studio.processAudioClip !== "function") {
      patchSession(key, { feedback: "降噪不可用" });
      return;
    }
    patchSession(key, { busyAction: "highpass", feedback: null });
    const payload = JSON.stringify({
      sourcePath: path,
      highPassHz: 300,
      normalize: true,
      outputSuffix: "降噪",
    });
    void resolveBridgeResult(studio.processAudioClip(payload)).then((res) => {
      if (itemKey() !== key) return;
      if (res && res.ok !== false && (res.fileName || res.savedPath)) {
        triggerLibraryRescan();
        const name = typeof res.fileName === "string" && res.fileName.length > 0
          ? res.fileName
          : fileBaseName(typeof res.savedPath === "string" ? res.savedPath : "");
        patchSession(key, { busyAction: null, feedback: `已降噪 ${name}` });
      } else {
        patchSession(key, {
          busyAction: null,
          feedback: typeof res?.error === "string" && res.error.length > 0 ? res.error : "降噪失败",
        });
      }
    });
  };

  const handleOpenRecorder = () => {
    pauseCurrentPlayback();
    try {
      const stateApi = getStateApi();
      if (stateApi && typeof stateApi.dispatch === "function") {
        stateApi.dispatch(
          JSON.stringify({
            kind: "OpenDialog",
            dialog: {
              kind: "pluginModal",
              pluginId: "com.pitta.ext.multimodal-media",
              slotId: "audio_recorder",
            },
          }),
        );
      }
    } catch {
      // ignore bridge errors
    }
  };

  const drawTimelineWaveform = (cx: CanvasRenderingContext2D, size: CanvasSize) => {
    const peaks = waveformPeaks();
    const w = size.width;
    const h = size.height;
    cx.clearRect(0, 0, w, h);
    if (peaks.length === 0 || w <= 4 || h <= 4) return;

    const playedRatio = progressRatio();
    const activeColor = token("primary");
    const restColor = token("muted-foreground");
    const n = peaks.length;
    const step = w / n;
    const barW = Math.max(1, step * 0.66);

    for (let i = 0; i < n; i += 1) {
      const amp = Math.max(0.12, Math.min(1, peaks[i]));
      const barH = Math.max(2, amp * (h - 2));
      const x = i * step + (step - barW) * 0.5;
      const y = (h - barH) * 0.5;
      const centerRatio = (i + 0.5) / n;
      cx.globalAlpha = centerRatio <= playedRatio ? 0.92 : 0.42;
      cx.fillStyle = centerRatio <= playedRatio ? activeColor : restColor;
      cx.fillRect(x, y, barW, barH);
    }
    cx.globalAlpha = 1;
  };

  const drawFallbackCanvasWaveform = (cx: CanvasRenderingContext2D, size: CanvasSize) => {
    const peaks = waveformPeaks();
    const w = size.width;
    const h = size.height;
    cx.clearRect(0, 0, w, h);
    if (peaks.length === 0 || w <= 8 || h <= 8) return;

    const playedRatio = progressRatio();
    const activeColor = token("primary");
    const restColor = token("muted-foreground");
    const n = peaks.length;
    const padX = 8;
    const availW = Math.max(1, w - padX * 2);
    const step = availW / n;
    const barW = Math.max(1.5, step * 0.65);
    const midY = h * 0.5;
    const maxHalfH = Math.max(6, h * 0.38);

    for (let i = 0; i < n; i += 1) {
      const amp = Math.max(0.08, Math.min(1, peaks[i]));
      const halfH = Math.max(2, amp * maxHalfH);
      const x = padX + i * step + (step - barW) * 0.5;
      const centerRatio = (i + 0.5) / n;
      cx.globalAlpha = centerRatio <= playedRatio ? 0.9 : 0.38;
      cx.fillStyle = centerRatio <= playedRatio ? activeColor : restColor;
      cx.fillRect(x, midY - halfH, barW, halfH * 2);
    }
    cx.globalAlpha = 1;
  };

  const pillBtnStyle = (opts?: { active?: boolean; primary?: boolean }) => ({
    height: 24,
    paddingHorizontal: 7,
    borderRadius: RADIUS.inner,
    backgroundColor: opts?.primary
      ? token("primary")
      : opts?.active
        ? token("toggle-pressed")
        : token("pitta-button-secondary"),
    borderWidth: opts?.primary ? 0 : HAIRLINE,
    borderStyle: "solid" as const,
    borderColor: opts?.active ? token("toggle-pressed-border") : token("border"),
    flexDirection: "row" as const,
    alignItems: "center" as const,
    justifyContent: "center" as const,
    gap: 4,
    cursor: "pointer" as const,
  });

  const pillBtnTextStyle = (opts?: { active?: boolean; primary?: boolean; tabular?: boolean }) => ({
    fontSize: TEXT.caption,
    fontWeight: (opts?.primary || opts?.active ? "600" : "500") as "500" | "600",
    color: opts?.primary
      ? token("primary-foreground")
      : opts?.active
        ? token("toggle-pressed-foreground")
        : token("foreground"),
    ...(opts?.tabular ? { fontVariant: ["tabular-nums" as const] } : {}),
  });

  return (
    <View
      testID="preview-media-stage"
      onContextMenu={props.onContextMenu}
      style={{
        flex: 1,
        minHeight: 0,
        minWidth: 0,
        position: "relative",
        flexDirection: "column",
        alignItems: "center",
        justifyContent: "center",
        paddingHorizontal: 8,
        paddingTop: 6,
        paddingBottom: 40,
        gap: 6,
        backgroundColor: props.canvas().bg,
      }}
    >
      {/* 顶部紧凑元数据、声学遥测与快捷操作条 */}
      <View
        style={{
          width: "100%",
          maxWidth: 760,
          flexDirection: "column",
          gap: 3,
          flexShrink: 0,
        }}
      >
        <View
          style={{
            width: "100%",
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 6,
          }}
        >
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: 6,
              flexShrink: 1,
              minWidth: 0,
            }}
          >
            <View
              testID="media-preview-kind-badge"
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: 4,
                paddingHorizontal: 7,
                paddingVertical: 2,
                borderRadius: RADIUS.inner,
                backgroundColor: token("selection"),
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: token("primary"),
                flexShrink: 0,
              }}
            >
              <Icon name={isAudio() ? "dot" : "image"} size={12} color={token("primary")} />
              <Text style={textStyle("caption", "primary", "500")}>{kindLabel()}</Text>
            </View>
            <Text
              testID="media-preview-filename"
              style={{
                fontSize: TEXT.body,
                fontWeight: "600",
                color: props.canvas().ink,
                numberOfLines: 1,
                textOverflow: "ellipsis",
                flexShrink: 1,
              }}
            >
              {fileName()}
            </Text>
            <If when={speciesName() != null}>
              {() => (
                <View
                  testID="media-preview-species-chip"
                  accessible
                  role="button"
                  accessibilityLabel="修正物种"
                  onPress={props.onOpenSpeciesCorrect}
                  style={{
                    paddingHorizontal: 7,
                    paddingVertical: 2,
                    borderRadius: RADIUS.inner,
                    backgroundColor: token("popover"),
                    borderWidth: HAIRLINE,
                    borderStyle: "solid",
                    borderColor: token("pitta-success"),
                    flexShrink: 0,
                  }}
                  hoverStyle={{ backgroundColor: token("accent") }}
                  focusStyle={shellFocus()}
                >
                  <Text style={{ fontSize: TEXT.caption, fontWeight: "500", color: token("pitta-success") }}>
                    {speciesName() ?? ""}
                  </Text>
                </View>
              )}
            </If>
            <If when={feedbackText() != null}>
              {() => (
                <View
                  testID="media-action-feedback"
                  style={{
                    paddingHorizontal: 6,
                    paddingVertical: 2,
                    borderRadius: RADIUS.inner,
                    backgroundColor: token("selection"),
                    borderWidth: HAIRLINE,
                    borderStyle: "solid",
                    borderColor: token("primary"),
                    flexShrink: 1,
                    minWidth: 0,
                  }}
                >
                  <Text
                    style={{
                      fontSize: TEXT.caption,
                      color: token("primary"),
                      numberOfLines: 1,
                      textOverflow: "ellipsis",
                    }}
                  >
                    {feedbackText() ?? ""}
                  </Text>
                </View>
              )}
            </If>
          </View>

          <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexShrink: 0 }}>
            <View
              testID="media-open-recorder"
              accessible
              role="button"
              focusable
              accessibilityLabel="鸟鸣录音"
              onPress={handleOpenRecorder}
              style={pillBtnStyle()}
              hoverStyle={{ backgroundColor: token("accent") }}
              focusStyle={shellFocus()}
            >
              <Icon name="dot" size={12} color={token("pitta-danger")} />
              <Text style={pillBtnTextStyle()}>{"鸟鸣录音"}</Text>
            </View>
            <View
              testID="media-preview-tag-species"
              accessible
              role="button"
              focusable
              accessibilityLabel={speciesBtnLabel()}
              onPress={props.onOpenSpeciesCorrect}
              style={pillBtnStyle()}
              hoverStyle={{ backgroundColor: token("accent") }}
              focusStyle={shellFocus()}
            >
              <Icon name="book" size={12} color={token("foreground")} />
              <Text style={pillBtnTextStyle()}>{speciesBtnLabel()}</Text>
            </View>
            <View
              testID="media-preview-external-play"
              accessible
              role="button"
              focusable
              accessibilityLabel="外部播放"
              onPress={() => {
                pauseCurrentPlayback();
                props.onPlayExternal(props.item());
              }}
              style={pillBtnStyle()}
              hoverStyle={{ backgroundColor: token("accent") }}
              focusStyle={shellFocus()}
            >
              <Icon name="maximize" size={12} color={token("foreground")} />
              <Text style={pillBtnTextStyle()}>{"外部播放"}</Text>
            </View>
          </View>
        </View>

        <If when={summaryText().length > 0 || acousticTelemetry().length > 0}>
          {() => (
            <View
              style={{
                width: "100%",
                flexDirection: "row",
                flexWrap: "wrap",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 6,
              }}
            >
              <If when={summaryText().length > 0}>
                {() => (
                  <Text
                    testID="media-preview-summary"
                    style={{
                      fontSize: TEXT.caption,
                      color: props.canvas().inkMuted,
                      fontVariant: ["tabular-nums"],
                      numberOfLines: 1,
                      textOverflow: "ellipsis",
                      flexShrink: 1,
                    }}
                  >
                    {summaryText()}
                  </Text>
                )}
              </If>
              <If when={acousticTelemetry().length > 0}>
                {() => (
                  <Text
                    testID="media-acoustic-telemetry"
                    style={{
                      fontSize: TEXT.caption,
                      color: props.canvas().inkMuted,
                      fontVariant: ["tabular-nums"],
                      numberOfLines: 1,
                      textOverflow: "ellipsis",
                      flexShrink: 1,
                    }}
                  >
                    {acousticTelemetry()}
                  </Text>
                )}
              </If>
            </View>
          )}
        </If>
      </View>

      {/* 主视觉舞台：视频内嵌播放器 / 海报帧，或鸟鸣 STFT 频谱 + 矢量波形 + A-B 选段带 + 同步播放游标 */}
      <View
        testID="media-preview-canvas"
        accessible
        role="button"
        accessibilityLabel={isAudio() ? "定位播放，双击外部播放" : "播放或暂停，双击外部播放"}
        onPress={handleCanvasPress}
        onLayout={(e) => {
          const w = readLayoutWidth(e);
          if (w > 0) stageCanvasWidth = w;
        }}
        style={{
          width: "100%",
          maxWidth: 760,
          flex: 1,
          minHeight: 48,
          maxHeight: 420,
          borderRadius: RADIUS.inner,
          backgroundColor: props.canvas().well,
          borderWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("border"),
          overflow: "hidden",
          position: "relative",
          alignItems: "center",
          justifyContent: "center",
          cursor: "pointer",
        }}
      >
        <If when={isAudio() && previewSrc().length === 0 && waveformPeaks().length > 0}>
          {() => (
            <Canvas
              testID="media-audio-waveform-fallback"
              draw={drawFallbackCanvasWaveform}
              style={{
                position: "absolute",
                left: 0,
                right: 0,
                top: 0,
                bottom: 0,
                pointerEvents: "none",
              }}
            />
          )}
        </If>

        <If
          when={previewSrc().length > 0}
          else={
            <View
              testID="media-preview-placeholder"
              style={{
                flex: 1,
                alignItems: "center",
                justifyContent: "center",
                gap: 6,
                pointerEvents: "none",
              }}
            >
              <Icon name={isAudio() ? "dot" : "image"} size={28} color={props.canvas().inkMuted} />
              <Text style={{ fontSize: TEXT.caption, color: props.canvas().inkMuted }}>
                {placeholderText()}
              </Text>
            </View>
          }
        >
          {() => (
            <Image
              testID="media-preview-image"
              src={previewSrc()}
              accessible={false}
              style={{
                width: "100%",
                height: "100%",
                objectFit: isAudio() ? "fill" : "contain",
                opacity: videoActive() && videoLoaded() ? 0 : 1,
                pointerEvents: "none",
              }}
            />
          )}
        </If>

        <If when={videoActive() && mediaUri().length > 0}>
          {() => {
            const boundKey = itemKey();
            return (
              <Video
                testID="media-video-player"
                ref={(node) => {
                  videoRef = node;
                }}
                src={mediaUri()}
                poster={previewSrc() || undefined}
                paused={!playing()}
                muted={muted()}
                volume={volume()}
                rate={rate()}
                repeat={abLoop().a == null && loopEnabled()}
                progressUpdateInterval={100}
                onLoad={(e) => {
                  if (itemKey() !== boundKey) return;
                  const dur = Number.isFinite(e.duration) && e.duration > 0 ? e.duration : 0;
                  patchSession(boundKey, {
                    videoLoaded: true,
                    ...(dur > 0 ? { loadedDuration: dur } : {}),
                  });
                }}
                onProgress={(e) => {
                  if (itemKey() !== boundKey) return;
                  const dur = Number.isFinite(e.duration) && e.duration > 0 ? e.duration : 0;
                  let t = Number.isFinite(e.currentTime) && e.currentTime >= 0 ? e.currentTime : 0;
                  const loop = abLoop();
                  if (loop.a != null && loop.b != null && t >= loop.b) {
                    t = loop.a;
                    try {
                      videoRef?.seek(loop.a);
                    } catch {
                      // ignore
                    }
                  }
                  patchSession(boundKey, {
                    currentTime: t,
                    ...(dur > 0 ? { loadedDuration: dur } : {}),
                  });
                }}
                onEnd={() => {
                  if (itemKey() !== boundKey) return;
                  const loop = abLoop();
                  if (loop.a != null && loop.b != null) {
                    patchSession(boundKey, { currentTime: loop.a, playing: true });
                    try {
                      videoRef?.seek(loop.a);
                    } catch {
                      // ignore
                    }
                    return;
                  }
                  if (loopEnabled()) {
                    patchSession(boundKey, { currentTime: 0, playing: true });
                    try {
                      videoRef?.seek(0);
                    } catch {
                      // ignore
                    }
                    return;
                  }
                  patchSession(boundKey, { playing: false });
                  syncMediaSession(false);
                }}
                onError={() => {
                  if (itemKey() !== boundKey) return;
                  patchSession(boundKey, {
                    playing: false,
                    videoMounted: false,
                    videoLoaded: false,
                    fallbackNotice: "内嵌播放不可用",
                  });
                  syncMediaSession(false);
                }}
                style={{
                  position: "absolute",
                  left: 0,
                  right: 0,
                  top: 0,
                  bottom: 0,
                  width: "100%",
                  height: "100%",
                  objectFit: "contain",
                  pointerEvents: "none",
                }}
              />
            );
          }}
        </If>

        {/* 音频频谱 A-B 循环选段高亮带与实时垂直播放游标 */}
        <If when={isAudio()}>
          {() => (
            <>
              <If when={abBandMetrics() != null}>
                {() => {
                  const band = abBandMetrics()!;
                  return (
                    <View
                      testID="media-audio-ab-band"
                      accessible={false}
                      style={{
                        position: "absolute",
                        top: 0,
                        bottom: 0,
                        left: band.left,
                        width: band.width,
                        backgroundColor: band.closed ? token("selection") : token("pitta-warning"),
                        borderLeftWidth: band.closed ? 1 : 0,
                        borderRightWidth: band.closed ? 1 : 0,
                        borderStyle: "solid",
                        borderColor: token("primary"),
                        pointerEvents: "none",
                      }}
                    />
                  );
                }}
              </If>
              <View
                testID="media-audio-playhead"
                accessible={false}
                style={{
                  position: "absolute",
                  top: 0,
                  bottom: 0,
                  left: playheadPctStr(),
                  width: 2,
                  backgroundColor: token("primary"),
                  pointerEvents: "none",
                }}
              />
            </>
          )}
        </If>

        <If when={isLoading()}>
          {() => (
            <View
              testID="media-preview-loading"
              accessible={false}
              style={{
                position: "absolute",
                top: 6,
                right: 6,
                paddingHorizontal: 8,
                paddingVertical: 2,
                borderRadius: RADIUS.inner,
                backgroundColor: token("popover"),
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: token("border"),
                pointerEvents: "none",
              }}
            >
              <Text style={textStyle("caption", "muted-foreground")}>{loadingPillText()}</Text>
            </View>
          )}
        </If>

        <If when={fallbackNotice() != null}>
          {() => (
            <View
              testID="media-video-fallback"
              style={{
                position: "absolute",
                bottom: 6,
                alignSelf: "center",
                flexDirection: "row",
                alignItems: "center",
                gap: 6,
                paddingHorizontal: 8,
                paddingVertical: 4,
                borderRadius: RADIUS.inner,
                backgroundColor: token("popover"),
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: token("border"),
              }}
            >
              <Text style={textStyle("caption", "muted-foreground")}>{fallbackNotice() ?? ""}</Text>
              <View
                testID="media-video-fallback-external"
                accessible
                role="button"
                focusable
                accessibilityLabel="外部播放"
                onPress={() => props.onPlayExternal(props.item())}
                style={{
                  height: 22,
                  paddingHorizontal: 7,
                  borderRadius: RADIUS.inner,
                  backgroundColor: token("primary"),
                  flexDirection: "row",
                  alignItems: "center",
                  gap: 4,
                }}
                hoverStyle={{ backgroundColor: token("pitta-primary-hover") }}
                focusStyle={shellFocus()}
              >
                <Icon name="maximize" size={11} color={token("primary-foreground")} />
                <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("primary-foreground") }}>
                  {"外部播放"}
                </Text>
              </View>
            </View>
          )}
        </If>
      </View>

      {/* 观鸟媒体播放与声学处理控制台 */}
      <View
        testID="media-transport-bar"
        style={{
          width: "100%",
          maxWidth: 760,
          flexShrink: 0,
          flexDirection: "column",
          gap: 5,
          paddingHorizontal: 8,
          paddingVertical: 6,
          borderRadius: RADIUS.outer,
          backgroundColor: token("card"),
          borderWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("border"),
        }}
      >
        {/* 进度擦洗条（含 96 段波形衬底与 A-B 循环高亮段）+ 十分位时钟 */}
        <View style={{ width: "100%", flexDirection: "row", alignItems: "center", gap: 8 }}>
          <View
            testID="media-timeline-track"
            accessible
            role="button"
            accessibilityLabel="播放进度"
            onPress={handleTimelinePress}
            onLayout={(e) => {
              const w = readLayoutWidth(e);
              if (w > 0) timelineWidth = w;
            }}
            style={{
              flex: 1,
              minWidth: 48,
              height: 14,
              borderRadius: RADIUS.inner,
              backgroundColor: token("slider-track"),
              overflow: "hidden",
              position: "relative",
              cursor: "pointer",
            }}
          >
            <If when={waveformPeaks().length > 0}>
              {() => (
                <Canvas
                  testID="media-timeline-waveform"
                  draw={drawTimelineWaveform}
                  style={{
                    position: "absolute",
                    left: 0,
                    right: 0,
                    top: 0,
                    bottom: 0,
                    pointerEvents: "none",
                  }}
                />
              )}
            </If>
            <If when={abBandMetrics() != null}>
              {() => {
                const band = abBandMetrics()!;
                return (
                  <View
                    testID="media-timeline-ab"
                    accessible={false}
                    style={{
                      position: "absolute",
                      top: 0,
                      bottom: 0,
                      left: band.left,
                      width: band.width,
                      backgroundColor: band.closed ? token("selection") : token("pitta-warning"),
                      borderLeftWidth: band.closed ? 1 : 0,
                      borderRightWidth: band.closed ? 1 : 0,
                      borderStyle: "solid",
                      borderColor: token("primary"),
                      pointerEvents: "none",
                    }}
                  />
                );
              }}
            </If>
            <View
              testID="media-timeline-progress"
              accessible={false}
              style={{
                position: "absolute",
                left: 0,
                bottom: 0,
                top: waveformPeaks().length > 0 ? undefined : 0,
                height: waveformPeaks().length > 0 ? 2 : undefined,
                width: progressPctStr(),
                backgroundColor: token("slider-range"),
                pointerEvents: "none",
              }}
            />
          </View>
          <Text
            testID="media-transport-clock"
            style={{
              fontSize: TEXT.caption,
              color: token("muted-foreground"),
              fontVariant: ["tabular-nums"],
              flexShrink: 0,
            }}
          >
            {clockLabel()}
          </Text>
        </View>

        {/* 播放传输、逐帧/秒步进、倍速慢放、A-B 循环与抓帧/DSP 工具行 */}
        <View
          style={{
            width: "100%",
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 4,
          }}
        >
          <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 4 }}>
            <View
              testID="media-transport-play"
              accessible
              role="button"
              focusable
              accessibilityLabel={playing() ? "暂停" : "播放"}
              onPress={handleTogglePlay}
              style={pillBtnStyle({ primary: true })}
              hoverStyle={{ backgroundColor: token("pitta-primary-hover") }}
              focusStyle={shellFocus()}
            >
              <Icon name={playing() ? "dot" : "play"} size={12} color={token("primary-foreground")} />
              <Text style={pillBtnTextStyle({ primary: true })}>{playing() ? "暂停" : "播放"}</Text>
            </View>

            <If
              when={!isAudio()}
              else={
                <>
                  <View
                    testID="media-step-back"
                    accessible
                    role="button"
                    focusable
                    accessibilityLabel="后退 2 秒"
                    onPress={() => handleStepFrameOrSec(-AUDIO_SKIP_STEP_SEC, false)}
                    style={pillBtnStyle()}
                    hoverStyle={{ backgroundColor: token("accent") }}
                    focusStyle={shellFocus()}
                  >
                    <Text style={pillBtnTextStyle({ tabular: true })}>{"-2s"}</Text>
                  </View>
                  <View
                    testID="media-step-forward"
                    accessible
                    role="button"
                    focusable
                    accessibilityLabel="快进 2 秒"
                    onPress={() => handleStepFrameOrSec(AUDIO_SKIP_STEP_SEC, false)}
                    style={pillBtnStyle()}
                    hoverStyle={{ backgroundColor: token("accent") }}
                    focusStyle={shellFocus()}
                  >
                    <Text style={pillBtnTextStyle({ tabular: true })}>{"+2s"}</Text>
                  </View>
                </>
              }
            >
              {() => (
                <>
                  <View
                    testID="media-step-prev-frame"
                    accessible
                    role="button"
                    focusable
                    accessibilityLabel="上一帧"
                    onPress={() => handleStepFrameOrSec(-VIDEO_FRAME_STEP_SEC, true)}
                    style={pillBtnStyle()}
                    hoverStyle={{ backgroundColor: token("accent") }}
                    focusStyle={shellFocus()}
                  >
                    <Text style={pillBtnTextStyle({ tabular: true })}>{"-1帧"}</Text>
                  </View>
                  <View
                    testID="media-step-next-frame"
                    accessible
                    role="button"
                    focusable
                    accessibilityLabel="下一帧"
                    onPress={() => handleStepFrameOrSec(VIDEO_FRAME_STEP_SEC, true)}
                    style={pillBtnStyle()}
                    hoverStyle={{ backgroundColor: token("accent") }}
                    focusStyle={shellFocus()}
                  >
                    <Text style={pillBtnTextStyle({ tabular: true })}>{"+1帧"}</Text>
                  </View>
                </>
              )}
            </If>

            <View
              testID="media-transport-rate"
              accessible
              role="button"
              focusable
              accessibilityLabel="播放倍速"
              onPress={handleCycleRate}
              style={pillBtnStyle({ active: Math.abs(rate() - 1) > 1e-3 })}
              hoverStyle={{ backgroundColor: token("accent") }}
              focusStyle={shellFocus()}
            >
              <Text style={pillBtnTextStyle({ active: Math.abs(rate() - 1) > 1e-3, tabular: true })}>
                {formatPlaybackRate(rate())}
              </Text>
            </View>

            <View
              testID="media-transport-ab"
              accessible
              role="button"
              focusable
              accessibilityLabel="A-B 区间循环"
              onPress={handleAdvanceAb}
              style={pillBtnStyle({ active: abLoop().a != null })}
              hoverStyle={{ backgroundColor: token("accent") }}
              focusStyle={shellFocus()}
            >
              <Text style={pillBtnTextStyle({ active: abLoop().a != null })}>
                {abLoopButtonLabel(abLoop())}
              </Text>
            </View>

            <View
              testID="media-transport-loop"
              accessible
              role="button"
              focusable
              accessibilityLabel="循环播放"
              onPress={handleToggleLoop}
              style={pillBtnStyle({ active: loopEnabled() })}
              hoverStyle={{ backgroundColor: token("accent") }}
              focusStyle={shellFocus()}
            >
              <Text style={pillBtnTextStyle({ active: loopEnabled() })}>{"循环"}</Text>
            </View>

            <View
              testID="media-transport-mute"
              accessible
              role="button"
              focusable
              accessibilityLabel="音量与静音"
              onPress={handleCycleVolume}
              style={pillBtnStyle({ active: muted() })}
              hoverStyle={{ backgroundColor: token("accent") }}
              focusStyle={shellFocus()}
            >
              <Text style={pillBtnTextStyle({ active: muted(), tabular: true })}>{muteButtonLabel()}</Text>
            </View>
          </View>

          <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 4 }}>
            <If
              when={isAudio()}
              else={
                <View
                  testID="media-video-capture-frame"
                  accessible
                  role="button"
                  focusable
                  disabled={busyAction() != null}
                  accessibilityLabel="抓帧入库"
                  onPress={handleCaptureVideoFrame}
                  style={pillBtnStyle()}
                  hoverStyle={{ backgroundColor: token("accent") }}
                  disabledStyle={{ opacity: 0.48 }}
                  focusStyle={shellFocus()}
                >
                  <Icon name="scan" size={12} color={token("primary")} />
                  <Text style={pillBtnTextStyle()}>
                    {busyAction() === "capture" ? "抓帧中" : "抓帧入库"}
                  </Text>
                </View>
              }
            >
              {() => (
                <>
                  <View
                    testID="media-audio-trim"
                    accessible
                    role="button"
                    focusable
                    disabled={!hasAbRange() || busyAction() != null}
                    accessibilityLabel="裁剪选段"
                    onPress={handleTrimAudioClip}
                    style={pillBtnStyle({ active: hasAbRange() })}
                    hoverStyle={{ backgroundColor: token("accent") }}
                    disabledStyle={{ opacity: 0.45 }}
                    focusStyle={shellFocus()}
                  >
                    <Icon name="crop" size={12} color={hasAbRange() ? token("primary") : token("muted-foreground")} />
                    <Text style={pillBtnTextStyle({ active: hasAbRange() })}>
                      {busyAction() === "trim" ? "裁剪中" : "裁剪选段"}
                    </Text>
                  </View>
                  <View
                    testID="media-audio-highpass"
                    accessible
                    role="button"
                    focusable
                    disabled={busyAction() != null}
                    accessibilityLabel="低切降噪"
                    onPress={handleHighPassAudio}
                    style={pillBtnStyle()}
                    hoverStyle={{ backgroundColor: token("accent") }}
                    disabledStyle={{ opacity: 0.48 }}
                    focusStyle={shellFocus()}
                  >
                    <Icon name="sliders" size={12} color={token("primary")} />
                    <Text style={pillBtnTextStyle()}>
                      {busyAction() === "highpass" ? "降噪中" : "低切降噪"}
                    </Text>
                  </View>
                </>
              )}
            </If>
          </View>
        </View>
      </View>

      {/* 底部暗房导航 HUD（保留全部既有 testID 与行为） */}
      <View
        testID="preview-media-hud"
        style={{
          position: "absolute",
          bottom: 6,
          alignSelf: "center",
          maxWidth: "96%",
          flexDirection: "row",
          alignItems: "center",
          gap: 4,
          paddingHorizontal: 8,
          paddingVertical: 4,
          borderRadius: RADIUS.outer,
          borderWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("zone-a-hud-border"),
          backgroundColor: token("zone-a-hud-bg"),
          boxShadow: hudShadow(),
          opacity: hudOpacity(),
        }}
        hoverStyle={{ opacity: 1 }}
      >
        <View
          testID="media-hud-back-grid"
          accessible
          role="button"
          focusable
          accessibilityLabel="返回图库"
          onPress={props.onBackGrid}
          style={{
            height: 24,
            paddingHorizontal: 6,
            borderRadius: 4,
            flexDirection: "row",
            alignItems: "center",
            gap: 4,
          }}
          hoverStyle={{ backgroundColor: token("accent") }}
          focusStyle={shellFocus()}
        >
          <Icon name="grid" size={13} color={token("zone-a-ink")} />
          <Text style={{ fontSize: TEXT.caption, color: token("zone-a-ink") }}>{"图库"}</Text>
        </View>
        <View
          testID="media-hud-prev"
          accessible
          role="button"
          focusable
          accessibilityLabel="上一张"
          onPress={props.onPrev}
          style={{ height: 24, width: 24, borderRadius: 4, alignItems: "center", justifyContent: "center" }}
          hoverStyle={{ backgroundColor: token("accent") }}
          focusStyle={shellFocus()}
        >
          <Icon name="chevronLeft" size={14} color={token("zone-a-ink")} />
        </View>
        <View
          testID="media-hud-next"
          accessible
          role="button"
          focusable
          accessibilityLabel="下一张"
          onPress={props.onNext}
          style={{ height: 24, width: 24, borderRadius: 4, alignItems: "center", justifyContent: "center" }}
          hoverStyle={{ backgroundColor: token("accent") }}
          focusStyle={shellFocus()}
        >
          <Icon name="chevronRight" size={14} color={token("zone-a-ink")} />
        </View>
        <View style={{ width: HAIRLINE, height: 14, marginHorizontal: 2, backgroundColor: token("zone-a-hud-border") }} />
        <View
          testID="media-hud-external-play"
          accessible
          role="button"
          focusable
          accessibilityLabel="外部播放"
          onPress={() => {
            pauseCurrentPlayback();
            props.onPlayExternal(props.item());
          }}
          style={{
            height: 24,
            paddingHorizontal: 6,
            borderRadius: 4,
            flexDirection: "row",
            alignItems: "center",
            gap: 4,
          }}
          hoverStyle={{ backgroundColor: token("accent") }}
          focusStyle={shellFocus()}
        >
          <Icon name="maximize" size={12} color={token("primary")} />
          <Text style={{ fontSize: TEXT.caption, fontWeight: "500", color: token("primary") }}>{"外部播放"}</Text>
        </View>
        <View
          testID="media-hud-tag-species"
          accessible
          role="button"
          focusable
          accessibilityLabel={speciesBtnLabel()}
          onPress={props.onOpenSpeciesCorrect}
          style={{
            height: 24,
            paddingHorizontal: 6,
            borderRadius: 4,
            flexDirection: "row",
            alignItems: "center",
            gap: 4,
          }}
          hoverStyle={{ backgroundColor: token("accent") }}
          focusStyle={shellFocus()}
        >
          <Icon name="book" size={12} color={token("zone-a-ink")} />
          <Text style={{ fontSize: TEXT.caption, color: token("zone-a-ink") }}>{speciesBtnLabel()}</Text>
        </View>
      </View>
    </View>
  );
}
