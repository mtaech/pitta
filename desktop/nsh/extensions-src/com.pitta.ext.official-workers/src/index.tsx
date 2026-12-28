import { effect, Image, Scroll, signal, Text, token, View, type Component } from "nsh";
import { Button, Input } from "nsh/base";
import { PluginApi } from "pitta-native";

export const SUITE_EXTENSION_ID = "com.pitta.ext.official-workers";

/** 5 个保持进程插件形态的模型与增强插件（不打包进 TSX 扩展）。 */
export const PROCESS_ONLY_PLUGINS = [
  "pitta.detector.general",
  "pitta.detector.bird",
  "pitta.classifier.bioclip25",
  "pitta.classifier.birdtrace",
  "pitta.enhance.scunet-psnr",
] as const;

export interface WorkerPluginMeta {
  pluginId: string;
  legacyId: string;
  title: string;
}

/** 6 个通用工作流 UI 扩展与 Rust Worker 协同插件映射表（观鸟插件已内置到宿主）。 */
export const WORKER_EXTENSION_PLUGINS: readonly WorkerPluginMeta[] = [
  { pluginId: "com.pitta.ext.archive-ingest", legacyId: "pitta.bundled.archive-ingest", title: "存储卡增量导入与模板归档" },
  { pluginId: "com.pitta.ext.export-studio", legacyId: "pitta.bundled.export-studio", title: "出图工坊" },
  { pluginId: "com.pitta.ext.xmp-interop", legacyId: "pitta.bundled.xmp-interop", title: "XMP 旁车与外部编辑器" },
  { pluginId: "com.pitta.ext.duplicates", legacyId: "pitta.bundled.duplicates", title: "近重复照片检测" },
  { pluginId: "com.pitta.ext.nest-sync", legacyId: "pitta.bundled.nest-sync", title: "Nest 四端个人记录同步" },
  { pluginId: "com.pitta.ext.smart-cull", legacyId: "pitta.bundled.smart-cull", title: "AI 画质评分与连拍初筛" },
];

export interface PittaHostApi {
  version: "pitta-host-1.0";
  apiVersion: "1.0";
  snapshot(): unknown;
  shell(): unknown;
  dispatch(commandJson: string): unknown;
  notify(message: string, isError?: boolean): void;
  openCenterView(viewId: string): void;
  openToolWindow(slotId: string, placement?: string): void;
  openDialog(dialogId: string, pluginId?: string): void;
  closeDialog(): void;
  register(panel: Component): void;
  registerPanel(panel: {
    pluginId: string;
    legacyId?: string;
    slotId: string;
    title: string;
    kind: "tool_window" | "inspector_section" | "center_view" | "status_widget" | "popover" | "settings_page";
    placement?: string;
    order?: number;
    visibleWhen?: string;
    render: Component;
  }): void;
  registerAction(action: {
    pluginId: string;
    id: string;
    label: string;
    group?: string;
    shortcut?: string;
    priority?: number;
    visibleWhen?: string;
    enableWhen?: string;
    run: () => void;
  }): void;
  registerDialog(dialog: {
    pluginId: string;
    slotId: string;
    title: string;
    render: Component;
  }): void;
}

interface UiNodeObj {
  type: string;
  [key: string]: unknown;
}

interface SlotResult {
  ok: boolean;
  error?: string;
  node?: unknown;
}

interface EventResult {
  ok: boolean;
  error?: string;
  node?: unknown;
  effects?: unknown[];
}

function isUiNodeObj(raw: unknown): raw is UiNodeObj {
  return raw != null && typeof raw === "object" && typeof (raw as { type?: unknown }).type === "string";
}

