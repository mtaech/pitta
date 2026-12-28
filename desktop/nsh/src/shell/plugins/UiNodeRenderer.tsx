// 声明式 UiNode 渲染器与熔断降级卡片。
// 覆盖 ui_ir.rs 全部 24 种节点并输出标准 UiEvent JSON。
import { Image, Scroll, signal, Text, token, View } from "nsh";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
  Input,
  Progress,
  Separator,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow as LbTableRow,
} from "nsh-longbridge";
import { PluginApi } from "pitta-native";
import { Badge, Button, Dropdown, EmptyState, KeyValueRow, SliderRow, Tabs, ToggleRow, type BadgeTone } from "../../kit";
import { HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";

export type Spacing = "xs" | "sm" | "md" | "lg";
export type Align = "start" | "center" | "end" | "stretch";
export type TextStyleName = "title" | "body" | "caption" | "mono_body" | "mono_caption";
export type ToneName = "primary" | "secondary" | "muted" | "accent" | "success" | "warning" | "danger";
export type SemanticTone = "neutral" | "accent" | "success" | "warning" | "danger" | "info";
export type ButtonVariant = "primary" | "secondary" | "ghost" | "danger";

export type ListItem = {
  id: string;
  title: string;
  subtitle?: string | null;
  badge?: string | null;
  action_id?: string | null;
};

export type SelectOption = {
  value: string;
  label: string;
};

export type DisabledOption = {
  value: string;
  reason?: string | null;
};

export type BadgeSpec = {
  label: string;
  tone?: SemanticTone;
};

export type TabItemSpec = {
  id: string;
  label: string;
  badge?: string | null;
  content: UiNode;
};

export type TableColumn = {
  key: string;
  label: string;
  width_px?: number | null;
  mono?: boolean;
};

export type TableRow = {
  id: string;
  cells: string[];
  badge?: BadgeSpec | null;
};

export type EmptyStateAction = {
  id: string;
  label: string;
  variant?: ButtonVariant;
};

export type ImageSource =
  | { kind: "plugin_asset"; path: string }
  | { kind: "photo_thumbnail"; rel_path: string }
  | { kind: "base64_png"; data: string };

export type ImageOverlayBox = {
  bbox: [number, number, number, number];
  label: string;
  caption?: string | null;
  active?: boolean;
  tone?: SemanticTone;
  action_id?: string | null;
};

export type UiNode =
  | { type: "v_stack"; gap: Spacing; children: UiNode[] }
  | { type: "h_stack"; gap: Spacing; align: Align; children: UiNode[] }
  | { type: "section"; title: string; collapsible?: boolean; children: UiNode[] }
  | { type: "scroll_area"; max_height?: number | null; child: UiNode }
  | { type: "split"; ratio: number; left: UiNode; right: UiNode }
  | { type: "divider" }
  | { type: "text"; value: string; style: TextStyleName; tone: ToneName }
  | { type: "key_value"; label: string; value: string; mono?: boolean }
  | { type: "badge"; label: string; tone: SemanticTone }
  | { type: "progress"; value?: number | null; label?: string | null }
  | { type: "list"; items: ListItem[]; empty_text: string }
  | { type: "image"; source: ImageSource; aspect?: number | null; clickable_action?: string | null; overlays?: ImageOverlayBox[] }
  | { type: "button"; id: string; label: string; variant: ButtonVariant; disabled?: boolean }
  | { type: "toggle"; id: string; label: string; checked: boolean }
  | { type: "select"; id: string; label: string; value: string; options: SelectOption[] }
  | { type: "slider"; id: string; label: string; value: number; min: number; max: number; step: number }
  | { type: "text_input"; id: string; placeholder: string; value: string; secret?: boolean }
  | { type: "segmented"; id: string; value: string; options: SelectOption[]; disabled_options?: DisabledOption[] }
  | { type: "combobox"; id: string; label: string; value: string; placeholder?: string; search_placeholder?: string; options: SelectOption[]; clearable?: boolean }
  | { type: "tabs"; id: string; active: string; tabs: TabItemSpec[] }
  | { type: "grid"; columns: number; gap: Spacing; children: UiNode[] }
  | { type: "card"; id: string; title: string; subtitle?: string | null; badges?: BadgeSpec[]; clickable_action?: string | null; active?: boolean; children?: UiNode[] }
  | { type: "table"; id: string; columns: TableColumn[]; rows: TableRow[]; empty_text?: string; selectable?: boolean }
  | { type: "empty_state"; icon?: string | null; title: string; description?: string | null; action?: EmptyStateAction | null };

export type UiEvent =
  | { type: "mount" }
  | { type: "context_changed" }
  | { type: "click"; id: string }
  | { type: "toggle_changed"; id: string; checked: boolean }
  | { type: "select_changed"; id: string; value: string }
  | { type: "slider_changed"; id: string; value: number }
  | { type: "text_changed"; id: string; value: string }
  | { type: "text_submitted"; id: string; value: string }
  | { type: "tab_changed"; id: string; tab_id: string }
  | { type: "row_click"; id: string; row_id: string }
  | { type: "search_changed"; id: string; query: string };

const SPACING_PX: Record<Spacing, number> = {
  xs: 4,
  sm: 8,
  md: 12,
  lg: 16,
};

function spacingPx(gap: Spacing): number {
  return SPACING_PX[gap] ?? 8;
}

function alignItemsOf(align: Align): "flex-start" | "center" | "flex-end" | "stretch" {
  switch (align) {
    case "center":
      return "center";
    case "end":
      return "flex-end";
    case "stretch":
      return "stretch";
    default:
      return "flex-start";
  }
}

function badgeToneOf(tone: SemanticTone | undefined): BadgeTone {
  switch (tone) {
    case "accent":
      return "primary";
    case "success":
      return "success";
    case "warning":
      return "warning";
    case "danger":
      return "danger";
    case "info":
      return "info";
    default:
      return "neutral";
  }
}

function textColorOf(tone: ToneName): string {
  switch (tone) {
    case "secondary":
    case "muted":
      return token("muted-foreground") as string;
    case "accent":
      return token("primary") as string;
    case "success":
      return token("pitta-success") as string;
    case "warning":
      return token("pitta-warning") as string;
    case "danger":
      return token("pitta-danger") as string;
    default:
      return token("foreground") as string;
  }
}

function overlayBorderColor(tone: SemanticTone | undefined): string {
  switch (tone) {
    case "accent":
      return token("primary") as string;
    case "success":
      return token("pitta-success") as string;
    case "warning":
      return token("pitta-warning") as string;
    case "danger":
      return token("pitta-danger") as string;
    case "info":
      return token("pitta-info") as string;
    default:
      return token("ring") as string;
  }
}

function clamp01(value: number): number {
  if (!Number.isFinite(value)) return 0;
  if (value < 0) return 0;
  if (value > 1) return 1;
  return value;
}

export function imageSrcOf(source: ImageSource, pluginId?: string): string | null {
  if (source.kind === "base64_png") return "data:image/png;base64," + source.data;
  if (source.kind === "plugin_asset" || source.kind === "photo_thumbnail") {
    const rawPath = source.kind === "plugin_asset" ? source.path : source.rel_path;
    if (typeof rawPath !== "string" || rawPath.length === 0) return null;
    if (rawPath.startsWith("data:")) return rawPath;
    try {
      const api = PluginApi as unknown as {
        resolveImageSource?: (pluginId: string, kind: string, path: string) => unknown;
      };
      if (typeof api.resolveImageSource === "function") {
        const res = api.resolveImageSource(pluginId ?? "", source.kind, rawPath) as {
          ok?: unknown;
          src?: unknown;
          error?: unknown;
        } | null | undefined;
        if (res != null && res.ok === true && typeof res.src === "string" && res.src.length > 0) {
          return res.src;
        }
      }
    } catch {
      // 解析异常时统一返回 null 走无图占位，严禁将裸相对路径或 RAW 路径直接传给 <Image>
    }
    return null;
  }
  return null;
}

const uiNodeIds = new WeakMap<object, number>();
let nextUiNodeId = 1;

export function uiNodeInstanceKey(node: UiNode): string {
  let id = uiNodeIds.get(node);
  if (id == null) {
    id = nextUiNodeId++;
    uiNodeIds.set(node, id);
  }
  return node.type + "#" + String(id);
}

function SectionNode(props: {
  title: string;
  collapsible: boolean;
  children: UiNode[];
  pluginId?: string;
  onEvent?: (ev: UiEvent) => void;
  testIDPrefix: string;
}) {
  const collapsed = signal(false);
  return (
    <View
      testID={props.testIDPrefix + "-section"}
      style={{
        flexDirection: "column",
        gap: 8,
        padding: 10,
        borderRadius: RADIUS.outer,
        backgroundColor: token("pitta-group-box"),
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("border"),
      }}
    >
      <View
        accessible
        role={props.collapsible ? "button" : "header"}
        accessibilityLabel={props.title}
        focusable={props.collapsible}
        onPress={() => {
          if (props.collapsible) collapsed.set(!collapsed());
        }}
        style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 }}
      >
        <Text style={{ fontSize: TEXT.body, fontWeight: "600", color: token("foreground") }}>{props.title}</Text>
        <If when={props.collapsible}>
          <Text style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>{collapsed() ? "展开" : "收起"}</Text>
        </If>
      </View>
      <If when={!collapsed()}>
        <View style={{ flexDirection: "column", gap: 6 }}>
          <Each of={props.children} key={(_c, idx) => idx}>
            {(child, idx) => (
              <UiNodeRenderer node={child()} pluginId={props.pluginId} onEvent={props.onEvent} testIDPrefix={props.testIDPrefix + "-s" + String(idx())} />
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}

function ComboboxNode(props: {
  id: string;
  label: string;
  value: string;
  placeholder?: string;
  searchPlaceholder?: string;
  options: SelectOption[];
  clearable?: boolean;
  onEvent?: (ev: UiEvent) => void;
  testIDPrefix: string;
}) {
  const query = signal("");
  const filteredOptions = () => {
    const q = query().trim().toLowerCase();
    if (q.length === 0) return props.options;
    return props.options.filter((opt) => opt.label.toLowerCase().includes(q) || opt.value.toLowerCase().includes(q));
  };
  return (
    <View testID={props.testIDPrefix + "-combobox-" + props.id} style={{ flexDirection: "column", gap: 6 }}>
      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
        <Text style={{ fontSize: TEXT.label, fontWeight: "500", color: token("foreground") }}>{props.label}</Text>
        <If when={props.clearable === true && props.value !== ""}>
          <Button
            testID={props.testIDPrefix + "-combobox-clear-" + props.id}
            label="清除"
            variant="ghost"
            size="sm"
            onPress={() => props.onEvent?.({ type: "select_changed", id: props.id, value: "" })}
          />
        </If>
      </View>
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          height: 30,
          paddingHorizontal: 8,
          borderRadius: RADIUS.inner,
          backgroundColor: token("pitta-button"),
          borderWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("pitta-input"),
        }}
      >
        <Input
          testID={props.testIDPrefix + "-combobox-search-" + props.id}
          value={query()}
          placeholder={props.searchPlaceholder ?? props.placeholder ?? "搜索选项"}
          accessibilityLabel={props.label}
          autoCapitalize="none"
          autoCorrect={false}
          onChange={(e) => {
            query.set(e.value);
            props.onEvent?.({ type: "search_changed", id: props.id, query: e.value });
          }}
          inputStyle={{
            fontSize: TEXT.label,
            color: token("foreground"),
            placeholderColor: token("muted-foreground"),
          }}
          style={{
            flex: 1,
            minWidth: 0,
            height: 28,
            padding: 0,
          }}
        />
      </View>
      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
        <Each of={filteredOptions()} key={(opt) => opt.value}>
          {(opt) => {
            const active = () => opt().value === props.value;
            return (
              <View
                testID={props.testIDPrefix + "-combobox-opt-" + props.id + "-" + opt().value}
                accessible
                role="option"
                accessibilityLabel={opt().label}
                accessibilityState={{ selected: active() }}
                focusable
                onPress={() => props.onEvent?.({ type: "select_changed", id: props.id, value: opt().value })}
                style={{
                  paddingHorizontal: 8,
                  paddingVertical: 4,
                  borderRadius: RADIUS.inner,
                  backgroundColor: active() ? token("selection") : token("pitta-button"),
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: active() ? token("primary") : token("border"),
                }}
              >
                <Text style={{ fontSize: TEXT.caption, color: active() ? token("primary") : token("foreground") }}>{opt().label}</Text>
              </View>
            );
          }}
        </Each>
      </View>
    </View>
  );
}

