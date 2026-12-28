import { expect, open, test } from "nsh/test";

const opts = { width: 1366, height: 768, platform: "linux" as const };

test("Dropdown trigger shows current value and popup state", async () => {
  const app = await open("./App.tsx", opts);
  const trigger = app.accessibility("id:sort-trigger");
  expect(trigger?.role).toBe("button");
  expect(trigger?.name).toBe("Sort: File name");
  expect(trigger?.expanded).toBe(false);
});

test("Dropdown opens menu and selecting an option updates value", async () => {
  const app = await open("./App.tsx", opts);
  await app.press("id:sort-trigger");
  await app.waitFor("role:menuitemcheckbox[Capture time]");
  const checkedBefore = app.accessibility("role:menu")?.children?.find((n) => n.name === "File name");
  expect(checkedBefore?.checked).toBe("true");
  await app.press("role:menuitemcheckbox[Capture time]");
  expect(app.accessibility("id:sort-trigger")?.name).toBe("Sort: Capture time");
  expect(app.shows("role:menuitemcheckbox[Capture time]")).toBe(false);
  expect(app.texts()).toContain("sort:time");
});

test("Dropdown Escape closes without changing value", async () => {
  const app = await open("./App.tsx", opts);
  await app.press("id:sort-trigger");
  await app.waitFor("text:File size");
  await app.keyboard.press("escape");
  await app.waitFor("text:File size", { state: "gone" });
  expect(app.accessibility("id:sort-trigger")?.name).toBe("Sort: File name");
});

test("Dropdown trailing destructive item reports separate action", async () => {
  const app = await open("./App.tsx", opts);
  await app.press("id:sort-trigger");
  await app.waitFor("role:menuitem[Delete preset]");
  await app.press("role:menuitem[Delete preset]");
  expect(app.texts()).toContain("delete");
  expect(app.texts()).toContain("name");
});
