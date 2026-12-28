// 全平台兼容性单元测试：跨平台路径工具（Windows 盘符/反斜杠/UNC/扩展前缀/file:// URI/中文空格）、
// 平台快捷键格式化，以及快速识图在 Windows 剪贴板（截图位图 + 资源管理器 CF_HDROP 文件路径）与选图链路。
import { expect, open, test } from "nsh/test";
import {
  baseNameOf,
  dirNameOf,
  fileUriToPath,
  isAbsolutePath,
  isDestSameOrInside,
  isImageFilePath,
  normalizePathForCompare,
  pathsEqual,
  pickedFolderPath,
  stripExtendedWindowsPrefix,
  stripTrailingSeparators,
} from "./src/shell/pathUtils";
import { formatShortcutForPlatform, primaryModifierLabel } from "./src/shell/platform";
import { validateFileName } from "./src/shell/dialogs/common";
import { toNshKeystroke } from "./src/shell/keymap/dispatcher";

const WIN_WIDE = { width: 1366, height: 768, platform: "windows" as const };
const TINY_PNG =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

type App = Awaited<ReturnType<typeof open>>;

function hasText(app: App, needle: string): boolean {
  return app.texts().some((t: string) => t.includes(needle));
}

test("baseNameOf and dirNameOf handle Windows drive, UNC, extended prefix, Chinese and spaces", () => {
  expect(baseNameOf("C:\\Users\\鸟类摄影\\普通翠鸟 01.jpg")).toBe("普通翠鸟 01.jpg");
  expect(baseNameOf("C:\\Users\\鸟类摄影\\")).toBe("鸟类摄影");
  expect(baseNameOf("C:\\")).toBe("C:\\");
  expect(baseNameOf("C:/Photos/2026/a.rw2")).toBe("a.rw2");
  expect(baseNameOf("\\\\nas\\birds\\2026\\白鹭.ARW")).toBe("白鹭.ARW");
  expect(baseNameOf("\\\\nas\\birds\\")).toBe("\\\\nas\\birds");
  expect(baseNameOf("\\\\?\\C:\\Users\\me\\bird.jpg")).toBe("bird.jpg");
  expect(baseNameOf("/home/user/photos/crane.jpg")).toBe("crane.jpg");
  expect(baseNameOf("/")).toBe("/");

  expect(dirNameOf("C:\\Users\\鸟类摄影\\普通翠鸟 01.jpg")).toBe("C:\\Users\\鸟类摄影");
  expect(dirNameOf("C:\\bird.jpg")).toBe("C:\\");
  expect(dirNameOf("C:/bird.jpg")).toBe("C:/");
  expect(dirNameOf("\\\\nas\\birds\\2026\\白鹭.ARW")).toBe("\\\\nas\\birds\\2026");
  expect(dirNameOf("\\\\nas\\birds\\白鹭.ARW")).toBe("\\\\nas\\birds");
  expect(dirNameOf("/tmp/a/b.jpg")).toBe("/tmp/a");
  expect(dirNameOf("/b.jpg")).toBe("/");
  expect(dirNameOf("plain.jpg")).toBeNull();
});

test("stripTrailingSeparators and stripExtendedWindowsPrefix preserve roots", () => {
  expect(stripTrailingSeparators("/")).toBe("/");
  expect(stripTrailingSeparators("///")).toBe("/");
  expect(stripTrailingSeparators("C:\\")).toBe("C:\\");
  expect(stripTrailingSeparators("C:\\\\\\")).toBe("C:\\");
  expect(stripTrailingSeparators("C:/")).toBe("C:/");
  expect(stripTrailingSeparators("C:\\Photos\\2026\\")).toBe("C:\\Photos\\2026");
  expect(stripTrailingSeparators("\\\\nas\\share\\")).toBe("\\\\nas\\share");

  expect(stripExtendedWindowsPrefix("\\\\?\\C:\\Photos\\a.jpg")).toBe("C:\\Photos\\a.jpg");
  expect(stripExtendedWindowsPrefix("\\\\?\\UNC\\nas\\share\\a.jpg")).toBe("\\\\nas\\share\\a.jpg");
  expect(isAbsolutePath("C:\\Photos")).toBe(true);
  expect(isAbsolutePath("\\\\nas\\share\\a")).toBe(true);
  expect(isAbsolutePath("/photos")).toBe(true);
  expect(isAbsolutePath("relative\\path")).toBe(false);
});

