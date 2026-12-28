// 冒烟移植：import_smoke.rs + export_smoke.rs
// 覆盖 Ctrl+E / 导入对话框打开、校验、导出范围（selected/filtered/all）、格式（jpeg/png/tiff/original）、质量 1..100、长边 64..16384、非法路径/模板拦截与真实 ImportFolder/ExportFolder 载荷派发。
import { expect, open, test } from "nsh/test";
import { StateApi } from "pitta-native";
import { validateFileName, validatePath, validateTemplate } from "./src/shell/dialogs/common";
import { normalizeImportSubdirRule } from "./src/shell/dialogs/api";
import {
  exportScopeCount,
  parseLongEdge,
  parseQuality,
  validateExport,
} from "./src/shell/dialogs/ExportDialog";
import { validateImport } from "./src/shell/dialogs/ImportDialog";
import { normalizeDirectories } from "./src/shell/panels/LeftExplorerPanel";
import {
  clearImportGridSelection,
  closeImportGridPreview,
  invertImportGridSelection,
  patchImportGridThumbs,
  selectAllImportGrid,
  setImportGridItems,
  setImportVisiblePathsFilter,
  shellUi,
  toggleImportGridSelectionAt,
} from "./src/shell/state";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
type Call = Record<string, unknown>;

function makeDialogMock(
  dialog: { kind: string },
  opts?: { photoCount?: number; selectedCount?: number; visible?: number },
) {
  const calls: Call[] = [];
  const shellValue = {
    viewMode: "grid",
    photoCount: opts?.photoCount ?? 5,
    selectedCount: opts?.selectedCount ?? 2,
    visible: opts?.visible ?? 4,
    revision: 1,
    activeDialog: dialog,
    settings: { theme: "dark", density: "comfortable", filterGuard: "lock" },
  };
  return {
    calls,
    modules: {
      "pitta-native": {
        "StateApi.shell": shellValue,
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Call);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  };
}

test("validation helpers enforce quality 1..100, longEdge 64..16384, path and template rules", () => {
  expect(parseQuality("1")).toBe(1);
  expect(parseQuality("90")).toBe(90);
  expect(parseQuality("100")).toBe(100);
  expect(parseQuality("0")).toBeNull();
  expect(parseQuality("101")).toBeNull();
  expect(parseQuality("abc")).toBeNull();

  expect(parseLongEdge("")).toBeNull();
  expect(parseLongEdge("64")).toBe(64);
  expect(parseLongEdge("2048")).toBe(2048);
  expect(parseLongEdge("16384")).toBe(16384);
  expect(parseLongEdge("63")).toBe("invalid");
  expect(parseLongEdge("16385")).toBe("invalid");
  expect(parseLongEdge("wide")).toBe("invalid");

  expect(validatePath("   ").ok).toBe(false);
  expect(validatePath("/tmp/out").ok).toBe(true);
  expect(validateTemplate("{bogus}", true).ok).toBe(false);
  expect(validateTemplate("{name", true).ok).toBe(false);
  expect(validateTemplate("name}", true).ok).toBe(false);
  expect(validateTemplate("{date}_{name}_{seq:3}", true).ok).toBe(true);
  expect(validateFileName("bad/name").ok).toBe(false);
  expect(validateFileName("..").ok).toBe(false);
  expect(validateFileName("   ").ok).toBe(false);

  expect(validateExport("", "90", "", "{name}").ok).toBe(false);
  expect(validateExport("/tmp/out", "0", "", "{name}").ok).toBe(false);
  expect(validateExport("/tmp/out", "101", "", "{name}").ok).toBe(false);
  expect(validateExport("/tmp/out", "90", "32", "{name}").ok).toBe(false);
  expect(validateExport("/tmp/out", "90", "20000", "{name}").ok).toBe(false);
  expect(validateExport("/tmp/out", "90", "", "{bogus}").ok).toBe(false);
  expect(validateExport("/tmp/out", "90", "1200", "{name}_{seq:3}").ok).toBe(true);

  expect(validateImport("", "{name}", true).ok).toBe(false);
  expect(validateImport("/tmp/in", "{bogus}", true).ok).toBe(false);
  expect(validateImport("/tmp/in", "{date}_{name}_{seq:3}", true).ok).toBe(true);

  const snap = { total: 10, selected: 2, visible: 6, hasActiveFilter: true };
  expect(exportScopeCount("selected", snap)).toBe(2);
  expect(exportScopeCount("filtered", snap)).toBe(6);
  expect(exportScopeCount("all", snap)).toBe(10);
});

test("Ctrl+E opens export dialog and Esc closes it; header button opens import dialog", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+e");
  await app.waitFor("id:export-dialog", { timeout: 5000 });
  await app.keyboard.press("escape");
  await app.waitFor("id:export-dialog", { state: "gone", timeout: 5000 });

  await app.press("id:menu-file");
  await app.waitFor("id:menu-file-popover", { timeout: 3000 });
  await app.press("id:header-import");
  await app.waitFor("id:import-dialog", { timeout: 5000 });
  await app.press("id:import-dialog-cancel");
  await app.waitFor("id:import-dialog", { state: "gone", timeout: 5000 });
});

