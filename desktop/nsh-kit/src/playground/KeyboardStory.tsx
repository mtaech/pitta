import { mount, signal, Text, token, View } from "nsh";
import { GroupRow, InsetGroup, SliderRow, ToggleRow } from "../kit";

/**
 * 键盘焦点故事：只放少量可聚焦控件，确保它们都在首屏内，供键盘行为的 nsh test 使用。
 */
function KeyboardStory() {
  const recursive = signal(true);
  const thumbs = signal(false);
  const exposure = signal(0);
  const last = signal("none");
  return (
    <View style={{ flex: 1, padding: 16, gap: 12, backgroundColor: token("background") }}>
      <InsetGroup testID="story-group" ariaLabel="Story settings">
        <GroupRow>
          <ToggleRow testID="toggle-recursive" label="Include subfolders" checked={recursive()} onChange={recursive.set} />
        </GroupRow>
        <GroupRow>
          <ToggleRow testID="toggle-thumbs" label="Show thumbnails" checked={thumbs()} onChange={thumbs.set} />
        </GroupRow>
        <GroupRow>
          <SliderRow
            testID="exposure"
            label="Exposure"
            value={exposure()}
            valueText={(exposure() > 0 ? "+" : "") + exposure().toFixed(1) + " EV"}
            step={0.5}
            defaultValue={0}
            onReset={() => exposure.set(0)}
            onChange={(v) => {
              exposure.set(Math.round(v * 10) / 10);
              last.set("exposure");
            }}
          />
        </GroupRow>
        <GroupRow divider={false}>
          <ToggleRow testID="toggle-plain" label="Plain row" checked={thumbs()} onChange={thumbs.set} rowPress={false} />
        </GroupRow>
      </InsetGroup>
      <Text testID="story-last" style={{ fontSize: 12, color: token("muted-foreground") }}>
        {last()}
      </Text>
    </View>
  );
}

mount(() => <KeyboardStory />);
