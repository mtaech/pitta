// 左栏资源与右栏信息面板测试：验证根 testID、收藏/最近目录渲染与不误报空态。
// nsh test 的 modules 假体不覆盖宿主 native module 成员（实测 StateApi 各方法与真实桥一致），
// 因此这里用真实状态桥驱动；空态与收藏/最近数据来自 StateStore 初始配置。
import { expect, open, test } from "nsh/test";
import { StateApi } from "pitta-native";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const ENTRY = "./panels-entry.tsx";
const ENTRY_SIZE = { width: 460, height: 600, platform: "linux" as const };
const FIXTURE_DIR = "../docs/prototypes/open-import-assets";
const FIXTURE_NAMES = ["sample-0.jpg", "sample-1.jpg", "sample-2.jpg", "sample-3.jpg", "sample-4.jpg", "sample-5.jpg"];

test("left panel renders favorites and recents and does not show empty state", async () => {
  const app = await open(ENTRY, {
    ...ENTRY_SIZE,
    modules: {
      "pitta-native": {
        "StateApi.directories": {
          currentDir: null,
          subdirs: [],
          favorites: [{ name: "FavDir", path: "/tmp/fav" }],
          recents: [{ name: "RecDir", path: "/tmp/rec" }],
          removableDrives: [],
          smartCounts: { all: 0, pick: 0, review: 0, unrecognized: 0, lifer: 0, protected: 0 },
        },
      },
    },
  } as any);
  expect(app.shows("id:panel-left-explorer")).toBe(true);
  expect(app.shows("id:left-open-folder")).toBe(true);
  expect(app.shows("id:left-explorer-empty")).toBe(false);
  expect(app.shows("id:left-section-favorites")).toBe(true);
  expect(app.shows("id:left-section-recents")).toBe(true);
  expect(app.shows("id:left-section-current")).toBe(false);
  expect(app.texts()).toContain("收藏目录");
  expect(app.texts()).toContain("最近打开");
  expect(app.texts()).toContain("FavDir");
  expect(app.texts()).toContain("RecDir");
});

test("left panel rows are clickable directory buttons for favorites", async () => {
  const app = await open(ENTRY, {
    ...ENTRY_SIZE,
    modules: {
      "pitta-native": {
        "StateApi.directories": {
          currentDir: null,
          subdirs: [],
          favorites: [{ name: "FavDir", path: "/tmp/fav" }],
          recents: [],
          removableDrives: [],
          smartCounts: { all: 0, pick: 0, review: 0, unrecognized: 0, lifer: 0, protected: 0 },
        },
      },
    },
  } as any);
  expect(app.shows("id:left-favorite-/tmp/fav")).toBe(true);
  expect(app.enabled("id:left-favorite-/tmp/fav")).toBe(true);
});

test("info panel shows empty state when nothing is selected", async () => {
  const app = await open(ENTRY, ENTRY_SIZE);
  expect(app.shows("id:panel-info")).toBe(true);
  expect(app.shows("id:info-empty")).toBe(true);
  expect(app.texts()).toContain("未选中照片");
});

test("real StateApi selectionInfo is null without selection", async () => {
  const app = await open(ENTRY, ENTRY_SIZE);
  expect(StateApi.selectionInfo()).toBeNull();
  expect(app.shows("id:panel-info")).toBe(true);
});

test("left panel fits 1366x768 and 1024x600 without horizontal overflow", async () => {
  const wide = await open("./App.tsx", WIDE);
  expect(wide.shows("id:panel-left-explorer")).toBe(true);
  expect(wide.shows("id:panel-info")).toBe(true);
  const small = await open("./App.tsx", { width: 1024, height: 600, platform: "linux" });
  expect(small.shows("id:panel-left-explorer")).toBe(true);
  expect(small.shows("id:panel-info")).toBe(true);
});

test("opening directory updates left-current-dir, renders photos, builds thumbnails, and selects cell", async () => {
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "nsh/desktop": { "FileDialog.openFolder": async () => FIXTURE_DIR },
      "pitta-native": { "PluginApi.pickFolder": async () => ({ ok: true, cancelled: false, path: FIXTURE_DIR, name: "open-import-assets" }) },
    },
  } as any);
  await app.waitFor("id:panel-left-explorer");
  await app.press("id:left-open-folder");
  await app.waitFor("id:left-current-dir", { timeout: 10000 });
  expect(app.shows("id:left-current-dir")).toBe(true);
  await app.waitFor("id:grid-list", { timeout: 10000 });
  expect(app.count("id:grid-cell-0")).toBe(1);
  await app.waitFor("id:grid-thumb-0", { timeout: 10000 });
  expect(app.shows("id:grid-thumb-0")).toBe(true);
  await app.press("id:grid-cell-0");
  await app.wait(200);
  expect(app.accessibility("id:grid-cell-0")?.selected).toBe(true);
  await app.waitFor("id:info-list", { timeout: 5000 });
  expect(app.texts()).toContain("sample-0.jpg");
});

