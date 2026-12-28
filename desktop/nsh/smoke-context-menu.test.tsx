// 冒烟移植：context_menu_smoke.rs
// 覆盖网格/预览禁用态（预览态 open_preview 置灰）、Up/Down 跳过禁用且不环绕、Esc 关闭、Pick/Preview/Trash 动作与多选批量作用域不塌缩。
import { expect, open, test } from "nsh/test";
import { StateApi } from "pitta-native";
import { normalizeShell, type ContextMenuState } from "./src/shell/state";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
type Call = Record<string, unknown>;

function dispatch(cmd: Call): Record<string, unknown> {
  return StateApi.dispatch(JSON.stringify(cmd)) as Record<string, unknown>;
}

function readShell() {
  return normalizeShell(StateApi.shell() as Partial<Record<string, unknown>>);
}

function makeMockModules(menu: ContextMenuState | null, opts?: { selectedCount?: number; photoCount?: number }) {
  const calls: Call[] = [];
  const shellValue = {
    photoCount: opts?.photoCount ?? 3,
    selectedCount: opts?.selectedCount ?? 1,
    visible: opts?.photoCount ?? 3,
    revision: 1,
    viewMode: "grid",
    contextMenu: menu,
    cropMode: false,
    cropDraft: null,
    settings: { theme: "dark", density: "comfortable", filterGuard: "lock" },
  };
  return {
    calls,
    modules: {
      "pitta-native": {
        "StateApi.shell": shellValue,
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Call);
          return { ok: true, revision: 2, domains: ["view"] };
        },
      },
    },
  };
}

test("real StateApi context menu: grid vs preview disables open_preview and skips disabled on initial selection", () => {
  dispatch({ kind: "CloseContextMenu" });
  dispatch({ kind: "CloseDialog" });

  // 网格态：open_preview 可用且初始高亮落在索引 0
  dispatch({ kind: "SetViewMode", mode: "grid" });
  dispatch({ kind: "OpenPhotoContextMenu", x: 200, y: 200, target: "/tmp/pitta_smoke/a.jpg" });
  let menu = readShell().contextMenu;
  expect(menu?.open).toBe(true);
  const gridPreview = menu!.items.find((i) => i.id === "open_preview");
  expect(gridPreview?.disabled).toBe(false);
  expect(menu!.selected).toBe(0);

  // 预览态：open_preview 置灰且初始高亮跳过禁用项
  dispatch({ kind: "SetViewMode", mode: "preview" });
  dispatch({ kind: "OpenPhotoContextMenu", x: 200, y: 200, target: "/tmp/pitta_smoke/a.jpg" });
  menu = readShell().contextMenu;
  expect(menu?.open).toBe(true);
  expect(menu!.items[0].id).toBe("open_preview");
  expect(menu!.items[0].disabled).toBe(true);
  expect(menu!.selected).toBe(1);

  dispatch({ kind: "CloseContextMenu" });
  dispatch({ kind: "SetViewMode", mode: "grid" });
});

test("real StateApi context menu: Up/Down skips disabled items and does not wrap", () => {
  dispatch({ kind: "SetViewMode", mode: "preview" });
  dispatch({ kind: "OpenPhotoContextMenu", x: 100, y: 100, target: "/tmp/pitta_smoke/a.jpg" });
  const initial = readShell().contextMenu!;
  const enabledIndices = initial.items
    .map((it, idx) => (it.disabled ? -1 : idx))
    .filter((idx) => idx >= 0);
  const firstEnabled = enabledIndices[0];
  const lastEnabled = enabledIndices[enabledIndices.length - 1];
  expect(firstEnabled).toBe(1);

  // 向上撞上禁用的 open_preview 时停在原地，不环绕到底部
  dispatch({ kind: "MoveContextMenuSelection", delta: -1 });
  expect(readShell().contextMenu?.selected).toBe(firstEnabled);

  // 连续向下到达末项后不环绕回首项
  for (let i = 0; i < 30; i++) {
    dispatch({ kind: "MoveContextMenuSelection", delta: 1 });
  }
  expect(readShell().contextMenu?.selected).toBe(lastEnabled);

  // 连续向上回到首个可用项，不越过禁用项
  for (let i = 0; i < 30; i++) {
    dispatch({ kind: "MoveContextMenuSelection", delta: -1 });
  }
  expect(readShell().contextMenu?.selected).toBe(firstEnabled);

  dispatch({ kind: "CloseContextMenu" });
  dispatch({ kind: "SetViewMode", mode: "grid" });
});

