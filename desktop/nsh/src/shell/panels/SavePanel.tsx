// 右栏保存到电脑面板：对齐 GPUI 的复制范围、目标目录（默认为空且禁止复制到当前目录或其子目录）、
// 配对 RAW 开关、计划摘要、实时进度与取消、以及完成/失败结果条。
import { effect, Scroll, signal, Text, token, View } from "nsh";
import { Input } from "nsh-longbridge";
import { StateApi, TaskApi } from "pitta-native";
import { Button, EmptyState, SegmentedControl } from "../../kit";
import { HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { pickFolderDialog } from "../folderPicker";
import { cardSurface, insetSurface, textStyle } from "../style";
import { normalizeShell, type Snapshot } from "../state";
import { readBusSnapshot, subscribeStateBus } from "../stateBus";
import { dispatchState, readShellRaw } from "../zones/commands";
import { validateDestinationAgainstSource } from "../dialogs/common";
import { taskPercent, taskProgressText } from "../zones/taskFormat";

function readInitial(fallback: Snapshot): Snapshot {
  const fromBus = readBusSnapshot();
  if (fromBus != null) return fromBus;
  const raw = readShellRaw();
  return raw != null ? normalizeShell(raw) : fallback;
}

function hasDirectory(snap: Snapshot): boolean {
  return typeof snap.currentDir === "string" && snap.currentDir.length > 0;
}

function formatBytes(bytes: number | null): string | null {
  if (bytes == null || !Number.isFinite(bytes) || bytes < 0) return null;
  if (bytes < 1024) return String(Math.round(bytes)) + " B";
  const kb = bytes / 1024;
  if (kb < 1024) return kb.toFixed(kb >= 100 ? 0 : 1) + " KB";
  const mb = kb / 1024;
  if (mb < 1024) return mb.toFixed(mb >= 100 ? 0 : 1) + " MB";
  return (mb / 1024).toFixed(2) + " GB";
}

function readSelectionBytes(): number | null {
  try {
    const api = StateApi as unknown as { selectionInfo?: () => unknown };
    if (typeof api.selectionInfo !== "function") return null;
    const raw = api.selectionInfo();
    if (raw == null || typeof raw !== "object") return null;
    const rec = raw as Record<string, unknown>;
    const summary = rec.selectionSummary;
    if (summary != null && typeof summary === "object") {
      const tb = (summary as Record<string, unknown>).totalBytes;
      if (typeof tb === "number" && Number.isFinite(tb) && tb >= 0) return tb;
    }
    if (typeof rec.size === "number" && Number.isFinite(rec.size) && rec.size >= 0) return rec.size;
  } catch {
    // 忽略
  }
  return null;
}

type CopyTaskSnapshot = {
  key?: string;
  running?: boolean;
  done?: number | null;
  total?: number | null;
  current?: string | null;
  fraction?: number | null;
  state?: string;
};

function readActiveCopyTask(): CopyTaskSnapshot | null {
  try {
    const api = TaskApi as unknown as { tasks?: () => unknown };
    if (typeof api.tasks !== "function") return null;
    const raw = api.tasks() as { active?: unknown } | null | undefined;
    const active = raw?.active;
    if (!Array.isArray(active)) return null;
    for (const item of active) {
      if (item != null && typeof item === "object" && (item as CopyTaskSnapshot).key === "copy") {
        return item as CopyTaskSnapshot;
      }
    }
  } catch {
    // 忽略
  }
  return null;
}

function readLastCopyHistory(): CopyTaskSnapshot | null {
  try {
    const api = TaskApi as unknown as { history?: () => unknown };
    if (typeof api.history !== "function") return null;
    const raw = api.history() as { tasks?: unknown } | null | undefined;
    const tasks = raw?.tasks;
    if (!Array.isArray(tasks)) return null;
    for (const item of tasks) {
      if (item != null && typeof item === "object" && (item as CopyTaskSnapshot).key === "copy") {
        const snap = item as CopyTaskSnapshot;
        if (snap.running !== true && (snap.state === "succeeded" || snap.state === "failed" || snap.state === "cancelled")) {
          return snap;
        }
      }
    }
  } catch {
    // 忽略
  }
  return null;
}

function cancelCopyTask(): void {
  try {
    const api = TaskApi as unknown as { cancel?: (key: string) => unknown };
    if (typeof api.cancel === "function") api.cancel("copy");
  } catch {
    // 忽略
  }
}

type SaveScope = "selected" | "visible";
type ConflictPolicy = "rename" | "skip" | "overwrite";

function SavePanelActive(props: { snapshot: Snapshot }) {
  const initSnap = readInitial(props.snapshot);
  const live = signal<Snapshot>(initSnap);
  const scope = signal<SaveScope>("selected");
  // 目标目录必须默认为空，严禁预填 currentDir 导致原地自拷贝
  const dest = signal<string>("");
  const conflict = signal<ConflictPolicy>("rename");
  const pairRaw = signal<boolean>(true);
  const selBytes = signal<number | null>(readSelectionBytes());
  const activeCopy = signal<CopyTaskSnapshot | null>(readActiveCopyTask());
  const lastCopy = signal<CopyTaskSnapshot | null>(readLastCopyHistory());
  const submitMsg = signal<string>("");

  effect(() => {
    const stop = subscribeStateBus(
      (_ev, next) => {
        const prev = live();
        if (
          prev.currentDir !== next.currentDir ||
          prev.selected !== next.selected ||
          prev.items !== next.items ||
          prev.visible !== next.visible ||
          prev.statusMessage !== next.statusMessage
        ) {
          live.set(next);
          selBytes.set(readSelectionBytes());
        }
        const curTask = readActiveCopyTask();
        activeCopy.set(curTask);
        if (curTask == null) {
          lastCopy.set(readLastCopyHistory());
        }
      },
      { domains: ["selection", "library", "pipeline", "filter", "tasks"] },
    );
    return stop ?? undefined;
  });

  const pickDest = async () => {
    try {
      const folder = await pickFolderDialog({ title: "选择保存目录", initialDir: dest().trim() || undefined });
      if (folder != null) {
        dest.set(folder);
        submitMsg.set("");
      }
    } catch {
      // 用户取消或平台不支持
    }
  };

  const targetCount = () => {
    const s = live();
    if (scope() === "selected") return s.selected ?? 0;
    return s.hasActiveFilter ? s.visible : s.items;
  };

  const destValidation = () => validateDestinationAgainstSource(dest(), live().currentDir);
  const destError = () => (dest().trim().length === 0 ? "请选择目标文件夹" : destValidation().error);
  const canCopy = () => destValidation().ok && targetCount() > 0 && activeCopy() == null;
  const planBytesLabel = () => {
    if (scope() !== "selected") return null;
    const b = selBytes();
    return b != null && targetCount() > 0 ? formatBytes(b) : null;
  };

  const startCopy = () => {
    if (!canCopy()) return;
    submitMsg.set("");
    const res = dispatchState({
      kind: "BatchCopy",
      dest: dest().trim(),
      onConflict: conflict(),
      scope: scope(),
      pairRaw: pairRaw(),
    }) as { ok?: unknown; error?: unknown } | null | undefined;
    if (res != null && res.ok === false && typeof res.error === "string" && res.error.length > 0) {
      submitMsg.set(res.error);
    } else {
      activeCopy.set(readActiveCopyTask());
    }
  };

  return (
    <If
      when={hasDirectory(live())}
      else={
        <View style={{ flex: 1, minHeight: 0, alignItems: "center", justifyContent: "center", backgroundColor: token("background") }}>
          <EmptyState testID="save-empty" icon="save" title="未打开目录" />
        </View>
      }
    >
      <Scroll style={{ flex: 1, minHeight: 0, backgroundColor: token("background") }} contentStyle={{ padding: 8 }}>
        <View style={{ flexDirection: "column", gap: 8 }}>
          <View style={cardSurface({ padding: 10, gap: 8 })}>
            <View style={{ flexDirection: "column", gap: 2 }}>
              <Text style={textStyle("caption", "foreground", "600")}>{"保存到电脑"}</Text>
              <Text testID="save-summary" style={textStyle("caption", "muted-foreground")}>
                {"已选 " + String(live().selected ?? 0) + " / 共 " + String(live().items) + " 项"}
              </Text>
            </View>

            <View style={{ flexDirection: "column", gap: 4 }}>
              <Text style={textStyle("caption", "muted-foreground", "600")}>{"复制范围"}</Text>
              <SegmentedControl
                testID="save-scope"
                ariaLabel="复制范围"
                block
                value={scope()}
                options={[
                  { value: "selected", label: "已选" },
                  { value: "visible", label: "范围" },
                ]}
                onChange={(v) => scope.set(v as SaveScope)}
              />
            </View>

            <View style={{ flexDirection: "column", gap: 4 }}>
              <Text style={textStyle("caption", "muted-foreground", "600")}>{"目标目录"}</Text>
              <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                <Input
                  testID="save-dest-input"
                  size="sm"
                  value={dest()}
                  placeholder="未选择文件夹"
                  autoCapitalize="none"
                  autoCorrect={false}
                  onChange={(e) => {
                    dest.set(e.value);
                    submitMsg.set("");
                  }}
                  style={{
                    flex: 1,
                    minWidth: 0,
                    height: 28,
                    paddingHorizontal: 8,
                    borderRadius: RADIUS.inner,
                    backgroundColor: token("background"),
                    borderWidth: HAIRLINE,
                    borderStyle: "solid",
                    borderColor: destValidation().ok ? token("pitta-input") : token("destructive"),
                  }}
                  inputStyle={{
                    fontSize: TEXT.caption,
                    color: token("foreground"),
                    placeholderColor: token("muted-foreground"),
                  }}
                />
                <Button testID="save-dest-pick" label="选择" variant="secondary" size="sm" onPress={() => void pickDest()} />
              </View>
              <If when={!destValidation().ok}>
                <Text testID="save-dest-error" style={{ fontSize: TEXT.caption, color: token("pitta-warning") }}>
                  {destError()}
                </Text>
              </If>
            </View>

            <View style={{ flexDirection: "column", gap: 4 }}>
              <Text style={textStyle("caption", "muted-foreground", "600")}>{"冲突处理"}</Text>
              <SegmentedControl
                testID="save-conflict"
                ariaLabel="冲突处理"
                block
                value={conflict()}
                options={[
                  { value: "rename", label: "重命名" },
                  { value: "skip", label: "跳过" },
                  { value: "overwrite", label: "覆盖" },
                ]}
                onChange={(v) => conflict.set(v as ConflictPolicy)}
              />
              <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", paddingTop: 4 }}>
                <Text style={textStyle("caption", "foreground")}>{"附带 RAW"}</Text>
                <Button
                  testID="save-pair-raw"
                  label={pairRaw() ? "开" : "关"}
                  variant={pairRaw() ? "primary" : "secondary"}
                  size="sm"
                  onPress={() => pairRaw.set(!pairRaw())}
                />
              </View>
            </View>
          </View>

          <View style={cardSurface({ padding: 10, gap: 8 })}>
            <View
              testID="save-plan-summary"
              style={insetSurface({ padding: 8, gap: 3 })}
            >
              <Text style={textStyle("caption", "foreground", "600")}>{"计划摘要"}</Text>
              <Text style={{ fontSize: TEXT.caption, color: token("muted-foreground"), fontVariant: ["tabular-nums"] }}>
                {String(targetCount()) + " 个照片项" + (planBytesLabel() != null ? " (" + planBytesLabel()! + ")" : "") + (pairRaw() ? " 含配对 RAW" : "")}
              </Text>
            </View>

            <If when={activeCopy() != null}>
              {() => {
                const t = () => activeCopy()!;
                const pct = () => taskPercent(t() as { done?: number | null; total?: number | null; fraction?: number | null }) ?? 0;
                const prog = () => taskProgressText(t() as { done?: number | null; total?: number | null });
                return (
                  <View
                    testID="save-progress"
                    style={{
                      flexDirection: "column",
                      gap: 6,
                      padding: 8,
                      borderRadius: RADIUS.inner,
                      backgroundColor: token("background"),
                      borderWidth: HAIRLINE,
                      borderStyle: "solid",
                      borderColor: token("primary"),
                    }}
                  >
                    <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                      <Text style={textStyle("caption", "foreground", "600")}>
                        {"正在复制" + (prog() != null ? " " + prog()! : "")}
                      </Text>
                      <Button testID="save-copy-cancel" label="取消" variant="ghost" size="sm" onPress={() => cancelCopyTask()} />
                    </View>
                    <View style={{ height: 4, borderRadius: 2, backgroundColor: token("muted"), overflow: "hidden" }}>
                      <View style={{ width: `${pct()}%`, height: 4, borderRadius: 2, backgroundColor: token("primary") }} />
                    </View>
                    <If when={typeof t().current === "string" && t().current!.length > 0}>
                      <Text style={{ fontSize: TEXT.caption, color: token("muted-foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}>
                        {t().current!}
                      </Text>
                    </If>
                  </View>
                );
              }}
            </If>

            <Button
              testID="save-start-copy"
              label={"开始复制（" + String(targetCount()) + " 项）"}
              icon="save"
              variant="primary"
              size="sm"
              block
              disabled={!canCopy()}
              onPress={startCopy}
            />

            <If when={submitMsg() !== ""}>
              <Text testID="save-submit-error" style={{ fontSize: TEXT.caption, color: token("pitta-danger") }}>
                {submitMsg()}
              </Text>
            </If>

            <If when={activeCopy() == null && lastCopy() != null}>
              {() => {
                const res = () => lastCopy()!;
                const ok = () => res().state === "succeeded";
                const label = () => {
                  if (res().state === "succeeded") return "上次复制已完成";
                  if (res().state === "failed") return "上次复制失败";
                  return "上次复制已取消";
                };
                const prog = () => taskProgressText(res() as { done?: number | null; total?: number | null });
                return (
                  <View
                    testID="save-result-banner"
                    style={{
                      flexDirection: "row",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 6,
                      padding: 8,
                      borderRadius: RADIUS.inner,
                      backgroundColor: token("background"),
                      borderWidth: HAIRLINE,
                      borderStyle: "solid",
                      borderColor: ok() ? token("pitta-success") : token("pitta-danger"),
                    }}
                  >
                    <Text style={{ fontSize: TEXT.caption, fontWeight: "500", color: ok() ? token("pitta-success") : token("pitta-danger") }}>
                      {label() + (prog() != null ? " " + prog()! : "")}
                    </Text>
                  </View>
                );
              }}
            </If>
          </View>

          <View style={cardSurface({ padding: 10, gap: 6 })}>
            <Text style={textStyle("caption", "foreground", "600")}>{"更多操作"}</Text>
            <Button
              testID="save-export"
              label="导出选中照片"
              icon="upload"
              variant="secondary"
              size="sm"
              block
              onPress={() => dispatchState({ kind: "OpenDialog", dialog: { kind: "export" } })}
            />
            <Button
              testID="save-rename"
              label="批量重命名"
              icon="layers"
              variant="secondary"
              size="sm"
              block
              onPress={() => dispatchState({ kind: "OpenDialog", dialog: { kind: "rename" } })}
            />
          </View>
        </View>
      </Scroll>
    </If>
  );
}

/** 右栏保存面板：仅在激活时订阅总线并渲染内容。 */
export function SavePanel(props: { snapshot: Snapshot; active?: () => boolean }) {
  const isActive = () => (props.active ? props.active() : true);
  return (
    <View
      testID="panel-save"
      style={{ flex: 1, minHeight: 0, flexDirection: "column" }}
    >
      <If when={isActive()}>
        {() => <SavePanelActive snapshot={props.snapshot} />}
      </If>
    </View>
  );
}
