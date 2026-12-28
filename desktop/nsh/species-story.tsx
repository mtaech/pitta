// 物种名录视图故事入口：注入固定物种数据供测试渲染与搜索过滤验证（不用于生产）。
import { mount, View } from "nsh";
import { Window } from "nsh/desktop";
import { DEFAULT_SNAPSHOT } from "./src/shell/state";
import { SpeciesView, setSpeciesForTest } from "./src/shell/views/SpeciesView";

setSpeciesForTest({
  total: 3,
  species: [
    { name: "白鹭 Egretta garzetta", count: 12 },
    { name: "苍鹭 Ardea cinerea", count: 5 },
    { name: "普通翠鸟 Alcedo atthis", count: 2 },
  ],
});

function Root() {
  return (
    <Window id="main">
      <View style={{ flex: 1 }}>
        <SpeciesView snapshot={DEFAULT_SNAPSHOT} />
      </View>
    </Window>
  );
}

mount(Root);
