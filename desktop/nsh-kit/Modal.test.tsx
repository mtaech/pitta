import { expect, open, test } from "nsh/test";

const opts = { width: 1366, height: 768, platform: "linux" as const };

test("Modal is hidden until opened", async () => {
  const app = await open("./App.tsx", opts);
  expect(app.shows("text:Delete 3 photos?")).toBe(false);
  expect(app.accessibility("id:modal")).toBeNull();
});

test("Modal opens with dialog role, title, description and actions", async () => {
  const app = await open("./App.tsx", opts);
  await app.press("id:open-modal");
  await app.waitFor("text:Delete 3 photos?");
  const dialog = app.accessibility("role:dialog");
  expect(dialog?.name).toBe("Delete 3 photos?");
  expect(dialog?.description).toBe("They move to the trash and can be restored from there.");
  expect(app.accessibility("id:modal-cancel")?.name).toBe("Cancel");
  expect(app.accessibility("id:modal-confirm")?.name).toBe("Delete");
  // 模态内容可见且位于视口内
  const box = app.layout("id:modal");
  expect(box).not.toBeNull();
  expect(box!.width).toBeGreaterThan(0);
  expect(box!.height).toBeGreaterThan(0);
  expect(box!.clipped ?? false).toBe(false);
});

test("Modal confirm closes and reports action", async () => {
  const app = await open("./App.tsx", opts);
  await app.press("id:open-modal");
  await app.waitFor("text:Delete 3 photos?");
  await app.press("id:modal-confirm");
  await app.waitFor("text:Delete 3 photos?", { state: "gone" });
  expect(app.texts()).toContain("deleted");
});

test("Modal cancel closes without action", async () => {
  const app = await open("./App.tsx", opts);
  await app.press("id:open-modal");
  await app.press("id:modal-cancel");
  await app.waitFor("text:Delete 3 photos?", { state: "gone" });
  expect(app.texts()).not.toContain("deleted");
});

test("Modal Escape closes via onCancel", async () => {
  const app = await open("./App.tsx", opts);
  await app.press("id:open-modal");
  await app.waitFor("text:Delete 3 photos?");
  await app.keyboard.press("escape");
  await app.waitFor("text:Delete 3 photos?", { state: "gone" });
  expect(app.texts()).not.toContain("deleted");
});

test("Modal content is toggleable inside dialog", async () => {
  const app = await open("./App.tsx", opts);
  await app.press("id:open-modal");
  await app.waitFor("text:Delete 3 photos?");
  expect(app.accessibility("id:modal-remember")?.checked).toBe("false");
  await app.press("id:modal-remember");
  expect(app.accessibility("id:modal-remember")?.checked).toBe("true");
});
