// 插件回收站二次确认对话框：插件请求把文件移至回收站时由宿主确认。
// 读取快照中的 pendingPluginTrash（pluginId / pluginName / paths），展示最多 6 个文件名预览；
// 确认仅派发 ConfirmPluginTrash（只删除插件请求的路径），取消派发 CancelPluginTrash。
import { Text, token, View } from "nsh";
import { HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { BodyText, DialogFrame, SubmitAction } from "./DialogFrame";
import { dispatchState, hasCommand, readShellState, runFileCommand } from "./api";
import { baseNameOf, missingCommandHint } from "./common";

/** 插件回收站确认缺失的引擎命令说明。 */
export const PLUGIN_TRASH_MISSING_COMMAND = missingCommandHint("ConfirmPluginTrash");

const TITLE = "移至回收站";
const PREVIEW_LIMIT = 6;

export type PendingPluginTrash = {
  pluginId: string;
  pluginName: string;
  paths: string[];
};

/** 从壳体快照读取待确认的插件回收站请求。 */
export function readPendingPluginTrash(): PendingPluginTrash | null {
  const raw = readShellState()?.pendingPluginTrash;
  if (raw == null || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const pluginId = typeof obj.pluginId === "string" ? obj.pluginId : "";
  const pluginName = typeof obj.pluginName === "string" && obj.pluginName.length > 0 ? obj.pluginName : pluginId;
  const paths = Array.isArray(obj.paths)
    ? obj.paths.filter((p): p is string => typeof p === "string" && p.length > 0)
    : [];
  if (paths.length === 0 && pluginId.length === 0) return null;
  return { pluginId, pluginName: pluginName || "插件", paths };
}

export function PluginTrashConfirmDialog(props: { onClose: () => void }) {
  const pending = () => readPendingPluginTrash();
  const canConfirm = () => hasCommand("ConfirmPluginTrash");
  const count = () => pending()?.paths.length ?? 0;
  const previewNames = () => (pending()?.paths ?? []).slice(0, PREVIEW_LIMIT).map(baseNameOf);
  const overflow = () => Math.max(0, count() - PREVIEW_LIMIT);
  const hint = () => {
    if (!canConfirm()) return PLUGIN_TRASH_MISSING_COMMAND;
    if (count() === 0) return "没有待移至回收站的文件";
    return undefined;
  };
  const cancel = () => {
    if (hasCommand("CancelPluginTrash")) {
      dispatchState({ kind: "CancelPluginTrash" });
      return;
    }
    props.onClose();
  };
  const submit = () => {
    if (!canConfirm() || count() === 0) return;
    runFileCommand({ kind: "ConfirmPluginTrash", confirmed: true });
  };
  return (
    <DialogFrame
      testID="plugin-trash-dialog"
      title={TITLE}
      size="sm"
      role="alertdialog"
      hint={hint()}
      onClose={cancel}
      actions={
        <SubmitAction
          testID="plugin-trash-submit"
          label="确认移至回收站"
          variant="danger"
          disabled={!canConfirm() || count() === 0}
          hint={hint()}
          onPress={submit}
        />
      }
    >
      <BodyText testID="plugin-trash-text">
        {pending() != null
          ? "插件「" + pending()!.pluginName + "」请求将 " + String(count()) + " 个文件移至系统回收站。"
          : "插件请求把文件移至系统回收站。"}
      </BodyText>
      <If when={previewNames().length > 0}>
        <View
          testID="plugin-trash-files"
          style={{
            flexDirection: "column",
            gap: 2,
            paddingHorizontal: 10,
            paddingVertical: 8,
            borderRadius: RADIUS.inner,
            backgroundColor: token("background"),
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("border"),
          }}
        >
          <Each of={previewNames()} key="index">
            {(name, index) => (
              <Text
                testID={"plugin-trash-file-" + String(index())}
                style={{ fontSize: TEXT.caption, color: token("foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}
              >
                {name()}
              </Text>
            )}
          </Each>
          <If when={overflow() > 0}>
            <Text testID="plugin-trash-overflow" style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>
              {"还有 " + String(overflow()) + " 个文件"}
            </Text>
          </If>
        </View>
      </If>
      <BodyText testID="plugin-trash-note">
        {canConfirm() ? "仅处理上述插件请求的文件，执行后可从系统回收站恢复。" : "引擎缺少 ConfirmPluginTrash 命令，无法确认移至回收站。"}
      </BodyText>
    </DialogFrame>
  );
}
