// 底栏任务与日志面板：支持「任务与日志」与「声谱图」双页签切换。
// 停靠区按面板 key 缓存内容，props.snapshot 不随状态刷新：面板自己订阅状态事件并重读 TaskApi.history()。
import { Scroll, Text, View, effect, signal, token } from "nsh";
import type { ViewStyle } from "nsh";
import { TaskApi } from "pitta-native";
import { Button, EmptyState, Tabs } from "../../kit";
import { HAIRLINE, TEXT } from "../../kit/tokens";
import { cardSurface, textStyle } from "../style";
import { findRegisteredPanel } from "../plugins";
import { taskLabel, taskPercent, taskProgressText, taskStateLabel } from "../zones/taskFormat";
import { subscribeStateBus, type StateEventSummary } from "../stateBus";
import { shellUi, type Snapshot } from "../state";

/** 底栏面板页签类型。 */
export type ConsoleTab = "tasks" | "audio_spectrogram";

/** 任务历史单条：TaskApi.history() 的 tasks 项。 */
export type HistoryTask = {
  key?: string;
  generation?: number;
  running?: boolean;
  done?: number | null;
  total?: number | null;
  current?: string | null;
  fraction?: number | null;
  state?: string;
  startedAt?: number;
  finishedAt?: number;
};

/** 日志上限：只保留最近 50 条。 */
export const LOG_LIMIT = 50;

/** 测试注入的任务历史：设置后面板不再读 TaskApi.history()。 */
const historyOverride = signal<HistoryTask[] | null>(null);

/** 测试用：注入固定的任务历史；传 null 恢复读真实接口。 */
export function setHistoryForTest(tasks: HistoryTask[] | null): void {
  historyOverride.set(tasks);
}

/** 规范化 TaskApi.history() 的返回值：tasks 不是数组时回落为空列表。 */
export function normalizeHistory(raw: unknown): HistoryTask[] {
  if (raw == null || typeof raw !== "object") return [];
  const tasks = (raw as { tasks?: unknown }).tasks;
  return Array.isArray(tasks) ? (tasks as HistoryTask[]) : [];
}

/** 读取任务历史：接口不存在、抛错或返回异常时回落为空列表。 */
export function readTaskHistory(): HistoryTask[] {
  const overridden = historyOverride();
  if (overridden != null) return overridden;
  try {
    const api = TaskApi as unknown as { history?: () => unknown };
    if (typeof api.history !== "function") return [];
    return normalizeHistory(api.history());
  } catch {
    return [];
  }
}

/** 活动任务排在最前：running 为真的排前面，其余保持接口给的最近在前顺序。 */
export function sortTasksActiveFirst(tasks: HistoryTask[]): HistoryTask[] {
  const active: HistoryTask[] = [];
  const rest: HistoryTask[] = [];
  for (const task of tasks) {
    (task.running === true ? active : rest).push(task);
  }
  return [...active, ...rest];
}

/** 耗时文案：startedAt 到 finishedAt（缺省为现在）；没有 startedAt 时为 null。 */
export function elapsedText(startedAt: number | undefined, finishedAt: number | undefined): string | null {
  if (typeof startedAt !== "number" || !Number.isFinite(startedAt)) return null;
  const end = typeof finishedAt === "number" && Number.isFinite(finishedAt) ? finishedAt : Date.now();
  const ms = Math.max(0, end - startedAt);
  const seconds = ms / 1000;
  if (seconds < 60) return seconds.toFixed(1) + "s";
  const m = Math.floor(seconds / 60);
  const s = Math.floor(seconds % 60);
  return String(m) + "m" + String(s).padStart(2, "0") + "s";
}

/** 日志条目：状态栏消息与 toast 文本，最近在后。 */
export const consoleLogs = signal<string[]>([]);

/** 追加一条日志并裁剪到最近 LOG_LIMIT 条；空文本忽略。 */
export function pushConsoleLog(text: string): void {
  if (typeof text !== "string" || text.length === 0) return;
  const next = [...consoleLogs(), text];
  consoleLogs.set(next.length > LOG_LIMIT ? next.slice(next.length - LOG_LIMIT) : next);
}

/** 清空日志（测试用）。 */
export function clearConsoleLogs(): void {
  consoleLogs.set([]);
}

/** 处理一次状态事件：notices.status 与 notices.toasts 都进入日志。 */
export function handleConsoleEvent(ev: StateEventSummary | null | undefined): void {
  if (ev == null) return;
  const status = ev.notices?.status;
  if (typeof status === "string" && status.length > 0) pushConsoleLog(status);
  const toasts = ev.notices?.toasts;
  if (Array.isArray(toasts)) {
    for (const text of toasts) {
      if (typeof text === "string") pushConsoleLog(text);
    }
  }
}

