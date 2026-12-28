import { effect, signal, Text, token } from "nsh";
import { Input, InputGroup, InputGroupAddon, InputGroupButton, Kbd, type InputRef } from "nsh-longbridge";
import { Icon } from "./Icon";
import { HAIRLINE, RADIUS, TEXT } from "./tokens";

export type CompositeInputProps = {
  /** 当前文本。 */
  value: string;
  placeholder?: string;
  /** 输入变化回调。 */
  onChange?: (value: string) => void;
  /** 渲染宽度；省略则撑满父容器。 */
  width?: number;
  /** 最小宽度。 */
  minWidth?: number;
  /** 尺寸档位；默认 "md"（32px），"sm" 为紧凑工具条（26px）。 */
  size?: "sm" | "md";
  disabled?: boolean;
  /** 无障碍名称（默认 placeholder）。 */
  label?: string;
  /** 递增触发输入框聚焦（如 Ctrl+F）。 */
  focusTrigger?: number;
  testID?: string;
};

/**
 * CompositeInput 是组合搜索输入：基于 nsh-longbridge InputGroup、InputGroupAddon、Input、InputGroupButton 与 Kbd。
 * 0.5px 边框、4px 圆角；Esc 清空（非空时）；清除按钮可 Tab 聚焦并把焦点还给输入框。
 */
export function CompositeInput(props: CompositeInputProps) {
  const inputRef = signal<InputRef>();
  let lastFocusTrigger = props.focusTrigger ?? 0;
  effect(() => {
    const next = props.focusTrigger ?? 0;
    if (next > 0 && next !== lastFocusTrigger) {
      lastFocusTrigger = next;
      inputRef()?.focus();
    }
  });
  const clear = () => {
    props.onChange?.("");
    inputRef()?.focus();
  };
  const isSm = () => props.size === "sm";
  return (
    <InputGroup
      testID={props.testID}
      size={isSm() ? "sm" : "md"}
      style={{
        height: isSm() ? 26 : 32,
        alignSelf: props.width != null ? "auto" : "stretch",
        width: props.width,
        minWidth: props.minWidth,
        borderRadius: RADIUS.inner,
        backgroundColor: token("pitta-button"),
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("pitta-input"),
        gap: 4,
      }}
    >
      <InputGroupAddon align="inlineStart" style={{ paddingLeft: 8, paddingRight: 0 }}>
        <Icon name="search" size={isSm() ? 13 : 14} color={token("muted-foreground")} />
      </InputGroupAddon>
      <Input
        ref={inputRef}
        testID={props.testID != null ? props.testID + "-input" : undefined}
        value={props.value}
        placeholder={props.placeholder ?? "Search"}
        disabled={props.disabled}
        accessibilityLabel={props.label ?? props.placeholder ?? "Search"}
        autoCapitalize="none"
        autoCorrect={false}
        onChange={(e) => props.onChange?.(e.value)}
        onKeyPress={(e) => {
          if (e.key === "Escape" && props.value !== "") clear();
        }}
        style={{ height: isSm() ? 24 : 30 }}
        inputStyle={{
          fontSize: isSm() ? TEXT.caption : TEXT.label,
          color: token("foreground"),
          placeholderColor: token("muted-foreground"),
        }}
      />
      <InputGroupAddon align="inlineEnd" style={{ paddingRight: 6, paddingLeft: 0 }}>
        <If
          when={props.value !== ""}
          else={
            <Kbd style={{ backgroundColor: "transparent", height: 18, paddingHorizontal: 2 }}>
              <Text style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>{"/"}</Text>
            </Kbd>
          }
        >
          <InputGroupButton
            testID={props.testID != null ? props.testID + "-clear" : undefined}
            variant="ghost"
            iconOnly
            disabled={props.disabled}
            accessibilityLabel={props.label != null ? "Clear " + props.label : "Clear"}
            onPress={clear}
            style={{ width: 20, height: 20, minWidth: 20, minHeight: 20, borderRadius: RADIUS.pill }}
          >
            <Icon name="close" size={10} color={token("muted-foreground")} />
          </InputGroupButton>
        </If>
      </InputGroupAddon>
    </InputGroup>
  );
}
