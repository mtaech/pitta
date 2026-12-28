// 共享引用计数状态总线：全应用只维持一条 StateApi.subscribe() 事件循环，
// 每次事件最多读取一次 StateApi.snapshot() + StateApi.shell()，按域过滤并批量分发给已挂载订阅者。
import { batch, signal, untracked } from "nsh";
import { StateApi, type StateSubscription } from "pitta-native";
import { mergeSnapshots, normalizeSnapshot, type Snapshot } from "./state";

/** 状态事件摘要：StateSubscription.next() 返回的形状。 */
export type StateEventSummary = {
  revision?: number;
  domains?: string[];
  origin?: string;
  notices?: { status?: string | null; toasts?: string[] };
};

/** 状态总线订阅回调：接收事件摘要与该事件合并后的唯一快照。 */
export type StateBusListener = (ev: StateEventSummary, snapshot: Snapshot) => void;

/** 状态总线订阅选项。 */
export type StateBusOptions = {
  /** 仅在事件命中这些域时触发；省略时接收全部事件。 */
  domains?: readonly string[];
  /** 为真时，即使域未命中，只要事件带有 status 或 toasts 通知也会触发。 */
  includeNotices?: boolean;
};

type ListenerEntry = {
  handler: StateBusListener;
  domains: ReadonlySet<string> | null;
  includeNotices: boolean;
};

function isPromiseLike(value: unknown): value is PromiseLike<unknown> {
  return value != null && typeof value === "object" && typeof (value as { then?: unknown }).then === "function";
}

/** 读取视图分片快照，失败或返回异步 stub 时回落默认值。 */
export function readBaseSnapshot(): Snapshot {
  try {
    const raw = StateApi.snapshot();
    if (isPromiseLike(raw)) return normalizeSnapshot({});
    return normalizeSnapshot(raw as Partial<Snapshot>);
  } catch {
    return normalizeSnapshot({});
  }
}

let clientDialogOverride: { active: boolean; dialog: unknown } = { active: false, dialog: null };

/** 当 StateApi.dispatch 为异步测试桩（返回 Promise）时，同步桥接 OpenDialog/CloseDialog 到本实例快照。 */
export function setClientDialogOverride(dialog: unknown, active = true): void {
  clientDialogOverride = { active, dialog };
}

/** 读取并合并 snapshot() 与 shell()：全应用单次读取口径，旧桥没有 shell() 时只用 snapshot()。 */
export function readMergedSnapshot(): Snapshot {
  const base = readBaseSnapshot();
  try {
    const api = StateApi as unknown as { shell?: () => unknown };
    const raw = typeof api.shell === "function" ? api.shell() : null;
    if (raw == null || isPromiseLike(raw)) {
      if (clientDialogOverride.active) {
        return mergeSnapshots(base, { activeDialog: clientDialogOverride.dialog });
      }
      return base;
    }
    const shellObj = raw as Partial<Record<string, unknown>>;
    if (clientDialogOverride.active) {
      return mergeSnapshots(base, { ...shellObj, activeDialog: clientDialogOverride.dialog });
    }
    return mergeSnapshots(base, shellObj);
  } catch {
    return base;
  }
}

const listeners = new Set<ListenerEntry>();
let activeSub: StateSubscription | null = null;
let hubRunning = false;
let loopToken = 0;
let hubEpoch = 0;

/** 最近一次由总线事件产出的合并快照（带 epoch，避免快速卸载重挂载读到上一轮快照）。 */
const busSnapshotSignal = signal<{ epoch: number; snapshot: Snapshot } | null>(null);
/** 最近一次总线事件序号；无活跃订阅时归零。 */
const busRevisionSignal = signal<{ epoch: number; revision: number } | null>(null);

/** 响应式读取最近一次总线事件快照（始终建立信号追踪；无活跃订阅或非本轮次时返回 null）。 */
export function readBusSnapshot(): Snapshot | null {
  const entry = busSnapshotSignal();
  if (!hubRunning || entry == null || entry.epoch !== hubEpoch) return null;
  return entry.snapshot;
}

/** 响应式读取最近一次总线事件修订号。 */
export function readBusRevision(): number {
  const entry = busRevisionSignal();
  if (!hubRunning || entry == null || entry.epoch !== hubEpoch) return 0;
  return entry.revision;
}

/** 当前活跃底层 StateApi.subscribe() 连接数（0 或 1，供测试与诊断验证）。 */
export function getActiveSubscriptionCount(): number {
  return activeSub != null ? 1 : 0;
}

/** 当前挂载在总线上的监听器数量。 */
export function getBusListenerCount(): number {
  return listeners.size;
}

function hasNotices(ev: StateEventSummary): boolean {
  const status = ev.notices?.status;
  if (typeof status === "string" && status.length > 0) return true;
  const toasts = ev.notices?.toasts;
  return Array.isArray(toasts) && toasts.length > 0;
}

function matchesListener(entry: ListenerEntry, ev: StateEventSummary): boolean {
  if (entry.domains == null) return true;
  if (entry.includeNotices && hasNotices(ev)) return true;
  if (!Array.isArray(ev.domains)) return true;
  for (const domain of ev.domains) {
    if (entry.domains.has(domain)) return true;
  }
  return false;
}

