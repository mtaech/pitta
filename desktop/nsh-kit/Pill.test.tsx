import { expect, open, test } from "nsh/test";

const opts = { width: 1366, height: 768, platform: "linux" as const };

test("Pill renders label, count and selected state", async () => {
  const app = await open("./App.tsx", opts);
  const all = app.accessibility("id:pill-all");
  expect(all?.role).toBe("button");
  expect(all?.name).toBe("All 128");
  expect(all?.selected).toBe(true);
  const picked = app.accessibility("id:pill-picked");
  expect(picked?.name).toBe("Picked 19");
  expect(picked?.selected).toBe(false);
});

test("Pill click selects and updates state", async () => {
  const app = await open("./App.tsx", opts);
  await app.press("id:pill-picked");
  expect(app.accessibility("id:pill-picked")?.selected).toBe(true);
  expect(app.accessibility("id:pill-all")?.selected).toBe(false);
  // 独立可点击 pill
  await app.press("id:pill-click");
  expect(app.texts()).toContain("pill");
});

test("Pill without onPress is read-only text with count", async () => {
  const app = await open("./App.tsx", opts);
  const rate = app.accessibility("id:pill-rate");
  expect(rate?.role).toBe("text");
  expect(rate?.name).toBe("Rating 4");
  expect(app.texts()).toContain("4");
});

test("Pill remove button fires onRemove without selecting", async () => {
  const app = await open("./App.tsx", opts);
  expect(app.accessibility("label:Remove RAW")?.role).toBe("button");
  expect(app.accessibility("label:Remove RAW")?.name).toBe("Remove RAW");
  await app.press("label:Remove RAW");
  await app.waitFor("text:RAW", { state: "gone" });
  expect(app.shows("text:RAW")).toBe(false);
});