function stateColor(state: string | undefined): string {
  switch (state) {
    case "running":
      return token("primary");
    case "succeeded":
      return token("pitta-success");
    case "failed":
      return token("pitta-danger");
    default:
      return token("muted-foreground");
  }
}

const SECTION_HEAD: ViewStyle = { flexDirection: "row", alignItems: "center", paddingHorizontal: 10, paddingTop: 8, paddingBottom: 4 };

function cancelTaskByKey(key: string): void {
  try {
    const api = TaskApi as unknown as { cancel?: (k: string) => unknown };
    if (typeof api.cancel === "function") api.cancel(key);
  } catch {
    // 忽略
  }
}

function SectionHead(props: { title: string; count: string; trailing?: any }) {
  return (
    <View style={SECTION_HEAD}>
      <Text style={[{ fontWeight: "600" }, textStyle("label", "foreground")]}>{props.title}</Text>
      <View style={{ flex: 1 }} />
      <If when={props.count !== ""}>
        <Text style={[textStyle("caption", "muted-foreground"), { marginRight: props.trailing != null ? 6 : 0 }]}>{props.count}</Text>
      </If>
      {props.trailing}
    </View>
  );
}

function TaskRow(props: { task: () => HistoryTask; onCancel?: () => void }) {
  const task = () => props.task();
  const id = () => {
    const k = task().key;
    return k != null && k.length > 0 ? k : "task";
  };
  const current = () => {
    const c = task().current;
    return c != null && c.length > 0 ? c : "无当前项";
  };
  const percent = () =>
    taskPercent(task() as { done?: number | null; total?: number | null; fraction?: number | null });
  const progressText = () =>
    taskProgressText(task() as { done?: number | null; total?: number | null });
  const elapsed = () => elapsedText(task().startedAt, task().finishedAt);
  return (
    <View
      testID={"console-task-" + id()}
      style={[cardSurface({ padding: 8, gap: 4 }), { marginHorizontal: 10, marginBottom: 6 }]}
    >
      <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
        <Text testID={"console-task-name-" + id()} style={[{ flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }, textStyle("label", "foreground", "600")]}>
          {taskLabel(task().key)}
        </Text>
        <View style={{ flex: 1 }} />
        <If when={progressText() != null}>
          <Text testID={"console-task-progress-" + id()} style={[{ fontVariant: ["tabular-nums"] }, textStyle("caption", "muted-foreground", "500")]}>
            {progressText() ?? ""}
          </Text>
        </If>
        <Text testID={"console-task-state-" + id()} style={{ fontSize: TEXT.caption, fontWeight: "600", color: stateColor(task().state) }}>
          {taskStateLabel(task().state)}
        </Text>
        <If when={task().running === true && task().key != null && (task().key ?? "").length > 0}>
          <Button
            testID={"console-task-cancel-" + id()}
            label="取消"
            variant="ghost"
            size="sm"
            onPress={() => {
              const k = task().key;
              if (k != null) cancelTaskByKey(k);
              props.onCancel?.();
            }}
          />
        </If>
      </View>
      <If when={percent() != null}>
        <View testID={"console-task-bar-" + id()} style={{ height: 3, borderRadius: 1.5, backgroundColor: token("muted"), overflow: "hidden" }}>
          <View testID={"console-task-bar-fill-" + id()} style={{ width: `${percent() ?? 0}%`, height: 3, borderRadius: 1.5, backgroundColor: stateColor(task().state) }} />
        </View>
      </If>
      <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
        <Text testID={"console-task-current-" + id()} style={[{ flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }, textStyle("caption", "muted-foreground")]}>
          {current()}
        </Text>
        <If when={elapsed() != null}>
          <Text testID={"console-task-elapsed-" + id()} style={[{ fontVariant: ["tabular-nums"] }, textStyle("caption", "muted-foreground")]}>
            {elapsed() ?? ""}
          </Text>
        </If>
      </View>
    </View>
  );
}

