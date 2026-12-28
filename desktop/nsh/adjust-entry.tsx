// 右栏调整面板测试入口：固定选中态快照，直接渲染 AdjustPanel（不用于生产）。
import { mount, View } from "nsh";
import { Window } from "nsh/desktop";
import { AdjustPanel } from "./src/shell/panels/AdjustPanel";
import { normalizeSnapshot } from "./src/shell/state";

export const ADJUST_TEST_SNAPSHOT = normalizeSnapshot({ selected: 1, items: 3, revision: 1 });

function Root() {
  return (
    <Window id="main">
      <View style={{ flex: 1, flexDirection: "row" }}>
        <View testID="adjust-slot" style={{ width: 268, height: 600 }}>
          <AdjustPanel snapshot={ADJUST_TEST_SNAPSHOT} />
        </View>
      </View>
    </Window>
  );
}

mount(Root);
