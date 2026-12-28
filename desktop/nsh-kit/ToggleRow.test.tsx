import { expect, open, test } from "nsh/test";

const opts = { width: 1366, height: 768, platform: "linux" as const };

test("ToggleRow renders label, description and checked state", async () => {
  const app = await open("./App.tsx", opts);
  const row = app.accessibility("id:toggle-recursive");
  expect(row?.role).toBe("button");
  expect(row?.name).toBe("Include subfolders");
  expect(row?.checked).toBe("true");
  const sw = app.accessibility("id:toggle-recursive-switch");
  expect(sw?.role).toBe("switch");
  expect(sw?.name).toBe("Include subfolders");
  expect(sw?.checked).toBe("true");
  expect(app.texts()).toContain("Cache thumbnails for faster browsing");
});

test("ToggleRow row click flips state", async () => {
  const app = await open("./App.tsx", opts);
  expect(app.accessibility("id:toggle-thumbs")?.checked).toBe("false");
  await app.press("id:toggle-thumbs");
  expect(app.accessibility("id:toggle-thumbs")?.checked).toBe("true");
  expect(app.accessibility("id:toggle-thumbs-switch")?.checked).toBe("true");
  await app.press("id:toggle-thumbs");
  expect(app.accessibility("id:toggle-thumbs")?.checked).toBe("false");
});

test("ToggleRow switch pressed directly also flips", async () => {
  const app = await open("./App.tsx", opts);
  await app.press("id:toggle-recursive-switch");
  expect(app.accessibility("id:toggle-recursive")?.checked).toBe("false");
  expect(app.accessibility("id:toggle-recursive-switch")?.checked).toBe("false");
});

test("ToggleRow keyboard Space flips when row focused", async () => {
  const app = await open("./src/playground/KeyboardStory.tsx", opts);
  expect(app.accessibility("id:toggle-recursive")?.checked).toBe("true");
  await app.keyboard.press("tab");
  await app.keyboard.press("space");
  expect(app.accessibility("id:toggle-recursive")?.checked).toBe("false");
  // 下一站是内嵌 Switch
  await app.keyboard.press("tab");
  await app.keyboard.press("enter");
  expect(app.accessibility("id:toggle-recursive")?.checked).toBe("true");
});

test("ToggleRow rowPress=false only the switch is a stop", async () => {
  const app = await open("./src/playground/KeyboardStory.tsx", opts);
  // rowPress=false 时只有 switch 一个可交互节点（没有再包一层 button）
  expect(app.accessibility("id:toggle-plain")?.role).toBeUndefined();
  const sw = app.accessibility("id:toggle-plain >> role:switch");
  expect(sw?.role).toBe("switch");
  expect(sw?.checked).toBe("false");
});
