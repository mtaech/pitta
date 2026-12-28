// 状态栏与任务中心测试入口：固定快照的任务板数据（不用于生产）。
import { mount, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { StateApi } from "pitta-native";
import { Shell } from "./src/shell/Shell";
import { defaultLayoutPrefs, layoutFromPrefs, normalizeSnapshot, shellUi, type Snapshot, type TaskItem } from "./src/shell/state";

/** 测试快照：活动任务列表与状态栏消息。 */
export const TEST_SNAPSHOT: Snapshot = normalizeSnapshot({
  statusMessage: null,
  tasks: [
    { key: "scan", generation: 1, running: true, done: 3, total: 10, current: "a.jpg", fraction: 0.3, state: "running" },
    { key: "thumb", generation: 1, running: true, done: 4, total: null, current: null, fraction: null, state: "running" },
    { key: "plugin_job:abc", generation: 2, running: false, done: 5, total: 5, current: "x", fraction: 1, state: "failed" },
  ] satisfies TaskItem[],
});

const layout = layoutFromPrefs(defaultLayoutPrefs());

function Root() {
  return (
    <Window id="main">
      <View style={{ flex: 1 }}>
        <Shell
          snapshot={TEST_SNAPSHOT}
          viewMode="grid"
          shellView="grid"
          leftOpen={true}
          rightOpen={true}
          bottomOpen={false}
          layout={layout}
          onLayoutChange={() => {}}
          onSelectView={() => {}}
          onToggleLeft={() => {}}
          onToggleRight={() => {}}
          onToggleBottom={() => {}}
          onSelectRightPanel={() => {}}
          onOpenTaskCenter={() => shellUi.taskCenterOpen.set(true)}
          onOpenCommandPalette={() => {}}
          onCloseTaskCenter={() => shellUi.taskCenterOpen.set(false)}
          onCloseCommandPalette={() => {}}
        />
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
