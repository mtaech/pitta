import { Text, token } from "nsh";
import { Tooltip as LbTooltip } from "nsh-longbridge";
import type { TooltipProps as LbTooltipProps } from "nsh-longbridge";
import { HAIRLINE, RADIUS, TEXT } from "./tokens";

export type TooltipProps = {
  /** 提示文本。 */
  label: string;
  /** 悬停后延迟显示的毫秒数（默认 400）；键盘聚焦立即显示。 */
  delay?: number;
  placement?: LbTooltipProps["placement"];
  /** 受控显示；不传时由 Tooltip 自己维护。 */
  open?: boolean;
  onOpenChange?: LbTooltipProps["onOpenChange"];
  testID?: string;
};

/**
 * Tooltip 封装：基于 nsh-longbridge Tooltip，给元素的 tooltip 属性用（<View tooltip={<Hint label="…" />}>）。
 * 悬停延迟或键盘聚焦后在上方显示气泡；气泡用 popover 表面、0.5px 边框与 12pt 文字，无箭头、无动画。
 */
export function Hint(props: TooltipProps) {
  return (
    <LbTooltip
      placement={props.placement ?? "top"}
      delay={props.delay ?? 400}
      open={props.open}
      onOpenChange={props.onOpenChange}
      style={{
        maxWidth: 240,
        paddingHorizontal: 8,
        paddingVertical: 5,
        borderRadius: RADIUS.inner,
        backgroundColor: token("popover"),
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("border"),
      }}
    >
      <Text testID={props.testID} style={{ fontSize: TEXT.caption, color: token("popover-foreground") }}>
        {props.label}
      </Text>
    </LbTooltip>
  );
}
