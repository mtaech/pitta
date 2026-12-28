// 命令面板（Ctrl+K）：nsh-longbridge 的 Command 组件提供检索框、上下选择、Enter 执行与 Esc 关闭语义。
// 支持中文标签拼音首字母检索、最近使用命令置顶、以及不可用命令的禁用原因展示。
import { Storage, Text, View, signal, token } from "nsh";
import { Command, Kbd, type CommandEntry, type CommandItem } from "nsh-longbridge";
import { StateApi } from "pitta-native";
import { EmptyState, Modal } from "../../kit";
import { HAIRLINE, RADIUS } from "../../kit/tokens";
import { textStyle } from "../style";
import { formatShortcutForPlatform, primaryModifierLabel } from "../platform";
import { boundKeystrokesForKey, type ActionName } from "../keymap";
import { ACTION_CATALOG } from "../keymap/catalog";
import { registeredActionsByGroup, type RegisteredAction } from "../plugins";

/** 命令面板一次执行的回调：name 为动作名，shortcut 为当前上下文下该动作的快捷键（可能为空）。 */
export type CommandPaletteExecute = (name: ActionName, shortcut: string) => void;

/** 命令可用性结果。 */
export type CommandAvailability = {
  disabled: boolean;
  reason?: string;
};

const EXT_PREFIX = "ext:";
const RECENT_STORAGE_KEY = "pitta.commandPalette.recent";
export const MAX_RECENT_COMMANDS = 5;

/** 最近执行过的命令 ID 列表（最新在前）。 */
export const recentCommandIds = signal<string[]>([]);

let recentLoaded = false;
function ensureRecentLoaded(): void {
  if (recentLoaded) return;
  recentLoaded = true;
  try {
    Storage.getItem(RECENT_STORAGE_KEY)
      .then((raw) => {
        if (!raw) return;
        const parsed = JSON.parse(raw) as unknown;
        if (Array.isArray(parsed)) {
          const valid = parsed.filter((x): x is string => typeof x === "string" && x.length > 0).slice(0, MAX_RECENT_COMMANDS);
          if (recentCommandIds().length === 0 && valid.length > 0) {
            recentCommandIds.set(valid);
          }
        }
      })
      .catch(() => {});
  } catch {
    // 测试环境 Storage 不可用时忽略
  }
}

/** 记录一条最近使用的命令并置顶（最多保留 MAX_RECENT_COMMANDS 条）。 */
export function recordRecentCommand(id: string): void {
  if (!id || id.length === 0) return;
  const next = [id, ...recentCommandIds().filter((x) => x !== id)].slice(0, MAX_RECENT_COMMANDS);
  recentCommandIds.set(next);
  try {
    Storage.setItem(RECENT_STORAGE_KEY, JSON.stringify(next)).catch(() => {});
  } catch {
    // 忽略持久化失败
  }
}

/** 清空最近命令记录（测试用）。 */
export function clearRecentCommands(): void {
  recentCommandIds.set([]);
}

