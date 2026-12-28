// 复用型声明式槽位桥接组件：渲染 PluginApi.renderSlot 的 UiNode 树，分发 UiEvent，订阅 StateApi 实时刷新，并处理熔断卡片。
import { cleanup, effect, signal, Text, token, View } from "nsh";
import { PluginApi } from "pitta-native";
import { Button } from "../../../kit";
import { HAIRLINE, RADIUS, TEXT } from "../../../kit/tokens";
import { subscribeStateBus } from "../../stateBus";
import { applyUiHostEffects } from "../hostApi";
import { CircuitBreakerCard, uiNodeInstanceKey, UiNodeRenderer, type UiEvent, type UiNode } from "../UiNodeRenderer";

type RenderSlotResult = {
  ok?: boolean;
  error?: string;
  node?: unknown;
  circuitOpen?: boolean;
  missingPermissions?: string[];
};

type DispatchEventResult = {
  ok?: boolean;
  error?: string;
  node?: unknown;
  circuitOpen?: boolean;
  permissionDenied?: boolean;
  missingPermissions?: string[];
  effects?: unknown[];
};

export type SlotBridgeViewProps = {
  pluginId: string;
  slotId: string;
  title?: string;
  testID?: string;
  compact?: boolean;
  emptyText?: string;
  refreshLabel?: string;
  subscribeState?: boolean;
  onEffects?: (effects: unknown[]) => void;
  onError?: (message: string) => void;
};

function isUiNode(raw: unknown): raw is UiNode {
  return raw != null && typeof raw === "object" && typeof (raw as { type?: unknown }).type === "string";
}

