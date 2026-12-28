import { expect, open, test } from "nsh/test";

const opts = { width: 1366, height: 768, platform: "linux" as const };

test("KeyValueRow renders key and value", async () => {
  const app = await open("./App.tsx", opts);
  expect(app.texts()).toContain("DSCF1234.RAF");
  expect(app.texts()).toContain("Fujifilm X-T5");
  expect(app.texts()).toContain("Volume");
  expect(app.texts()).toContain("80%");
  // 键栏 13pt，值 14pt
  expect(app.spanStyle("text:Fujifilm X-T5").fontSize).toBe(14);
  expect(app.spanStyle("text:Camera").fontSize).toBe(13);
});

test("KeyValueRow with onPress is a button named label: value", async () => {
  const app = await open("./App.tsx", opts);
  const row = app.accessibility("label:Volume: 80%");
  expect(row?.role).toBe("button");
  expect(row?.name).toBe("Volume: 80%");
  await app.press("label:Volume: 80%");
  expect(app.texts()).toContain("volume");
});

test("KeyValueRow without onPress is plain text", async () => {
  const app = await open("./App.tsx", opts);
  expect(app.accessibility("label:Camera: Fujifilm X-T5")).toBeNull();
});
