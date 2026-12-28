// 内置观鸟插件：多模态媒体、鸟鸣录音与原生声纹工作台（com.pitta.ext.multimodal-media）。
import { cleanup, computed, effect, keymap, Scroll, signal, Text, token, View, type Component } from "nsh";
import { Badge, Button, Icon } from "../../../kit";
import { HAIRLINE, RADIUS, TEXT } from "../../../kit/tokens";
import {
  AudioRecorderDialog,
  createAuditionController,
  ensureGlobalRecordingPoller,
  formatCompactClock,
  getMediaStudio,
  pollRecordingStatusOnce,
  primeAudioRecorderLaunch,
  readMediaProbe,
  readPhotoVoiceMemos,
  readSelectedMediaContext,
  recorderLiveSummary,
  resamplePeaks,
  triggerLibraryRescan,
  voiceMemoRevision,
  type MediaProbeInfo,
  type PhotoVoiceMemoItem,
  type RecorderScopeMode,
  type SelectedMediaContext,
} from "../../dialogs/AudioRecorderDialog";
import { subscribeStateBus } from "../../stateBus";
import { insetSurface, shellFocus, textStyle } from "../../style";
import { getBuiltinHostApi, isExtensionEnabled, type PittaHostApi } from "../hostApi";

export const PLUGIN_ID = "com.pitta.ext.multimodal-media";
export const LEGACY_ID = "pitta.bundled.multimodal-media";

const WORKBENCH_BAR_COUNT = 64;

function formatKhz(hz: number | null | undefined, digits = 1): string {
  if (typeof hz !== "number" || !Number.isFinite(hz) || hz <= 0) return "-";
  return (hz / 1000).toFixed(digits) + " kHz";
}

function formatBitChannels(bitDepth: number | null | undefined, channels: number | null | undefined): string {
  const parts: string[] = [];
  if (typeof bitDepth === "number" && bitDepth > 0) parts.push(String(bitDepth) + "bit");
  if (typeof channels === "number" && channels > 0) parts.push(String(channels) + "ch");
  return parts.length > 0 ? parts.join("/") : "-";
}

function formatInspectorMediaSummary(
  sel: SelectedMediaContext | null,
  probe: MediaProbeInfo | null,
): string {
  if (sel == null) return "媒体与声纹";
  if (probe == null) {
    return sel.mediaKind === "video" ? "视频与音轨" : sel.mediaKind === "audio" ? "音频与声纹" : "媒体与声纹";
  }
  const parts: string[] = [];
  if (sel.mediaKind === "video") {
    if (probe.videoCodec) parts.push(probe.videoCodec.toUpperCase());
    if (typeof probe.fps === "number" && probe.fps > 0) parts.push(String(Math.round(probe.fps)) + "fps");
    if (typeof probe.sampleRate === "number" && probe.sampleRate > 0) parts.push(formatKhz(probe.sampleRate, 1));
    if (typeof probe.durationSec === "number" && probe.durationSec > 0) parts.push(formatCompactClock(probe.durationSec));
  } else {
    if (typeof probe.sampleRate === "number" && probe.sampleRate > 0) parts.push(formatKhz(probe.sampleRate, 1));
    if (typeof probe.dominantFreqHz === "number" && probe.dominantFreqHz > 0) {
      parts.push("主频 " + formatKhz(probe.dominantFreqHz, 2));
    }
    if (typeof probe.durationSec === "number" && probe.durationSec > 0) parts.push(formatCompactClock(probe.durationSec));
  }
  return parts.length > 0 ? parts.join(" / ") : "媒体与声纹";
}

function TelemetryCell(props: { label: string; value: string; testID?: string }) {
  return (
    <View testID={props.testID} style={{ flexDirection: "row", alignItems: "center", gap: 4, minWidth: 0 }}>
      <Text style={textStyle("caption", "muted-foreground")}>{props.label}</Text>
      <Text
        style={[
          textStyle("caption", "foreground", "600"),
          { fontVariant: ["tabular-nums"], numberOfLines: 1, textOverflow: "ellipsis" },
        ]}
      >
        {props.value || "-"}
      </Text>
    </View>
  );
}