function toneColor(tone: unknown): string {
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

function gapOf(gap: unknown): number {
  switch (gap) {
    case "xs":
      return 4;
    case "md":
      return 12;
    case "lg":
      return 16;
    default:
      return 8;
  }
}

export function resolveWorkerImageSrc(
  src: { kind?: unknown; data?: unknown; path?: unknown; rel_path?: unknown } | undefined,
  pluginId: string,
  resolver?: (pid: string, kind: string, path: string) => unknown,
): string | null {
  if (src == null || typeof src !== "object") return null;
  if (src.kind === "base64_png" && typeof src.data === "string" && src.data.length > 0) {
    return "data:image/png;base64," + src.data;
  }
  if (src.kind === "plugin_asset" || src.kind === "photo_thumbnail") {
    const rawPath = src.kind === "plugin_asset" ? src.path : src.rel_path;
    if (typeof rawPath !== "string" || rawPath.length === 0) return null;
    if (rawPath.startsWith("data:")) return rawPath;
    try {
      const fn =
        resolver ??
        (PluginApi as unknown as {
          resolveImageSource?: (pid: string, kind: string, path: string) => unknown;
        }).resolveImageSource;
      if (typeof fn === "function") {
        const res = fn(pluginId, src.kind, rawPath) as {
          ok?: unknown;
          src?: unknown;
        } | null | undefined;
        if (res != null && res.ok === true && typeof res.src === "string" && res.src.length > 0) {
          return res.src;
        }
      }
    } catch {
      // 解析失败统一返回 null 走占位，绝不把裸相对路径或 RAW 路径喂给 <Image>
    }
    return null;
  }
  return null;
}

const workerNodeIds = new WeakMap<object, number>();
let nextWorkerNodeId = 1;

function workerNodeKey(node: UiNodeObj): string {
  let id = workerNodeIds.get(node);
  if (id == null) {
    id = nextWorkerNodeId++;
    workerNodeIds.set(node, id);
  }
  return node.type + "#" + String(id);
}

function WorkerUiNode(props: { node: UiNodeObj; pluginId: string; onEvent: (ev: Record<string, unknown>) => void }) {
  return (
    <Each of={[props.node]} key={(n) => workerNodeKey(n)}>
      {(cur) => <WorkerUiNodeStatic node={cur()} pluginId={props.pluginId} onEvent={props.onEvent} />}
    </Each>
  );
}

function WorkerUiNodeStatic(props: { node: UiNodeObj; pluginId: string; onEvent: (ev: Record<string, unknown>) => void }) {
  const n = () => props.node;
  const children = () => (Array.isArray(n().children) ? (n().children as unknown[]).filter(isUiNodeObj) : []);

  switch (n().type) {
    case "v_stack":
    case "section":
      return (
        <View style={{ flexDirection: "column", gap: gapOf(n().gap) }}>
          <If when={n().type === "section" && typeof n().title === "string" && (n().title as string).length > 0}>
            <Text style={{ fontSize: 13, fontWeight: "600", color: token("foreground") }}>
              {String(n().title ?? "")}
            </Text>
          </If>
          <Each of={children()} key={(_c, idx) => idx}>
            {(child) => <WorkerUiNode node={child()} pluginId={props.pluginId} onEvent={props.onEvent} />}
          </Each>
        </View>
      );
    case "h_stack":
      return (
        <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: gapOf(n().gap) }}>
          <Each of={children()} key={(_c, idx) => idx}>
            {(child) => <WorkerUiNode node={child()} pluginId={props.pluginId} onEvent={props.onEvent} />}
          </Each>
        </View>
      );
    case "scroll_area": {
      const child = isUiNodeObj(n().child) ? (n().child as UiNodeObj) : null;
      const maxH = typeof n().max_height === "number" && (n().max_height as number) > 0 ? (n().max_height as number) : 320;
      return (
        <Scroll style={{ maxHeight: maxH }}>
          <If when={child != null}>
            <WorkerUiNode node={child!} pluginId={props.pluginId} onEvent={props.onEvent} />
          </If>
        </Scroll>
      );
    }
    case "divider":
      return <View style={{ height: 0.5, backgroundColor: token("border"), marginVertical: 4 }} />;
    case "text":
      return (
        <Text
          style={{
            fontSize: n().style === "title" ? 14 : n().style === "body" || n().style === "mono_body" ? 13 : 12,
            fontWeight: n().style === "title" ? "600" : "400",
            color: toneColor(n().tone),
          }}
        >
          {String(n().value ?? "")}
        </Text>
      );
    case "key_value":
      return (
        <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
          <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{String(n().label ?? "")}</Text>
          <Text style={{ fontSize: 12, color: token("foreground") }}>{String(n().value ?? "-")}</Text>
        </View>
      );
    case "badge":
      return (
        <View
          style={{
            paddingHorizontal: 6,
            paddingVertical: 2,
            borderRadius: 4,
            borderWidth: 0.5,
            borderStyle: "solid",
            borderColor: token("border"),
            backgroundColor: token("muted"),
          }}
        >
          <Text style={{ fontSize: 12, color: toneColor(n().tone) }}>{String(n().label ?? "")}</Text>
        </View>
      );
    case "progress": {
      const val = typeof n().value === "number" ? Math.max(0, Math.min(1, n().value as number)) : null;
      return (
        <View style={{ gap: 4 }}>
          <View style={{ flexDirection: "row", justifyContent: "space-between" }}>
            <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{String(n().label ?? "")}</Text>
            <Text style={{ fontSize: 12, color: token("muted-foreground") }}>
              {val != null ? String(Math.round(val * 100)) + "%" : "处理中"}
            </Text>
          </View>
          <View style={{ height: 4, borderRadius: 2, backgroundColor: token("muted"), overflow: "hidden" }}>
            <View
              style={{
                height: 4,
                width: `${val != null ? Math.round(val * 100) : 35}%`,
                backgroundColor: token("primary"),
              }}
            />
          </View>
        </View>
      );
    }
    case "button": {
      const primary = n().variant === "primary";
      const danger = n().variant === "danger";
      const disabled = n().disabled === true;
      return (
        <Button
          disabled={disabled}
          onPress={() => {
            if (!disabled && typeof n().id === "string") {
              props.onEvent({ type: "click", id: n().id });
            }
          }}
          style={{
            paddingHorizontal: 10,
            paddingVertical: 5,
            borderRadius: 4,
            borderWidth: 0.5,
            borderStyle: "solid",
            borderColor: token(primary ? "primary" : danger ? "destructive" : "border"),
            backgroundColor: token(primary ? "primary" : danger ? "destructive" : "pitta-button"),
            opacity: disabled ? 0.45 : 1,
          }}
        >
          <Text style={{ fontSize: 12, color: token(primary || danger ? "primary-foreground" : "foreground") }}>
            {String(n().label ?? "")}
          </Text>
        </Button>
      );
    }
    case "text_input":
      return (
        <Input
          value={String(n().value ?? "")}
          placeholder={String(n().placeholder ?? "")}
          masked={n().secret === true}
          autoCapitalize="none"
          autoCorrect={false}
          onChange={(e) => {
            if (typeof n().id === "string") props.onEvent({ type: "text_changed", id: n().id, value: e.value });
          }}
          onSubmit={(e) => {
            if (typeof n().id === "string") props.onEvent({ type: "text_submitted", id: n().id, value: e.text });
          }}
          style={{
            fontSize: 13,
            color: token("foreground"),
            backgroundColor: token("pitta-input"),
            borderWidth: 0.5,
            borderStyle: "solid",
            borderColor: token("border"),
            borderRadius: 4,
            paddingHorizontal: 8,
            paddingVertical: 5,
          }}
        />
      );
    case "toggle": {
      const checked = n().checked === true;
      return (
        <Button
          onPress={() => {
            if (typeof n().id === "string") props.onEvent({ type: "toggle_changed", id: n().id, checked: !checked });
          }}
          style={{
            flexDirection: "row",
            justifyContent: "space-between",
            alignItems: "center",
            paddingHorizontal: 8,
            paddingVertical: 5,
            borderRadius: 4,
            borderWidth: 0.5,
            borderStyle: "solid",
            borderColor: token(checked ? "primary" : "border"),
            backgroundColor: token(checked ? "selection" : "pitta-button"),
          }}
        >
          <Text style={{ fontSize: 12, color: token("foreground") }}>{String(n().label ?? "")}</Text>
          <Text style={{ fontSize: 12, color: token(checked ? "primary" : "muted-foreground") }}>
            {checked ? "开" : "关"}
          </Text>
        </Button>
      );
    }
    case "list": {
      const items = Array.isArray(n().items) ? (n().items as Record<string, unknown>[]) : [];
      return (
        <View style={{ gap: 4 }}>
          <If
            when={items.length > 0}
            else={<Text style={{ fontSize: 12, color: token("muted-foreground") }}>{String(n().empty_text ?? "暂无内容")}</Text>}
          >
            <Each of={items} key={(it, idx) => String(it.id ?? idx)}>
              {(it) => (
                <View
                  accessible={typeof it().action_id === "string"}
                  focusable={typeof it().action_id === "string"}
                  onPress={() => {
                    if (typeof it().action_id === "string") props.onEvent({ type: "click", id: it().action_id });
                  }}
                  style={{
                    flexDirection: "row",
                    justifyContent: "space-between",
                    alignItems: "center",
                    paddingHorizontal: 8,
                    paddingVertical: 5,
                    borderRadius: 4,
                    borderWidth: 0.5,
                    borderStyle: "solid",
                    borderColor: token("border"),
                    backgroundColor: token("card"),
                  }}
                >
                  <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                    <Text style={{ fontSize: 12, color: token("foreground") }}>{String(it().title ?? "")}</Text>
                    <If when={typeof it().subtitle === "string" && (it().subtitle as string).length > 0}>
                      <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{String(it().subtitle ?? "")}</Text>
                    </If>
                  </View>
                  <If when={typeof it().badge === "string" && (it().badge as string).length > 0}>
                    <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{String(it().badge ?? "")}</Text>
                  </If>
                </View>
              )}
            </Each>
          </If>
        </View>
      );
    }
    case "card":
      return (
        <View
          accessible={typeof n().clickable_action === "string" && (n().clickable_action as string).length > 0}
          focusable={typeof n().clickable_action === "string" && (n().clickable_action as string).length > 0}
          onPress={() => {
            if (typeof n().clickable_action === "string" && (n().clickable_action as string).length > 0) {
              props.onEvent({ type: "click", id: n().clickable_action });
            }
          }}
          style={{
            gap: 6,
            padding: 10,
            borderRadius: 4,
            borderWidth: 0.5,
            borderStyle: "solid",
            borderColor: token(n().active === true ? "primary" : "border"),
            backgroundColor: token("card"),
          }}
        >
          <Text style={{ fontSize: 13, fontWeight: "600", color: token("foreground") }}>{String(n().title ?? "")}</Text>
          <If when={typeof n().subtitle === "string" && (n().subtitle as string).length > 0}>
            <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{String(n().subtitle ?? "")}</Text>
          </If>
          <Each of={children()} key={(_c, idx) => idx}>
            {(child) => <WorkerUiNode node={child()} pluginId={props.pluginId} onEvent={props.onEvent} />}
          </Each>
        </View>
      );
    case "empty_state":
      return (
        <View style={{ alignItems: "center", gap: 6, padding: 12 }}>
          <Text style={{ fontSize: 13, fontWeight: "600", color: token("foreground") }}>{String(n().title ?? "")}</Text>
          <If when={typeof n().description === "string" && (n().description as string).length > 0}>
            <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{String(n().description ?? "")}</Text>
          </If>
          <If when={n().action != null && typeof n().action === "object"}>
            <Button
              onPress={() => {
                const action = n().action as { id?: unknown };
                if (typeof action.id === "string") props.onEvent({ type: "click", id: action.id });
              }}
              style={{
                paddingHorizontal: 10,
                paddingVertical: 5,
                borderRadius: 4,
                borderWidth: 0.5,
                borderStyle: "solid",
                borderColor: token("border"),
                backgroundColor: token("pitta-button"),
              }}
            >
              <Text style={{ fontSize: 12, color: token("foreground") }}>
                {String((n().action as { label?: unknown }).label ?? "执行")}
              </Text>
            </Button>
          </If>
        </View>
      );
    case "image": {
      const src = n().source as { kind?: unknown; data?: unknown; path?: unknown; rel_path?: unknown } | undefined;
      const uri = resolveWorkerImageSrc(src, props.pluginId);
      const aspect = typeof n().aspect === "number" && (n().aspect as number) > 0 ? (n().aspect as number) : undefined;
      return (
        <View
          style={{
            width: "100%",
            height: aspect ? undefined : 160,
            aspectRatio: aspect,
            borderRadius: 4,
            borderWidth: 0.5,
            borderStyle: "solid",
            borderColor: token("border"),
            backgroundColor: token("muted"),
            overflow: "hidden",
            alignItems: "center",
            justifyContent: "center",
          }}
        >
          <If
            when={uri != null}
            else={<Text style={{ fontSize: 12, color: token("muted-foreground") }}>无图像资源</Text>}
          >
            <Image src={uri ?? ""} style={{ width: "100%", height: "100%" }} />
          </If>
        </View>
      );
    }
    case "select":
    case "segmented": {
      const opts = Array.isArray(n().options) ? (n().options as { value?: unknown; label?: unknown }[]) : [];
      const cur = String(n().value ?? "");
      return (
        <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
          <Each of={opts} key={(opt, idx) => String(opt.value ?? idx)}>
            {(opt) => {
              const val = String(opt().value ?? "");
              const active = val === cur;
              return (
                <Button
                  onPress={() => {
                    if (typeof n().id === "string") props.onEvent({ type: "select_changed", id: n().id, value: val });
                  }}
                  style={{
                    paddingHorizontal: 8,
                    paddingVertical: 4,
                    borderRadius: 4,
                    borderWidth: 0.5,
                    borderStyle: "solid",
                    borderColor: token(active ? "primary" : "border"),
                    backgroundColor: token(active ? "selection" : "pitta-button"),
                  }}
                >
                  <Text style={{ fontSize: 12, color: token(active ? "primary" : "foreground") }}>
                    {String(opt().label ?? val)}
                  </Text>
                </Button>
              );
            }}
          </Each>
        </View>
      );
    }
    default:
      return null;
  }
}

