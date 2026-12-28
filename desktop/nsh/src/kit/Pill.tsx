import { Text, token, View } from "nsh";
import { Badge as LbBadge, Button as LbButton } from "nsh-longbridge";
import { Icon } from "./Icon";
import { HAIRLINE, RADIUS, TEXT } from "./tokens";

export type PillProps = {
  /** 文案。 */
  label: string;
  /** 计数（如筛选命中数量或未读数），显示在文案后。 */
  count?: number;
  /** 选中态（已应用的筛选芯片）。 */
  selected?: boolean;
  /** 可点击：传了 onPress 时渲染为按钮，带焦点环与键盘激活。 */
  onPress?: () => void;
  /** 传了 onRemove 时在文案前显示移除图标，点击只调用 onRemove（不触发 onPress）。 */
  onRemove?: () => void;
  disabled?: boolean;
  testID?: string;
};

function fgOf(selected?: boolean): string {
  return selected ? token("primary") : token("foreground");
}

function bgOf(selected?: boolean): string {
  return selected ? token("selection") : token("muted");
}

function borderOf(selected?: boolean): string {
  return selected ? token("primary") : token("border");
}

/**
 * Pill 是圆角胶囊：基于 nsh-longbridge Badge（只读）与 Button（可点击/可移除）实现。
 * 传 onPress 时可点击（role button），传 onRemove 时包含独立的移除图标按钮。
 */
export function Pill(props: PillProps) {
  const a11yName = () => (props.count != null ? props.label + " " + props.count : props.label);

  const renderRemove = () => (
    <If when={props.onRemove != null}>
      <LbButton
        variant="ghost"
        size="xs"
        iconOnly
        disabled={props.disabled}
        accessibilityLabel={"Remove " + props.label}
        onPress={() => props.onRemove?.()}
        style={{ width: 16, height: 16, minHeight: 16, minWidth: 16, paddingHorizontal: 0, borderRadius: RADIUS.pill }}
      >
        <Icon name="close" size={10} color={token("muted-foreground")} />
      </LbButton>
    </If>
  );

  const renderContent = () => (
    <>
      {renderRemove()}
      <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: fgOf(props.selected) }}>{props.label}</Text>
      <If when={props.count != null}>
        <Text style={{ fontSize: TEXT.caption, fontWeight: "500", color: props.selected ? token("primary") : token("muted-foreground") }}>
          {String(props.count ?? "")}
        </Text>
      </If>
    </>
  );

  const pillStyle = () => ({
    flexDirection: "row" as const,
    alignItems: "center" as const,
    gap: 4,
    height: 24,
    paddingHorizontal: 8,
    borderRadius: RADIUS.pill,
    backgroundColor: bgOf(props.selected),
    borderWidth: HAIRLINE,
    borderStyle: "solid" as const,
    borderColor: borderOf(props.selected),
  });

  return (
    <If
      when={props.onPress != null}
      else={
        <If
          when={props.onRemove != null}
          else={
            <LbBadge
              testID={props.testID}
              variant={props.selected ? "default" : "secondary"}
              accessible
              role="text"
              accessibilityLabel={a11yName()}
              style={pillStyle()}
            >
              <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: fgOf(props.selected) }}>{props.label}</Text>
              <If when={props.count != null}>
                <Text style={{ fontSize: TEXT.caption, fontWeight: "500", color: props.selected ? token("primary") : token("muted-foreground") }}>
                  {String(props.count ?? "")}
                </Text>
              </If>
            </LbBadge>
          }
        >
          <View
            testID={props.testID}
            accessible
            role="text"
            accessibilityLabel={a11yName()}
            style={pillStyle()}
          >
            {renderContent()}
          </View>
        </If>
      }
    >
      <LbButton
        testID={props.testID}
        variant="ghost"
        size="xs"
        selected={props.selected}
        disabled={props.disabled}
        accessibilityLabel={a11yName()}
        onPress={() => props.onPress?.()}
        style={pillStyle()}
      >
        {renderContent()}
      </LbButton>
    </If>
  );
}
