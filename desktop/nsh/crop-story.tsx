// 裁切叠加层测试入口：独立挂载 CropOverlay 验证手柄、参考线与命令派发（不用于生产）。
import { mount, View } from "nsh";
import { Window } from "nsh/desktop";
import { CropOverlay } from "./src/shell/views/CropOverlay";
import { normalizeCropDraft } from "./src/shell/views/cropMath";

const SAMPLE_DRAFT = normalizeCropDraft({
  x: 0.1,
  y: 0.15,
  w: 0.8,
  h: 0.7,
  rotation: 0,
  quarterTurns: 0,
  flipH: false,
  flipV: false,
  aspectLocked: false,
  guide: "rule_of_thirds",
  guideOrientation: 0,
  overlayVisible: "always",
  straighten: false,
});

function Root() {
  return (
    <Window id="main">
      <View style={{ flex: 1, position: "relative" }}>
        <CropOverlay draft={SAMPLE_DRAFT} />
      </View>
    </Window>
  );
}

mount(Root);