function makeWorkerSlotAdapter(api: PittaHostApi, pluginId: string, slotId: string, title: string): Component {
  return () => {
    const node = signal<UiNodeObj | null>(null);
    const error = signal("");

    const loadSlot = () => {
      try {
        const res = PluginApi.renderSlot(pluginId, slotId) as SlotResult | null;
        if (res?.ok && isUiNodeObj(res.node)) {
          node.set(res.node);
          error.set("");
        } else {
          node.set(null);
          error.set(res?.error || "扩展插件未安装");
        }
      } catch (err) {
        node.set(null);
        error.set(err instanceof Error ? err.message : "加载失败");
      }
    };

    const handleEvent = (ev: Record<string, unknown>) => {
      try {
        const res = PluginApi.dispatchEvent(pluginId, slotId, JSON.stringify(ev)) as EventResult | null;
        if (!res?.ok) {
          const msg = res?.error || "操作失败";
          error.set(msg);
          api.notify(msg, true);
          return;
        }
        error.set("");
        if (isUiNodeObj(res.node)) {
          node.set(res.node);
        }
        if (Array.isArray(res.effects)) {
          for (const raw of res.effects) {
            if (raw == null || typeof raw !== "object") continue;
            const eff = raw as Record<string, unknown>;
            if (eff.type === "close_dialog") {
              api.closeDialog();
            } else if (eff.type === "notify" && typeof eff.message === "string") {
              api.notify(eff.message, eff.is_error === true);
            } else if (eff.type === "open_dialog" && typeof eff.dialog_id === "string") {
              api.openDialog(eff.dialog_id, pluginId);
            } else if (eff.type === "open_center_view" && typeof eff.slot_id === "string") {
              api.openCenterView(eff.slot_id);
            } else if (eff.type === "open_tool_window" && typeof eff.slot_id === "string") {
              api.openToolWindow(eff.slot_id, typeof eff.placement === "string" ? eff.placement : undefined);
            }
          }
        }
      } catch (err) {
        const msg = err instanceof Error ? err.message : "事件异常";
        error.set(msg);
        api.notify(msg, true);
      }
    };

    effect(() => {
      loadSlot();
    });

    return (
      <View
        testID={"worker-" + slotId}
        style={{
          gap: 8,
          padding: 12,
          borderRadius: 4,
          borderWidth: 0.5,
          borderStyle: "solid",
          borderColor: token("border"),
          backgroundColor: token("card"),
        }}
      >
        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
          <Text style={{ fontSize: 14, fontWeight: "600", color: token("foreground") }}>{title}</Text>
          <Button
            testID={"worker-refresh-" + slotId}
            onPress={loadSlot}
            style={{
              paddingHorizontal: 8,
              paddingVertical: 4,
              borderRadius: 4,
              borderWidth: 0.5,
              borderStyle: "solid",
              borderColor: token("border"),
              backgroundColor: token("pitta-button"),
            }}
          >
            <Text style={{ fontSize: 12, color: token("foreground") }}>刷新</Text>
          </Button>
        </View>
        <If
          when={node() != null}
          else={
            <View testID={"worker-empty-" + slotId} style={{ gap: 6, paddingVertical: 8 }}>
              <Text style={{ fontSize: 13, color: token("muted-foreground") }}>
                {error() || "扩展插件未安装"}
              </Text>
            </View>
          }
        >
          <WorkerUiNode node={node()!} pluginId={pluginId} onEvent={handleEvent} />
        </If>
        <If when={node() != null && error() !== ""}>
          <Text style={{ fontSize: 12, color: token("pitta-danger") }}>{error()}</Text>
        </If>
      </View>
    );
  };
}

