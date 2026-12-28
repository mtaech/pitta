// 底部胶片条：80px 高横向可滚动缩略图带，零拷贝显示 thumbPath，基于 display_order 可见集，
// 支持滚轮垂直→水平滚动、选中项自动滚入视口、点击切图、右键菜单、入选/淘汰圆点与已调/已裁角标。
// 颜色全部经 token() 读取 theme.json，字号只用 TEXT（12/13/14），边框只用 HAIRLINE（0.5px）。
import { effect, Image, signal, Text, token, View, Scroll } from "nsh";
import type { ScrollRef } from "nsh";
import { StateApi } from "pitta-native";
import { cardShadow, HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { baseNameOf } from "../pathUtils";
import { type Snapshot } from "../state";
import { subscribeStateBus } from "../stateBus";

export const FILMSTRIP_HEIGHT = 80;
const FILMSTRIP_TILE_W = 76;
const FILMSTRIP_TILE_H = 60;
const FILMSTRIP_GAP = 8;
const FILMSTRIP_PAD_X = 10;
const FILMSTRIP_WINDOW = 200;

export type FilmstripItem = {
  index: number;
  name: string;
  path: string;
  thumbPath: string | null;
  flag: string;
  hasAdjustments: boolean;
  hasCrop: boolean;
  stackSize?: number;
  width?: number | null;
  height?: number | null;
};

function dispatchFilmstripCommand(command: Record<string, unknown>): void {
  try {
    StateApi.dispatch(JSON.stringify(command));
  } catch {
    // 桥错误不阻塞界面
  }
}

function normalizeFilmstripItem(raw: unknown): FilmstripItem | null {
  if (raw == null || typeof raw !== "object") return null;
  const rec = raw as Record<string, unknown>;
  if (typeof rec.index !== "number" || !Number.isFinite(rec.index)) return null;
  const path = typeof rec.path === "string" ? rec.path : "";
  const name = typeof rec.name === "string" && rec.name.length > 0 ? rec.name : baseNameOf(path) || String(rec.index);
  const rawThumb =
    typeof rec.thumbPath === "string" && rec.thumbPath.length > 0
      ? rec.thumbPath
      : typeof rec.thumb === "string" && rec.thumb.length > 0
        ? rec.thumb
        : null;
  const flag = typeof rec.flag === "string" ? rec.flag : "none";
  const width = typeof rec.width === "number" && Number.isFinite(rec.width) && rec.width > 0 ? rec.width : null;
  const height = typeof rec.height === "number" && Number.isFinite(rec.height) && rec.height > 0 ? rec.height : null;
  const stackSize =
    typeof rec.stackSize === "number" && Number.isFinite(rec.stackSize) && rec.stackSize > 0
      ? Math.floor(rec.stackSize)
      : 1;
  return {
    index: rec.index,
    name,
    path,
    thumbPath: rawThumb,
    flag,
    hasAdjustments: rec.hasAdjustments === true,
    hasCrop: rec.hasCrop === true,
    stackSize,
    width,
    height,
  };
}

function readThumbFallback(index: number): string | null {
  try {
    const api = StateApi as unknown as { thumbnailPath?: (i: number) => unknown };
    if (typeof api.thumbnailPath !== "function") return null;
    const raw = api.thumbnailPath(index);
    if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then === "function") {
      return null;
    }
    return typeof raw === "string" && raw.length > 0 ? raw : null;
  } catch {
    return null;
  }
}

function resolveFilmstripItems(rawPage: unknown): FilmstripItem[] {
  if (rawPage == null || typeof rawPage !== "object") return [];
  const items = (rawPage as { items?: unknown }).items;
  if (!Array.isArray(items)) return [];
  const out: FilmstripItem[] = [];
  for (const row of items) {
    const item = normalizeFilmstripItem(row);
    if (item == null) continue;
    if (item.thumbPath == null) {
      item.thumbPath = readThumbFallback(item.index);
    }
    out.push(item);
  }
  return out;
}

function visibleCountOf(snap: Snapshot): number {
  return typeof snap.visible === "number" && Number.isFinite(snap.visible) ? Math.max(0, Math.floor(snap.visible)) : snap.items ?? 0;
}