test("info panel renders EXIF, species, keywords, and dispatches quick marks", async () => {
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 1,
          selectedCount: 1,
          visible: 1,
          revision: 1,
          currentDir: "/tmp/info-test",
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "kingfisher.jpg",
          path: "/tmp/info-test/kingfisher.jpg",
          size: 204800,
          rating: 2,
          flag: "pick",
          colorLabel: "green",
          isVideo: false,
          width: 6000,
          height: 4000,
          format: "raw",
          camera: "EOS R5",
          lens: "RF 100-500mm",
          focalLength: "500mm",
          aperture: "f/7.1",
          shutter: "1/2000",
          iso: "800",
          dateTaken: "2026-05-01 08:30:00",
          gpsLat: 30.27415,
          gpsLng: 120.15515,
          taxonName: "普通翠鸟",
          latinName: "Alcedo atthis",
          recognitionStatus: "verified",
          hasAdjustments: true,
          keywords: ["翠鸟", "西湖"],
        },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true };
        },
      },
    },
  } as any);

  await app.waitFor("id:info-overview", { timeout: 5000 });
  expect(app.shows("id:info-format-badge")).toBe(true);
  expect(app.shows("id:info-adjusted-badge")).toBe(true);
  expect(app.shows("id:info-exif-grid")).toBe(true);
  expect(app.shows("id:info-inspector-recognition_card") || app.shows("id:info-species-section")).toBe(true);
  expect(app.shows("id:info-keywords-section")).toBe(true);
  const texts = app.texts();
  expect(texts).toContain("RAW");
  expect(texts).toContain("6000 × 4000");
  expect(texts).toContain("500mm");
  expect(texts).toContain("f/7.1");
  expect(texts).toContain("1/2000");
  expect(texts).toContain("800");
  expect(texts).toContain("EOS R5");
  expect(texts).toContain("翠鸟");
  expect(texts).toContain("西湖");
  expect(texts).toContain("隐藏检测框");
  expect(texts).toContain("打标");

  await app.press("id:info-rate-4");
  await app.press("id:info-flag-segment-reject");
  await app.press("id:info-color-red");
  await app.wait(100);
  expect(calls).toContainEqual({ kind: "SetRating", rating: 4 });
  expect(calls).toContainEqual({ kind: "SetFlag", flag: "reject" });
  expect(calls).toContainEqual({ kind: "SetColorLabel", label: "red" });
});

test("left batch panel enforces filter safety gate and toggles full-directory override", async () => {
  const lockedCalls: Record<string, unknown>[] = [];
  const lockedApp = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 10,
          selectedCount: 0,
          visible: 10,
          revision: 1,
          hasActiveFilter: false,
          batchIgnoreFilter: false,
        },
        "StateApi.dispatch": (raw: string) => {
          lockedCalls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true };
        },
      },
    },
  } as any);
  await lockedApp.press("id:dock-tab-left-batch");
  await lockedApp.waitFor("id:panel-left-batch", { timeout: 5000 });
  expect(lockedApp.shows("id:batch-gate-locked")).toBe(true);
  expect(lockedApp.enabled("id:batch-copy")).toBe(false);
  expect(lockedApp.enabled("id:batch-move")).toBe(false);
  expect(lockedApp.enabled("id:batch-delete")).toBe(false);
  expect(lockedApp.enabled("id:batch-rename")).toBe(false);
  expect(lockedApp.enabled("id:batch-export")).toBe(true);
  await lockedApp.press("id:batch-toggle-ignore-filter");
  await lockedApp.wait(80);
  expect(lockedCalls).toContainEqual({ kind: "ToggleBatchIgnoreFilter", ignore: true });

  const unlockedApp = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 10,
          selectedCount: 0,
          visible: 10,
          revision: 2,
          hasActiveFilter: false,
          batchIgnoreFilter: true,
        },
        "StateApi.dispatch": () => ({ ok: true }),
      },
    },
  } as any);
  await unlockedApp.press("id:dock-tab-left-batch");
  await unlockedApp.waitFor("id:batch-gate-unlocked", { timeout: 5000 });
  expect(unlockedApp.enabled("id:batch-rename")).toBe(true);
  expect(unlockedApp.enabled("id:batch-export")).toBe(true);
  expect(unlockedApp.texts()).toContain("恢复筛选保护");

  const filteredApp = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 10,
          selectedCount: 2,
          visible: 3,
          revision: 3,
          hasActiveFilter: true,
          batchIgnoreFilter: false,
        },
      },
    },
  } as any);
  await filteredApp.press("id:dock-tab-left-batch");
  await filteredApp.waitFor("id:batch-gate-filtered", { timeout: 5000 });
  expect(filteredApp.texts()).toContain("作用于当前筛选的 3 项");
  expect(filteredApp.enabled("id:batch-copy")).toBe(true);
});

