// 可选客户端自绘标题栏：34px 高，支持窗口拖动、侧栏开关与窗口控制按钮。
import { Text, token, View } from "nsh";
import { IconButton } from "../../kit";
import { HAIRLINE, TEXT } from "../../kit/tokens";
import { SHELL_SIZE } from "../style";

export type TitleBarProps = {
  title: string;
  leftOpen?: boolean;
  rightOpen?: boolean;
  onToggleLeft?: () => void;
  onToggleRight?: () => void;
  onToggleTitleBar?: () => void;
  onMinimize?: () => void;
  onMaximize?: () => void;
  onClose?: () => void;
};

/** 自绘标题栏 34px：可拖动窗口，包含可选的面板开关与窗口控制按钮。 */
export function TitleBar(props: TitleBarProps) {
  return (
    <View
      testID="titlebar"
      desktop={{ windowDrag: true }}
      style={{
        height: SHELL_SIZE.titleBar,
        flexShrink: 0,
        flexDirection: "row",
        alignItems: "center",
        paddingHorizontal: 8,
        gap: 6,
        backgroundColor: token("pitta-title-bar"),
        borderBottomWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("border"),
      }}
    >
      <View style={{ flexDirection: "row", alignItems: "center", gap: 2, minWidth: 64 }}>
        <If when={props.onToggleLeft != null}>
          <IconButton
            testID="titlebar-toggle-left"
            icon="panelLeft"
            label={props.leftOpen ? "收起左侧栏" : "展开左侧栏"}
            selected={props.leftOpen === true}
            size="sm"
            onPress={() => props.onToggleLeft?.()}
          />
        </If>
        <If when={props.onToggleRight != null}>
          <IconButton
            testID="titlebar-toggle-right"
            icon="panelRight"
            label={props.rightOpen ? "收起右侧栏" : "展开右侧栏"}
            selected={props.rightOpen === true}
            size="sm"
            onPress={() => props.onToggleRight?.()}
          />
        </If>
      </View>

      <View style={{ flex: 1, minWidth: 0, alignItems: "center", justifyContent: "center" }}>
        <Text
          testID="titlebar-title"
          style={{
            fontSize: TEXT.caption,
            fontWeight: "600",
            color: token("muted-foreground"),
            numberOfLines: 1,
            textOverflow: "ellipsis",
          }}
        >
          {props.title}
        </Text>
      </View>

      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "flex-end", gap: 2, minWidth: 64 }}>
        <If when={props.onToggleTitleBar != null}>
          <IconButton
            testID="titlebar-toggle-client"
            icon="layers"
            label="切换系统标题栏"
            size="sm"
            onPress={() => props.onToggleTitleBar?.()}
          />
        </If>
        <If when={props.onMinimize != null}>
          <IconButton
            testID="titlebar-minimize"
            icon="chevronDown"
            label="最小化窗口"
            size="sm"
            onPress={() => props.onMinimize?.()}
          />
        </If>
        <If when={props.onMaximize != null}>
          <IconButton
            testID="titlebar-maximize"
            icon="grid"
            label="最大化或还原窗口"
            size="sm"
            onPress={() => props.onMaximize?.()}
          />
        </If>
        <If when={props.onClose != null}>
          <IconButton
            testID="titlebar-close"
            icon="close"
            label="关闭窗口"
            size="sm"
            onPress={() => props.onClose?.()}
          />
        </If>
      </View>
    </View>
  );
}
