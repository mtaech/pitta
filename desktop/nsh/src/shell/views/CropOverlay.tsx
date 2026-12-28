// 裁切叠加层：按实际显示的图片矩形映射归一化裁切框，提供遮罩、0.5px 边框、构图参考线（含黄金螺旋）、
// 8 个可拖拽手柄、框内拖动平移、双击确认、右键取消拖拽与实时像素读数。
// 控件条 CropControlsBar 独立导出，可紧贴预览舞台下方单行排布，绝不遮挡裁切框或手柄。
// 所有颜色经 token() 读取 theme.json，边框宽度只用 HAIRLINE（0.5px），字号只用 TEXT（12/13/14）。
import { cleanup, effect, signal, Text, token, untracked, View } from "nsh";
import { Slider } from "nsh-longbridge";
import { StateApi } from "pitta-native";
import { Button, Icon } from "../../kit";
import { HAIRLINE, hudShadow, RADIUS, TEXT } from "../../kit/tokens";
import {
  applyBoxMove,
  applyHandleDrag,
  clampCropRect,
  clampStraighten,
  CROP_ASPECT_PRESETS,
  CROP_HANDLES,
  fitCropRectToAspect,
  guideLabel,
  guideLinesFor,
  STRAIGHTEN_MAX,
  STRAIGHTEN_MIN,
  type CropAspectPreset,
  type CropDraft,
  type CropHandle,
  type CropRect,
} from "./cropMath";

const HANDLE_SIZE = 12;
const DEFAULT_STAGE_W = 640;
const DEFAULT_STAGE_H = 420;
const DRAG_THROTTLE_MS = 16;
const DOUBLE_CLICK_MS = 350;

export type CropImageRect = { x: number; y: number; width: number; height: number };

export type CropOverlayProps = {
  draft: CropDraft;
  /** 预览舞台内实际显示的图片矩形（相对 crop-stage 左上角）；缺省时回落到整个 crop-stage。 */
  imageRect?: CropImageRect | null;
  /** 原图自然宽高（用于实时裁切像素读数与比例预设）。 */
  naturalSize?: { width: number; height: number } | null;
  /** 可选自定义派发函数（测试用）；缺省直接调用 StateApi.dispatch。 */
  onDispatch?: (command: Record<string, unknown>) => void;
  /** 控件条放置方式：默认 "inline"（独立故事/测试内嵌显示）；"none" 时由宿主渲染 CropControlsBar。 */
  controlsPlacement?: "inline" | "none";
};

/** 派发裁切命令到 StateApi；失败不抛出。 */
export function dispatchCropCommand(command: Record<string, unknown>): void {
  try {
    StateApi.dispatch(JSON.stringify(command));
  } catch {
    // 桥调用失败时不阻塞界面
  }
}

function handlePosition(rectPx: { x: number; y: number; w: number; h: number }, handle: CropHandle): { left: number; top: number } {
  const half = HANDLE_SIZE / 2;
  const midX = rectPx.x + rectPx.w / 2;
  const midY = rectPx.y + rectPx.h / 2;
  const right = rectPx.x + rectPx.w;
  const bottom = rectPx.y + rectPx.h;
  switch (handle) {
    case "nw":
      return { left: rectPx.x - half, top: rectPx.y - half };
    case "n":
      return { left: midX - half, top: rectPx.y - half };
    case "ne":
      return { left: right - half, top: rectPx.y - half };
    case "e":
      return { left: right - half, top: midY - half };
    case "se":
      return { left: right - half, top: bottom - half };
    case "s":
      return { left: midX - half, top: bottom - half };
    case "sw":
      return { left: rectPx.x - half, top: bottom - half };
    case "w":
      return { left: rectPx.x - half, top: midY - half };
  }
}

function formatAngle(deg: number): string {
  const v = clampStraighten(deg);
  return (v > 0 ? "+" : "") + v.toFixed(1) + "°";
}

function formatCropReadout(rect: CropRect, natural?: { width: number; height: number } | null): string {
  if (natural != null && natural.width > 0 && natural.height > 0) {
    const pw = Math.max(1, Math.round(rect.w * natural.width));
    const ph = Math.max(1, Math.round(rect.h * natural.height));
    return String(pw) + " × " + String(ph) + " px";
  }
  return String(Math.round(rect.w * 100)) + "% × " + String(Math.round(rect.h * 100)) + "%";
}