test("export dialog supports scopes selected/filtered/all, formats jpeg/png/tiff/original and rejects bad inputs", async () => {
  const mock = makeDialogMock({ kind: "export" }, { photoCount: 10, selectedCount: 2, visible: 6 });
  const app = await open("./App.tsx", { ...WIDE, modules: mock.modules } as any);
  await app.waitFor("id:export-dialog", { timeout: 5000 });

  // Scope counts
  expect(app.texts()).toContain("将导出 2 张");
  await app.press("id:export-scope-filtered");
  await app.waitFor("text:将导出 6 张");
  await app.press("id:export-scope-all");
  await app.waitFor("text:将导出 10 张");
  await app.press("id:export-scope-selected");
  await app.waitFor("text:将导出 2 张");

  // All 4 format chips exist
  for (const fmt of ["jpeg", "png", "tiff", "original"]) {
    expect(app.shows("id:export-format-" + fmt)).toBe(true);
  }

  // Empty dest keeps submit disabled
  expect(app.enabled("id:export-submit")).toBe(false);
  await app.type("id:export-dest", "/tmp/pitta_export_smoke");

  // Quality out of range rejected
  await app.clear("id:export-quality");
  await app.type("id:export-quality", "0");
  await app.wait(80);
  expect(app.enabled("id:export-submit")).toBe(false);
  await app.clear("id:export-quality");
  await app.type("id:export-quality", "95");

  // LongEdge out of range rejected
  await app.type("id:export-long-edge", "32");
  await app.wait(80);
  expect(app.enabled("id:export-submit")).toBe(false);
  await app.clear("id:export-long-edge");
  await app.type("id:export-long-edge", "1200");

  // Invalid template rejected
  await app.clear("id:export-template");
  await app.type("id:export-template", "{bad}");
  await app.wait(80);
  expect(app.enabled("id:export-submit")).toBe(false);
  await app.clear("id:export-template");
  await app.type("id:export-template", "{name}_{seq:3}");

  // Select filtered + png and submit
  await app.press("id:export-scope-filtered");
  await app.press("id:export-format-png");
  await app.wait(80);
  expect(app.enabled("id:export-submit")).toBe(true);
  await app.press("id:export-submit");
  await app.wait(80);

  expect(mock.calls).toContainEqual({
    kind: "ExportFolder",
    dest: "/tmp/pitta_export_smoke",
    scope: "filtered",
    format: "png",
    quality: 95,
    longEdge: 1200,
    template: "{name}_{seq:3}",
  });
});

test("export dialog dispatches original format with null longEdge", async () => {
  const mock = makeDialogMock({ kind: "export" }, { photoCount: 5, selectedCount: 1, visible: 5 });
  const app = await open("./App.tsx", { ...WIDE, modules: mock.modules } as any);
  await app.waitFor("id:export-dialog", { timeout: 5000 });
  await app.type("id:export-dest", "/tmp/pitta_export_orig");
  await app.press("id:export-scope-all");
  await app.press("id:export-format-original");
  await app.wait(80);
  await app.press("id:export-submit");
  await app.wait(80);

  expect(mock.calls).toContainEqual({
    kind: "ExportFolder",
    dest: "/tmp/pitta_export_orig",
    scope: "all",
    format: "original",
    quality: 90,
    longEdge: null,
    template: "{name}",
  });
});

