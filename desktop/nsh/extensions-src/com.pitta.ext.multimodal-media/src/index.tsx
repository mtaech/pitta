import { signal, Text, token, View, type Component } from "nsh";
import { Button } from "nsh/base";
import { PluginApi } from "pitta-native";

export const PLUGIN_ID = "com.pitta.ext.multimodal-media";
export const LEGACY_ID = "pitta.bundled.multimodal-media";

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

interface SlotRenderResult {
  ok: boolean;
  error?: string;
  node?: unknown;
}

function renderSlotSummary(slotId: string): string {
  try {
    const res = PluginApi.renderSlot(PLUGIN_ID, slotId) as SlotRenderResult | null;
    if (res?.ok && res.node) return "已就绪";
    return res?.error || "暂无媒体内容";
  } catch {
    return "暂无媒体内容";
  }
}

export default function activate(api: PittaHostApi) {
  const MediaInfoPanel: Component = () => {
    const status = signal(renderSlotSummary("media_info"));
    return (
      <View
        testID="mm-media-info"
        style={{
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 8,
        }}
      >
        <Text
          style={{
            flex: 1,
            minWidth: 0,
            fontSize: 12,
            color: token("muted-foreground"),
            numberOfLines: 1,
            textOverflow: "ellipsis",
          }}
        >
          {status()}
        </Text>
        <Button
          style={{
            flexShrink: 0,
            height: 24,
            paddingHorizontal: 8,
            alignItems: "center",
            justifyContent: "center",
            borderRadius: 4,
            borderWidth: 0.5,
            borderStyle: "solid",
            borderColor: token("border"),
            backgroundColor: token("pitta-button-secondary"),
          }}
          onPress={() => {
            status.set(renderSlotSummary("media_info"));
            api.openToolWindow("audio_spectrogram", "bottom");
          }}
        >
          <Text style={{ fontSize: 12, color: token("foreground") }}>声纹频谱台</Text>
        </Button>
      </View>
    );
  };

  const AudioSpectrogramPanel: Component = () => {
    const status = signal(renderSlotSummary("audio_spectrogram"));
    return (
      <View
        testID="mm-audio-spectrogram"
        style={{
          flex: 1,
          padding: 12,
          gap: 8,
          borderWidth: 0.5,
          borderStyle: "solid",
          borderColor: token("border"),
          backgroundColor: token("background"),
        }}
      >
        <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
          <Text style={{ fontSize: 14, fontWeight: "600", color: token("foreground") }}>声纹与媒体</Text>
          <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{status()}</Text>
        </View>
        <View
          style={{
            padding: 12,
            borderRadius: 4,
            borderWidth: 0.5,
            borderStyle: "solid",
            borderColor: token("pitta-row-border"),
            backgroundColor: token("pitta-list"),
          }}
        >
          <Text style={{ fontSize: 12, color: token("muted-foreground") }}>
            选择音频或视频文件以查看声纹频谱并运行鸟鸣识别
          </Text>
        </View>
      </View>
    );
  };

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "media_info",
    title: "媒体信息",
    kind: "inspector_section",
    order: 100,
    render: MediaInfoPanel,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "audio_spectrogram",
    title: "声纹与媒体",
    kind: "tool_window",
    placement: "bottom",
    order: 100,
    render: AudioSpectrogramPanel,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "view.open_audio_spectrogram",
    label: "打开声纹频谱台",
    group: "CommandPalette",
    priority: 40,
    run: () => api.openToolWindow("audio_spectrogram", "bottom"),
  });
}