function SpectrogramPane() {
  const registered = () =>
    findRegisteredPanel("audio_spectrogram", "tool_window") ??
    findRegisteredPanel("audio_spectrogram") ??
    findRegisteredPanel("timeline", "tool_window");

  return (
    <View
      testID="console-spectrogram-pane"
      style={{ flex: 1, minHeight: 0, minWidth: 0, flexDirection: "column", backgroundColor: token("background") }}
    >
      <If
        when={registered() != null}
        else={
          <View style={{ flex: 1, minHeight: 0, alignItems: "center", justifyContent: "center", paddingHorizontal: 12 }}>
            <EmptyState
              testID="console-spectrogram-empty"
              icon="sliders"
              title="暂无声谱图数据"
            />
          </View>
        }
      >
        {() => {
          const panel = registered();
          if (panel == null) return <View />;
          const Comp = panel.render;
          return <Comp />;
        }}
      </If>
    </View>
  );
}

function ConsolePanelActive() {
  const tab = (): ConsoleTab =>
    shellUi.bottomPanel() === "audio_spectrogram" || shellUi.bottomPanel() === "timeline"
      ? "audio_spectrogram"
      : "tasks";
  const history = signal<HistoryTask[]>(readTaskHistory());
  effect(() => {
    const stop = subscribeStateBus(
      () => {
        history.set(readTaskHistory());
      },
      { domains: ["tasks"] },
    );
    return stop ?? undefined;
  });
  const sortedTasks = () => sortTasksActiveFirst(history());
  return (
    <View style={{ flex: 1, minHeight: 0, flexDirection: "column" }}>
      <View
        testID="console-tabs-bar"
        style={{
          flexShrink: 0,
          paddingHorizontal: 10,
          backgroundColor: token("sidebar"),
        }}
      >
        <Tabs<ConsoleTab>
          testID="console-tabs"
          ariaLabel="底栏面板"
          value={tab()}
          onChange={(next) => shellUi.bottomPanel.set(next === "audio_spectrogram" ? "audio_spectrogram" : "console")}
          items={[
            { value: "tasks", label: "任务与日志", count: sortedTasks().length > 0 ? sortedTasks().length : undefined },
            { value: "audio_spectrogram", label: "声谱图" },
          ]}
        />
      </View>

      <If
        when={tab() === "tasks"}
        else={<SpectrogramPane />}
      >
        <Scroll testID="console-scroll" style={{ flex: 1, minHeight: 0, flexDirection: "column" }} contentStyle={{ flexDirection: "column", paddingBottom: 8 }}>
          <SectionHead title="任务" count={sortedTasks().length > 0 ? String(sortedTasks().length) : ""} />
          <If
            when={sortedTasks().length > 0}
            else={
              <EmptyState testID="console-task-empty" icon="terminal" title="暂无任务" />
            }
          >
            <Each of={sortedTasks()} key={(task, index) => (task.key ?? "task") + "-" + String(task.generation ?? index)}>
              {(task) => <TaskRow task={task} onCancel={() => history.set(readTaskHistory())} />}
            </Each>
          </If>
          <View style={{ height: HAIRLINE, backgroundColor: token("border"), marginVertical: 4 }} />
          <SectionHead
            title="日志"
            count={consoleLogs().length > 0 ? String(consoleLogs().length) : ""}
            trailing={
              <Button
                testID="console-clear-logs"
                label="清空"
                variant="ghost"
                size="sm"
                disabled={consoleLogs().length === 0}
                onPress={() => clearConsoleLogs()}
              />
            }
          />
          <If
            when={consoleLogs().length > 0}
            else={<EmptyState testID="console-log-empty" icon="terminal" title="暂无日志" />}
          >
            <View testID="console-log" style={[cardSurface({ padding: 8, gap: 3 }), { marginHorizontal: 10 }]}>
              <Each of={consoleLogs()} key="index">
                {(entry, index) => (
                  <Text testID={"console-log-item-" + String(index())} style={[{ numberOfLines: 2 }, textStyle("caption", "foreground")]}>
                    {entry()}
                  </Text>
                )}
              </Each>
            </View>
          </If>
        </Scroll>
      </If>
    </View>
  );
}

/** 底栏任务与日志面板：收起时仅轻量捕获 status/toast 通知，不读取任务历史也不渲染列表。 */
export function ConsolePanel(props: { snapshot: Snapshot; active?: () => boolean }) {
  const isActive = () => (props.active ? props.active() : true);
  effect(() => {
    const stop = subscribeStateBus(
      (ev) => {
        handleConsoleEvent(ev);
      },
      { domains: [], includeNotices: true },
    );
    return stop ?? undefined;
  });
  return (
    <View testID="panel-console" style={{ flex: 1, minHeight: 0, flexDirection: "column", backgroundColor: token("background") }}>
      <If when={isActive()}>
        {() => <ConsolePanelActive />}
      </If>
    </View>
  );
}