type ActiveDrag =
  | { mode: "handle"; handle: CropHandle; startX: number; startY: number; origin: CropRect }
  | { mode: "move"; startX: number; startY: number; origin: CropRect };

export type CropControlsBarProps = {
  draft: CropDraft;
  naturalSize?: { width: number; height: number } | null;
  onDispatch?: (command: Record<string, unknown>) => void;
};

function CompactChip(props: {
  testID: string;
  label: string;
  accessibilityLabel?: string;
  active?: boolean;
  onPress: () => void;
}) {
  return (
    <View
      testID={props.testID}
      accessible
      role="button"
      focusable
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      accessibilityState={{ selected: props.active === true }}
      onPress={props.onPress}
      style={{
        height: 24,
        paddingHorizontal: 5,
        borderRadius: 4,
        flexShrink: 0,
        alignItems: "center",
        justifyContent: "center",
        backgroundColor: props.active ? token("selection") : "transparent",
      }}
      hoverStyle={{ backgroundColor: token("accent") }}
    >
      <Text
        style={{
          fontSize: TEXT.caption,
          fontWeight: props.active ? "600" : "500",
          color: props.active ? token("primary") : token("zone-a-ink"),
        }}
      >
        {props.label}
      </Text>
    </View>
  );
}

function CompactIconAction(props: {
  testID: string;
  label: string;
  icon: string;
  onPress: () => void;
}) {
  return (
    <View
      testID={props.testID}
      accessible
      role="button"
      focusable
      accessibilityLabel={props.label}
      onPress={props.onPress}
      style={{
        width: 24,
        height: 24,
        borderRadius: 4,
        flexShrink: 0,
        alignItems: "center",
        justifyContent: "center",
        backgroundColor: "transparent",
      }}
      hoverStyle={{ backgroundColor: token("accent") }}
    >
      <Icon name={props.icon} size={14} color={token("zone-a-ink")} />
    </View>
  );
}

