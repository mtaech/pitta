import { Text, token, View } from "nsh";
import { Button as LbButton, Slider } from "nsh-longbridge";
import { CONTROLS } from "./sizes";
import { RADIUS, TEXT } from "./tokens";

export type SliderRowProps = {
  /** 标题。 */
  label: string;
  /** 当前值。 */
  value: number;
  min?: number;
  max?: number;
  step?: number;
  /** 值文本（如 "-1.0 EV"）；省略则显示数字。 */
  valueText?: string;
  /** 数字输入框等附加控件。 */
  trailing?: "none" | "number";
  /** 值为默认值时显示重置按钮。 */
  defaultValue?: number;
  onReset?: () => void;
  onChange?: (value: number) => void;
  disabled?: boolean;
  testID?: string;
};

/**
 * SliderRow 是滑杆行：基于 nsh-longbridge Slider 与 Button (Reset)。
 * 上方标签与数值，下方 Slider；滑块聚焦后 Left/Right 按 step 增减。
 */
export function SliderRow(props: SliderRowProps) {
  const min = () => props.min ?? -100;
  const max = () => props.max ?? 100;
  const step = () => props.step ?? 1;
  return (
    <View testID={props.testID} style={{ gap: 4, paddingHorizontal: 12, paddingVertical: 8, minHeight: CONTROLS.rowHeight }}>
      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
        <Text style={{ fontSize: TEXT.label, color: token("foreground"), flexShrink: 1 }}>{props.label}</Text>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
          <Text
            testID={props.testID != null ? props.testID + "-value" : undefined}
            style={{ fontSize: TEXT.caption, color: token("muted-foreground"), fontVariant: ["tabular-nums"] }}
          >
            {props.valueText ?? String(props.value)}
          </Text>
          <If when={props.defaultValue != null && props.onReset != null}>
            <LbButton
              testID={props.testID != null ? props.testID + "-reset" : undefined}
              variant="ghost"
              size="xs"
              disabled={props.disabled}
              accessibilityLabel={"Reset " + props.label}
              onPress={() => props.onReset?.()}
              style={{ paddingHorizontal: 6, height: 20, minHeight: 20, borderRadius: RADIUS.inner }}
              labelStyle={{ fontSize: TEXT.caption, color: token("primary") }}
            >
              {"Reset"}
            </LbButton>
          </If>
        </View>
      </View>
      <Slider
        value={props.value}
        min={min()}
        max={max()}
        step={step()}
        disabled={props.disabled}
        accessibilityLabel={props.label}
        onChange={(e) => props.onChange?.(typeof e.value === "number" ? e.value : e.value[0])}
      />
    </View>
  );
}
