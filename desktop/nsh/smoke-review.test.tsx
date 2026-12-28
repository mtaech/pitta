// 多主体校核台冒烟（对应 GPUI review_smoke.rs）：
// 覆盖：SubjectReview 键位上下文隔离（1..5 改判候选而非评分）、上下主体切换、确认、两步删除、退出校核，
// 以及 PluginModalDialog 挂载 subject_review 槽位和 PluginApi 识别/名录/校核/快速识图降级契约。
import { expect, open, test } from "nsh/test";
import { PluginApi, StateApi } from "pitta-native";
import { formatConfidence } from "./src/shell/dialogs/PluginModalDialog";
import {
  keymapDispatcher,
  registerActionHandlers,
  type ActionName,
} from "./src/shell/keymap";
import { shellUi } from "./src/shell/state";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };

function withCapturedDispatches(
  run: (
    commands: Array<Record<string, unknown>>,
    actions: Array<{ action: ActionName; context: string }>,
  ) => void,
) {
  const commands: Array<Record<string, unknown>> = [];
  const actions: Array<{ action: ActionName; context: string }> = [];
  const listenerDispose = keymapDispatcher.onAction((info) => {
    actions.push({ action: info.action, context: info.context });
  });
  const reg = registerActionHandlers({
    dispatch: (command) => {
      commands.push(command);
      return { ok: true };
    },
    openCommandPalette: () => {},
    toggleTaskCenter: () => {},
    toggleDock: () => {},
    activateRightPanel: () => {},
  });
  try {
    keymapDispatcher.reset();
    run(commands, actions);
  } finally {
    keymapDispatcher.reset();
    reg.dispose();
    listenerDispose();
  }
}

test("SubjectReview keymap context isolates 1..5 to ReviewPickCandidate(0..4) instead of SetRating", () => {
  withCapturedDispatches((commands, actions) => {
    // 默认 PhotoBrowser 下 1..5 派发 SetRating
    keymapDispatcher.push("PhotoBrowser");
    for (const key of ["1", "2", "3", "4", "5"]) {
      const res = keymapDispatcher.dispatch(key);
      expect(res.matched).toBe(true);
      expect(res.context).toBe("PhotoBrowser");
    }
    expect(commands).toEqual([
      { kind: "SetRating", rating: 1 },
      { kind: "SetRating", rating: 2 },
      { kind: "SetRating", rating: 3 },
      { kind: "SetRating", rating: 4 },
      { kind: "SetRating", rating: 5 },
    ]);
    expect(actions.map((a) => a.action)).toEqual(["Rate1", "Rate2", "Rate3", "Rate4", "Rate5"]);

    commands.length = 0;
    actions.length = 0;

    // 压入 SubjectReview 后：1..5 必须仅改判候选 0..4，绝不触发 SetRating
    keymapDispatcher.push("SubjectReview");
    for (const key of ["1", "2", "3", "4", "5"]) {
      const res = keymapDispatcher.dispatch(key);
      expect(res.matched).toBe(true);
      expect(res.context).toBe("SubjectReview");
    }
    expect(commands).toEqual([
      { kind: "ReviewPickCandidate", index: 0 },
      { kind: "ReviewPickCandidate", index: 1 },
      { kind: "ReviewPickCandidate", index: 2 },
      { kind: "ReviewPickCandidate", index: 3 },
      { kind: "ReviewPickCandidate", index: 4 },
    ]);
    expect(commands.some((c) => c.kind === "SetRating")).toBe(false);

    // 退出 SubjectReview 后 4 恢复为 SetRating(4)（双向隔离）
    commands.length = 0;
    actions.length = 0;
    keymapDispatcher.pop("SubjectReview");
    const restored = keymapDispatcher.dispatch("4");
    expect(restored.context).toBe("PhotoBrowser");
    expect(commands).toEqual([{ kind: "SetRating", rating: 4 }]);
  });
});