function readFilmstripWindow(total: number, activeIndex: number | null): { offset: number; limit: number } {
  if (total <= 0) return { offset: 0, limit: 0 };
  if (total <= FILMSTRIP_WINDOW) return { offset: 0, limit: total };
  const center = activeIndex != null && activeIndex >= 0 ? activeIndex : 0;
  const start = Math.max(0, Math.min(total - FILMSTRIP_WINDOW, center - Math.floor(FILMSTRIP_WINDOW / 2)));
  return { offset: start, limit: FILMSTRIP_WINDOW };
}

function resolveFilmstripItemsFromPage(rawPage: unknown): { items: FilmstripItem[]; total: number | null } {
  if (rawPage == null || typeof rawPage !== "object") return { items: [], total: null };
  const page = rawPage as { items?: unknown; total?: unknown };
  const total = typeof page.total === "number" && Number.isFinite(page.total) ? Math.max(0, Math.floor(page.total)) : null;
  return { items: resolveFilmstripItems(rawPage), total };
}

function readFilmstripSync(total: number, activeIndex: number | null): FilmstripItem[] {
  try {
    const api = StateApi as unknown as { filmstripItems?: (activeIndex: number, limit: number) => unknown };
    if (typeof api.filmstripItems === "function") {
      const raw = api.filmstripItems(activeIndex != null && activeIndex >= 0 ? activeIndex : -1, FILMSTRIP_WINDOW);
      if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then === "function") {
        return [];
      }
      const rows = resolveFilmstripItems(raw);
      if (rows.length > 0 || total <= 0) {
        return rows;
      }
    }
  } catch {
    // 桥旧版或错误时回退到 items()
  }
  const { offset, limit } = readFilmstripWindow(total, activeIndex);
  if (limit <= 0) return [];
  try {
    const raw = StateApi.items(offset, limit);
    if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then === "function") {
      return [];
    }
    const parsed = resolveFilmstripItemsFromPage(raw);
    if (parsed.items.length === 0 && parsed.total != null && parsed.total > 0 && offset > 0) {
      const retryOffset = Math.max(0, parsed.total - FILMSTRIP_WINDOW);
      const retryRaw = StateApi.items(retryOffset, FILMSTRIP_WINDOW);
      if (retryRaw != null && typeof retryRaw === "object" && typeof (retryRaw as { then?: unknown }).then === "function") {
        return [];
      }
      return resolveFilmstripItems(retryRaw);
    }
    return parsed.items;
  } catch {
    return [];
  }
}

function readFilmstripAsync(
  total: number,
  activeIndex: number | null,
  onValue: (items: FilmstripItem[]) => void,
): void {
  const readViaItems = () => {
    const { offset, limit } = readFilmstripWindow(total, activeIndex);
    if (limit <= 0) {
      onValue([]);
      return;
    }
    const applyPage = (raw: unknown) => {
      const parsed = resolveFilmstripItemsFromPage(raw);
      if (parsed.items.length === 0 && parsed.total != null && parsed.total > 0 && offset > 0) {
        const retryOffset = Math.max(0, parsed.total - FILMSTRIP_WINDOW);
        try {
          const retryRaw = StateApi.items(retryOffset, FILMSTRIP_WINDOW);
          if (retryRaw != null && typeof retryRaw === "object" && typeof (retryRaw as { then?: unknown }).then === "function") {
            (retryRaw as PromiseLike<unknown>).then((page) => onValue(resolveFilmstripItems(page)), () => {});
            return;
          }
          onValue(resolveFilmstripItems(retryRaw));
          return;
        } catch {
          // 重试失败返回原结果
        }
      }
      onValue(parsed.items);
    };
    try {
      const raw = StateApi.items(offset, limit);
      if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then === "function") {
        (raw as PromiseLike<unknown>).then(applyPage, () => {});
        return;
      }
      applyPage(raw);
    } catch {
      // 桥错误不阻塞界面
    }
  };

  try {
    const api = StateApi as unknown as { filmstripItems?: (activeIndex: number, limit: number) => unknown };
    if (typeof api.filmstripItems === "function") {
      const raw = api.filmstripItems(activeIndex != null && activeIndex >= 0 ? activeIndex : -1, FILMSTRIP_WINDOW);
      if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then === "function") {
        (raw as PromiseLike<unknown>).then(
          (page) => {
            const rows = resolveFilmstripItems(page);
            if (rows.length > 0 || total <= 0) {
              onValue(rows);
            } else {
              readViaItems();
            }
          },
          () => readViaItems(),
        );
        return;
      }
      const rows = resolveFilmstripItems(raw);
      if (rows.length > 0 || total <= 0) {
        onValue(rows);
        return;
      }
    }
  } catch {
    // 桥旧版或错误时回退到 items()
  }
  readViaItems();
}

