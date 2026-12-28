// 右键上下文菜单浮层：按 Rust 下发的 contextMenu 快照定位渲染，钳制在视口边界内避免溢出。
import { Scroll, Text, View, signal, token } from "nsh";
import { Icon } from "../../kit";
import { floatingShadow, HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import type { ContextMenuItem, ContextMenuState } from "../state";

export const CONTEXT_MENU_WIDTH = 256;
export const CONTEXT_MENU_ITEM_HEIGHT = 30;
export const CONTEXT_MENU_PADDING = 5;
export const CONTEXT_MENU_MARGIN = 8;
const CONTEXT_MENU_DIVIDER_HEIGHT = 9;

const FALLBACK_VIEWPORT = { width: 1024, height: 600 };

/** 将菜单左上角钳制在视口边界内，防止在 1366x768 或 1024x600 窗口下溢出。 */
export function clampContextMenuPosition(
  x: number,
  y: number,
  itemCount: number,
  viewportWidth: number,
  viewportHeight: number,
  dividerCount = 0,
): { x: number; y: number } {
  const safeW = Number.isFinite(viewportWidth) && viewportWidth > 0 ? viewportWidth : FALLBACK_VIEWPORT.width;
  const safeH = Number.isFinite(viewportHeight) && viewportHeight > 0 ? viewportHeight : FALLBACK_VIEWPORT.height;
  const maxAllowedHeight = Math.max(CONTEXT_MENU_ITEM_HEIGHT + CONTEXT_MENU_PADDING * 2 + 2, safeH - CONTEXT_MENU_MARGIN * 2);
  const rawHeight =
    Math.max(itemCount, 1) * CONTEXT_MENU_ITEM_HEIGHT +
    Math.max(0, dividerCount) * CONTEXT_MENU_DIVIDER_HEIGHT +
    CONTEXT_MENU_PADDING * 2 +
    2;
  const menuHeight = Math.min(rawHeight, maxAllowedHeight);
  const maxX = Math.max(CONTEXT_MENU_MARGIN, safeW - CONTEXT_MENU_WIDTH - CONTEXT_MENU_MARGIN);
  const maxY = Math.max(CONTEXT_MENU_MARGIN, safeH - menuHeight - CONTEXT_MENU_MARGIN);
  const rawX = Number.isFinite(x) ? x : CONTEXT_MENU_MARGIN;
  const rawY = Number.isFinite(y) ? y : CONTEXT_MENU_MARGIN;
  return {
    x: Math.max(CONTEXT_MENU_MARGIN, Math.min(maxX, rawX)),
    y: Math.max(CONTEXT_MENU_MARGIN, Math.min(maxY, rawY)),
  };
}

function resolveIconColor(item: ContextMenuItem, active: boolean): string {
  if (item.disabled === true) return token("muted-foreground");
  if (item.danger === true || item.tone === "danger") return token("pitta-danger");
  if (item.tone === "success") return token("pitta-success");
  if (item.tone === "warning") return token("pitta-warning");
  if (item.tone === "primary") return token("primary");
  return active ? token("foreground") : token("muted-foreground");
}

function resolveRowBg(item: ContextMenuItem, active: boolean): string {
  if (!active || item.disabled === true) return "transparent";
  if (item.danger === true || item.tone === "danger") return token("pitta-list-hover");
  return token("pitta-list-active");
}

export type ContextMenuProps = {
  menu: ContextMenuState | null | undefined;
  onSelectItem: (id: string) => void;
  onClose: () => void;
  onHoverIndex?: (index: number) => void;
  /** 可选视口尺寸覆写；缺省取容器 onLayout 实测值。 */
  viewport?: { width: number; height: number };
};

/** 浮层右键菜单：背景点击关闭，禁用项置灰且不可触发，分组分割线位于项上方，选中项高亮，超长列表滚动。 */
export function ContextMenu(props: ContextMenuProps) {
  const measured = signal<{ width: number; height: number }>(props.viewport ?? FALLBACK_VIEWPORT);
  const hoveredIndex = signal<number | null>(null);

  const viewportOf = () => props.viewport ?? measured();
  const maxHeight = () => Math.max(CONTEXT_MENU_ITEM_HEIGHT + CONTEXT_MENU_PADDING * 2 + 2, viewportOf().height - CONTEXT_MENU_MARGIN * 2);
  const activeIndex = () => hoveredIndex() ?? props.menu?.selected ?? -1;

  const pos = () => {
    const m = props.menu;
    if (m == null) return { x: CONTEXT_MENU_MARGIN, y: CONTEXT_MENU_MARGIN };
    const vp = viewportOf();
    const dividerCount = m.items.reduce((acc, it, idx) => acc + (idx > 0 && it.dividerBefore === true ? 1 : 0), 0);
    return clampContextMenuPosition(m.x, m.y, m.items.length, vp.width, vp.height, dividerCount);
  };

  return (
    <If when={props.menu != null && props.menu.open === true}>
      <View
        testID="context-menu-layer"
        onLayout={(e) => {
          const w = e.bounds.size.width;
          const h = e.bounds.size.height;
          if (w > 0 && h > 0) measured.set({ width: w, height: h });
        }}
        style={{ position: "absolute", top: 0, left: 0, right: 0, bottom: 0 }}
      >
        <View
          testID="context-menu-backdrop"
          accessible
          role="none"
          onPress={() => {
            hoveredIndex.set(null);
            props.onClose();
          }}
          style={{ position: "absolute", top: 0, left: 0, right: 0, bottom: 0 }}
        />
        <View
          testID="context-menu"
          role="menu"
          accessibilityLabel="上下文菜单"
          onMouseLeave={() => hoveredIndex.set(null)}
          style={{
            position: "absolute",
            left: pos().x,
            top: pos().y,
            width: CONTEXT_MENU_WIDTH,
            maxHeight: maxHeight(),
            padding: CONTEXT_MENU_PADDING,
            borderRadius: RADIUS.outer,
            backgroundColor: token("popover"),
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("border"),
            overflow: "hidden",
            boxShadow: floatingShadow(),
          }}
        >
          <Scroll style={{ maxHeight: Math.max(CONTEXT_MENU_ITEM_HEIGHT, maxHeight() - CONTEXT_MENU_PADDING * 2 - 2), flexShrink: 1 }}>
            <Each of={props.menu?.items ?? []} key={(it) => it.id}>
              {(it, index) => (
                <If
                  when={it().divider === true}
                  else={
                    <View style={{ flexDirection: "column" }}>
                      <If when={it().dividerBefore === true && index() > 0}>
                        <View
                          testID={"context-menu-sep-" + it().id}
                          style={{
                            height: HAIRLINE,
                            marginVertical: 4,
                            marginHorizontal: 8,
                            backgroundColor: token("border"),
                          }}
                        />
                      </If>
                      <View
                        testID={"context-menu-item-" + it().id}
                        accessible
                        role="menuitem"
                        accessibilityLabel={it().label}
                        accessibilityState={{
                          disabled: it().disabled === true,
                          selected: activeIndex() === index(),
                        }}
                        onMouseEnter={() => {
                          if (it().disabled === true) return;
                          hoveredIndex.set(index());
                          props.onHoverIndex?.(index());
                        }}
                        onMouseMove={() => {
                          if (it().disabled === true) return;
                          if (hoveredIndex() !== index()) {
                            hoveredIndex.set(index());
                            props.onHoverIndex?.(index());
                          }
                        }}
                        hoverStyle={it().disabled === true ? undefined : { backgroundColor: token("pitta-list-hover") }}
                        onPress={() => {
                          if (it().disabled === true) return;
                          hoveredIndex.set(null);
                          props.onSelectItem(it().id);
                        }}
                        style={{
                          height: CONTEXT_MENU_ITEM_HEIGHT,
                          flexDirection: "row",
                          alignItems: "center",
                          gap: 8,
                          paddingHorizontal: 9,
                          borderRadius: RADIUS.inner,
                          opacity: it().disabled === true ? 0.42 : 1,
                          backgroundColor: resolveRowBg(it(), activeIndex() === index()),
                        }}
                      >
                        <View
                          style={{
                            width: 16,
                            height: 16,
                            flexShrink: 0,
                            alignItems: "center",
                            justifyContent: "center",
                          }}
                        >
                          <If when={it().icon != null}>
                            <Icon
                              name={it().icon ?? "dot"}
                              size={14}
                              color={resolveIconColor(it(), activeIndex() === index())}
                            />
                          </If>
                        </View>
                        <Text
                          style={{
                            flex: 1,
                            minWidth: 0,
                            fontSize: TEXT.label,
                            fontWeight: activeIndex() === index() ? "500" : "400",
                            color:
                              it().disabled === true
                                ? token("muted-foreground")
                                : it().danger === true || it().tone === "danger"
                                  ? token("pitta-danger")
                                  : token("popover-foreground"),
                            numberOfLines: 1,
                            textOverflow: "ellipsis",
                          }}
                        >
                          {it().label}
                        </Text>
                        <If when={it().shortcut != null && (it().shortcut ?? "").length > 0}>
                          <View
                            style={{
                              flexShrink: 0,
                              paddingHorizontal: 5,
                              paddingVertical: 1,
                              borderRadius: 3,
                              backgroundColor: token("kbd"),
                              borderWidth: HAIRLINE,
                              borderStyle: "solid",
                              borderColor: token("pitta-row-border"),
                            }}
                          >
                            <Text
                              style={{
                                fontSize: TEXT.caption,
                                color: token("kbd-foreground"),
                              }}
                            >
                              {it().shortcut ?? ""}
                            </Text>
                          </View>
                        </If>
                      </View>
                    </View>
                  }
                >
                  <View
                    testID={"context-menu-divider-" + it().id}
                    style={{
                      height: HAIRLINE,
                      marginVertical: 4,
                      marginHorizontal: 8,
                      backgroundColor: token("border"),
                    }}
                  />
                </If>
              )}
            </Each>
          </Scroll>
        </View>
      </View>
    </If>
  );
}
