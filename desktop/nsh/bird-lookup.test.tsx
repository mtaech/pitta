// 独立「鸟名速查词典」弹窗测试：纯函数单测、多维防抖检索、命名体系切换、一键复制、快捷入口与 1366x768 布局检查。
import { expect, open, test } from "nsh/test";
import {
  formatCandidateMeta,
  formatOrderFamily,
  lookupProtectionTone,
} from "./src/shell/dialogs/BirdLookupDialog";
import { shellUi } from "./src/shell/state";

type Node = {
  testID?: string;
  type: string;
  frame: { x: number; y: number; width: number; height: number };
  hidden: boolean;
  clipped: boolean;
  children?: Node[];
};

function flatten(nodes: Node[], out: Node[] = []): Node[] {
  for (const n of nodes) {
    out.push(n);
    if (n.children) flatten(n.children, out);
  }
  return out;
}

const WIDE = { width: 1366, height: 768, platform: "linux" as const };

const SAMPLE_BIRDS = [
  {
    speciesKey: "alcedo_atthis",
    cnName: "普通翠鸟",
    enName: "Common Kingfisher",
    displayName: "普通翠鸟",
    scientificName: "Alcedo atthis",
    pinyin: "putongcuiniao",
    pinyinInitials: "ptcn",
    ebirdCode6: "comkin1",
    bandingCode4: "COKI",
    orderName: "佛法僧目",
    familyName: "翠鸟科",
    protection: null,
    iucn: "LC",
    summary: "体小而羽色艳丽，常栖于水边枝头伺机俯冲捕鱼。",
  },
  {
    speciesKey: "nipponia_nippon",
    cnName: "朱鹮",
    enName: "Crested Ibis",
    displayName: "朱鹮",
    scientificName: "Nipponia nippon",
    pinyin: "zhuhuan",
    pinyinInitials: "zh",
    ebirdCode6: "creibi1",
    bandingCode4: "CRIB",
    orderName: "鹈形目",
    familyName: "鹮科",
    protection: "国家一级",
    iucn: "EN",
    summary: "珍稀涉禽，面部裸皮朱红色，繁殖期羽色呈淡粉红。",
  },
];

test("BirdLookup pure formatting helpers avoid middle dot and map protection tones", () => {
  expect(lookupProtectionTone("国家一级")).toBe("danger");
  expect(lookupProtectionTone("国家二级")).toBe("warning");
  expect(lookupProtectionTone("三有")).toBe("info");
  expect(lookupProtectionTone(null)).toBe("neutral");

  const meta = formatCandidateMeta(SAMPLE_BIRDS[0]);
  expect(meta).toBe("Alcedo atthis / comkin1");
  expect(meta.includes("·")).toBe(false);

  const tax = formatOrderFamily("佛法僧目", "翠鸟科");
  expect(tax).toBe("佛法僧目 / 翠鸟科");
  expect(tax.includes("·")).toBe(false);
  expect(formatOrderFamily("", "")).toBe("未知");
});

