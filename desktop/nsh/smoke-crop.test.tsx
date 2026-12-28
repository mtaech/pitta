// 冒烟移植：crop_smoke.rs
// 覆盖进入裁切、8 手柄拖拽与钳制、拉直 -45..45、参考线循环、参考线/裁切方向翻转、纵横比锁定、90° 旋转、水平/垂直翻转与确认/取消/重置。
import { expect, open, test } from "nsh/test";
import { StateApi } from "pitta-native";
import { normalizeShell } from "./src/shell/state";
import {
  applyHandleDrag,
  clampCropRect,
  clampStraighten,
  CROP_HANDLES,
  guideLinesFor,
  MIN_CROP_SIZE,
  type CropHandle,
} from "./src/shell/views/cropMath";

const STAGE = { width: 800, height: 600, platform: "linux" as const };
type Call = Record<string, unknown>;

function dispatch(cmd: Call): Record<string, unknown> {
  return StateApi.dispatch(JSON.stringify(cmd)) as Record<string, unknown>;
}

function readShell() {
  return normalizeShell(StateApi.shell() as Partial<Record<string, unknown>>);
}

test("cropMath: all 8 handles move correctly and clamp to [0, 1] and MIN_CROP_SIZE", () => {
  const base = { x: 0.2, y: 0.2, w: 0.6, h: 0.6 };
  const moves: { h: CropHandle; dx: number; dy: number }[] = [
    { h: "nw", dx: 0.1, dy: 0.1 },
    { h: "n", dx: 0, dy: -0.5 },
    { h: "ne", dx: 0.5, dy: -0.5 },
    { h: "e", dx: 0.5, dy: 0 },
    { h: "se", dx: -1.0, dy: -1.0 },
    { h: "s", dx: 0, dy: 0.5 },
    { h: "sw", dx: -0.5, dy: 0.5 },
    { h: "w", dx: 1.0, dy: 0 },
  ];
  for (const m of moves) {
    const out = applyHandleDrag(base, m.h, m.dx, m.dy);
    expect(out.x).toBeGreaterThanOrEqual(0);
    expect(out.y).toBeGreaterThanOrEqual(0);
    expect(out.w).toBeGreaterThanOrEqual(MIN_CROP_SIZE);
    expect(out.h).toBeGreaterThanOrEqual(MIN_CROP_SIZE);
    expect(out.x + out.w).toBeLessThanOrEqual(1 + 1e-9);
    expect(out.y + out.h).toBeLessThanOrEqual(1 + 1e-9);
  }
  expect(clampCropRect({ x: -1, y: -1, w: 3, h: 3 })).toEqual({ x: 0, y: 0, w: 1, h: 1 });
});

test("cropMath: aspect lock keeps ratio across corner and edge handles", () => {
  const base = { x: 0.2, y: 0.2, w: 0.4, h: 0.4 };
  const ratio = 1.5;
  for (const h of ["nw", "ne", "se", "sw", "n", "e", "s", "w"] as CropHandle[]) {
    const out = applyHandleDrag(base, h, 0.08, 0.05, ratio);
    expect(Math.abs(out.w / out.h - ratio)).toBeLessThan(1e-6);
    expect(out.x).toBeGreaterThanOrEqual(0);
    expect(out.y).toBeGreaterThanOrEqual(0);
    expect(out.x + out.w).toBeLessThanOrEqual(1 + 1e-9);
    expect(out.y + out.h).toBeLessThanOrEqual(1 + 1e-9);
  }
});

test("cropMath: straighten clamps to [-45, 45] and guide orientations differ", () => {
  expect(clampStraighten(-90)).toBe(-45);
  expect(clampStraighten(90)).toBe(45);
  expect(clampStraighten(12.5)).toBe(12.5);
  expect(clampStraighten(NaN)).toBe(0);

  const tri0 = guideLinesFor("triangle", 0);
  const tri1 = guideLinesFor("triangle", 1);
  expect(tri0.diagonals.length).toBe(3);
  expect(tri0.diagonals[0]).not.toEqual(tri1.diagonals[0]);

  const spiral0 = guideLinesFor("golden_spiral", 0);
  const spiral2 = guideLinesFor("golden_spiral", 2);
  expect(spiral0.vertical[0]).not.toBe(spiral2.vertical[0]);
});

