import { token } from "nsh";
import { Tabs as LbTabs, TabsList, TabsTrigger } from "nsh-longbridge";
import { HAIRLINE, RADIUS, TEXT } from "./tokens";

export type SegmentOption<T extends string = string> = {
  /** 值。 */
  value: T;
  /** 显示文字。 */
  label: string;
  /** 禁用：不能选。 */
  disabled?: boolean;
};

export type SegmentedControlProps<T extends string = string> = {
  options: SegmentOption<T>[];
  /** 当前选中值。 */
  value: T;
  onChange?: (value: T) => void;
  /** 等宽拉伸或按内容宽度。 */
  block?: boolean;
  /** 分组无障碍名称（默认 "Segment"）。 */
  ariaLabel?: string;
  testID?: string;
};

/**
 * SegmentedControl 是二到五选一的分段控件：基于 nsh-longbridge Tabs（default 变体）。
 * 轨道 tab-track、0.5px 边框、外圆角 8，选中项 tab-active、内圆角 4，无动画。
 */
export function SegmentedControl<T extends string>(props: SegmentedControlProps<T>) {
  return (
    <LbTabs
      value={props.value}
      onChange={(e) => {
        if (e.value !== props.value) props.onChange?.(e.value as T);
      }}
      style={{ alignSelf: props.block ? "stretch" : "flex-start" }}
    >
      <TabsList
        testID={props.testID}
        variant="default"
        size="sm"
        accessibilityLabel={props.ariaLabel ?? "Segment"}
        style={{
          padding: 2,
          gap: 2,
          borderRadius: RADIUS.outer,
          backgroundColor: token("pitta-tab-track"),
          borderWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("border"),
        }}
      >
        <Each of={props.options} key={(o) => o.value}>
          {(option) => (
            <TabsTrigger
              testID={props.testID != null ? props.testID + "-" + option().value : undefined}
              value={option().value}
              disabled={option().disabled}
              accessibilityLabel={option().label}
              style={{
                flexGrow: props.block ? 1 : 0,
                height: 26,
                paddingHorizontal: 10,
                borderRadius: RADIUS.inner,
                backgroundColor: option().value === props.value ? token("pitta-tab-active") : "transparent",
                borderWidth: option().value === props.value ? HAIRLINE : 0,
                borderStyle: "solid",
                borderColor: option().value === props.value ? token("border") : "transparent",
              }}
              labelStyle={{
                fontSize: TEXT.label,
                fontWeight: option().value === props.value ? "600" : "500",
                color: option().value === props.value ? token("foreground") : token("pitta-tab-fg"),
              }}
            >
              {option().label}
            </TabsTrigger>
          )}
        </Each>
      </TabsList>
    </LbTabs>
  );
}