test("SubjectReview navigation, left-hand bindings, confirm, delete, cluster, inline search and exit dispatch exact commands", () => {
  const activatedPanels: string[] = [];
  const commands: Array<Record<string, unknown>> = [];
  const reg = registerActionHandlers({
    dispatch: (command) => {
      commands.push(command);
      return { ok: true };
    },
    openCommandPalette: () => {},
    toggleTaskCenter: () => {},
    toggleDock: () => {},
    activateRightPanel: (panel) => {
      activatedPanels.push(panel);
    },
  });
  try {
    keymapDispatcher.reset();
    keymapDispatcher.push("PhotoBrowser");
    const openRes = keymapDispatcher.dispatch("shift+r");
    expect(openRes.action).toBe("OpenSubjectReview");
    expect(activatedPanels).toEqual(["review"]);
    expect(commands.some((c) => c.kind === "OpenDialog")).toBe(false);

    commands.length = 0;
    keymapDispatcher.push("SubjectReview");

    // 左手单手排手位 + 右手别名
    const beforeSearch = shellUi.catalogSearchRequest();
    shellUi.reviewInlineSearchOpen.set(false);
    shellUi.reviewNeedsReviewOnly.set(false);
    shellUi.reviewClusterSpecies.set(null);

    expect(keymapDispatcher.dispatch("a").action).toBe("ReviewPrevSubject");
    expect(keymapDispatcher.dispatch("d").action).toBe("ReviewNextSubject");
    expect(keymapDispatcher.dispatch("left").action).toBe("ReviewPrevSubject");
    expect(keymapDispatcher.dispatch("right").action).toBe("ReviewNextSubject");
    expect(keymapDispatcher.dispatch("space").action).toBe("ReviewConfirmSubject");
    expect(keymapDispatcher.dispatch("enter").action).toBe("ReviewConfirmSubject");
    expect(keymapDispatcher.dispatch("shift+space").action).toBe("ReviewConfirmAllSubjects");
    expect(keymapDispatcher.dispatch("shift+enter").action).toBe("ReviewConfirmAllSubjects");
    expect(keymapDispatcher.dispatch("s").action).toBe("ReviewSkipSubject");
    expect(keymapDispatcher.dispatch("x").action).toBe("ReviewDeleteSubject");
    expect(keymapDispatcher.dispatch("delete").action).toBe("ReviewDeleteSubject");
    expect(keymapDispatcher.dispatch("backspace").action).toBe("ReviewDeleteSubject");
    expect(keymapDispatcher.dispatch("q").action).toBe("ReviewPrevPhoto");
    expect(keymapDispatcher.dispatch("e").action).toBe("ReviewNextPhoto");
    expect(keymapDispatcher.dispatch("p").action).toBe("ReviewPrevPhoto");
    expect(keymapDispatcher.dispatch("n").action).toBe("ReviewNextPhoto");

    expect(keymapDispatcher.dispatch("f").action).toBe("ReviewOpenCatalogSearch");
    expect(shellUi.reviewInlineSearchOpen()).toBe(true);
    expect(shellUi.catalogSearchRequest()).toBe(beforeSearch + 1);

    expect(keymapDispatcher.dispatch("c").action).toBe("ReviewToggleNeedsReviewOnly");
    expect(shellUi.reviewNeedsReviewOnly()).toBe(true);
    expect(keymapDispatcher.dispatch("c").action).toBe("ReviewToggleNeedsReviewOnly");
    expect(shellUi.reviewNeedsReviewOnly()).toBe(false);

    expect(keymapDispatcher.dispatch("g").action).toBe("ReviewToggleClusterWall");
    expect(shellUi.reviewClusterSpecies()).toBe("");
    expect(keymapDispatcher.dispatch("g").action).toBe("ReviewToggleClusterWall");
    expect(shellUi.reviewClusterSpecies()).toBe(null);

    expect(keymapDispatcher.dispatch("/").action).toBe("ReviewOpenCatalogSearch");
    expect(keymapDispatcher.dispatch("escape").action).toBe("ReviewExit");

    expect(commands).toEqual([
      { kind: "ReviewPrevSubject" },
      { kind: "ReviewNextSubject" },
      { kind: "ReviewPrevSubject" },
      { kind: "ReviewNextSubject" },
      { kind: "ReviewConfirmSubject" },
      { kind: "ReviewConfirmSubject" },
      { kind: "ReviewConfirmAllSubjects" },
      { kind: "ReviewConfirmAllSubjects" },
      { kind: "ReviewSkipSubject" },
      { kind: "ReviewDeleteSubject" },
      { kind: "ReviewDeleteSubject" },
      { kind: "ReviewDeleteSubject" },
      { kind: "ReviewPrevPhoto" },
      { kind: "ReviewNextPhoto" },
      { kind: "ReviewPrevPhoto" },
      { kind: "ReviewNextPhoto" },
      { kind: "ReviewExit" },
    ]);
  } finally {
    shellUi.reviewInlineSearchOpen.set(false);
    shellUi.reviewNeedsReviewOnly.set(false);
    shellUi.reviewClusterSpecies.set(null);
    keymapDispatcher.reset();
    reg.dispose();
  }
});

