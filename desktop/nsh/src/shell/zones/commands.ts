// 五区控件共用的 StateApi 命令派发助手：命令字段见 pitta-native state.rs 模块注释。
import { StateApi } from "pitta-native";
import { dispatchStateWithBus } from "../stateBus";

/** 派发一条 StateApi 命令；失败不抛出，返回结果对象。 */
export function dispatchState(command: Record<string, unknown>): unknown {
  return dispatchStateWithBus(command);
}

/** 命令是否被状态机接受。 */
export function isCommandOk(result: unknown): boolean {
  return result != null && typeof result === "object" && (result as { ok?: unknown }).ok === true;
}

/** 读取 StateApi.shell() 的原始字段；旧桥没有 shell() 时返回 null。 */
export function readShellRaw(): Record<string, unknown> | null {
  try {
    const api = StateApi as unknown as { shell?: () => unknown };
    const raw = typeof api.shell === "function" ? api.shell() : null;
    return raw != null && typeof raw === "object" ? (raw as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}