/** 轻量常用汉字拼音首字母映射表（覆盖命令面板与观鸟相册高频字）。 */
const PINYIN_INITIAL_MAP: Record<string, string> = {
  // 导航/视图/放映
  上: "s", 下: "x", 一: "y", 张: "z", 第: "d", 最: "z", 后: "h", 同: "t", 组: "z", 成: "c", 员: "y",
  切: "q", 换: "h", 视: "s", 图: "t", 幻: "h", 灯: "d", 片: "p", 放: "f", 映: "y", 暂: "z", 停: "t",
  或: "h", 播: "b", 大: "d", 缩: "s", 小: "x", 取: "q", 消: "x", 返: "f", 回: "h",
  // 评分/颜色/旗标/删除
  清: "q", 除: "c", 评: "p", 分: "f", 星: "x", 二: "e", 三: "s", 四: "s", 五: "w", 标: "b",
  红: "h", 色: "s", 黄: "h", 绿: "l", 蓝: "l", 紫: "z", 为: "w", 入: "r", 选: "x", 剔: "t",
  旗: "q", 运: "y", 行: "x", 像: "x", 签: "q", 删: "s",
  // 识别/叠加/物种
  识: "s", 别: "b", 中: "z", 项: "x", 全: "q", 部: "b", 未: "w", 重: "c", 新: "x", 显: "x",
  示: "s", 隐: "y", 藏: "c", 检: "j", 测: "c", 框: "k", 对: "d", 焦: "j", 区: "q", 域: "y",
  过: "g", 曝: "p", 提: "t", 峰: "f", 值: "z", 暗: "a", 亮: "l", 物: "w", 种: "z", 校: "j",
  正: "z", 主: "z", 体: "t", 居: "j", 关: "g", 模: "m", 式: "s", 聚: "j", 索: "s", 双: "s",
  比: "b", 找: "z", 相: "x", 似: "s", 画: "h", 面: "m", 语: "y", 义: "y", 向: "x", 量: "l",
  展: "z", 开: "k", 收: "s", 起: "q", 栏: "l",
  // 调整/选择/系统
  复: "f", 制: "z", 调: "d", 整: "z", 参: "c", 数: "s", 粘: "z", 贴: "t", 光: "g", 高: "g",
  降: "j", 低: "d", 幅: "f", 撤: "c", 销: "x", 左: "z", 侧: "c", 板: "b", 右: "y", 底: "d",
  打: "d", 命: "m", 令: "l", 插: "c", 件: "j", 管: "g", 理: "l", 信: "x", 息: "x", 核: "h",
  任: "r", 务: "w", 心: "x", 扫: "s", 描: "m", 目: "m", 录: "l", 导: "d", 照: "z", 快: "k",
  速: "s", 择: "z", 文: "w", 置: "z", 设: "s", 出: "c", 保: "b", 存: "c", 到: "d", 电: "d",
  脑: "n", 始: "s", 刷: "s", 可: "k", 移: "y", 动: "d", 磁: "c", 盘: "p", 题: "t",
  // 校核/裁切/翻转
  台: "t", 候: "h", 确: "q", 认: "r", 退: "t", 裁: "c", 考: "k", 线: "x", 翻: "f", 转: "z",
  方: "f", 锁: "s", 定: "d", 例: "l", 遮: "z", 罩: "z", 拉: "l", 直: "z", 顺: "s", 时: "s",
  针: "z", 逆: "n", 旋: "x", 度: "d", 水: "s", 平: "p", 垂: "c",
  // 常用扩展词汇
  足: "z", 迹: "j", 地: "d", 名: "m", 扩: "k", 鸟: "n", 观: "g", 声: "s", 谱: "p", 批: "p",
  处: "c", 排: "p", 序: "x", 筛: "s", 格: "g", 表: "b", 反: "f", 初: "c", 查: "c",
};

/** 计算中文文本的拼音首字母串（ASCII 字母与数字原样转小写保留）。 */
export function pinyinInitials(text: string): string {
  if (!text) return "";
  let out = "";
  for (const ch of text) {
    const mapped = PINYIN_INITIAL_MAP[ch];
    if (mapped) {
      out += mapped;
    } else if (/[a-zA-Z0-9]/.test(ch)) {
      out += ch.toLowerCase();
    }
  }
  return out;
}

/** 判断查询词是否匹配标签（子串或拼音首字母子串）。 */
export function matchesPinyin(label: string, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (q === "") return true;
  if (label.toLowerCase().includes(q)) return true;
  const initials = pinyinInitials(label);
  return initials.length > 0 && initials.includes(q);
}

/** 根据当前状态快照估算内置命令是否可用及禁用原因。 */
function defaultCommandAvailability(id: string): CommandAvailability {
  if (id.startsWith(EXT_PREFIX)) return { disabled: false };
  const needsPhoto = new Set([
    "Delete",
    "Export",
    "CopyImage",
    "ToggleCropOverlay",
    "CopyAdjustments",
    "PasteAdjustments",
    "AdjustExposureUp",
    "AdjustExposureDown",
    "AdjustExposureUpCoarse",
    "AdjustExposureDownCoarse",
    "RecognizeSelected",
    "OpenSpeciesCorrect",
    "FindSimilar",
    "Rotate90Cw",
    "Rotate90Ccw",
    "FlipHorizontal",
    "FlipVertical",
    "CenterSubject",
    "ToggleRegionSelect",
  ]);
  const needsLibrary = new Set([
    "Prev",
    "Next",
    "Home",
    "End",
    "Slideshow",
    "SelectAll",
    "RecognizeAllUnrecognized",
    "ReRecognizeAll",
    "ExtractEmbeddings",
    "RunImageTaggers",
  ]);
  try {
    const api = StateApi as unknown as { shell?: () => unknown };
    if (typeof api.shell !== "function") return { disabled: false };
    const raw = api.shell() as { photoCount?: unknown; selectedCount?: unknown } | null | undefined;
    if (raw == null || typeof raw !== "object") return { disabled: false };
    const photoCount = typeof raw.photoCount === "number" ? raw.photoCount : 0;
    const selectedCount = typeof raw.selectedCount === "number" ? raw.selectedCount : 0;
    if (needsPhoto.has(id) && selectedCount <= 0) {
      return {
        disabled: true,
        reason: photoCount <= 0 ? "当前目录无照片" : "需先选中照片",
      };
    }
    if (needsLibrary.has(id) && photoCount <= 0) {
      return { disabled: true, reason: "当前目录无照片" };
    }
  } catch {
    return { disabled: false };
  }
  return { disabled: false };
}

