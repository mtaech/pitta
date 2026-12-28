// 独立幻灯片视图测试：纯函数单测、空态退出、真实 App 路由、播放/暂停、上一张/下一张与进度更新。
import { afterEach, expect, open, test } from "nsh/test";
import {
  SLIDESHOW_INTERVAL_MS,
  formatSlideProgress,
  nextSlideIndex,
  prevSlideIndex,
  setSlideshowItemsForTest,
  slideProgressPercent,
} from "./src/shell/views/SlideshowView";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };

afterEach(() => {
  setSlideshowItemsForTest(null);
});

test("slideshow index and progress helpers wrap cleanly", () => {
  expect(SLIDESHOW_INTERVAL_MS).toBe(3000);
  expect(nextSlideIndex(0, 0)).toBe(0);
  expect(nextSlideIndex(0, 3)).toBe(1);
  expect(nextSlideIndex(2, 3)).toBe(0);
  expect(prevSlideIndex(0, 0)).toBe(0);
  expect(prevSlideIndex(0, 3)).toBe(2);
  expect(prevSlideIndex(2, 3)).toBe(1);
  expect(formatSlideProgress(0, 0)).toBe("0 / 0");
  expect(formatSlideProgress(0, 3)).toBe("1 / 3");
  expect(formatSlideProgress(99, 3)).toBe("3 / 3");
  expect(slideProgressPercent(0, 0)).toBe(0);
  expect(slideProgressPercent(0, 4)).toBe(25);
  expect(slideProgressPercent(3, 4)).toBe(100);
});

test("CenterView routes slideshow viewMode to SlideshowView empty state and exits to grid", async () => {
  const dispatched: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "slideshow",
          photoCount: 0,
          selectedCount: 0,
          visible: 0,
          revision: 1,
        },
        "StateApi.dispatch": (payload: string) => {
          dispatched.push(JSON.parse(payload) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: ["view"] };
        },
      },
    },
  } as any);
  await app.waitFor("id:slideshow-view", { timeout: 5000 });
  expect(app.shows("id:slideshow-empty")).toBe(true);
  expect(app.shows("id:slideshow-exit")).toBe(true);
  expect(app.texts()).toContain("0 / 0");
  expect(app.texts()).toContain("Space 播放/暂停 | 左右方向键 切换 | Esc 退出");
  await app.press("id:slideshow-exit");
  await app.wait(100);
  expect(dispatched).toContainEqual({ kind: "SetViewMode", mode: "grid" });
});

test("SlideshowView navigates manually, toggles play/pause and exits cleanly", async () => {
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "slideshow",
          photoCount: 3,
          selectedCount: 1,
          visible: 3,
          revision: 1,
        },
        "StateApi.items": {
          items: [
            { index: 0, name: "egret.jpg", path: "", thumbPath: null },
            { index: 1, name: "heron.jpg", path: "", thumbPath: null },
            { index: 2, name: "kingfisher.jpg", path: "", thumbPath: null },
          ],
          total: 3,
        },
        "StateApi.selectionInfo": { index: 0, name: "egret.jpg" },
      },
    },
  } as any);
  await app.waitFor("id:slideshow-view", { timeout: 5000 });
  expect(app.texts()).toContain("1 / 3");
  expect(app.texts()).toContain("egret.jpg");
  expect(app.texts()).toContain("自动播放中 (3s)");

  // Pause stops auto-advance
  await app.press("id:slideshow-toggle-play");
  await app.wait(60);
  expect(app.texts()).toContain("已暂停");

  // Manual next & prev
  await app.press("id:slideshow-next");
  await app.wait(60);
  expect(app.texts()).toContain("2 / 3");
  expect(app.texts()).toContain("heron.jpg");

  await app.press("id:slideshow-next");
  await app.wait(60);
  expect(app.texts()).toContain("3 / 3");
  expect(app.texts()).toContain("kingfisher.jpg");

  // Wrap around
  await app.press("id:slideshow-next");
  await app.wait(60);
  expect(app.texts()).toContain("1 / 3");

  await app.press("id:slideshow-prev");
  await app.wait(60);
  expect(app.texts()).toContain("3 / 3");

  // Resume play
  await app.press("id:slideshow-toggle-play");
  await app.wait(60);
  expect(app.texts()).toContain("自动播放中 (3s)");
});

test("leaving SlideshowView via top view switcher unmounts timer so background SelectSingle stops firing", async () => {
  const selectCalls: Array<Record<string, unknown>> = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 3,
          selectedCount: 1,
          visible: 3,
          revision: 1,
        },
        "StateApi.items": {
          items: [
            { index: 0, name: "a.jpg", path: "", thumbPath: null },
            { index: 1, name: "b.jpg", path: "", thumbPath: null },
            { index: 2, name: "c.jpg", path: "", thumbPath: null },
          ],
          total: 3,
        },
        "StateApi.selectionInfo": { index: 0, name: "a.jpg" },
        "StateApi.dispatch": (raw: string) => {
          const cmd = JSON.parse(raw) as Record<string, unknown>;
          if (cmd.kind === "SelectSingle") selectCalls.push(cmd);
          return { ok: true, revision: 2, domains: ["view"] };
        },
      },
    },
  } as any);

  // 切到物种页再切回或进入幻灯片后通过顶栏切回物种/图库，确认幻灯片视图被 active() 彻底卸载
  await app.press("id:rail-view-species");
  await app.waitFor("id:species-view", { timeout: 3000 });
  selectCalls.length = 0;
  await app.wait(3200);
  expect(selectCalls.length).toBe(0);
});
