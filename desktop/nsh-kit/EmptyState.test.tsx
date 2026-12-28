import { expect, open, test } from "nsh/test";

const opts = { width: 1366, height: 768, platform: "linux" as const };

test("EmptyState shows title, description and action", async () => {
  const app = await open("./App.tsx", opts);
  const state = app.accessibility('role:status');
  expect(state?.label).toBe("No photos selected. Choose a folder to start culling");
  expect(app.texts()).toContain("No photos selected");
  expect(app.texts()).toContain("Choose a folder to start culling");
  expect(app.accessibility("id:open-modal")?.role).toBe("button");
  expect(app.accessibility("id:open-modal")?.name).toBe("Import folder");
});

test("EmptyState action opens the modal", async () => {
  const app = await open("./App.tsx", opts);
  expect(app.shows("text:Delete 3 photos?")).toBe(false);
  await app.press("id:open-modal");
  await app.waitFor("text:Delete 3 photos?");
});
