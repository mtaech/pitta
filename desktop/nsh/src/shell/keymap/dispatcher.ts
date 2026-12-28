import { keymap } from "nsh";
import { isMacPlatform } from "../platform";
import { ACTION_NAMES } from "./actions";
import type { ActionName } from "./actions";
import { KEY_BINDINGS, KEY_CONTEXTS } from "./bindings";
import type { KeyBinding, KeyContext } from "./bindings";

let suppressDispatchThisTurn = false;

/** 在高优组件级 keymap 回调已消费当前按键时调用，阻断同一事件轮次内根分发器二次触发。 */
export function suppressNextKeymapDispatchThisTurn(): void {
  suppressDispatchThisTurn = true;
  queueMicrotask(() => {
    suppressDispatchThisTurn = false;
  });
}

export interface KeyEventInfo {
  /** 触发的动作名。 */
  action: ActionName;
  /** 实际命中的按键字符串（与键位表一致）。 */
  keystroke: string;
  /** 执行动作时生效的上下文（栈顶，或命中全局时的 "Global"）。 */
  context: KeyContext;
}

export type ActionHandler = (info: KeyEventInfo) => void;

export interface DispatchResult {
  matched: boolean;
  action?: ActionName;
  context?: KeyContext;
}

export interface KeymapDispatcher {
  /** 当前上下文栈（最具体在末尾），第一个元素恒为 "Global"。 */
  stack(): readonly KeyContext[];
  /** 压入一个叠层上下文（同一上下文不会重复压入，已存在则置顶）。 */
  push(context: KeyContext): void;
  /** 弹出栈顶；传 context 时只弹出该上下文；"Global" 不会被弹出。 */
  pop(context?: KeyContext): void;
  /** 清空叠层，只留 "Global"。 */
  reset(): void;
  /** 用根级 keymap.bind 注册全部按键，返回解除函数。 */
  mount(): () => void;
  /** 处理一次按键事件。返回是否命中；未命中时由调用方 passThrough。 */
  dispatch(keystroke: string): DispatchResult;
  /** 在当前上下文栈下解析按键，不执行；未命中返回 null。 */
  resolve(keystroke: string): { action: ActionName; context: KeyContext } | null;
  /** 注册动作处理器，返回解除函数。同一个动作允许注册多个处理器。 */
  registerActionHandler(name: ActionName, handler: ActionHandler): () => void;
  /** 订阅动作执行（所有动作共用），返回解除函数。 */
  onAction(listener: (info: KeyEventInfo) => void): () => void;
  /** 直接以代码触发动作（按钮、右键菜单等非按键入口）。 */
  runAction(name: ActionName, keystroke?: string): boolean;
}

/** 把 Rust KeyBinding::new 风格的键位（ctrl-shift-b、alt-r）写成 nsh 风格（ctrl+shift+b、alt+r）。 */
export function toNshKeystroke(keystroke: string): string {
  let rest = keystroke.trim().toLowerCase();
  const modifiers: string[] = [];
  while (true) {
    if (rest.startsWith("ctrl-") || rest.startsWith("ctrl+")) {
      modifiers.push("ctrl");
      rest = rest.slice(5);
    } else if (rest.startsWith("mod-") || rest.startsWith("mod+")) {
      modifiers.push("ctrl");
      rest = rest.slice(4);
    } else if (rest.startsWith("cmd-") || rest.startsWith("cmd+")) {
      modifiers.push("ctrl");
      rest = rest.slice(4);
    } else if (rest.startsWith("shift-") || rest.startsWith("shift+")) {
      modifiers.push("shift");
      rest = rest.slice(6);
    } else if (rest.startsWith("alt-") || rest.startsWith("alt+")) {
      modifiers.push("alt");
      rest = rest.slice(4);
    } else {
      break;
    }
  }
  return [...modifiers, rest].join("+");
}

const MAC_RESERVED_CMD_KEYS = new Set(["cmd+q", "cmd+h", "cmd+m", "ctrl+cmd+f", "cmd+ctrl+f"]);

function macAliasKeystroke(key: string): string | null {
  if (!key.startsWith("ctrl+")) return null;
  const alias = "cmd+" + key.slice("ctrl+".length);
  return MAC_RESERVED_CMD_KEYS.has(alias) ? null : alias;
}

function bindIndex(bindings: readonly KeyBinding[]): Map<string, Map<KeyContext, ActionName>> {
  const index = new Map<string, Map<KeyContext, ActionName>>();
  for (const binding of bindings) {
    const key = toNshKeystroke(binding.keystroke);
    let byContext = index.get(key);
    if (!byContext) {
      byContext = new Map();
      index.set(key, byContext);
    }
    byContext.set(binding.context, binding.action);
  }
  return index;
}

const BINDINGS_BY_KEY = bindIndex(KEY_BINDINGS);