function readSlot(pluginId: string, slotId: string): RenderSlotResult {
  try {
    const fn = (PluginApi as unknown as { renderSlot?: (p: string, s: string) => unknown }).renderSlot;
    if (typeof fn !== "function") {
      return { ok: false, error: "扩展界面接口不可用" };
    }
    const raw = fn(pluginId, slotId);
    if (raw != null && typeof raw === "object") {
      return raw as RenderSlotResult;
    }
    return { ok: false, error: "界面数据格式异常" };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

export function SlotBridgeView(props: SlotBridgeViewProps) {
  const testID = () => props.testID ?? ("slot-bridge-" + props.slotId);
  const initialRes = readSlot(props.pluginId, props.slotId);
  const initialValid = initialRes.ok && isUiNode(initialRes.node);
  const node = signal<UiNode | null>(initialValid ? (initialRes.node as UiNode) : null);
  const error = signal(
    initialValid
      ? ""
      : typeof initialRes.error === "string" && initialRes.error.length > 0
        ? initialRes.error
        : (props.emptyText ?? "该功能暂不可用"),
  );
  const circuitOpen = signal(!initialValid && initialRes.circuitOpen === true);
  const missingPermissions = signal<string[]>(
    !initialValid && Array.isArray(initialRes.missingPermissions) ? initialRes.missingPermissions : [],
  );
  const statusMsg = signal("");

  const applyRenderResult = (res: RenderSlotResult) => {
    if (res.ok && isUiNode(res.node)) {
      node.set(res.node);
      error.set("");
      circuitOpen.set(false);
      missingPermissions.set([]);
      return;
    }
    node.set(null);
    const errText = typeof res.error === "string" && res.error.length > 0 ? res.error : (props.emptyText ?? "该功能暂不可用");
    error.set(errText);
    circuitOpen.set(res.circuitOpen === true);
    missingPermissions.set(Array.isArray(res.missingPermissions) ? res.missingPermissions : []);
    props.onError?.(errText);
  };

  const refresh = () => {
    applyRenderResult(readSlot(props.pluginId, props.slotId));
  };

  let mounted = true;
  let refreshScheduled = false;
  cleanup(() => {
    mounted = false;
  });

  const scheduleRefresh = () => {
    if (!mounted || refreshScheduled) return;
    refreshScheduled = true;
    queueMicrotask(() => {
      refreshScheduled = false;
      if (!mounted) return;
      refresh();
    });
  };

  effect(() => {
    if (props.subscribeState === false) return;
    const unsub = subscribeStateBus(() => {
      scheduleRefresh();
    });
    if (unsub != null) {
      cleanup(unsub);
    }
  });

  const applyDispatchOutcome = (raw: DispatchEventResult | null | undefined) => {
    if (raw == null || raw.ok === false) {
      const msg = raw?.error ?? (raw?.permissionDenied ? "权限不足，操作已被拒绝" : "事件分发失败");
      statusMsg.set(msg);
      if (raw?.circuitOpen === true) {
        circuitOpen.set(true);
        error.set(msg);
        node.set(null);
      }
      if (Array.isArray(raw?.missingPermissions) && raw.missingPermissions.length > 0) {
        missingPermissions.set(raw.missingPermissions);
      }
      props.onError?.(msg);
      return;
    }
    statusMsg.set("");
    if (Array.isArray(raw.effects) && raw.effects.length > 0) {
      applyUiHostEffects(props.pluginId, raw.effects);
      props.onEffects?.(raw.effects);
    }
    if (isUiNode(raw.node)) {
      applyRenderResult({ ok: true, node: raw.node });
    } else {
      refresh();
    }
  };

  const handleEvent = (ev: UiEvent) => {
    try {
      const fn = (PluginApi as unknown as { dispatchEvent?: (p: string, s: string, j: string) => unknown }).dispatchEvent;
      if (typeof fn !== "function") {
        statusMsg.set("当前环境未提供 PluginApi.dispatchEvent");
        return;
      }
      const raw = fn(props.pluginId, props.slotId, JSON.stringify(ev));
      if (raw != null && typeof (raw as { then?: unknown }).then === "function") {
        (raw as Promise<DispatchEventResult | null>).then(
          (resolved) => applyDispatchOutcome(resolved),
          (err) => {
            const msg = err instanceof Error ? err.message : String(err);
            statusMsg.set(msg);
            props.onError?.(msg);
          },
        );
        return;
      }
      applyDispatchOutcome(raw as DispatchEventResult | null);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      statusMsg.set(msg);
      props.onError?.(msg);
    }
  };

  return (
    <View
      testID={testID()}
      style={{
        flex: props.compact ? undefined : 1,
        minWidth: 0,
        minHeight: 0,
        flexDirection: "column",
        gap: props.compact ? 6 : 8,
        padding: props.compact ? 0 : 12,
        backgroundColor: props.compact ? undefined : token("background"),
      }}
    >
      <If when={!props.compact && (props.title ?? "") !== ""}>
        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
          <Text style={{ fontSize: TEXT.body, fontWeight: "600", color: token("foreground") }}>
            {props.title ?? ""}
          </Text>
          <Button
            testID={testID() + "-refresh"}
            label={props.refreshLabel ?? "刷新"}
            variant="secondary"
            size="sm"
            onPress={refresh}
          />
        </View>
      </If>

      <If when={circuitOpen() || missingPermissions().length > 0 || (node() == null && error() !== "")}>
        <CircuitBreakerCard
          testID={testID() + "-circuit"}
          pluginId={props.pluginId}
          slotId={props.slotId}
          error={error()}
          circuitOpen={circuitOpen()}
          missingPermissions={missingPermissions()}
          onReset={refresh}
        />
      </If>

      <Each of={node() != null && !circuitOpen() ? [node()!] : []} key={(n) => uiNodeInstanceKey(n)}>
        {(cur) => (
          <View
            style={{
              flexDirection: "column",
              gap: 6,
              padding: props.compact ? 6 : 8,
              borderRadius: RADIUS.inner,
              borderWidth: props.compact ? 0 : HAIRLINE,
              borderStyle: "solid",
              borderColor: token("border"),
              backgroundColor: props.compact ? undefined : token("card"),
            }}
          >
            <UiNodeRenderer node={cur()} pluginId={props.pluginId} onEvent={handleEvent} testIDPrefix={testID() + "-node"} />
          </View>
        )}
      </Each>

      <If when={statusMsg() !== ""}>
        <Text
          testID={testID() + "-status"}
          style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}
        >
          {statusMsg()}
        </Text>
      </If>
    </View>
  );
}
