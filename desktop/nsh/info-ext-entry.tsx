// 信息面板扩展检查器测试入口：在独立 JS runtime 内注册 recognition_card 与 media_info。
import { mount, token, View } from "nsh";
import { Window } from "nsh/desktop";
import { InfoPanel } from "./src/shell/panels/InfoPanel";
import { createHostApi, resetExtensionRegistry } from "./src/shell/plugins";
import { DEFAULT_SNAPSHOT } from "./src/shell/state";

resetExtensionRegistry();
const host = createHostApi({ snapshot: () => ({}), dispatch: () => ({ ok: true }) });
host.registerPanel({
  pluginId: "com.pitta.ext.recognition-workbench",
  slotId: "recognition_card",
  title: "物种识别",
  kind: "inspector_section",
  order: 10,
  render: () => <View testID="stub-recognition-card" />,
});
host.registerPanel({
  pluginId: "com.pitta.ext.multimodal-media",
  slotId: "media_info",
  title: "媒体信息",
  kind: "inspector_section",
  order: 100,
  render: () => <View testID="stub-media-info" />,
});

function Root() {
  return (
    <Window id="main">
      <View testID="info-ext-entry" style={{ flex: 1, width: 268, height: 600, backgroundColor: token("sidebar") }}>
        <InfoPanel snapshot={DEFAULT_SNAPSHOT} />
      </View>
    </Window>
  );
}

mount(Root);
