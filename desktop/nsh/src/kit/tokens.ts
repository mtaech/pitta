// Pitta 设计套件的视觉常量。颜色只经 token() 读取 theme.json，不在组件里写字面色。
import { token } from "nsh";

/** 0.5px 发丝边框宽度（theme.json 的 border-width）。 */
export const HAIRLINE = 0.5;

/** 三档字号：14 正文与按钮，13 次级，12 最小（下限 12px）。 */
export const TEXT = { body: 14, label: 13, caption: 12 } as const;

/** 嵌套圆角同心常量：外 = 内 + 内边距（--radius 4pt 起算）。 */
export const RADIUS = { outer: 8, inner: 4, pill: 999 } as const;

/** 唯一允许的过渡：ease-out 250ms。 */
export const MOTION = { duration: 250, easing: "ease-out" } as const;

/** 控件高度。 */
export const CONTROL = { sm: 26, md: 32, lg: 36 } as const;

export function hairline(colorToken: "border" | "input" | "pitta-row-border"): { borderWidth: number; borderColor: string; borderStyle: "solid" } {
  return { borderWidth: HAIRLINE, borderColor: token(colorToken), borderStyle: "solid" };
}

function shadowToken(name: string): string {
  return token(name as Parameters<typeof token>[0]) as string;
}

/** 卡片阴影：轻量浮起，勾勒区间与层次。 */
export function cardShadow() {
  return [{ x: 0, y: 1, blur: 4, spread: 0, color: shadowToken("pitta-shadow"), inset: false }];
}

/** 暗房 HUD / 工具条阴影。 */
export function hudShadow() {
  return [{ x: 0, y: 4, blur: 14, spread: 0, color: shadowToken("pitta-shadow-strong"), inset: false }];
}

/** 浮层 / 弹窗 / 菜单阴影。 */
export function floatingShadow() {
  return [{ x: 0, y: 8, blur: 24, spread: 0, color: shadowToken("pitta-shadow-strong"), inset: false }];
}

/** 焦点环：2px ring，不占布局格子。 */
export function focusRing(): { outlineWidth: number; outlineColor: string; outlineStyle: "solid"; outlineOffset: number } {
  return { outlineWidth: 2, outlineColor: token("ring"), outlineStyle: "solid", outlineOffset: 1 };
}
