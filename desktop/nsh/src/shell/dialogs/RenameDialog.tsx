// 重命名对话框：命名模板输入、占位符合法性校验与实时预览。
// 引擎有重命名命令时启用提交：派发 RenameFiles 后关闭，结果由任务板回写状态栏。
import { Text, signal, token, View } from "nsh";
import { focusRing, HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { BodyText, DialogFrame, SubmitAction } from "./DialogFrame";
import type { DialogSnapshot } from "./DialogHost";
import { DialogInput, FieldLabel, validateTemplate } from "./common";
import { closeDialog, hasCommand, runFileCommand } from "./api";
import { cardSurface } from "../style";

/** 探测在渲染时进行：只在对话框打开后派发，避免应用启动时产生多余派发。 */
function canRename(): boolean {
  return hasCommand("RenameFiles");
}

/** 可点击的命名模板占位符：点按追加到输入末尾。 */
export const RENAME_TOKENS: { token: string; label: string }[] = [
  { token: "{name}", label: "原名" },
  { token: "{date}", label: "日期" },
  { token: "{seq:3}", label: "序号" },
  { token: "{species}", label: "物种" },
  { token: "{camera}", label: "相机" },
];

/** 把占位符追加到模板末尾，必要时补下划线分隔。 */
export function appendToken(current: string, token: string): string {
  if (current.length === 0 || current.endsWith("_") || current.endsWith("-")) return current + token;
  return current + "_" + token;
}

/** 预览一行：把全部标准占位符替换成示例值。 */
export function previewName(template: string, seq: number): string {
  const pad = (value: number, width: number) => String(value).padStart(width, "0");
  return template
    .replace(/\{seq:(\d)\}/g, (_m, width: string) => pad(seq, Number(width)))
    .replace(/\{seq\}/g, String(seq))
    .replace(/\{name\}/g, "DSC000" + String(seq))
    .replace(/\{date\}/g, "20260501")
    .replace(/\{date_dash\}/g, "2026-05-01")
    .replace(/\{year\}/g, "2026")
    .replace(/\{month\}/g, "05")
    .replace(/\{day\}/g, "01")
    .replace(/\{time\}/g, "08300" + String(seq % 10))
    .replace(/\{species\}/g, "普通翠鸟")
    .replace(/\{camera\}/g, "ILCE-1");
}

export function RenameDialog(props: { snapshot: DialogSnapshot; onClose: () => void }) {
  const template = signal("{date}_{seq:3}");
  const validation = () => validateTemplate(template(), false);
  const useVisibleScope = () => props.snapshot.hasActiveFilter === true;
  const count = () => Math.max(0, useVisibleScope() ? props.snapshot.visible : props.snapshot.selected);
  const valid = () => validation().ok;
  const error = () => validation().error;
  const hint = () => {
    if (!valid()) return error();
    if (count() === 0) return useVisibleScope() ? "没有可重命名的筛选结果" : "请先选择要重命名的照片";
    return undefined;
  };
  const submit = () => {
    if (!valid() || count() === 0) return;
    const payload: Record<string, unknown> = { kind: "RenameFiles", template: template() };
    if (useVisibleScope()) payload.scope = "visible";
    if (runFileCommand(payload).ok) closeDialog();
  };
  return (
    <DialogFrame
      testID="rename-dialog"
      title="批量重命名"
      size="md"
      hint={hint()}
      onClose={() => props.onClose()}
      actions={<SubmitAction testID="rename-submit" label="开始重命名" disabled={!valid() || count() === 0 || !canRename()} hint={hint()} onPress={submit} />}
    >
      <View style={cardSurface({ padding: 10, gap: 8 })}>
        <FieldLabel label="命名模板" error={error()} testID="rename-template-error" />
        <DialogInput
          testID="rename-template"
          label="命名模板"
          value={template()}
          placeholder="{date}_{seq:3}"
          invalid={error() !== ""}
          autoFocus
          onChange={(value) => template.set(value)}
        />
        <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 6 }}>
          <Each of={RENAME_TOKENS} key={(item) => item.token}>
            {(item) => (
              <View
                testID={"rename-token-" + item().label}
                accessible
                role="button"
                accessibilityLabel={item().label}
                focusable
                onPress={() => template.set(appendToken(template(), item().token))}
                style={{
                  height: 26,
                  paddingHorizontal: 10,
                  alignItems: "center",
                  justifyContent: "center",
                  borderRadius: RADIUS.inner,
                  backgroundColor: token("background"),
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: token("border"),
                }}
                hoverStyle={{ backgroundColor: token("accent") }}
                activeStyle={{ backgroundColor: token("pitta-button-active") }}
                focusStyle={focusRing()}
              >
                <Text style={{ fontSize: TEXT.caption, fontWeight: "500", color: token("foreground") }}>{item().label}</Text>
              </View>
            )}
          </Each>
        </View>
        <BodyText testID="rename-count">{useVisibleScope() ? "当前筛选结果 " + String(count()) + " 张" : "已选 " + String(count()) + " 张"}</BodyText>
        <BodyText testID="rename-preview">{valid() ? previewName(template(), 1) + "  " + previewName(template(), 2) : ""}</BodyText>
      </View>
    </DialogFrame>
  );
}
