#!/usr/bin/env python3
"""从 photo-ui 源码提取 116 个动作与 138 条键位，生成 src/shell/keymap/actions.ts 与 bindings.ts。

用法：python3 scripts/extract-keymap.py <photo-ui/src 目录> <nsh-keymap 根目录>
"""
import json
import re
import sys


def extract_actions(src: str):
    a = open(f"{src}/actions.rs", encoding="utf-8").read()
    i = a.index("pitta,") + len("pitta,")
    j = i
    depth = 0
    while True:
        c = a[j]
        if c == "[":
            depth += 1
        elif c == "]":
            depth -= 1
            if depth == 0:
                break
        j += 1
    body = a[i + 1 : j]
    groups = []
    cur = None
    for line in body.split("\n"):
        st = line.strip()
        if st.startswith("//"):
            cur = {"comment": st[2:].strip(), "names": []}
            groups.append(cur)
        elif st and st != "[":
            cur["names"].append(st.rstrip(",").strip())
    return groups


def extract_bindings(src: str):
    s = open(f"{src}/app.rs", encoding="utf-8").read()
    i = s.index("KeyBinding::new")
    seg = s[i : s.index("]);", i)]
    rows = re.findall(r'KeyBinding::new\("([^"]+)",\s*(\w+),\s*(?:None|Some\("([^"]+)"\))\)', seg)
    return [{"keystroke": k, "action": a, "context": c or "Global"} for k, a, c in rows]


GROUP_LABELS = {
    "导航与视图": ("nav", "导航与视图"),
    "标记": ("mark", "标记与连拍选优"),
    "识别与叠加": ("recognize", "识别与叠加"),
    "预览显示人机工程": ("viewing", "预览显示人机工程"),
    "BioCLIP": ("semantic", "BioCLIP 语义检索"),
    "调整参数的复制": ("adjust-copy", "调整参数复制粘贴"),
    "调整微调": ("exposure", "曝光微调"),
    "选择与面板与系统": ("select", "选择与撤销"),
    "剪贴板": ("system", "面板与系统"),
    "导出": ("export", "导出"),
    "「保存到电脑」": ("copy-to-disk", "保存到电脑"),
    "群鸟多主体校核台": ("review", "群鸟多主体校核台"),
    "裁切与拉直": ("crop", "裁切与拉直"),
}

CONTEXT_ORDER = [
    "Global",
    "PhotoBrowser",
    "CropOverlay",
    "SubjectReview",
    "ImportGrid",
    "QuickIdentifyDialog",
    "QuickIdentifyModal",
    "ImportDialog",
]


def main():
    src = sys.argv[1]
    root = sys.argv[2]
    groups = extract_actions(src)
    acts = []
    for g in groups:
        for key, (gid, _label) in GROUP_LABELS.items():
            if g["comment"].startswith(key):
                acts.extend({"name": n, "group": gid} for n in g["names"])
                break
        else:
            if g["names"]:
                raise SystemExit(f"未分类的动作分组: {g['comment']}")
    binds = extract_bindings(src)
    assert len(acts) == 116, len(acts)
    assert len(binds) == 138, len(binds)
    assert set(b["context"] for b in binds) <= set(CONTEXT_ORDER)

    out = []
    out.append("// 自动生成，请勿手改；来源 desktop/crates/photo-ui/src/actions.rs（116 个动作）与 app.rs::register_keybindings（138 条键位）。")
    out.append("// 重新生成：python3 scripts/extract-keymap.py ../crates/photo-ui/src .")
    out.append("")
    out.append("export type ActionGroup =")
    ids = []
    for g in groups:
        for key, (gid, label) in GROUP_LABELS.items():
            if g["comment"].startswith(key) and gid not in ids:
                ids.append(gid)
                out.append(f'  | "{gid}" // {label}')
    out.append("")
    out.append("/** 116 个动作名（与 Rust actions! 宏声明一一对应）。 */")
    out.append("export const ACTION_NAMES = [")
    out.extend(f'  "{a["name"]}",' for a in acts)
    out.append("] as const;")
    out.append("")
    out.append("export type ActionName = (typeof ACTION_NAMES)[number];")
    out.append("")
    out.append("/** 动作分组与中文名，供命令面板与测试展示。 */")
    out.append("export const ACTION_GROUPS: Record<ActionGroup, { label: string; actions: ActionName[] }> = {")
    for gid in ids:
        label = next(l for _, (x, l) in GROUP_LABELS.items() if x == gid)
        names = ', '.join(f'"{a["name"]}"' for a in acts if a["group"] == gid)
        out.append(f'  "{gid}": {{ label: "{label}", actions: [{names}] }},')
    out.append("};")
    open(f"{root}/src/shell/keymap/actions.ts", "w", encoding="utf-8").write("\n".join(out) + "\n")

    out = []
    out.append("// 自动生成，请勿手改；来源 desktop/crates/photo-ui/src/app.rs::register_keybindings（138 条键位）。")
    out.append("// 重新生成：python3 scripts/extract-keymap.py ../crates/photo-ui/src .")
    out.append('import type { ActionName } from "./actions";')
    out.append("")
    out.append("/** 键位上下文：全局 + 7 个叠层上下文。 */")
    out.append("export type KeyContext =")
    out.extend(f'  | "{c}"' for c in CONTEXT_ORDER)
    out[-1] = out[-1] + ";"
    out.append("")
    out.append("export const KEY_CONTEXTS: readonly KeyContext[] = [")
    out.extend(f'  "{c}",' for c in CONTEXT_ORDER)
    out.append("];")
    out.append("")
    out.append("export interface KeyBinding {")
    out.append("  keystroke: string;")
    out.append("  action: ActionName;")
    out.append("  context: KeyContext;")
    out.append("}")
    out.append("")
    out.append("/** 138 条绑定，按 register_keybindings 的源码顺序。 */")
    out.append("export const KEY_BINDINGS: readonly KeyBinding[] = [")
    out.extend(f'  {{ keystroke: "{b["keystroke"]}", action: "{b["action"]}", context: "{b["context"]}" }},' for b in binds)
    out.append("];")
    open(f"{root}/src/shell/keymap/bindings.ts", "w", encoding="utf-8").write("\n".join(out) + "\n")
    print(f"actions={len(acts)} bindings={len(binds)}")


if __name__ == "__main__":
    main()
