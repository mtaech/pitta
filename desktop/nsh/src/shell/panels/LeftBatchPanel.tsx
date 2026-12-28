// 左栏批处理面板：对齐 GPUI 的筛选安全门控、目标计数 (N)、导出自由解锁与最近结果条。
import { effect, Scroll, signal, Text, token, View } from "nsh";
import { TaskApi } from "pitta-native";
import { Button } from "../../kit";
import { HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { cardSurface, textStyle } from "../style";
import { normalizeShell, shellUi, type Snapshot } from "../state";
import { readBusSnapshot, subscribeStateBus } from "../stateBus";
import { dispatchState, readShellRaw } from "../zones/commands";
import { taskLabel, taskProgressText } from "../zones/taskFormat";

type LastBatchTask = {
  key?: string;
  running?: boolean;
  done?: number | null;
  total?: number | null;
  state?: string;
};

function readLastBatchResult(): LastBatchTask | null {
  try {
    const api = TaskApi as unknown as { history?: () => unknown };
    if (typeof api.history !== "function") return null;
    const raw = api.history() as { tasks?: unknown } | null | undefined;
    if (!Array.isArray(raw?.tasks)) return null;
    for (const item of raw!.tasks) {
      if (item == null || typeof item !== "object") continue;
      const t = item as LastBatchTask;
      if (t.running === true) continue;
      if ((t.key === "copy" || t.key === "export") && (t.state === "succeeded" || t.state === "failed" || t.state === "cancelled")) {
        return t;
      }
    }
  } catch {
    // 忽略
  }
  return null;
}

function readInitial(fallback: Snapshot): Snapshot {
  const fromBus = readBusSnapshot();
  if (fromBus != null) return fromBus;
  const raw = readShellRaw();
  return raw != null ? normalizeShell(raw) : fallback;
}

function LeftBatchPanelActive(props: { snapshot: Snapshot }) {
  const live = signal<Snapshot>(readInitial(props.snapshot));
  const lastResult = signal<LastBatchTask | null>(readLastBatchResult());
  const refresh = () => {
    const raw = readShellRaw();
    if (raw != null) live.set(normalizeShell(raw));
    lastResult.set(readLastBatchResult());
  };
  effect(() => {
    const stop = subscribeStateBus(
      (_ev, next) => {
        const prev = live();
        if (
          prev.selected !== next.selected ||
          prev.items !== next.items ||
          prev.visible !== next.visible ||
          prev.hasActiveFilter !== next.hasActiveFilter ||
          prev.batchIgnoreFilter !== next.batchIgnoreFilter ||
          prev.revision !== next.revision
        ) {
          live.set(next);
        }
        lastResult.set(readLastBatchResult());
      },
      { domains: ["selection", "library", "pipeline", "filter", "view", "tasks"] },
    );
    return stop ?? undefined;
  });

  const hasFilter = () => live().hasActiveFilter === true;
  const ignoreFilter = () => live().batchIgnoreFilter === true;
  const gateUnlocked = () => hasFilter() || ignoreFilter();
  const batchCount = () => (hasFilter() ? live().visible : live().selected > 0 ? live().selected : live().items);
  const deleteCount = () => (hasFilter() ? live().visible : (live().selected ?? 0));
  const countSuffix = (n: number) => (n > 0 ? " (" + String(n) + ")" : "");
  const canExport = () => live().items > 0;

  return (
    <Scroll style={{ flex: 1, minHeight: 0, backgroundColor: token("background") }} contentStyle={{ padding: 8 }}>
      <View style={{ flexDirection: "column", gap: 8 }}>
      <View style={cardSurface({ padding: 10, gap: 8 })}>
        <View style={{ flexDirection: "column", gap: 4 }}>
          <Text style={textStyle("caption", "foreground", "600")}>{"筛选保护"}</Text>
          <Text testID="left-batch-summary" style={textStyle("caption", "muted-foreground")}>
            {"已选 " + String(live().selected ?? 0) + " / 共 " + String(live().items) + " 项"}
          </Text>
        </View>

        <If when={lastResult() != null}>
          {() => {
            const r = () => lastResult()!;
            const ok = () => r().state === "succeeded";
            const prog = () => taskProgressText(r() as { done?: number | null; total?: number | null });
            return (
              <View
                testID="left-batch-result"
                style={{
                  flexDirection: "row",
                  alignItems: "center",
                  justifyContent: "space-between",
                  padding: 8,
                  borderRadius: RADIUS.inner,
                  backgroundColor: token("background"),
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: ok() ? token("pitta-success") : token("pitta-danger"),
                }}
              >
                <Text style={{ fontSize: TEXT.caption, fontWeight: "500", color: ok() ? token("pitta-success") : token("pitta-danger") }}>
                  {taskLabel(r().key) + (ok() ? " 已完成" : r().state === "failed" ? " 失败" : " 已取消") + (prog() != null ? " " + prog()! : "")}
                </Text>
              </View>
            );
          }}
        </If>

        <If when={hasFilter()}>
          {() => (
            <View
              testID="batch-gate-filtered"
              style={{
                flexDirection: "column",
                gap: 4,
                padding: 8,
                borderRadius: RADIUS.inner,
                backgroundColor: token("background"),
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: token("pitta-info"),
              }}
            >
              <Text style={textStyle("caption", "foreground", "600")}>
                {"作用于当前筛选的 " + String(live().visible) + " 项"}
              </Text>
            </View>
          )}
        </If>

        <If when={!hasFilter() && !ignoreFilter()}>
          {() => (
            <View
              testID="batch-gate-locked"
              style={{
                flexDirection: "column",
                gap: 6,
                padding: 8,
                borderRadius: RADIUS.inner,
                backgroundColor: token("background"),
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: token("pitta-warning"),
              }}
            >
              <Text style={textStyle("caption", "foreground", "600")}>{"筛选保护已开启"}</Text>
              <Button
                testID="batch-toggle-ignore-filter"
                label="允许作用全目录"
                variant="secondary"
                size="sm"
                block
                onPress={() => {
                  dispatchState({ kind: "ToggleBatchIgnoreFilter", ignore: true });
                  refresh();
                }}
              />
            </View>
          )}
        </If>

        <If when={!hasFilter() && ignoreFilter()}>
          {() => (
            <View
              testID="batch-gate-unlocked"
              style={{
                flexDirection: "column",
                gap: 6,
                padding: 8,
                borderRadius: RADIUS.inner,
                backgroundColor: token("background"),
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: token("pitta-danger"),
              }}
            >
              <Text style={textStyle("caption", "foreground", "600")}>
                {"已允许作用全目录（共 " + String(live().items) + " 项）"}
              </Text>
              <Button
                testID="batch-toggle-ignore-filter"
                label="恢复筛选保护"
                variant="secondary"
                size="sm"
                block
                onPress={() => {
                  dispatchState({ kind: "ToggleBatchIgnoreFilter", ignore: false });
                  refresh();
                }}
              />
            </View>
          )}
        </If>
      </View>

      <View
        style={cardSurface({ padding: 10, gap: 6 })}
      >
        <Text style={textStyle("caption", "foreground", "600")}>{"批处理操作"}</Text>
        <Button
          testID="batch-select-all"
          label="全选"
          icon="check"
          variant="secondary"
          size="sm"
          block
          onPress={() => dispatchState({ kind: "SelectAll" })}
        />
        <Button
          testID="batch-deselect-all"
          label="取消选择"
          icon="close"
          variant="secondary"
          size="sm"
          block
          onPress={() => dispatchState({ kind: "DeselectAll" })}
        />
        <Button
          testID="batch-copy"
          label={"复制" + countSuffix(batchCount())}
          icon="folder"
          variant="secondary"
          size="sm"
          block
          disabled={!gateUnlocked()}
          onPress={() => dispatchState({ kind: "OpenDialog", dialog: { kind: "batchConfirm", op: "copy" } })}
        />
        <Button
          testID="batch-move"
          label={"移动" + countSuffix(batchCount())}
          icon="chevronRight"
          variant="secondary"
          size="sm"
          block
          disabled={!gateUnlocked()}
          onPress={() => dispatchState({ kind: "OpenDialog", dialog: { kind: "batchConfirm", op: "move" } })}
        />
        <Button
          testID="batch-delete"
          label={"移至回收站" + countSuffix(deleteCount())}
          icon="trash"
          variant="secondary"
          size="sm"
          block
          disabled={!gateUnlocked() || deleteCount() <= 0}
          onPress={() => {
            if (hasFilter()) {
              dispatchState({ kind: "OpenDialog", dialog: { kind: "batchConfirm", op: "delete" } });
            } else {
              dispatchState({ kind: "OpenDialog", dialog: { kind: "deleteConfirm" } });
            }
          }}
        />
        <Button
          testID="batch-rename"
          label={"批量重命名" + countSuffix(batchCount())}
          icon="layers"
          variant="secondary"
          size="sm"
          block
          disabled={!gateUnlocked()}
          onPress={() => dispatchState({ kind: "OpenDialog", dialog: { kind: "rename" } })}
        />
        <Button
          testID="batch-export"
          label={"导出" + countSuffix(live().selected > 0 ? live().selected : live().visible)}
          icon="upload"
          variant="secondary"
          size="sm"
          block
          disabled={!canExport()}
          onPress={() => dispatchState({ kind: "OpenDialog", dialog: { kind: "export" } })}
        />
        <Button
          testID="batch-task-center"
          label="任务中心"
          icon="terminal"
          variant="ghost"
          size="sm"
          block
          onPress={() => shellUi.taskCenterOpen.set(true)}
        />
      </View>
      </View>
    </Scroll>
  );
}

/** 左栏批处理面板：仅在激活时订阅总线并渲染内容。 */
export function LeftBatchPanel(props: { snapshot: Snapshot; active?: () => boolean }) {
  const isActive = () => (props.active ? props.active() : true);
  return (
    <View
      testID="panel-left-batch"
      style={{ flex: 1, minHeight: 0, flexDirection: "column" }}
    >
      <If when={isActive()}>
        {() => <LeftBatchPanelActive snapshot={props.snapshot} />}
      </If>
    </View>
  );
}