test("normalizePathForCompare, pathsEqual and isDestSameOrInside support Windows case-insensitivity and roots", () => {
  expect(normalizePathForCompare("C:\\Photos\\2026\\")).toBe("C:/Photos/2026");
  expect(normalizePathForCompare("C:\\")).toBe("C:/");
  expect(normalizePathForCompare("\\\\nas\\share\\sub\\")).toBe("//nas/share/sub");

  expect(pathsEqual("C:\\Photos\\Trip\\", "c:/photos/trip")).toBe(true);
  expect(pathsEqual("\\\\?\\C:\\Photos", "C:\\Photos\\")).toBe(true);
  expect(pathsEqual("\\\\NAS\\Share\\A", "//nas/share/a/")).toBe(true);

  expect(isDestSameOrInside("C:\\", "C:\\Photos")).toBe(true);
  expect(isDestSameOrInside("C:\\Photos", "c:\\photos\\sub")).toBe(true);
  expect(isDestSameOrInside("C:\\Photos", "C:\\Photos2")).toBe(false);
  expect(isDestSameOrInside("\\\\nas\\share", "\\\\NAS\\SHARE\\2026")).toBe(true);
  expect(isDestSameOrInside("/Photos", "/photos")).toBe(false);
  expect(isDestSameOrInside("/Photos", "/Photos/Sub")).toBe(true);
});

test("fileUriToPath decodes Windows file:///, UNC, quoted paths, Chinese and stray percent signs", () => {
  expect(fileUriToPath("file:///C:/Users/%E9%B8%9F%E7%B1%BB/%E7%BF%A0%E9%B8%9F%2001.jpg")).toBe(
    "C:\\Users\\鸟类\\翠鸟 01.jpg",
  );
  expect(fileUriToPath("file:///C:/Photos/bird%20100%.jpg")).toBe("C:\\Photos\\bird 100%.jpg");
  expect(fileUriToPath("file://localhost/D:/Photos/a.jpg")).toBe("D:\\Photos\\a.jpg");
  expect(fileUriToPath("file://nas/share/2026/%E7%99%BD%E9%B9%AD.rw2")).toBe("\\\\nas\\share\\2026\\白鹭.rw2");
  expect(fileUriToPath("file://///nas/share/a.jpg")).toBe("\\\\nas\\share\\a.jpg");
  expect(fileUriToPath("file:///home/user/%E9%B8%9F%201.jpg")).toBe("/home/user/鸟 1.jpg");
  expect(fileUriToPath('"C:\\Users\\me\\普通翠鸟.jpg"')).toBe("C:\\Users\\me\\普通翠鸟.jpg");
  expect(fileUriToPath("\\\\?\\C:\\Users\\me\\a.jpg")).toBe("C:\\Users\\me\\a.jpg");
  expect(fileUriToPath("relative/photo.jpg")).toBeNull();
});

test("pickedFolderPath derives folder on Windows backslash, root, UNC and POSIX", () => {
  expect(pickedFolderPath([{ relativePath: "C:\\Photos\\2026\\IMG_001.JPG", name: "IMG_001.JPG" }])).toBe(
    "C:\\Photos\\2026",
  );
  expect(pickedFolderPath([{ relativePath: "C:\\IMG_001.JPG", name: "IMG_001.JPG" }])).toBe("C:\\");
  expect(pickedFolderPath([{ path: "D:\\鸟类 2026\\DSC001.ARW", name: "DSC001.ARW" }])).toBe("D:\\鸟类 2026");
  expect(pickedFolderPath([{ relativePath: "\\\\nas\\share\\IMG_001.JPG", name: "IMG_001.JPG" }])).toBe(
    "\\\\nas\\share",
  );
  expect(pickedFolderPath([{ relativePath: "/photos/trip/a.jpg", name: "a.jpg" }])).toBe("/photos/trip");
  expect(pickedFolderPath([{ name: "plain.jpg" }])).toBeNull();
});