function TabsNode(props: {
  id: string;
  active: string;
  tabs: TabItemSpec[];
  pluginId?: string;
  onEvent?: (ev: UiEvent) => void;
  testIDPrefix: string;
}) {
  const currentId = signal(props.active);
  const activeTab = () => props.tabs.find((t) => t.id === currentId()) ?? props.tabs[0] ?? null;
  const tabItems = () =>
    props.tabs.map((t) => {
      const parsed = t.badge != null && /^\d+$/.test(t.badge) ? Number(t.badge) : undefined;
      return { value: t.id, label: t.label, count: parsed };
    });
  return (
    <View testID={props.testIDPrefix + "-tabs-" + props.id} style={{ flexDirection: "column", gap: 8 }}>
      <Tabs
        testID={props.testIDPrefix + "-tablist-" + props.id}
        items={tabItems()}
        value={activeTab()?.id ?? ""}
        onChange={(nextId) => {
          currentId.set(nextId);
          props.onEvent?.({ type: "tab_changed", id: props.id, tab_id: nextId });
        }}
      />
      <Each
        of={activeTab() != null ? [activeTab()!] : []}
        key={(t) => t.id + ":" + uiNodeInstanceKey(t.content)}
      >
        {(t) => (
          <UiNodeRenderer
            node={t().content}
            pluginId={props.pluginId}
            onEvent={props.onEvent}
            testIDPrefix={props.testIDPrefix + "-tabcontent"}
          />
        )}
      </Each>
    </View>
  );
}