test("App opens subject_review modal workbench and exposes confirm/delete controls via native PluginApi", async () => {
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
          activeDialog: { kind: "pluginModal", pluginId: "subject_review", slotId: "subject_review" },
        },
      },
    },
  } as any);

  await app.waitFor("id:plugin-modal-dialog", { timeout: 5000 });
  const texts = app.texts();
  expect(texts.some((t: string) => t.includes("主体校核"))).toBe(true);
  // 真实进程插件经 HostLibraryBackend 接入后，无选中照片时显示空态引导；
  // 离线回退到内置槽位时显示复核队列与确认/删除按钮。
  const isLiveEmpty = texts.some((t: string) => t.includes("选择照片开始主体校核"));
  if (!isLiveEmpty) {
    expect(texts.some((t: string) => t.includes("复核队列"))).toBe(true);
    expect(texts.some((t: string) => t.includes("确认主体"))).toBe(true);
    expect(texts.some((t: string) => t.includes("删除主体"))).toBe(true);
    expect(app.shows("id:plugin-modal-node-v2-h0-btn-confirm_subject")).toBe(true);
    expect(app.shows("id:plugin-modal-node-v2-h1-btn-delete_subject")).toBe(true);
  } else {
    expect(texts.some((t: string) => t.includes("未选中照片"))).toBe(true);
    expect(texts.some((t: string) => t.includes("选择照片开始主体校核"))).toBe(true);
    expect(texts.some((t: string) => t.includes("subject_review"))).toBe(false);
    expect(texts.some((t: string) => t.includes("槽位"))).toBe(false);
  }
});

test("PluginApi recognitionState, catalogSearch, mutateSubject and quickIdentify behave cleanly", () => {
  const rec = PluginApi.recognitionState() as {
    subjectCount: number;
    subjects: unknown[];
    providers: string[];
    modelsLoaded: boolean;
    modelsInstalled?: boolean;
    needsReviewCount: number;
  };
  expect(typeof rec.subjectCount).toBe("number");
  expect(Array.isArray(rec.subjects)).toBe(true);
  expect(Array.isArray(rec.providers)).toBe(true);
  expect(rec.providers.length).toBeGreaterThanOrEqual(4);
  expect(rec.modelsLoaded).toBe(false);
  expect(typeof rec.needsReviewCount).toBe("number");

  const search = PluginApi.catalogSearch("丹顶鹤", 10) as {
    items: Array<{ cnName: string; latinName: string; protection: string | null }>;
  };
  expect(search.items.length).toBe(1);
  expect(search.items[0].latinName).toBe("Grus japonensis");
  expect(search.items[0].protection).toBe("I");

  // 无选中主体时 mutateSubject 优雅返回 ok: false，不 panic
  const confirm = PluginApi.mutateSubject(JSON.stringify({ action: "confirm", subjectIndex: 0 })) as {
    ok: boolean;
    action: string;
    message: string;
  };
  expect(confirm.action).toBe("confirm");
  expect(typeof confirm.ok).toBe("boolean");
  expect(typeof confirm.message).toBe("string");

  // 存在内置/已安装识别模型时状态探测返回 ready，否则优雅降级返回 no_model
  const quick = PluginApi.quickIdentify(JSON.stringify({ relPath: "flock_multi.jpg" })) as {
    ok: boolean;
    status: string;
    candidates: unknown[];
  };
  expect(quick.ok).toBe(true);
  expect(quick.status).toBe(rec.modelsInstalled ? "ready" : "no_model");
  expect(quick.candidates).toEqual([]);
});