test("validateFileName rejects Windows reserved names and illegal chars while allowing Chinese names", () => {
  expect(validateFileName("普通翠鸟 01.jpg").ok).toBe(true);
  expect(validateFileName("CON").ok).toBe(false);
  expect(validateFileName("nul.jpg").ok).toBe(false);
  expect(validateFileName("COM1.png").ok).toBe(false);
  expect(validateFileName("bad:name.jpg").ok).toBe(false);
  expect(validateFileName("trailing.").ok).toBe(false);
  expect(isImageFilePath("C:\\Photos\\bird.ARW")).toBe(true);
  expect(isImageFilePath("C:\\Photos\\notes.txt")).toBe(false);
});

test("platform shortcut formatting adapts Ctrl vs Cmd and dispatcher accepts mod/cmd aliases", () => {
  expect(primaryModifierLabel("windows")).toBe("Ctrl");
  expect(primaryModifierLabel("linux")).toBe("Ctrl");
  expect(primaryModifierLabel("macos")).toBe("Cmd");
  expect(formatShortcutForPlatform("Ctrl+Shift+Q / Ctrl+V", "windows")).toBe("Ctrl+Shift+Q / Ctrl+V");
  expect(formatShortcutForPlatform("Ctrl+Shift+Q / Ctrl+V", "macos")).toBe("Cmd+Shift+Q / Cmd+V");
  expect(toNshKeystroke("mod+k")).toBe("ctrl+k");
  expect(toNshKeystroke("cmd+v")).toBe("ctrl+v");
});

test("QuickIdentify handles Windows CF_HDROP pasted file path with preview and clean display name", async () => {
  const requests: Record<string, unknown>[] = [];
  const winPath = "C:\\Users\\观鸟\\普通翠鸟 01.jpg";
  const modules = {
    "pitta-native": {
      "StateApi.shell": {
        viewMode: "grid",
        photoCount: 0,
        selectedCount: 0,
        visible: 0,
        revision: 1,
        activeDialog: {
          kind: "pluginModal",
          pluginId: "com.pitta.ext.recognition-workbench",
          slotId: "quick_identify",
        },
      },
      "ClipboardApi.readImage": {
        ok: true,
        empty: false,
        path: winPath,
      },
      "PluginApi.quickIdentifyAsync": async (reqJson: string) => {
        const req = JSON.parse(reqJson) as Record<string, unknown>;
        requests.push(req);
        if (req.previewOnly === true) {
          return {
            ok: true,
            status: "preview",
            imageDataUri: TINY_PNG,
            displayName: "普通翠鸟 01.jpg",
            sourcePath: winPath,
            width: 640,
            height: 480,
          };
        }
        return {
          ok: true,
          status: "ok",
          message: "识别结果：普通翠鸟",
          taxonName: "普通翠鸟",
          latinName: "Alcedo atthis",
          confidence: 94.2,
          imageDataUri: TINY_PNG,
          annotatedDataUri: TINY_PNG,
          displayName: "普通翠鸟 01.jpg",
          sourcePath: winPath,
          width: 640,
          height: 480,
          subjects: [
            {
              index: 0,
              displayName: "普通翠鸟",
              latinName: "Alcedo atthis",
              confidence: 94.2,
              bbox: [0.1, 0.1, 0.8, 0.8],
              candidates: [{ cnName: "普通翠鸟", latinName: "Alcedo atthis", confidence: 94.2 }],
            },
          ],
          candidates: [{ cnName: "普通翠鸟", latinName: "Alcedo atthis", confidence: 94.2 }],
        };
      },
    },
  };

  const app = await open("./App.tsx", { ...WIN_WIDE, modules } as any);
  await app.waitFor("id:quick-identify-paste", { timeout: 5000 });
  // 检查弹窗空态文案不包含 Linux / Wayland / X11 / GTK 等平台无关底层词
  const allInitial = app.texts().join(" ");
  expect(/Wayland|X11|Linux|GTK|kdialog|zenity/i.test(allInitial)).toBe(false);

  await app.press("id:quick-identify-paste");
  await app.waitFor("id:quick-identify-primary-card", { timeout: 5000 });
  expect(app.shows("id:quick-identify-image")).toBe(true);
  expect(hasText(app, "普通翠鸟 01.jpg")).toBe(true);
  expect(hasText(app, "Alcedo atthis")).toBe(true);
  expect(hasText(app, "94.2%")).toBe(true);
  // 同时触发了 previewOnly 预览请求与正式识别请求，且均传入 Windows 路径
  expect(requests.some((r) => r.previewOnly === true && r.path === winPath)).toBe(true);
  expect(requests.some((r) => r.previewOnly !== true && r.path === winPath)).toBe(true);
});

