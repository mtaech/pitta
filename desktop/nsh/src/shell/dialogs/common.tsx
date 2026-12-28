// 共享表单控件与校验：基于 nsh-longbridge Input、Label、ToggleGroup。
// 颜色只用主题 token；边框 0.5px；字号 13 / 12。
import { Text, token, View } from "nsh";
import { Input, Label, ToggleGroup, ToggleGroupItem } from "nsh-longbridge";
import { HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { baseNameOf, isDestSameOrInside, normalizePathForCompare } from "../pathUtils";
import { textStyle } from "../style";

export { baseNameOf, isDestSameOrInside, normalizePathForCompare };

/** 对话框内单行输入框：基于 nsh-longbridge Input，0.5px 边框，聚焦环，无搜索图标。 */
export function DialogInput(props: {
  testID: string;
  value: string;
  placeholder?: string;
  label: string;
  invalid?: boolean;
  autoFocus?: boolean;
  onChange: (value: string) => void;
}) {
  return (
    <View
      testID={props.testID + "-box"}
      style={{
        flexDirection: "row",
        alignItems: "center",
        height: 32,
        paddingHorizontal: 8,
        borderRadius: RADIUS.inner,
        backgroundColor: token("pitta-button"),
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: props.invalid ? token("destructive") : token("pitta-input"),
      }}
      focusWithinStyle={{ borderColor: token("ring") }}
    >
      <Input
        testID={props.testID}
        inputTestID={props.testID + "-native"}
        variant="unstyled"
        value={props.value}
        placeholder={props.placeholder}
        accessibilityLabel={props.label}
        invalid={props.invalid}
        autoFocus={props.autoFocus}
        autoCapitalize="none"
        autoCorrect={false}
        onChange={(e) => props.onChange(e.value)}
        style={{
          flex: 1,
          minWidth: 0,
          height: 30,
        }}
        inputStyle={{
          fontSize: TEXT.label,
          color: token("foreground"),
          placeholderColor: token("muted-foreground"),
        }}
      />
    </View>
  );
}

/** 字段标题与校验错误提示。 */
export function FieldLabel(props: { label: string; error?: string; testID?: string }) {
  return (
    <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
      <Label>
        <Text style={textStyle("label", "foreground", "500")}>{props.label}</Text>
      </Label>
      <If when={props.error != null && props.error !== ""}>
        <Text testID={props.testID} style={textStyle("caption", "primary", "500")}>
          {props.error ?? ""}
        </Text>
      </If>
    </View>
  );
}

/** 单选项芯片组：基于 nsh-longbridge ToggleGroup (role="radiogroup")。 */
export function OptionChips<T extends string>(props: {
  testID: string;
  value: T;
  options: { value: T; label: string }[];
  onChange: (value: T) => void;
  ariaLabel: string;
}) {
  return (
    <View testID={props.testID} role="group" accessibilityLabel={props.ariaLabel} style={{ flexShrink: 1, minWidth: 0 }}>
      <ToggleGroup
        role="radiogroup"
        size="xs"
        spacing={1.5}
        accessibilityLabel={props.ariaLabel}
        value={[props.value]}
        onChange={(e) => {
          const next = e.value[0];
          if (next != null && next !== props.value) props.onChange(next as T);
        }}
        style={{ flexWrap: "wrap", gap: 6 }}
      >
        <Each of={props.options} key={(option) => option.value}>
          {(option) => {
            const selected = () => option().value === props.value;
            return (
              <ToggleGroupItem
                testID={props.testID + "-" + option().value}
                value={option().value}
                accessibilityLabel={option().label}
                style={{
                  height: 26,
                  paddingHorizontal: 10,
                  borderRadius: RADIUS.inner,
                  backgroundColor: selected() ? token("selection") : token("pitta-button"),
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: selected() ? token("primary") : token("border"),
                }}
                labelStyle={{
                  fontSize: TEXT.caption,
                  fontWeight: selected() ? "600" : "400",
                  color: selected() ? token("primary") : token("foreground"),
                }}
              >
                {option().label}
              </ToggleGroupItem>
            );
          }}
        </Each>
      </ToggleGroup>
    </View>
  );
}

/** 缺命令时的提示文案：提交按钮置灰时底栏 hint 写明缺哪条命令。 */
export function missingCommandHint(command: string): string {
  return "缺少引擎命令 " + command;
}

/** 校验结果：ok 为 true 时 error 为空。 */
export type Validation = { ok: boolean; error: string };

export const OK: Validation = { ok: true, error: "" };

export function fail(error: string): Validation {
  return { ok: false, error };
}

/** 命名模板校验（与 photo-engine::template::validate_import_template 同口径：占位符合法且花括号闭合）。 */
export function validateTemplate(template: string, allowEmpty: boolean): Validation {
  const trimmed = template.trim();
  if (trimmed.length === 0) return allowEmpty ? OK : fail("命名模板不能为空");
  const valid = new Set(["name", "seq", "date", "date_dash", "year", "month", "day", "time", "camera", "species"]);
  let rest = trimmed;
  while (true) {
    const open = rest.indexOf("{");
    if (open < 0) break;
    if (rest.slice(0, open).indexOf("}") >= 0) return fail("命名模板包含多余的右花括号");
    const after = rest.slice(open + 1);
    const close = after.indexOf("}");
    if (close < 0) return fail("命名模板包含未闭合的花括号");
    const key = after.slice(0, close);
    const seqWidth = /^seq:[1-8]$/.test(key);
    if (!valid.has(key) && !seqWidth) return fail("不支持的占位符 {" + key + "}");
    rest = after.slice(close + 1);
  }
  if (rest.indexOf("}") >= 0) return fail("命名模板包含多余的右花括号");
  return OK;
}

/** 文件名非法字符：/ \\ : * ? " < > | 与控制字符。 */
const INVALID_NAME = /[\\/:*?"<>|\u0000-\u001f]/;
/** Windows 保留设备名（含带扩展名形式如 CON.jpg）。 */
const WINDOWS_RESERVED_NAME = /^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)/i;

export function validateFileName(name: string): Validation {
  const trimmed = name.trim();
  if (trimmed.length === 0) return fail("文件名不能为空");
  if (trimmed === "." || trimmed === "..") return fail("文件名不能是 . 或 ..");
  if (INVALID_NAME.test(trimmed)) return fail("文件名不能包含 / \\ : * ? \" < > |");
  if (WINDOWS_RESERVED_NAME.test(trimmed)) return fail("文件名不能使用系统保留名称");
  if (trimmed.endsWith(".") || trimmed.endsWith(" ")) return fail("文件名不能以点或空格结尾");
  return OK;
}

export function validatePath(path: string): Validation {
  const trimmed = path.trim();
  if (trimmed.length === 0) return fail("请选择目标目录");
  return OK;
}

/** 校验目标目录非空且不与源目录相同/位于源目录内部。 */
export function validateDestinationAgainstSource(destDir: string, sourceDir: string | null | undefined): Validation {
  const trimmed = destDir.trim();
  if (trimmed.length === 0) return fail("请选择目标文件夹");
  if (isDestSameOrInside(sourceDir, trimmed)) {
    return fail("目标目录不能与当前目录相同或位于当前目录内部");
  }
  return OK;
}

/** 校验失败时显示在字段下方的错误行。 */
export function ValidationMessage(props: { testID: string; error: string }) {
  return (
    <If when={props.error !== ""}>
      <Text testID={props.testID} style={textStyle("caption", "primary")}>
        {props.error}
      </Text>
    </If>
  );
}