function extActionId(action: RegisteredAction): string {
  return EXT_PREFIX + action.pluginId + ":" + action.id;
}

/** 命令面板：检索框 + 动作列表（中文名、英文名、拼音首字母、最近置顶、禁用原因与快捷键）。 */
export function CommandPalette(props: {
  open: boolean;
  onClose: () => void;
  /** 执行动作；执行后面板自动关闭。 */
  onExecute: CommandPaletteExecute;
  /** 可选自定义命令可用性检查器。 */
  getCommandAvailability?: (id: string) => CommandAvailability;
}) {
  ensureRecentLoaded();
  const extActions = () => registeredActionsByGroup("CommandPalette");
  const checkAvailability = (id: string): CommandAvailability => {
    if (props.getCommandAvailability) return props.getCommandAvailability(id);
    return defaultCommandAvailability(id);
  };

  const items = (): CommandItem[] => {
    const recents = recentCommandIds();
    const recentRank = new Map<string, number>();
    recents.forEach((id, idx) => recentRank.set(id, idx));

    const builtin: CommandItem[] = ACTION_CATALOG.map((meta) => {
      const availability = checkAvailability(meta.name);
      const initials = pinyinInitials(meta.label);
      const keywords = [meta.english, meta.name];
      if (initials.length > 0) keywords.push(initials);
      return {
        id: meta.name,
        label: meta.label,
        keywords,
        group: recentRank.has(meta.name) ? "最近使用" : meta.groupLabel,
        // 不传 shortcut 给 CommandItem，避免 nsh-longbridge Command 与 renderItem 里的 Kbd 重复渲染双份键帽。
        disabled: availability.disabled,
      };
    });
    const extra: CommandItem[] = extActions().map((action) => {
      const id = extActionId(action);
      const availability = checkAvailability(id);
      const initials = pinyinInitials(action.label);
      const keywords = [action.id, action.pluginId, "扩展"];
      if (initials.length > 0) keywords.push(initials);
      return {
        id,
        label: action.label,
        keywords,
        group: recentRank.has(id) ? "最近使用" : "扩展",
        disabled: availability.disabled,
      };
    });
    const combined = [...builtin, ...extra];
    combined.sort((a, b) => {
      const ra = recentRank.get(a.id);
      const rb = recentRank.get(b.id);
      if (ra != null && rb != null) return ra - rb;
      if (ra != null) return -1;
      if (rb != null) return 1;
      return 0;
    });
    return combined;
  };

  const query = signal("");
  const blockedHint = signal("");

  const shortcutFor = (id: string): string => {
    if (id.startsWith(EXT_PREFIX)) {
      const hit = extActions().find((a) => extActionId(a) === id);
      return hit?.shortcut ? formatShortcutForPlatform(hit.shortcut) : "";
    }
    const meta = ACTION_CATALOG.find((m) => m.name === id);
    return meta ? shortcutOf(meta.name) : "";
  };

  const isRecent = (id: string): boolean => recentCommandIds().includes(id);

  const onSelect = (id: string) => {
    const availability = checkAvailability(id);
    if (availability.disabled) {
      blockedHint.set(availability.reason ?? "当前不可用");
      return;
    }
    blockedHint.set("");
    if (id.startsWith(EXT_PREFIX)) {
      const hit = extActions().find((a) => extActionId(a) === id);
      if (!hit) return;
      recordRecentCommand(id);
      hit.run();
      props.onClose();
      return;
    }
    const meta = ACTION_CATALOG.find((m) => m.name === id);
    if (!meta) return;
    recordRecentCommand(id);
    props.onExecute(meta.name, shortcutOf(meta.name));
    props.onClose();
  };

  return (
    <Modal open={props.open} title="命令面板" testID="command-palette" width={520} onClose={props.onClose}>
      <View style={{ minHeight: 0, gap: 4 }}>
        <Command
          testID="command-palette-command"
          items={items()}
          autoFocus
          size="sm"
          accessibilityLabel="命令"
          placeholder="搜索命令"
          query={query()}
          onQueryChange={(event) => {
            const next = event.query;
            const prev = query();
            query.set(next);
            blockedHint.set("");
            // nsh-longbridge Command 的原生 Escape 处理器会先于 JS keymap 消费按键并把非空词直接清空为 ""
            // （此时不触发 onCancel）；仅在单次跳变清空多字符词时视为 Esc 关闭，逐字 Backspace 清空保持打开。
            if (prev.length > 1 && next === "") {
              props.onClose();
            }
          }}
          onSelect={(event) => onSelect(event.id)}
          onCancel={() => props.onClose()}
          searchBarStyle={{
            height: 32,
            paddingHorizontal: 8,
            borderRadius: RADIUS.inner,
            backgroundColor: token("pitta-button"),
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("pitta-input"),
          }}
          searchStyle={{ fontSize: 13, color: token("foreground"), placeholderColor: token("muted-foreground") }}
          listStyle={{ maxHeight: 320 }}
          itemStyle={{ height: 32, gap: 8, paddingHorizontal: 8, borderRadius: RADIUS.inner }}
          footer={
            <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
              <Text style={textStyle("caption", "muted-foreground")}>{"↑↓  Enter  Esc"}</Text>
              <If
                when={blockedHint() !== ""}
                else={
                  <Text testID="command-palette-count" style={textStyle("caption", "muted-foreground")}>
                    {String(
                      items().filter((it) => {
                        const q = query().trim().toLowerCase();
                        if (!q) return true;
                        if (it.label.toLowerCase().includes(q)) return true;
                        return (it.keywords ?? []).some((k) => k.toLowerCase().includes(q));
                      }).length,
                    ) +
                      " / " +
                      String(items().length) +
                      " 项命令"}
                  </Text>
                }
              >
                <Text testID="command-palette-blocked" style={textStyle("caption", "primary")}>
                  {blockedHint()}
                </Text>
              </If>
            </View>
          }
          empty={<EmptyState testID="command-palette-empty" icon="search" title="没有匹配的命令" />}
          renderItem={(entry: CommandEntry) => {
            const availability = checkAvailability(entry.id);
            const recent = isRecent(entry.id);
            return (
              <View
                testID={"command-row-" + entry.id}
                style={{
                  flexDirection: "row",
                  alignItems: "center",
                  gap: 8,
                  opacity: availability.disabled ? 0.55 : 1,
                }}
              >
                <Text style={textStyle("label", availability.disabled ? "muted-foreground" : "foreground")}>
                  {entry.label}
                </Text>
                <Text style={textStyle("caption", "muted-foreground")}>{keywordEnglish(entry)}</Text>
                <If when={recent}>
                  <Text
                    testID={"command-recent-" + entry.id}
                    style={textStyle("caption", "primary", "500")}
                  >
                    {"最近"}
                  </Text>
                </If>
                <View style={{ flex: 1 }} />
                <If when={availability.disabled && availability.reason != null && availability.reason !== ""}>
                  <Text
                    testID={"command-reason-" + entry.id}
                    style={textStyle("caption", "muted-foreground")}
                  >
                    {availability.reason ?? ""}
                  </Text>
                </If>
                <If when={!availability.disabled && shortcutFor(entry.id) !== ""}>
                  <Kbd testID={"command-shortcut-" + entry.id} style={{ height: 18, paddingHorizontal: 4 }}>
                    <Text style={textStyle("caption", "muted-foreground", "500")}>
                      {shortcutFor(entry.id)}
                    </Text>
                  </Kbd>
                </If>
              </View>
            );
          }}
        />
      </View>
    </Modal>
  );
}

function keywordEnglish(entry: CommandEntry): string {
  return entry.keywords[0] ?? "";
}

/** 键位转展示文本：ctrl+shift+p -> Ctrl+Shift+P（macOS 为 Cmd+Shift+P），单字符键用大写。 */
export function formatShortcut(keystroke: string): string {
  if (keystroke === "") return "";
  return keystroke
    .split("+")
    .map((part) => {
      const lower = part.toLowerCase();
      if (lower === "ctrl" || lower === "mod") return primaryModifierLabel();
      if (lower === "cmd" || lower === "meta") return "Cmd";
      if (part.length === 1) return part.toUpperCase();
      if (part === "[" || part === "]") return part;
      return part.charAt(0).toUpperCase() + part.slice(1);
    })
    .join("+");
}

/** 某动作的快捷键：面板打开时上下文栈只留 Global，因此固定按 PhotoBrowser 基础栈取首条。 */
function shortcutOf(name: ActionName): string {
  const keys = boundKeystrokesForKey(name, "PhotoBrowser");
  if (keys.length > 0) return formatShortcut(keys[0]);
  const globalKeys = boundKeystrokesForKey(name, "Global");
  return globalKeys.length > 0 ? formatShortcut(globalKeys[0]) : "";
}