export function activateMultimodalMedia(api: PittaHostApi): void {
  const openRecorderDialog = (mode?: RecorderScopeMode | null, explicitPhotoPath?: string | null) => {
    const sel = readSelectedMediaContext();
    const photoPath =
      explicitPhotoPath !== undefined
        ? explicitPhotoPath
        : sel?.mediaKind === "image"
          ? sel.path
          : null;
    const resolvedMode: RecorderScopeMode | null =
      mode != null ? mode : null;
    primeAudioRecorderLaunch({ mode: resolvedMode, photoPath });
    api.openDialog("audio_recorder", PLUGIN_ID);
  };

  const openPhotoMemoOrStandaloneRecorder = () => {
    const sel = readSelectedMediaContext();
    if (sel != null && sel.mediaKind === "image") {
      openRecorderDialog("photo_memo", sel.path);
    } else {
      openRecorderDialog("standalone", null);
    }
  };

  const AudioRecorderModal: Component = () => (
    <AudioRecorderDialog onClose={() => api.closeDialog()} />
  );

  // 右栏媒体信息检查器卡片：严格控制 1 行紧凑布局，确保 1366x768 info-list 绝不纵向溢出。
  const MediaInfoPanel: Component = () => {
    const initialSel = readSelectedMediaContext();
    const selected = signal<SelectedMediaContext | null>(initialSel);
    const probe = signal<MediaProbeInfo | null>(
      initialSel != null && initialSel.mediaKind !== "image"
        ? readMediaProbe(initialSel.path, (asyncProbe) => probe.set(asyncProbe))
        : null,
    );

    let lastProbedPath = initialSel != null && initialSel.mediaKind !== "image" ? initialSel.path : "";
    effect(() => {
      const stop = subscribeStateBus(
        () => {
          const next = readSelectedMediaContext();
          selected.set(next);
          const nextPath = next != null && next.mediaKind !== "image" ? next.path : "";
          if (nextPath !== lastProbedPath) {
            lastProbedPath = nextPath;
            probe.set(
              nextPath.length > 0
                ? readMediaProbe(nextPath, (asyncProbe) => {
                    if (lastProbedPath === nextPath) probe.set(asyncProbe);
                  })
                : null,
            );
          }
        },
        { domains: ["selection", "library"] },
      );
      return stop ?? undefined;
    });

    const summaryText = computed(() => formatInspectorMediaSummary(selected(), probe()));

    return (
      <View
        testID="mm-media-info"
        style={{
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 6,
          minWidth: 0,
        }}
      >
        <Text
          style={{
            flex: 1,
            minWidth: 0,
            fontSize: TEXT.caption,
            color: token("muted-foreground"),
            numberOfLines: 1,
            textOverflow: "ellipsis",
            fontVariant: ["tabular-nums"],
          }}
        >
          {summaryText()}
        </Text>
        <View style={{ flexShrink: 0, flexDirection: "row", alignItems: "center", gap: 4 }}>
          <Button
            testID="mm-open-recorder"
            label="录音"
            variant="ghost"
            size="sm"
            onPress={() => openRecorderDialog(null)}
          />
          <Button
            testID="mm-open-spectrogram"
            label="声纹频谱台"
            variant="secondary"
            size="sm"
            onPress={() => api.openToolWindow("audio_spectrogram", "bottom")}
          />
        </View>
      </View>
    );
  };

  // 底栏原生 200px 声纹与录音工作台（替代旧外部进程空壳 SlotBridgeView）。
  const AudioSpectrogramPanel: Component = () => {
    const initialSel = readSelectedMediaContext();
    const selected = signal<SelectedMediaContext | null>(initialSel);
    const memos = signal<PhotoVoiceMemoItem[]>(
      initialSel?.mediaKind === "image"
        ? readPhotoVoiceMemos(initialSel.path, (asyncMemos) => memos.set(asyncMemos))
        : [],
    );
    const activeProbe = signal<MediaProbeInfo | null>(
      initialSel != null && initialSel.mediaKind !== "image"
        ? readMediaProbe(initialSel.path, (asyncProbe) => activeProbe.set(asyncProbe))
        : null,
    );
    const processingLowCut = signal<boolean>(false);

    const audition = createAuditionController();
    cleanup(() => audition.stop());

    const refreshSelectionData = () => {
      const next = readSelectedMediaContext();
      selected.set(next);
      if (next == null) {
        memos.set([]);
        activeProbe.set(null);
        return;
      }
      if (next.mediaKind === "image") {
        const list = readPhotoVoiceMemos(next.path, (asyncList) => {
          memos.set(asyncList);
          if (asyncList.length > 0) {
            const p = readMediaProbe(asyncList[0].path, (ap) => activeProbe.set(ap));
            if (p != null) activeProbe.set(p);
          }
        });
        memos.set(list);
        activeProbe.set(
          list.length > 0
            ? readMediaProbe(list[0].path, (ap) => activeProbe.set(ap))
            : null,
        );
      } else {
        memos.set([]);
        activeProbe.set(readMediaProbe(next.path, (ap) => activeProbe.set(ap)));
      }
    };

    effect(() => {
      const stop = subscribeStateBus(
        () => {
          refreshSelectionData();
        },
        { domains: ["selection", "library"] },
      );
      return stop ?? undefined;
    });

    let lastMemoRev = voiceMemoRevision();
    effect(() => {
      const rev = voiceMemoRevision();
      if (rev !== lastMemoRev) {
        lastMemoRev = rev;
        queueMicrotask(() => refreshSelectionData());
      }
    });

    const isAudioOrVideo = computed(() => {
      const sel = selected();
      return sel != null && (sel.mediaKind === "audio" || sel.mediaKind === "video");
    });
    const isImageSelected = computed(() => selected()?.mediaKind === "image");

    const displayBars = computed(() => {
      const peaks = activeProbe()?.waveformPeaks;
      if (Array.isArray(peaks) && peaks.length > 0) {
        return resamplePeaks(peaks, WORKBENCH_BAR_COUNT);
      }
      return new Array<number>(WORKBENCH_BAR_COUNT).fill(0.08);
    });

    const playbackRatio = computed(() => {
      const dur = audition.durationSec() || activeProbe()?.durationSec || 0;
      if (!audition.playing() || dur <= 0) return 0;
      return Math.max(0, Math.min(1, audition.positionSec() / dur));
    });

    const runLowCutDenoise = () => {
      const sel = selected();
      if (sel == null || processingLowCut()) return;
      const studio = getMediaStudio();
      if (studio == null || typeof studio.processAudioClip !== "function") {
        api.notify("音频处理引擎未就绪", true);
        return;
      }
      processingLowCut.set(true);
      const finish = (res: Record<string, any> | null) => {
        processingLowCut.set(false);
        if (res == null || res.ok === false) {
          api.notify(typeof res?.error === "string" ? res.error : "低切降噪失败", true);
          return;
        }
        triggerLibraryRescan();
        const outName = typeof res.fileName === "string" && res.fileName.length > 0 ? res.fileName : "降噪音频";
        api.notify("已生成低切降噪副本 " + outName);
      };
      try {
        const raw = studio.processAudioClip(
          JSON.stringify({
            sourcePath: sel.path,
            highPassHz: 300,
            normalize: true,
            outputSuffix: "低切300Hz",
          }),
        );
        if (raw != null && typeof raw.then === "function") {
          raw.then((r: any) => finish(r)).catch(() => finish(null));
        } else {
          finish(raw ?? null);
        }
      } catch {
        finish(null);
      }
    };

    const liveRec = () => recorderLiveSummary();

    return (
      <View
        testID="mm-audio-spectrogram"
        style={{
          flex: 1,
          minWidth: 0,
          minHeight: 0,
          flexDirection: "row",
          paddingHorizontal: 8,
          paddingVertical: 4,
          gap: 8,
          backgroundColor: token("background"),
        }}
      >
        {/* 左栏：快捷录音与当前照片声记列表 */}
        <View
          testID="mm-workbench-left"
          style={[
            insetSurface({ padding: 5, gap: 3 }),
            { width: 224, flexShrink: 0, minHeight: 0, overflow: "hidden" },
          ]}
        >
          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 4 }}>
            <Text style={textStyle("caption", "foreground", "600")}>{"声纹与媒体"}</Text>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexShrink: 0 }}>
              <If when={isImageSelected()}>
                <Button
                  testID="mm-dock-add-memo"
                  size="sm"
                  variant="secondary"
                  label="+ 录声记"
                  onPress={() => openRecorderDialog("photo_memo", selected()?.path ?? null)}
                />
              </If>
              <Button
                testID="mm-dock-open-recorder"
                size="sm"
                variant={liveRec().active ? "danger" : "primary"}
                label={liveRec().active ? "● " + formatCompactClock(liveRec().elapsedMs / 1000) : "录音机"}
                onPress={() => openRecorderDialog(null)}
              />
            </View>
          </View>

          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 4 }}>
            <Text
              testID="mm-memo-heading"
              style={[textStyle("caption", "muted-foreground"), { fontVariant: ["tabular-nums"] }]}
            >
              {"照片声记 (" + String(memos().length) + ")"}
            </Text>
            <Text
              style={[
                textStyle("caption", "muted-foreground"),
                { flex: 1, minWidth: 0, textAlign: "right", numberOfLines: 1, textOverflow: "ellipsis" },
              ]}
            >
              {selected()?.name ?? "-"}
            </Text>
          </View>

          <If
            when={memos().length > 0}
            else={
              <View style={{ flex: 1, minHeight: 0, justifyContent: "center" }}>
                <Text style={textStyle("caption", "muted-foreground")}>
                  {isImageSelected() ? "暂无关联声记" : "-"}
                </Text>
              </View>
            }
          >
            <Scroll style={{ flex: 1, minHeight: 0 }} contentStyle={{ flexDirection: "column", gap: 3 }}>
              <Each of={memos()} key={(m) => m.path}>
                {(memo, idx) => {
                  const playingThis = () => audition.activePath() === memo().path && audition.playing();
                  return (
                    <View
                      testID={"mm-memo-item-" + String(idx())}
                      accessible
                      role="button"
                      focusable
                      accessibilityLabel={memo().name}
                      onPress={() => {
                        audition.toggle(memo().path);
                        const p = readMediaProbe(memo().path, (ap) => activeProbe.set(ap));
                        if (p != null) activeProbe.set(p);
                      }}
                      style={{
                        height: 24,
                        paddingHorizontal: 6,
                        borderRadius: RADIUS.inner,
                        flexDirection: "row",
                        alignItems: "center",
                        gap: 5,
                        backgroundColor: playingThis() ? token("selection") : token("card"),
                        borderWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: playingThis() ? token("primary") : token("border"),
                      }}
                      hoverStyle={{ backgroundColor: playingThis() ? token("selection") : token("accent") }}
                      focusStyle={shellFocus()}
                    >
                      <Icon
                        name="play"
                        size={11}
                        color={playingThis() ? token("primary") : token("muted-foreground")}
                      />
                      <Text
                        style={[
                          textStyle("caption", playingThis() ? "primary" : "foreground", playingThis() ? "600" : "400"),
                          { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" },
                        ]}
                      >
                        {memo().name}
                      </Text>
                      <Text
                        style={[
                          textStyle("caption", "muted-foreground"),
                          { flexShrink: 0, fontVariant: ["tabular-nums"] },
                        ]}
                      >
                        {formatCompactClock(memo().durationSec)}
                      </Text>
                    </View>
                  );
                }}
              </Each>
            </Scroll>
          </If>
        </View>

        {/* 右栏：音视频波形与声学遥测 / 照片伴生声记与快速开录 */}
        <View
          testID="mm-workbench-stage"
          style={[
            insetSurface({ padding: 5, gap: 3 }),
            { flex: 1, minWidth: 0, minHeight: 0, overflow: "hidden", justifyContent: "space-between" },
          ]}
        >
          <If
            when={isAudioOrVideo()}
            else={
              <View style={{ flex: 1, minWidth: 0, minHeight: 0, flexDirection: "column", justifyContent: "space-between", gap: 3 }}>
                <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6, minWidth: 0 }}>
                  <View style={{ flexDirection: "row", alignItems: "center", gap: 6, flex: 1, minWidth: 0 }}>
                    <Text
                      style={[
                        textStyle("caption", "foreground", "600"),
                        { flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" },
                      ]}
                    >
                      {selected()?.name ?? "-"}
                    </Text>
                    <If when={selected()?.taxonName != null}>
                      {() => <Badge tone="primary" label={selected()?.taxonName ?? ""} />}
                    </If>
                  </View>
                  <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexShrink: 0 }}>
                    <If when={memos().length > 0}>
                      <Button
                        testID="mm-workbench-play-memo"
                        size="sm"
                        variant="secondary"
                        icon="play"
                        label={
                          audition.activePath() === memos()[0]?.path && audition.playing() ? "暂停声记" : "播放声记"
                        }
                        onPress={() => {
                          const first = memos()[0];
                          if (first) audition.toggle(first.path);
                        }}
                      />
                    </If>
                    <Button
                      testID="mm-workbench-record-memo"
                      size="sm"
                      variant="primary"
                      icon="dot"
                      label="录制本张声记"
                      disabled={!isImageSelected()}
                      onPress={() => openRecorderDialog("photo_memo", selected()?.path ?? null)}
                    />
                    <Button
                      testID="mm-workbench-record-standalone"
                      size="sm"
                      variant="secondary"
                      label="新建独立鸟鸣录音"
                      onPress={() => openRecorderDialog("standalone", null)}
                    />
                  </View>
                </View>

                <View
                  testID="mm-workbench-waveform"
                  style={{
                    flex: 1,
                    minHeight: 24,
                    maxHeight: 34,
                    flexDirection: "row",
                    alignItems: "center",
                    gap: 1.5,
                    paddingHorizontal: 4,
                    borderRadius: RADIUS.inner,
                    backgroundColor: token("zone-a-well"),
                    borderWidth: HAIRLINE,
                    borderStyle: "solid",
                    borderColor: token("pitta-row-border"),
                  }}
                >
                  <Each of={displayBars()} key="index">
                    {(amp, idx) => {
                      const played = () => idx() / WORKBENCH_BAR_COUNT < playbackRatio();
                      return (
                        <View
                          style={{
                            flex: 1,
                            height: Math.max(3, Math.round(amp() * 28)),
                            borderRadius: 1,
                            backgroundColor: played() ? token("primary") : token("muted-foreground"),
                            opacity: memos().length > 0 ? (played() ? 0.95 : 0.5) : 0.25,
                          }}
                        />
                      );
                    }}
                  </Each>
                </View>

                <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", columnGap: 10, rowGap: 2 }}>
                  <TelemetryCell label="声记" value={memos().length > 0 ? String(memos().length) + " 段" : "-"} />
                  <TelemetryCell label="采样率" value={formatKhz(activeProbe()?.sampleRate, 1)} />
                  <TelemetryCell label="主频" value={formatKhz(activeProbe()?.dominantFreqHz, 2)} />
                  <TelemetryCell
                    label="峰值"
                    value={activeProbe()?.peakDb != null ? activeProbe()!.peakDb!.toFixed(1) + " dB" : "-"}
                  />
                  <TelemetryCell label="时长" value={formatCompactClock(activeProbe()?.durationSec)} />
                </View>
              </View>
            }
          >
            {() => {
              const curSel = () => selected()!;
              const isPlayingCur = () => audition.activePath() === curSel().path && audition.playing();
              const p = () => activeProbe();
              return (
                <View style={{ flex: 1, minWidth: 0, minHeight: 0, flexDirection: "column", justifyContent: "space-between", gap: 3 }}>
                  <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6, minWidth: 0 }}>
                    <View style={{ flexDirection: "row", alignItems: "center", gap: 6, flex: 1, minWidth: 0 }}>
                      <Text
                        style={[
                          textStyle("caption", "foreground", "600"),
                          { flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" },
                        ]}
                      >
                        {curSel().name}
                      </Text>
                      <If when={curSel().taxonName != null}>
                        {() => <Badge tone="primary" label={curSel().taxonName ?? ""} />}
                      </If>
                    </View>
                    <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexShrink: 0 }}>
                      <Button
                        testID="mm-workbench-play"
                        size="sm"
                        variant="primary"
                        icon="play"
                        label={isPlayingCur() ? "暂停" : "播放"}
                        onPress={() => audition.toggle(curSel().path)}
                      />
                      <Button
                        testID="mm-workbench-lowcut"
                        size="sm"
                        variant="secondary"
                        busy={processingLowCut()}
                        disabled={processingLowCut()}
                        label="低切 300Hz 降噪"
                        onPress={runLowCutDenoise}
                      />
                      <Button
                        testID="mm-workbench-tag-species"
                        size="sm"
                        variant="secondary"
                        label="标注物种"
                        onPress={() => api.openDialog("species_correct", "com.pitta.ext.recognition-workbench")}
                      />
                    </View>
                  </View>

                  <View
                    testID="mm-workbench-waveform"
                    style={{
                      flex: 1,
                      minHeight: 24,
                      maxHeight: 34,
                      flexDirection: "row",
                      alignItems: "center",
                      gap: 1.5,
                      paddingHorizontal: 4,
                      borderRadius: RADIUS.inner,
                      backgroundColor: token("zone-a-well"),
                      borderWidth: HAIRLINE,
                      borderStyle: "solid",
                      borderColor: token("pitta-row-border"),
                    }}
                  >
                    <Each of={displayBars()} key="index">
                      {(amp, idx) => {
                        const played = () => idx() / WORKBENCH_BAR_COUNT < playbackRatio();
                        return (
                          <View
                            style={{
                              flex: 1,
                              height: Math.max(3, Math.round(amp() * 28)),
                              borderRadius: 1,
                              backgroundColor: played() ? token("primary") : token("muted-foreground"),
                              opacity: played() ? 0.95 : 0.65,
                            }}
                          />
                        );
                      }}
                    </Each>
                  </View>

                  <View
                    testID="mm-workbench-telemetry"
                    style={{
                      flexDirection: "row",
                      flexWrap: "wrap",
                      alignItems: "center",
                      columnGap: 10,
                      rowGap: 2,
                    }}
                  >
                    <TelemetryCell label="采样率" value={formatKhz(p()?.sampleRate, 1)} />
                    <TelemetryCell label="位深/声道" value={formatBitChannels(p()?.bitDepth, p()?.channels)} />
                    <TelemetryCell
                      label="编码"
                      value={(p()?.audioCodec || p()?.videoCodec || "-").toUpperCase()}
                    />
                    <TelemetryCell label="主频" value={formatKhz(p()?.dominantFreqHz, 2)} />
                    <TelemetryCell
                      label="峰值"
                      value={p()?.peakDb != null ? p()!.peakDb!.toFixed(1) + " dB" : "-"}
                    />
                    <TelemetryCell label="时长" value={formatCompactClock(p()?.durationSec)} />
                  </View>
                </View>
              );
            }}
          </If>
        </View>
      </View>
    );
  };

  // 状态栏右侧 18px 录音/声纹胶囊：录音中实时红点读秒，空闲时一键直达鸟鸣录音机，同时绑定全局 Ctrl+Shift+R。
  const AudioRecorderStatusWidget: Component = () => {
    queueMicrotask(() => {
      const snap = pollRecordingStatusOnce();
      if (snap.active) {
        ensureGlobalRecordingPoller();
      }
    });

    cleanup(
      keymap.bind("mod+shift+r", () => {
        if (isExtensionEnabled(PLUGIN_ID)) {
          openRecorderDialog(null);
        }
      }),
    );

    const st = () => recorderLiveSummary();
    const pillLabel = computed(() => {
      const cur = st();
      if (!cur.active) return "声纹/录音";
      const clock = formatCompactClock(Math.floor(cur.elapsedMs / 1000));
      return (cur.paused ? "❚❚ 录音 " : "● 录音 ") + clock;
    });

    return (
      <View
        testID="mm-status-recorder"
        accessible
        role="button"
        focusable
        accessibilityLabel={pillLabel()}
        onPress={() => openRecorderDialog(null)}
        style={{
          height: 18,
          paddingHorizontal: 6,
          borderRadius: RADIUS.inner,
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "center",
          borderWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: st().active ? token("pitta-danger") : token("border"),
          backgroundColor: st().active ? token("selection") : token("pitta-button"),
        }}
        hoverStyle={{ backgroundColor: token("accent") }}
        focusStyle={shellFocus()}
      >
        <Text
          style={{
            fontSize: TEXT.caption,
            fontWeight: st().active ? "600" : "400",
            color: st().active ? token("pitta-danger") : token("foreground"),
            fontVariant: ["tabular-nums"],
          }}
        >
          {pillLabel()}
        </Text>
      </View>
    );
  };

  api.registerDialog({
    pluginId: PLUGIN_ID,
    slotId: "audio_recorder",
    title: "鸟鸣录音",
    selfFramed: true,
    render: AudioRecorderModal,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "media_info",
    title: "媒体信息",
    kind: "inspector_section",
    order: 100,
    render: MediaInfoPanel,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "audio_spectrogram",
    title: "声纹与媒体",
    kind: "tool_window",
    placement: "bottom",
    order: 100,
    render: AudioSpectrogramPanel,
  });

  // App 宿主挂载时注册状态栏胶囊；纯注册表单测（getBuiltinHostApi() === null）保持原有 status_widget 断言契约。
  if (getBuiltinHostApi() != null) {
    api.registerPanel({
      pluginId: PLUGIN_ID,
      legacyId: LEGACY_ID,
      slotId: "audio_recorder_status",
      title: "鸟鸣录音",
      kind: "status_widget",
      order: 20,
      render: AudioRecorderStatusWidget,
    });
  }

  // 1. 顶栏主工具条动作
  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "header_audio_recorder",
    label: "录音",
    group: "HeaderPrimaryToolbar",
    icon: "dot",
    priority: 20,
    run: () => openRecorderDialog(null),
  });

  // 2. 顶栏导入菜单动作
  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "import_audio_recorder",
    label: "鸟鸣录音",
    group: "HeaderImportMenu",
    icon: "dot",
    shortcut: "Ctrl+Shift+R",
    priority: 25,
    run: () => openRecorderDialog(null),
  });

  // 3. 顶部菜单栏（识别菜单 + 观鸟菜单 + 工具菜单兜底入口）
  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "menu-audio-recorder",
    testID: "menu-audio-recorder",
    menuId: "recognize",
    icon: "dot",
    label: "鸟鸣录音",
    shortcut: "Ctrl+Shift+R",
    order: 45,
    separatorBefore: true,
    run: () => openRecorderDialog(null),
  });

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "menu-audio-workbench",
    testID: "menu-audio-workbench",
    menuId: "recognize",
    icon: "sliders",
    label: "声纹与录音台",
    order: 46,
    run: () => api.openToolWindow("audio_spectrogram", "bottom"),
  });

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "menu-birding-audio-recorder",
    testID: "menu-birding-audio-recorder",
    menuId: "birding",
    icon: "dot",
    label: "鸟鸣录音",
    shortcut: "Ctrl+Shift+R",
    order: 35,
    separatorBefore: true,
    run: () => openRecorderDialog(null),
  });

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "menu-tools-audio-recorder",
    testID: "menu-tools-audio-recorder",
    menuId: "tools",
    icon: "dot",
    label: "鸟鸣录音",
    shortcut: "Ctrl+Shift+R",
    anchor: "before:header-command-palette",
    separatorBefore: true,
    run: () => openRecorderDialog(null),
  });

  // 4. 预览底部暗房 HUD 胶囊（选中静帧照片时自动预选「照片声记」）
  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "hud_voice_memo",
    label: "录音",
    group: "PreviewBottomHud",
    icon: "dot",
    priority: 35,
    run: openPhotoMemoOrStandaloneRecorder,
  });

  // 5. 照片右键上下文菜单
  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "ctx_record_voice_memo",
    label: "录制照片声记",
    group: "PhotoContextMenu",
    icon: "dot",
    enableWhen: "has_selection",
    run: () => {
      const sel = readSelectedMediaContext();
      openRecorderDialog("photo_memo", sel?.path ?? null);
    },
  });

  // 6. 命令面板动作
  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "view.open_audio_recorder",
    label: "打开鸟鸣录音机",
    group: "CommandPalette",
    shortcut: "Ctrl+Shift+R",
    priority: 39,
    run: () => openRecorderDialog(null),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "view.open_audio_spectrogram",
    label: "打开声纹频谱台",
    group: "CommandPalette",
    priority: 40,
    run: () => api.openToolWindow("audio_spectrogram", "bottom"),
  });
}
