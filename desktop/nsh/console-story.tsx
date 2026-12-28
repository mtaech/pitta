// 底栏任务与日志面板故事入口：注入固定的任务历史与耗时数据（不用于生产）。
// TaskApi.history() 尚未实现，故事用 setHistoryForTest 提供数据；隐藏按钮派发状态消息供日志区测试。
import { mount, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { StateApi } from "pitta-native";
import { ConsolePanel, setHistoryForTest } from "./src/shell/panels/ConsolePanel";
import { DEFAULT_SNAPSHOT } from "./src/shell/state";

setHistoryForTest([
  { key: "export", generation: 3, running: true, done: 2, total: 5, current: "IMG_0003.jpg", fraction: 0.4, state: "running", startedAt: Date.now() - 4200 },
  { key: "scan", generation: 2, running: false, done: 12, total: 12, current: "", fraction: 1, state: "succeeded", startedAt: Date.now() - 60000, finishedAt: Date.now() - 45000 },
  { key: "plugin_job:abc", generation: 1, running: false, done: 5, total: 5, current: "x", fraction: 1, state: "failed", startedAt: Date.now() - 90000, finishedAt: Date.now() - 89000 },
]);

function Root() {
  return (
    <Window id="main">
      <View style={{ flex: 1 }}>
        <ConsolePanel snapshot={DEFAULT_SNAPSHOT} />
        <View
          testID="emit-status"
          accessible
          role="button"
          focusable
          onPress={() => {
            StateApi.dispatch(JSON.stringify({ kind: "SetStatusMessage", text: "加载完成" }));
          }}
          style={{ position: "absolute", top: 0, left: 0, width: 1, height: 1 }}
        >
          <Text>emit</Text>
        </View>
      </View>
    </Window>
  );
}

mount(Root);
