// 底栏任务与日志面板空态入口：不注入任务历史，TaskApi.history() 缺失时回落空态（不用于生产）。
import { mount, View } from "nsh";
import { Window } from "nsh/desktop";
import { ConsolePanel } from "./src/shell/panels/ConsolePanel";
import { DEFAULT_SNAPSHOT } from "./src/shell/state";

function Root() {
  return (
    <Window id="main">
      <View style={{ flex: 1 }}>
        <ConsolePanel snapshot={DEFAULT_SNAPSHOT} />
      </View>
    </Window>
  );
}

mount(Root);
