import { expect, test } from "nsh/test";
import { ACTION_NAMES, KEY_BINDINGS } from "./index";
import { createKeymapDispatcher, toNshKeystroke } from "./dispatcher";

test("动作表覆盖 122 个动作且不重复", () => {
  expect(ACTION_NAMES.length).toBe(122);
  expect(new Set(ACTION_NAMES).size).toBe(122);
  expect(ACTION_NAMES).toContain("Rate1");
  expect(ACTION_NAMES).toContain("FlipVertical");
  expect(ACTION_NAMES).toContain("ToggleGridBirdCrop");
  expect(ACTION_NAMES).toContain("OpenBirdLookup");
  expect(ACTION_NAMES).toContain("ReviewConfirmAllSubjects");
  expect(ACTION_NAMES).toContain("ReviewSkipSubject");
  expect(ACTION_NAMES).toContain("ReviewToggleNeedsReviewOnly");
  expect(ACTION_NAMES).toContain("ReviewToggleClusterWall");
});

test("键位表 153 条绑定、8 个上下文，引用的动作都在动作表里", () => {
  expect(KEY_BINDINGS.length).toBe(153);
  const contexts = new Set(KEY_BINDINGS.map((b) => b.context));
  expect(contexts.size).toBe(8);
  const known = new Set(ACTION_NAMES as readonly string[]);
  for (const b of KEY_BINDINGS) expect(known.has(b.action)).toBe(true);
  // 同一上下文内同一按键不重复
  const seen = new Set<string>();
  for (const b of KEY_BINDINGS) {
    const k = `${b.context}|${toNshKeystroke(b.keystroke)}`;
    expect(seen.has(k)).toBe(false);
    seen.add(k);
  }
  const d = createKeymapDispatcher();
  d.push("PhotoBrowser");
  expect(d.resolve("m")?.action).toBe("ToggleRegionSelect");
  expect(d.resolve("shift+b")?.action).toBe("ToggleRegionSelect");
});

test("同一按键在不同上下文解析到不同动作", () => {
  const d = createKeymapDispatcher();
  d.push("PhotoBrowser");
  expect(d.resolve("1")?.action).toBe("Rate1");
  d.push("SubjectReview");
  expect(d.resolve("1")?.action).toBe("ReviewPickCandidate1");
  d.pop();
  expect(d.resolve("1")?.action).toBe("Rate1");
  d.reset();
  d.push("CropOverlay");
  expect(d.resolve("x")?.action).toBe("FlipCropOrientation");
  d.reset();
  d.push("ImportGrid");
  expect(d.resolve("g")?.action).toBe("ImportTogglePreview");
  d.reset();
  d.push("PhotoBrowser");
  expect(d.resolve("g")?.action).toBe("ToggleView");
});

test("全局键在叠层上下文下仍可解析", () => {
  const d = createKeymapDispatcher();
  d.push("PhotoBrowser");
  d.push("SubjectReview");
  expect(d.resolve("escape")?.action).toBe("ReviewExit");
  expect(d.resolve("ctrl+shift+q")?.action).toBe("OpenQuickIdentify");
  expect(d.resolve("ctrl+shift+d")?.action).toBe("OpenBirdLookup");
  expect(d.resolve("ctrl+,")?.action).toBe("OpenSettings");
  d.reset();
  d.push("CropOverlay");
  expect(d.resolve("ctrl+shift+x")?.action).toBe("OpenPlugins");
  d.reset();
  d.push("ImportDialog");
  expect(d.resolve("ctrl+k")?.action).toBe("OpenCommandPalette");
});

test("SubjectReview 下 1 到 5 不触发评分，而是选候选", () => {
  const d = createKeymapDispatcher();
  const fired: string[] = [];
  for (const n of [1, 2, 3, 4, 5]) d.registerActionHandler(`Rate${n}` as "Rate1", () => fired.push(`Rate${n}`));
  for (const n of [1, 2, 3, 4, 5]) d.registerActionHandler(`ReviewPickCandidate${n}` as "ReviewPickCandidate1", () => fired.push(`Pick${n}`));
  d.push("PhotoBrowser");
  d.push("SubjectReview");
  for (const k of ["1", "2", "3", "4", "5"]) d.dispatch(k);
  expect(fired).toEqual(["Pick1", "Pick2", "Pick3", "Pick4", "Pick5"]);
});

test("命中动作即 matched=true（无处理器也可）；未命中的键返回 matched=false（passThrough）", () => {
  const d = createKeymapDispatcher();
  d.push("PhotoBrowser");
  expect(d.dispatch("f5").matched).toBe(true);
  let called = 0;
  d.registerActionHandler("Rescan", () => {
    called += 1;
  });
  expect(d.dispatch("f5").matched).toBe(true);
  expect(called).toBe(1);
  expect(d.dispatch("no-such-key").matched).toBe(false);
});

test("registerActionHandler 返回解除函数，onAction 收到全部执行", () => {
  const d = createKeymapDispatcher();
  d.push("PhotoBrowser");
  const seen: string[] = [];
  const offHandler = d.registerActionHandler("Rescan", (info) => seen.push(`h:${info.context}:${info.keystroke}`));
  const offAction = d.onAction((info) => seen.push(`a:${info.action}`));
  d.dispatch("f5");
  expect(seen).toEqual(["h:PhotoBrowser:f5", "a:Rescan"]);
  offHandler();
  d.dispatch("f5");
  expect(seen).toEqual(["h:PhotoBrowser:f5", "a:Rescan", "a:Rescan"]);
  offAction();
  d.dispatch("f5");
  expect(seen.length).toBe(3);
});

test("上下文栈顺序：后压入的上下文优先，同上下文置顶", () => {
  const d = createKeymapDispatcher();
  d.push("PhotoBrowser");
  d.push("SubjectReview");
  d.push("CropOverlay");
  // 栈顶 CropOverlay 的 x 覆盖 SubjectReview 的 x
  expect(d.resolve("x")?.action).toBe("FlipCropOrientation");
  expect(d.stack()).toEqual(["Global", "PhotoBrowser", "SubjectReview", "CropOverlay"]);
  d.push("PhotoBrowser");
  expect(d.stack()).toEqual(["Global", "SubjectReview", "CropOverlay", "PhotoBrowser"]);
  d.pop();
  expect(d.stack()).toEqual(["Global", "SubjectReview", "CropOverlay"]);
});

test("Keymap 键位转换：ctrl-shift-b -> ctrl+shift+b，特殊键保持", () => {
  expect(toNshKeystroke("ctrl-shift-b")).toBe("ctrl+shift+b");
  expect(toNshKeystroke("shift-[")).toBe("shift+[");
  expect(toNshKeystroke("alt-r")).toBe("alt+r");
  expect(toNshKeystroke("ctrl-,")).toBe("ctrl+,");
  expect(toNshKeystroke("-")).toBe("-");
  expect(toNshKeystroke("shift-delete")).toBe("shift+delete");
});