test("real StateApi crop session: enter, rect, straighten clamp, guides, flips, aspect lock, 90deg rotates, reset/cancel/commit", () => {
  dispatch({ kind: "CancelCrop" });
  dispatch({ kind: "SetViewMode", mode: "preview" });
  dispatch({ kind: "EnterCropMode" });

  let s = readShell();
  expect(s.cropMode).toBe(true);
  expect(s.cropDraft).not.toBeNull();

  // 设置矩形并校验边界钳制
  dispatch({ kind: "SetCropRect", x: 0.1, y: 0.1, w: 0.7, h: 0.7 });
  s = readShell();
  expect(Math.abs((s.cropDraft?.x ?? -1) - 0.1)).toBeLessThan(1e-5);
  expect(Math.abs((s.cropDraft?.w ?? -1) - 0.7)).toBeLessThan(1e-5);

  // 拉直角度钳制在 -45..45
  dispatch({ kind: "SetCropRotation", angle: 90 });
  expect(readShell().cropDraft?.rotation).toBe(45);
  dispatch({ kind: "SetCropRotation", angle: -90 });
  expect(readShell().cropDraft?.rotation).toBe(-45);
  dispatch({ kind: "SetCropRotation", angle: 12.5 });
  expect(Math.abs((readShell().cropDraft?.rotation ?? 0) - 12.5)).toBeLessThan(1e-5);

  // 参考线循环与方向翻转
  const guide0 = readShell().cropDraft?.guide;
  dispatch({ kind: "CycleCropGuide" });
  const guide1 = readShell().cropDraft?.guide;
  expect(guide1).not.toBe(guide0);

  const orient0 = readShell().cropDraft?.guideOrientation ?? 0;
  dispatch({ kind: "FlipCropGuideOrientation" });
  const orient1 = readShell().cropDraft?.guideOrientation ?? 0;
  expect(orient1).not.toBe(orient0);

  // 纵横比锁定切换
  const locked0 = readShell().cropDraft?.aspectLocked;
  dispatch({ kind: "ToggleCropAspectLock" });
  expect(readShell().cropDraft?.aspectLocked).toBe(!locked0);

  // 互换裁切框横竖方向
  dispatch({ kind: "SetCropRect", x: 0.1, y: 0.1, w: 0.8, h: 0.4 });
  dispatch({ kind: "FlipCropOrientation" });
  const flipped = readShell().cropDraft!;
  expect(flipped.w).not.toBe(0.8);

  // 90° 顺时针 / 逆时针旋转
  const q0 = readShell().cropDraft?.quarterTurns ?? 0;
  dispatch({ kind: "Rotate90Cw" });
  expect(readShell().cropDraft?.quarterTurns).toBe((q0 + 1) % 4);
  dispatch({ kind: "Rotate90Ccw" });
  expect(readShell().cropDraft?.quarterTurns).toBe(q0);

  // 水平 / 垂直翻转
  const fh0 = readShell().cropDraft?.flipH;
  const fv0 = readShell().cropDraft?.flipV;
  dispatch({ kind: "FlipHorizontal" });
  dispatch({ kind: "FlipVertical" });
  expect(readShell().cropDraft?.flipH).toBe(!fh0);
  expect(readShell().cropDraft?.flipV).toBe(!fv0);

  // 重置恢复默认
  dispatch({ kind: "ResetCrop" });
  const reset = readShell().cropDraft!;
  expect(reset.x).toBe(0);
  expect(reset.y).toBe(0);
  expect(reset.w).toBe(1);
  expect(reset.h).toBe(1);
  expect(reset.rotation).toBe(0);
  expect(reset.quarterTurns).toBe(0);
  expect(reset.flipH).toBe(false);
  expect(reset.flipV).toBe(false);

  // 取消退出且不提交改动
  dispatch({ kind: "SetCropRotation", angle: 15 });
  dispatch({ kind: "CancelCrop" });
  expect(readShell().cropMode).toBe(false);
  dispatch({ kind: "EnterCropMode" });
  expect(readShell().cropDraft?.rotation).toBe(0);

  // 确认提交后退出并保留
  dispatch({ kind: "SetCropRotation", angle: -10 });
  dispatch({ kind: "CommitCrop" });
  expect(readShell().cropMode).toBe(false);
  dispatch({ kind: "EnterCropMode" });
  expect(Math.abs((readShell().cropDraft?.rotation ?? 0) - -10)).toBeLessThan(1e-5);

  // 清理恢复中性
  dispatch({ kind: "ResetCrop" });
  dispatch({ kind: "CommitCrop" });
  dispatch({ kind: "SetViewMode", mode: "grid" });
});

