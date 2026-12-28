// 五区壳体共用的布局常量与样式片段。颜色只经 token() 读取 theme.json，不写字面色。
import { token } from "nsh";
import type { ViewStyle } from "nsh";
import { cardShadow, HAIRLINE, RADIUS, TEXT } from "../kit/tokens";

/** 各分区的固定尺寸（点）。 */
export const SHELL_SIZE = {
  titleBar: 34,
  menuBar: 28,
  header: 38,
  leftRail: 38,
  rightStripe: 32,
  filterBar: 36,
  actionBar: 34,
  statusBar: 24,
  leftDock: 200,
  rightDock: 268,
  bottomDock: 200,
  railButton: 28,
  stripeButton: 26,
} as const;

export function hairline(colorToken: "border" | "pitta-row-border" | "sidebar-border"): ViewStyle {
  return { borderWidth: HAIRLINE, borderStyle: "solid", borderColor: token(colorToken) };
}

/** 卡片容器样式：0.5px 边框、同心外圆角 8 与轻阴影，勾勒区间与层级。 */
export function cardSurface(opts?: { padding?: number; gap?: number; radius?: number }): ViewStyle {
  return {
    flexDirection: "column",
    padding: opts?.padding ?? 10,
    gap: opts?.gap ?? 6,
    borderRadius: opts?.radius ?? RADIUS.outer,
    backgroundColor: token("card"),
    borderWidth: HAIRLINE,
    borderStyle: "solid",
    borderColor: token("border"),
    boxShadow: cardShadow(),
  };
}

/** 内嵌槽位样式：用于卡片内部凹陷的二级控件/行。 */
export function insetSurface(opts?: { padding?: number; gap?: number }): ViewStyle {
  return {
    flexDirection: "column",
    padding: opts?.padding ?? 8,
    gap: opts?.gap ?? 4,
    borderRadius: RADIUS.inner,
    backgroundColor: token("background"),
    borderWidth: HAIRLINE,
    borderStyle: "solid",
    borderColor: token("pitta-row-border"),
  };
}

function zoneToken(name: string): string {
  return token(name as Parameters<typeof token>[0]) as string;
}

export type ViewingCanvasTokens = {
  bg: string;
  well: string;
  ink: string;
  inkMuted: string;
  isFixedDark: boolean;
};

/** Zone A 暗房画布配色（响应式读取 theme.json token，随深浅主题与关灯/背景偏好切换）。 */
export function viewingCanvasTokens(viewingBackground?: string, lightsOut?: string): ViewingCanvasTokens {
  if (lightsOut === "blackout") {
    return {
      bg: zoneToken("zone-a-blackout-bg"),
      well: zoneToken("zone-a-blackout-well"),
      ink: zoneToken("zone-a-badge-fg"),
      inkMuted: zoneToken("zone-a-ink-muted"),
      isFixedDark: true,
    };
  }
  if (lightsOut === "dim") {
    return {
      bg: zoneToken("zone-a-dim-bg"),
      well: zoneToken("zone-a-dim-well"),
      ink: zoneToken("zone-a-badge-fg"),
      inkMuted: zoneToken("zone-a-ink-muted"),
      isFixedDark: true,
    };
  }
  switch (viewingBackground) {
    case "black":
      return {
        bg: zoneToken("zone-a-bg-black"),
        well: zoneToken("zone-a-well-black"),
        ink: zoneToken("zone-a-badge-fg"),
        inkMuted: zoneToken("zone-a-ink-muted"),
        isFixedDark: true,
      };
    case "charcoal":
      return {
        bg: zoneToken("zone-a-bg-charcoal"),
        well: zoneToken("zone-a-well-charcoal"),
        ink: zoneToken("zone-a-badge-fg"),
        inkMuted: zoneToken("zone-a-ink-muted"),
        isFixedDark: true,
      };
    case "mid_gray":
      return {
        bg: zoneToken("zone-a-bg-mid-gray"),
        well: zoneToken("zone-a-well-mid-gray"),
        ink: zoneToken("zone-a-badge-fg"),
        inkMuted: zoneToken("zone-a-badge-fg"),
        isFixedDark: true,
      };
    case "gray18":
      return {
        bg: zoneToken("zone-a-bg-gray18"),
        well: zoneToken("zone-a-well-gray18"),
        ink: zoneToken("zone-a-badge-fg"),
        inkMuted: zoneToken("zone-a-badge-fg"),
        isFixedDark: true,
      };
    default:
      return {
        bg: zoneToken("zone-a-bg"),
        well: zoneToken("zone-a-well"),
        ink: zoneToken("zone-a-ink"),
        inkMuted: zoneToken("zone-a-ink-muted"),
        isFixedDark: false,
      };
  }
}

export type TextTone = "body" | "label" | "caption";

/** 三档文字：正文 14、次级 13、说明与计数 12。 */
export function textStyle(
  tone: TextTone,
  color: "foreground" | "muted-foreground" | "primary" | "danger" = "foreground",
  weight: "400" | "500" | "600" = "400",
) {
  const tokenName = color === "danger" ? "pitta-danger" : color;
  return {
    fontSize: tone === "body" ? TEXT.body : tone === "label" ? TEXT.label : TEXT.caption,
    fontWeight: weight,
    color: token(tokenName),
  };
}

/** 壳体里可点控件的焦点环（2px ring，不占布局格子）。 */
export function shellFocus() {
  return { outlineWidth: 2, outlineColor: token("ring"), outlineStyle: "solid" as const, outlineOffset: -2 };
}

export const SHELL_RADIUS = RADIUS.inner;
