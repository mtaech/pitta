import { Text, token, View } from "nsh";
import { Item, ItemActions, ItemContent, ItemTitle } from "nsh-longbridge";
import { focusRing, RADIUS, TEXT } from "./tokens";

export type KeyValueRowProps = {
  /** 键名（左侧，弱化文字）。 */
  label: string;
  /** 值（右侧，主文字）。 */
  value: string;
  /** 是否使用等宽数字排版。 */
  mono?: boolean;
  /** 右侧可点（如打开原始文件）；传了 onPress 时整行可聚焦。 */
  onPress?: () => void;
  disabled?: boolean;
  testID?: string;
};

/**
 * KeyValueRow 是键值行：基于 nsh-longbridge Item / ItemContent / ItemTitle / ItemActions。
 * 左键名 13pt 弱化，右值 14pt 主文字，两端对齐。
 */
export function KeyValueRow(props: KeyValueRowProps) {
  const baseStyle = {
    flexDirection: "row" as const,
    alignItems: "center" as const,
    justifyContent: "space-between" as const,
    gap: 12,
    minHeight: 36,
    paddingHorizontal: 12,
    paddingVertical: 6,
    borderRadius: RADIUS.inner,
    borderWidth: 0,
  };
  const body = (
    <Item size="xs" style={baseStyle}>
      <ItemContent style={{ flexShrink: 0, minWidth: 0 }}>
        <ItemTitle>
          <Text style={{ fontSize: TEXT.label, fontWeight: "400", color: token("muted-foreground") }}>
            {props.label}
          </Text>
        </ItemTitle>
      </ItemContent>
      <ItemActions style={{ flex: 1, minWidth: 0, justifyContent: "flex-end" }}>
        <Text style={{ fontSize: TEXT.body, color: token("foreground"), textAlign: "right", flexShrink: 1, minWidth: 0 }}>
          {props.value}
        </Text>
      </ItemActions>
    </Item>
  );
  return (
    <If
      when={props.onPress != null}
      else={
        <View testID={props.testID}>
          {body}
        </View>
      }
    >
      <View
        testID={props.testID}
        accessible
        role="button"
        accessibilityLabel={props.label + ": " + props.value}
        accessibilityState={{ disabled: props.disabled ?? false }}
        disabled={props.disabled}
        focusable
        onPress={props.onPress}
        style={{ borderRadius: RADIUS.inner }}
        hoverStyle={{ backgroundColor: token("accent") }}
        activeStyle={{ backgroundColor: token("pitta-button-active") }}
        focusStyle={{ ...focusRing(), outlineOffset: -2 }}
        disabledStyle={{ opacity: 0.5 }}
      >
        {body}
      </View>
    </If>
  );
}
