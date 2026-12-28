import { expect, open, test } from "nsh/test";

const opts = { width: 1366, height: 768, platform: "linux" as const };

test("Hint tooltip shows label after hover delay", async () => {
  const app = await open("./App.tsx", opts);
  // IconButton "Add" 的 tooltip 是 Hint 封装
  expect(app.shows("text:Add")).toBe(false);
  await app.hover("id:ib-plus");
  await app.waitFor("text:Add", { timeout: 3000 });
  expect(app.shows("text:Add")).toBe(true);
});

test("Hint tooltip follows hover leave", async () => {
  const app = await open("./App.tsx", opts);
  await app.hover("id:ib-plus");
  await app.waitFor("text:Add", { timeout: 3000 });
  await app.hover("id:btn-primary");
  await app.waitFor("text:Add", { state: "gone", timeout: 3000 });
});

test("Button hint renders tooltip on hover", async () => {
  const app = await open("./App.tsx", opts);
  await app.hover("id:ib-star");
  await app.waitFor("text:Favorite", { timeout: 3000 });
});
