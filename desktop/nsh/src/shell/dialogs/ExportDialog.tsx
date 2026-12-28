// 导出对话框：目标目录（带文件夹选择）、格式与质量、尺寸、命名模板、实时文件名预览与范围。
// 引擎有 ExportFolder 命令时启用提交并派发后台导出任务；缺失时按钮置灰并提示缺命令。
import { signal, Text, token, View } from "nsh";
import { Badge, Button, Icon } from "../../kit";
import { HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { BodyText, DialogFrame, SubmitAction } from "./DialogFrame";
import type { DialogSnapshot } from "./DialogHost";
import { DialogInput, FieldLabel, missingCommandHint, OptionChips, validateFileName, validatePath, validateTemplate, type Validation } from "./common";
import { closeDialog, dispatchState, hasCommand, readShellState, runFileCommandCompat } from "./api";
import { pickFolderDialog } from "../folderPicker";
import { cardSurface, textStyle } from "../style";

type ExportPresetItem = {
  name: string;
  format: FormatChoice;
  quality: number;
  longEdge: number | null;
  template: string;
};

function readExportShellExtras(): {
  presets: ExportPresetItem[];
  hasDenoiserPlugin: boolean;
  hasUpscalerPlugin: boolean;
  defaultExportDir: string;
} {
  const shell = readShellState();
  if (!shell) return { presets: [], hasDenoiserPlugin: false, hasUpscalerPlugin: false, defaultExportDir: "" };
  const rawTopDir = typeof shell.exportDir === "string" ? shell.exportDir.trim() : "";
  const settingsObj = shell.settings != null && typeof shell.settings === "object" ? (shell.settings as Record<string, unknown>) : null;
  const rawSettingsDir = settingsObj && typeof settingsObj.exportDir === "string" ? settingsObj.exportDir.trim() : "";
  const defaultExportDir = rawTopDir || rawSettingsDir;
  const presets: ExportPresetItem[] = [];
  if (Array.isArray(shell.exportPresets)) {
    for (const raw of shell.exportPresets) {
      if (raw == null || typeof raw !== "object") continue;
      const o = raw as Record<string, unknown>;
      const name = typeof o.name === "string" ? o.name.trim() : "";
      if (!name) continue;
      const f = typeof o.format === "string" ? o.format.toLowerCase() : "jpeg";
      const format: FormatChoice = f === "png" || f === "tiff" || f === "original" ? f : "jpeg";
      const quality = typeof o.quality === "number" && Number.isFinite(o.quality) ? Math.max(1, Math.min(100, Math.round(o.quality))) : 90;
      const leRaw = typeof o.longEdge === "number" ? o.longEdge : typeof o.long_edge === "number" ? o.long_edge : null;
      const longEdge = leRaw != null && Number.isFinite(leRaw) && leRaw > 0 ? Math.round(leRaw) : null;
      const template = typeof o.template === "string" && o.template.trim().length > 0 ? o.template : "{name}";
      presets.push({ name, format, quality, longEdge, template });
    }
  }
  return {
    presets,
    hasDenoiserPlugin: shell.hasDenoiserPlugin === true,
    hasUpscalerPlugin: shell.hasUpscalerPlugin === true,
    defaultExportDir,
  };
}

/** 导出提交缺失的引擎命令说明。 */
export const EXPORT_MISSING_COMMAND = missingCommandHint("ExportFolder");

type FormatChoice = "jpeg" | "png" | "tiff" | "original";
type ScopeChoice = "selected" | "filtered" | "all";

const FORMAT_OPTIONS: { value: FormatChoice; label: string }[] = [
  { value: "jpeg", label: "JPEG" },
  { value: "png", label: "PNG" },
  { value: "tiff", label: "TIFF" },
  { value: "original", label: "原格式" },
];

const FORMAT_EXT: Record<FormatChoice, string> = {
  jpeg: ".jpg",
  png: ".png",
  tiff: ".tif",
  original: ".raw",
};

const SCOPE_OPTIONS: { value: ScopeChoice; label: string }[] = [
  { value: "selected", label: "选中的照片" },
  { value: "filtered", label: "当前筛选结果" },
  { value: "all", label: "全部照片" },
];

/** 实时导出文件名预览：替换全部标准占位符并附加目标格式后缀。 */
export function previewExportName(template: string, format: FormatChoice, seq: number = 1): string {
  const pad = (value: number, width: number) => String(value).padStart(width, "0");
  const base = (template.trim() || "{name}")
    .replace(/\{seq:(\d)\}/g, (_m, width: string) => pad(seq, Number(width)))
    .replace(/\{seq\}/g, String(seq))
    .replace(/\{name\}/g, "DSC0001")
    .replace(/\{date\}/g, "20260501")
    .replace(/\{date_dash\}/g, "2026-05-01")
    .replace(/\{year\}/g, "2026")
    .replace(/\{month\}/g, "05")
    .replace(/\{day\}/g, "01")
    .replace(/\{time\}/g, "083000")
    .replace(/\{species\}/g, "普通翠鸟")
    .replace(/\{camera\}/g, "ILCE-1");
  return base + FORMAT_EXT[format];
}

/** 解析质量百分比：1 到 100 的整数。 */
export function parseQuality(text: string): number | null {
  const trimmed = text.trim();
  if (!/^\d{1,3}$/.test(trimmed)) return null;
  const value = Number(trimmed);
  return value >= 1 && value <= 100 ? value : null;
}

/** 解析长边像素：空串表示保持原尺寸，否则 64 到 16384 的整数。 */
export function parseLongEdge(text: string): number | null | "invalid" {
  const trimmed = text.trim();
  if (trimmed.length === 0) return null;
  if (!/^\d{1,5}$/.test(trimmed)) return "invalid";
  const value = Number(trimmed);
  return value >= 64 && value <= 16384 ? value : "invalid";
}

/** 将合法占位符替换为示例字符，避免 {seq:N} 中的冒号被文件名规则误拒。 */
function sanitizeTemplatePlaceholders(template: string): string {
  return template.replace(/\{[a-zA-Z0-9_:]+\}/g, "0");
}

/** 校验导出表单：目标目录、质量、长边与命名模板。 */
export function validateExport(dest: string, qualityText: string, longEdgeText: string, template: string): Validation {
  const path = validatePath(dest);
  if (!path.ok) return path;
  if (parseQuality(qualityText) == null) return { ok: false, error: "质量需为 1 到 100 的整数" };
  if (parseLongEdge(longEdgeText) === "invalid") return { ok: false, error: "长边需为 64 到 16384 的整数" };
  const templateResult = validateTemplate(template, true);
  if (!templateResult.ok) return templateResult;
  return validateFileName(sanitizeTemplatePlaceholders(template));
}

/** 导出范围对应的照片数。 */
export function exportScopeCount(scope: ScopeChoice, snapshot: DialogSnapshot): number {
  if (scope === "selected") return snapshot.selected;
  if (scope === "filtered") return snapshot.visible;
  return snapshot.total;
}

/** 构造 ExportFolder 命令载荷：隐私保护默认均开启（缺省即 true），显式关闭时透传 false。 */
export function buildExportFolderPayload(opts: {
  dest: string;
  scope: ScopeChoice;
  format: FormatChoice;
  quality: number;
  longEdge: number | null;
  template: string;
  stripMetadata: boolean;
  fuzzSensitiveGps: boolean;
  aiDenoise?: boolean;
  aiUpscale?: boolean;
}): Record<string, unknown> {
  const payload: Record<string, unknown> = {
    kind: "ExportFolder",
    dest: opts.dest.trim(),
    scope: opts.scope,
    format: opts.format,
    quality: opts.quality,
    longEdge: opts.longEdge,
    template: opts.template,
  };
  if (!opts.stripMetadata) payload.stripMetadata = false;
  if (!opts.fuzzSensitiveGps) payload.fuzzSensitiveGps = false;
  if (opts.aiDenoise) payload.aiDenoise = true;
  if (opts.aiUpscale) payload.aiUpscale = true;
  return payload;
}

/** 紧凑复选开关芯片（0.5px 边框、无障碍 checked 态）。 */
function CompactPrivacyChip(props: {
  testID: string;
  label: string;
  checked: boolean;
  onChange: (next: boolean) => void;
}) {
  return (
    <View
      testID={props.testID}
      accessible
      role="checkbox"
      accessibilityLabel={props.label}
      accessibilityState={{ checked: props.checked }}
      focusable
      onPress={() => props.onChange(!props.checked)}
      style={{
        height: 26,
        paddingHorizontal: 8,
        borderRadius: RADIUS.inner,
        flexDirection: "row",
        alignItems: "center",
        gap: 6,
        backgroundColor: props.checked ? token("selection") : token("pitta-button"),
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: props.checked ? token("primary") : token("border"),
      }}
      hoverStyle={{ backgroundColor: props.checked ? token("selection") : token("accent") }}
    >
      <View
        style={{
          width: 14,
          height: 14,
          borderRadius: 3,
          alignItems: "center",
          justifyContent: "center",
          backgroundColor: props.checked ? token("primary") : "transparent",
          borderWidth: props.checked ? 0 : HAIRLINE,
          borderStyle: "solid",
          borderColor: token("pitta-input"),
        }}
      >
        <If when={props.checked}>
          <Icon name="check" size={10} color={token("primary-foreground")} />
        </If>
      </View>
      <Text
        style={{
          fontSize: TEXT.caption,
          fontWeight: props.checked ? "600" : "400",
          color: props.checked ? token("primary") : token("foreground"),
        }}
      >
        {props.label}
      </Text>
    </View>
  );
}

export function ExportDialog(props: { snapshot: DialogSnapshot; destDir: string | null; onClose: () => void }) {
  const initialExtras = readExportShellExtras();
  const dest = signal(props.destDir ?? initialExtras.defaultExportDir);
  const format = signal<FormatChoice>("jpeg");
  const quality = signal("90");
  const longEdge = signal("");
  const template = signal("{name}");
  const scope = signal<ScopeChoice>("selected");
  const stripMetadata = signal(true);
  const fuzzSensitiveGps = signal(true);
  const aiDenoise = signal(false);
  const aiUpscale = signal(false);
  const presetName = signal("");
  const presets = signal<ExportPresetItem[]>(initialExtras.presets);
  const hasDenoiserPlugin = initialExtras.hasDenoiserPlugin;
  const hasUpscalerPlugin = initialExtras.hasUpscalerPlugin;
  const message = signal("");
  const missing = EXPORT_MISSING_COMMAND;
  const canExport = hasCommand("ExportFolder");

  const refreshPresets = () => {
    presets.set(readExportShellExtras().presets);
  };
  const applyPreset = (p: ExportPresetItem) => {
    format.set(p.format);
    quality.set(String(p.quality));
    longEdge.set(p.longEdge != null ? String(p.longEdge) : "");
    template.set(p.template);
    message.set("已应用 " + p.name);
  };
  const savePreset = () => {
    const name = presetName().trim();
    if (!name) return;
    const parsedLongEdge = parseLongEdge(longEdge());
    dispatchState({
      kind: "SaveExportPreset",
      name,
      format: format(),
      quality: parseQuality(quality()) ?? 90,
      longEdge: typeof parsedLongEdge === "number" ? parsedLongEdge : null,
      template: template(),
    });
    presetName.set("");
    refreshPresets();
    message.set("已保存预设");
  };
  const deletePreset = (name: string) => {
    dispatchState({ kind: "DeleteExportPreset", name });
    refreshPresets();
  };

  const destError = () => (dest().trim().length === 0 ? "" : validatePath(dest()).error);
  const qualityError = () => (parseQuality(quality()) == null ? "质量需为 1 到 100 的整数" : "");
  const longEdgeError = () => (parseLongEdge(longEdge()) === "invalid" ? "长边需为 64 到 16384 的整数" : "");
  const templateError = () => {
    const t = validateTemplate(template(), true);
    if (!t.ok) return t.error;
    return validateFileName(sanitizeTemplatePlaceholders(template())).error;
  };
  const valid = () => validateExport(dest(), quality(), longEdge(), template()).ok;
  const hint = () => {
    if (message() !== "") return message();
    const result = validateExport(dest(), quality(), longEdge(), template());
    if (!result.ok) return result.error;
    return canExport ? undefined : missing;
  };

  const pickDest = async () => {
    try {
      const folder = await pickFolderDialog({ title: "选择导出目录", initialDir: dest().trim() || undefined });
      if (folder != null) {
        dest.set(folder);
        message.set("");
      }
    } catch {
      message.set("无法选择目标目录");
    }
  };

  const submit = () => {
    if (!canExport || !valid()) return;
    const parsedLongEdge = parseLongEdge(longEdge());
    const payload = buildExportFolderPayload({
      dest: dest(),
      scope: scope(),
      format: format(),
      quality: parseQuality(quality()) ?? 90,
      longEdge: typeof parsedLongEdge === "number" ? parsedLongEdge : null,
      template: template(),
      stripMetadata: stripMetadata(),
      fuzzSensitiveGps: fuzzSensitiveGps(),
      aiDenoise: hasDenoiserPlugin && aiDenoise(),
      aiUpscale: hasUpscalerPlugin && aiUpscale(),
    });
    runFileCommandCompat(payload, (result) => {
      if (result.ok) {
        closeDialog();
      } else {
        message.set(result.error ?? "导出未启动");
      }
    });
  };

  return (
    <DialogFrame
      testID="export-dialog"
      title="导出"
      size="md"
      hint={hint()}
      onClose={() => props.onClose()}
      actions={<SubmitAction testID="export-submit" label="导出" disabled={!canExport || !valid()} hint={hint()} onPress={submit} />}
    >
      <View style={cardSurface({ padding: 10, gap: 8 })}>
        <FieldLabel label="目标目录" error={destError()} testID="export-dest-error" />
        <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
          <View style={{ flex: 1, minWidth: 0 }}>
            <DialogInput
              testID="export-dest"
              label="目标目录"
              value={dest()}
              placeholder="选择或输入输出目录"
              invalid={destError() !== ""}
              autoFocus
              onChange={(value) => {
                dest.set(value);
                message.set("");
              }}
            />
          </View>
          <Button testID="export-dest-pick" label="选择" variant="secondary" size="sm" onPress={() => { pickDest().catch(() => {}); }} />
        </View>
        <FieldLabel label="导出范围" />
        <OptionChips
          testID="export-scope"
          value={scope()}
          options={SCOPE_OPTIONS}
          ariaLabel="导出范围"
          onChange={(value) => {
            scope.set(value);
            message.set("");
          }}
        />
        <BodyText testID="export-count">{"将导出 " + String(exportScopeCount(scope(), props.snapshot)) + " 张"}</BodyText>
      </View>
      <View style={cardSurface({ padding: 10, gap: 8 })}>
        <FieldLabel label="格式" />
        <OptionChips
          testID="export-format"
          value={format()}
          options={FORMAT_OPTIONS}
          ariaLabel="导出格式"
          onChange={(value) => {
            format.set(value);
            message.set("");
          }}
        />
        <FieldLabel label="质量" error={qualityError()} testID="export-quality-error" />
        <DialogInput
          testID="export-quality"
          label="质量"
          value={quality()}
          placeholder="1 到 100"
          invalid={qualityError() !== ""}
          onChange={(value) => {
            quality.set(value);
            message.set("");
          }}
        />
        <FieldLabel label="长边像素" error={longEdgeError()} testID="export-long-edge-error" />
        <DialogInput
          testID="export-long-edge"
          label="长边像素"
          value={longEdge()}
          placeholder="留空保持原尺寸"
          invalid={longEdgeError() !== ""}
          onChange={(value) => {
            longEdge.set(value);
            message.set("");
          }}
        />
      </View>
      <View testID="export-presets" style={cardSurface({ padding: 10, gap: 6 })}>
        <FieldLabel label="导出预设" />
        <If when={presets().length > 0}>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
            <Each of={presets()} key={(p) => p.name}>
              {(p) => (
                <View
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    gap: 2,
                    borderRadius: RADIUS.inner,
                    borderWidth: HAIRLINE,
                    borderStyle: "solid",
                    borderColor: token("border"),
                    backgroundColor: token("background"),
                    paddingLeft: 6,
                    paddingRight: 2,
                    height: 24,
                  }}
                >
                  <View
                    testID={"export-preset-apply-" + p().name}
                    accessible
                    role="button"
                    accessibilityLabel={"应用预设 " + p().name}
                    onPress={() => applyPreset(p())}
                    style={{ justifyContent: "center" }}
                  >
                    <Text style={textStyle("caption", "foreground")}>{p().name}</Text>
                  </View>
                  <View
                    testID={"export-preset-delete-" + p().name}
                    accessible
                    role="button"
                    accessibilityLabel={"删除预设 " + p().name}
                    onPress={() => deletePreset(p().name)}
                    style={{ width: 18, height: 18, alignItems: "center", justifyContent: "center" }}
                  >
                    <Text style={textStyle("caption", "muted-foreground")}>{"×"}</Text>
                  </View>
                </View>
              )}
            </Each>
          </View>
        </If>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
          <View style={{ flex: 1, minWidth: 0 }}>
            <DialogInput
              testID="export-preset-name"
              label="预设名"
              value={presetName()}
              placeholder="预设名称"
              onChange={(v) => presetName.set(v)}
            />
          </View>
          <Button testID="export-preset-save" label="保存预设" variant="secondary" size="sm" disabled={presetName().trim().length === 0} onPress={savePreset} />
        </View>
      </View>
      <If when={hasDenoiserPlugin || hasUpscalerPlugin}>
        <View testID="export-ai-enhance" style={cardSurface({ padding: 10, gap: 6 })}>
          <FieldLabel label="AI 增强" />
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 6 }}>
            <If when={hasDenoiserPlugin}>
              <Button
                testID="export-ai-denoise"
                label={aiDenoise() ? "AI 降噪：开" : "AI 降噪：关"}
                variant={aiDenoise() ? "primary" : "secondary"}
                size="sm"
                onPress={() => aiDenoise.set(!aiDenoise())}
              />
            </If>
            <If when={hasUpscalerPlugin}>
              <Button
                testID="export-ai-upscale"
                label={aiUpscale() ? "AI 超分：开" : "AI 超分：关"}
                variant={aiUpscale() ? "primary" : "secondary"}
                size="sm"
                onPress={() => aiUpscale.set(!aiUpscale())}
              />
            </If>
            <Badge label="插件" tone="neutral" />
          </View>
        </View>
      </If>
      <View testID="export-privacy" style={cardSurface({ padding: 10, gap: 6 })}>
        <FieldLabel label="隐私保护" />
        <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 6 }}>
          <CompactPrivacyChip
            testID="export-strip-metadata"
            label="抹除位置与设备元数据"
            checked={stripMetadata()}
            onChange={(next) => {
              stripMetadata.set(next);
              message.set("");
            }}
          />
          <CompactPrivacyChip
            testID="export-fuzz-sensitive-gps"
            label="保护物种位置模糊"
            checked={fuzzSensitiveGps()}
            onChange={(next) => {
              fuzzSensitiveGps.set(next);
              message.set("");
            }}
          />
        </View>
      </View>
      <View style={cardSurface({ padding: 10, gap: 8 })}>
        <FieldLabel label="命名模板" error={templateError()} testID="export-template-error" />
        <DialogInput
          testID="export-template"
          label="命名模板"
          value={template()}
          placeholder="{name}"
          invalid={templateError() !== ""}
          onChange={(value) => {
            template.set(value);
            message.set("");
          }}
        />
        <BodyText testID="export-preview">
          {templateError() === "" ? "预览：" + previewExportName(template(), format(), 1) : ""}
        </BodyText>
      </View>
    </DialogFrame>
  );
}