export type UiNodeRendererProps = {
  node: UiNode;
  pluginId?: string;
  onEvent?: (ev: UiEvent) => void;
  testIDPrefix?: string;
};

/** 递归渲染声明式 UiNode（覆盖全部 24 种节点；按节点引用键控确保动态更新即刻生效）。 */
export function UiNodeRenderer(props: UiNodeRendererProps) {
  return (
    <Each of={[props.node]} key={(n) => uiNodeInstanceKey(n)}>
      {(cur) => (
        <UiNodeStatic
          node={cur()}
          pluginId={props.pluginId}
          onEvent={props.onEvent}
          testIDPrefix={props.testIDPrefix}
        />
      )}
    </Each>
  );
}

function UiNodeStatic(props: UiNodeRendererProps) {
  const prefix = props.testIDPrefix ?? "ui-node";
  const emit = (ev: UiEvent) => props.onEvent?.(ev);
  const node = props.node;

  switch (node.type) {
    case "v_stack":
      return (
        <View testID={prefix + "-v-stack"} style={{ flexDirection: "column", gap: spacingPx(node.gap) }}>
          <Each of={node.children} key={(_c, idx) => idx}>
            {(child, idx) => <UiNodeRenderer node={child()} pluginId={props.pluginId} onEvent={emit} testIDPrefix={prefix + "-v" + String(idx())} />}
          </Each>
        </View>
      );

    case "h_stack":
      return (
        <View testID={prefix + "-h-stack"} style={{ flexDirection: "row", flexWrap: "wrap", gap: spacingPx(node.gap), alignItems: alignItemsOf(node.align) }}>
          <Each of={node.children} key={(_c, idx) => idx}>
            {(child, idx) => <UiNodeRenderer node={child()} pluginId={props.pluginId} onEvent={emit} testIDPrefix={prefix + "-h" + String(idx())} />}
          </Each>
        </View>
      );

    case "section":
      return (
        <SectionNode
          title={node.title}
          collapsible={node.collapsible === true}
          children={node.children}
          pluginId={props.pluginId}
          onEvent={emit}
          testIDPrefix={prefix}
        />
      );

    case "scroll_area":
      return (
        <Scroll
          testID={prefix + "-scroll"}
          style={{
            flexShrink: 1,
            minHeight: 0,
            maxHeight: node.max_height != null && node.max_height > 0 ? node.max_height : 320,
          }}
        >
          <UiNodeRenderer node={node.child} pluginId={props.pluginId} onEvent={emit} testIDPrefix={prefix + "-sc"} />
        </Scroll>
      );

    case "split": {
      const clamped = Math.max(0.15, Math.min(0.85, Number.isFinite(node.ratio) ? node.ratio : 0.5));
      return (
        <View testID={prefix + "-split"} style={{ flexDirection: "row", gap: 8, alignItems: "stretch" }}>
          <View style={{ flex: clamped, minWidth: 0 }}>
            <UiNodeRenderer node={node.left} pluginId={props.pluginId} onEvent={emit} testIDPrefix={prefix + "-left"} />
          </View>
          <View style={{ flex: 1 - clamped, minWidth: 0 }}>
            <UiNodeRenderer node={node.right} pluginId={props.pluginId} onEvent={emit} testIDPrefix={prefix + "-right"} />
          </View>
        </View>
      );
    }

    case "divider":
      return (
        <Separator
          testID={prefix + "-divider"}
          style={{
            height: HAIRLINE,
            backgroundColor: token("border"),
            marginVertical: 4,
          }}
        />
      );

    case "text": {
      const fontSize =
        node.style === "title"
          ? TEXT.body
          : node.style === "body" || node.style === "mono_body"
            ? TEXT.label
            : TEXT.caption;
      const fontWeight = node.style === "title" ? "600" : "400";
      const isMono = node.style === "mono_body" || node.style === "mono_caption";
      return (
        <Text
          testID={prefix + "-text"}
          style={{
            fontSize,
            fontWeight,
            color: textColorOf(node.tone),
            fontVariant: isMono ? ["tabular-nums"] : undefined,
          }}
        >
          {node.value}
        </Text>
      );
    }

    case "key_value":
      return (
        <KeyValueRow
          testID={prefix + "-kv"}
          label={node.label}
          value={node.value}
          mono={node.mono === true}
        />
      );

    case "badge":
      return <Badge testID={prefix + "-badge"} label={node.label} tone={badgeToneOf(node.tone)} />;

    case "progress": {
      const pct = node.value != null && Number.isFinite(node.value) ? Math.round(clamp01(node.value) * 100) : null;
      return (
        <View testID={prefix + "-progress"} style={{ flexDirection: "column", gap: 4 }}>
          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
            <If when={node.label != null && node.label !== ""}>
              <Text style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>{node.label ?? ""}</Text>
            </If>
            <Text style={{ fontSize: TEXT.caption, color: token("muted-foreground"), fontVariant: ["tabular-nums"] }}>
              {pct != null ? String(pct) + "%" : "处理中"}
            </Text>
          </View>
          <Progress
            value={pct ?? 0}
            indeterminate={pct == null}
            accessibilityLabel={node.label ?? "进度"}
            trackStyle={{ height: 6, borderRadius: RADIUS.pill, backgroundColor: token("muted") }}
            indicatorStyle={{ height: 6, borderRadius: RADIUS.pill, backgroundColor: token("primary") }}
          />
        </View>
      );
    }

    case "list":
      return (
        <View testID={prefix + "-list"} style={{ flexDirection: "column", gap: 4 }}>
          <If
            when={node.items.length > 0}
            else={
              <Text testID={prefix + "-list-empty"} style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>
                {node.empty_text}
              </Text>
            }
          >
            <Each of={node.items} key={(item) => item.id}>
              {(item) => (
                <View
                  testID={prefix + "-list-item-" + item().id}
                  accessible
                  role={item().action_id != null ? "button" : "text"}
                  accessibilityLabel={item().title}
                  focusable={item().action_id != null}
                  onPress={() => {
                    const actionId = item().action_id;
                    if (actionId != null && actionId !== "") emit({ type: "click", id: actionId });
                  }}
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 8,
                    paddingHorizontal: 10,
                    paddingVertical: 6,
                    borderRadius: RADIUS.inner,
                    backgroundColor: token("pitta-list"),
                    borderWidth: HAIRLINE,
                    borderStyle: "solid",
                    borderColor: token("pitta-row-border"),
                  }}
                >
                  <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                    <Text style={{ fontSize: TEXT.label, fontWeight: "500", color: token("foreground") }}>{item().title}</Text>
                    <If when={item().subtitle != null && item().subtitle !== ""}>
                      <Text style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>{item().subtitle ?? ""}</Text>
                    </If>
                  </View>
                  <If when={item().badge != null && item().badge !== ""}>
                    <Badge label={item().badge ?? ""} tone="neutral" />
                  </If>
                </View>
              )}
            </Each>
          </If>
        </View>
      );

    case "image": {
      const src = imageSrcOf(node.source, props.pluginId);
      const overlays = node.overlays ?? [];
      const hasAspect = typeof node.aspect === "number" && Number.isFinite(node.aspect) && node.aspect > 0;
      return (
        <View
          testID={prefix + "-image"}
          accessible={node.clickable_action != null}
          role={node.clickable_action != null ? "button" : "image"}
          focusable={node.clickable_action != null}
          onPress={() => {
            if (node.clickable_action != null && node.clickable_action !== "") {
              emit({ type: "click", id: node.clickable_action });
            }
          }}
          style={{
            position: "relative",
            width: "100%",
            height: hasAspect ? undefined : 160,
            aspectRatio: hasAspect ? (node.aspect as number) : undefined,
            borderRadius: RADIUS.inner,
            backgroundColor: token("muted"),
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("border"),
            overflow: "hidden",
            alignItems: "center",
            justifyContent: "center",
          }}
        >
          <If
            when={src != null}
            else={<Text style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>{"无图像资源"}</Text>}
          >
            <Image src={src ?? ""} style={{ width: "100%", height: "100%" }} />
          </If>
          <Each of={overlays} key={(ov, idx) => ov.label + ":" + String(idx)}>
            {(ov, idx) => {
              const b = ov().bbox;
              const x1 = clamp01(b[0]);
              const y1 = clamp01(b[1]);
              const x2 = clamp01(b[2]);
              const y2 = clamp01(b[3]);
              const leftPct: `${number}%` = `${Math.round(x1 * 100)}%`;
              const topPct: `${number}%` = `${Math.round(y1 * 100)}%`;
              const widthPct: `${number}%` = `${Math.max(2, Math.round(Math.max(0, x2 - x1) * 100))}%`;
              const heightPct: `${number}%` = `${Math.max(2, Math.round(Math.max(0, y2 - y1) * 100))}%`;
              const isActive = ov().active === true;
              const hasCaption = typeof ov().caption === "string" && (ov().caption as string).length > 0;
              return (
                <View
                  testID={prefix + "-image-overlay-" + String(idx())}
                  accessible
                  role={ov().action_id != null ? "button" : "text"}
                  accessibilityLabel={hasCaption ? ov().label + " " + ov().caption! : ov().label}
                  focusable={ov().action_id != null}
                  onPress={() => {
                    const actionId = ov().action_id;
                    if (actionId != null && actionId !== "") emit({ type: "click", id: actionId });
                  }}
                  style={{
                    position: "absolute",
                    left: leftPct,
                    top: topPct,
                    width: widthPct,
                    height: heightPct,
                    borderWidth: HAIRLINE,
                    borderStyle: "solid",
                    borderColor: isActive ? token("primary") : overlayBorderColor(ov().tone),
                    backgroundColor: isActive ? token("selection") : undefined,
                    borderRadius: RADIUS.inner,
                  }}
                >
                  <View
                    style={{
                      alignSelf: "flex-start",
                      paddingHorizontal: 4,
                      paddingVertical: 1,
                      backgroundColor: token("popover"),
                    }}
                  >
                    <Text
                      style={{
                        fontSize: TEXT.caption,
                        fontWeight: "600",
                        color: isActive ? token("primary") : token("foreground"),
                      }}
                    >
                      {ov().label}
                    </Text>
                    <If when={hasCaption}>
                      <Text
                        testID={prefix + "-image-overlay-caption-" + String(idx())}
                        style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}
                      >
                        {ov().caption ?? ""}
                      </Text>
                    </If>
                  </View>
                </View>
              );
            }}
          </Each>
        </View>
      );
    }

    case "button":
      return (
        <Button
          testID={prefix + "-btn-" + node.id}
          label={node.label}
          variant={node.variant}
          size="sm"
          disabled={node.disabled === true}
          onPress={() => emit({ type: "click", id: node.id })}
        />
      );

    case "toggle":
      return (
        <ToggleRow
          testID={prefix + "-toggle-" + node.id}
          label={node.label}
          checked={node.checked}
          onChange={(checked) => emit({ type: "toggle_changed", id: node.id, checked })}
        />
      );

    case "select":
      return (
        <Dropdown
          testID={prefix + "-select-" + node.id}
          label={node.label}
          value={node.value}
          items={node.options}
          onChange={(value) => emit({ type: "select_changed", id: node.id, value })}
        />
      );

    case "slider":
      return (
        <SliderRow
          testID={prefix + "-slider-" + node.id}
          label={node.label}
          value={node.value}
          min={node.min}
          max={node.max}
          step={node.step}
          onChange={(value) => emit({ type: "slider_changed", id: node.id, value })}
        />
      );

    case "text_input":
      return (
        <View
          testID={prefix + "-input-box-" + node.id}
          style={{
            flexDirection: "row",
            alignItems: "center",
            height: 30,
            paddingHorizontal: 8,
            borderRadius: RADIUS.inner,
            backgroundColor: token("pitta-button"),
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("pitta-input"),
          }}
        >
          <Input
            testID={prefix + "-input-" + node.id}
            variant="unstyled"
            value={node.value}
            placeholder={node.placeholder}
            masked={node.secret === true}
            accessibilityLabel={node.placeholder || node.id}
            autoCapitalize="none"
            autoCorrect={false}
            onChange={(e) => emit({ type: "text_changed", id: node.id, value: e.value })}
            onSubmit={(e) => emit({ type: "text_submitted", id: node.id, value: e.value })}
            style={{
              flex: 1,
              minWidth: 0,
              height: 28,
            }}
            inputStyle={{
              fontSize: TEXT.label,
              color: token("foreground"),
              placeholderColor: token("muted-foreground"),
            }}
          />
        </View>
      );

    case "segmented": {
      const disabledMap = new Map<string, string>();
      const disabledReasons: string[] = [];
      for (const d of node.disabled_options ?? []) {
        const reason = typeof d.reason === "string" ? d.reason.trim() : "";
        disabledMap.set(d.value, reason);
        if (reason.length > 0 && !disabledReasons.includes(reason)) {
          const optLabel = node.options.find((o) => o.value === d.value)?.label ?? d.value;
          disabledReasons.push(optLabel + ": " + reason);
        }
      }
      return (
        <View style={{ flexDirection: "column", gap: 4 }}>
          <View
            testID={prefix + "-segmented-" + node.id}
            role="radiogroup"
            style={{
              flexDirection: "row",
              flexWrap: "wrap",
              gap: 4,
              padding: 2,
              borderRadius: RADIUS.inner,
              backgroundColor: token("pitta-tab-track"),
              borderWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("border"),
            }}
          >
            <Each of={node.options} key={(opt) => opt.value}>
              {(opt) => {
                const selected = () => opt().value === node.value;
                const disabled = () => disabledMap.has(opt().value);
                const reason = () => disabledMap.get(opt().value) ?? "";
                return (
                  <View
                    testID={prefix + "-seg-" + node.id + "-" + opt().value}
                    accessible
                    role="radio"
                    accessibilityLabel={reason().length > 0 ? opt().label + " " + reason() : opt().label}
                    accessibilityState={{ checked: selected(), disabled: disabled() }}
                    disabled={disabled()}
                    focusable={!disabled()}
                    onPress={() => {
                      if (!disabled() && !selected()) emit({ type: "select_changed", id: node.id, value: opt().value });
                    }}
                    style={{
                      height: 26,
                      paddingHorizontal: 10,
                      alignItems: "center",
                      justifyContent: "center",
                      borderRadius: RADIUS.inner,
                      backgroundColor: selected() ? token("pitta-tab-active") : token("pitta-tab-track"),
                      opacity: disabled() ? 0.45 : 1,
                    }}
                  >
                    <Text style={{ fontSize: TEXT.caption, fontWeight: selected() ? "600" : "400", color: selected() ? token("foreground") : token("pitta-tab-fg") }}>
                      {opt().label}
                    </Text>
                  </View>
                );
              }}
            </Each>
          </View>
          <If when={disabledReasons.length > 0}>
            <Text testID={prefix + "-seg-reasons-" + node.id} style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>
              {disabledReasons.join(" / ")}
            </Text>
          </If>
        </View>
      );
    }

    case "combobox":
      return (
        <ComboboxNode
          id={node.id}
          label={node.label}
          value={node.value}
          placeholder={node.placeholder}
          searchPlaceholder={node.search_placeholder}
          options={node.options}
          clearable={node.clearable}
          onEvent={emit}
          testIDPrefix={prefix}
        />
      );

    case "tabs":
      return <TabsNode id={node.id} active={node.active} tabs={node.tabs} pluginId={props.pluginId} onEvent={emit} testIDPrefix={prefix} />;

    case "grid": {
      const cols = Math.max(1, Math.min(6, Math.round(node.columns || 2)));
      const rows: UiNode[][] = [];
      for (let i = 0; i < node.children.length; i += cols) {
        rows.push(node.children.slice(i, i + cols));
      }
      return (
        <View testID={prefix + "-grid"} style={{ flexDirection: "column", gap: spacingPx(node.gap) }}>
          <Each of={rows} key={(_row, rIdx) => rIdx}>
            {(row, rIdx) => (
              <View style={{ flexDirection: "row", gap: spacingPx(node.gap), alignItems: "stretch" }}>
                <Each of={row()} key={(_cell, cIdx) => cIdx}>
                  {(cell, cIdx) => (
                    <View style={{ flex: 1, minWidth: 0 }}>
                      <UiNodeRenderer node={cell()} pluginId={props.pluginId} onEvent={emit} testIDPrefix={prefix + "-g" + String(rIdx()) + "-" + String(cIdx())} />
                    </View>
                  )}
                </Each>
              </View>
            )}
          </Each>
        </View>
      );
    }

    case "card": {
      const cardInner = (
        <Card
          style={{
            gap: 8,
            padding: 12,
            borderRadius: RADIUS.outer,
            backgroundColor: token("card"),
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: node.active ? token("primary") : token("border"),
          }}
        >
          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
            <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
              <CardHeader style={{ padding: 0, gap: 2 }}>
                <CardTitle>
                  <Text style={{ fontSize: TEXT.body, fontWeight: "600", color: token("card-foreground") }}>{node.title}</Text>
                </CardTitle>
                <If when={node.subtitle != null && node.subtitle !== ""}>
                  <CardDescription>
                    <Text style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>{node.subtitle ?? ""}</Text>
                  </CardDescription>
                </If>
              </CardHeader>
            </View>
            <If when={(node.badges?.length ?? 0) > 0}>
              <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
                <Each of={node.badges ?? []} key={(b, idx) => b.label + ":" + String(idx)}>
                  {(b) => <Badge label={b().label} tone={badgeToneOf(b().tone)} />}
                </Each>
              </View>
            </If>
          </View>
          <If when={(node.children?.length ?? 0) > 0}>
            <CardContent style={{ flexDirection: "column", gap: 6, padding: 0 }}>
              <Each of={node.children ?? []} key={(_c, idx) => idx}>
                {(child, idx) => <UiNodeRenderer node={child()} pluginId={props.pluginId} onEvent={emit} testIDPrefix={prefix + "-c" + String(idx())} />}
              </Each>
            </CardContent>
          </If>
        </Card>
      );
      if (node.clickable_action != null && node.clickable_action !== "") {
        return (
          <View
            testID={prefix + "-card-" + node.id}
            accessible
            role="button"
            focusable
            onPress={() => emit({ type: "click", id: node.clickable_action! })}
          >
            {cardInner}
          </View>
        );
      }
      return <View testID={prefix + "-card-" + node.id}>{cardInner}</View>;
    }

    case "table": {
      const hasBadgeColumn = node.rows.some((r) => r.badge != null);
      const isSelectable = node.selectable === true;
      return (
        <View
          testID={prefix + "-table-" + node.id}
          style={{
            borderRadius: RADIUS.inner,
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("border"),
            overflow: "hidden",
          }}
        >
          <Table size="xs" accessibilityLabel={node.id}>
            <TableHeader>
              <LbTableRow
                style={{
                  backgroundColor: token("pitta-list-head"),
                  borderBottomWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: token("border"),
                }}
              >
                <Each of={node.columns} key={(col) => col.key}>
                  {(col) => (
                    <TableHead
                      style={{
                        flex: col().width_px != null ? undefined : 1,
                        width: col().width_px ?? undefined,
                        minWidth: 0,
                      }}
                      labelStyle={{
                        fontSize: TEXT.caption,
                        fontWeight: "600",
                        color: token("muted-foreground"),
                      }}
                    >
                      {col().label}
                    </TableHead>
                  )}
                </Each>
                <If when={hasBadgeColumn}>
                  <TableHead
                    style={{ width: 72, flexShrink: 0 }}
                    labelStyle={{
                      fontSize: TEXT.caption,
                      fontWeight: "600",
                      color: token("muted-foreground"),
                    }}
                  >
                    状态
                  </TableHead>
                </If>
              </LbTableRow>
            </TableHeader>
            <TableBody>
              <If
                when={node.rows.length > 0}
                else={
                  <LbTableRow>
                    <TableCell>
                      <Text style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>{node.empty_text ?? "暂无数据"}</Text>
                    </TableCell>
                  </LbTableRow>
                }
              >
                <Each of={node.rows} key={(row) => row.id}>
                  {(row, rIdx) => (
                    <View
                      testID={prefix + "-table-row-" + node.id + "-" + row().id}
                      accessible
                      role={isSelectable ? "button" : "row"}
                      focusable={isSelectable}
                      onPress={
                        isSelectable
                          ? () => emit({ type: "row_click", id: node.id, row_id: row().id })
                          : undefined
                      }
                    >
                      <LbTableRow
                        style={{
                          backgroundColor: rIdx() % 2 === 1 ? token("pitta-list-even") : token("pitta-list"),
                          borderBottomWidth: HAIRLINE,
                          borderStyle: "solid",
                          borderColor: token("pitta-row-border"),
                        }}
                      >
                        <Each of={row().cells} key={(_cell, cIdx) => cIdx}>
                          {(cell, cIdx) => (
                            <TableCell
                              style={{
                                flex: node.columns[cIdx()]?.width_px != null ? undefined : 1,
                                width: node.columns[cIdx()]?.width_px ?? undefined,
                                minWidth: 0,
                              }}
                              labelStyle={{
                                fontSize: TEXT.caption,
                                color: token("foreground"),
                                fontVariant: node.columns[cIdx()]?.mono ? ["tabular-nums"] : undefined,
                              }}
                            >
                              {cell()}
                            </TableCell>
                          )}
                        </Each>
                        <If when={hasBadgeColumn}>
                          <TableCell style={{ width: 72, flexShrink: 0 }}>
                            <If when={row().badge != null}>
                              <Badge label={row().badge!.label} tone={badgeToneOf(row().badge!.tone)} />
                            </If>
                          </TableCell>
                        </If>
                      </LbTableRow>
                    </View>
                  )}
                </Each>
              </If>
            </TableBody>
          </Table>
        </View>
      );
    }

    case "empty_state":
      return (
        <EmptyState
          testID={prefix + "-empty"}
          icon={node.icon ?? "dot"}
          title={node.title}
          description={node.description ?? undefined}
          action={
            node.action != null ? (
              <Button
                testID={prefix + "-empty-action-" + node.action.id}
                label={node.action.label}
                variant={node.action.variant ?? "secondary"}
                size="sm"
                onPress={() => emit({ type: "click", id: node.action!.id })}
              />
            ) : undefined
          }
        />
      );
  }
}

