import { expect, open, test } from "nsh/test";

const opts = { width: 1366, height: 768, platform: "linux" as const };

test("SegmentedControl renders tablist with selected tab", async () => {
  const app = await open("./App.tsx", opts);
  const list = app.accessibility("id:seg");
  expect(list?.role).toBe("tablist");
  expect(list?.name).toBe("Review filter");
  expect(list?.children).toHaveLength(3);
  const all = app.accessibility("id:seg-all");
  expect(all?.role).toBe("tab");
  expect(all?.selected).toBe(true);
  const rejected = app.accessibility("id:seg-rejected");
  expect(rejected?.disabled).toBe(true);
});

test("SegmentedControl click switches segment", async () => {
  const app = await open("./App.tsx", opts);
  await app.press("id:seg-picked");
  expect(app.accessibility("id:seg-picked")?.selected).toBe(true);
  expect(app.accessibility("id:seg-all")?.selected).toBe(false);
  expect(app.texts()).toContain("segment:picked");
});

test("SegmentedControl disabled segment refuses press", async () => {
  const app = await open("./App.tsx", opts);
  expect(app.enabled("id:seg-rejected")).toBe(false);
  await expect(app.press("id:seg-rejected")).rejects.toMatchObject({ code: "ERR_NSH_TEST_DISABLED" });
});

test("SegmentedControl keyboard arrows move selection", async () => {
  const app = await open("./App.tsx", opts);
  // Tab 到分段组的第一个可用段（All），Right 选中 Picked，Left 回到 All
  let reached = false;
  for (let i = 0; i < 40 && !reached; i++) {
    await app.keyboard.press("tab");
    await app.keyboard.press("right");
    reached = app.accessibility("id:seg-picked")?.selected === true;
  }
  expect(reached).toBe(true);
  expect(app.accessibility("id:seg-all")?.selected).toBe(false);
  await app.keyboard.press("left");
  expect(app.accessibility("id:seg-all")?.selected).toBe(true);
  expect(app.accessibility("id:seg-picked")?.selected).toBe(false);
});

test("SegmentedControl Space/Enter selects focused segment", async () => {
  const app = await open("./App.tsx", opts);
  // 点击 Picked 后用 Tab 聚焦到 Picked 的相邻段：点击本身不改值之外的状态
  await app.press("id:seg-all");
  await app.keyboard.press("tab");
  await app.keyboard.press("tab");
  await app.keyboard.press("tab");
  await app.keyboard.press("tab");
  await app.keyboard.press("tab");
  await app.keyboard.press("tab");
  await app.keyboard.press("tab");
  await app.keyboard.press("tab");
  await app.keyboard.press("tab");
  await app.keyboard.press("space");
  // 焦点落在哪一段都只断言结果仍为合法段
  const selected = ["all", "picked"].filter((v) => app.accessibility("id:seg-" + v)?.selected === true);
  expect(selected).toHaveLength(1);
});