test("import dialog validates source/template and dispatches exact ImportFolder payload", async () => {
  const mock = makeDialogMock({ kind: "import" });
  const app = await open("./App.tsx", { ...WIDE, modules: mock.modules } as any);
  await app.waitFor("id:import-dialog", { timeout: 5000 });

  expect(app.enabled("id:import-submit")).toBe(false);
  await app.type("id:import-source", "/tmp/pitta_import_smoke");
  await app.clear("id:import-template");
  await app.type("id:import-template", "{bogus}");
  await app.wait(80);
  expect(app.enabled("id:import-submit")).toBe(false);

  await app.clear("id:import-template");
  await app.type("id:import-template", "trip_{seq:3}_{name}");
  await app.type("id:import-dest", "/tmp/pitta_import_dest");
  await app.press("id:import-conflict-skip");
  await app.press("id:import-recursive");
  await app.wait(80);
  expect(app.enabled("id:import-submit")).toBe(true);
  await app.press("id:import-submit");
  await app.wait(80);

  expect(mock.calls).toContainEqual({
    kind: "ImportFolder",
    source: "/tmp/pitta_import_smoke",
    dest: "/tmp/pitta_import_dest",
    template: "trip_{seq:3}_{name}",
    onConflict: "skip",
    recursive: false,
  });
});

test("import dialog preview grid responds to Ctrl+I invert and Ctrl+Enter submit via context stack", async () => {
  const calls: Call[] = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 2,
          selectedCount: 0,
          visible: 2,
          revision: 1,
          currentDir: "/tmp/pitta_import_grid",
          activeDialog: { kind: "import" },
        },
        "StateApi.items": {
          total: 2,
          offset: 0,
          limit: 60,
          items: [
            { index: 0, name: "bird1.jpg", path: "/tmp/pitta_import_grid/bird1.jpg", isVideo: false, thumb: null },
            { index: 1, name: "bird2.jpg", path: "/tmp/pitta_import_grid/bird2.jpg", isVideo: false, thumb: null },
          ],
        },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Call);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);

  await app.waitFor("id:import-dialog", { timeout: 5000 });
  await app.type("id:import-source", "/tmp/pitta_import_grid");
  await app.press("id:import-grid-toggle");
  await app.waitFor("id:import-grid-item-0", { timeout: 5000 });
  await app.press("id:import-grid-item-0");
  await app.waitFor("text:已选 1 / 2 项");
  await app.press("id:import-grid-invert");
  await app.waitFor("text:已选 1 / 2 项");
  // 提交快捷键（ImportSubmit）在 ImportDialog/ImportGrid 上下文中生效
  await app.press("id:import-grid-item-1");
  await app.keyboard.press("mod+enter");
  await app.wait(120);
  expect(calls.some((c) => c.kind === "ImportFolder" && c.source === "/tmp/pitta_import_grid")).toBe(true);
});

