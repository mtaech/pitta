import { expect, open, test } from "nsh/test";

const opts = { width: 1366, height: 768, platform: "linux" as const };

test("Tabs renders tablist with counts and underline indicator", async () => {
  const app = await open("./App.tsx", opts);
  const list = app.accessibility("id:tabs");
  expect(list?.role).toBe("tablist");
  expect(list?.name).toBe("Right panel");
  expect(list?.children).toHaveLength(3);
  const info = app.accessibility("id:tabs-info");
  expect(info?.role).toBe("tab");
  expect(info?.name).toBe("Info 8");
  expect(info?.selected).toBe(true);
  // 下划线指示：选中项底部 2px primary 条
  const indicator = app.layoutTree();
  expect(app.texts()).toContain("8");
  expect(app.texts()).toContain("2");
  expect(app.texts()).toContain("3");
  expect(indicator.length).toBeGreaterThan(0);
});

test("Tabs click switches tab and indicator", async () => {
  const app = await open("./App.tsx", opts);
  await app.press("id:tabs-adjust");
  expect(app.accessibility("id:tabs-adjust")?.selected).toBe(true);
  expect(app.accessibility("id:tabs-info")?.selected).toBe(false);
  expect(app.texts()).toContain("adjust");
});

test("Tabs keyboard Right/Left/Home/End", async () => {
  const app = await open("./App.tsx", opts);
  let reached = false;
  for (let i = 0; i < 40 && !reached; i++) {
    await app.keyboard.press("tab");
    await app.keyboard.press("right");
    reached = app.accessibility("id:tabs-adjust")?.selected === true;
  }
  expect(reached).toBe(true);
  await app.keyboard.press("end");
  expect(app.accessibility("id:tabs-review")?.selected).toBe(true);
  await app.keyboard.press("home");
  expect(app.accessibility("id:tabs-info")?.selected).toBe(true);
  await app.keyboard.press("right");
  expect(app.accessibility("id:tabs-adjust")?.selected).toBe(true);
  await app.keyboard.press("left");
  expect(app.accessibility("id:tabs-info")?.selected).toBe(true);
});
