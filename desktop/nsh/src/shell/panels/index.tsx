// 停靠区面板内容路由：中央视图走 CenterView，其余优先走扩展注册面板，再落到内置面板或占位。
import { token, View } from "nsh";
import type { ViewStyle } from "nsh";
import { EmptyState } from "../../kit";
import { HAIRLINE } from "../../kit/tokens";
import { findRegisteredPanel } from "../plugins";
import type { RegisteredPanel } from "../plugins/hostApi";
import { PanelPlaceholder } from "../zones";
import { isDockOpen, shellUi, type Snapshot } from "../state";
import { CenterView } from "../views/CenterView";
import { AdjustPanel } from "./AdjustPanel";
import { ConsolePanel } from "./ConsolePanel";
import { InfoPanel } from "./InfoPanel";
import { LeftBatchPanel } from "./LeftBatchPanel";
import { LeftExplorerPanel } from "./LeftExplorerPanel";
import { SavePanel } from "./SavePanel";

const CENTER_IDS = ["grid", "preview", "slideshow", "quick_identify", "species", "map", "plugins"];
const LEFT_IDS = ["left-explorer", "left-batch"];
const RIGHT_IDS = ["info", "adjust", "denoise", "save", "review"];
const BUILTIN_PANEL_IDS = new Set(["info", "adjust", "save", "left-explorer", "left-batch", "console"]);

function dividerStyle(id: string): ViewStyle {
  if (LEFT_IDS.includes(id)) {
    return { flex: 1, minHeight: 0, flexDirection: "column", borderRightWidth: HAIRLINE, borderStyle: "solid", borderColor: token("sidebar-border") };
  }
  if (RIGHT_IDS.includes(id)) {
    return { flex: 1, minHeight: 0, flexDirection: "column", borderLeftWidth: HAIRLINE, borderStyle: "solid", borderColor: token("sidebar-border") };
  }
  return { flex: 1, minHeight: 0, flexDirection: "column" };
}

type MaybeActiveDockRegion = {
  open?: boolean | null;
  active?: string | null;
  layout?: { type?: string; panels?: string[]; activeIndex?: number } | null;
};

/** 判断停靠槽位当前是否处于展开且为当前活动标签，供非激活面板惰性卸载。 */
export function isDockSlotActive(id: string, reg?: RegisteredPanel | null): boolean {
  if (CENTER_IDS.includes(id) || reg?.kind === "center_view") {
    return true;
  }
  const layout = shellUi.layout();
  if (LEFT_IDS.includes(id) || reg?.placement === "left") {
    const left = layout.left as MaybeActiveDockRegion | null | undefined;
    if (!isDockOpen(layout, "left")) return false;
    return left?.active === id || (left?.active == null && (shellUi.leftPanel() as string) === id);
  }
  if (id === "console" || id === "audio_spectrogram" || id === "timeline" || reg?.placement === "bottom") {
    const bottom = layout.bottom as MaybeActiveDockRegion | null | undefined;
    if (bottom?.open !== true) return false;
    if (bottom?.active != null) return bottom.active === id;
    if (id === "console") return true;
    if (id === "audio_spectrogram" || id === "timeline") {
      const bp = shellUi.bottomPanel();
      return bp === "audio_spectrogram" || bp === "timeline";
    }
    return (shellUi.bottomPanel() as string) === id;
  }
  const right = layout.right as MaybeActiveDockRegion | null | undefined;
  if (!isDockOpen(layout, "right")) return false;
  const canonicalRightId = id === "subject_review" ? "review" : id;
  if (right?.active != null) {
    return right.active === id || right.active === canonicalRightId;
  }
  const activeRightPanel = shellUi.rightPanel() as string;
  if (activeRightPanel === canonicalRightId || activeRightPanel === id) {
    return true;
  }
  if (!RIGHT_IDS.includes(canonicalRightId) && right?.layout?.type === "tabs" && Array.isArray(right.layout.panels)) {
    const activeTab = right.layout.panels[right.layout.activeIndex ?? 0];
    if (activeTab === id) return true;
  }
  return false;
}