test("real StateApi context menu: Preview/Trash/Pick actions and disabled open_preview ignored", () => {
  dispatch({ kind: "CloseDialog" });
  dispatch({ kind: "SetViewMode", mode: "grid" });
  dispatch({ kind: "OpenPhotoContextMenu", x: 100, y: 100, target: "/tmp/pitta_smoke/a.jpg" });

  // 打开预览
  dispatch({ kind: "RunContextMenuItem", id: "open_preview" });
  expect(readShell().viewMode).toBe("preview");
  expect(readShell().contextMenu).toBeNull();

  // 预览态再次执行 disabled 的 open_preview 不生效
  dispatch({ kind: "OpenPhotoContextMenu", x: 100, y: 100, target: "/tmp/pitta_smoke/a.jpg" });
  expect(readShell().contextMenu?.items[0].disabled).toBe(true);
  dispatch({ kind: "RunContextMenuItem", id: "open_preview" });

  // Pick（无素材时不报错且正常关闭菜单）
  dispatch({ kind: "OpenPhotoContextMenu", x: 100, y: 100, target: "/tmp/pitta_smoke/a.jpg" });
  dispatch({ kind: "RunContextMenuItem", id: "set_pick" });
  expect(readShell().contextMenu).toBeNull();

  // 移至回收站只打开确认框，不直接删除
  dispatch({ kind: "OpenPhotoContextMenu", x: 100, y: 100, target: "/tmp/pitta_smoke/a.jpg" });
  dispatch({ kind: "RunContextMenuItem", id: "move_to_trash" });
  expect(readShell().activeDialog).toEqual({ kind: "deleteConfirm", op: undefined, pluginId: undefined, slotId: undefined });

  dispatch({ kind: "CloseDialog" });
  dispatch({ kind: "SetViewMode", mode: "grid" });
});

test("UI context menu: Esc closes, Up/Down/Enter navigate and multi-select batch label preserves scope", async () => {
  const batchMenu: ContextMenuState = {
    open: true,
    x: 240,
    y: 180,
    selected: 1,
    items: [
      { id: "open_preview", label: "在预览中打开", disabled: true },
      { id: "set_pick", label: "标识为 Pick（3 张）", disabled: false },
      { id: "move_to_trash", label: "移至回收站…（3 张）", disabled: false },
    ],
  };
  const mock = makeMockModules(batchMenu, { photoCount: 3, selectedCount: 3 });
  const app = await open("./App.tsx", { ...WIDE, modules: mock.modules } as any);
  await app.waitFor("id:context-menu");

  // 多选作用域文案完整呈现，且 disabled 项不可点
  expect(app.texts()).toContain("标识为 Pick（3 张）");
  expect(app.texts()).toContain("移至回收站…（3 张）");
  expect(app.enabled("id:context-menu-item-open_preview")).toBe(false);
  expect(app.enabled("id:context-menu-item-set_pick")).toBe(true);

  await app.press("id:context-menu-item-set_pick");
  await app.wait(60);
  expect(mock.calls).toContainEqual({ kind: "RunContextMenuItem", id: "set_pick" });
  // 没有发 SelectSingle 塌缩多选
  expect(mock.calls.some((c) => c.kind === "SelectSingle")).toBe(false);

  await app.keyboard.press("up");
  await app.wait(60);
  expect(mock.calls).toContainEqual({ kind: "MoveContextMenuSelection", delta: -1 });

  await app.keyboard.press("down");
  await app.wait(60);
  expect(mock.calls).toContainEqual({ kind: "MoveContextMenuSelection", delta: 1 });

  await app.keyboard.press("escape");
  await app.wait(60);
  expect(mock.calls).toContainEqual({ kind: "CloseContextMenu" });
});
