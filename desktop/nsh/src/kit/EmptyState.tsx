import type { JSX } from "nsh";
import { Text, token } from "nsh";
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "nsh-longbridge";
import { Icon } from "./Icon";
import { RADIUS, TEXT } from "./tokens";

export type EmptyStateProps = {
  /** 图标名（默认 dot）。 */
  icon?: string;
  /** 标题：一句说明当前为空或不可用。 */
  title: string;
  /** 可选一行说明。 */
  description?: string;
  /** 可选操作按钮（如彻底删除、重试）。 */
  action?: JSX.Element;
  testID?: string;
};

/**
 * EmptyState 是空状态占位：基于 nsh-longbridge Empty 系列组件与 nsh-icon-lucide。
 * 无焦点、无键盘行为；role status 并读 title，变化时屏幕阅读器播报。
 */
export function EmptyState(props: EmptyStateProps) {
  return (
    <Empty
      testID={props.testID}
      accessible
      role="status"
      accessibilityLabel={props.description != null ? props.title + ". " + props.description : props.title}
      style={{ gap: 6, paddingHorizontal: 16, paddingVertical: 24, borderWidth: 0 }}
    >
      <EmptyHeader style={{ gap: 6 }}>
        <EmptyMedia
          variant="icon"
          style={{
            width: 40,
            height: 40,
            borderRadius: RADIUS.outer,
            backgroundColor: token("muted"),
          }}
        >
          <Icon name={props.icon ?? "dot"} size={20} color={token("muted-foreground")} />
        </EmptyMedia>
        <EmptyTitle>
          <Text style={{ fontSize: TEXT.body, fontWeight: "600", color: token("foreground"), textAlign: "center" }}>
            {props.title}
          </Text>
        </EmptyTitle>
        <If when={props.description != null}>
          <EmptyDescription style={{ maxWidth: 280 }}>
            <Text style={{ fontSize: TEXT.label, color: token("muted-foreground"), textAlign: "center" }}>
              {props.description ?? ""}
            </Text>
          </EmptyDescription>
        </If>
      </EmptyHeader>
      <If when={props.action != null}>
        <EmptyContent style={{ marginTop: 6 }}>{props.action}</EmptyContent>
      </If>
    </Empty>
  );
}