test("CropOverlay displays all 8 handles, straighten readout and dispatches controls", async () => {
  const calls: Call[] = [];
  const app = await open("./crop-story.tsx", {
    ...STAGE,
    modules: {
      "pitta-native": {
        "StateApi.dispatch": (payload: string) => {
          calls.push(JSON.parse(payload) as Call);
          return { ok: true, revision: 2, domains: ["crop"] };
        },
      },
    },
  } as any);

  expect(app.shows("id:crop-overlay")).toBe(true);
  expect(app.shows("id:crop-straighten-slider")).toBe(true);
  expect(app.shows("id:crop-straighten-value")).toBe(true);
  for (const h of CROP_HANDLES) {
    expect(app.shows("id:crop-handle-" + h)).toBe(true);
  }

  await app.press("id:crop-guide-cycle");
  expect(calls[calls.length - 1]).toEqual({ kind: "CycleCropGuide" });
  await app.press("id:crop-aspect-lock");
  expect(calls[calls.length - 1]).toEqual({ kind: "ToggleCropAspectLock" });
  await app.press("id:crop-rotate-ccw");
  expect(calls[calls.length - 1]).toEqual({ kind: "Rotate90Ccw" });
  await app.press("id:crop-rotate-cw");
  expect(calls[calls.length - 1]).toEqual({ kind: "Rotate90Cw" });
  await app.press("id:crop-reset");
  expect(calls[calls.length - 1]).toEqual({ kind: "ResetCrop" });
  await app.press("id:crop-cancel");
  expect(calls[calls.length - 1]).toEqual({ kind: "CancelCrop" });
  await app.press("id:crop-confirm");
  expect(calls[calls.length - 1]).toEqual({ kind: "CommitCrop" });

  // 指针拖拽手柄与裁切框：采用统一窗口根坐标 pagePosition，首帧拖拽无跨父子坐标系跳变或塌缩
  calls.length = 0;
  await app.drag("id:crop-handle-se", { x: -40, y: -30 });
  await app.wait(80);
  const handleRectCalls = calls.filter((c) => c.kind === "SetCropRect") as Array<{
    kind: string;
    x: number;
    y: number;
    w: number;
    h: number;
  }>;
  expect(handleRectCalls.length).toBeGreaterThan(0);
  const afterHandle = handleRectCalls[handleRectCalls.length - 1];
  // crop-story 初始 x=0.1, y=0.15, w=0.8, h=0.7：向左上小幅拖拽 se 手柄仅微幅缩小 w/h，x/y 恒定不变（不塌缩到 MIN_CROP_SIZE）
  expect(Math.abs(afterHandle.x - 0.1)).toBeLessThan(1e-4);
  expect(Math.abs(afterHandle.y - 0.15)).toBeLessThan(1e-4);
  expect(afterHandle.w).toBeLessThan(0.8);
  expect(afterHandle.w).toBeGreaterThan(0.5);
  expect(afterHandle.h).toBeLessThan(0.7);
  expect(afterHandle.h).toBeGreaterThan(0.5);

  calls.length = 0;
  await app.drag("id:crop-rect", { x: 24, y: 18 });
  await app.wait(80);
  const moveRectCalls = calls.filter((c) => c.kind === "SetCropRect") as Array<{
    kind: string;
    x: number;
    y: number;
    w: number;
    h: number;
  }>;
  expect(moveRectCalls.length).toBeGreaterThan(0);
  const afterMove = moveRectCalls[moveRectCalls.length - 1];
  expect(afterMove.x).toBeGreaterThan(afterHandle.x);
  expect(afterMove.y).toBeGreaterThan(afterHandle.y);
  expect(Math.abs(afterMove.w - afterHandle.w)).toBeLessThan(1e-4);
  expect(Math.abs(afterMove.h - afterHandle.h)).toBeLessThan(1e-4);
});
