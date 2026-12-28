import { token } from "nsh";
import { Button as LbButton, type ButtonVariant as LbButtonVariant } from "nsh-longbridge";
import { Icon } from "./Icon";
import { Hint } from "./Tooltip";
import { CONTROL, HAIRLINE, RADIUS, TEXT } from "./tokens";

/** 视觉层级四选一。primary 主操作，secondary 次操作，ghost 无底文字，danger 破坏性操作。 */
export type ButtonVariant = "primary" | "secondary" | "ghost" | "danger";

export type ButtonProps = {
  /** 按钮文字。只有图标时省略，此时请给 hint 或确保图标语义清晰。 */
  label?: string;
  /** 图标名（nsh-icon-lucide 映射）。 */
  icon?: string;
  /** 悬停提示文字（tooltip）。 */
  hint?: string;
  variant?: ButtonVariant;
  size?: "sm" | "md";
  disabled?: boolean;
  busy?: boolean;
  /** 占满父容器宽度。 */
  block?: boolean;
  testID?: string;
  onPress?: () => void;
};

function toLbVariant(variant: ButtonVariant): LbButtonVariant {
  switch (variant) {
    case "primary":
      return "default";
    case "secondary":
      return "secondary";
    case "ghost":
      return "ghost";
    case "danger":
      return "destructive";
  }
}

function bgOf(variant: ButtonVariant, disabled?: boolean): string | undefined {
  if (variant === "ghost") return undefined;
  if (disabled) return token("muted");
  switch (variant) {
    case "primary":
      return token("primary");
    case "secondary":
      return token("pitta-button-secondary");
    case "danger":
      return token("pitta-danger");
  }
}

function fgOf(variant: ButtonVariant, disabled?: boolean): string {
  if (disabled) return token("muted-foreground");
  switch (variant) {
    case "primary":
      return token("primary-foreground");
    case "secondary":
      return token("secondary-foreground");
    case "ghost":
      return token("foreground");
    case "danger":
      return token("pitta-danger-foreground");
  }
}

function hoverBgOf(variant: ButtonVariant): string | undefined {
  switch (variant) {
    case "primary":
      return token("pitta-primary-hover");
    case "secondary":
      return token("pitta-button-secondary-hover");
    case "ghost":
      return token("accent");
    case "danger":
      return token("pitta-danger");
  }
}

function activeBgOf(variant: ButtonVariant): string | undefined {
  switch (variant) {
    case "primary":
      return token("pitta-primary-active");
    case "secondary":
      return token("pitta-button-secondary-active");
    case "ghost":
      return token("pitta-button-active");
    case "danger":
      return token("pitta-danger");
  }
}

/**
 * Button 是基础按钮：基于 nsh-longbridge Button 与 nsh-icon-lucide。
 * 支持 primary、secondary、ghost、danger 四种变体与 sm、md 尺寸；保持 0.5px 边框与 4px 圆角。
 */
export function Button(props: ButtonProps) {
  const variant = () => props.variant ?? "secondary";
  const isSm = () => props.size === "sm";
  const isSecondary = () => variant() === "secondary";
  const isDisabled = () => props.disabled === true;
  const hasBorder = () => isSecondary() || (isDisabled() && variant() !== "ghost");
  return (
    <LbButton
      testID={props.testID}
      variant={toLbVariant(variant())}
      size={isSm() ? "sm" : "md"}
      disabled={props.disabled}
      loading={props.busy}
      tooltip={props.hint == null ? undefined : <Hint label={props.hint} />}
      onPress={() => props.onPress?.()}
      style={{
        height: isSm() ? CONTROL.sm : CONTROL.md,
        alignSelf: props.block ? "stretch" : "auto",
        paddingHorizontal: isSm() ? 8 : 14,
        borderRadius: RADIUS.inner,
        gap: 6,
        backgroundColor: bgOf(variant(), isDisabled()),
        borderWidth: hasBorder() ? HAIRLINE : 0,
        borderStyle: "solid",
        borderColor: hasBorder() ? token("border") : "transparent",
      }}
      hoverStyle={isDisabled() ? undefined : { backgroundColor: hoverBgOf(variant()) }}
      activeStyle={isDisabled() ? undefined : { backgroundColor: activeBgOf(variant()) }}
      disabledStyle={{
        opacity: 0.72,
        backgroundColor: variant() === "ghost" ? "transparent" : token("muted"),
      }}
      labelStyle={{
        fontSize: isSm() ? TEXT.caption : TEXT.body,
        fontWeight: isSm() ? (variant() === "primary" || variant() === "danger" ? "600" : "500") : "600",
        color: fgOf(variant(), isDisabled()),
      }}
    >
      <If when={props.icon != null}>
        <Icon name={props.icon ?? ""} size={isSm() ? 14 : 16} color={fgOf(variant(), isDisabled())} />
      </If>
      {props.label ?? ""}
    </LbButton>
  );
}
