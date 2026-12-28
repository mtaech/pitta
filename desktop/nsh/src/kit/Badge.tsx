import { token } from "nsh";
import type { JSX } from "nsh";
import { Badge as LbBadge, type BadgeVariant as LbBadgeVariant } from "nsh-longbridge";
import { RADIUS, TEXT } from "./tokens";

/** 语义徽标：neutral 中性，primary 强调，success 成功，warning 警告，danger 危险，info 信息。 */
export type BadgeTone = "neutral" | "primary" | "success" | "warning" | "danger" | "info";

export type BadgeProps = {
  /** 文案；不传时取 children。 */
  label?: string;
  children?: JSX.Element;
  tone?: BadgeTone;
  testID?: string;
};

function toLbVariant(tone: BadgeTone): LbBadgeVariant {
  switch (tone) {
    case "primary":
      return "default";
    case "success":
      return "success";
    case "warning":
      return "warning";
    case "danger":
      return "destructive";
    case "info":
      return "info";
    default:
      return "secondary";
  }
}

function bgOf(tone: BadgeTone): string {
  switch (tone) {
    case "primary":
      return token("selection");
    case "success":
      return token("pitta-success");
    case "warning":
      return token("pitta-warning");
    case "danger":
      return token("pitta-danger");
    case "info":
      return token("pitta-info");
    default:
      return token("muted");
  }
}

function fgOf(tone: BadgeTone): string {
  switch (tone) {
    case "primary":
      return token("primary");
    case "success":
      return token("pitta-success-foreground");
    case "warning":
      return token("pitta-warning-foreground");
    case "danger":
      return token("pitta-danger-foreground");
    case "info":
      return token("pitta-info-foreground");
    default:
      return token("muted-foreground");
  }
}

/**
 * Badge 是只读的状态徽标：基于 nsh-longbridge Badge。
 * 无交互、不可聚焦；文字 12pt、600 字重，角色 text 并带无障碍标签。
 */
export function Badge(props: BadgeProps) {
  const tone = () => props.tone ?? "neutral";
  return (
    <LbBadge
      testID={props.testID}
      variant={toLbVariant(tone())}
      accessible
      role="text"
      accessibilityLabel={props.label}
      style={{
        paddingHorizontal: 6,
        minHeight: 18,
        borderRadius: RADIUS.pill,
        backgroundColor: bgOf(tone()),
        borderWidth: 0,
      }}
      labelStyle={{
        fontSize: TEXT.caption,
        fontWeight: "600",
        color: fgOf(tone()),
      }}
    >
      <If when={props.children != null} else={props.label ?? ""}>
        {() => props.children}
      </If>
    </LbBadge>
  );
}
