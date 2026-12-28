// 对话框宿主：按 snapshot.activeDialog.kind 渲染对应通用对话框；插件弹窗统一交由 PluginModalDialog 渲染。
// 关闭走 onClose（Esc、取消按钮、点击遮罩、关闭图标），由 App 派发 CloseDialog。
import { View } from "nsh";
import type { ActiveDialog } from "../state";
import { SettingsDialog } from "./SettingsDialog";
import { ImportDialog } from "./ImportDialog";
import { ExportDialog } from "./ExportDialog";
import { RenameDialog } from "./RenameDialog";
import { DeleteConfirmDialog } from "./DeleteConfirmDialog";
import { BatchConfirmDialog } from "./BatchConfirmDialog";
import { PluginsDialog } from "./PluginsDialog";
import { PluginTrashConfirmDialog } from "./PluginTrashConfirmDialog";
import { PluginModalDialog } from "./PluginModalDialog";

/** 宿主负责的通用对话框（commandPalette 由 Shell 内的命令面板处理，领域弹窗统一走 pluginModal）。 */
export function isHostedDialog(dialog: ActiveDialog | null | undefined): boolean {
  if (dialog == null) return false;
  switch (dialog.kind) {
    case "settings":
    case "import":
    case "export":
    case "rename":
    case "deleteConfirm":
    case "batchConfirm":
    case "plugins":
    case "pluginTrashConfirm":
    case "pluginModal":
      return true;
    default:
      return false;
  }
}

/** 宿主快照里对话框需要的计数与筛选口径。 */
export type DialogSnapshot = {
  total: number;
  selected: number;
  visible: number;
  hasActiveFilter: boolean;
};

export type DialogHostProps = {
  activeDialog: ActiveDialog | null | undefined;
  snapshot: DialogSnapshot;
  onClose: () => void;
};

export function DialogHost(props: DialogHostProps) {
  const anyVisible = () => isHostedDialog(props.activeDialog ?? null);
  return (
    <If when={anyVisible()}>
      <View
        testID="dialog-host"
        style={{
          position: "absolute",
          top: 0,
          left: 0,
          right: 0,
          bottom: 0,
          width: "100%",
          height: "100%",
          flexDirection: "column",
          alignItems: "center",
          justifyContent: "center",
        }}
      >
        <If when={props.activeDialog?.kind === "settings"}>
          <SettingsDialog onClose={() => props.onClose()} />
        </If>
        <If when={props.activeDialog?.kind === "import"}>
          <ImportDialog onClose={() => props.onClose()} />
        </If>
        <If when={props.activeDialog?.kind === "export"}>
          <ExportDialog snapshot={props.snapshot} destDir={null} onClose={() => props.onClose()} />
        </If>
        <If when={props.activeDialog?.kind === "rename"}>
          <RenameDialog snapshot={props.snapshot} onClose={() => props.onClose()} />
        </If>
        <If when={props.activeDialog?.kind === "deleteConfirm"}>
          <DeleteConfirmDialog snapshot={props.snapshot} onClose={() => props.onClose()} />
        </If>
        <If when={props.activeDialog?.kind === "batchConfirm"}>
          <BatchConfirmDialog op={props.activeDialog?.op ?? ""} snapshot={props.snapshot} onClose={() => props.onClose()} />
        </If>
        <If when={props.activeDialog?.kind === "plugins"}>
          <PluginsDialog onClose={() => props.onClose()} />
        </If>
        <If when={props.activeDialog?.kind === "pluginTrashConfirm"}>
          <PluginTrashConfirmDialog onClose={() => props.onClose()} />
        </If>
        <Each
          of={props.activeDialog?.kind === "pluginModal" ? [props.activeDialog] : []}
          key={(d) => (d.pluginId ?? "") + ":" + (d.slotId ?? "")}
        >
          {(d) => <PluginModalDialog pluginId={d().pluginId} slotId={d().slotId ?? ""} onClose={() => props.onClose()} />}
        </Each>
      </View>
    </If>
  );
}
