// 足迹地图视图故事入口：注入固定 GPS 聚合点位供测试渲染与布局验证（不用于生产）。
import { mount, View } from "nsh";
import { Window } from "nsh/desktop";
import { DEFAULT_SNAPSHOT } from "./src/shell/state";
import { MapView, setFootprintForTest } from "./src/shell/views/MapView";

setFootprintForTest({
  total: 10,
  points: [
    { lat: 39.9042, lng: 116.4074, count: 6 },
    { lat: 31.2304, lng: 121.4737, count: 3 },
    { lat: 23.1291, lng: 113.2644, count: 1 },
  ],
});

function Root() {
  return (
    <Window id="main">
      <View style={{ flex: 1 }}>
        <MapView snapshot={DEFAULT_SNAPSHOT} />
      </View>
    </Window>
  );
}

mount(Root);