test("subject review panel formats 0..100 percentage confidence without multiplying by 100", async () => {
  expect(formatConfidence(99.96)).toBe("100.0%");
  expect(formatConfidence(85.0)).toBe("85.0%");
  expect(formatConfidence(0.48)).toBe("0.5%");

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
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "bird.jpg",
          path: "/tmp/bird.jpg",
        },
        "PluginApi.recognitionState": {
          modelsInstalled: true,
          modelsLoaded: true,
          providers: ["CPU"],
          subjectCount: 1,
          needsReviewCount: 1,
          activePhoto: { path: "/tmp/bird.jpg", name: "bird.jpg" },
          subjects: [
            {
              index: 0,
              displayName: "白头鹞",
              latinName: "Circus aeruginosus",
              confidence: 99.96,
              verified: false,
            },
          ],
        },
      },
    },
  } as any);

  await app.press("id:stripe-review");
  await app.waitFor("id:rw-subject-review", { timeout: 5000 });
  const texts = app.texts();
  expect(texts).toContain("白头鹞");
  expect(texts).toContain("100.0%");
  expect(texts.some((t: string) => t.includes("9996%"))).toBe(false);
});

test("closing subject_review modal resets subjectReviewFocus so PhotoBrowser shortcuts recover cleanly", async () => {
  // 1. 验证 subject_review 模态框打开时按一次 Esc 仅派发 CloseDialog，不穿透触发底层 ReviewExit
  const dispatches: Array<Record<string, unknown>> = [];
  const spyApp = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 1,
          selectedCount: 1,
          visible: 1,
          revision: 1,
          activeDialog: {
            kind: "pluginModal",
            pluginId: "com.pitta.ext.recognition-workbench",
            slotId: "subject_review",
          },
        },
        "StateApi.dispatch": (raw: string) => {
          dispatches.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: ["shell"] };
        },
      },
    },
  } as any);
  await spyApp.waitFor("id:plugin-modal-dialog", { timeout: 5000 });
  await spyApp.keyboard.press("escape");
  await spyApp.wait(80);
  expect(dispatches).toContainEqual({ kind: "CloseDialog" });
  expect(dispatches.some((c) => c.kind === "ReviewExit")).toBe(false);

  // 2. 真实 StateApi 全链路：激活右侧校核栏（subjectReviewFocus=true，此时 PhotoBrowser 的 shift+r 被隔离）
  //    → 打开模态框并按一次 Esc 关闭 → subjectReviewFocus 自动复位为 false，PhotoBrowser 的 shift+r 恢复可用
  StateApi.dispatch(JSON.stringify({ kind: "CloseDialog" }));
  const app = await open("./App.tsx", WIDE);
  await app.press("id:stripe-review");
  await app.waitFor("id:rw-subject-review", { timeout: 5000 });

  // 在 SubjectReview 上下文中按 Shift+K 打开纠偏模态框，再按一次 Esc 关闭模态框并复位 subjectReviewFocus
  await app.keyboard.press("shift+k");
  await app.waitFor("id:plugin-modal-dialog", { timeout: 5000 });
  await app.keyboard.press("escape");
  await app.wait(100);
  expect(app.shows("id:plugin-modal-dialog")).toBe(false);

  // PhotoBrowser 上下文已恢复：Shift+R 统一激活右栏校核面板而非弹窗
  await app.keyboard.press("shift+r");
  await app.waitFor("id:rw-subject-review", { timeout: 5000 });
  expect(app.shows("id:plugin-modal-dialog")).toBe(false);
  await app.keyboard.press("f");
  await app.waitFor("id:rw-inline-search", { timeout: 5000 });
  // 逐级 Esc：先关内联搜索，不退出校核面板
  await app.keyboard.press("escape");
  await app.wait(100);
  expect(app.shows("id:rw-inline-search")).toBe(false);
  expect(app.shows("id:rw-subject-review")).toBe(true);
});

