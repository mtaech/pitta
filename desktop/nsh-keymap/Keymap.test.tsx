import { expect, open, test } from "nsh/test";

const opts = { width: 1024, height: 600, platform: "linux" as const };

test("mount 后按键按当前上下文触发动作，切换上下文后同一键触发不同动作", async () => {
  const app = await open("./App.tsx", opts);
  await app.keyboard.press("1");
  expect(app.texts()).toContain("Rate1 (PhotoBrowser)");
  await app.press("id:ctx-SubjectReview");
  await app.keyboard.press("1");
  expect(app.texts()).toContain("ReviewPickCandidate1 (SubjectReview)");
  expect(app.texts()).not.toContain("Rate1 (SubjectReview)");
  await app.press("id:ctx-PhotoBrowser");
  await app.keyboard.press("1");
  expect(app.texts()).toContain("Rate1 (PhotoBrowser)");
});

test("SubjectReview 上下文里 1 到 5 不触发评分", async () => {
  const app = await open("./App.tsx", opts);
  await app.press("id:ctx-SubjectReview");
  for (const n of [1, 2, 3, 4, 5]) {
    await app.keyboard.press(String(n));
    expect(app.texts()).toContain(`ReviewPickCandidate${n} (SubjectReview)`);
    expect(app.texts()).not.toContain(`Rate${n} (SubjectReview)`);
  }
});

test("全局键在叠层上下文下仍可用", async () => {
  const app = await open("./App.tsx", opts);
  await app.press("id:ctx-SubjectReview");
  await app.keyboard.press("ctrl+,");
  expect(app.texts().some((t) => t.startsWith("OpenSettings"))).toBe(true);
});

test("输入框打字不触发单键动作", async () => {
  const app = await open("./App.tsx", opts);
  await app.type("id:search", "1");
  expect(app.texts()).not.toContain("Rate1 (PhotoBrowser)");
  expect(app.value("id:search")).toBe("1");
  await app.type("id:search", "g");
  expect(app.texts()).not.toContain("ToggleView (PhotoBrowser)");
  expect(app.value("id:search")).toBe("1g");
});