export type CircuitBreakerCardProps = {
  testID?: string;
  pluginId?: string;
  slotId?: string;
  title?: string;
  error?: string;
  circuitOpen?: boolean;
  missingPermissions?: readonly string[];
  onReset?: () => void;
};

/** 熔断/错误/权限不足降级卡片，可选重置熔断器按钮。 */
export function CircuitBreakerCard(props: CircuitBreakerCardProps) {
  const heading = () =>
    props.title ??
    (props.circuitOpen
      ? "槽位已熔断"
      : (props.missingPermissions?.length ?? 0) > 0
        ? "缺少必需权限"
        : "插件渲染异常");

  const detail = () => {
    if ((props.missingPermissions?.length ?? 0) > 0) {
      return "缺少权限: " + props.missingPermissions!.join(", ");
    }
    if (props.error != null && props.error.length > 0) return props.error;
    return "插件槽位暂时不可用，请重试或重置熔断器。";
  };

  const handleReset = () => {
    if (props.pluginId != null && props.slotId != null) {
      try {
        const api = PluginApi as unknown as { resetCircuit?: (pluginId: string, slotId: string) => unknown };
        if (typeof api.resetCircuit === "function") {
          api.resetCircuit(props.pluginId, props.slotId);
        }
      } catch {
        // 忽略重置调用失败
      }
    }
    props.onReset?.();
  };

  return (
    <View
      testID={props.testID ?? "circuit-breaker-card"}
      role="alert"
      style={{
        flexDirection: "column",
        gap: 8,
        padding: 12,
        borderRadius: RADIUS.outer,
        backgroundColor: token("muted"),
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: props.circuitOpen ? token("destructive") : token("border"),
      }}
    >
      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
        <Text style={{ fontSize: TEXT.body, fontWeight: "600", color: token("foreground") }}>{heading()}</Text>
        <Badge
          label={props.circuitOpen ? "已熔断" : (props.missingPermissions?.length ?? 0) > 0 ? "受限" : "异常"}
          tone={props.circuitOpen ? "danger" : "warning"}
        />
      </View>
      <Text testID={(props.testID ?? "circuit-breaker-card") + "-detail"} style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>
        {detail()}
      </Text>
      <If when={props.onReset != null || (props.pluginId != null && props.slotId != null)}>
        <View style={{ flexDirection: "row", justifyContent: "flex-end" }}>
          <Button
            testID={(props.testID ?? "circuit-breaker-card") + "-reset"}
            label={props.circuitOpen ? "重置并重试" : "重试"}
            variant="secondary"
            size="sm"
            onPress={handleReset}
          />
        </View>
      </If>
    </View>
  );
}
