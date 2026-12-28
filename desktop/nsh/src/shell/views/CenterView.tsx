// 中央工作区：按活动轨视图渲染对应视图，物种/地图/eBird/观鸟记录中心及外部扩展 center_view 经插件注册表解析。
import { token, View } from "nsh";
import { QuickIdentifyWorkspace } from "../dialogs/PluginModalDialog";
import { findRegisteredPanel } from "../plugins";
import { PanelPlaceholder } from "../zones";
import { shellUi, type Snapshot } from "../state";
import { GridView } from "./GridView";
import { MapView } from "./MapView";
import { PluginsView } from "./PluginsView";
import { PreviewView } from "./PreviewView";
import { SlideshowView } from "./SlideshowView";
import { SpeciesView } from "./SpeciesView";

function resolveCenterPanel(id: string) {
  const direct = findRegisteredPanel(id, "center_view");
  if (direct != null) return direct;
  if (id === "species") return findRegisteredPanel("species_atlas", "center_view");
  if (id === "species_atlas") return findRegisteredPanel("species", "center_view");
  return null;
}

/** 中央工作区视图路由。 */
export function CenterView(props: { id: string; snapshot: Snapshot }) {
  if (props.id === "grid") return <GridView snapshot={props.snapshot} />;
  if (props.id === "slideshow") {
    return (
      <SlideshowView
        snapshot={props.snapshot}
        active={() => shellUi.view() === "slideshow"}
      />
    );
  }
  if (props.id === "preview") {
    return (
      <PreviewView
        snapshot={props.snapshot}
        active={() => shellUi.view() === "preview"}
      />
    );
  }
  if (props.id === "plugins") return <PluginsView snapshot={props.snapshot} />;
  if (props.id === "quick_identify") {
    const extQuick = () => resolveCenterPanel("quick_identify");
    return (
      <View
        testID="center-view-quick_identify"
        style={{ flex: 1, minHeight: 0, minWidth: 0, flexDirection: "column", backgroundColor: token("background") }}
      >
        <Each of={extQuick() != null ? [extQuick()!] : []} key={(r) => r.pluginId + ":" + r.slotId}>
          {(reg) => {
            const Comp = reg().render;
            return <Comp />;
          }}
        </Each>
        <If when={extQuick() == null}>
          {() => <QuickIdentifyWorkspace layoutMode="tab" />}
        </If>
      </View>
    );
  }

  const registered = () => resolveCenterPanel(props.id);
  const fallbackView = () => {
    if (props.id === "species" || props.id === "species_atlas") {
      return (
        <SpeciesView
          snapshot={props.snapshot}
          active={() => shellUi.view() === "species" || shellUi.view() === "species_atlas"}
        />
      );
    }
    if (props.id === "map") {
      return (
        <MapView
          snapshot={props.snapshot}
          active={() => shellUi.view() === "map"}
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
            <View
              testID={"center-view-" + props.id}
              style={{ flex: 1, minHeight: 0, minWidth: 0, flexDirection: "column", backgroundColor: token("background") }}
            >
              <Comp />
            </View>
          );
        }}
      </Each>
      <If when={registered() == null}>{() => fallbackView()}</If>
    </>
  );
}
