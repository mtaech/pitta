// 独立幻灯片自动放映视图：3 秒定时轮播、高清母版 PreviewViewport 渲染、全部可见集（无 500 截断）、
// 自动聚焦键盘控制、物种/拉丁名/旗标 HUD 徽章。
// 颜色全部经 token() 读取 theme.json，字号只用 TEXT（12/13/14），边框只用 HAIRLINE（0.5px）。
import { cleanup, effect, Image, signal, Text, token, View } from "nsh";
import type { ViewRef } from "nsh";
import { PreviewViewport, StateApi } from "pitta-native";
import { Badge, Button, EmptyState } from "../../kit";
import { HAIRLINE, hudShadow, RADIUS, TEXT } from "../../kit/tokens";
import { baseNameOf } from "../pathUtils";
import { getBuiltinHostApi } from "../plugins/hostApi";
import type { ShellView, Snapshot } from "../state";
import { shellUi } from "../state";
import { subscribeStateBus } from "../stateBus";
import { textStyle } from "../style";
import { dispatchState } from "../zones/commands";

/** 进入幻灯片前的来源视图，用于退出时恢复。 */
let slideshowReturnView: ShellView = "grid";

/** 记录进入幻灯片前的视图名（忽略 slideshow 自身与空串）。 */
export function setSlideshowReturnView(view: ShellView): void {
  if (typeof view === "string" && view.length > 0 && view !== "slideshow") {
    slideshowReturnView = view;
  }
}

/** 读取退出幻灯片时应恢复的视图名。 */
export function getSlideshowReturnView(): ShellView {
  return slideshowReturnView;
}

/** 从 StateApi.shell() 安全读取 Rust 端 slideshowPaused（兼容旧桥）。 */
function readSlideshowPausedFromShell(): boolean | null {
  try {
    const api = StateApi as unknown as { shell?: () => unknown };
    if (typeof api.shell !== "function") return null;
    const raw = api.shell();
    if (raw == null || typeof raw !== "object" || typeof (raw as { then?: unknown }).then === "function") {
      return null;
    }
    const paused = (raw as { slideshowPaused?: unknown }).slideshowPaused;
    return typeof paused === "boolean" ? paused : null;
  } catch {
    return null;
  }
}

const SLIDESHOW_VIDEO_EXTS = new Set(["mp4", "mov", "mkv", "avi", "m4v", "webm", "mts"]);
const SLIDESHOW_AUDIO_EXTS = new Set(["wav", "mp3", "flac", "aac", "ogg", "m4a", "opus", "wma"]);

function inferSlideshowMediaKind(rawKind: unknown, isVideo: unknown, path: string, name: string): "image" | "video" | "audio" | "other" {
  const s = typeof rawKind === "string" ? rawKind.toLowerCase() : "";
  if (s === "video" || s === "audio" || s === "other" || s === "image") return s;
  if (isVideo === true) return "video";
  const target = name || path;
  const dot = target.lastIndexOf(".");
  if (dot >= 0 && dot < target.length - 1) {
    const ext = target.slice(dot + 1).toLowerCase();
    if (SLIDESHOW_VIDEO_EXTS.has(ext)) return "video";
    if (SLIDESHOW_AUDIO_EXTS.has(ext)) return "audio";
  }
  return "image";
}

function formatSlideDuration(sec: number | null | undefined): string | null {
  if (typeof sec !== "number" || !Number.isFinite(sec) || sec <= 0) return null;
  const total = Math.floor(sec);
  const m = Math.floor(total / 60);
  const s = total % 60;
  return String(m).padStart(2, "0") + ":" + String(s).padStart(2, "0");
}

/** 自动播放切换间隔（毫秒）。 */
export const SLIDESHOW_INTERVAL_MS = 3000;
const PAGE_SIZE = 200;

/** 幻灯片单条媒体项。 */
export type SlideshowItem = {
  index: number;
  name: string;
  path: string;
  thumbPath: string | null;
  taxonName?: string | null;
  latinName?: string | null;
  flag?: string | null;
  mediaKind?: "image" | "video" | "audio" | "other";
  durationSec?: number | null;
  mediaSummary?: string | null;
};

