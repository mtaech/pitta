// 任务中心浮层：列出活动任务（键、进度条、当前项、状态），空态用 EmptyState。
import { Text, token, View } from "nsh";
import { Progress } from "nsh-longbridge";
import { TaskApi } from "pitta-native";
import { Button, EmptyState, Modal } from "../../kit";
import { TEXT } from "../../kit/tokens";
import { cardSurface, textStyle } from "../style";
import { activeTaskCount, type Snapshot, type TaskItem } from "../state";
import { taskLabel, taskPercent, taskProgressText, taskStateLabel } from "./taskFormat";

/** 取消按钮的说明：旧桥或测试替身缺失 TaskApi.cancel 时按钮保持置灰。 */
export const CANCEL_UNAVAILABLE = "当前任务接口没有取消命令";

function resolveCancelApi(): ((key: string) => unknown) | null {
  try {
    const api = TaskApi as unknown as { cancel?: (key: string) => unknown };
    return typeof api.cancel === "function" ? (key: string) => api.cancel!(key) : null;
  } catch {
    return null;
  }
}

function stateTone(state: string | undefined): string {
  switch (state) {
    case "running":
      return token("primary");
    case "succeeded":
      return token("pitta-success");
    case "failed":
      return token("pitta-danger");
    case "cancelled":
      return token("muted-foreground");
    default:
      return token("muted-foreground");
  }
}

function TaskRow(props: { task: TaskItem; index: number }) {
  const task = () => props.task;
  const key = () => task().key ?? "task-" + String(props.index);
  const percent = () => taskPercent(task());
  const progress = () => taskProgressText(task());
  const current = () => {
    const cur = task().current;
    return cur != null && cur.length > 0 ? cur : "无当前项";
  };
  const cancelFn = resolveCancelApi();
  const hasCancel = cancelFn != null;
  const isRunning = () => task().running !== false && (task().state == null || task().state === "running");
  const canCancel = () => hasCancel && isRunning() && typeof task().key === "string" && (task().key ?? "").length > 0;
  const onCancel = () => {
    const k = task().key;
    if (!canCancel() || cancelFn == null || k == null) return;
    try {
      cancelFn(k);
    } catch {
      // 取消失败不抛出，状态由任务板回传
    }
  };
  return (
    <View
      testID={"task-row-" + key()}
      style={cardSurface({ padding: 10, gap: 6 })}
    >
      <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
        <Text testID={"task-key-" + key()} style={[{ flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }, textStyle("label", "foreground", "600")]}>
          {taskLabel(task().key)}
        </Text>
        <View style={{ flex: 1 }} />
        <If when={progress() != null}>
          <Text testID={"task-progress-" + key()} style={textStyle("caption", "muted-foreground", "500")}>
            {progress() ?? ""}
          </Text>
        </If>
        <Text testID={"task-state-" + key()} style={[{ fontSize: TEXT.caption, fontWeight: "600", color: stateTone(task().state) }]}>
          {taskStateLabel(task().state)}
        </Text>
      </View>
      <Progress
        testID={"task-bar-" + key()}
        value={percent() ?? 0}
        trackStyle={{ height: 4, borderRadius: 2, backgroundColor: token("muted") }}
        indicatorStyle={{ height: 4, borderRadius: 2, backgroundColor: stateTone(task().state) }}
      />
      <Text testID={"task-current-" + key()} style={[{ numberOfLines: 1, textOverflow: "ellipsis" }, textStyle("caption", "muted-foreground")]}>
        {"当前项 " + current()}
      </Text>
      <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
        <Button
          testID={"task-cancel-" + key()}
          label="取消"
          variant="secondary"
          size="sm"
          disabled={!canCancel()}
          hint={hasCancel ? undefined : CANCEL_UNAVAILABLE}
          onPress={onCancel}
        />
        <If when={!hasCancel}>
          {() => (
            <Text testID={"task-cancel-note-" + key()} style={textStyle("caption", "muted-foreground")}>
              {CANCEL_UNAVAILABLE}
            </Text>
          )}
        </If>
      </View>
    </View>
  );
}

/** 任务中心浮层：活动任务列表为空时显示 EmptyState。 */
export function TaskCenter(props: { open: boolean; snapshot: Snapshot; onClose: () => void }) {
  const tasks = () => (Array.isArray(props.snapshot.tasks) ? props.snapshot.tasks : []);
  const active = () => activeTaskCount(props.snapshot);
  return (
    <Modal
      open={props.open}
      title="任务中心"
      testID="task-center"
      width={420}
      onClose={props.onClose}
      actions={<Button testID="task-center-close" label="关闭" variant="secondary" size="sm" onPress={props.onClose} />}
    >
      <If
        when={active() > 0}
        else={<EmptyState testID="task-center-empty" icon="dot" title="暂无活动任务" />}
      >
        <View style={{ gap: 6 }}>
          <Text testID="task-center-summary" style={textStyle("caption", "muted-foreground")}>
            {"活动任务 " + String(active())}
          </Text>
          <Each of={tasks()} key={(task, index) => task.key ?? "task-" + String(index)}>
            {(task, index) => <TaskRow task={task()} index={index()} />}
          </Each>
        </View>
      </If>
    </Modal>
  );
}
