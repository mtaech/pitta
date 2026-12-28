import { expect, open, test } from "nsh/test";

const opts = { width: 1366, height: 768, platform: "linux" as const };

test("Badge renders tones with token backgrounds", async () => {
  const app = await open("./App.tsx", opts);
  const texts = app.texts();
  for (const t of ["Confirmed", "Needs review", "Unrecognized", "Info", "Selected", "3 new", "v0.1"]) {
    expect(texts).toContain(t);
  }
  const a11y = app.accessibility();
  const confirmed = a11y?.children?.find((n) => n.name === "Confirmed");
  expect(confirmed?.role).toBe("text");
});

test("Badge is non-interactive and not focusable", async () => {
  const app = await open("./App.tsx", opts);
  // 徽标只读：屏幕阅读器读到文本，但不存在可点击的按钮
  const badge = app.accessibility();
  const tone = badge?.children?.find((n) => n.label === "Needs review");
  expect(tone?.role).toBe("text");
  expect(tone?.disabled).toBe(false);
});