export default function activate(api: PittaHostApi) {
  // 1. archive-ingest
  api.registerDialog({
    pluginId: "com.pitta.ext.archive-ingest",
    slotId: "ingest.dialog",
    title: "从存储卡 / 目录导入",
    render: makeWorkerSlotAdapter(api, "com.pitta.ext.archive-ingest", "ingest.dialog", "从存储卡 / 目录导入"),
  });
  api.registerDialog({
    pluginId: "com.pitta.ext.archive-ingest",
    slotId: "archive.dialog",
    title: "模板归档导出",
    render: makeWorkerSlotAdapter(api, "com.pitta.ext.archive-ingest", "archive.dialog", "模板归档导出"),
  });
  api.registerAction({
    pluginId: "com.pitta.ext.archive-ingest",
    id: "ingest.open_dialog",
    label: "从存储卡 / 目录导入",
    group: "HeaderImportMenu",
    priority: 90,
    run: () => api.openDialog("ingest.dialog", "com.pitta.ext.archive-ingest"),
  });
  api.registerAction({
    pluginId: "com.pitta.ext.archive-ingest",
    id: "archive.export",
    label: "模板归档导出",
    group: "ImportExportMenu",
    priority: 50,
    enableWhen: "has_selection",
    run: () => api.openDialog("archive.dialog", "com.pitta.ext.archive-ingest"),
  });

  // 2. export-studio
  api.registerDialog({
    pluginId: "com.pitta.ext.export-studio",
    slotId: "export_studio.dialog",
    title: "出图工坊",
    render: makeWorkerSlotAdapter(api, "com.pitta.ext.export-studio", "export_studio.dialog", "出图工坊"),
  });
  api.registerAction({
    pluginId: "com.pitta.ext.export-studio",
    id: "studio.open",
    label: "出图工坊 (水印与拼图卡)",
    group: "ImportExportMenu",
    priority: 70,
    enableWhen: "has_selection",
    run: () => api.openDialog("export_studio.dialog", "com.pitta.ext.export-studio"),
  });

  // 3. xmp-interop
  api.registerDialog({
    pluginId: "com.pitta.ext.xmp-interop",
    slotId: "xmp.dialog",
    title: "XMP 旁车与外部编辑器",
    render: makeWorkerSlotAdapter(api, "com.pitta.ext.xmp-interop", "xmp.dialog", "XMP 旁车与外部编辑器"),
  });
  api.registerAction({
    pluginId: "com.pitta.ext.xmp-interop",
    id: "interop.export_xmp",
    label: "导出 XMP 旁车",
    group: "ImportExportMenu",
    priority: 60,
    enableWhen: "writable_dir",
    run: () => api.openDialog("xmp.dialog", "com.pitta.ext.xmp-interop"),
  });
  api.registerAction({
    pluginId: "com.pitta.ext.xmp-interop",
    id: "interop.open_external_editor",
    label: "在外部编辑器中打开",
    group: "PhotoContextMenu",
    priority: 60,
    enableWhen: "has_selection",
    run: () => api.openDialog("xmp.dialog", "com.pitta.ext.xmp-interop"),
  });

  // 4. duplicates
  api.registerDialog({
    pluginId: "com.pitta.ext.duplicates",
    slotId: "duplicates.dialog",
    title: "近重复照片检测",
    render: makeWorkerSlotAdapter(api, "com.pitta.ext.duplicates", "duplicates.dialog", "近重复照片检测"),
  });
  api.registerAction({
    pluginId: "com.pitta.ext.duplicates",
    id: "inspection.find_duplicates",
    label: "近重复照片检测",
    group: "GridCullMenu",
    priority: 70,
    run: () => api.openDialog("duplicates.dialog", "com.pitta.ext.duplicates"),
  });

  // 5. nest-sync
  api.registerDialog({
    pluginId: "com.pitta.ext.nest-sync",
    slotId: "nest.dialog",
    title: "Nest 四端个人记录同步",
    render: makeWorkerSlotAdapter(api, "com.pitta.ext.nest-sync", "nest.dialog", "Nest 四端个人记录同步"),
  });
  api.registerAction({
    pluginId: "com.pitta.ext.nest-sync",
    id: "sync.push_now",
    label: "立即同步 Nest 记录",
    group: "CommandPalette",
    priority: 30,
    run: () => api.openDialog("nest.dialog", "com.pitta.ext.nest-sync"),
  });

  // 6. smart-cull
  api.registerDialog({
    pluginId: "com.pitta.ext.smart-cull",
    slotId: "cull.dialog",
    title: "AI 画质评分与连拍初筛",
    render: makeWorkerSlotAdapter(api, "com.pitta.ext.smart-cull", "cull.dialog", "AI 画质评分与连拍初筛"),
  });
  api.registerAction({
    pluginId: "com.pitta.ext.smart-cull",
    id: "cull.burst_best_frame",
    label: "连拍选优",
    group: "GridCullMenu",
    priority: 90,
    enableWhen: "writable_dir",
    run: () => api.openDialog("cull.dialog", "com.pitta.ext.smart-cull"),
  });
  api.registerAction({
    pluginId: "com.pitta.ext.smart-cull",
    id: "cull.evaluate_quality",
    label: "评估当前目录画质分",
    group: "GridCullMenu",
    priority: 85,
    enableWhen: "writable_dir",
    run: () => api.openDialog("cull.dialog", "com.pitta.ext.smart-cull"),
  });
  api.registerAction({
    pluginId: "com.pitta.ext.smart-cull",
    id: "cull.auto_cull",
    label: "智能初筛",
    group: "GridCullMenu",
    priority: 80,
    enableWhen: "writable_dir",
    run: () => api.openDialog("cull.dialog", "com.pitta.ext.smart-cull"),
  });
}