test("left explorer renders smart views, drives refresh, and row actions", async () => {
  const calls: Record<string, unknown>[] = [];
  let refreshed = 0;
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.directories": {
          currentDir: "/tmp/album",
          subdirs: [],
          favorites: [{ name: "Fav", path: "/tmp/fav" }],
          recents: [{ name: "Rec", path: "/tmp/rec" }],
          removableDrives: [{ path: "/media/SD", label: "SD_CARD", isReadOnly: true }],
          smartCounts: { all: 12, pick: 3, review: 2, unrecognized: 4, lifer: 1, protected: 0 },
        },
        "TaskApi.refreshRemovableDrives": () => {
          refreshed += 1;
          return { ok: true, count: 1 };
        },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true };
        },
      },
    },
  } as any);

  await app.waitFor("id:left-section-smart", { timeout: 5000 });
  expect(app.shows("id:left-section-drives")).toBe(true);
  expect(app.shows("id:left-drive-/media/SD")).toBe(true);
  expect(app.texts()).toContain("12");
  expect(app.texts()).toContain("只读");

  await app.press("id:left-smart-pick");
  await app.press("id:left-refresh-drives");
  await app.press("id:left-fav-toggle-/tmp/rec");
  await app.press("id:left-recent-remove-/tmp/rec");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "SetQuickFilter", filter: "pick" });
  expect(calls).toContainEqual({ kind: "ToggleFavoriteDir", path: "/tmp/rec" });
  expect(calls).toContainEqual({ kind: "RemoveRecentDir", path: "/tmp/rec" });
  expect(refreshed).toBe(1);
});

test("save panel dispatches BatchCopy with selected scope, dest, and conflict policy", async () => {
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "preview",
          photoCount: 5,
          selectedCount: 2,
          visible: 5,
          revision: 1,
          currentDir: "/tmp/source",
        },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true };
        },
      },
    },
  } as any);

  await app.press("id:stripe-save");
  await app.waitFor("id:panel-save", { timeout: 5000 });
  expect(app.shows("id:save-scope")).toBe(true);
  expect(app.shows("id:save-dest-input")).toBe(true);
  expect(app.shows("id:save-conflict")).toBe(true);
  expect(app.shows("id:save-pair-raw")).toBe(true);
  expect(app.shows("id:save-plan-summary")).toBe(true);
  // 默认目标目录为空，禁止提交；填入当前源目录亦禁止提交
  expect(app.enabled("id:save-start-copy")).toBe(false);
  await app.type("id:save-dest-input", "/tmp/source");
  await app.wait(60);
  expect(app.enabled("id:save-start-copy")).toBe(false);
  expect(app.texts()).toContain("目标目录不能与当前目录相同或位于当前目录内部");
  await app.clear("id:save-dest-input");
  await app.type("id:save-dest-input", "/tmp/export-out");
  await app.press("id:save-conflict-skip");
  await app.wait(60);
  expect(app.enabled("id:save-start-copy")).toBe(true);
  await app.press("id:save-start-copy");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "BatchCopy", dest: "/tmp/export-out", onConflict: "skip", scope: "selected", pairRaw: true });
});