test("QuickIdentify handles Windows native file picker path cleanly", async () => {
  const winRawPath = "D:\\观鸟素材\\丹顶鹤 02.ARW";
  const modules = {
    "pitta-native": {
      "StateApi.shell": {
        viewMode: "grid",
        photoCount: 0,
        selectedCount: 0,
        visible: 0,
        revision: 1,
        activeDialog: {
          kind: "pluginModal",
          pluginId: "com.pitta.ext.recognition-workbench",
          slotId: "quick_identify",
        },
      },
      "PluginApi.pickImageFile": async () => ({
        ok: true,
        cancelled: false,
        path: winRawPath,
      }),
      "PluginApi.quickIdentifyAsync": async (reqJson: string) => {
        const req = JSON.parse(reqJson) as Record<string, unknown>;
        return {
          ok: true,
          status: req.previewOnly ? "preview" : "ok",
          taxonName: "丹顶鹤",
          latinName: "Grus japonensis",
          confidence: 91.5,
          imageDataUri: TINY_PNG,
          annotatedDataUri: TINY_PNG,
          displayName: "丹顶鹤 02.ARW",
          sourcePath: winRawPath,
          width: 1200,
          height: 800,
          subjects: [
            {
              index: 0,
              displayName: "丹顶鹤",
              latinName: "Grus japonensis",
              confidence: 91.5,
              bbox: [0.2, 0.2, 0.7, 0.8],
              candidates: [{ cnName: "丹顶鹤", latinName: "Grus japonensis", confidence: 91.5 }],
            },
          ],
        };
      },
    },
  };

  const app = await open("./App.tsx", { ...WIN_WIDE, modules } as any);
  await app.waitFor("id:quick-identify-pick", { timeout: 5000 });
  await app.press("id:quick-identify-pick");
  await app.waitFor("id:quick-identify-primary-card", { timeout: 5000 });
  expect(hasText(app, "丹顶鹤 02.ARW")).toBe(true);
  expect(hasText(app, "Grus japonensis")).toBe(true);
});

test("QuickIdentify hides internal plugin/slot labels and shows error message only once", async () => {
  const errMsg = "未检测到已启用的识别模型插件，请先在插件中心启用识别插件";
  const modules = {
    "pitta-native": {
      "StateApi.shell": {
        viewMode: "grid",
        photoCount: 0,
        selectedCount: 0,
        visible: 0,
        revision: 1,
        activeDialog: {
          kind: "pluginModal",
          pluginId: "com.pitta.ext.recognition-workbench",
          slotId: "quick_identify",
        },
      },
      "PluginApi.quickIdentifyAsync": async () => ({
        ok: true,
        status: "no_model",
        message: errMsg,
        candidates: [],
        subjects: [],
      }),
    },
  };

  const app = await open("./App.tsx", { ...WIN_WIDE, modules } as any);
  await app.waitFor("id:quick-identify-run", { timeout: 5000 });
  await app.press("id:quick-identify-run");
  await app.waitFor("id:quick-identify-error-card", { timeout: 5000 });
  const texts = app.texts();
  // 不暴露内部插件 ID 或槽位标识
  expect(texts.some((t: string) => t.includes("com.pitta.ext."))).toBe(false);
  expect(texts.some((t: string) => t.includes("quick_identify"))).toBe(false);
  expect(texts.some((t: string) => t.includes("槽位"))).toBe(false);
  // 同一条错误文案只出现一次（绝不在结果卡/图片下方/底栏重复三遍）
  const occurrences = texts.filter((t: string) => t.includes(errMsg)).length;
  expect(occurrences).toBe(1);
  expect(app.shows("id:quick-identify-status")).toBe(false);
});

