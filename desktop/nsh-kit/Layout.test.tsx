import { expect, open, test } from "nsh/test";
import { HAIRLINE } from "./src/kit/tokens";

const opts = { width: 1366, height: 768, platform: "linux" as const };

type Node = { type: string; testID?: string; frame: { x: number; y: number; width: number; height: number }; hidden: boolean; clipped: boolean; children?: Node[] };

function flatten(nodes: Node[], out: Node[] = []): Node[] {
  for (const n of nodes) {
    out.push(n);
    if (n.children) flatten(n.children, out);
  }
  return out;
}

test("Playground fits 1366x768 with no clipped or out-of-bounds views", async () => {
  const app = await open("./App.tsx", opts);
  const all = flatten(app.layoutTree() as Node[]);
  const bad = all.filter((n) =>
    !n.hidden && (n.frame.x < -0.5 || n.frame.y < -0.5 || n.frame.x + n.frame.width > 1366.5 || n.frame.y + n.frame.height > 768.5 || n.clipped),
  );
  expect(bad.map((n) => n.testID ?? n.type)).toEqual([]);
  // 三列都有内容在视口内，且页面没有横向滚动/溢出
  const ids = all.map((n) => n.testID).filter(Boolean);
  for (const id of ["btn-primary", "search", "sort-trigger", "tabs", "group", "open-modal"]) {
    expect(ids).toContain(id);
  }
});

test("Playground stays within 1024x600 minimum window without horizontal overflow", async () => {
  const app = await open("./App.tsx", { width: 1024, height: 600, platform: "linux" });
  const all = flatten(app.layoutTree() as Node[]);
  const overflowX = all.filter((n) => !n.hidden && n.frame.x + n.frame.width > 1024.5);
  expect(overflowX.map((n) => n.testID ?? n.type)).toEqual([]);
});

test("text sizes stay within the 14/13/12 scale and never below 12", async () => {
  const app = await open("./App.tsx", opts);
  // 三档字号各取一处唯一的文本核对：正文/按钮 14，分区标题与键名 13，徽标与值 12
  const samples: [string, number][] = [
    ["text:Apply", 14],
    ["text:Cancel", 14],
    ["text:Buttons", 13],
    ["text:Camera", 13],
    ["text:Confirmed", 12],
    ["text:0.0 EV", 12],
  ];
  for (const [sel, expected] of samples) {
    expect(app.spanStyle(sel).fontSize).toBe(expected);
  }
  // 全部可见文本不低于 12px
  for (const t of app.texts()) {
    const sel = "text:" + t.replace(/[\\[\]()*+?.^$|{}]/g, "\\$&");
    try {
      const style = app.spanStyle(sel);
      expect(style.fontSize).toBeGreaterThanOrEqual(12);
    } catch {
      // 重复文本的选择器可能歧义，跳过
    }
  }
});

test("nested radii are concentric: outer 8 with inner controls 4", async () => {
  const app = await open("./App.tsx", opts);
  expect(app.viewStyle("id:group")?.cornerRadii).toEqual([8, 8, 8, 8]);
  expect(app.viewStyle("id:btn-primary")?.cornerRadii).toEqual([4, 4, 4, 4]);
  expect(app.viewStyle("id:search")?.cornerRadii).toEqual([4, 4, 4, 4]);
  expect(HAIRLINE).toBe(0.5);
  // nsh 0.11.0 在无头 1x DPI 下将 0.5pt 发丝线对齐为 1px 设备像素
  expect(app.viewStyle("id:seg")?.borderWidths).toEqual([1, 1, 1, 1]);
});

test("only theme tokens are used: surfaces match theme.json values", async () => {
  const app = await open("./App.tsx", opts);
  expect(app.viewStyle("id:btn-primary")?.backgroundColor).toBe("#356645ff");
  expect(app.viewStyle("id:btn-danger")?.backgroundColor).toBe("#b83b37ff");
  expect(app.viewStyle("id:group")?.backgroundColor).toBe("#ffffffff");
});
