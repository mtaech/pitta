// 动作栏：精简高频选片与导出操作，右侧展示当前选中计数。
import { effect, signal, token, View } from "nsh";
import { Button as LbButton, Separator } from "nsh-longbridge";
import { Badge, Button, Icon } from "../../kit";
import { CONTROL, HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { SHELL_SIZE } from "../style";
import type { Snapshot } from "../state";
import { subscribeStateBus } from "../stateBus";
import { setPendingImportSource } from "../dialogs/ImportDialog";
import { dispatchState } from "./commands";

/** 打开界面对话框命令。 */
function openDialog(kind: string) {
  dispatchState({ kind: "OpenDialog", dialog: { kind } });
}

/** 动作栏 34px：高频选片与导出操作。 */
export function ActionBar(props: { snapshot: Snapshot }) {
  // 复用共享状态总线追踪 selected 与可移动介质态，避免网格单选时重建整张 List。
  const busState = signal<{ revision: number; selected: number; removableDir: boolean; currentDir: string | null } | null>(null);
  effect(() => {
    const stop = subscribeStateBus(
      (_ev, next) => {
        const prev = busState();
        const rem = next.removableDir === true;
        const dir = next.currentDir ?? null;
        if (prev == null || prev.selected !== next.selected || prev.revision !== next.revision || prev.removableDir !== rem || prev.currentDir !== dir) {
          busState.set({ revision: next.revision, selected: next.selected, removableDir: rem, currentDir: dir });
        }
      },
      { domains: ["selection", "library"] },
    );
    return stop ?? undefined;
  });
  const selected = () => {
    const fromBus = busState();
    if (fromBus != null && fromBus.revision >= props.snapshot.revision) return fromBus.selected;
    return props.snapshot.selected;
  };
  const isRemovable = () => {
    const fromBus = busState();
    if (fromBus != null && fromBus.revision >= props.snapshot.revision) return fromBus.removableDir;
    return props.snapshot.removableDir === true;
  };
  const currentDir = () => {
    const fromBus = busState();
    if (fromBus != null && fromBus.revision >= props.snapshot.revision) return fromBus.currentDir;
    return props.snapshot.currentDir ?? null;
  };
  const noSelection = () => selected() <= 0;

  return (
    <View testID="action-bar" style={{ minHeight: SHELL_SIZE.actionBar, flexDirection: "row", flexWrap: "wrap", alignItems: "center", columnGap: 4, rowGap: 4, paddingHorizontal: 8, paddingVertical: 4, backgroundColor: token("pitta-list"), borderBottomWidth: HAIRLINE, borderStyle: "solid", borderColor: token("border") }}>
      <Button testID="action-pick" size="sm" label="入选" icon="flag" disabled={noSelection()} onPress={() => dispatchState({ kind: "SetFlag", flag: "pick" })} />
      <Button testID="action-reject" size="sm" label="淘汰" icon="xCircle" disabled={noSelection()} onPress={() => dispatchState({ kind: "SetFlag", flag: "reject" })} />
      <If
        when={!isRemovable()}
        else={
          <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
            <Badge testID="action-removable-readonly" tone="warning" label="只读" />
            <Button
              testID="action-removable-import"
              size="sm"
              label="导入"
              icon="download"
              onPress={() => {
                setPendingImportSource(currentDir());
                openDialog("import");
              }}
            />
          </View>
        }
      >
        <LbButton
          testID="action-delete"
          variant="ghost"
          size="sm"
          disabled={noSelection()}
          onPress={() => openDialog("deleteConfirm")}
          style={{
            height: CONTROL.sm,
            paddingHorizontal: 8,
            borderRadius: RADIUS.inner,
            gap: 6,
          }}
          labelStyle={{
            fontSize: TEXT.caption,
            fontWeight: "500",
            color: noSelection() ? token("muted-foreground") : token("pitta-danger"),
          }}
        >
          <Icon name="trash" size={14} color={noSelection() ? token("muted-foreground") : token("pitta-danger")} />
          {"删除"}
        </LbButton>
      </If>
      <Separator orientation="vertical" style={{ width: HAIRLINE, height: 14, marginHorizontal: 2, backgroundColor: token("border") }} />
      <Button testID="action-export" size="sm" label="导出" icon="upload" onPress={() => openDialog("export")} />
      <View style={{ flexGrow: 1, minWidth: 0 }} />
      <If when={selected() > 0}>
        {() => <Badge testID="action-selected-chip" tone="primary" label={"已选 " + String(selected())} />}
      </If>
    </View>
  );
}
