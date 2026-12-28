// 多模态视频播放与鸟鸣录音工作室端到端测试：
// 1. mediaTransport.ts 纯函数单测（pathToMediaUri / formatMediaClock / stepMediaTime / nextPlaybackRate / advanceAbLoop）
// 2. MediaStudioApi 原生 Rust 桥端到端验证（capabilities / listInputDevices / 合成鸟鸣录音生命周期 / Butterworth 高通+归一化 / probeMedia 96 柱波形与主频 / processAudioClip A-B 裁剪 / listPhotoVoiceMemos）
// 3. AudioRecorderDialog、multimodalMedia 底栏声纹工作台与 MediaPreviewStage 音视频播放控制在 1366x768 与 1024x600 下交互与零溢出验证。
import { afterAll, expect, open, test } from "nsh/test";
import { MediaStudioApi, StateApi, TaskApi } from "pitta-native";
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
} from "./src/shell/views/mediaTransport";
import { shellUi, withDockOpen } from "./src/shell/state";
import { previewView } from "./src/shell/views/previewState";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const NARROW = { width: 1024, height: 600, platform: "linux" as const };
const FIXTURE_FOLDER = "../docs/prototypes/open-import-assets";
const TMP_STUDIO_DIR = `/tmp/pitta-media-studio-e2e-${Date.now()}`;

type LayoutNode = {
  testID?: string;
  type: string;
  frame: { x: number; y: number; width: number; height: number };
  hidden: boolean;
  clipped: boolean;
  children?: LayoutNode[];
};

function flattenNodes(nodes: LayoutNode[], out: LayoutNode[] = []): LayoutNode[] {
  for (const n of nodes) {
    out.push(n);
    if (n.children) flattenNodes(n.children, out);
  }
  return out;
}

function findByTestId(nodes: LayoutNode[], id: string): LayoutNode | null {
  return flattenNodes(nodes).find((n) => !n.hidden && n.testID === id) ?? null;
}

function expectInsideViewport(node: LayoutNode | null, label: string, vw: number, vh: number) {
  expect(node).not.toBeNull();
  const f = node!.frame;
  expect(f.width).toBeGreaterThan(0);
  expect(f.height).toBeGreaterThan(0);
  expect(f.x).toBeGreaterThanOrEqual(-1);
  expect(f.y).toBeGreaterThanOrEqual(-1);
  expect(f.x + f.width).toBeLessThanOrEqual(vw + 1.5);
  expect(f.y + f.height).toBeLessThanOrEqual(vh + 1.5);
}