/** 测试注入的数据源：设置后不再读取 StateApi.items()。 */
const slideshowOverride = signal<SlideshowItem[] | null>(null);

/** 测试用：注入固定放映列表；传 null 恢复读取真实接口。 */
export function setSlideshowItemsForTest(items: SlideshowItem[] | null): void {
  slideshowOverride.set(items);
}

/** 计算下一张索引（循环播放）。 */
export function nextSlideIndex(current: number, total: number): number {
  if (!Number.isFinite(total) || total <= 0) return 0;
  const base = Number.isFinite(current) && current >= 0 ? Math.floor(current) : 0;
  return (base + 1) % total;
}

/** 计算上一张索引（循环播放）。 */
export function prevSlideIndex(current: number, total: number): number {
  if (!Number.isFinite(total) || total <= 0) return 0;
  const base = Number.isFinite(current) && current >= 0 ? Math.floor(current) : 0;
  return (base - 1 + total) % total;
}

/** 格式化放映进度文本（如 "1 / 5" 或 "0 / 0"）。 */
export function formatSlideProgress(current: number, total: number): string {
  if (!Number.isFinite(total) || total <= 0) return "0 / 0";
  const clamped = Math.max(0, Math.min(total - 1, Math.floor(Number.isFinite(current) ? current : 0)));
  return String(clamped + 1) + " / " + String(total);
}

/** 计算进度条百分比（0..100）。 */
export function slideProgressPercent(current: number, total: number): number {
  if (!Number.isFinite(total) || total <= 0) return 0;
  const clamped = Math.max(0, Math.min(total - 1, Math.floor(Number.isFinite(current) ? current : 0)));
  return Math.round(((clamped + 1) / total) * 100);
}

function visibleCountOf(snap: Snapshot): number {
  return typeof snap.visible === "number" && Number.isFinite(snap.visible) ? Math.max(0, Math.floor(snap.visible)) : snap.items ?? 0;
}

function normalizeSlideItems(raw: unknown): SlideshowItem[] {
  if (raw == null || typeof raw !== "object") return [];
  const items = (raw as { items?: unknown }).items;
  if (!Array.isArray(items)) return [];
  const out: SlideshowItem[] = [];
  for (const row of items) {
    if (row == null || typeof row !== "object") continue;
    const rec = row as Record<string, unknown>;
    const idx = typeof rec.index === "number" && Number.isFinite(rec.index) ? Math.floor(rec.index) : out.length;
    const path = typeof rec.path === "string" ? rec.path : "";
    const name =
      typeof rec.name === "string" && rec.name.length > 0
        ? rec.name
        : baseNameOf(path) || ("照片 " + String(idx + 1));
    const thumbPath =
      typeof rec.thumbPath === "string" && rec.thumbPath.length > 0
        ? rec.thumbPath
        : typeof rec.thumb === "string" && rec.thumb.length > 0
          ? rec.thumb
          : null;
    const taxonName = typeof rec.taxonName === "string" && rec.taxonName.trim().length > 0 ? rec.taxonName.trim() : null;
    const latinName = typeof rec.latinName === "string" && rec.latinName.trim().length > 0 ? rec.latinName.trim() : null;
    const flag = typeof rec.flag === "string" && rec.flag.length > 0 ? rec.flag : null;
    const mediaKind = inferSlideshowMediaKind(rec.mediaKind, rec.isVideo, path, name);
    const durationSec = typeof rec.durationSec === "number" && Number.isFinite(rec.durationSec) && rec.durationSec > 0 ? rec.durationSec : null;
    const mediaSummary = typeof rec.mediaSummary === "string" && rec.mediaSummary.trim().length > 0 ? rec.mediaSummary.trim() : null;
    out.push({ index: idx, name, path, thumbPath, taxonName, latinName, flag, mediaKind, durationSec, mediaSummary });
  }
  return out;
}

