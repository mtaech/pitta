import { Text, token, View } from "nsh";
import { Item, ItemActions, ItemContent, ItemDescription, ItemTitle, Switch } from "nsh-longbridge";
import { CONTROLS } from "./sizes";
import { focusRing, RADIUS, TEXT } from "./tokens";

export type ToggleRowProps = {
  /** 标题。 */
  label: string;
  /** 可选说明，一行 12pt 弱化文字。 */
  description?: string;
  /** 开关状态。 */
  checked: boolean;
  onChange?: (checked: boolean) => void;
  disabled?: boolean;
  /** 整行可点切换（默认 true）：点行任意位置都会切换。 */
  rowPress?: boolean;
  testID?: string;
};

/**
 * ToggleRow 是设置行：基于 nsh-longbridge Item 与 Switch。
 * Switch 聚焦后 Space/Enter 切换；rowPress 时整行也可聚焦并切换。
 */
export function ToggleRow(props: ToggleRowProps) {
  const flip = () => {
    if (!props.disabled) props.onChange?.(!props.checked);
  };
  const baseStyle = {
    flexDirection: "row" as const,
    alignItems: "center" as const,
    gap: 12,
    minHeight: CONTROLS.rowHeight,
    paddingHorizontal: 12,
    paddingVertical: 8,
    borderRadius: RADIUS.inner,
    borderWidth: 0,
  };
  const content = (
    <Item size="xs" style={baseStyle}>
      <ItemContent style={{ gap: 2 }}>
        <ItemTitle>
          <Text style={{ fontSize: TEXT.body, fontWeight: "400", color: token("foreground") }}>
            {props.label}
          </Text>
        </ItemTitle>
        <If when={props.description != null}>
          <ItemDescription>
            <Text style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>
              {props.description ?? ""}
            </Text>
          </ItemDescription>
        </If>
      </ItemContent>
      <ItemActions>
        <Switch
          testID={props.testID != null ? props.testID + "-switch" : undefined}
          size="sm"
          checked={props.checked}
          disabled={props.disabled}
          accessibilityLabel={props.label}
          onChange={(e) => props.onChange?.(e.checked)}
        />
      </ItemActions>
    </Item>
  );
  return (
    <If
      when={props.rowPress !== false}
      else={
        <View testID={props.testID}>
          {content}
        </View>
      }
    >
      <View
        testID={props.testID}
        role="button"
        accessibilityLabel={props.label}
        accessibilityState={{ checked: props.checked, disabled: props.disabled ?? false }}
        accessibilityValue={{ text: props.checked ? "on" : "off" }}
        disabled={props.disabled}
        focusable
        onPress={flip}
        style={{ borderRadius: RADIUS.inner }}
        hoverStyle={{ backgroundColor: token("accent") }}
        focusStyle={{ ...focusRing(), outlineOffset: -2 }}
        disabledStyle={{ opacity: 0.5 }}
      >
        {content}
      </View>
    </If>
  );
}