/** 裁切控件单行条：紧凑排布于预览舞台下方、胶片条上方，绝不遮挡照片四边与手柄。 */
export function CropControlsBar(props: CropControlsBarProps) {
  const localAngle = signal<number>(untracked(() => clampStraighten(props.draft.rotation)));

  effect(() => {
    const rot = clampStraighten(props.draft.rotation);
    untracked(() => localAngle.set(rot));
  });

  const emit = (cmd: Record<string, unknown>) => {
    if (props.onDispatch) {
      props.onDispatch(cmd);
    } else {
      dispatchCropCommand(cmd);
    }
  };

  const onStraightenChange = (val: number) => {
    const angle = clampStraighten(val);
    localAngle.set(angle);
    emit({ kind: "SetCropRotation", angle });
  };

  const onApplyPreset = (preset: CropAspectPreset) => {
    if (preset.id === "free") {
      if (props.draft.aspectLocked) emit({ kind: "ToggleCropAspectLock" });
      return;
    }
    if (preset.id === "original") {
      emit({ kind: "SetCropRect", x: 0, y: 0, w: 1, h: 1 });
      if (!props.draft.aspectLocked) emit({ kind: "ToggleCropAspectLock" });
      return;
    }
    if (preset.ratio != null) {
      const nat = props.naturalSize;
      const next = fitCropRectToAspect(
        clampCropRect(props.draft),
        preset.ratio,
        nat?.width ?? 1,
        nat?.height ?? 1,
      );
      emit({ kind: "SetCropRect", x: next.x, y: next.y, w: next.w, h: next.h });
      if (preset.locked && !props.draft.aspectLocked) {
        emit({ kind: "ToggleCropAspectLock" });
      }
    }
  };

  return (
    <View
      testID="crop-controls"
      style={{
        height: 36,
        flexShrink: 0,
        minWidth: 0,
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "center",
        paddingHorizontal: 8,
        backgroundColor: token("zone-a-bg"),
        borderTopWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("border"),
      }}
    >
      <View
        style={{
          flexDirection: "row",
          flexWrap: "nowrap",
          alignItems: "center",
          gap: 2,
          paddingHorizontal: 6,
          height: 28,
          borderRadius: RADIUS.outer,
          borderWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("zone-a-hud-border"),
          backgroundColor: token("zone-a-hud-bg"),
          boxShadow: hudShadow(),
        }}
      >
        <Each of={CROP_ASPECT_PRESETS} key={(p) => p.id}>
          {(preset) => (
            <CompactChip
              testID={"crop-aspect-" + preset().id}
              label={preset().label}
              onPress={() => onApplyPreset(preset())}
            />
          )}
        </Each>
        <View style={{ width: HAIRLINE, height: 14, marginHorizontal: 3, backgroundColor: token("zone-a-hud-border") }} />
        <Text style={{ fontSize: TEXT.caption, color: token("zone-a-ink-muted"), flexShrink: 0 }}>拉直</Text>
        <View style={{ width: 64, flexShrink: 0, marginHorizontal: 2 }}>
          <Slider
            testID="crop-straighten-slider"
            value={localAngle()}
            min={STRAIGHTEN_MIN}
            max={STRAIGHTEN_MAX}
            step={0.5}
            accessibilityLabel="拉直角度"
            onChange={(e) => onStraightenChange(typeof e.value === "number" ? e.value : e.value[0])}
          />
        </View>
        <Text
          testID="crop-straighten-value"
          style={{ fontSize: TEXT.caption, color: token("zone-a-ink"), fontVariant: ["tabular-nums"], minWidth: 34, flexShrink: 0 }}
        >
          {formatAngle(localAngle())}
        </Text>
        <CompactChip
          testID="crop-guide-cycle"
          label={guideLabel(props.draft.guide)}
          onPress={() => emit({ kind: "CycleCropGuide" })}
        />
        <CompactChip
          testID="crop-aspect-lock"
          label={props.draft.aspectLocked ? "锁定" : "自由"}
          accessibilityLabel={props.draft.aspectLocked ? "锁定比例" : "自由比例"}
          active={props.draft.aspectLocked}
          onPress={() => emit({ kind: "ToggleCropAspectLock" })}
        />
        <CompactIconAction
          testID="crop-rotate-ccw"
          label="左旋"
          icon="rotateCcw"
          onPress={() => emit({ kind: "Rotate90Ccw" })}
        />
        <CompactIconAction
          testID="crop-rotate-cw"
          label="右旋"
          icon="rotateCw"
          onPress={() => emit({ kind: "Rotate90Cw" })}
        />
        <CompactChip
          testID="crop-flip-h"
          label="横"
          accessibilityLabel="水平翻转"
          active={props.draft.flipH}
          onPress={() => emit({ kind: "FlipHorizontal" })}
        />
        <CompactChip
          testID="crop-flip-v"
          label="竖"
          accessibilityLabel="垂直翻转"
          active={props.draft.flipV}
          onPress={() => emit({ kind: "FlipVertical" })}
        />
        <View style={{ width: HAIRLINE, height: 14, marginHorizontal: 3, backgroundColor: token("zone-a-hud-border") }} />
        <CompactChip
          testID="crop-reset"
          label="重置"
          onPress={() => emit({ kind: "ResetCrop" })}
        />
        <CompactChip
          testID="crop-cancel"
          label="取消"
          onPress={() => emit({ kind: "CancelCrop" })}
        />
        <Button
          testID="crop-confirm"
          label="确定"
          variant="primary"
          size="sm"
          onPress={() => emit({ kind: "CommitCrop" })}
        />
      </View>
    </View>
  );
}

