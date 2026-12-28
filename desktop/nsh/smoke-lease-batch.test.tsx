// 冒烟移植：lease_smoke.rs + batch_ops_smoke.rs
// 覆盖根键位与按钮分发无丢弃/无双重租借、Delete 二次确认不直删、空模板校验、批量复制/移动/重命名与 Undo 派发。
import { expect, open, test } from "nsh/test";
import { StateApi } from "pitta-native";
import { batchScopeCount } from "./src/shell/dialogs/BatchConfirmDialog";
import { validateTemplate } from "./src/shell/dialogs/common";
import { normalizeShell } from "./src/shell/state";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
type Call = Record<string, unknown>;

function dispatch(cmd: Call): Record<string, unknown> {
  return StateApi.dispatch(JSON.stringify(cmd)) as Record<string, unknown>;
}

function readShell() {
  return normalizeShell(StateApi.shell() as Partial<Record<string, unknown>>);
}

function makeBatchMock(
  dialog: { kind: string; op?: string },
  opts?: { photoCount?: number; selectedCount?: number; visible?: number; hasActiveFilter?: boolean; currentDir?: string | null },
) {
  const calls: Call[] = [];
  const shellValue = {
    viewMode: "grid",
    photoCount: opts?.photoCount ?? 4,
    selectedCount: opts?.selectedCount ?? 4,
    visible: opts?.visible ?? 4,
    hasActiveFilter: opts?.hasActiveFilter ?? false,
    revision: 1,
    currentDir: opts?.currentDir === undefined ? "/tmp/pitta_batch_smoke" : opts.currentDir,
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
          return { ok: true, revision: 2, domains: ["library"] };
        },
      },
    },
  };
}

test("root keymap and toolbar buttons dispatch without dropped actions or double-lease", async () => {
  const app = await open("./App.tsx", WIDE);

  // 连续触发多个根动作：左栏开关、右栏切换、设置弹窗打开与 Esc 关闭、命令面板开关
  await app.press("id:header-toggle-left");
  await app.wait(60);
  await app.press("id:header-toggle-left");
  await app.waitFor("id:panel-left-explorer");

  await app.press("id:stripe-review");
  await app.waitFor("id:panel-review");
  await app.press("id:stripe-info");
  await app.waitFor("id:panel-info");

  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
  await app.keyboard.press("escape");
  await app.waitFor("id:settings-dialog", { state: "gone", timeout: 5000 });

  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-palette");
  await app.keyboard.press("escape");
  await app.wait(80);
  expect(app.shows("id:command-palette")).toBe(false);
});

test("batch scope respects filter guard and active filter counts", () => {
  expect(batchScopeCount({ total: 10, selected: 0, visible: 3, hasActiveFilter: true })).toBe(3);
  expect(batchScopeCount({ total: 10, selected: 2, visible: 3, hasActiveFilter: true })).toBe(3);
  expect(batchScopeCount({ total: 10, selected: 2, visible: 10, hasActiveFilter: false })).toBe(2);
  expect(batchScopeCount({ total: 10, selected: 0, visible: 10, hasActiveFilter: false })).toBe(10);
});

test("Delete key opens confirm dialog without deleting until confirmed", async () => {
  const mock = makeBatchMock({ kind: "deleteConfirm" }, { photoCount: 4, selectedCount: 2, visible: 4 });
  const app = await open("./App.tsx", { ...WIDE, modules: mock.modules } as any);
  await app.waitFor("id:delete-confirm-dialog", { timeout: 5000 });

  // 打开确认框渲染期严禁触发任何 DeleteSelected 探测派发！只有点击确认后才带 confirmed: true 派发一次
  expect(app.shows("id:delete-confirm-text")).toBe(true);
  expect(app.texts()).toContain("已选 2 张");
  expect(app.enabled("id:delete-confirm-submit")).toBe(true);
  expect(mock.calls.filter((c) => c.kind === "CloseDialog").length).toBe(0);
  expect(mock.calls.filter((c) => c.kind === "DeleteSelected").length).toBe(0);

  await app.press("id:delete-confirm-submit");
  await app.wait(80);
  expect(mock.calls.filter((c) => c.kind === "DeleteSelected")).toEqual([
    { kind: "DeleteSelected", confirmed: true },
  ]);
});

test("opening DeleteConfirmDialog or PluginTrashConfirmDialog with non-empty selection and pressing Esc dispatches zero delete commands", async () => {
  const delMock = makeBatchMock({ kind: "deleteConfirm" }, { photoCount: 5, selectedCount: 3, visible: 5 });
  const delApp = await open("./App.tsx", { ...WIDE, modules: delMock.modules } as any);
  await delApp.waitFor("id:delete-confirm-dialog", { timeout: 5000 });
  expect(delApp.enabled("id:delete-confirm-submit")).toBe(true);
  expect(delMock.calls.filter((c) => c.kind === "DeleteSelected").length).toBe(0);
  await delApp.keyboard.press("escape");
  await delApp.wait(80);
  expect(delMock.calls.filter((c) => c.kind === "DeleteSelected").length).toBe(0);
  expect(delMock.calls).toContainEqual({ kind: "CloseDialog" });

  const trashCalls: Call[] = [];
  const trashApp = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 4,
          selectedCount: 2,
          visible: 4,
          revision: 1,
          activeDialog: { kind: "pluginTrashConfirm" },
          pendingPluginTrash: {
            pluginId: "com.pitta.ext.duplicates",
            pluginName: "近重复照片检测",
            paths: ["/tmp/dup1.jpg", "/tmp/dup2.jpg"],
          },
        },
        "StateApi.dispatch": (raw: string) => {
          trashCalls.push(JSON.parse(raw) as Call);
          return { ok: true, revision: 2, domains: ["library"] };
        },
      },
    },
  } as any);
  await trashApp.waitFor("id:plugin-trash-dialog", { timeout: 5000 });
  expect(trashApp.enabled("id:plugin-trash-submit")).toBe(true);
  expect(trashCalls.filter((c) => c.kind === "ConfirmPluginTrash").length).toBe(0);
  await trashApp.keyboard.press("escape");
  await trashApp.wait(80);
  expect(trashCalls.filter((c) => c.kind === "ConfirmPluginTrash").length).toBe(0);
  expect(trashCalls).toContainEqual({ kind: "CancelPluginTrash" });
});

