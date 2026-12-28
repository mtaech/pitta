import { token, View } from "nsh";
import type { JSX } from "nsh";
import { Card, Separator } from "nsh-longbridge";
import { cardShadow, HAIRLINE, RADIUS } from "./tokens";

export type InsetGroupProps = {
  /** 分组内容：一组 GroupRow。 */
  children?: JSX.Element;
  /** 顶部与底部内边距（默认 4）。外圆角 RADIUS.outer（8），内层行用 RADIUS.inner（4）形成同心。 */
  inset?: number;
  /** 最后一行是否省略底部分隔线（默认 false，即显示）。 */
  lastDivider?: boolean;
  testID?: string;
  ariaLabel?: string;
};

/**
 * InsetGroup 是分组盒：基于 nsh-longbridge Card 与 Separator。
 * 分组表面 pitta-group-box、0.5px 边框、外圆角 8；行间 0.5px 分隔线由 GroupRow 绘制。
 */
export function InsetGroup(props: InsetGroupProps) {
  return (
    <Card
      testID={props.testID}
      role="group"
      accessibilityLabel={props.ariaLabel ?? "Group"}
      style={{
        borderRadius: RADIUS.outer,
        backgroundColor: token("card"),
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("border"),
        boxShadow: cardShadow(),
        padding: 0,
        paddingVertical: props.inset ?? 4,
        gap: 0,
        overflow: "hidden",
      }}
    >
      {props.children}
    </Card>
  );
}

export type GroupRowProps = {
  children?: JSX.Element;
  /** 行底分隔线（默认 true；最后一行传 false）。 */
  divider?: boolean;
  /** 分隔线左右内缩（默认 12）。 */
  dividerInset?: number;
  testID?: string;
};

/**
 * GroupRow 是 InsetGroup 内的一行：使用 nsh-longbridge Separator 绘制 0.5px 分隔线。
 */
export function GroupRow(props: GroupRowProps) {
  return (
    <View testID={props.testID} style={{ flexDirection: "column" }}>
      {props.children}
      <If when={props.divider !== false}>
        <Separator
          style={{
            height: HAIRLINE,
            marginHorizontal: props.dividerInset ?? 12,
            backgroundColor: token("pitta-row-border"),
          }}
        />
      </If>
    </View>
  );
}
