import { expect, open, test } from "nsh/test";

const opts = { width: 1366, height: 768, platform: "linux" as const };

test("IconButton renders labeled icon and selected state", async () => {
  const app = await open("./App.tsx", opts);
  const add = app.accessibility("id:ib-plus");
  expect(add?.role).toBe("button");
  expect(add?.name).toBe("Add");
  const fav = app.accessibility("id:ib-star");
  expect(fav?.name).toBe("Favorite");
  expect(fav?.selected).toBe(true);
  const favStyle = app.viewStyle("id:ib-star");
  expect(favStyle?.backgroundColor).toBe("#3566451a");
  // 组件源码 HAIRLINE 为 0.5pt，nsh 0.11.0 在无头 1x DPI 下对齐为 1px 设备像素
  expect(app.viewStyle("id:ib-star")?.borderWidths).toEqual([1, 1, 1, 1]);
  expect(favStyle?.cornerRadii).toEqual([4, 4, 4, 4]);
});

test("IconButton press triggers action and disabled refuses", async () => {
  const app = await open("./App.tsx", opts);
  await app.press("id:ib-plus");
  expect(app.texts()).toContain("plus");
  await app.press("id:ib-star");
  expect(app.texts()).toContain("favorite");
  expect(app.enabled("id:ib-off")).toBe(false);
  await expect(app.press("id:ib-off")).rejects.toMatchObject({ code: "ERR_NSH_TEST_DISABLED" });
});

test("IconButton has no visible text, only accessibility label", async () => {
  const app = await open("./App.tsx", opts);
  const add = app.accessibility("id:ib-plus");
  expect(add?.label).toBe("Add");
  // 图标是装饰，不会出现在屏幕文字里
  expect(app.texts()).not.toContain("plus");
});
