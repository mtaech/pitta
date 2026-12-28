import { expect, open, test } from "nsh/test";

const opts = { width: 1366, height: 768, platform: "linux" as const };

test("CompositeInput types text and updates value", async () => {
  const app = await open("./App.tsx", opts);
  expect(app.texts()).toContain("empty");
  await app.type("id:search-input", "sparrow");
  expect(app.value("id:search-input")).toBe("sparrow");
  expect(app.texts()).toContain("sparrow");
});

test("CompositeInput clear button empties value and hides itself", async () => {
  const app = await open("./App.tsx", opts);
  await app.type("id:search-input", "owl");
  expect(app.shows("id:search-clear")).toBe(true);
  await app.press("id:search-clear");
  expect(app.value("id:search-input")).toBe("");
  expect(app.texts()).toContain("empty");
  expect(app.shows("id:search-clear")).toBe(false);
});

test("CompositeInput Esc clears non-empty text", async () => {
  const app = await open("./App.tsx", opts);
  await app.type("id:search-input", "wren");
  await app.keyboard.press("escape");
  expect(app.value("id:search-input")).toBe("");
  expect(app.texts()).toContain("empty");
});

test("CompositeInput input is named for assistive tech", async () => {
  const app = await open("./App.tsx", opts);
  const input = app.accessibility("id:search-input");
  expect(input?.label).toBe("Search species");
});
