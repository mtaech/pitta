// 对话框骨架：带遮罩、标题栏、可滚动正文与底栏的居中模态。
// 遮罩、内容区与底栏都带 testID，便于布局断言（id:<title>-backdrop / id:<title> / id:<title>-footer）。
// 关闭：Esc（全局键位上下文只留 Global 时由 keymap 绑定触发 onClose）、点击遮罩、取消按钮。
import { Scroll, Text, token, View } from "nsh";
import type { JSX } from "nsh";
import { Separator } from "nsh-longbridge";
import { Button, IconButton } from "../../kit";
import { floatingShadow, HAIRLINE, RADIUS } from "../../kit/tokens";
import { textStyle } from "../style";

/** 对话框宽度档位：小（确认）440，中 520，大（插件）620，超大（设置中心）840，工作台 1220。 */
export type DialogSize = "sm" | "md" | "lg" | "xl" | "workspace";

const WIDTH: Record<DialogSize, number> = { sm: 440, md: 520, lg: 620, xl: 840, workspace: 1220 };

export type DialogFrameProps = {
  /** 测试前缀：titleID。 */
  testID: string;
  title: string;
  size?: DialogSize;
  /** 顶栏中部自定义内容（如导入流程向导条）。 */
  headerCenter?: JSX.Element;
  /** 底栏左侧说明（缺命令等提示）。 */
  hint?: string;
  /** 底栏左侧自定义摘要区（如导入预演统计条）。 */
  footerLeft?: JSX.Element;
  /** 底栏取消按钮文案，默认「取消」。 */
  cancelLabel?: string;
  /** 底栏按钮。 */
  actions?: JSX.Element;
  /** 正文贴边无外层滚动/内边距（供双栏设置中心或三栏工作台自行管理滚动与侧栏）。 */
  flushBody?: boolean;
  onClose: () => void;
  role?: "dialog" | "alertdialog";
  children?: JSX.Element;
};

export function DialogFrame(props: DialogFrameProps) {
  const isWorkspace = () => props.size === "workspace";
  const width = WIDTH[props.size ?? "md"];
  return (
    <View
      testID={props.testID + "-layer"}
      style={{
        position: "absolute",
        top: 0,
        left: 0,
        right: 0,
        bottom: 0,
        width: "100%",
        height: "100%",
        flexDirection: "column",
        alignItems: "center",
        justifyContent: "center",
        padding: 16,
      }}
    >
      <View
        testID={props.testID + "-backdrop"}
        accessible
        role="none"
        onPress={() => props.onClose()}
        style={{
          position: "absolute",
          top: 0,
          left: 0,
          right: 0,
          bottom: 0,
          backgroundColor: token("pitta-overlay"),
        }}
      />
      <View
        testID={props.testID}
        accessible
        role={props.role ?? "dialog"}
        accessibilityLabel={props.title}
        style={{
          width,
          maxWidth: "100%",
          height: isWorkspace() ? "100%" : undefined,
          maxHeight: "100%",
          flexDirection: "column",
          borderRadius: RADIUS.outer,
          backgroundColor: token("background"),
          borderWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("border"),
          boxShadow: floatingShadow(),
          overflow: "hidden",
        }}
        focusWithinStyle={{ borderColor: token("ring") }}
      >
        <View
          testID={props.testID + "-header"}
          style={{
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 8,
            height: 40,
            paddingHorizontal: 16,
            flexShrink: 0,
            backgroundColor: token("pitta-title-bar"),
          }}
        >
          <Text testID={props.testID + "-title"} role="header" accessibilityLevel={1} style={[{ flexShrink: 0, numberOfLines: 1, textOverflow: "ellipsis" }, textStyle("body", "foreground", "600")]}>
            {props.title}
          </Text>
          <If when={props.headerCenter != null}>
            <View style={{ flex: 1, minWidth: 0, flexDirection: "row", alignItems: "center", justifyContent: "center" }}>
              {props.headerCenter}
            </View>
          </If>
          <IconButton testID={props.testID + "-close"} icon="close" label="关闭" size="sm" onPress={() => props.onClose()} />
        </View>
        <Separator style={{ height: HAIRLINE, backgroundColor: token("border") }} />
        <If
          when={props.flushBody === true}
          else={
            <Scroll
              testID={props.testID + "-body"}
              style={{ flexShrink: 1, minHeight: 0, backgroundColor: token("background") }}
              contentStyle={{ flexDirection: "column", paddingHorizontal: 16, paddingVertical: 12, gap: 10 }}
            >
              {props.children}
            </Scroll>
          }
        >
          <View
            testID={props.testID + "-body"}
            style={{ flex: isWorkspace() ? 1 : undefined, flexShrink: 1, minHeight: 0, flexDirection: isWorkspace() ? "column" : undefined, backgroundColor: token("background") }}
          >
            {props.children}
          </View>
        </If>
        <Separator style={{ height: HAIRLINE, backgroundColor: token("border") }} />
        <View
          testID={props.testID + "-footer"}
          style={{
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 8,
            minHeight: 48,
            paddingHorizontal: 16,
            paddingVertical: 8,
            flexShrink: 0,
            backgroundColor: token("pitta-title-bar"),
          }}
        >
          <View style={{ flex: 1, minWidth: 0, flexDirection: "column", justifyContent: "center", gap: 2 }}>
            <If when={props.footerLeft != null}>
              {props.footerLeft}
            </If>
            <If when={props.hint != null && props.hint !== ""}>
              <Text testID={props.testID + "-hint"} style={[{ numberOfLines: 2, textOverflow: "ellipsis" }, textStyle("caption", "muted-foreground")]}>
                {props.hint ?? ""}
              </Text>
            </If>
          </View>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 8, flexShrink: 0 }}>
            <Button testID={props.testID + "-cancel"} label={props.cancelLabel ?? "取消"} variant="secondary" size="sm" onPress={() => props.onClose()} />
            <If when={props.actions != null}>
              {props.actions}
            </If>
          </View>
        </View>
      </View>
    </View>
  );
}

/** 带禁用说明的提交按钮：缺引擎命令或校验失败时置灰，hint 写明原因。 */
export function SubmitAction(props: { testID: string; label: string; disabled: boolean; hint?: string; variant?: "primary" | "danger"; onPress?: () => void }) {
  return (
    <Button testID={props.testID} label={props.label} variant={props.variant ?? "primary"} size="sm" disabled={props.disabled} hint={props.hint} onPress={props.onPress} />
  );
}

/** 正文内的一行说明文字。 */
export function BodyText(props: { testID?: string; children: string; tone?: "muted" | "danger" }) {
  return (
    <Text testID={props.testID} style={[{ }, textStyle("label", props.tone === "danger" ? "primary" : "muted-foreground")]}>
      {props.children}
    </Text>
  );
}
