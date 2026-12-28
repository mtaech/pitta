// 停靠区面板占位内容。
import { Text, View } from "nsh";
import { textStyle } from "../style";
import { type Snapshot } from "../state";

/** 停靠区面板占位内容。 */
export function PanelPlaceholder(props: { id: string; snapshot: Snapshot }) {
  const labels: Record<string, string> = { "left-explorer": "资源与视图", "left-batch": "批处理", info: "信息", adjust: "调整", review: "校核", save: "保存", console: "任务与日志", timeline: "声纹频谱", grid: "工作区" };
  const label = labels[props.id] ?? props.id;
  return (
    <View testID={"panel-" + props.id} style={{ height: "100%", minHeight: 0, padding: 10, gap: 6 }}>
      <Text style={textStyle("label", "muted-foreground", "600")}>{label}</Text>
    </View>
  );
}