/** 绑定表里出现过的所有 nsh 风格按键（去重，按首次出现顺序）。 */
export function boundKeystrokes(bindings: readonly KeyBinding[] = KEY_BINDINGS): string[] {
  const seen = new Set<string>();
  const keys: string[] = [];
  for (const binding of bindings) {
    const key = toNshKeystroke(binding.keystroke);
    if (seen.has(key)) continue;
    seen.add(key);
    keys.push(key);
  }
  return keys;
}

export function createKeymapDispatcher(): KeymapDispatcher {
  const contexts: KeyContext[] = ["Global"];
  const handlers = new Map<ActionName, Set<ActionHandler>>();
  const listeners = new Set<(info: KeyEventInfo) => void>();
  let unbindAll: (() => void) | null = null;

  const resolve = (keystroke: string) => {
    const byContext = BINDINGS_BY_KEY.get(toNshKeystroke(keystroke));
    if (!byContext) return null;
    for (let i = contexts.length - 1; i >= 0; i -= 1) {
      const context = contexts[i];
      const action = byContext.get(context);
      if (action) return { action, context };
    }
    return null;
  };

  const emit = (info: KeyEventInfo): boolean => {
    const named = handlers.get(info.action);
    if (named) {
      for (const handler of [...named]) handler(info);
    }
    for (const listener of [...listeners]) listener(info);
    return true;
  };

  const dispatch = (keystroke: string): DispatchResult => {
    const hit = resolve(keystroke);
    if (!hit) return { matched: false };
    const info: KeyEventInfo = {
      action: hit.action,
      keystroke: toNshKeystroke(keystroke),
      context: hit.context,
    };
    emit(info);
    return { matched: true, action: hit.action, context: hit.context };
  };

  const mount = () => {
    if (unbindAll) return unbindAll;
    const removes: (() => void)[] = [];
    const bindMacCmd = isMacPlatform();
    for (const key of boundKeystrokes()) {
      try {
        removes.push(
          keymap.bind(
            key,
            () => {
              if (suppressDispatchThisTurn) return;
              dispatch(key);
            },
            // 所有绑定都是 notEditing：焦点在文本框时不触发任何单键快捷键；
            // passThrough 让输入框继续收到键入的字符（修饰键与输入框快捷键的处理
            // 仍由 Input 自己与更高层绑定负责）。
            { when: "notEditing", passThrough: true },
          ),
        );
      } catch {
        // 系统保留键或宿主拒绝时忽略
      }
      if (bindMacCmd) {
        const alias = macAliasKeystroke(key);
        if (alias != null) {
          try {
            removes.push(
              keymap.bind(
                alias,
                () => {
                  if (suppressDispatchThisTurn) return;
                  dispatch(key);
                },
                { when: "notEditing", passThrough: true },
              ),
            );
          } catch {
            // 系统保留键或宿主拒绝时忽略
          }
        }
      }
    }
    unbindAll = () => {
      for (const remove of removes) remove();
      unbindAll = null;
    };
    return unbindAll;
  };

  return {
    stack: () => contexts.slice(),
    push: (context) => {
      if (context === "Global") return;
      const existing = contexts.indexOf(context);
      if (existing >= 0) contexts.splice(existing, 1);
      contexts.push(context);
    },
    pop: (context) => {
      if (contexts.length <= 1) return;
      if (context) {
        const at = contexts.indexOf(context);
        if (at > 0) contexts.splice(at, 1);
        return;
      }
      contexts.pop();
    },
    reset: () => {
      contexts.length = 0;
      contexts.push("Global");
    },
    mount,
    dispatch,
    resolve,
    registerActionHandler: (name, handler) => {
      let set = handlers.get(name);
      if (!set) {
        set = new Set();
        handlers.set(name, set);
      }
      set.add(handler);
      return () => {
        set!.delete(handler);
      };
    },
    onAction: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    runAction: (name, keystroke) => {
      return emit({ action: name, keystroke: keystroke ?? "", context: contexts[contexts.length - 1] });
    },
  };
}

/** 已知动作名校验（调试用）。 */
export function isActionName(name: string): name is ActionName {
  return (ACTION_NAMES as readonly string[]).includes(name);
}

/** 某动作在指定上下文里的绑定按键（按绑定表顺序去重）。 */
export function boundKeystrokesForKey(action: ActionName, context: KeyContext): string[] {
  const keys: string[] = [];
  for (const binding of KEY_BINDINGS) {
    if (binding.action !== action || binding.context !== context) continue;
    const key = toNshKeystroke(binding.keystroke);
    if (!keys.includes(key)) keys.push(key);
  }
  return keys;
}

/** 动作在整张绑定表里出现过的所有按键（按上下文栈顺序，首个命中的上下文优先）。 */
export function boundKeystrokesForAction(action: ActionName, stack?: readonly KeyContext[]): string[] {
  const order = stack ?? KEY_CONTEXTS;
  const keys: string[] = [];
  for (const context of order) {
    for (const key of boundKeystrokesForKey(action, context)) {
      if (!keys.includes(key)) keys.push(key);
    }
  }
  return keys;
}

/** 全局分发器单例：应用里只创建一次。 */
export const keymapDispatcher = createKeymapDispatcher();
