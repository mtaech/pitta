import { expect, open, test } from "nsh/test";

const opts = { width: 1366, height: 768, platform: "linux" as const };

test("Button renders four variants with distinct token colors", async () => {
  const app = await open("./App.tsx", opts);
  expect(app.texts()).toContain("Apply");
  const primary = app.viewStyle("id:btn-primary");
  const secondary = app.viewStyle("id:btn-secondary");
  const ghost = app.viewStyle("id:btn-ghost");
  const danger = app.viewStyle("id:btn-danger");
  expect(primary?.backgroundColor).toBe("#356645ff");
  expect(secondary?.backgroundColor).toBe("#f2f1ecff");
  expect(ghost?.backgroundColor).toBeUndefined();
  expect(danger?.backgroundColor).toBe("#b83b37ff");
  // 发丝线：组件源码 HAIRLINE 为 0.5pt，nsh 0.11.0 在无头 1x DPI 下对齐为 1px 设备像素
  expect(app.viewStyle("id:btn-secondary")?.borderWidths).toEqual([1, 1, 1, 1]);
  expect(secondary?.cornerRadii).toEqual([4, 4, 4, 4]);
});

test("Button press fires onPress and updates last action", async () => {
  const app = await open("./App.tsx", opts);
  expect(app.texts()).toContain("none");
  await app.press("id:btn-primary");
  expect(app.texts()).toContain("primary");
  await app.press("id:btn-danger");
  expect(app.texts()).toContain("danger");
  await app.press("id:btn-ghost");
  expect(app.texts()).toContain("ghost");
});

test("Button disabled ignores press and reports disabled state", async () => {
  const app = await open("./App.tsx", opts);
  expect(app.enabled("id:btn-disabled")).toBe(false);
  await expect(app.press("id:btn-disabled")).rejects.toMatchObject({ code: "ERR_NSH_TEST_DISABLED" });
  const a11y = app.accessibility("id:btn-disabled");
  expect(a11y?.role).toBe("button");
  expect(a11y?.disabled).toBe(true);
  expect(app.texts()).toContain("none");
});

test("Button busy exposes busy state to assistive tech", async () => {
  const app = await open("./App.tsx", opts);
  const a11y = app.accessibility("id:btn-busy");
  expect(a11y?.role).toBe("button");
  expect(a11y?.name).toBe("Saving");
  expect(a11y?.busy).toBe(true);
});

test("Button keyboard activation via Enter and Space", async () => {
  const app = await open("./App.tsx", opts);
  // Tab 进入第一个按钮（header 不是可聚焦项，第一个可聚焦是 Quick pill）
  await app.keyboard.press("tab");
  await app.keyboard.press("tab");
  await app.keyboard.press("enter");
  expect(app.texts()).toContain("primary");
  await app.keyboard.press("tab");
  await app.keyboard.press("space");
  expect(app.texts()).toContain("secondary");
});

test("Button and Pill reactively update colors on dark/light colorScheme switch", async () => {
  const app = await open("./App.tsx", opts);
  const lightPrimary = app.viewStyle("id:btn-primary")?.backgroundColor;
  const lightSecondary = app.viewStyle("id:btn-secondary")?.backgroundColor;
  const lightDanger = app.viewStyle("id:btn-danger")?.backgroundColor;
  const lightPill = app.viewStyle("id:pill-all")?.backgroundColor;
  expect(lightPrimary).toBe("#356645ff");
  expect(lightSecondary).toBe("#f2f1ecff");
  expect(lightDanger).toBe("#b83b37ff");

  await app.setColorScheme("dark");
  await app.wait(50);
  const darkPrimary = app.viewStyle("id:btn-primary")?.backgroundColor;
  const darkSecondary = app.viewStyle("id:btn-secondary")?.backgroundColor;
  const darkDanger = app.viewStyle("id:btn-danger")?.backgroundColor;
  const darkPill = app.viewStyle("id:pill-all")?.backgroundColor;
  expect(darkPrimary).not.toBe(lightPrimary);
  expect(darkSecondary).not.toBe(lightSecondary);
  expect(darkDanger).not.toBe(lightDanger);
  expect(darkPill).not.toBe(lightPill);

  await app.setColorScheme("light");
  await app.wait(50);
  expect(app.viewStyle("id:btn-primary")?.backgroundColor).toBe(lightPrimary);
  expect(app.viewStyle("id:btn-secondary")?.backgroundColor).toBe(lightSecondary);
  expect(app.viewStyle("id:btn-danger")?.backgroundColor).toBe(lightDanger);
  expect(app.viewStyle("id:pill-all")?.backgroundColor).toBe(lightPill);
});
