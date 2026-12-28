// 批量操作确认对话框：按 op 区分复制、移动与删除的阈值确认。
// delete 安全转发给 DeleteConfirmDialog（绝不静默归一化为 copy）；
// copy / move 要求用户明确选择且不同于当前目录（及子目录）的目标路径。
import { signal, View } from "nsh";
import { Button } from "../../kit";
import { BodyText, DialogFrame, SubmitAction } from "./DialogFrame";
import { DeleteConfirmDialog } from "./DeleteConfirmDialog";
import type { DialogSnapshot } from "./DialogHost";
import { DialogInput, FieldLabel, validateDestinationAgainstSource } from "./common";
import { closeDialog, currentDirectory, hasCommand, runFileCommand } from "./api";
import { pickFolderDialog } from "../folderPicker";
import { cardSurface } from "../style";

/** 批量操作类型：copy / move。删除由 DeleteConfirmDialog 负责。 */
export type BatchOp = "copy" | "move";

const OP_META: Record<BatchOp, { title: string; label: string; command: string; verb: string }> = {
  copy: { title: "批量复制", label: "确认复制", command: "BatchCopy", verb: "复制" },
  move: { title: "批量移动", label: "确认移动", command: "BatchMove", verb: "移动" },
};

/** 归一化 copy/move；delete 应在组件层直接路由至 DeleteConfirmDialog。 */
export function normalizeBatchOp(op: string | undefined): BatchOp {
  return op === "move" ? "move" : "copy";
}

/** 某个批量操作是否有引擎命令。 */
export function batchCanSubmit(op: BatchOp): boolean {
  return hasCommand(OP_META[op].command) && currentDirectory() != null;
}

/** 作用照片数：有筛选时按可见数，无筛选时按总数，单选时按选中数。 */
export function batchScopeCount(snapshot: DialogSnapshot): number {
  if (snapshot.hasActiveFilter) return snapshot.visible;
  return snapshot.selected > 0 ? snapshot.selected : snapshot.total;
}

function BatchCopyMoveDialog(props: { op: BatchOp; snapshot: DialogSnapshot; onClose: () => void }) {
  const meta = OP_META[props.op];
  const dest = signal("");
  const message = signal("");
  const sourceDir = () => currentDirectory();
  const count = () => batchScopeCount(props.snapshot);
  const canCmd = () => batchCanSubmit(props.op);
  const destCheck = () => validateDestinationAgainstSource(dest(), sourceDir());
  const destError = () => (dest().trim().length === 0 ? "" : destCheck().error);
  const hint = () => {
    if (message() !== "") return message();
    if (count() === 0) return "没有可操作的照片";
    if (!canCmd()) return currentDirectory() == null ? "需要先打开目录" : "缺少引擎命令 " + meta.command;
    if (!destCheck().ok) return destCheck().error;
    return undefined;
  };
  const disabled = () => count() === 0 || !canCmd() || !destCheck().ok;

  const pickDest = async () => {
    try {
      const folder = await pickFolderDialog({ title: "选择目标目录", initialDir: sourceDir() });
      if (folder != null) {
        dest.set(folder);
        message.set("");
      }
    } catch {
      message.set("无法选择目标目录");
    }
  };

  const submit = () => {
    if (disabled()) return;
    const scope = props.snapshot.hasActiveFilter ? "visible" : "selected";
    const res = runFileCommand({ kind: meta.command, dest: dest().trim(), onConflict: "rename", scope });
    if (res.ok) {
      closeDialog();
    } else {
      message.set(res.error ?? "操作未启动");
    }
  };

  return (
    <DialogFrame
      testID="batch-confirm-dialog"
      title={meta.title}
      size="sm"
      role="alertdialog"
      hint={hint()}
      onClose={() => props.onClose()}
      actions={<SubmitAction testID="batch-confirm-submit" label={meta.label} disabled={disabled()} hint={hint()} onPress={submit} />}
    >
      <View style={cardSurface({ padding: 10, gap: 8 })}>
        <BodyText testID="batch-confirm-text">{"即将" + meta.verb + " " + String(count()) + " 张照片。"}</BodyText>
        <BodyText testID="batch-confirm-scope">{props.snapshot.hasActiveFilter ? "当前筛选结果 " + String(props.snapshot.visible) + " 张" : "已选 " + String(props.snapshot.selected) + " 张"}</BodyText>
        <FieldLabel label="目标目录" error={destError()} testID="batch-confirm-dest-error" />
        <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
          <View style={{ flex: 1, minWidth: 0 }}>
            <DialogInput
              testID="batch-confirm-dest"
              label="目标目录"
              value={dest()}
              placeholder="未选择文件夹"
              invalid={destError() !== ""}
              autoFocus
              onChange={(value) => {
                dest.set(value);
                message.set("");
              }}
            />
          </View>
          <Button testID="batch-confirm-pick-dest" label="选择" variant="secondary" size="sm" onPress={() => void pickDest()} />
        </View>
      </View>
    </DialogFrame>
  );
}

function BatchDeleteVisibleDialog(props: { snapshot: DialogSnapshot; onClose: () => void }) {
  const message = signal("");
  const count = () => Math.max(0, props.snapshot.visible);
  const canDelete = () => hasCommand("DeleteSelected");
  const hint = () => {
    if (message() !== "") return message();
    if (count() === 0) return "没有可删除的照片";
    return canDelete() ? undefined : "缺少引擎命令 DeleteSelected";
  };
  const submit = () => {
    if (count() === 0 || !canDelete()) return;
    const res = runFileCommand({ kind: "DeleteSelected", scope: "visible", confirmed: true });
    if (res.ok) {
      closeDialog();
    } else {
      message.set(res.error ?? "删除未启动");
    }
  };
  return (
    <DialogFrame
      testID="batch-delete-confirm-dialog"
      title="移至回收站"
      size="sm"
      role="alertdialog"
      hint={hint()}
      onClose={() => props.onClose()}
      actions={<SubmitAction testID="batch-delete-confirm-submit" label="确认删除" variant="danger" disabled={count() === 0 || !canDelete()} hint={hint()} onPress={submit} />}
    >
      <View style={cardSurface({ padding: 10, gap: 6 })}>
        <BodyText testID="batch-delete-confirm-text">{"移至回收站：当前筛选结果 " + String(count()) + " 张（含关联 RAW/XMP）"}</BodyText>
      </View>
    </DialogFrame>
  );
}

export function BatchConfirmDialog(props: { op: string; snapshot: DialogSnapshot; onClose: () => void }) {
  return (
    <If
      when={props.op === "delete"}
      else={<BatchCopyMoveDialog op={normalizeBatchOp(props.op)} snapshot={props.snapshot} onClose={props.onClose} />}
    >
      <If
        when={props.snapshot.hasActiveFilter}
        else={<DeleteConfirmDialog snapshot={props.snapshot} onClose={props.onClose} />}
      >
        <BatchDeleteVisibleDialog snapshot={props.snapshot} onClose={props.onClose} />
      </If>
    </If>
  );
}
