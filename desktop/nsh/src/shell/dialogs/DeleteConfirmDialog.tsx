// 删除确认对话框：把选中照片移至系统回收站的二次确认。
// 必须选中至少 1 张照片（绝不回退为全部可见）；展示前 6 个文件名预览与溢出计数。
import { Text, token, View } from "nsh";
import { StateApi } from "pitta-native";
import { HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { cardSurface } from "../style";
import { BodyText, DialogFrame, SubmitAction } from "./DialogFrame";
import type { DialogSnapshot } from "./DialogHost";
import { closeDialog, hasCommand, readShellState, runFileCommand } from "./api";
import { baseNameOf } from "./common";

const CONFIRM_TITLE = "移至回收站";
const PREVIEW_LIMIT = 6;

/** 读取选中照片的前 6 个文件名预览。 */
export function readSelectedFilenames(): string[] {
  const fromShell = readShellState()?.selectedFilenames;
  if (Array.isArray(fromShell) && fromShell.length > 0) {
    return fromShell
      .filter((s): s is string => typeof s === "string" && s.length > 0)
      .slice(0, PREVIEW_LIMIT)
      .map(baseNameOf);
  }
  try {
    const api = StateApi as unknown as { selectionInfo?: () => unknown };
    const info = typeof api.selectionInfo === "function" ? api.selectionInfo() : null;
    if (info != null && typeof info === "object") {
      const rec = info as Record<string, unknown>;
      if (Array.isArray(rec.selectedFilenames) && rec.selectedFilenames.length > 0) {
        return rec.selectedFilenames
          .filter((s): s is string => typeof s === "string" && s.length > 0)
          .slice(0, PREVIEW_LIMIT)
          .map(baseNameOf);
      }
      if (typeof rec.name === "string" && rec.name.length > 0) {
        return [baseNameOf(rec.name)];
      }
    }
  } catch {
    // 忽略
  }
  return [];
}

/** 删除确认的正文文案。 */
export function deleteConfirmText(snapshot: DialogSnapshot): string {
  const count = Math.max(0, snapshot.selected);
  if (count === 0) return "请先选择照片";
  return "移至回收站：已选 " + String(count) + " 张（含关联 RAW/XMP）";
}

export function DeleteConfirmDialog(props: { snapshot: DialogSnapshot; onClose: () => void }) {
  const count = () => Math.max(0, props.snapshot.selected);
  const empty = () => count() === 0;
  const filenames = () => (empty() ? [] : readSelectedFilenames());
  const overflow = () => Math.max(0, count() - filenames().length);
  const canDelete = () => hasCommand("DeleteSelected");
  const hint = () => (empty() ? "没有可删除的照片" : canDelete() ? undefined : "引擎没有删除命令");
  const submit = () => {
    if (empty() || !canDelete()) return;
    if (runFileCommand({ kind: "DeleteSelected", confirmed: true }).ok) closeDialog();
  };
  return (
    <DialogFrame
      testID="delete-confirm-dialog"
      title={CONFIRM_TITLE}
      size="sm"
      role="alertdialog"
      hint={hint()}
      onClose={() => props.onClose()}
      actions={<SubmitAction testID="delete-confirm-submit" label="确认删除" variant="danger" disabled={empty() || !canDelete()} hint={hint()} onPress={submit} />}
    >
      <View style={cardSurface({ padding: 10, gap: 6 })}>
        <BodyText testID="delete-confirm-text">{deleteConfirmText(props.snapshot)}</BodyText>
        <BodyText testID="delete-confirm-count">{"已选 " + String(count()) + " 张"}</BodyText>
        <If when={filenames().length > 0}>
          <View
            testID="delete-confirm-files"
            style={{
              flexDirection: "column",
              gap: 2,
              paddingHorizontal: 10,
              paddingVertical: 8,
              borderRadius: RADIUS.inner,
              backgroundColor: token("background"),
              borderWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("pitta-row-border"),
            }}
          >
            <Each of={filenames()} key="index">
              {(name, index) => (
                <Text
                  testID={"delete-confirm-file-" + String(index())}
                  style={{ fontSize: TEXT.caption, color: token("foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}
                >
                  {name()}
                </Text>
              )}
            </Each>
            <If when={overflow() > 0}>
              <Text testID="delete-confirm-overflow" style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>
                {"还有 " + String(overflow()) + " 张未列出"}
              </Text>
            </If>
          </View>
        </If>
      </View>
    </DialogFrame>
  );
}