function readSlideshowItemsSync(total: number): SlideshowItem[] {
  const overridden = slideshowOverride();
  if (overridden != null) return overridden;
  const api = StateApi as unknown as { items?: (offset: number, limit: number) => unknown };
  if (typeof api.items !== "function") return [];
  if (total <= 0) return [];
  const out: SlideshowItem[] = [];
  let offset = 0;
  try {
    while (offset < total) {
      const limit = Math.min(PAGE_SIZE, total - offset);
      const raw = api.items(offset, limit);
      if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then === "function") {
        return out;
      }
      const page = normalizeSlideItems(raw);
      if (page.length === 0) break;
      for (const item of page) out.push(item);
      offset += page.length;
    }
    return out;
  } catch {
    return out;
  }
}

function readSelectedIndexSync(): number {
  try {
    const api = StateApi as unknown as { selectionInfo?: () => unknown };
    if (typeof api.selectionInfo !== "function") return 0;
    const raw = api.selectionInfo();
    if (raw == null || typeof raw !== "object") return 0;
    const idx = (raw as { index?: unknown }).index;
    return typeof idx === "number" && Number.isFinite(idx) && idx >= 0 ? Math.floor(idx) : 0;
  } catch {
    return 0;
  }
}

function sameSlides(a: SlideshowItem[], b: SlideshowItem[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (
      a[i].index !== b[i].index ||
      a[i].path !== b[i].path ||
      a[i].thumbPath !== b[i].thumbPath ||
      a[i].taxonName !== b[i].taxonName ||
      a[i].latinName !== b[i].latinName ||
      a[i].flag !== b[i].flag ||
      a[i].mediaKind !== b[i].mediaKind ||
      a[i].durationSec !== b[i].durationSec
    ) {
      return false;
    }
  }
  return true;
}

export type SlideshowViewProps = {
  snapshot: Snapshot;
  /** 是否处于当前激活视图；失活时立即卸载并释放 3s 播放定时器与总线订阅。 */
  active?: () => boolean;
  /** 退出幻灯片时回调；缺省时恢复进入前的视图并派发 SetViewMode。 */
  onExit?: () => void;
  /** 可选覆盖自动播放间隔（毫秒），默认 3000ms。 */
  intervalMs?: number;
};