test("import grid state supports Shift range selection, filtered visible scope actions, thumb patching, and DCIM normalization", () => {
  expect(normalizeImportSubdirRule("flat")).toBe("none");
  expect(normalizeImportSubdirRule("preserve_source")).toBe("preserve_source");
  expect(normalizeImportSubdirRule("species")).toBe("preserve_source");
  expect(normalizeImportSubdirRule("by_date_flat")).toBe("date");
  expect(normalizeImportSubdirRule("by_date_y_ymd")).toBe("by_date_y_ymd");
  expect(normalizeImportSubdirRule("by_date_ymd")).toBe("year_month");

  expect(validateImport("", "{bogus}", true, { mode: "add", extraDirs: ["/data/birds"] }).ok).toBe(true);
  expect(validateImport("", "{name}", true, { mode: "add", extraDirs: [] }).ok).toBe(false);

  const dirs = normalizeDirectories({
    currentDir: null,
    subdirs: [],
    favorites: [],
    recents: [],
    removableDrives: [{ path: "E:\\", label: "NIKON", isReadOnly: true, dcimPath: "E:\\DCIM", volumeId: "NIKON-01" }],
    smartCounts: {},
  });
  expect(dirs.removableDrives[0].dcimPath).toBe("E:\\DCIM");
  expect(dirs.removableDrives[0].volumeId).toBe("NIKON-01");

  setImportGridItems([
    { path: "/card/0.jpg", name: "0.jpg", thumb: null },
    { path: "/card/1.jpg", name: "1.jpg", thumb: null },
    { path: "/card/2.jpg", name: "2.jpg", thumb: null },
    { path: "/card/3.jpg", name: "3.jpg", thumb: null },
  ], []);

  // 单击 0 再按 Shift 点击 2（当前可见索引 [0, 2, 3]）：仅连选可见项 0 与 2，跳过被过滤隐藏的 1
  toggleImportGridSelectionAt(0);
  toggleImportGridSelectionAt(2, { shift: true, visibleIndices: [0, 2, 3] });
  expect(shellUi.importGrid().selectedPaths).toEqual(["/card/0.jpg", "/card/2.jpg"]);

  // 绑定可见子集过滤后，反选/全选/清空仅作用于可见子集，保留子集外已选项
  toggleImportGridSelectionAt(1);
  expect(shellUi.importGrid().selectedPaths).toEqual(["/card/0.jpg", "/card/2.jpg", "/card/1.jpg"]);
  setImportVisiblePathsFilter(["/card/0.jpg", "/card/2.jpg", "/card/3.jpg"]);
  invertImportGridSelection();
  expect(shellUi.importGrid().selectedPaths).toEqual(["/card/1.jpg", "/card/3.jpg"]);
  selectAllImportGrid();
  expect(new Set(shellUi.importGrid().selectedPaths)).toEqual(
    new Set(["/card/0.jpg", "/card/1.jpg", "/card/2.jpg", "/card/3.jpg"]),
  );
  clearImportGridSelection();
  expect(shellUi.importGrid().selectedPaths).toEqual(["/card/1.jpg"]);

  // 增量回填缩略图自动剥离 Windows 扩展前缀且不丢失当前选中态
  patchImportGridThumbs({ "/card/1.jpg": "\\\\?\\C:\\cache\\import-thumbs\\1.jpg" });
  expect(shellUi.importGrid().items[1].thumb).toBe("C:\\cache\\import-thumbs\\1.jpg");
  expect(shellUi.importGrid().selectedPaths).toEqual(["/card/1.jpg"]);

  closeImportGridPreview();
  setImportGridItems([], []);
});

test("left explorer drive import button prefills dcimPath and opens ImportDialog with expanded preview", async () => {
  const calls: Call[] = [];
  StateApi.dispatch(JSON.stringify({ kind: "CloseDialog" }));
  try {
    const app = await open("./App.tsx", {
      ...WIDE,
      modules: {
        "pitta-native": {
          "StateApi.directories": {
            currentDir: null,
            subdirs: [],
            favorites: [],
            recents: [],
            removableDrives: [{ path: "/media/CARD", label: "SONY_CF", isReadOnly: true, dcimPath: "/media/CARD/DCIM" }],
            smartCounts: { all: 0, pick: 0, review: 0, unrecognized: 0, lifer: 0, protected: 0 },
          },
          "TaskApi.scanImportSource": (dir: string) => ({
            ok: true,
            dir,
            recursive: true,
            isRemovable: true,
            isReadOnly: true,
            total: 1,
            items: [{ path: dir + "/A001.ARW", name: "A001.ARW", format: "arw", isVideo: false, isDuplicate: false, thumb: null }],
          }),
          "StateApi.dispatch": (raw: string) => {
            const cmd = JSON.parse(raw) as Call;
            calls.push(cmd);
            if (cmd.kind === "OpenDialog" || cmd.kind === "CloseDialog") {
              return StateApi.dispatch(raw);
            }
            return { ok: true, revision: 2, domains: [] };
          },
        },
      },
    } as any);

    await app.waitFor("id:left-drive-import-/media/CARD", { timeout: 5000 });
    await app.press("id:left-drive-import-/media/CARD");
    await app.waitFor("id:import-dialog", { timeout: 5000 });
    expect(calls).toContainEqual({ kind: "OpenDialog", dialog: { kind: "import" } });

    // 同一无头实例内 ImportDialog 自动消费预填的 dcimPath 并展开预览扫描
    await app.waitFor("id:import-grid-item-0", { timeout: 5000 });
    await app.type("id:import-dest", "/photos/out");
    await app.wait(80);
    await app.press("id:import-submit");
    await app.waitFor("id:import-dialog", { state: "gone", timeout: 5000 });
    expect(calls.some((c) => c.kind === "ImportFolder" && c.source === "/media/CARD/DCIM")).toBe(true);
  } finally {
    StateApi.dispatch(JSON.stringify({ kind: "CloseDialog" }));
  }
});