/** 面板内容路由。 */
export function DockPanelContent(props: { id: string; snapshot: Snapshot }) {
  if (CENTER_IDS.includes(props.id)) return <CenterView id={props.id} snapshot={props.snapshot} />;
  if (props.id === "denoise") {
    const denoiseRegistered = () =>
      findRegisteredPanel("denoise", "tool_window") ??
      findRegisteredPanel("denoise");
    return (
      <If
        when={denoiseRegistered() != null}
        else={
          <View testID="panel-denoise" style={[dividerStyle("denoise"), { alignItems: "center", justifyContent: "center" }]}>
            <EmptyState testID="denoise-empty" icon="sparkles" title="降噪" />
          </View>
        }
      >
        <Each of={denoiseRegistered() != null ? [denoiseRegistered()!] : []} key={(r) => r.pluginId + ":" + r.slotId}>
          {(reg) => {
            const Comp = reg().render;
            return (
              <View testID="panel-denoise" style={dividerStyle("denoise")}>
                <If when={isDockSlotActive("denoise", reg())}>
                  {() => <Comp />}
                </If>
              </View>
            );
          }}
        </Each>
      </If>
    );
  }
  if (props.id === "review") {
    const reviewRegistered = () =>
      findRegisteredPanel("review", "tool_window") ??
      findRegisteredPanel("subject_review", "tool_window") ??
      findRegisteredPanel("subject_review");
    return (
      <If
        when={reviewRegistered() != null}
        else={
          <View testID="panel-review" style={[dividerStyle("review"), { alignItems: "center", justifyContent: "center" }]}>
            <EmptyState testID="review-empty" icon="scan" title="主体校核" description="选择已识别照片后可在此逐个校核主体" />
          </View>
        }
      >
        <Each of={reviewRegistered() != null ? [reviewRegistered()!] : []} key={(r) => r.pluginId + ":" + r.slotId}>
          {(reg) => {
            const Comp = reg().render;
            return (
              <View testID="panel-review" style={dividerStyle("review")}>
                <If when={isDockSlotActive("review", reg())}>
                  {() => <Comp />}
                </If>
              </View>
            );
          }}
        </Each>
      </If>
    );
  }
  const registered = () =>
    BUILTIN_PANEL_IDS.has(props.id)
      ? findRegisteredPanel(props.id, "tool_window")
      : (findRegisteredPanel(props.id, "tool_window") ?? findRegisteredPanel(props.id));
  const builtinFallback = () => {
    if (props.id === "left-explorer") {
      return (
        <View testID="panel-left-explorer" style={dividerStyle(props.id)}>
          <LeftExplorerPanel
            snapshot={props.snapshot}
            active={() => shellUi.leftPanel() === "left-explorer" && isDockOpen(shellUi.layout(), "left")}
          />
        </View>
      );
    }
    if (props.id === "left-batch") {
      return (
        <View testID="panel-left-batch" style={dividerStyle(props.id)}>
          <LeftBatchPanel
            snapshot={props.snapshot}
            active={() => shellUi.leftPanel() === "left-batch" && isDockOpen(shellUi.layout(), "left")}
          />
        </View>
      );
    }
    if (props.id === "info") {
      return (
        <View testID="panel-info" style={dividerStyle(props.id)}>
          <InfoPanel
            snapshot={props.snapshot}
            active={() => shellUi.rightPanel() === "info" && isDockOpen(shellUi.layout(), "right")}
          />
        </View>
      );
    }
    if (props.id === "adjust") {
      return (
        <View testID="panel-adjust" style={dividerStyle(props.id)}>
          <AdjustPanel
            snapshot={props.snapshot}
            active={() => shellUi.rightPanel() === "adjust" && isDockOpen(shellUi.layout(), "right")}
          />
        </View>
      );
    }
    if (props.id === "save") {
      return (
        <View testID="panel-save" style={dividerStyle(props.id)}>
          <SavePanel
            snapshot={props.snapshot}
            active={() => shellUi.rightPanel() === "save" && isDockOpen(shellUi.layout(), "right")}
          />
        </View>
      );
    }
    if (props.id === "console") {
      return (
        <ConsolePanel
          snapshot={props.snapshot}
          active={() => isDockOpen(shellUi.layout(), "bottom")}
        />
      );
    }
    return <PanelPlaceholder id={props.id} snapshot={props.snapshot} />;
  };
  return (
    <>
      <Each of={registered() != null ? [registered()!] : []} key={(r) => r.pluginId + ":" + r.slotId}>
        {(reg) => {
          const Comp = reg().render;
          return (
            <View testID={"panel-" + props.id} style={dividerStyle(props.id)}>
              <If when={isDockSlotActive(props.id, reg())}>
                {() => <Comp />}
              </If>
            </View>
          );
        }}
      </Each>
      <If when={registered() == null}>{() => builtinFallback()}</If>
    </>
  );
}
