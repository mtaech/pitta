import { Text, token } from "nsh";
import {
  Button as LbButton,
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuItem,
  DropdownMenuSeparator,
} from "nsh-longbridge";
import { Icon } from "./Icon";
import { HAIRLINE, RADIUS, TEXT } from "./tokens";

export type DropdownOption<T extends string = string> = {
  value: T;
  label: string;
  disabled?: boolean;
  /** 此项为破坏性操作时用 danger 色文字。 */
  destructive?: boolean;
};

export type DropdownProps<T extends string = string> = {
  /** 可选项。 */
  items: DropdownOption<T>[];
  /** 当前选中值（显示在触发器上）。 */
  value?: T;
  /** 选中项变化。 */
  onChange?: (value: T) => void;
  /** 触发器左侧名称。 */
  label?: string;
  placeholder?: string;
  /** 尺寸档位；默认 "md"（32px），"sm" 为紧凑工具条（26px）。 */
  size?: "sm" | "md";
  disabled?: boolean;
  /** 触发器固定宽度（省略按内容）。 */
  width?: number;
  /** 菜单底部独立的分隔线加一组附加项（如「删除预设」），不受 value 控制。 */
  trailing?: DropdownOption<string>[];
  /** 附加项被选中。 */
  onTrailingSelect?: (value: string) => void;
  testID?: string;
};

function labelOf<T extends string>(items: DropdownOption<T>[], value: T | undefined): string | undefined {
  for (const it of items) {
    if (it.value === value) return it.label;
  }
  return undefined;
}

/**
 * Dropdown 是下拉选择：基于 nsh-longbridge DropdownMenu、DropdownMenuCheckboxItem、DropdownMenuSeparator 与 Button。
 * 键盘与无障碍语义均由 DropdownMenu 提供。
 */
export function Dropdown<T extends string>(props: DropdownProps<T>) {
  const isSm = () => props.size === "sm";
  const current = () => labelOf(props.items, props.value);
  return (
    <DropdownMenu
      placement="bottom"
      align="start"
      size={isSm() ? "sm" : "md"}
      contentStyle={{
        minWidth: 160,
        maxWidth: 320,
        padding: 4,
        borderRadius: RADIUS.outer,
        backgroundColor: token("popover"),
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("border"),
      }}
      trigger={
        <LbButton
          testID={props.testID != null ? props.testID + "-trigger" : undefined}
          variant="outline"
          size={isSm() ? "sm" : "md"}
          disabled={props.disabled}
          accessibilityLabel={(props.label != null ? props.label + ": " : "") + (current() ?? props.placeholder ?? "Select")}
          style={{
            height: isSm() ? 26 : 32,
            minWidth: props.width,
            paddingHorizontal: 8,
            gap: 6,
            borderRadius: RADIUS.inner,
            backgroundColor: token("pitta-button"),
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("pitta-input"),
          }}
        >
          <If when={props.label != null}>
            <Text style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>{props.label}</Text>
          </If>
          <Text
            style={{
              fontSize: isSm() ? TEXT.caption : TEXT.label,
              color: current() == null ? token("muted-foreground") : token("foreground"),
              fontWeight: current() == null ? "400" : "500",
            }}
          >
            {current() ?? props.placeholder ?? "Select"}
          </Text>
          <Icon name="chevronDown" size={12} color={token("muted-foreground")} />
        </LbButton>
      }
    >
      <Each of={props.items} key={(it) => it.value}>
        {(item) => (
          <DropdownMenuCheckboxItem
            checked={props.value === item().value}
            disabled={item().disabled}
            closeOnSelect
            onChange={() => props.onChange?.(item().value)}
            style={{ borderRadius: RADIUS.inner }}
          >
            {item().label}
          </DropdownMenuCheckboxItem>
        )}
      </Each>
      <If when={props.trailing != null && props.trailing.length > 0}>
        <DropdownMenuSeparator style={{ height: HAIRLINE, backgroundColor: token("border") }} />
      </If>
      <Each of={props.trailing ?? []} key={(it) => it.value}>
        {(item) => (
          <DropdownMenuItem
            disabled={item().disabled}
            variant={item().destructive ? "destructive" : "default"}
            closeOnSelect
            onSelect={() => props.onTrailingSelect?.(item().value)}
            style={{ borderRadius: RADIUS.inner }}
          >
            {item().label}
          </DropdownMenuItem>
        )}
      </Each>
    </DropdownMenu>
  );
}