/** 裁切叠加层组件：精准覆盖在预览舞台之上。 */
export function CropOverlay(props: CropOverlayProps) {
  const stageSize = signal({ width: DEFAULT_STAGE_W, height: DEFAULT_STAGE_H });
  const localRect = signal<CropRect>(untracked(() => clampCropRect(props.draft)));

  // 外部 draft 更新时同步本地草稿值。
  effect(() => {
    const next = clampCropRect({
      x: props.draft.x,
      y: props.draft.y,
      w: props.draft.w,
      h: props.draft.h,
    });
    untracked(() => {
      localRect.set(next);
    });
  });

  const emit = (cmd: Record<string, unknown>) => {
    if (props.onDispatch) {
      props.onDispatch(cmd);
    } else {
      dispatchCropCommand(cmd);
    }
  };

  let activeDrag: ActiveDrag | null = null;
  let lastEmitAt = 0;
  let pendingRect: CropRect | null = null;
  let throttleTimer: ReturnType<typeof setTimeout> | null = null;
  let lastBoxPressAt = 0;

  const flushRectEmit = (force = false) => {
    if (throttleTimer != null) {
      clearTimeout(throttleTimer);
      throttleTimer = null;
    }
    const next = pendingRect;
    if (next == null) return;
    if (!force) {
      const now = Date.now();
      const wait = DRAG_THROTTLE_MS - (now - lastEmitAt);
      if (wait > 0) {
        throttleTimer = setTimeout(() => flushRectEmit(true), wait);
        return;
      }
    }
    pendingRect = null;
    lastEmitAt = Date.now();
    emit({ kind: "SetCropRect", x: next.x, y: next.y, w: next.w, h: next.h });
  };

  const scheduleRectEmit = (rect: CropRect) => {
    pendingRect = rect;
    const now = Date.now();
    if (now - lastEmitAt >= DRAG_THROTTLE_MS) {
      flushRectEmit(true);
    } else if (throttleTimer == null) {
      throttleTimer = setTimeout(() => flushRectEmit(true), DRAG_THROTTLE_MS - (now - lastEmitAt));
    }
  };

  cleanup(() => {
    if (throttleTimer != null) {
      clearTimeout(throttleTimer);
      throttleTimer = null;
    }
    pendingRect = null;
    activeDrag = null;
  });

  const baseRect = (): CropImageRect => {
    const ir = props.imageRect;
    if (ir != null && Number.isFinite(ir.width) && Number.isFinite(ir.height) && ir.width > 0 && ir.height > 0) {
      return ir;
    }
    const s = stageSize();
    return { x: 0, y: 0, width: s.width > 0 ? s.width : DEFAULT_STAGE_W, height: s.height > 0 ? s.height : DEFAULT_STAGE_H };
  };

  const commitDragAt = (px: number, py: number) => {
    if (activeDrag == null) return;
    const base = baseRect();
    const bw = base.width > 0 ? base.width : DEFAULT_STAGE_W;
    const bh = base.height > 0 ? base.height : DEFAULT_STAGE_H;
    const dx = (px - activeDrag.startX) / bw;
    const dy = (py - activeDrag.startY) / bh;
    const next =
      activeDrag.mode === "move"
        ? applyBoxMove(activeDrag.origin, dx, dy)
        : (() => {
            const ratio =
              props.draft.aspectLocked && activeDrag.origin.h > 0
                ? activeDrag.origin.w / activeDrag.origin.h
                : undefined;
            return applyHandleDrag(activeDrag.origin, activeDrag.handle, dx, dy, ratio);
          })();
    localRect.set(next);
    scheduleRectEmit(next);
  };

  const cancelActiveDrag = () => {
    if (activeDrag == null) return;
    const origin = activeDrag.origin;
    activeDrag = null;
    pendingRect = null;
    if (throttleTimer != null) {
      clearTimeout(throttleTimer);
      throttleTimer = null;
    }
    localRect.set(origin);
    emit({ kind: "SetCropRect", x: origin.x, y: origin.y, w: origin.w, h: origin.h });
  };

  const onStageLayout = (e: { bounds: { size?: { width?: number; height?: number }; width?: number; height?: number } }) => {
    const w = e?.bounds?.size?.width ?? e?.bounds?.width ?? 0;
    const h = e?.bounds?.size?.height ?? e?.bounds?.height ?? 0;
    if (w > 0 && h > 0) {
      stageSize.set({ width: w, height: h });
    }
  };

  const pointerCoords = (e: {
    pagePosition?: { x?: number; y?: number };
    position?: { x?: number; y?: number };
  }): { x: number; y: number } => {
    const px =
      typeof e?.pagePosition?.x === "number" && Number.isFinite(e.pagePosition.x)
        ? e.pagePosition.x
        : (e?.position?.x ?? 0);
    const py =
      typeof e?.pagePosition?.y === "number" && Number.isFinite(e.pagePosition.y)
        ? e.pagePosition.y
        : (e?.position?.y ?? 0);
    return { x: px, y: py };
  };

  const onStageMouseMove = (e: {
    pagePosition?: { x?: number; y?: number };
    position: { x: number; y: number };
    pressedButton: string | null;
  }) => {
    if (activeDrag == null) return;
    if (e.pressedButton == null) {
      activeDrag = null;
      flushRectEmit(true);
      return;
    }
    const pt = pointerCoords(e);
    commitDragAt(pt.x, pt.y);
  };

  const onStageMouseUp = () => {
    activeDrag = null;
    flushRectEmit(true);
  };

  const onStageContextMenu = () => {
    if (activeDrag != null) {
      cancelActiveDrag();
    }
  };

  const onRectPressDown = (e: {
    pagePosition?: { x?: number; y?: number };
    position: { x: number; y: number };
  }) => {
    const now = Date.now();
    if (now - lastBoxPressAt <= DOUBLE_CLICK_MS) {
      lastBoxPressAt = 0;
      activeDrag = null;
      flushRectEmit(true);
      emit({ kind: "CommitCrop" });
      return;
    }
    lastBoxPressAt = now;
    const pt = pointerCoords(e);
    activeDrag = {
      mode: "move",
      startX: pt.x,
      startY: pt.y,
      origin: localRect(),
    };
  };

  const rectPx = () => {
    const r = localRect();
    const b = baseRect();
    const s = stageSize();
    const sw = s.width > 0 ? s.width : DEFAULT_STAGE_W;
    const sh = s.height > 0 ? s.height : DEFAULT_STAGE_H;
    const x = b.x + r.x * b.width;
    const y = b.y + r.y * b.height;
    const w = r.w * b.width;
    const h = r.h * b.height;
    return { x, y, w, h, right: x + w, bottom: y + h, sw, sh };
  };

  const showGuides = () => props.draft.overlayVisible !== "never";
  const guides = () =>
    showGuides()
      ? guideLinesFor(props.draft.guide, props.draft.guideOrientation)
      : { vertical: [], horizontal: [], diagonals: [] };
  const inlineControls = () => (props.controlsPlacement ?? "inline") === "inline";

  return (
    <View
      testID="crop-overlay"
      style={{
        position: "absolute",
        top: 0,
        left: 0,
        right: 0,
        bottom: 0,
        flexDirection: "column",
      }}
    >
      <View
        testID="crop-stage"
        onLayout={onStageLayout}
        onMouseMove={onStageMouseMove}
        onMouseUp={onStageMouseUp}
        onContextMenu={onStageContextMenu}
        style={{
          flex: 1,
          minHeight: 0,
          minWidth: 0,
          position: "relative",
        }}
      >
        <View
          testID="crop-mask-top"
          accessible={false}
          style={{
            position: "absolute",
            left: 0,
            right: 0,
            top: 0,
            height: Math.max(0, rectPx().y),
            backgroundColor: token("pitta-overlay"),
          }}
        />
        <View
          testID="crop-mask-bottom"
          accessible={false}
          style={{
            position: "absolute",
            left: 0,
            right: 0,
            top: rectPx().bottom,
            height: Math.max(0, rectPx().sh - rectPx().bottom),
            backgroundColor: token("pitta-overlay"),
          }}
        />
        <View
          testID="crop-mask-left"
          accessible={false}
          style={{
            position: "absolute",
            left: 0,
            top: rectPx().y,
            width: Math.max(0, rectPx().x),
            height: Math.max(0, rectPx().h),
            backgroundColor: token("pitta-overlay"),
          }}
        />
        <View
          testID="crop-mask-right"
          accessible={false}
          style={{
            position: "absolute",
            left: rectPx().right,
            top: rectPx().y,
            width: Math.max(0, rectPx().sw - rectPx().right),
            height: Math.max(0, rectPx().h),
            backgroundColor: token("pitta-overlay"),
          }}
        />

        <View
          testID="crop-rect"
          accessible={false}
          onPressDown={onRectPressDown}
          onPanStart={(e) => {
            if (activeDrag == null) {
              activeDrag = {
                mode: "move",
                startX: e.origin.x,
                startY: e.origin.y,
                origin: localRect(),
              };
            }
          }}
          onPanEnd={(e) => {
            if (e.cancelled) {
              cancelActiveDrag();
              return;
            }
            if (activeDrag != null) {
              commitDragAt(activeDrag.startX + e.translation.x, activeDrag.startY + e.translation.y);
            }
            onStageMouseUp();
          }}
          style={{
            position: "absolute",
            left: rectPx().x,
            top: rectPx().y,
            width: Math.max(0, rectPx().w),
            height: Math.max(0, rectPx().h),
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("primary"),
          }}
        >
          <Each of={guides().vertical} key="index">
            {(v, index) => (
              <View
                testID={"crop-guide-v-" + String(index())}
                accessible={false}
                style={{
                  position: "absolute",
                  left: v() * rectPx().w,
                  top: 0,
                  bottom: 0,
                  width: HAIRLINE,
                  backgroundColor: token("foreground"),
                  opacity: 0.45,
                }}
              />
            )}
          </Each>
          <Each of={guides().horizontal} key="index">
            {(h, index) => (
              <View
                testID={"crop-guide-h-" + String(index())}
                accessible={false}
                style={{
                  position: "absolute",
                  top: h() * rectPx().h,
                  left: 0,
                  right: 0,
                  height: HAIRLINE,
                  backgroundColor: token("foreground"),
                  opacity: 0.45,
                }}
              />
            )}
          </Each>
          <Each of={guides().diagonals} key="index">
            {(d, index) => {
              const x1 = () => d().x1 * rectPx().w;
              const y1 = () => d().y1 * rectPx().h;
              const x2 = () => d().x2 * rectPx().w;
              const y2 = () => d().y2 * rectPx().h;
              const len = () => Math.hypot(x2() - x1(), y2() - y1());
              const deg = () => (Math.atan2(y2() - y1(), x2() - x1()) * 180) / Math.PI;
              return (
                <View
                  testID={"crop-guide-d-" + String(index())}
                  accessible={false}
                  style={{
                    position: "absolute",
                    left: (x1() + x2()) / 2 - len() / 2,
                    top: (y1() + y2()) / 2 - HAIRLINE / 2,
                    width: Math.max(0, len()),
                    height: HAIRLINE,
                    backgroundColor: token("foreground"),
                    opacity: 0.45,
                    rotate: deg(),
                  }}
                />
              );
            }}
          </Each>
        </View>

        <View
          testID="crop-readout"
          accessible={false}
          style={{
            position: "absolute",
            left: Math.max(8, rectPx().x + 6),
            top: Math.max(8, rectPx().y >= 28 ? rectPx().y - 24 : rectPx().y + 6),
            paddingHorizontal: 6,
            paddingVertical: 2,
            borderRadius: RADIUS.inner,
            backgroundColor: token("zone-a-badge-bg"),
            boxShadow: hudShadow(),
          }}
        >
          <Text
            style={{
              fontSize: TEXT.caption,
              color: token("zone-a-badge-fg"),
              fontVariant: ["tabular-nums"],
            }}
          >
            {formatCropReadout(localRect(), props.naturalSize)}
          </Text>
        </View>

        <Each of={CROP_HANDLES} key={(h) => h}>
          {(h) => (
            <View
              testID={"crop-handle-" + h()}
              accessible
              role="button"
              accessibilityLabel={"裁切手柄 " + h()}
              onPressDown={(e: {
                pagePosition?: { x?: number; y?: number };
                position: { x: number; y: number };
              }) => {
                const pt = pointerCoords(e);
                activeDrag = {
                  mode: "handle",
                  handle: h(),
                  startX: pt.x,
                  startY: pt.y,
                  origin: localRect(),
                };
              }}
              onPanStart={(e) => {
                if (activeDrag == null) {
                  activeDrag = {
                    mode: "handle",
                    handle: h(),
                    startX: e.origin.x,
                    startY: e.origin.y,
                    origin: localRect(),
                  };
                }
              }}
              onPanEnd={(e) => {
                if (e.cancelled) {
                  cancelActiveDrag();
                  return;
                }
                if (activeDrag != null) {
                  commitDragAt(activeDrag.startX + e.translation.x, activeDrag.startY + e.translation.y);
                }
                onStageMouseUp();
              }}
              style={{
                position: "absolute",
                left: handlePosition(rectPx(), h()).left,
                top: handlePosition(rectPx(), h()).top,
                width: HANDLE_SIZE,
                height: HANDLE_SIZE,
                borderRadius: 2,
                backgroundColor: token("foreground"),
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: token("background"),
              }}
            />
          )}
        </Each>
      </View>

      <If when={inlineControls()}>
        <CropControlsBar
          draft={props.draft}
          naturalSize={props.naturalSize}
          onDispatch={props.onDispatch}
        />
      </If>
    </View>
  );
}