function dispatchEvent(ev: StateEventSummary, snapshot: Snapshot, epoch: number): void {
  untracked(() => {
    batch(() => {
      const prevRev = busRevisionSignal();
      const nextRev =
        typeof ev.revision === "number"
          ? ev.revision
          : prevRev != null && prevRev.epoch === epoch
            ? prevRev.revision + 1
            : 1;
      busSnapshotSignal.set({ epoch, snapshot });
      busRevisionSignal.set({ epoch, revision: nextRev });
      for (const entry of [...listeners]) {
        if (!listeners.has(entry)) continue;
        if (!matchesListener(entry, ev)) continue;
        try {
          entry.handler(ev, snapshot);
        } catch {
          // 单个订阅者异常不中断总线循环
        }
      }
    });
  });
}

function stopSubscription(sub: StateSubscription | null): void {
  if (sub == null) return;
  try {
    sub.stop();
  } catch {
    // 退订失败忽略
  }
}

function stopHub(): void {
  loopToken += 1;
  hubEpoch += 1;
  hubRunning = false;
  clientDialogOverride = { active: false, dialog: null };
  const sub = activeSub;
  activeSub = null;
  stopSubscription(sub);
  // 延迟归零信号，避免在组件卸载 cleanup 阶段同步写信号触发告警。
  queueMicrotask(() => {
    if (listeners.size === 0 && !hubRunning) {
      untracked(() => {
        busSnapshotSignal.set(null);
        busRevisionSignal.set(null);
      });
    }
  });
}

function startHub(): boolean {
  if (hubRunning) return true;
  clientDialogOverride = { active: false, dialog: null };
  let raw: unknown = null;
  try {
    const api = StateApi as unknown as { subscribe?: () => unknown };
    raw = typeof api.subscribe === "function" ? api.subscribe() : null;
  } catch {
    raw = null;
  }
  if (raw == null) return false;
  if (!isPromiseLike(raw) && typeof (raw as StateSubscription).next !== "function") {
    return false;
  }

  const myToken = ++loopToken;
  const myEpoch = ++hubEpoch;
  hubRunning = true;

  const runLoop = async () => {
    let sub: StateSubscription | null = null;
    try {
      const resolved = isPromiseLike(raw) ? await raw : raw;
      if (resolved == null || typeof (resolved as StateSubscription).next !== "function") {
        if (loopToken === myToken) {
          hubRunning = false;
          activeSub = null;
        }
        return;
      }
      sub = resolved as StateSubscription;
      if (loopToken !== myToken) {
        stopSubscription(sub);
        return;
      }
      activeSub = sub;
      while (loopToken === myToken && activeSub === sub) {
        const ev = (await sub.next()) as StateEventSummary | null | undefined;
        if (loopToken !== myToken || activeSub !== sub) return;
        // 按 pitta-native 契约：stop() 或连接结束时 next() 返回 null，必须立即退出循环。
        if (ev == null) break;
        const snapshot = readMergedSnapshot();
        if (loopToken !== myToken || activeSub !== sub) return;
        dispatchEvent(ev, snapshot, myEpoch);
      }
    } catch {
      // 底层流异常时退出循环
    } finally {
      if (loopToken === myToken && activeSub === sub) {
        activeSub = null;
        hubRunning = false;
      }
    }
  };

  if (!isPromiseLike(raw)) {
    activeSub = raw as StateSubscription;
  }
  void runLoop();
  return true;
}

/**
 * 订阅共享状态总线；返回幂等退订函数，桥不可用时返回 null。
 * 首个订阅者启动唯一 StateApi.subscribe() 循环，最后一个订阅者退订时自动 stop() 并重置状态。
 */
export function subscribeStateBus(
  handler: StateBusListener,
  options?: StateBusOptions,
): (() => void) | null {
  const entry: ListenerEntry = {
    handler,
    domains: options?.domains !== undefined ? new Set(options.domains) : null,
    includeNotices: options?.includeNotices === true,
  };
  listeners.add(entry);
  if (!startHub()) {
    listeners.delete(entry);
    return null;
  }
  let stopped = false;
  return () => {
    if (stopped) return;
    stopped = true;
    listeners.delete(entry);
    if (listeners.size === 0) {
      stopHub();
    }
  };
}

/** 立即重新读取合并快照并广播到总线订阅者（用于 OpenDialog/CloseDialog 同步刷新及 mock dispatch 测试）。 */
export function syncStateBusNow(ev: StateEventSummary = { domains: ["view"] }): void {
  if (listeners.size === 0) return;
  const snapshot = readMergedSnapshot();
  dispatchEvent(ev, snapshot, hubEpoch);
}

/** 统一派发 StateApi.dispatch 命令，并在跨线程测试桩委托真实 `StateApi.dispatch`（返回 `domains: ["view"]`）时同步桥接 OpenDialog/CloseDialog。 */
export function dispatchStateWithBus(command: Record<string, unknown>): unknown {
  const isDialogCmd = command.kind === "OpenDialog" || command.kind === "CloseDialog";
  const nextDialog = command.kind === "OpenDialog" ? (command.dialog ?? null) : null;
  try {
    const res = StateApi.dispatch(JSON.stringify(command));
    if (isDialogCmd && isPromiseLike(res)) {
      void res.then(
        (resolved) => {
          const obj =
            resolved != null && typeof resolved === "object"
              ? (resolved as { ok?: unknown; domains?: unknown })
              : null;
          const hasViewDomain =
            obj != null && obj.ok === true && Array.isArray(obj.domains) && obj.domains.includes("view");
          if (hasViewDomain || (command.kind === "CloseDialog" && clientDialogOverride.active)) {
            setClientDialogOverride(nextDialog, true);
            syncStateBusNow({ domains: ["view"] });
          }
        },
        () => {},
      );
    }
    return res;
  } catch {
    return { ok: false };
  }
}