test("Delete cancel/Esc closes dialog without closing confirmation submit", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("delete");
  await app.waitFor("id:delete-confirm-dialog", { timeout: 5000 });
  await app.keyboard.press("escape");
  await app.waitFor("id:delete-confirm-dialog", { state: "gone", timeout: 5000 });
});

test("empty rename template is rejected by validateTemplate(allowEmpty=false) and by RenameDialog", async () => {
  expect(validateTemplate("", false).ok).toBe(false);
  expect(validateTemplate("   ", false).ok).toBe(false);
  expect(validateTemplate("{bogus}", false).ok).toBe(false);
  expect(validateTemplate("{name}_{seq:3}", false).ok).toBe(true);

  const mock = makeBatchMock({ kind: "rename" }, { photoCount: 4, selectedCount: 4, visible: 4 });
  const app = await open("./App.tsx", { ...WIDE, modules: mock.modules } as any);
  await app.waitFor("id:rename-dialog", { timeout: 5000 });
  await app.clear("id:rename-template");
  await app.type("id:rename-template", "   ");
  await app.wait(80);
  // 冒烟要求：空/纯空白模板必须被拒，提交按钮应置灰
  expect(app.enabled("id:rename-submit")).toBe(false);
});

test("batch copy, move, rename dialogs dispatch exact payloads and Undo dispatches cleanly", async () => {
  // BatchCopy（默认目标目录为空且禁止指向当前源目录）
  const copyMock = makeBatchMock({ kind: "batchConfirm", op: "copy" }, { photoCount: 4, selectedCount: 4 });
  const copyApp = await open("./App.tsx", { ...WIDE, modules: copyMock.modules } as any);
  await copyApp.waitFor("id:batch-confirm-dialog", { timeout: 5000 });
  expect(copyApp.enabled("id:batch-confirm-submit")).toBe(false);
  await copyApp.type("id:batch-confirm-dest", "/tmp/pitta_batch_smoke");
  await copyApp.wait(60);
  expect(copyApp.enabled("id:batch-confirm-submit")).toBe(false);
  await copyApp.clear("id:batch-confirm-dest");
  await copyApp.type("id:batch-confirm-dest", "/tmp/pitta_batch_out");
  await copyApp.wait(60);
  expect(copyApp.enabled("id:batch-confirm-submit")).toBe(true);
  await copyApp.press("id:batch-confirm-submit");
  await copyApp.wait(80);
  expect(copyMock.calls).toContainEqual({
    kind: "BatchCopy",
    dest: "/tmp/pitta_batch_out",
    onConflict: "rename",
    scope: "selected",
  });

  // BatchMove
  const moveMock = makeBatchMock({ kind: "batchConfirm", op: "move" }, { photoCount: 4, selectedCount: 4 });
  const moveApp = await open("./App.tsx", { ...WIDE, modules: moveMock.modules } as any);
  await moveApp.waitFor("id:batch-confirm-dialog", { timeout: 5000 });
  expect(moveApp.enabled("id:batch-confirm-submit")).toBe(false);
  await moveApp.type("id:batch-confirm-dest", "/tmp/pitta_batch_out");
  await moveApp.wait(60);
  expect(moveApp.enabled("id:batch-confirm-submit")).toBe(true);
  await moveApp.press("id:batch-confirm-submit");
  await moveApp.wait(80);
  expect(moveMock.calls).toContainEqual({
    kind: "BatchMove",
    dest: "/tmp/pitta_batch_out",
    onConflict: "rename",
    scope: "selected",
  });

  // RenameFiles
  const renameMock = makeBatchMock({ kind: "rename" }, { photoCount: 4, selectedCount: 4, visible: 4 });
  const renameApp = await open("./App.tsx", { ...WIDE, modules: renameMock.modules } as any);
  await renameApp.waitFor("id:rename-dialog", { timeout: 5000 });
  await renameApp.clear("id:rename-template");
  await renameApp.type("id:rename-template", "{name}_renamed");
  await renameApp.wait(80);
  expect(renameApp.enabled("id:rename-submit")).toBe(true);
  await renameApp.press("id:rename-submit");
  await renameApp.wait(80);
  expect(renameMock.calls).toContainEqual({
    kind: "RenameFiles",
    template: "{name}_renamed",
  });

  // Real StateApi Undo when journal is empty returns ok cleanly
  const undoRes = dispatch({ kind: "Undo" });
  expect(undoRes.ok).toBe(true);
  expect(readShell().statusMessage).toBe("没有可撤销的操作");
});
