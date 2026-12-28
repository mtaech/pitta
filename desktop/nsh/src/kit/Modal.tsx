import { Text, token, View } from "nsh";
import type { JSX } from "nsh";
import {
  AlertDialog,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "nsh-longbridge";
import { floatingShadow, HAIRLINE, RADIUS, TEXT } from "./tokens";

export type ModalProps = {
  /** 是否显示（受控）。 */
  open: boolean;
  /** 标题（对话框无障碍名称）。 */
  title: string;
  /** 可选副标题/说明。 */
  description?: string;
  /** 内容区。 */
  children?: JSX.Element;
  /** 底部操作区（通常放取消与确认 Button）。 */
  actions?: JSX.Element;
  /** 宽度（默认 420，最大不超过窗口宽减 32）。 */
  width?: number;
  /** 点遮罩或按 Esc 关闭时调用。 */
  onClose?: () => void;
  /** 角色：dialog（默认）或 alertdialog（需确认的危险操作）。 */
  role?: "dialog" | "alertdialog";
  testID?: string;
};

/**
 * Modal 是居中模态弹窗：基于 nsh-longbridge Dialog / AlertDialog 系列组件。
 * 0.5px 边框、外圆角 8（RADIUS.outer），内层按钮/输入用 4 形成同心，无动画。
 */
export function Modal(props: ModalProps) {
  const panelStyle = () => ({
    width: props.width ?? 420,
    maxWidth: "92%" as const,
    padding: 16,
    gap: 12,
    borderRadius: RADIUS.outer,
    backgroundColor: token("popover"),
    borderWidth: HAIRLINE,
    borderStyle: "solid" as const,
    borderColor: token("border"),
    boxShadow: floatingShadow(),
  });
  return (
    <If
      when={props.role === "alertdialog"}
      else={
        <Dialog
          open={props.open}
          accessibilityLabel={props.title}
          onOpenChange={(e) => {
            if (!e.open) props.onClose?.();
          }}
        >
          <DialogContent
            showCloseButton={false}
            style={panelStyle()}
            overlayStyle={{ backgroundColor: token("pitta-overlay") }}
          >
            <View testID={props.testID} style={{ gap: 12 }}>
              <DialogHeader style={{ gap: 4 }}>
                <DialogTitle>
                  <Text style={{ fontSize: TEXT.body, fontWeight: "600", color: token("popover-foreground") }}>
                    {props.title}
                  </Text>
                </DialogTitle>
                <If when={props.description != null}>
                  <DialogDescription>
                    <Text style={{ fontSize: TEXT.label, color: token("muted-foreground") }}>
                      {props.description ?? ""}
                    </Text>
                  </DialogDescription>
                </If>
              </DialogHeader>
              <If when={props.children != null}>
                <View style={{ gap: 8 }}>{props.children}</View>
              </If>
              <If when={props.actions != null}>
                <DialogFooter style={{ flexDirection: "row", justifyContent: "flex-end", gap: 8, marginTop: 4 }}>
                  {props.actions}
                </DialogFooter>
              </If>
            </View>
          </DialogContent>
        </Dialog>
      }
    >
      <AlertDialog
        open={props.open}
        accessibilityLabel={props.title}
        onOpenChange={(e) => {
          if (!e.open) props.onClose?.();
        }}
      >
        <AlertDialogContent
          style={panelStyle()}
          overlayStyle={{ backgroundColor: token("pitta-overlay") }}
        >
          <View testID={props.testID} style={{ gap: 12 }}>
            <AlertDialogHeader style={{ gap: 4 }}>
              <AlertDialogTitle>
                <Text style={{ fontSize: TEXT.body, fontWeight: "600", color: token("popover-foreground") }}>
                  {props.title}
                </Text>
              </AlertDialogTitle>
              <If when={props.description != null}>
                <AlertDialogDescription>
                  <Text style={{ fontSize: TEXT.label, color: token("muted-foreground") }}>
                    {props.description ?? ""}
                  </Text>
                </AlertDialogDescription>
              </If>
            </AlertDialogHeader>
            <If when={props.children != null}>
              <View style={{ gap: 8 }}>{props.children}</View>
            </If>
            <If when={props.actions != null}>
              <AlertDialogFooter style={{ flexDirection: "row", justifyContent: "flex-end", gap: 8, marginTop: 4 }}>
                {props.actions}
              </AlertDialogFooter>
            </If>
          </View>
        </AlertDialogContent>
      </AlertDialog>
    </If>
  );
}