test("BirdLookupDialog opens from shortcut/button, supports debounced search, taxonomy switch, copy and fits 1366x768", async () => {
  shellUi.birdLookupOpen.set(false);
  const searchCalls: { query: string; taxonomy: string }[] = [];
  const copiedTexts: string[] = [];

  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      nsh: {
        "Clipboard.writeText": async (text: string) => {
          copiedTexts.push(text);
          return "written";
        },
      },
      "pitta-native": {
        "StateApi.birdLookupSearch": (q: string, tax: string) => {
          searchCalls.push({ query: q, taxonomy: tax });
          const needle = q.trim().toLowerCase();
          const matched = SAMPLE_BIRDS.filter((b) => {
            if (!needle) return true;
            return (
              b.cnName.toLowerCase().includes(needle) ||
              b.enName.toLowerCase().includes(needle) ||
              b.scientificName.toLowerCase().includes(needle) ||
              b.pinyin.includes(needle) ||
              b.pinyinInitials.includes(needle) ||
              b.ebirdCode6.includes(needle)
            );
          }).map((b) => ({
            ...b,
            displayName: tax === "scientific" ? b.scientificName : tax === "clements" ? b.enName : b.cnName,
          }));
          return { query: q, taxonomy: tax, total: matched.length, items: matched };
        },
        "StateApi.birdLookupDetail": (key: string, tax: string) => {
          const hit = SAMPLE_BIRDS.find((b) => b.speciesKey === key) ?? null;
          if (!hit) return { found: false, item: null };
          return {
            found: true,
            item: {
              ...hit,
              displayName: tax === "scientific" ? hit.scientificName : tax === "clements" ? hit.enName : hit.cnName,
            },
          };
        },
      },
    },
  } as any);

  try {
    // 通过顶部「观鸟」菜单打开
    await app.press("id:menu-birding");
    await app.waitFor("id:menu-birding-popover", { timeout: 3000 });
    await app.press("id:header-bird-lookup");
    await app.waitFor("id:bird-lookup-dialog", { timeout: 5000 });
    await app.waitFor("id:bird-lookup-item-0", { timeout: 3000 });
    expect(app.shows("id:bird-lookup-item-0")).toBe(true);
    expect(app.shows("id:bird-lookup-item-1")).toBe(true);
    expect(app.texts()).toContain("普通翠鸟");
    expect(app.texts()).toContain("Alcedo atthis");

    // 1366x768 无溢出校验
    const box = flatten(app.layoutTree() as Node[]).find((n) => n.testID === "bird-lookup-dialog")!;
    expect(box).toBeDefined();
    expect(box.frame.x >= -0.5 && box.frame.y >= -0.5 && box.frame.x + box.frame.width <= 1366.5 && box.frame.y + box.frame.height <= 768.5).toBe(true);

    // 切换命名体系为 eBird (clements)
    await app.press("id:bird-lookup-tax-clements");
    await app.wait(80);
    expect(searchCalls.some((c) => c.taxonomy === "clements")).toBe(true);

    // 防抖按 eBird 码检索朱鹮
    await app.type("id:bird-lookup-search-input", "creibi1");
    await app.waitUntil(() => !app.shows("id:bird-lookup-item-1"), { timeout: 3000 });
    expect(searchCalls.some((c) => c.query === "creibi1")).toBe(true);
    expect(app.shows("id:bird-lookup-item-0")).toBe(true);
    expect(app.shows("id:bird-lookup-item-1")).toBe(false);
    expect(app.texts()).toContain("朱鹮");
    expect(app.texts()).toContain("国家一级");
    expect(app.texts()).toContain("鹈形目 / 鹮科");

    // 一键复制中文名、英文名、学名
    await app.press("id:bird-lookup-copy-cn");
    await app.press("id:bird-lookup-copy-en");
    await app.press("id:bird-lookup-copy-sci");
    await app.wait(80);
    expect(copiedTexts).toContain("朱鹮");
    expect(copiedTexts).toContain("Crested Ibis");
    expect(copiedTexts).toContain("Nipponia nippon");

    // Esc 关闭
    await app.keyboard.press("escape");
    await app.waitFor("id:bird-lookup-dialog", { state: "gone", timeout: 5000 });

    // 全局快捷键 Ctrl+Shift+D 再次打开
    await app.keyboard.press("mod+shift+d");
    await app.waitFor("id:bird-lookup-dialog", { timeout: 5000 });
    await app.press("id:bird-lookup-dialog-cancel");
    await app.waitFor("id:bird-lookup-dialog", { state: "gone", timeout: 5000 });
  } finally {
    shellUi.birdLookupOpen.set(false);
  }
});

test("BirdLookupDialog integrates live with native Rust StateApi.birdLookupSearch", async () => {
  shellUi.birdLookupOpen.set(false);
  const app = await open("./App.tsx", WIDE);
  try {
    await app.press("id:menu-birding");
    await app.waitFor("id:menu-birding-popover", { timeout: 3000 });
    await app.press("id:header-bird-lookup");
    await app.waitFor("id:bird-lookup-dialog", { timeout: 5000 });
    await app.type("id:bird-lookup-search-input", "Alcedo atthis");
    await app.waitFor("id:bird-lookup-item-0", { timeout: 3000 });
    expect(app.texts().some((t) => t.includes("Alcedo atthis"))).toBe(true);
    await app.press("id:bird-lookup-tax-scientific");
    await app.wait(100);
    expect(app.shows("id:bird-lookup-detail")).toBe(true);
  } finally {
    shellUi.birdLookupOpen.set(false);
  }
});