function sleepMs(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

let sharedRecordedWavPath = "";

afterAll(() => {
  try {
    MediaStudioApi.stopRecording(JSON.stringify({ discard: true }));
  } catch {
    // ignore when no active recording session
  }
  shellUi.layout.set(withDockOpen(shellUi.layout(), "bottom", false));
  StateApi.dispatch(JSON.stringify({ kind: "CloseDialog" }));
  TaskApi.closeDirectory();
  previewView.fit();
});

test("mediaTransport pure helpers: pathToMediaUri, formatMediaClock, stepMediaTime, nextPlaybackRate, advanceAbLoop", () => {
  // 1. pathToMediaUri
  expect(pathToMediaUri("")).toBe("");
  expect(pathToMediaUri("   ")).toBe("");
  expect(pathToMediaUri("/data/birds/强脚树莺 #1?50%.wav")).toBe(
    "file:///data/birds/%E5%BC%BA%E8%84%9A%E6%A0%91%E8%8E%BA%20%231%3F50%25.wav",
  );
  expect(pathToMediaUri("G:/Birds/wing beat.mp4")).toBe("file:///G:/Birds/wing%20beat.mp4");
  expect(pathToMediaUri("G:\\Birds\\call#2.wav")).toBe("file:///G:/Birds/call%232.wav");
  expect(pathToMediaUri("file:///already/encoded%20path.mp4")).toBe("file:///already/encoded%20path.mp4");
  expect(pathToMediaUri("https://cdn.example.com/bird.mp4?token=1")).toBe(
    "https://cdn.example.com/bird.mp4?token=1",
  );
  expect(pathToMediaUri("asset://preview/poster.jpg")).toBe("asset://preview/poster.jpg");
  expect(pathToMediaUri("data:audio/wav;base64,AAAA")).toBe("data:audio/wav;base64,AAAA");

  // 2. formatMediaClock
  expect(formatMediaClock(null)).toBe("00:00");
  expect(formatMediaClock(undefined, true)).toBe("00:00");
  expect(formatMediaClock(Number.NaN, true)).toBe("00:00");
  expect(formatMediaClock(Number.POSITIVE_INFINITY)).toBe("00:00");
  expect(formatMediaClock(-5, true)).toBe("00:00.0");
  expect(formatMediaClock(84.34, false)).toBe("01:24");
  expect(formatMediaClock(84.34, true)).toBe("01:24.3");
  expect(formatMediaClock(3661.4, false)).toBe("01:01:01");
  expect(formatMediaClock(3661.4, true)).toBe("01:01:01.4");

  // 3. stepMediaTime (逐帧 ±0.04s 与音频 ±2s 及 A-B 循环区间夹紧)
  expect(VIDEO_FRAME_STEP_SEC).toBeCloseTo(0.04, 6);
  expect(AUDIO_SKIP_STEP_SEC).toBe(2);
  expect(stepMediaTime(1.0, 10.0, VIDEO_FRAME_STEP_SEC)).toBeCloseTo(1.04, 6);
  expect(stepMediaTime(0.02, 10.0, -VIDEO_FRAME_STEP_SEC)).toBe(0);
  expect(stepMediaTime(9.98, 10.0, VIDEO_FRAME_STEP_SEC)).toBe(10);
  expect(stepMediaTime(3.0, 10.0, -AUDIO_SKIP_STEP_SEC, { a: 2.0, b: 5.0 })).toBe(2.0);
  expect(stepMediaTime(4.5, 10.0, AUDIO_SKIP_STEP_SEC, { a: 2.0, b: 5.0 })).toBe(5.0);
  // B 未闭合时不限制在 A 点
  expect(stepMediaTime(1.0, 10.0, -0.5, { a: 2.0, b: null })).toBeCloseTo(0.5, 6);

  // 4. nextPlaybackRate & formatPlaybackRate
  expect(nextPlaybackRate(1, "video")).toBe(1.5);
  expect(nextPlaybackRate(1.5, "video")).toBe(2);
  expect(nextPlaybackRate(2, "video")).toBe(0.25);
  expect(nextPlaybackRate(0.25, "video")).toBe(0.5);
  expect(nextPlaybackRate(0.5, "video")).toBe(1);

  expect(nextPlaybackRate(1, "audio")).toBe(1.25);
  expect(nextPlaybackRate(1.25, "audio")).toBe(1.5);
  expect(nextPlaybackRate(1.5, "audio")).toBe(0.5);
  expect(nextPlaybackRate(0.5, "audio")).toBe(0.75);
  expect(nextPlaybackRate(0.75, "audio")).toBe(1);
  expect(nextPlaybackRate(99, "video")).toBe(1);
  expect(formatPlaybackRate(1)).toBe("1.0×");
  expect(formatPlaybackRate(0.25)).toBe("0.25×");
  expect(formatPlaybackRate(1.5)).toBe("1.5×");

  // 5. advanceAbLoop & abLoopButtonLabel
  expect(abLoopButtonLabel(EMPTY_AB_LOOP)).toBe("A-B");
  const stepA = advanceAbLoop(EMPTY_AB_LOOP, 1.2, 8.0);
  expect(stepA).toEqual({ a: 1.2, b: null });
  expect(abLoopButtonLabel(stepA)).toBe("A→…");

  const stepB = advanceAbLoop(stepA, 3.6, 8.0);
  expect(stepB).toEqual({ a: 1.2, b: 3.6 });
  expect(abLoopButtonLabel(stepB)).toBe("循环中");

  const cleared = advanceAbLoop(stepB, 4.0, 8.0);
  expect(cleared).toEqual({ a: null, b: null });

  // B < A 自动互换，过窄区间自动撑开至少 0.15s
  const swapped = advanceAbLoop({ a: 5.0, b: null }, 2.0, 8.0);
  expect(swapped).toEqual({ a: 2.0, b: 5.0 });
  const minSpan = advanceAbLoop({ a: 3.0, b: null }, 3.02, 8.0);
  expect(minSpan.a).toBeCloseTo(3.0, 3);
  expect((minSpan.b ?? 0) - (minSpan.a ?? 0)).toBeGreaterThanOrEqual(0.149);

  // 6. 进度定位与声学遥测格式化辅助函数
  expect(seekRatioFromPointer(-10, 200)).toBe(0);
  expect(seekRatioFromPointer(50, 200)).toBeCloseTo(0.25, 6);
  expect(seekRatioFromPointer(260, 200)).toBe(1);
  expect(parseSummaryDurationSec("MP4 视频  01:12  1920x1080")).toBe(72);

  const norm = normalizeMediaProbe({
    ok: true,
    durationSec: 4.2,
    sampleRate: 48000,
    channels: 1,
    bitDepth: 16,
    dominantFreqHz: 3820,
    peakDb: -1.1,
    waveformPeaks: [0.1, 0.5, 0.9, 0.3],
  });
  expect(norm).not.toBeNull();
  expect(norm!.waveformPeaks.length).toBe(96);
  expect(formatAcousticTelemetry(norm, "audio")).toBe("48.0 kHz · 16-bit · 主频 3.8 kHz · 峰值 -1.1 dB");
});

test("MediaStudioApi real Rust bridge E2E: capabilities, devices, synthetic recording, pause/resume, DSP stop, probeMedia, A-B trim, voice memos", async () => {
  // 1. capabilities & listInputDevices
  const caps = MediaStudioApi.capabilities();
  expect(caps.ok).toBe(true);
  expect(caps.defaultSampleRate).toBe(48000);
  expect(typeof caps.hasFfmpeg).toBe("boolean");
  expect(typeof caps.hasFfprobe).toBe("boolean");
  expect(Array.isArray(caps.recordBackends)).toBe(true);

  const devRes = MediaStudioApi.listInputDevices();
  expect(devRes.ok).toBe(true);
  expect(devRes.devices.length).toBeGreaterThanOrEqual(1);
  expect(devRes.devices[0].id).toBe("default");
  expect(devRes.devices[0].label).toContain("系统默认麦克风");
  expect(devRes.devices[0].isDefault).toBe(true);

  // 2. startRecording (syntheticTest: true, 绑定照片伴生声记路径)
  const fakePhotoPath = `${TMP_STUDIO_DIR}/DSC_9201.JPG`;
  const startRes = MediaStudioApi.startRecording(
    JSON.stringify({
      outputDir: TMP_STUDIO_DIR,
      relatedPhotoPath: fakePhotoPath,
      sampleRate: 48000,
      channels: 1,
      syntheticTest: true,
    }),
  );
  expect(startRes.ok).toBe(true);
  expect(startRes.backend).toBe("synthetic");
  expect(startRes.sampleRate).toBe(48000);
  expect(typeof startRes.outputPath).toBe("string");
  expect(startRes.outputPath!).toContain("DSC_9201_声记_");

  // 等待合成鸟鸣写入若干 40ms 帧，验证实时 livePeaks 与 rmsDb/peakDb
  let live = MediaStudioApi.recordingStatus();
  for (let attempt = 0; attempt < 15; attempt += 1) {
    await sleepMs(60);
    live = MediaStudioApi.recordingStatus();
    if (live.bytesWritten > 4096 && live.livePeaks.some((p) => p > 0.05)) break;
  }
  expect(live.ok).toBe(true);
  expect(live.active).toBe(true);
  expect(live.paused).toBe(false);
  expect(live.bytesWritten).toBeGreaterThan(44);
  expect(live.livePeaks.length).toBe(48);
  expect(live.livePeaks.some((p) => p > 0.05)).toBe(true);
  expect(Number.isFinite(live.rmsDb)).toBe(true);
  expect(live.rmsDb).toBeGreaterThan(-60);

  // 3. pauseRecording -> 验证 paused 状态与 elapsedMs 冻结 -> resumeRecording
  const pauseRes = MediaStudioApi.pauseRecording();
  expect(pauseRes.ok).toBe(true);
  const pausedSnap1 = MediaStudioApi.recordingStatus();
  expect(pausedSnap1.paused).toBe(true);
  await sleepMs(130);
  const pausedSnap2 = MediaStudioApi.recordingStatus();
  expect(pausedSnap2.paused).toBe(true);
  expect(Math.abs(pausedSnap2.elapsedMs - pausedSnap1.elapsedMs)).toBeLessThanOrEqual(35);

  const resumeRes = MediaStudioApi.resumeRecording();
  expect(resumeRes.ok).toBe(true);
  await sleepMs(140);
  const resumedSnap = MediaStudioApi.recordingStatus();
  expect(resumedSnap.active).toBe(true);
  expect(resumedSnap.paused).toBe(false);
  expect(resumedSnap.elapsedMs).toBeGreaterThan(pausedSnap2.elapsedMs + 50);

  // 4. stopRecording (300Hz Butterworth 高通滤风噪 + -1.0 dBFS 归一化)
  const stopRes = MediaStudioApi.stopRecording(
    JSON.stringify({
      discard: false,
      highPassHz: 300,
      normalize: true,
    }),
  );
  expect(stopRes.ok).toBe(true);
  expect(stopRes.discarded).toBe(false);
  expect(typeof stopRes.savedPath).toBe("string");
  expect(stopRes.durationSec).toBeGreaterThan(0.18);
  expect(stopRes.sizeBytes).toBeGreaterThan(8000);
  sharedRecordedWavPath = stopRes.savedPath!;

  // 5. probeMedia 验证 96 柱波形、3.8kHz 合成鸟鸣主频与 -1.0 dBFS 峰值归一化
  const probe = MediaStudioApi.probeMedia(sharedRecordedWavPath);
  expect(probe.ok).toBe(true);
  expect(probe.mediaKind).toBe("audio");
  expect(probe.sampleRate).toBe(48000);
  expect(probe.channels).toBe(1);
  expect(probe.bitDepth).toBe(16);
  expect(probe.waveformPeaks.length).toBe(96);
  expect(probe.waveformPeaks.some((v) => v > 0.5)).toBe(true);
  expect(probe.dominantFreqHz).not.toBeNull();
  expect(probe.dominantFreqHz!).toBeGreaterThan(3000);
  expect(probe.dominantFreqHz!).toBeLessThan(4600);
  expect(probe.peakDb).not.toBeNull();
  expect(probe.peakDb!).toBeGreaterThan(-2.5);
  expect(probe.peakDb!).toBeLessThanOrEqual(0.1);

  // 6. processAudioClip A-B 选段裁剪 (0.04s .. 0.20s)
  const trimEnd = Math.min(0.2, Math.max(0.16, stopRes.durationSec * 0.8));
  const clipRes = MediaStudioApi.processAudioClip(
    JSON.stringify({
      sourcePath: sharedRecordedWavPath,
      startSec: 0.02,
      endSec: trimEnd,
      highPassHz: 300,
      normalize: true,
      outputSuffix: "选段",
    }),
  );
  expect(clipRes.ok).toBe(true);
  expect(typeof clipRes.savedPath).toBe("string");
  expect(clipRes.fileName).toContain("_选段");
  expect(clipRes.durationSec).toBeGreaterThan(0.1);
  expect(clipRes.durationSec).toBeLessThan(stopRes.durationSec + 0.02);

  const clipProbe = MediaStudioApi.probeMedia(clipRes.savedPath!);
  expect(clipProbe.ok).toBe(true);
  expect(clipProbe.waveformPeaks.length).toBe(96);

  // 7. listPhotoVoiceMemos 检索到照片伴生声记（包含原声记与选段副本）
  const memosRes = MediaStudioApi.listPhotoVoiceMemos(fakePhotoPath);
  expect(memosRes.ok).toBe(true);
  expect(memosRes.memos.length).toBeGreaterThanOrEqual(2);
  expect(memosRes.memos.some((m) => m.path === sharedRecordedWavPath)).toBe(true);

  // 8. discard: true 丢弃会话不残留文件
  const discardStart = MediaStudioApi.startRecording(
    JSON.stringify({
      outputDir: TMP_STUDIO_DIR,
      filePrefix: "丢弃验证",
      syntheticTest: true,
    }),
  );
  expect(discardStart.ok).toBe(true);
  await sleepMs(60);
  const discardStop = MediaStudioApi.stopRecording(JSON.stringify({ discard: true }));
  expect(discardStop.ok).toBe(true);
  expect(discardStop.discarded).toBe(true);
  expect(discardStop.savedPath).toBeNull();
});

test("AudioRecorderDialog & multimodalMedia UI: menu/status entry, scope switch, synthetic recording & saving, and bottom spectrogram dock at 1366x768 & 1024x600", async () => {
  const startCalls: Record<string, unknown>[] = [];

  const buildModules = () => ({
    "nsh/desktop": {
      "FileDialog.openFolder": async () => FIXTURE_FOLDER,
    },
    "pitta-native": {
      "PluginApi.pickFolder": async () => ({
        ok: true,
        cancelled: false,
        path: FIXTURE_FOLDER,
        name: "open-import-assets",
      }),
      "MediaStudioApi.startRecording": (raw: string) => {
        const parsed = JSON.parse(raw) as Record<string, unknown>;
        startCalls.push(parsed);
        return MediaStudioApi.startRecording(
          JSON.stringify({
            ...parsed,
            outputDir: TMP_STUDIO_DIR,
            syntheticTest: true,
          }),
        );
      },
      "MediaStudioApi.listPhotoVoiceMemos": () =>
        MediaStudioApi.listPhotoVoiceMemos(`${TMP_STUDIO_DIR}/sample-0.jpg`),
    },
  });

  const app = await open("./App.tsx", {
    ...WIDE,
    modules: buildModules(),
  } as any);

  // 打开真实样例图目录（首张照片 sample-0.jpg 自动选中，全部走 App 线程真实 StateStore）
  await app.press("id:grid-open-directory");
  await app.waitFor("id:grid-list", { timeout: 10000 });
  await app.wait(60);

  // 1. 从顶部菜单栏「识别 -> 鸟鸣录音」打开录音工作室弹窗
  await app.press("id:menu-recognize");
  await app.waitFor("id:menu-recognize-popover", { timeout: 3000 });
  await app.press("id:menu-audio-recorder");
  await app.waitFor("id:audio-recorder-dialog", { timeout: 5000 });

  expectInsideViewport(
    findByTestId(app.layoutTree() as LayoutNode[], "audio-recorder-dialog"),
    "audio-recorder-dialog-1366x768",
    WIDE.width,
    WIDE.height,
  );

  // 2. 当前选中静帧照片，验证「独立鸟鸣」与「照片声记」双作用域切换
  await app.press("id:recorder-mode-switch-standalone");
  await app.wait(40);
  expect(app.texts().some((t: string) => t.includes("鸟鸣_*.wav"))).toBe(true);

  await app.press("id:recorder-mode-switch-photo_memo");
  await app.wait(40);
  expect(app.texts().some((t: string) => t.includes("sample-0_声记_*.wav"))).toBe(true);

  // 切换低切 250Hz 后启动真实合成录音，轮询直到进入「录音中」，再暂停并完成保存
  await app.press("id:recorder-hp-250");
  await app.press("id:recorder-btn-start");
  await app.waitUntil(() => app.texts().includes("录音中"), { timeout: 3000 });
  expect(app.shows("id:recorder-live-stage")).toBe(true);
  expect(app.shows("id:recorder-live-waveform")).toBe(true);
  expect(app.shows("id:recorder-vu-meter")).toBe(true);
  expect(startCalls.length).toBe(1);
  expect(String(startCalls[0].relatedPhotoPath ?? "")).toContain("sample-0.jpg");

  await sleepMs(160);
  await app.press("id:recorder-btn-pause");
  await app.waitUntil(() => app.texts().includes("已暂停"), { timeout: 2000 });
  await app.press("id:recorder-btn-pause");
  await app.waitUntil(() => app.texts().includes("录音中"), { timeout: 2000 });

  await app.press("id:recorder-btn-stop");
  await app.waitFor("id:recorder-last-saved", { timeout: 4000 });
  expect(app.shows("id:recorder-audition-play")).toBe(true);
  expect(app.shows("id:recorder-open-in-preview")).toBe(true);
  expect(app.texts().some((t: string) => t.includes("sample-0_声记_"))).toBe(true);

  // 关闭弹窗，再通过菜单「识别 -> 声纹与录音台」打开底栏 200px 原生声纹工作台
  await app.keyboard.press("escape");
  await app.waitFor("id:audio-recorder-dialog", { state: "gone", timeout: 3000 });

  await app.press("id:menu-recognize");
  await app.waitFor("id:menu-recognize-popover", { timeout: 3000 });
  await app.press("id:menu-audio-workbench");
  await app.waitFor("id:mm-audio-spectrogram", { timeout: 4000 });

  expect(app.shows("id:mm-workbench-left")).toBe(true);
  expect(app.shows("id:mm-workbench-stage")).toBe(true);
  expect(app.shows("id:mm-workbench-waveform")).toBe(true);
  await app.waitUntil(
    () => app.texts().some((t: string) => t.startsWith("照片声记 (") && !t.startsWith("照片声记 (0)")),
    { timeout: 3000 },
  );
  expectInsideViewport(
    findByTestId(app.layoutTree() as LayoutNode[], "mm-audio-spectrogram"),
    "mm-audio-spectrogram-1366x768",
    WIDE.width,
    WIDE.height,
  );

  // 3. 1024x600 紧凑视口：打开底栏声纹台 + 状态栏胶囊一键唤起鸟鸣录音机均零溢出
  const narrowApp = await open("./App.tsx", {
    ...NARROW,
    modules: buildModules(),
  } as any);
  await narrowApp.waitFor("id:mm-status-recorder", { timeout: 4000 });
  await narrowApp.press("id:menu-recognize");
  await narrowApp.waitFor("id:menu-recognize-popover", { timeout: 3000 });
  await narrowApp.press("id:menu-audio-workbench");
  await narrowApp.waitFor("id:mm-audio-spectrogram", { timeout: 4000 });
  expectInsideViewport(
    findByTestId(narrowApp.layoutTree() as LayoutNode[], "mm-audio-spectrogram"),
    "mm-audio-spectrogram-1024x600",
    NARROW.width,
    NARROW.height,
  );

  await narrowApp.press("id:mm-status-recorder");
  await narrowApp.waitFor("id:audio-recorder-dialog", { timeout: 4000 });
  expectInsideViewport(
    findByTestId(narrowApp.layoutTree() as LayoutNode[], "audio-recorder-dialog"),
    "audio-recorder-dialog-1024x600",
    NARROW.width,
    NARROW.height,
  );
  await narrowApp.keyboard.press("escape");
  await narrowApp.waitFor("id:audio-recorder-dialog", { state: "gone", timeout: 3000 });
});

test("MediaPreviewStage video & audio transport controls, frame capture, A-B DSP tools, and zero overflow at 1366x768 & 1024x600", async () => {
  previewView.fit();
  shellUi.layout.set(withDockOpen(shellUi.layout(), "bottom", true));
  shellUi.bottomPanel.set("audio_spectrogram");

  const capturedFrames: Record<string, unknown>[] = [];
  const processedClips: Record<string, unknown>[] = [];
  const dispatchedCmds: Record<string, unknown>[] = [];
  let rescanCount = 0;

  // 确保有一段真实可探测的合成鸟鸣 WAV 文件
  if (!sharedRecordedWavPath) {
    const sr = MediaStudioApi.startRecording(
      JSON.stringify({ outputDir: TMP_STUDIO_DIR, filePrefix: "预览测试", syntheticTest: true }),
    );
    await sleepMs(160);
    const st = MediaStudioApi.stopRecording(JSON.stringify({ normalize: true }));
    sharedRecordedWavPath = st.savedPath ?? sr.outputPath ?? `${TMP_STUDIO_DIR}/fallback.wav`;
  }

  for (const vp of [WIDE, NARROW]) {
    // A. 视频预览与播放控制（播放挂载 <Video>、逐帧 ±1帧、倍速、A-B 循环、抓帧入库）
    const videoApp = await open("./App.tsx", {
      ...vp,
      modules: {
        "pitta-native": {
          "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
          "StateApi.shell": {
            photoCount: 1,
            visible: 1,
            selectedCount: 1,
            revision: 1,
            viewMode: "preview",
            cropMode: false,
            cropDraft: null,
          },
          "StateApi.selectionInfo": {
            index: 0,
            name: "kingfisher_dive.mp4",
            path: `${FIXTURE_FOLDER}/kingfisher_dive.mp4`,
            mediaKind: "video",
            mediaSummary: "MP4 视频  00:12  1920x1080  25fps",
            taxonName: "普通翠鸟",
            mediaPreviewPath: `${FIXTURE_FOLDER}/sample-1.jpg`,
            mediaPreviewLoading: false,
            mediaPreviewFailed: false,
          },
          "StateApi.items": {
            total: 1,
            items: [
              {
                index: 0,
                name: "kingfisher_dive.mp4",
                path: `${FIXTURE_FOLDER}/kingfisher_dive.mp4`,
                isVideo: true,
                taxonName: "普通翠鸟",
              },
            ],
          },
          "StateApi.adjust": {
            exposure: 0,
            contrast: 0,
            saturation: 0,
            shadows: 0,
            highlights: 0,
            temperature: 0,
            tint: 0,
          },
          "TaskApi.rescan": () => {
            rescanCount += 1;
            return { ok: true };
          },
          "MediaStudioApi.captureVideoFrame": (raw: string) => {
            const req = JSON.parse(raw) as Record<string, unknown>;
            capturedFrames.push(req);
            return {
              ok: true,
              savedPath: `${TMP_STUDIO_DIR}/kingfisher_dive_帧_00m00s_040.jpg`,
              fileName: "kingfisher_dive_帧_00m00s_040.jpg",
              timeSec: req.timeSec ?? 0.04,
            };
          },
        },
      },
    } as any);

    await videoApp.waitFor("id:preview-media-stage", { timeout: 5000 });
    expect(videoApp.shows("id:media-transport-bar")).toBe(true);
    expect(videoApp.shows("id:media-step-prev-frame")).toBe(true);
    expect(videoApp.shows("id:media-step-next-frame")).toBe(true);
    expect(videoApp.shows("id:media-video-capture-frame")).toBe(true);

    // 点击播放挂载内嵌 <Video testID="media-video-player">
    await videoApp.press("id:media-transport-play");
    await videoApp.waitFor("id:media-video-player", { timeout: 2000 });

    // 逐帧步进 +1帧（自动暂停并前进 0.04s）、切换倍速、推进 A-B 循环与抓帧入库
    await videoApp.press("id:media-step-next-frame");
    await videoApp.press("id:media-transport-rate");
    await videoApp.wait(30);
    expect(videoApp.texts()).toContain("1.5×");

    await videoApp.press("id:media-transport-ab");
    await videoApp.wait(30);
    expect(videoApp.texts()).toContain("A→…");

    const beforeCap = capturedFrames.length;
    await videoApp.press("id:media-video-capture-frame");
    await videoApp.waitUntil(() => capturedFrames.length > beforeCap, { timeout: 2000 });
    await videoApp.waitUntil(
      () => videoApp.texts().some((t: string) => t.includes("已抓帧 kingfisher_dive_帧_")),
      { timeout: 2000 },
    );

    // 打开底栏声纹工作台，验证视频预览舞台 + 播放控制栏 + 底栏声纹台在当前视口内同时展开零溢出
    await videoApp.press("id:menu-recognize");
    await videoApp.waitFor("id:menu-recognize-popover", { timeout: 3000 });
    await videoApp.press("id:menu-audio-workbench");
    await videoApp.waitFor("id:mm-audio-spectrogram", { timeout: 3000 });

    const vTree = videoApp.layoutTree() as LayoutNode[];
    expectInsideViewport(findByTestId(vTree, "preview-media-stage"), `video-stage-${vp.width}x${vp.height}`, vp.width, vp.height);
    expectInsideViewport(findByTestId(vTree, "media-transport-bar"), `video-transport-${vp.width}x${vp.height}`, vp.width, vp.height);
    expectInsideViewport(findByTestId(vTree, "mm-audio-spectrogram"), `video-dock-${vp.width}x${vp.height}`, vp.width, vp.height);

    // B. 音频预览与声纹播放控制（真实 probeMedia 遥测、播放游标、A-B 选段裁剪、低切降噪、一键打开录音机）
    const audioApp = await open("./App.tsx", {
      ...vp,
      modules: {
        "pitta-native": {
          "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
          "StateApi.shell": {
            photoCount: 1,
            visible: 1,
            selectedCount: 1,
            revision: 1,
            viewMode: "preview",
            cropMode: false,
            cropDraft: null,
          },
          "StateApi.selectionInfo": {
            index: 0,
            name: "bush_warbler.wav",
            path: sharedRecordedWavPath,
            mediaKind: "audio",
            mediaSummary: "WAV 音频  00:04  48 kHz",
            taxonName: "强脚树莺",
            mediaPreviewPath: `${FIXTURE_FOLDER}/sample-2.jpg`,
            mediaPreviewLoading: false,
            mediaPreviewFailed: false,
          },
          "StateApi.items": {
            total: 1,
            items: [{ index: 0, name: "bush_warbler.wav", path: sharedRecordedWavPath, taxonName: "强脚树莺" }],
          },
          "StateApi.adjust": {
            exposure: 0,
            contrast: 0,
            saturation: 0,
            shadows: 0,
            highlights: 0,
            temperature: 0,
            tint: 0,
          },
          "StateApi.dispatch": (raw: string) => {
            dispatchedCmds.push(JSON.parse(raw) as Record<string, unknown>);
            return { ok: true, revision: 2, domains: [] };
          },
          "TaskApi.rescan": () => {
            rescanCount += 1;
            return { ok: true };
          },
          "MediaStudioApi.processAudioClip": (raw: string) => {
            const req = JSON.parse(raw) as Record<string, unknown>;
            processedClips.push(req);
            return MediaStudioApi.processAudioClip(raw);
          },
        },
      },
    } as any);

    await audioApp.waitFor("id:preview-media-stage", { timeout: 5000 });
    // 同步展开底栏声纹工作台，验证音频预览舞台与底栏 6 格声学遥测联动
    await audioApp.press("id:menu-recognize");
    await audioApp.waitFor("id:menu-recognize-popover", { timeout: 3000 });
    await audioApp.press("id:menu-audio-workbench");
    await audioApp.waitFor("id:mm-audio-spectrogram", { timeout: 3000 });

    expect(audioApp.shows("id:media-audio-playhead")).toBe(true);
    expect(audioApp.shows("id:media-step-back")).toBe(true);
    expect(audioApp.shows("id:media-step-forward")).toBe(true);
    expect(audioApp.shows("id:media-audio-trim")).toBe(true);
    expect(audioApp.shows("id:media-audio-highpass")).toBe(true);

    // 等待真实 MediaStudioApi.probeMedia 返回 48.0 kHz 声学遥测与底栏遥测网格
    await audioApp.waitUntil(
      () => audioApp.texts().some((t: string) => t.includes("48.0 kHz") && t.includes("主频")),
      { timeout: 3000 },
    );

    // 音频倍速切换（1.0× -> 1.25×）、闭合 A-B 选段并触发「裁剪选段」与「低切降噪」
    await audioApp.press("id:media-transport-rate");
    await audioApp.wait(30);
    expect(audioApp.texts()).toContain("1.25×");

    await audioApp.press("id:media-transport-ab"); // 设置 A 点
    await audioApp.press("id:media-step-forward"); // +2s
    await audioApp.press("id:media-transport-ab"); // 设置 B 点 -> 循环中
    await audioApp.waitFor("id:media-audio-ab-band", { timeout: 2000 });
    expect(audioApp.texts()).toContain("循环中");

    const beforeClips = processedClips.length;
    await audioApp.press("id:media-audio-trim");
    await audioApp.waitUntil(() => processedClips.length > beforeClips, { timeout: 3000 });

    const beforeHp = processedClips.length;
    await audioApp.press("id:media-audio-highpass");
    await audioApp.waitUntil(() => processedClips.length > beforeHp, { timeout: 3000 });

    // 从媒体舞台顶部「录音」按钮一键唤起鸟鸣录音机命令
    const beforeCmds = dispatchedCmds.length;
    await audioApp.press("id:media-open-recorder");
    await audioApp.waitUntil(() => dispatchedCmds.length > beforeCmds, { timeout: 2000 });
    expect(
      dispatchedCmds.some(
        (c) =>
          c.kind === "OpenDialog" &&
          typeof c.dialog === "object" &&
          (c.dialog as { slotId?: string }).slotId === "audio_recorder",
      ),
    ).toBe(true);

    const aTree = audioApp.layoutTree() as LayoutNode[];
    expectInsideViewport(findByTestId(aTree, "preview-media-stage"), `audio-stage-${vp.width}x${vp.height}`, vp.width, vp.height);
    expectInsideViewport(findByTestId(aTree, "media-transport-bar"), `audio-transport-${vp.width}x${vp.height}`, vp.width, vp.height);
    expectInsideViewport(findByTestId(aTree, "mm-audio-spectrogram"), `audio-dock-${vp.width}x${vp.height}`, vp.width, vp.height);
  }

  expect(rescanCount).toBeGreaterThanOrEqual(4);
});