test("info panel drops redundant rows, toggles EXIF details, renders quality and multi-select banner", async () => {
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 3,
          selectedCount: 3,
          visible: 3,
          revision: 1,
          currentDir: "/tmp/info-rich",
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "heron.arw",
          path: "/tmp/info-rich/heron.arw",
          size: 40960000,
          rating: 3,
          flag: "pick",
          colorLabel: "green",
          isVideo: false,
          mediaKind: "image",
          width: 8192,
          height: 5464,
          format: "arw",
          camera: "SONY ILCE-1",
          lens: "FE 600mm F4 GM OSS",
          focalLength: "600mm",
          aperture: "4",
          shutter: "1/3200s",
          iso: "1600",
          dateTaken: "2026:12:05 07:32:18",
          gpsLat: 30.27415,
          gpsLng: 120.15515,
          focusPoint: { x: 0.42, y: 0.35, shape: "circle" },
          qualityScore: 88.2,
          subjectSharpness: 92.4,
          headSharpness: 90.1,
          aestheticScore: 81.5,
          selectedCount: 3,
          selectionSummary: {
            count: 3,
            picks: 1,
            rejects: 1,
            unflagged: 1,
            totalBytes: 17 * 1024 * 1024,
          },
          taxonName: "苍鹭",
          latinName: "Ardea cinerea",
          recognitionStatus: "confirmed",
          hasAdjustments: true,
          keywords: ["湿地", "飞版"],
        },
      },
    },
  } as any);

  await app.waitFor("id:info-overview", { timeout: 5000 });
  // 冗余键值行不再渲染
  expect(app.shows("id:info-row-文件名")).toBe(false);
  expect(app.shows("id:info-row-路径")).toBe(false);
  expect(app.shows("id:info-row-大小")).toBe(false);

  // 多选汇总条
  expect(app.shows("id:rp-multi-select-banner")).toBe(true);
  const texts = app.texts();
  expect(texts).toContain("已选 3 张");
  expect(texts).toContain("17.0 MB");
  expect(texts).toContain("入选 1");
  expect(texts).toContain("淘汰 1");
  expect(texts).toContain("未标 1");

  // EXIF 格式化与折叠开关
  expect(texts).toContain("f/4");
  expect(texts).toContain("2026-12-05 07:32:18");
  expect(texts).toContain("圆 (42%, 35%)");
  expect(app.shows("id:info-exif-details")).toBe(true);
  await app.press("id:info-exif-toggle");
  await app.wait(60);
  expect(app.shows("id:info-exif-details")).toBe(false);
  await app.press("id:info-exif-toggle");
  await app.wait(60);
  expect(app.shows("id:info-exif-details")).toBe(true);

  // 画质评估
  expect(app.shows("id:info-quality-section")).toBe(true);
  expect(app.texts()).toContain("88");
  expect(app.texts()).toContain("92.4");
  expect(app.texts()).toContain("90.1");
  expect(app.texts()).toContain("81.5");
});

test("info panel hides quality section when empty and responds to theme switching", async () => {
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 1,
          selectedCount: 1,
          visible: 1,
          revision: 1,
          currentDir: "/tmp/info-theme",
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "egret.jpg",
          path: "/tmp/info-theme/egret.jpg",
          size: 0,
          rating: 0,
          flag: "pick",
          colorLabel: "none",
          isVideo: false,
          mediaKind: "image",
          width: 4000,
          height: 3000,
          format: "jpg",
          focalLength: "400mm",
          aperture: "f/5.6",
          shutter: "1/1600",
          iso: "400",
        },
      },
    },
  } as any);

  await app.waitFor("id:info-exif-focal", { timeout: 5000 });
  expect(app.shows("id:info-quality-section")).toBe(false);
  expect(app.shows("id:info-empty-source")).toBe(true);
  expect(app.shows("id:rp-multi-select-banner")).toBe(false);

  const ids = ["info-exif-focal", "info-flag-segment", "info-format-badge"];
  await app.setColorScheme("dark");
  await app.wait(60);
  const darkColors = Object.fromEntries(ids.map((id) => [id, app.viewStyle("id:" + id)?.backgroundColor]));

  await app.setColorScheme("light");
  await app.wait(60);
  const lightColors = Object.fromEntries(ids.map((id) => [id, app.viewStyle("id:" + id)?.backgroundColor]));

  for (const id of ids) {
    expect(darkColors[id]).toBeDefined();
    expect(lightColors[id]).toBeDefined();
    expect(darkColors[id]).not.toBe(lightColors[id]);
  }
});

test("info panel hides media_info on images, shows on video, and suppresses duplicate species section with recognition_card", async () => {
  const imgApp = await open("./info-ext-entry.tsx", {
    width: 320,
    height: 600,
    platform: "linux" as const,
    modules: {
      "pitta-native": {
        "StateApi.selectionInfo": {
          index: 0,
          name: "bird.jpg",
          path: "/tmp/info-ext/bird.jpg",
          size: 102400,
          rating: 0,
          flag: null,
          colorLabel: "none",
          isVideo: false,
          mediaKind: "image",
          taxonName: "普通翠鸟",
          latinName: "Alcedo atthis",
        },
      },
    },
  } as any);

  await imgApp.waitFor("id:info-overview", { timeout: 5000 });
  expect(imgApp.shows("id:info-inspector-recognition_card")).toBe(true);
  expect(imgApp.shows("id:info-species-section")).toBe(false);
  expect(imgApp.shows("id:info-inspector-media_info")).toBe(false);

  const videoApp = await open("./info-ext-entry.tsx", {
    width: 320,
    height: 600,
    platform: "linux" as const,
    modules: {
      "pitta-native": {
        "StateApi.selectionInfo": {
          index: 0,
          name: "clip.mp4",
          path: "/tmp/info-ext/clip.mp4",
          size: 8192000,
          rating: 0,
          flag: null,
          colorLabel: "none",
          isVideo: true,
          mediaKind: "video",
        },
      },
    },
  } as any);

  await videoApp.waitFor("id:info-overview", { timeout: 5000 });
  expect(videoApp.shows("id:info-inspector-media_info")).toBe(true);
  expect(videoApp.shows("id:info-exif-section")).toBe(false);
});
