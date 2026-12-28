// 状态栏：状态消息、目录计数、选中数与任务胶囊（主任务进度）。
// 同时挂载事件循环：每次状态事件在引擎线程 drain commit，并把 notices.toasts 显示为 toast。
import { Text, token, View, signal, effect } from "nsh";
import { dismissToast as lbDismissToast, Progress, Separator, toast as lbToast, Toaster } from "nsh-longbridge";
import { PluginApi, TaskApi } from "pitta-native";
import { Badge, Icon } from "../../kit";
import { HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { SHELL_SIZE, textStyle } from "../style";
import { baseNameOf } from "../pathUtils";
import { activeTaskCount, type Snapshot, type TaskItem } from "../state";
import { subscribeStateBus, type StateEventSummary } from "../stateBus";
import { registeredPanelsByKind } from "../plugins";
import { STATUS_READY, primaryTask, taskFractionText, taskLabel, taskProgressText } from "./taskFormat";

export type { StateEventSummary };

/** 单条 toast 的显示数据。 */
export type ToastItem = { id: string; text: string };

/** toast 文案列表信号：模块级单例，事件循环写入，StatusBar 内的 ToastHost 渲染。 */
export const toastItems = signal<ToastItem[]>([]);

/** toast 最长显示时间（毫秒）与同时显示上限。 */
const TOAST_TTL_MS = 4000;
const TOAST_LIMIT = 3;

let toastSeq = 0;

/** 把一条通知文本加入 toast 列表并交给 nsh-longbridge Toaster 展示。 */
export function pushToast(text: string): void {
  const id = "toast-" + String(++toastSeq);
  toastItems.set([...toastItems(), { id, text }].slice(-TOAST_LIMIT));
  try {
    void lbToast(text, { id, duration: TOAST_TTL_MS });
  } catch {
    // 测试桩或无 Toaster 宿主时仅更新 toastItems 信号
  }
  setTimeout(() => dismissToast(id), TOAST_TTL_MS);
}

/** 移除一条 toast（超时或关闭后调用）。 */
export function dismissToast(id: string): void {
  toastItems.set(toastItems().filter((t) => t.id !== id));
  try {
    lbDismissToast(id);
  } catch {
    // 忽略未挂载时的移除
  }
}

/** 清空全部 toast（测试用）。 */
export function clearToasts(): void {
  toastItems.set([]);
  try {
    lbDismissToast();
  } catch {
    // 忽略未挂载时的移除
  }
}

/** 在引擎线程触发 commit 队列的 drain；返回 { drained, pending }。 */
export function drainTaskCommits(): { drained: number; pending: number } | null {
  try {
    const raw = TaskApi.drainCommits();
    if (raw != null && typeof raw === "object") {
      const obj = raw as { drained?: unknown; pending?: unknown };
      return {
        drained: typeof obj.drained === "number" ? obj.drained : 0,
        pending: typeof obj.pending === "number" ? obj.pending : 0,
      };
    }
    return null;
  } catch {
    return null;
  }
}

/** 处理一次状态事件：先 drain commit 落地，再显示 notices.toasts。 */
export function handleStateEvent(ev: StateEventSummary | null | undefined): { drained: number; pending: number } | null {
  if (ev == null) return null;
  const result = drainTaskCommits();
  const list = ev.notices?.toasts;
  if (Array.isArray(list)) {
    for (const text of list) {
      if (typeof text === "string" && text.length > 0) pushToast(text);
    }
  }
  return result;
}

/** 订阅宿主状态事件（委托给共享状态总线）；返回停止函数。订阅失败时返回 null。 */
export function subscribeStateEvents(handler: (ev: StateEventSummary) => void): (() => void) | null {
  return subscribeStateBus((ev) => handler(ev));
}

/** 在组件内挂载事件循环：仅在 tasks 域或携带通知时触发，卸载时由返回的清理函数退订。 */
function useEventLoop(): void {
  effect(() => {
    const stop = subscribeStateBus(
      (ev) => {
        handleStateEvent(ev);
      },
      { domains: ["tasks"], includeNotices: true },
    );
    return stop ?? undefined;
  });
}

/** 状态消息：snapshot.statusMessage 为空时显示就绪。 */
function StatusMessage(props: { snapshot: Snapshot }) {
  const hasMessage = () => typeof props.snapshot.statusMessage === "string" && props.snapshot.statusMessage.length > 0;
  return (
    <Text
      testID="status-message"
      style={[{ flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }, textStyle("caption", hasMessage() ? "foreground" : "muted-foreground")]}
    >
      {hasMessage() ? props.snapshot.statusMessage : STATUS_READY}
    </Text>
  );
}

/** 任务胶囊：活动任务数，有任务时显示主任务进度 done/total。 */
function TaskCapsule(props: { active: number; primary: TaskItem | null; onOpenTasks: () => void }) {
  const progress = () => (props.primary == null ? null : taskProgressText(props.primary));
  const fraction = () => (props.primary == null ? null : taskFractionText(props.primary));
  return (
    <View
      testID="status-tasks"
      accessible
      role="button"
      accessibilityLabel={props.active > 0 ? "任务中心，活动任务 " + String(props.active) : "任务中心"}
      focusable
      onPress={() => props.onOpenTasks()}
      style={{
        flexDirection: "row",
        alignItems: "center",
        gap: 6,
        paddingHorizontal: 6,
        height: 18,
        borderRadius: RADIUS.pill,
        backgroundColor: props.active > 0 ? token("muted") : "transparent",
      }}
      hoverStyle={{ backgroundColor: token("accent") }}
      focusStyle={{ outlineWidth: 2, outlineColor: token("ring"), outlineStyle: "solid", outlineOffset: 1 }}
    >
      <If when={props.active > 0}>
        <View testID="status-task-dot" style={{ width: 6, height: 6, borderRadius: 3, backgroundColor: token("primary") }} />
      </If>
      <Text testID="status-task-count" style={textStyle("caption", props.active > 0 ? "foreground" : "muted-foreground", "500")}>
        {props.active > 0 ? "活动任务 " + String(props.active) : "任务"}
      </Text>
      <If when={props.primary != null}>
        <Text testID="status-task-key" style={[{ maxWidth: 110, numberOfLines: 1, textOverflow: "ellipsis" }, textStyle("caption", "muted-foreground")]}>
          {props.primary != null ? taskLabel(props.primary.key) : ""}
        </Text>
        <If when={progress() != null}>
          <Text testID="status-task-progress" style={textStyle("caption", "foreground", "500")}>
            {progress() ?? ""}
          </Text>
        </If>
        <If when={fraction() != null}>
          <Progress
            testID="status-task-bar"
            value={Number((fraction() ?? "0%").replace("%", "")) || 0}
            style={{ width: 48 }}
            trackStyle={{ height: 3, borderRadius: 1.5, backgroundColor: token("muted") }}
            indicatorStyle={{ height: 3, borderRadius: 1.5, backgroundColor: token("primary") }}
          />
        </If>
      </If>
    </View>
  );
}

/** toast 宿主：nsh-longbridge 的 Toaster，显示 notices.toasts。 */
function ToastHost() {
  return (
    <Toaster
      testID="toast-host"
      visibleToasts={TOAST_LIMIT}
      duration={TOAST_TTL_MS}
      offset={{ top: 8, right: 8 }}
    />
  );
}

/** 提取目录末尾文件夹名，过滤末尾分隔符。 */
function dirBasename(dir: string | null | undefined): string {
  if (typeof dir !== "string" || dir.length === 0) return "";
  return baseNameOf(dir) || dir;
}

/** 堆叠模式徽标文案。 */
function stackBadgeLabel(mode: string | undefined): string | null {
  if (mode === "by_file_name") return "同名合并";
  if (mode === "by_time") return "连拍堆叠";
  return null;
}

/** 目录计数文本：存在有效筛选且可见数小于总数时展示“显示 X / Y 项”。 */
function countsText(snapshot: Snapshot): string {
  if (snapshot.hasActiveFilter && snapshot.visible < snapshot.items) {
    return "显示 " + String(snapshot.visible) + " / " + String(snapshot.items) + " 项";
  }
  return "共 " + String(snapshot.items) + " 项";
}

/** 读出可选的模型就绪文案（兼容缺失字段或旧测试桩）。 */
function readModelBadge(): string | null {
  try {
    const api = PluginApi as unknown as { recognitionState?: () => unknown };
    if (typeof api.recognitionState !== "function") return null;
    const raw = api.recognitionState() as { modelSummary?: unknown; modelsLoaded?: unknown; modelsInstalled?: unknown } | null;
    if (raw == null || typeof raw !== "object") return null;
    if (typeof raw.modelSummary === "string" && raw.modelSummary.trim().length > 0) return raw.modelSummary.trim();
    if (raw.modelsLoaded === true) return "模型就绪";
    if (raw.modelsInstalled === true) {
      const count = (raw as { modelsInstalledCount?: unknown }).modelsInstalledCount;
      return typeof count === "number" && count > 0 ? "模型就绪 " + String(count) : "模型就绪";
    }
    if (typeof raw.modelsInstalled === "number" && raw.modelsInstalled > 0) return "模型已装 " + String(raw.modelsInstalled);
    return null;
  } catch {
    return null;
  }
}

/** 状态栏 24px：三段式（左：目录与状态消息；中：计数与已选芯片；右：模型/任务胶囊与底部抽屉开关）；上方挂 toast 宿主。 */
export function StatusBar(props: {
  snapshot: Snapshot;
  onOpenTasks: () => void;
  bottomOpen?: boolean;
  onToggleBottom?: () => void;
}) {
  useEventLoop();
  const active = () => activeTaskCount(props.snapshot);
  const primary = () => primaryTask(props.snapshot);
  const widgets = () => registeredPanelsByKind("status_widget");
  const hasRecognitionWidget = () => widgets().some((w) => w.slotId === "recognition_status");
  const fullDir = () => (typeof props.snapshot.currentDir === "string" && props.snapshot.currentDir.length > 0 ? props.snapshot.currentDir : "");
  const modelBadge = () => (hasRecognitionWidget() ? null : readModelBadge());
  const stackBadge = () => stackBadgeLabel(props.snapshot.stackMode);
  const sdJpegOnly = () => props.snapshot.removableDir === true && props.snapshot.skipRawOnRemovable === true;
  const selectedCount = () => props.snapshot.selected;
  return (
    <View
      testID="status-bar"
      style={{
        height: SHELL_SIZE.statusBar,
        flexDirection: "row",
        alignItems: "center",
        gap: 8,
        paddingHorizontal: 10,
        backgroundColor: token("pitta-status-bar"),
        borderTopWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("border"),
      }}
    >
      <View testID="status-section-left" style={{ flexDirection: "row", alignItems: "center", gap: 6, flex: 1, minWidth: 0 }}>
        <If when={fullDir().length > 0}>
          {() => (
            <Text
              testID="status-dir-chip"
              style={[{ flexShrink: 1, minWidth: 0, maxWidth: 320, numberOfLines: 1, textOverflow: "ellipsis-middle" }, textStyle("caption", "muted-foreground")]}
            >
              {fullDir()}
            </Text>
          )}
        </If>
        <StatusMessage snapshot={props.snapshot} />
      </View>
      <View testID="status-section-middle" style={{ flexDirection: "row", alignItems: "center", gap: 6, flexShrink: 0 }}>
        <Text testID="status-counts" style={textStyle("caption", "muted-foreground")}>
          {countsText(props.snapshot)}
        </Text>
        <Separator orientation="vertical" style={{ width: HAIRLINE, height: 12, backgroundColor: token("border") }} />
        <View
          style={{
            height: 18,
            paddingHorizontal: 6,
            borderRadius: RADIUS.pill,
            alignItems: "center",
            justifyContent: "center",
            backgroundColor: selectedCount() > 0 ? token("selection") : "transparent",
          }}
        >
          <Text
            testID="status-selected"
            style={{
              fontSize: TEXT.caption,
              fontWeight: selectedCount() > 0 ? "600" : "400",
              color: selectedCount() > 0 ? token("primary") : token("muted-foreground"),
            }}
          >
            {"已选 " + String(selectedCount())}
          </Text>
        </View>
        <If when={stackBadge() != null}>
          {() => <Badge testID="status-stack-badge" tone="primary" label={stackBadge() ?? ""} />}
        </If>
        <If when={sdJpegOnly()}>
          {() => <Badge testID="status-sd-jpeg-badge" tone="warning" label="SD 仅 JPEG" />}
        </If>
      </View>
      <View testID="status-section-right" style={{ flexDirection: "row", alignItems: "center", justifyContent: "flex-end", gap: 6, flexShrink: 0, minWidth: 0 }}>
        <If when={widgets().length > 0}>
          {() => (
            <View testID="status-widgets" style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
              <Each of={widgets()} key={(w) => w.pluginId + ":" + w.slotId}>
                {(w) => {
                  const Comp = w().render;
                  return (
                    <View testID={"status-widget-" + w().slotId} style={{ flexDirection: "row", alignItems: "center" }}>
                      <Comp />
                    </View>
                  );
                }}
              </Each>
            </View>
          )}
        </If>
        <If when={modelBadge() != null}>
          {() => <Badge testID="status-model-badge" tone="neutral" label={modelBadge() ?? ""} />}
        </If>
        <TaskCapsule active={active()} primary={primary()} onOpenTasks={props.onOpenTasks} />
        <If when={typeof props.onToggleBottom === "function"}>
          {() => (
            <View
              testID="stripe-bottom"
              accessible
              role="button"
              accessibilityLabel="底部面板"
              accessibilityState={{ selected: props.bottomOpen === true }}
              focusable
              onPress={() => props.onToggleBottom?.()}
              style={{
                width: 20,
                height: 18,
                borderRadius: RADIUS.inner,
                alignItems: "center",
                justifyContent: "center",
                backgroundColor: props.bottomOpen === true ? token("selection") : "transparent",
              }}
              hoverStyle={{ backgroundColor: token("accent") }}
              focusStyle={{ outlineWidth: 2, outlineColor: token("ring"), outlineStyle: "solid", outlineOffset: 1 }}
            >
              <Icon
                name="panelBottom"
                size={12}
                color={props.bottomOpen === true ? token("primary") : token("muted-foreground")}
              />
            </View>
          )}
        </If>
      </View>
      <ToastHost />
    </View>
  );
}