test("LeftExplorer and ImportDialog prefer native PluginApi.pickFolder on Windows without calling FileDialog.openFolder", async () => {
  let nativeCalls = 0;
  let fallbackCalls = 0;
  const openedDirs: string[] = [];
  const winFolder = "E:\\观鸟照片\\2026 春季";

  const app = await open("./App.tsx", {
    ...WIN_WIDE,
    modules: {
      "nsh/desktop": {
        "FileDialog.openFolder": async () => {
          fallbackCalls += 1;
          return null;
        },
      },
      "pitta-native": {
        "PluginApi.pickFolder": async () => {
          nativeCalls += 1;
          return { ok: true, cancelled: false, path: winFolder, name: "2026 春季" };
        },
        "TaskApi.openDirectory": (raw: string) => {
          openedDirs.push(raw);
          return { ok: true, generation: 1 };
        },
        "TaskApi.buildThumbnails": () => ({ ok: true }),
      },
    },
  } as any);

  await app.waitFor("id:left-open-folder", { timeout: 5000 });
  await app.press("id:left-open-folder");
  await app.wait(150);
  expect(nativeCalls).toBe(1);
  expect(fallbackCalls).toBe(0);
  expect(openedDirs.length).toBe(1);
  expect((JSON.parse(openedDirs[0]) as { path?: string }).path).toBe(winFolder);
});

test("ImportDialog source folder selection uses native PluginApi.pickFolder and respects cancel", async () => {
  let calls = 0;
  let fallbackCalls = 0;
  const winSource = "F:\\DCIM\\100MSDCF";
  const app = await open("./App.tsx", {
    ...WIN_WIDE,
    modules: {
      "nsh/desktop": {
        "FileDialog.openFolder": async () => {
          fallbackCalls += 1;
          return null;
        },
      },
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 0,
          selectedCount: 0,
          visible: 0,
          revision: 1,
          activeDialog: { kind: "import" },
        },
        "PluginApi.pickFolder": async () => {
          calls += 1;
          if (calls === 1) return { ok: true, cancelled: true };
          return { ok: true, cancelled: false, path: winSource, name: "100MSDCF" };
        },
      },
    },
  } as any);

  await app.waitFor("id:import-pick", { timeout: 5000 });
  // 首次取消：不降级触发第二次 FileDialog.openFolder
  await app.press("id:import-pick");
  await app.wait(120);
  expect(calls).toBe(1);
  expect(fallbackCalls).toBe(0);

  // 第二次选择 Windows 路径：填入来源目录
  await app.press("id:import-pick");
  await app.wait(150);
  expect(calls).toBe(2);
  expect(fallbackCalls).toBe(0);
  expect(app.enabled("id:import-open")).toBe(true);
});

test("pickFolderDialog falls back to FileDialog.openFolder when native PluginApi.pickFolder fails", async () => {
  let fallbackCalls = 0;
  const fallbackDir = "D:\\Birding\\FallbackDir";
  const openedDirs: string[] = [];
  const app = await open("./App.tsx", {
    ...WIN_WIDE,
    modules: {
      "nsh/desktop": {
        "FileDialog.openFolder": async () => {
          fallbackCalls += 1;
          return fallbackDir;
        },
      },
      "pitta-native": {
        "PluginApi.pickFolder": async () => ({ ok: false }),
        "TaskApi.openDirectory": (raw: string) => {
          openedDirs.push(raw);
          return { ok: true, generation: 1 };
        },
        "TaskApi.buildThumbnails": () => ({ ok: true }),
      },
    },
  } as any);

  await app.waitFor("id:left-open-folder", { timeout: 5000 });
  await app.press("id:left-open-folder");
  await app.wait(150);
  expect(fallbackCalls).toBe(1);
  expect(openedDirs.length).toBe(1);
  expect((JSON.parse(openedDirs[0]) as { path?: string }).path).toBe(fallbackDir);
});
