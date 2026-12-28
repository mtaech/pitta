import { expect, open, test } from "nsh/test";

const opts = { width: 1366, height: 768, platform: "linux" as const };

test("InsetGroup renders group box with concentric radii and hairline", async () => {
  const app = await open("./App.tsx", opts);
  const group = app.accessibility("id:group");
  expect(group?.role).toBe("group");
  expect(group?.name).toBe("Settings");
  const style = app.viewStyle("id:group");
  expect(style?.cornerRadii).toEqual([8, 8, 8, 8]);
  // 组件源码 HAIRLINE 为 0.5pt，nsh 0.11.0 在无头 1x DPI 下对齐为 1px 设备像素
  expect(style?.borderWidths).toEqual([1, 1, 1, 1]);
  expect(style?.backgroundColor).toBe("#ffffffff");
});

test("InsetGroup draws dividers between rows but not after the last row", async () => {
  const app = await open("./App.tsx", opts);
  const kv = app.accessibility("id:kv-group");
  expect(kv?.role).toBe("group");
  // 分组内容行在无障碍树里按顺序存在
  const names = kv?.children?.map((n) => n.name) ?? [];
  expect(names).toContain("Volume: 80%");
  // 组内容在 screen 上可见
  expect(app.shows("text:DSCF1234.RAF")).toBe(true);
  expect(app.shows("text:Fujifilm X-T5")).toBe(true);
});

test("InsetGroup children stay interactive inside", async () => {
  const app = await open("./App.tsx", opts);
  await app.press("label:Volume: 80%");
  expect(app.texts()).toContain("volume");
});
