import { token } from "nsh";
import { Tabs as LbTabs, TabsList, TabsTrigger } from "nsh-longbridge";
import { HAIRLINE, RADIUS, TEXT } from "./tokens";

export type TabItem<T extends string = string> = {
  value: T;
  label: string;
  /** 数量徽标（省略则不显示）。 */
  count?: number;
  disabled?: boolean;
};

export type TabsProps<T extends string = string> = {
  items: TabItem<T>[];
  /** 当前 tab 值。 */
  value: T;
  onChange?: (value: T) => void;
  /** 分组无障碍名称（默认 "Tabs"）。 */
  ariaLabel?: string;
  testID?: string;
};

/**
 * Tabs 是带下划线指示与数量的页签条：基于 nsh-longbridge Tabs（line 变体）。
 * 选中项文字加粗并在底部画 2px primary 指示线。
 */
export function Tabs<T extends string>(props: TabsProps<T>) {
  return (
    <LbTabs
      value={props.value}
      onChange={(e) => {
        if (e.value !== props.value) props.onChange?.(e.value as T);
      }}
    >
      <TabsList
        testID={props.testID}
        variant="line"
        size="sm"
        accessibilityLabel={props.ariaLabel ?? "Tabs"}
        style={{
          gap: 16,
          borderBottomWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("border"),
        }}
      >
        <Each of={props.items} key={(i) => i.value}>
          {(item) => (
            <TabsTrigger
              testID={props.testID != null ? props.testID + "-" + item().value : undefined}
              value={item().value}
              disabled={item().disabled}
              count={item().count != null ? String(item().count) : undefined}
              accessibilityLabel={item().count != null ? item().label + " " + item().count : item().label}
              style={{
                paddingTop: 6,
                borderRadius: RADIUS.inner,
              }}
              labelStyle={{
                fontSize: TEXT.label,
                fontWeight: item().value === props.value ? "600" : "500",
                color: item().value === props.value ? token("foreground") : token("pitta-tab-fg"),
              }}
              countStyle={{
                fontSize: TEXT.caption,
                fontWeight: "600",
                color: item().value === props.value ? token("primary") : token("muted-foreground"),
              }}
            >
              {item().label}
            </TabsTrigger>
          )}
        </Each>
      </TabsList>
    </LbTabs>
  );
}