/** 仅在幻灯片视图激活时挂载的主体。 */
function SlideshowViewActive(props: SlideshowViewProps) {
  const initialList = readSlideshowItemsSync(visibleCountOf(props.snapshot));
  const liveItems = signal<SlideshowItem[]>(initialList, { equals: sameSlides });
  const items = () => slideshowOverride() ?? liveItems();
  const initialPaused = readSlideshowPausedFromShell();
  const playing = signal<boolean>(initialPaused !== true);
  const initialSelected = readSelectedIndexSync();
  const initialPos = initialList.findIndex((it) => it.index === initialSelected);
  const currentIdx = signal<number>(initialPos >= 0 ? initialPos : 0);

  let rootRef: ViewRef | null = null;
  queueMicrotask(() => {
    try {
      rootRef?.focus();
    } catch {
      // 忽略测试环境无原生焦点实现
    }
  });

  const clampIdx = () => {
    const total = items().length;
    if (total <= 0) return 0;
    const raw = currentIdx();
    if (raw < 0) return 0;
    if (raw >= total) return total - 1;
    return raw;
  };

  const currentItem = (): SlideshowItem | null => {
    const list = items();
    if (list.length === 0) return null;
    return list[clampIdx()] ?? list[0] ?? null;
  };

  const syncSelection = (slide: SlideshowItem | null) => {
    if (slide == null || slideshowOverride() != null) return;
    dispatchState({ kind: "SelectSingle", index: slide.index });
  };

  const goNext = () => {
    const list = items();
    if (list.length === 0) return;
    const next = nextSlideIndex(clampIdx(), list.length);
    currentIdx.set(next);
    syncSelection(list[next] ?? null);
  };

  const goPrev = () => {
    const list = items();
    if (list.length === 0) return;
    const prev = prevSlideIndex(clampIdx(), list.length);
    currentIdx.set(prev);
    syncSelection(list[prev] ?? null);
  };

  const togglePlay = () => {
    const nextPlaying = !playing();
    playing.set(nextPlaying);
    if (slideshowOverride() == null) {
      dispatchState({ kind: "ToggleSlideshowPlay" });
    }
  };

  const handleExit = () => {
    playing.set(false);
    if (props.onExit) {
      props.onExit();
      return;
    }
    const target = getSlideshowReturnView();
    const hostApi = getBuiltinHostApi();
    if (hostApi != null && target !== "grid" && target !== "preview") {
      hostApi.openCenterView(target);
      return;
    }
    shellUi.view.set(target);
    const engineMode = target === "preview" ? "preview" : "grid";
    dispatchState({ kind: "SetViewMode", mode: engineMode });
  };

  // 订阅状态总线刷新可见媒体列表与 Rust slideshowPaused 播放态。
  effect(() => {
    const stop = subscribeStateBus(
      (_ev, next) => {
        const paused = readSlideshowPausedFromShell();
        if (paused != null && playing() === paused) {
          playing.set(!paused);
        }
        if (slideshowOverride() != null) return;
        const rows = readSlideshowItemsSync(visibleCountOf(next));
        liveItems.set(rows);
      },
      { domains: ["library", "pipeline", "view"] },
    );
    return stop ?? undefined;
  });

  // 3 秒自动播放定时器：暂停、列表不足 2 张或组件卸载时彻底清理。
  let activeTimer: ReturnType<typeof setInterval> | null = null;
  const clearActiveTimer = () => {
    if (activeTimer != null) {
      clearInterval(activeTimer);
      activeTimer = null;
    }
  };
  effect(() => {
    clearActiveTimer();
    const shouldPlay = playing() && items().length > 1;
    const interval =
      typeof props.intervalMs === "number" && Number.isFinite(props.intervalMs) && props.intervalMs > 0
        ? props.intervalMs
        : SLIDESHOW_INTERVAL_MS;
    if (shouldPlay) {
      activeTimer = setInterval(() => {
        goNext();
      }, interval);
    }
    return clearActiveTimer;
  });
  cleanup(clearActiveTimer);

  const onKeyDown = (e: { key: string }) => {
    if (e.key === " " || e.key === "Space") togglePlay();
    else if (e.key === "ArrowRight") goNext();
    else if (e.key === "ArrowLeft") goPrev();
    else if (e.key === "Escape") handleExit();
  };

  const fitStateJson = () => JSON.stringify({ zoom: 1, pan: { x: 0, y: 0 }, one_to_one: false });
  const flagBadge = () => {
    const f = currentItem()?.flag;
    if (f === "pick") return { label: "入选", tone: "success" as const };
    if (f === "reject") return { label: "淘汰", tone: "danger" as const };
    return null;
  };

  return (
    <View
      ref={(el: ViewRef | null) => {
        rootRef = el;
      }}
      testID="slideshow-view"
      accessible
      focusable
      accessibilityLabel="幻灯片放映"
      onKeyDown={onKeyDown}
      style={{
        flex: 1,
        minHeight: 0,
        minWidth: 0,
        flexDirection: "column",
        backgroundColor: token("zone-a-blackout-bg"),
      }}
    >
      <View
        testID="slideshow-header"
        style={{
          minHeight: 40,
          flexShrink: 0,
          flexDirection: "row",
          alignItems: "center",
          gap: 10,
          paddingHorizontal: 12,
          paddingVertical: 6,
          backgroundColor: token("background"),
          borderBottomWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("border"),
        }}
      >
        <Text style={[{ flexShrink: 0 }, textStyle("body", "foreground", "600")]}>幻灯片放映</Text>
        <Text
          testID="slideshow-index"
          style={[{ flexShrink: 0, fontVariant: ["tabular-nums"] }, textStyle("caption", "muted-foreground", "500")]}
        >
          {formatSlideProgress(clampIdx(), items().length)}
        </Text>
        <Text
          testID="slideshow-status"
          style={[{ flexShrink: 0 }, textStyle("caption", playing() ? "primary" : "muted-foreground", "500")]}
        >
          {playing() ? "自动播放中 (3s)" : "已暂停"}
        </Text>
        <View style={{ flex: 1, minWidth: 0 }} />
        <If when={currentItem() != null}>
          <Text
            testID="slideshow-filename"
            style={[{ flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }, textStyle("label", "foreground")]}
          >
            {currentItem()?.name ?? ""}
          </Text>
        </If>
        <Button
          testID="slideshow-exit"
          label="退出"
          icon="close"
          variant="secondary"
          size="sm"
          onPress={handleExit}
        />
      </View>

      <View
        testID="slideshow-progress"
        style={{
          height: 3,
          flexShrink: 0,
          backgroundColor: token("muted"),
          overflow: "hidden",
        }}
      >
        <View
          testID="slideshow-progress-fill"
          style={{
            height: 3,
            width: `${slideProgressPercent(clampIdx(), items().length)}%`,
            backgroundColor: token("primary"),
          }}
        />
      </View>

      <View
        testID="slideshow-stage"
        style={{
          flex: 1,
          minHeight: 0,
          minWidth: 0,
          position: "relative",
          padding: 16,
          alignItems: "center",
          justifyContent: "center",
        }}
      >
        <If
          when={currentItem() != null}
          else={
            <EmptyState
              testID="slideshow-empty"
              icon="image"
              title="暂无照片可放映"
            />
          }
        >
          <If
            when={currentItem()?.mediaKind === "video" || currentItem()?.mediaKind === "audio"}
            else={
              <If
                when={(currentItem()?.path ?? "").length > 0}
                else={
                  <If
                    when={currentItem()?.thumbPath != null && (currentItem()?.thumbPath ?? "").length > 0}
                    else={
                      <View
                        testID="slideshow-placeholder"
                        style={{
                          paddingHorizontal: 20,
                          paddingVertical: 14,
                          borderRadius: RADIUS.inner,
                          borderWidth: HAIRLINE,
                          borderStyle: "solid",
                          borderColor: token("border"),
                          backgroundColor: token("card"),
                        }}
                      >
                        <Text style={textStyle("body", "foreground")}>{currentItem()?.name ?? ""}</Text>
                      </View>
                    }
                  >
                    <Image
                      testID="slideshow-image"
                      src={currentItem()?.thumbPath ?? ""}
                      style={{ width: "100%", height: "100%", objectFit: "contain" }}
                    />
                  </If>
                }
              >
                {() => (
                  <View style={{ width: "100%", height: "100%", minHeight: 0, minWidth: 0 }}>
                    <Each of={[currentItem()?.path ?? ""]} key={(p) => p}>
                      {(p) => <PreviewViewport testID="slideshow-viewport" src={p()} state={fitStateJson()} />}
                    </Each>
                  </View>
                )}
              </If>
            }
          >
            {() => {
              const cur = () => currentItem()!;
              const isAudio = () => cur().mediaKind === "audio";
              const durText = () => formatSlideDuration(cur().durationSec);
              return (
                <View
                  testID="slideshow-media-card"
                  style={{
                    minWidth: 280,
                    maxWidth: 560,
                    padding: 20,
                    gap: 12,
                    alignItems: "center",
                    borderRadius: RADIUS.outer,
                    borderWidth: HAIRLINE,
                    borderStyle: "solid",
                    borderColor: token("zone-a-hud-border"),
                    backgroundColor: token("zone-a-hud-bg"),
                    boxShadow: hudShadow(),
                  }}
                >
                  <Badge
                    testID="slideshow-media-kind"
                    label={isAudio() ? "音频" : "视频"}
                    tone="primary"
                  />
                  <If when={cur().thumbPath != null && (cur().thumbPath ?? "").length > 0}>
                    {() => (
                      <Image
                        testID="slideshow-media-thumb"
                        src={cur().thumbPath ?? ""}
                        style={{ width: 320, height: 180, borderRadius: RADIUS.inner, objectFit: "contain" }}
                      />
                    )}
                  </If>
                  <Text
                    testID="slideshow-media-name"
                    style={{ fontSize: TEXT.body, fontWeight: "600", color: token("zone-a-ink"), numberOfLines: 1, textOverflow: "ellipsis" }}
                  >
                    {cur().name}
                  </Text>
                  <If when={cur().mediaSummary != null || durText() != null}>
                    <Text
                      testID="slideshow-media-summary"
                      style={{ fontSize: TEXT.caption, color: token("zone-a-ink-muted"), fontVariant: ["tabular-nums"] }}
                    >
                      {cur().mediaSummary ?? durText() ?? ""}
                    </Text>
                  </If>
                  <Button
                    testID="slideshow-media-play"
                    label="外部播放"
                    variant="primary"
                    size="sm"
                    onPress={() => {
                      dispatchState({ kind: "OpenMediaExternal", path: cur().path });
                    }}
                  />
                </View>
              );
            }}
          </If>
          <If when={currentItem()?.taxonName != null || currentItem()?.latinName != null || flagBadge() != null}>
            {() => (
              <View
                testID="slideshow-hud-meta"
                style={{
                  position: "absolute",
                  left: 16,
                  bottom: 16,
                  flexDirection: "row",
                  flexWrap: "wrap",
                  alignItems: "center",
                  gap: 6,
                  paddingHorizontal: 10,
                  paddingVertical: 6,
                  borderRadius: RADIUS.outer,
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: token("zone-a-hud-border"),
                  backgroundColor: token("zone-a-hud-bg"),
                  boxShadow: hudShadow(),
                }}
              >
                <If when={currentItem()?.taxonName != null}>
                  <Text testID="slideshow-species" style={{ fontSize: TEXT.body, fontWeight: "600", color: token("zone-a-ink") }}>
                    {currentItem()?.taxonName ?? ""}
                  </Text>
                </If>
                <If when={currentItem()?.latinName != null}>
                  <Text testID="slideshow-latin" style={{ fontSize: TEXT.caption, fontStyle: "italic", color: token("zone-a-ink-muted") }}>
                    {currentItem()?.latinName ?? ""}
                  </Text>
                </If>
                <If when={flagBadge() != null}>
                  {() => <Badge testID="slideshow-flag" label={flagBadge()!.label} tone={flagBadge()!.tone} />}
                </If>
              </View>
            )}
          </If>
        </If>
      </View>

      <View
        testID="slideshow-controls"
        style={{
          minHeight: 44,
          flexShrink: 0,
          flexDirection: "row",
          flexWrap: "wrap",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 10,
          paddingHorizontal: 14,
          paddingVertical: 8,
          backgroundColor: token("background"),
          borderTopWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("border"),
        }}
      >
        <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
          <Button
            testID="slideshow-prev"
            label="上一张"
            icon="chevronLeft"
            variant="secondary"
            size="sm"
            disabled={items().length <= 1}
            onPress={goPrev}
          />
          <Button
            testID="slideshow-toggle-play"
            label={playing() ? "暂停" : "播放"}
            variant="primary"
            size="sm"
            disabled={items().length === 0}
            onPress={togglePlay}
          />
          <Button
            testID="slideshow-next"
            label="下一张"
            icon="chevronRight"
            variant="secondary"
            size="sm"
            disabled={items().length <= 1}
            onPress={goNext}
          />
        </View>
        <Text
          testID="slideshow-hints"
          style={{ fontSize: TEXT.caption, color: token("muted-foreground"), opacity: 0.72 }}
        >
          {"Space 播放/暂停 | 左右方向键 切换 | Esc 退出"}
        </Text>
      </View>
    </View>
  );
}

/** 独立自动播放幻灯片视图：离开幻灯片页签即完整卸载，绝不在后台泄漏定时器或篡改选片。 */
export function SlideshowView(props: SlideshowViewProps) {
  const isActive = () => (props.active ? props.active() : true);
  return (
    <If when={isActive()}>
      {() => (
        <SlideshowViewActive
          snapshot={props.snapshot}
          onExit={props.onExit}
          intervalMs={props.intervalMs}
        />
      )}
    </If>
  );
}