function sameFilmstripItems(a: FilmstripItem[], b: FilmstripItem[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    const x = a[i];
    const y = b[i];
    if (
      x.index !== y.index ||
      x.path !== y.path ||
      x.thumbPath !== y.thumbPath ||
      x.flag !== y.flag ||
      x.hasAdjustments !== y.hasAdjustments ||
      x.hasCrop !== y.hasCrop ||
      (x.stackSize ?? 1) !== (y.stackSize ?? 1)
    ) {
      return false;
    }
  }
  return true;
}

export type FilmstripProps = {
  snapshot: Snapshot;
  activeIndex: () => number | null;
  /** 可选自定义选图回调（对比模式下用于放入当前激活侧）；省略时默认派发 SelectSingle。 */
  onSelectItem?: (item: FilmstripItem) => void;
  /** 对比模式左图（参考）索引；非对比模式返回 null。 */
  compareLeftIndex?: () => number | null;
  /** 对比模式右图（候选）索引；非对比模式返回 null。 */
  compareRightIndex?: () => number | null;
};

/** 底部横向胶片条：订阅 library/pipeline/selection/preview 域，零轮询定时器。 */
export function Filmstrip(props: FilmstripProps) {
  const initialTotal = visibleCountOf(props.snapshot);
  const lastTotal = signal<number>(initialTotal);
  const items = signal<FilmstripItem[]>(readFilmstripSync(initialTotal, props.activeIndex()), {
    equals: sameFilmstripItems,
  });

  let scrollRef: ScrollRef | null = null;
  let scrollX = 0;
  let viewportW = 0;
  let contentW = 0;
  const layoutTick = signal(0);

  effect(() => {
    let alive = true;
    const stop = subscribeStateBus(
      (_ev, next: Snapshot) => {
        if (!alive) return;
        const total = visibleCountOf(next);
        lastTotal.set(total);
        readFilmstripAsync(total, props.activeIndex(), (rows) => {
          if (!alive) return;
          items.set(rows);
        });
      },
      { domains: ["library", "pipeline", "selection", "preview"] },
    );
    return () => {
      alive = false;
      stop?.();
    };
  });

  // 选中照片越出当前 200 张窗口时重新以该图为中心取窗。
  effect(() => {
    const active = props.activeIndex();
    const list = items();
    const total = lastTotal();
    if (active == null || active < 0 || total <= FILMSTRIP_WINDOW || list.length === 0) return;
    if (list.some((it) => it.index === active)) return;
    let alive = true;
    readFilmstripAsync(total, active, (rows) => {
      if (!alive || rows.length === 0) return;
      items.set(rows);
    });
    return () => {
      alive = false;
    };
  });

  // 选中照片变更或胶片条首次完成布局测量时自动滚入横向视口。
  effect(() => {
    const active = props.activeIndex();
    const list = items();
    void layoutTick();
    if (active == null || list.length === 0 || scrollRef == null) return;
    const pos = list.findIndex((it) => it.index === active);
    if (pos < 0) return;
    const stride = FILMSTRIP_TILE_W + FILMSTRIP_GAP;
    const tileLeft = FILMSTRIP_PAD_X + pos * stride;
    const tileRight = tileLeft + FILMSTRIP_TILE_W;
    if (viewportW <= 0) return;
    const estimatedContentW =
      contentW > 0
        ? contentW
        : FILMSTRIP_PAD_X * 2 + list.length * FILMSTRIP_TILE_W + Math.max(0, list.length - 1) * FILMSTRIP_GAP;
    if (tileLeft < scrollX + FILMSTRIP_PAD_X) {
      const target = Math.max(0, tileLeft - FILMSTRIP_PAD_X);
      scrollX = target;
      scrollRef.scrollTo({ x: target, y: 0, animated: false });
    } else if (tileRight > scrollX + viewportW - FILMSTRIP_PAD_X) {
      const maxScroll = Math.max(0, estimatedContentW - viewportW);
      const target = Math.min(maxScroll > 0 ? maxScroll : tileRight, tileRight - viewportW + FILMSTRIP_PAD_X);
      scrollX = Math.max(0, target);
      scrollRef.scrollTo({ x: scrollX, y: 0, animated: false });
    }
  });

  const onWheel = (e: { delta?: { x?: number; y?: number }; deltaMode?: string }) => {
    if (scrollRef == null) return;
    const dy = e?.delta?.y ?? 0;
    const dx = e?.delta?.x ?? 0;
    const raw = Math.abs(dy) >= Math.abs(dx) ? dy : dx;
    if (!Number.isFinite(raw) || raw === 0) return;
    const step = e?.deltaMode === "lines" ? raw * 48 : raw;
    const maxScroll = Math.max(0, contentW - viewportW);
    const nextX = Math.max(0, maxScroll > 0 ? Math.min(maxScroll, scrollX + step) : scrollX + step);
    if (nextX !== scrollX) {
      scrollX = nextX;
      scrollRef.scrollTo({ x: nextX, y: 0, animated: false });
    }
  };

  const onPressItem = (item: FilmstripItem) => {
    if (typeof props.onSelectItem === "function") {
      props.onSelectItem(item);
      return;
    }
    dispatchFilmstripCommand({ kind: "SelectSingle", index: item.index });
  };

  const onContextMenuItem = (
    item: FilmstripItem,
    e: { pagePosition?: { x?: number; y?: number } },
  ) => {
    const x = typeof e?.pagePosition?.x === "number" && Number.isFinite(e.pagePosition.x) ? e.pagePosition.x : 0;
    const y = typeof e?.pagePosition?.y === "number" && Number.isFinite(e.pagePosition.y) ? e.pagePosition.y : 0;
    dispatchFilmstripCommand({ kind: "OpenPhotoContextMenu", x, y, target: item.path });
  };

  return (
    <View
      testID="preview-filmstrip"
      onWheel={onWheel}
      onLayout={(e) => {
        const rawBounds = e?.bounds as { width?: number; size?: { width?: number } } | undefined;
        const w = rawBounds?.size?.width ?? rawBounds?.width ?? 0;
        if (w > 0 && Math.abs(w - viewportW) > 0.5) {
          viewportW = w;
          layoutTick.set(layoutTick() + 1);
        }
      }}
      style={{
        height: FILMSTRIP_HEIGHT,
        flexShrink: 0,
        minWidth: 0,
        flexDirection: "row",
        alignItems: "center",
        borderTopWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("border"),
        backgroundColor: token("sidebar"),
      }}
    >
      <Scroll
        ref={(el: ScrollRef | null) => {
          scrollRef = el;
        }}
        testID="preview-filmstrip-scroll"
        horizontal
        onScroll={(e) => {
          if (Number.isFinite(e?.offset?.x)) scrollX = e.offset.x;
          if (Number.isFinite(e?.size?.width)) viewportW = e.size.width;
          if (Number.isFinite(e?.contentSize?.width)) contentW = e.contentSize.width;
        }}
        style={{ flex: 1, minWidth: 0, minHeight: 0, alignSelf: "stretch" }}
        contentStyle={{
          flexDirection: "row",
          alignItems: "center",
          gap: FILMSTRIP_GAP,
          paddingHorizontal: FILMSTRIP_PAD_X,
        }}
      >
        <Each of={items()} key={(item) => item.index}>
          {(item) => {
            const cmpLeft = () => props.compareLeftIndex?.() ?? null;
            const cmpRight = () => props.compareRightIndex?.() ?? null;
            const inCompare = () => cmpLeft() != null || cmpRight() != null;
            const isLeft = () => cmpLeft() === item().index;
            const isRight = () => cmpRight() === item().index;
            const active = () =>
              inCompare() ? isLeft() || isRight() : props.activeIndex() === item().index;
            const outlineColor = () =>
              isRight()
                ? token("primary")
                : isLeft()
                  ? token("chart-3")
                  : active()
                    ? token("primary")
                    : "transparent";
            const flagColor = () =>
              item().flag === "pick"
                ? token("pitta-success")
                : item().flag === "reject"
                  ? token("pitta-danger")
                  : null;
            return (
              <View
                testID={"filmstrip-item-" + String(item().index)}
                accessible
                role="button"
                accessibilityLabel={item().name}
                accessibilityState={{ selected: active() }}
                onPress={() => onPressItem(item())}
                onContextMenu={(e) => onContextMenuItem(item(), e)}
                style={{
                  width: FILMSTRIP_TILE_W,
                  height: FILMSTRIP_TILE_H,
                  flexShrink: 0,
                  position: "relative",
                  alignItems: "center",
                  justifyContent: "center",
                  borderRadius: RADIUS.inner,
                  borderWidth: active() ? 0 : HAIRLINE,
                  borderStyle: "solid",
                  borderColor: active() ? "transparent" : token("zone-a-hover-border"),
                  boxShadow: cardShadow(),
                  outlineWidth: active() ? 2 : 0,
                  outlineColor: outlineColor(),
                  outlineStyle: "solid",
                  outlineOffset: -2,
                  backgroundColor: token("zone-a-well"),
                  overflow: "hidden",
                }}
                hoverStyle={{ borderColor: active() ? "transparent" : token("primary") }}
              >
                <If
                  when={item().thumbPath != null && item().thumbPath!.length > 0}
                  else={
                    <Text
                      testID={"filmstrip-placeholder-" + String(item().index)}
                      style={{ fontSize: TEXT.caption, color: token("zone-a-ink-muted"), paddingHorizontal: 4, numberOfLines: 1, textOverflow: "ellipsis" }}
                    >
                      {item().name}
                    </Text>
                  }
                >
                  <Image
                    testID={"filmstrip-thumb-" + String(item().index)}
                    src={item().thumbPath ?? ""}
                    style={{ width: FILMSTRIP_TILE_W - 2, height: FILMSTRIP_TILE_H - 2, objectFit: "contain" }}
                  />
                </If>
                <If when={isLeft() || isRight()}>
                  {() => (
                    <View
                      testID={(isLeft() ? "filmstrip-compare-left-" : "filmstrip-compare-right-") + String(item().index)}
                      accessible={false}
                      style={{
                        position: "absolute",
                        top: 3,
                        right: 3,
                        paddingHorizontal: 4,
                        borderRadius: RADIUS.inner,
                        backgroundColor: isRight() ? token("primary") : token("zone-a-badge-bg"),
                      }}
                    >
                      <Text
                        style={{
                          fontSize: TEXT.caption,
                          fontWeight: "600",
                          color: isRight() ? token("primary-foreground") : token("zone-a-badge-fg"),
                        }}
                      >
                        {isLeft() ? "参考" : "候选"}
                      </Text>
                    </View>
                  )}
                </If>
                <If when={flagColor() != null}>
                  <View
                    testID={"filmstrip-flag-" + String(item().index)}
                    accessible={false}
                    style={{
                      position: "absolute",
                      top: 3,
                      left: 3,
                      width: 6,
                      height: 6,
                      borderRadius: 3,
                      backgroundColor: flagColor() ?? token("pitta-success"),
                    }}
                  />
                </If>
                <If when={(item().stackSize ?? 1) > 1}>
                  <View
                    testID={"filmstrip-stack-" + String(item().index)}
                    accessible={false}
                    style={{
                      position: "absolute",
                      left: 3,
                      bottom: 3,
                      paddingHorizontal: 4,
                      borderRadius: 3,
                      backgroundColor: token("zone-a-badge-bg"),
                    }}
                  >
                    <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("zone-a-badge-fg") }}>
                      {"×" + String(item().stackSize ?? 1)}
                    </Text>
                  </View>
                </If>
                <If when={item().hasAdjustments || item().hasCrop}>
                  <View
                    testID={"filmstrip-adjusted-" + String(item().index)}
                    accessible={false}
                    style={{
                      position: "absolute",
                      right: 3,
                      bottom: 3,
                      paddingHorizontal: 4,
                      borderRadius: 3,
                      backgroundColor: token("zone-a-badge-bg"),
                    }}
                  >
                    <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("zone-a-badge-fg") }}>
                      {item().hasCrop && !item().hasAdjustments ? "裁" : "已调"}
                    </Text>
                  </View>
                </If>
              </View>
            );
          }}
        </Each>
      </Scroll>
    </View>
  );
}