test("multi-bird review shows species summary, highlights matching species or suspect boxes, and supports batch & single edit", async () => {
  shellUi.reviewNeedsReviewOnly.set(false);
  shellUi.reviewClusterSpecies.set(null);
  shellUi.reviewCheckedIndices.set([]);
  shellUi.reviewGroupFocusMode.set(false);
  shellUi.reviewInlineSearchOpen.set(false);

  const mutateCalls: Array<Record<string, unknown>> = [];
  const flockSubjects = [
    {
      index: 0,
      displayName: "苍鹭",
      latinName: "Ardea cinerea",
      bbox: { x1: 0.05, y1: 0.1, x2: 0.22, y2: 0.45 },
      confidence: 86.4,
      verified: false,
      needsReview: false,
      candidates: [
        { displayName: "苍鹭", latinName: "Ardea cinerea", confidence: 86.4 },
        { displayName: "草鹭", latinName: "Ardea purpurea", confidence: 11.2 },
      ],
    },
    {
      index: 1,
      displayName: "中白鹭",
      latinName: "Ardea intermedia",
      bbox: { x1: 0.28, y1: 0.15, x2: 0.44, y2: 0.5 },
      confidence: 42.5,
      verified: false,
      needsReview: true,
      candidates: [
        { displayName: "中白鹭", latinName: "Ardea intermedia", confidence: 42.5 },
        { displayName: "大白鹭", latinName: "Ardea alba", confidence: 39.8 },
      ],
    },
    {
      index: 2,
      displayName: "苍鹭",
      latinName: "Ardea cinerea",
      bbox: { x1: 0.5, y1: 0.12, x2: 0.68, y2: 0.48 },
      confidence: 79.1,
      verified: false,
      needsReview: false,
      candidates: [
        { displayName: "苍鹭", latinName: "Ardea cinerea", confidence: 79.1 },
        { displayName: "草鹭", latinName: "Ardea purpurea", confidence: 15.0 },
      ],
    },
    {
      index: 3,
      displayName: "<未识别>",
      latinName: "",
      bbox: { x1: 0.74, y1: 0.2, x2: 0.9, y2: 0.52 },
      confidence: null,
      verified: false,
      needsReview: true,
      unrecognized: true,
      candidates: [
        { displayName: "大白鹭", latinName: "Ardea alba", confidence: 31.0 },
      ],
    },
  ];

  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "preview",
          photoCount: 1,
          selectedCount: 1,
          visible: 1,
          revision: 1,
          showBbox: true,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "flock.jpg",
          path: "/tmp/flock.jpg",
          width: 4000,
          height: 3000,
          taxonName: "苍鹭",
          subjects: flockSubjects,
        },
        "PluginApi.recognitionState": {
          modelsInstalled: true,
          modelsLoaded: true,
          providers: ["CPU"],
          subjectCount: 4,
          needsReviewCount: 2,
          needsReviewPhotoCount: 1,
          currentReviewPhotoPos: 1,
          activePhoto: {
            path: "/tmp/flock.jpg",
            name: "flock.jpg",
            width: 4000,
            height: 3000,
            taxonName: "苍鹭",
            humanVerified: false,
            recognitionStatus: "NeedsReview",
          },
          subjects: flockSubjects,
          directorySpecies: [
            { cnName: "大白鹭", latinName: "Ardea alba", count: 6 },
            { cnName: "苍鹭", latinName: "Ardea cinerea", count: 4 },
          ],
        },
        "PluginApi.mutateSubject": (raw: string) => {
          mutateCalls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, action: "ok", message: "已更新" };
        },
      },
    },
  } as any);

  // 1. 右栏「信息 -> 物种识别」首行直接展示多鸟总计与可点击「疑似 2」，点击「各鸟种」展开物种胶囊而不撑爆 768px 视口
  await app.waitFor("id:rw-recognition-card", { timeout: 5000 });
  expect(app.texts().some((t: string) => t.includes("共 4 只 · 2 种"))).toBe(true);
  expect(app.shows("id:rw-card-suspect-badge")).toBe(true);
  await app.press("id:rw-card-toggle-details");
  await app.waitFor("id:rw-card-species-summary", { timeout: 5000 });
  expect(app.shows("id:rw-card-suspect-chip")).toBe(true);
  expect(app.shows("id:rw-card-cluster-苍鹭")).toBe(true);

  // 2. 在信息栏点击「苍鹭 ×2」，自动切到右栏「校核」并激活苍鹭分组（主图 #1 苍鹭、#3 苍鹭同步高亮）
  await app.press("id:rw-card-cluster-苍鹭");
  await app.waitFor("id:rw-subject-review", { timeout: 5000 });
  expect(app.shows("id:rw-species-filter-bar")).toBe(true);
  expect(app.shows("id:rw-filter-all")).toBe(true);
  expect(app.texts()).toContain(" · 2 只");

  // 3. 在苍鹭分组内点击「统一改种」，使用组内备选快选胶囊一键整组改为「草鹭」
  await app.press("id:rw-btn-batch-correct");
  await app.waitFor("id:rw-inline-search", { timeout: 5000 });
  expect(app.shows("id:rw-batch-quick-cand-草鹭")).toBe(true);
  await app.press("id:rw-batch-quick-cand-草鹭");
  expect(mutateCalls.length).toBe(1);
  expect(mutateCalls[0]).toMatchObject({
    action: "correct_batch",
    subjectIndices: [0, 2],
    speciesCn: "草鹭",
  });

  // 4. 点击「疑似 2」，仅筛出疑似与未识别主体 (#2, #4)，并可点进单颗 (#2) 进行单颗候选改判
  mutateCalls.length = 0;
  await app.press("id:rw-toggle-needs-review-only");
  await app.waitUntil(() => app.texts().includes("疑似") && app.texts().includes(" · 2 只"), { timeout: 3000 });
  await app.press("id:rw-subject-pill-1");
  await app.press("id:rw-cand-1-2");
  expect(mutateCalls.length).toBe(1);
  expect(mutateCalls[0]).toMatchObject({
    action: "correct",
    subjectIndex: 1,
    candidateIndex: 1,
    advancePhoto: false,
  });

  // 5. 勾选子集批量改种：切回「全部 4」，勾选 #1 与 #4 两只，点击「统一改种」只修改勾选的两只
  mutateCalls.length = 0;
  await app.press("id:rw-filter-all");
  await app.waitUntil(() => app.texts().includes(" · 4 只"), { timeout: 3000 });
  await app.press("id:rw-subject-check-0");
  await app.press("id:rw-subject-check-3");
  await app.waitUntil(() => app.texts().includes(" 2/4 只"), { timeout: 3000 });
  await app.press("id:rw-btn-batch-correct");
  await app.waitFor("id:rw-inline-search", { timeout: 5000 });
  await app.press("id:rw-inline-search-item-0");
  expect(mutateCalls.length).toBe(1);
  expect(mutateCalls[0]).toMatchObject({
    action: "correct_batch",
    subjectIndices: [0, 3],
  });

  shellUi.reviewNeedsReviewOnly.set(false);
  shellUi.reviewClusterSpecies.set(null);
  shellUi.reviewCheckedIndices.set([]);
  shellUi.reviewGroupFocusMode.set(false);
});
