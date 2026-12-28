import { token } from "nsh";
import { Button as LbButton } from "nsh-longbridge";
import { Icon } from "./Icon";
import { Hint } from "./Tooltip";
import { HAIRLINE, RADIUS } from "./tokens";

export type IconButtonProps = {
  /** 图标名。 */
  icon: string;
  /** 无障碍名称，也是悬停提示（必填，图标按钮没有可见文字）。 */
  label: string;
  /** 是否处于选中/开启态（如已收藏、已打开面板）。 */
  selected?: boolean;
  disabled?: boolean;
  size?: "sm" | "md";
  testID?: string;
  onPress?: () => void;
};

/**
 * IconButton 是只有图标的方形按钮：基于 nsh-longbridge Button (iconOnly) 与 nsh-icon-lucide。
 * 无障碍名称必填，选中态使用 selection 底与 0.5px primary 边框。
 */
export function IconButton(props: IconButtonProps) {
  const isSm = () => props.size === "sm";
  const side = () => (isSm() ? 28 : 32);
  return (
    <LbButton
      testID={props.testID}
      variant="ghost"
      iconOnly
      size={isSm() ? "sm" : "md"}
      selected={props.selected}
      disabled={props.disabled}
      accessibilityLabel={props.label}
      tooltip={<Hint label={props.label} />}
      onPress={() => props.onPress?.()}
      style={{
        width: side(),
        height: side(),
        borderRadius: RADIUS.inner,
        backgroundColor: props.selected ? token("selection") : undefined,
        borderWidth: props.selected ? HAIRLINE : 0,
        borderStyle: "solid",
        borderColor: props.selected ? token("primary") : "transparent",
      }}
    >
      <Icon
        name={props.icon}
        size={16}
        color={props.disabled ? token("muted-foreground") : props.selected ? token("primary") : token("foreground")}
      />
    </LbButton>
  );
}
