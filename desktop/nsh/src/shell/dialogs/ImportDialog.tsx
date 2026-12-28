// 导入对话框：自适应 SD 卡下卡与本地硬盘图片原地入库/归拢、零写卡缩略图懒加载、
// RAW+JPG 折叠、日期与未导入分桶挑片、实时空间与路径预演及入库后自动打开/自动识鸟闭环。
import { cleanup, effect, Image, Scroll, signal, Text, token, View } from "nsh";
import { ToggleGroup, ToggleGroupItem } from "nsh-longbridge";
import { StateApi, TaskApi } from "pitta-native";
import { Separator } from "nsh-longbridge";
import { Badge, Button, Icon } from "../../kit";
import { cardShadow, HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { textStyle } from "../style";
import {
  clearImportGridSelection,
  closeImportGridPreview,
  invertImportGridSelection,
  openImportGridPreview,
  patchImportGridThumbs,
  selectAllImportGrid,
  setImportGridItems,
  setImportVisiblePathsFilter,
  shellUi,
  toggleImportGridPreview,
  toggleImportGridSelectionAt,
  type ImportGridItem,
} from "../state";
import { BodyText, DialogFrame, SubmitAction } from "./DialogFrame";
import { DialogInput, FieldLabel, missingCommandHint, OptionChips, ValidationMessage, validateTemplate, type Validation } from "./common";
import {
  canOpenDirectory,
  closeDialog,
  currentDirectory,
  dispatchState,
  hasCommand,
  openDirectoryCompat,
  readImportConfig,
  readShellState,
  requestImportPlan,
  requestImportThumbs,
  runFileCommandCompat,
  type ImportConfigSnapshot,
  type ImportModeChoice,
  type ImportPlanSnapshot,
  type ImportSubdirChoice,
} from "./api";
import { pickFolderDialog } from "../folderPicker";
import { baseNameOf, isDestSameOrInside, pathsEqual, pickedFolderPath, stripExtendedWindowsPrefix } from "../pathUtils";

type ImportFormatFilter = "all" | "jpeg" | "raw" | "video";

const IMPORT_RAW_EXTS = new Set(["rw2", "arw", "cr2", "cr3", "crw", "nef", "nrw", "dng", "raf", "orf", "pef", "srw", "rwl"]);
const IMPORT_JPEG_EXTS = new Set(["jpg", "jpeg"]);
const IMPORT_VIDEO_EXTS = new Set(["mp4", "mov", "mkv", "avi", "m4v", "webm", "mts"]);

const THUMB_BATCH_SIZE = 12;
const THUMB_AUTO_CAP = 96;

function isThenable(v: unknown): v is PromiseLike<unknown> {
  return v != null && (typeof v === "object" || typeof v === "function") && typeof (v as { then?: unknown }).then === "function";
}

function classifyImportItem(item: ImportGridItem): "jpeg" | "raw" | "video" | "other" {
  if (item.isVideo) return "video";
  const fmt = typeof item.format === "string" ? item.format.trim().toLowerCase() : "";
  if (fmt.length > 0) {
    if (IMPORT_VIDEO_EXTS.has(fmt) || fmt === "video") return "video";
    if (IMPORT_RAW_EXTS.has(fmt) || fmt === "raw") return "raw";
    if (IMPORT_JPEG_EXTS.has(fmt)) return "jpeg";
  }
  const name = item.name || item.path;
  const dot = name.lastIndexOf(".");
  if (dot >= 0 && dot < name.length - 1) {
    const ext = name.slice(dot + 1).toLowerCase();
    if (IMPORT_VIDEO_EXTS.has(ext)) return "video";
    if (IMPORT_RAW_EXTS.has(ext)) return "raw";
    if (IMPORT_JPEG_EXTS.has(ext)) return "jpeg";
  }
  return "other";
}

function hasRawComponent(item: ImportGridItem): boolean {
  if (item.pairedRawPath != null && item.pairedRawPath.length > 0) return true;
  return classifyImportItem(item) === "raw";
}

function joinDcimPath(drivePath: string): string {
  const sep = drivePath.includes("\\") ? "\\" : "/";
  const trimmed = drivePath.replace(/[\\/]+$/, "");
  return trimmed + sep + "DCIM";
}

function extractDateBucketFromTaken(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const m = /^(\d{4})[-:](\d{2})[-:](\d{2})/.exec(raw.trim());
  if (!m) return null;
  return m[1] + "-" + m[2] + "-" + m[3];
}

function formatBytesShort(bytes: number | null | undefined): string {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes < 0) return "-";
  if (bytes === 0) return "0 B";
  if (bytes < 1024) return String(Math.floor(bytes)) + " B";
  const kb = bytes / 1024;
  if (kb < 1024) return kb.toFixed(1) + " KB";
  const mb = kb / 1024;
  if (mb < 1024) return mb.toFixed(1) + " MB";
  const gb = mb / 1024;
  return gb.toFixed(gb >= 100 ? 1 : 2) + " GB";
}

type ImportDirEntry = { name: string; path: string };
type ImportDriveEntry = {
  path: string;
  label: string;
  isReadOnly: boolean;
  dcimPath: string | null;
  volumeId?: string;
};
type ImportSourceTreeData = {
  removableDrives: ImportDriveEntry[];
  favorites: ImportDirEntry[];
  currentDir: string | null;
  recents: ImportDirEntry[];
};

export type ImportDateBucketEntry = {
  date: string;
  count: number;
  newCount: number;
};

type ImportScanMeta = {
  isRemovable: boolean;
  isReadOnly: boolean;
  dcimPath: string | null;
  totalBytes: number | null;
};

type ParsedScanPayload = {
  items: ImportGridItem[];
  dateBuckets: ImportDateBucketEntry[];
  meta: ImportScanMeta;
};

function parseSourceTreeObject(raw: unknown): ImportSourceTreeData {
  const empty: ImportSourceTreeData = { removableDrives: [], favorites: [], currentDir: null, recents: [] };
  if (raw == null || typeof raw !== "object" || isThenable(raw)) return empty;
  const o = raw as Record<string, unknown>;
  const toDirs = (v: unknown): ImportDirEntry[] => {
    if (!Array.isArray(v)) return [];
    const out: ImportDirEntry[] = [];
    for (const row of v) {
      if (row == null || typeof row !== "object") continue;
      const r = row as { name?: unknown; path?: unknown };
      if (typeof r.path !== "string" || r.path.length === 0) continue;
      out.push({ name: typeof r.name === "string" && r.name.length > 0 ? r.name : baseNameOf(r.path) || r.path, path: r.path });
    }
    return out;
  };
  const removableDrives: ImportDriveEntry[] = [];
  if (Array.isArray(o.removableDrives)) {
    for (const row of o.removableDrives) {
      if (row == null || typeof row !== "object") continue;
      const d = row as { path?: unknown; label?: unknown; isReadOnly?: unknown; dcimPath?: unknown; volumeId?: unknown };
      if (typeof d.path !== "string" || d.path.length === 0) continue;
      removableDrives.push({
        path: d.path,
        label: typeof d.label === "string" && d.label.length > 0 ? d.label : d.path,
        isReadOnly: d.isReadOnly === true,
        dcimPath: typeof d.dcimPath === "string" && d.dcimPath.trim().length > 0 ? d.dcimPath.trim() : null,
        volumeId: typeof d.volumeId === "string" && d.volumeId.length > 0 ? d.volumeId : undefined,
      });
    }
  }
  return {
    removableDrives,
    favorites: toDirs(o.favorites),
    currentDir: typeof o.currentDir === "string" && o.currentDir.length > 0 ? o.currentDir : null,
    recents: toDirs(o.recents).slice(0, 6),
  };
}

function readImportSourceTree(onAsync?: (tree: ImportSourceTreeData) => void): ImportSourceTreeData {
  const empty: ImportSourceTreeData = { removableDrives: [], favorites: [], currentDir: null, recents: [] };
  try {
    const api = StateApi as unknown as { directories?: () => unknown };
    if (typeof api.directories !== "function") return empty;
    const raw = api.directories();
    if (isThenable(raw)) {
      if (onAsync) {
        Promise.resolve(raw).then(
          (resolved) => onAsync(parseSourceTreeObject(resolved)),
          () => {},
        );
      }
      return empty;
    }
    return parseSourceTreeObject(raw);
  } catch {
    return empty;
  }
}

function findMatchingDrive(drives: readonly ImportDriveEntry[], targetPath: string): ImportDriveEntry | null {
  const trimmed = targetPath.trim();
  if (trimmed.length === 0) return null;
  for (const d of drives) {
    if (isDestSameOrInside(d.path, trimmed)) return d;
    if (d.dcimPath != null && isDestSameOrInside(d.dcimPath, trimmed)) return d;
  }
  return null;
}

function resolveDriveRootToDcim(drives: readonly ImportDriveEntry[], targetPath: string): string {
  const trimmed = targetPath.trim();
  if (trimmed.length === 0) return "";
  for (const d of drives) {
    if (d.dcimPath != null && pathsEqual(d.path, trimmed)) {
      return d.dcimPath;
    }
  }
  return trimmed;
}

function readExistingFilenamesInCurrentDir(): Set<string> {
  const names = new Set<string>();
  try {
    const raw = StateApi.items(0, 200) as { items?: unknown } | null | undefined;
    if (raw != null && Array.isArray(raw.items)) {
      for (const row of raw.items) {
        if (row != null && typeof row === "object") {
          const n = (row as { name?: unknown }).name;
          if (typeof n === "string" && n.length > 0) names.add(n.toLowerCase());
        }
      }
    }
  } catch {
    // 忽略
  }
  return names;
}

export { pickedFolderPath };

/** 外部入口（可移动驱动器/拖放）预填导入来源目录。 */
const pendingImportSource = signal<string | null>(null);

/** 预填下次打开 ImportDialog 时的来源目录。 */
export function setPendingImportSource(path: string | null): void {
  const trimmed = typeof path === "string" ? path.trim() : "";
  pendingImportSource.set(trimmed.length > 0 ? trimmed : null);
}

/** 导入提交缺失的引擎命令说明。 */
export const IMPORT_MISSING_COMMAND = missingCommandHint("ImportFolder");

type ConflictChoice = "skip" | "rename" | "overwrite";
export type ImportMode = ImportModeChoice;
export type SubdirRule = ImportSubdirChoice;

const MODE_OPTIONS: { value: ImportMode; label: string }[] = [
  { value: "copy", label: "复制" },
  { value: "move", label: "移动" },
  { value: "add", label: "原地入库" },
];

const CONFLICT_OPTIONS: { value: ConflictChoice; label: string }[] = [
  { value: "skip", label: "跳过" },
  { value: "rename", label: "重命名" },
  { value: "overwrite", label: "覆盖" },
];

const SUBDIR_OPTIONS: { value: SubdirRule; label: string }[] = [
  { value: "none", label: "不建子目录" },
  { value: "preserve_source", label: "保留原结构" },
  { value: "date", label: "按日期" },
  { value: "by_date_y_ymd", label: "按年/日" },
  { value: "year_month", label: "按年月" },
];

const TEMPLATE_PRESETS: { id: string; label: string; value: string }[] = [
  { id: "orig", label: "原文件名", value: "{name}" },
  { id: "date_name", label: "日期_原名", value: "{date}_{name}" },
  { id: "date_seq", label: "日期_序号", value: "{date}_{name}_{seq:3}" },
];

/** 校验导入表单：来源目录、可选目标目录（copy/move 时需存在或已打开当前目录）与命名模板。 */
export function validateImport(
  source: string,
  template: string,
  recursive: boolean,
  opts?: { mode?: ImportMode; dest?: string; hasCurrentDir?: boolean; extraDirs?: readonly string[] },
): Validation {
  void recursive;
  const mode = opts?.mode ?? "copy";
  const src = source.trim();
  const dst = (opts?.dest ?? "").trim();
  const hasCur = opts?.hasCurrentDir === true;
  const hasExtra = Array.isArray(opts?.extraDirs) && opts!.extraDirs.some((p) => p.trim().length > 0);
  if (mode === "add") {
    if (src.length === 0 && !hasExtra) {
      return { ok: false, error: "请选择来源目录" };
    }
    return { ok: true, error: "" };
  }
  if (src.length === 0) {
    if (dst.length === 0 && !hasCur) {
      return { ok: false, error: "请选择来源/目标目录" };
    }
    return { ok: false, error: "请选择来源目录" };
  }
  if (opts != null && dst.length === 0 && !hasCur) {
    return { ok: false, error: "请选择目标目录" };
  }
  return validateTemplate(template, true);
}

/** 规范化任意数组为预览网格条目。 */
function mapPreviewRows(rows: unknown[]): ImportGridItem[] {
  const out: ImportGridItem[] = [];
  for (const entry of rows) {
    if (entry == null || typeof entry !== "object") continue;
    const row = entry as Record<string, unknown>;
    const path = typeof row.path === "string" ? row.path : "";
    const name = typeof row.name === "string" ? row.name : "";
    if (!path && !name) continue;
    const rawThumb = typeof row.thumb === "string" && row.thumb.length > 0 ? row.thumb : null;
    const thumb = rawThumb != null && !rawThumb.startsWith("data:") ? stripExtendedWindowsPrefix(rawThumb) : rawThumb;
    const dateTaken = typeof row.dateTaken === "string" && row.dateTaken.length > 0 ? row.dateTaken : null;
    const dateBucket =
      typeof row.dateBucket === "string" && row.dateBucket.trim().length > 0
        ? row.dateBucket.trim()
        : extractDateBucketFromTaken(dateTaken);
    out.push({
      path: path || name,
      name: name || baseNameOf(path) || path,
      thumb,
      isVideo: row.isVideo === true,
      format: typeof row.format === "string" && row.format.length > 0 ? row.format : null,
      size: typeof row.size === "number" && Number.isFinite(row.size) && row.size >= 0 ? row.size : null,
      dateTaken,
      dateBucket,
      pairedRawPath: typeof row.pairedRawPath === "string" && row.pairedRawPath.length > 0 ? row.pairedRawPath : null,
      hasXmp: row.hasXmp === true,
      isDuplicate: typeof row.isDuplicate === "boolean" ? row.isDuplicate : undefined,
      duplicateReason: typeof row.duplicateReason === "string" && row.duplicateReason.length > 0 ? row.duplicateReason : null,
    });
  }
  return out;
}

function deriveDateBuckets(
  items: readonly ImportGridItem[],
  isDupFn: (item: ImportGridItem) => boolean,
): ImportDateBucketEntry[] {
  const map = new Map<string, { count: number; newCount: number }>();
  for (const it of items) {
    const bucket = it.dateBucket;
    if (typeof bucket !== "string" || bucket.length === 0) continue;
    const prev = map.get(bucket) ?? { count: 0, newCount: 0 };
    prev.count += 1;
    if (!isDupFn(it)) prev.newCount += 1;
    map.set(bucket, prev);
  }
  return Array.from(map.entries())
    .sort((a, b) => (a[0] < b[0] ? 1 : a[0] > b[0] ? -1 : 0))
    .map(([date, info]) => ({ date, count: info.count, newCount: info.newCount }));
}

function parseScannedSourcePayload(
  raw: unknown,
  fallbackDupFn: (item: ImportGridItem) => boolean,
): ParsedScanPayload | null {
  if (raw == null || typeof raw !== "object" || isThenable(raw)) return null;
  const scanned = raw as Record<string, unknown>;
  if (scanned.ok !== true || !Array.isArray(scanned.items)) return null;
  const items = mapPreviewRows(scanned.items);
  let dateBuckets: ImportDateBucketEntry[] = [];
  if (Array.isArray(scanned.dateBuckets)) {
    for (const entry of scanned.dateBuckets) {
      if (entry == null || typeof entry !== "object") continue;
      const b = entry as Record<string, unknown>;
      const date = typeof b.date === "string" ? b.date.trim() : "";
      if (date.length === 0) continue;
      const count = typeof b.count === "number" && Number.isFinite(b.count) ? Math.max(0, Math.floor(b.count)) : 0;
      const newCount = typeof b.newCount === "number" && Number.isFinite(b.newCount) ? Math.max(0, Math.floor(b.newCount)) : count;
      if (count > 0) dateBuckets.push({ date, count, newCount });
    }
  }
  if (dateBuckets.length === 0) {
    dateBuckets = deriveDateBuckets(items, fallbackDupFn);
  }
  return {
    items,
    dateBuckets,
    meta: {
      isRemovable: scanned.isRemovable === true,
      isReadOnly: scanned.isReadOnly === true,
      dcimPath: typeof scanned.dcimPath === "string" && scanned.dcimPath.trim().length > 0 ? scanned.dcimPath.trim() : null,
      totalBytes: typeof scanned.totalBytes === "number" && Number.isFinite(scanned.totalBytes) && scanned.totalBytes >= 0
        ? Math.floor(scanned.totalBytes)
        : null,
    },
  };
}

function loadFallbackStateItems(trimmed: string): ImportGridItem[] {
  try {
    const curDir = readShellState()?.currentDir;
    if (trimmed.length > 0 && typeof curDir === "string" && curDir.length > 0 && !pathsEqual(curDir, trimmed)) {
      return [];
    }
    const raw = StateApi.items(0, 60) as { items?: unknown } | null | undefined;
    if (raw == null || !Array.isArray(raw.items)) return [];
    return mapPreviewRows(raw.items);
  } catch {
    return [];
  }
}

/** 从 TaskApi.scanImportSource 扫描任意外部目录/SD 卡生成预览条目；接口不可用时回退 StateApi.items。 */
export function loadImportPreviewItems(sourceDir: string, recursive: boolean = true): ImportGridItem[] {
  const trimmed = sourceDir.trim();
  if (trimmed.length > 0) {
    try {
      const api = TaskApi as unknown as { scanImportSource?: (dir: string, rec: boolean) => unknown };
      if (typeof api.scanImportSource === "function") {
        const scanned = api.scanImportSource(trimmed, recursive);
        const parsed = parseScannedSourcePayload(scanned, (it) => it.isDuplicate === true);
        if (parsed != null) return parsed.items;
      }
    } catch {
      // 忽略并回退
    }
  }
  return loadFallbackStateItems(trimmed);
}

function buildLocalSampleDestination(
  destDir: string,
  subdirRule: SubdirRule,
  tmpl: string,
  firstItem: ImportGridItem | undefined,
  sourceDir: string,
): string | null {
  const dst = destDir.trim();
  if (dst.length === 0) return null;
  const sep = dst.includes("\\") ? "\\" : "/";
  const cleanDst = dst.replace(/[\\/]+$/, "");
  const dateStr = firstItem?.dateBucket ?? "2026-01-01";
  const parts = dateStr.split("-");
  const yyyy = parts[0] || "2026";
  const mm = parts[1] || "01";
  const dd = parts[2] || "01";
  const compactDate = yyyy + mm + dd;

  let sub = "";
  if (subdirRule === "date") {
    sub = yyyy + "-" + mm + "-" + dd;
  } else if (subdirRule === "by_date_y_ymd") {
    sub = yyyy + sep + (yyyy + "-" + mm + "-" + dd);
  } else if (subdirRule === "year_month") {
    sub = yyyy + sep + mm;
  } else if (subdirRule === "preserve_source" && firstItem != null && sourceDir.trim().length > 0) {
    const normSrc = sourceDir.trim().replace(/[\\/]+$/, "");
    if (firstItem.path.startsWith(normSrc)) {
      const rel = firstItem.path.slice(normSrc.length).replace(/^[\\/]+/, "");
      const cut = Math.max(rel.lastIndexOf("/"), rel.lastIndexOf("\\"));
      if (cut > 0) sub = rel.slice(0, cut).replace(/[\\/]/g, sep);
    }
  }

  const rawName = firstItem?.name || "DSC0001.JPG";
  const dot = rawName.lastIndexOf(".");
  const stem = dot > 0 ? rawName.slice(0, dot) : rawName;
  const ext = dot > 0 ? rawName.slice(dot) : ".JPG";
  const activeTmpl = tmpl.trim().length > 0 ? tmpl.trim() : "{name}";
  const renderedStem = activeTmpl
    .replace(/\{name\}/g, stem)
    .replace(/\{date\}/g, compactDate)
    .replace(/\{date_dash\}/g, yyyy + "-" + mm + "-" + dd)
    .replace(/\{year\}/g, yyyy)
    .replace(/\{month\}/g, mm)
    .replace(/\{day\}/g, dd)
    .replace(/\{time\}/g, "120000")
    .replace(/\{camera\}/g, "CAM")
    .replace(/\{species\}/g, "unknown")
    .replace(/\{seq(?::([1-8]))?\}/g, (_m, w) => "1".padStart(w ? Number(w) : 1, "0"));

  return cleanDst + (sub ? sep + sub : "") + sep + renderedStem + ext;
}

/** 支持单项禁用的模式切换芯片组（SD 卡来源锁定复制模式时禁用移动与原地入库）。 */
function ImportModeChips(props: {
  value: ImportMode;
  lockCopy: boolean;
  onChange: (value: ImportMode) => void;
}) {
  return (
    <View testID="import-mode" role="group" accessibilityLabel="导入方式" style={{ flexShrink: 1, minWidth: 0 }}>
      <ToggleGroup
        role="radiogroup"
        size="xs"
        spacing={1.5}
        accessibilityLabel="导入方式"
        value={[props.value]}
        onChange={(e) => {
          const next = e.value[0] as ImportMode | undefined;
          if (next == null || next === props.value) return;
          if (props.lockCopy && next !== "copy") return;
          props.onChange(next);
        }}
        style={{ flexWrap: "wrap", gap: 6 }}
      >
        <Each of={MODE_OPTIONS} key={(option) => option.value}>
          {(option) => {
            const selected = () => option().value === props.value;
            const isDisabled = () => props.lockCopy && option().value !== "copy";
            return (
              <ToggleGroupItem
                testID={"import-mode-" + option().value}
                value={option().value}
                disabled={isDisabled()}
                accessibilityLabel={option().label}
                style={{
                  height: 26,
                  paddingHorizontal: 10,
                  borderRadius: RADIUS.inner,
                  backgroundColor: selected() ? token("selection") : token("pitta-button"),
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: selected() ? token("primary") : token("border"),
                  opacity: isDisabled() ? 0.45 : 1,
                }}
                labelStyle={{
                  fontSize: TEXT.caption,
                  fontWeight: selected() ? "600" : "400",
                  color: selected() ? token("primary") : isDisabled() ? token("muted-foreground") : token("foreground"),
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

/** 紧凑复选开关胶囊（零二次冒泡，稳定暴露 checked 无障碍态）。 */
function CompactCheckSwitch(props: {
  testID: string;
  label: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (next: boolean) => void;
}) {
  return (
    <View
      testID={props.testID}
      accessible
      role="checkbox"
      accessibilityLabel={props.label}
      accessibilityState={{ checked: props.checked, disabled: props.disabled ?? false }}
      disabled={props.disabled}
      focusable
      onPress={() => {
        if (!props.disabled) props.onChange(!props.checked);
      }}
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
      hoverStyle={props.disabled ? undefined : { backgroundColor: props.checked ? token("selection") : token("accent") }}
      disabledStyle={{ opacity: 0.5 }}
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

export function ImportDialog(props: { onClose: () => void }) {
  let alive = true;
  const sourceTree = signal<ImportSourceTreeData>(
    readImportSourceTree((asyncTree) => {
      if (!alive) return;
      sourceTree.set(asyncTree);
      if (findMatchingDrive(asyncTree.removableDrives, source()) != null && mode() !== "copy") {
        mode.set("copy");
        queuedAddDirs.set([]);
      }
    }),
  );
  const rawPrefilled = pendingImportSource() ?? "";
  const resolvedPrefilled = rawPrefilled.length > 0 ? resolveDriveRootToDcim(sourceTree().removableDrives, rawPrefilled) : "";
  const initialDrive = findMatchingDrive(sourceTree().removableDrives, resolvedPrefilled);

  const applyAsyncConfig = (cfg: ImportConfigSnapshot | null) => {
    if (!alive || cfg == null || !cfg.hasCustomConfig || userTouchedForm) return;
    loadedConfig.set(cfg);
    if (dest().trim().length === 0 && cfg.lastDestination != null) dest.set(cfg.lastDestination);
    if (cfg.recentDestinations.length > 0) recentDestinations.set(cfg.recentDestinations);
    if (!isRemovableSource()) mode.set(cfg.mode);
    subdirRule.set(cfg.subdirRule);
    template.set(cfg.nameTemplate);
    skipDuplicates.set(cfg.skipDuplicates);
    pairRawAndXmp.set(cfg.pairRawAndXmp);
    recursive.set(cfg.recursive);
    autoOpenDestination.set(cfg.autoOpenDestination);
    autoRecognize.set(cfg.autoRecognize);
  };

  const syncCfg = readImportConfig(applyAsyncConfig);
  const useCustomCfg = syncCfg != null && syncCfg.hasCustomConfig;

  let userTouchedForm = false;
  const loadedConfig = signal<ImportConfigSnapshot | null>(syncCfg);
  const source = signal(resolvedPrefilled);
  const queuedAddDirs = signal<string[]>([]);
  const dest = signal((useCustomCfg ? syncCfg?.lastDestination : null) ?? currentDirectory() ?? "");
  const recentDestinations = signal<string[]>(syncCfg?.recentDestinations ?? []);
  const mode = signal<ImportMode>(initialDrive != null ? "copy" : useCustomCfg ? syncCfg!.mode : "copy");
  const subdirRule = signal<SubdirRule>(useCustomCfg ? syncCfg!.subdirRule : "none");
  const template = signal(useCustomCfg ? syncCfg!.nameTemplate : "{date}_{name}_{seq:3}");
  const recursive = signal(useCustomCfg ? syncCfg!.recursive : true);
  const conflict = signal<ConflictChoice>("rename");
  const formatFilter = signal<ImportFormatFilter>("all");
  const dateFilter = signal<string>("all");
  const skipDuplicates = signal(useCustomCfg ? syncCfg!.skipDuplicates : true);
  const pairRawAndXmp = signal(useCustomCfg ? syncCfg!.pairRawAndXmp : true);
  const hideDuplicates = signal(false);
  const autoOpenDestination = signal(useCustomCfg ? syncCfg!.autoOpenDestination : true);
  const autoRecognize = signal(useCustomCfg ? syncCfg!.autoRecognize : false);

  const dateBuckets = signal<ImportDateBucketEntry[]>([]);
  const scanMeta = signal<ImportScanMeta>({ isRemovable: false, isReadOnly: false, dcimPath: null, totalBytes: null });
  const remotePlan = signal<ImportPlanSnapshot | null>(null);
  const scanRevision = signal(0);
  const scanning = signal(false);
  const message = signal("");

  let currentScanGen = 0;
  let lastScannedDir = "";
  let attemptedThumbPaths = new Set<string>();
  let thumbPumpInFlight = false;
  let thumbPumpTimer: ReturnType<typeof setTimeout> | null = null;

  const hasSourceTree = () => {
    const tree = sourceTree();
    return (
      tree.removableDrives.length > 0 ||
      tree.favorites.length > 0 ||
      tree.currentDir != null ||
      tree.recents.length > 0
    );
  };

  const existingNames = readExistingFilenamesInCurrentDir();
  const isDuplicateItem = (item: ImportGridItem): boolean => {
    if (typeof item.isDuplicate === "boolean") return item.isDuplicate;
    const key = (item.name || baseNameOf(item.path)).toLowerCase();
    return key.length > 0 && existingNames.has(key);
  };

  const matchedDrive = () => findMatchingDrive(sourceTree().removableDrives, source());
  const isRemovableSource = () =>
    matchedDrive() != null || scanMeta().isRemovable || scanMeta().isReadOnly || remotePlan()?.isSourceRemovable === true;
  const isReadOnlySource = () =>
    matchedDrive()?.isReadOnly === true || scanMeta().isReadOnly || remotePlan()?.isSourceReadOnly === true;

  const dcimSwitchTarget = (): string | null => {
    const src = source().trim();
    if (src.length === 0) return null;
    const cand = scanMeta().dcimPath ?? matchedDrive()?.dcimPath ?? null;
    if (cand == null || cand.length === 0 || pathsEqual(src, cand)) return null;
    const drive = matchedDrive();
    if (drive != null && pathsEqual(src, drive.path)) return cand;
    if (scanMeta().dcimPath != null && !pathsEqual(src, scanMeta().dcimPath!)) return scanMeta().dcimPath;
    return null;
  };

  const allIngestDirs = (): string[] => {
    const out: string[] = [];
    for (const d of queuedAddDirs()) {
      const t = d.trim();
      if (t.length > 0 && !out.some((x) => pathsEqual(x, t))) out.push(t);
    }
    const cur = source().trim();
    if (cur.length > 0 && !out.some((x) => pathsEqual(x, cur))) out.push(cur);
    return out;
  };

  const grid = () => shellUi.importGrid();
  const initialSubmitReq = shellUi.importGrid().submitRequest;

  const formatCounts = () => {
    let jpeg = 0;
    let raw = 0;
    let video = 0;
    const all = grid().items;
    for (const it of all) {
      const k = classifyImportItem(it);
      if (k === "video") {
        video += 1;
      } else {
        if (k === "jpeg") jpeg += 1;
        if (hasRawComponent(it)) raw += 1;
      }
    }
    return { all: all.length, jpeg, raw, video };
  };

  const duplicateCount = () => grid().items.filter(isDuplicateItem).length;
  const unimportedCount = () => grid().items.filter((it) => !isDuplicateItem(it)).length;

  const showDateBucketBar = () =>
    grid().items.length > 0 && (dateBuckets().length > 0 || (duplicateCount() > 0 && unimportedCount() > 0));

  const visibleGridEntries = () => {
    const f = formatFilter();
    const df = dateFilter();
    const hideDup = hideDuplicates();
    const out: { item: ImportGridItem; originalIndex: number; isDup: boolean }[] = [];
    const list = grid().items;
    for (let i = 0; i < list.length; i += 1) {
      const item = list[i];
      if (f === "video" && classifyImportItem(item) !== "video") continue;
      if (f === "jpeg" && classifyImportItem(item) !== "jpeg") continue;
      if (f === "raw" && !hasRawComponent(item)) continue;
      const isDup = isDuplicateItem(item);
      if (df === "new" && isDup) continue;
      if (df !== "all" && df !== "new" && item.dateBucket !== df) continue;
      if (hideDup && isDup) continue;
      out.push({ item, originalIndex: i, isDup });
    }
    return out;
  };

  const hasActiveGridFilter = () =>
    formatFilter() !== "all" || dateFilter() !== "all" || hideDuplicates();

  // 同步当前筛选可见路径至 state，确保按钮与键盘快捷键（Ctrl+A / Ctrl+I）统一作用于可见子集。
  effect(() => {
    if (!grid().previewOpen) {
      setImportVisiblePathsFilter(null);
      return;
    }
    if (!hasActiveGridFilter()) {
      setImportVisiblePathsFilter(null);
      return;
    }
    const visPaths = visibleGridEntries().map((e) => e.item.path);
    setImportVisiblePathsFilter(visPaths);
  });

  const pumpMissingThumbs = (gen: number) => {
    if (!alive || gen !== currentScanGen || thumbPumpInFlight || !grid().previewOpen) return;
    if (attemptedThumbPaths.size >= THUMB_AUTO_CAP) return;
    const vis = visibleGridEntries();
    const batch: string[] = [];
    for (const entry of vis) {
      const it = entry.item;
      if ((it.thumb == null || it.thumb === "") && !attemptedThumbPaths.has(it.path)) {
        attemptedThumbPaths.add(it.path);
        batch.push(it.path);
        if (batch.length >= THUMB_BATCH_SIZE || attemptedThumbPaths.size >= THUMB_AUTO_CAP) break;
      }
    }
    if (batch.length === 0) return;
    thumbPumpInFlight = true;
    requestImportThumbs(batch, (thumbs) => {
      thumbPumpInFlight = false;
      if (!alive || gen !== currentScanGen || thumbs == null) return;
      patchImportGridThumbs(thumbs);
      if (thumbPumpTimer != null) clearTimeout(thumbPumpTimer);
      thumbPumpTimer = setTimeout(() => {
        thumbPumpTimer = null;
        if (alive && gen === currentScanGen) pumpMissingThumbs(gen);
      }, 16);
    });
  };

  effect(() => {
    const open = grid().previewOpen;
    void formatFilter();
    void dateFilter();
    void hideDuplicates();
    void scanRevision();
    if (!open) return;
    const gen = currentScanGen;
    queueMicrotask(() => pumpMissingThumbs(gen));
  });

  const applyParsedScan = (
    gen: number,
    dir: string,
    parsed: ParsedScanPayload,
    autoSelectForRemovable: boolean,
  ) => {
    if (!alive || gen !== currentScanGen) return;
    scanning.set(false);
    lastScannedDir = dir;
    scanMeta.set(parsed.meta);
    dateBuckets.set(parsed.dateBuckets);
    const curDf = dateFilter();
    if (curDf !== "all" && curDf !== "new" && !parsed.dateBuckets.some((b) => b.date === curDf)) {
      dateFilter.set("all");
    }
    const driveRemovable =
      parsed.meta.isRemovable ||
      parsed.meta.isReadOnly ||
      findMatchingDrive(sourceTree().removableDrives, dir) != null;
    if (driveRemovable && mode() !== "copy") {
      mode.set("copy");
      queuedAddDirs.set([]);
    }
    const initialSelected =
      autoSelectForRemovable && driveRemovable && skipDuplicates()
        ? parsed.items.filter((it) => !isDuplicateItem(it)).map((it) => it.path)
        : undefined;
    setImportGridItems(parsed.items, initialSelected);
    scanRevision.set(scanRevision() + 1);
    if (parsed.items.length === 0) {
      message.set(dir.length > 0 ? "未发现可导入媒体" : "请先选择来源目录");
    } else {
      message.set("已扫描 " + String(parsed.items.length) + " 项");
    }
  };

  const refreshPreview = (targetDir?: string, opts?: { autoSelectOnRemovable?: boolean }) => {
    const dir = (targetDir ?? source()).trim();
    const fallbackDir = dir.length > 0 ? dir : (currentDirectory() ?? "");
    currentScanGen += 1;
    const gen = currentScanGen;
    attemptedThumbPaths = new Set<string>();
    thumbPumpInFlight = false;
    if (thumbPumpTimer != null) {
      clearTimeout(thumbPumpTimer);
      thumbPumpTimer = null;
    }

    if (fallbackDir.length === 0) {
      scanning.set(false);
      lastScannedDir = "";
      dateBuckets.set([]);
      scanMeta.set({ isRemovable: false, isReadOnly: false, dcimPath: null, totalBytes: null });
      setImportGridItems([], []);
      message.set("请先选择来源目录");
      return;
    }

    const autoSel = opts?.autoSelectOnRemovable !== false;
    try {
      const api = TaskApi as unknown as { scanImportSource?: (d: string, rec: boolean) => unknown };
      if (typeof api.scanImportSource === "function") {
        const raw = api.scanImportSource(fallbackDir, recursive());
        if (isThenable(raw)) {
          if (!pathsEqual(lastScannedDir, fallbackDir)) {
            setImportGridItems([], []);
            dateBuckets.set([]);
          }
          scanning.set(true);
          message.set("正在扫描…");
          Promise.resolve(raw).then(
            (resolved) => {
              if (!alive || gen !== currentScanGen) return;
              const parsed = parseScannedSourcePayload(resolved, isDuplicateItem);
              if (parsed != null) {
                applyParsedScan(gen, fallbackDir, parsed, autoSel);
              } else {
                const items = loadFallbackStateItems(fallbackDir);
                applyParsedScan(
                  gen,
                  fallbackDir,
                  {
                    items,
                    dateBuckets: deriveDateBuckets(items, isDuplicateItem),
                    meta: { isRemovable: false, isReadOnly: false, dcimPath: null, totalBytes: null },
                  },
                  autoSel,
                );
              }
            },
            () => {
              if (!alive || gen !== currentScanGen) return;
              const items = loadFallbackStateItems(fallbackDir);
              applyParsedScan(
                gen,
                fallbackDir,
                {
                  items,
                  dateBuckets: deriveDateBuckets(items, isDuplicateItem),
                  meta: { isRemovable: false, isReadOnly: false, dcimPath: null, totalBytes: null },
                },
                autoSel,
              );
            },
          );
          return;
        }
        const parsed = parseScannedSourcePayload(raw, isDuplicateItem);
        if (parsed != null) {
          applyParsedScan(gen, fallbackDir, parsed, autoSel);
          return;
        }
      }
    } catch {
      // 回退 StateApi.items
    }

    const items = loadFallbackStateItems(fallbackDir);
    applyParsedScan(
      gen,
      fallbackDir,
      {
        items,
        dateBuckets: deriveDateBuckets(items, isDuplicateItem),
        meta: { isRemovable: false, isReadOnly: false, dcimPath: null, totalBytes: null },
      },
      autoSel,
    );
  };

  const applySourceChange = (rawPath: string, opts?: { resolveDcim?: boolean; forceOpenPreview?: boolean }) => {
    const nextPath = opts?.resolveDcim ? resolveDriveRootToDcim(sourceTree().removableDrives, rawPath) : rawPath;
    if (!pathsEqual(source(), nextPath)) {
      clearImportGridSelection();
    }
    source.set(nextPath);
    message.set("");
    scanMeta.set({ isRemovable: false, isReadOnly: false, dcimPath: null, totalBytes: null });
    remotePlan.set(null);
    if (findMatchingDrive(sourceTree().removableDrives, nextPath) != null && mode() !== "copy") {
      mode.set("copy");
      queuedAddDirs.set([]);
    }
    if (opts?.forceOpenPreview) {
      openImportGridPreview();
      refreshPreview(nextPath, { autoSelectOnRemovable: true });
    } else if (grid().previewOpen) {
      refreshPreview(nextPath, { autoSelectOnRemovable: true });
    }
  };

  // 挂载时若携带 pendingImportSource（左栏存储卡导入或外部拖放），自动展开预览网格并执行扫描。
  if (rawPrefilled.length > 0) {
    queueMicrotask(() => {
      if (pendingImportSource() === rawPrefilled) {
        pendingImportSource.set(null);
      }
      if (!alive) return;
      openImportGridPreview();
      refreshPreview(resolvedPrefilled, { autoSelectOnRemovable: true });
    });
  }

  // 对话框已打开期间再次收到拖放/存储卡导入路径时即时响应并自动展开预览扫描。
  let handledInitialPrefill = rawPrefilled;
  effect(() => {
    const incoming = pendingImportSource();
    if (incoming == null || incoming.length === 0) return;
    if (incoming === handledInitialPrefill) {
      handledInitialPrefill = "";
      return;
    }
    handledInitialPrefill = "";
    queueMicrotask(() => {
      if (!alive) return;
      if (pendingImportSource() === incoming) pendingImportSource.set(null);
      userTouchedForm = true;
      applySourceChange(incoming, { resolveDcim: true, forceOpenPreview: true });
    });
  });

  // 实时空间与路径预演（120ms 防抖）。
  let planReqGen = 0;
  effect(() => {
    const curMode = mode();
    const src = source().trim();
    const dst = (dest().trim() || currentDirectory() || "").trim();
    const sub = subdirRule();
    const tmpl = template();
    const skipDup = skipDuplicates();
    const pairRaw = pairRawAndXmp();
    const rec = recursive();
    const sel = grid().selectedPaths;
    const isScanningNow = scanning();
    void grid().items.length;

    if (curMode === "add" || src.length === 0) {
      queueMicrotask(() => {
        if (alive && remotePlan() != null) remotePlan.set(null);
      });
      return;
    }
    if (isScanningNow) {
      return;
    }

    planReqGen += 1;
    const myGen = planReqGen;
    const timer = setTimeout(() => {
      if (!alive || myGen !== planReqGen) return;
      requestImportPlan(
        {
          source: src,
          dest: dst,
          mode: curMode,
          subdirRule: sub,
          template: tmpl,
          skipDuplicates: skipDup,
          pairRawAndXmp: pairRaw,
          selectedPaths: sel.length > 0 ? sel : undefined,
          recursive: rec,
        },
        (plan) => {
          if (!alive || myGen !== planReqGen) return;
          remotePlan.set(plan);
          if (plan != null && (plan.isSourceRemovable || plan.isSourceReadOnly) && mode() !== "copy") {
            mode.set("copy");
            queuedAddDirs.set([]);
          }
        },
      );
    }, 120);
    return () => clearTimeout(timer);
  });

  const effectivePlan = () => {
    const remote = remotePlan();
    if (remote != null) {
      return {
        toTransfer: remote.toTransferGroups,
        duplicateCount: remote.duplicateCount,
        totalBytes: remote.totalBytes as number | null,
        availableBytes: remote.availableBytes,
        insufficientSpace: remote.insufficientSpace,
        sampleDestination: remote.sampleDestination,
      };
    }
    const items = grid().items;
    const picked = grid().selectedPaths;
    const pickedSet = new Set(picked);
    const activeItems =
      picked.length > 0
        ? items.filter((it) => pickedSet.has(it.path))
        : skipDuplicates()
          ? items.filter((it) => !isDuplicateItem(it))
          : items;
    let knownBytes = 0;
    let hasKnownSize = false;
    for (const it of activeItems) {
      if (typeof it.size === "number" && Number.isFinite(it.size)) {
        knownBytes += it.size;
        hasKnownSize = true;
      }
    }
    const dstDir = dest().trim() || currentDirectory() || "";
    return {
      toTransfer: activeItems.length,
      duplicateCount: skipDuplicates() ? duplicateCount() : 0,
      totalBytes: hasKnownSize ? knownBytes : scanMeta().totalBytes,
      availableBytes: null as number | null,
      insufficientSpace: false,
      sampleDestination: buildLocalSampleDestination(dstDir, subdirRule(), template(), activeItems[0] ?? items[0], source()),
    };
  };

  const selectSourcePath = (path: string, resolveDcim = false) => {
    userTouchedForm = true;
    applySourceChange(path, { resolveDcim, forceOpenPreview: true });
  };

  const toggleGrid = () => {
    const next = toggleImportGridPreview();
    if (next.previewOpen && next.items.length === 0) {
      refreshPreview(undefined, { autoSelectOnRemovable: true });
    }
  };

  cleanup(() => {
    alive = false;
    if (thumbPumpTimer != null) {
      clearTimeout(thumbPumpTimer);
      thumbPumpTimer = null;
    }
    closeImportGridPreview();
  });

  const missing = IMPORT_MISSING_COMMAND;
  const canImport = hasCommand("ImportFolder");
  const hasCurDir = () => currentDirectory() != null;
  const validation = () =>
    validateImport(source(), template(), recursive(), {
      mode: mode(),
      dest: dest(),
      hasCurrentDir: hasCurDir(),
      extraDirs: queuedAddDirs(),
    });
  const sourceError = () => "";
  const destError = () => "";
  const templateError = () => (mode() === "add" ? "" : validateTemplate(template(), true).error);
  const spaceBlocked = () => mode() !== "add" && effectivePlan().insufficientSpace;
  const valid = () => validation().ok && !spaceBlocked();
  const hint = () => {
    if (!canImport) return missing;
    const res = validation();
    if (!res.ok) return res.error;
    if (spaceBlocked()) return "目标磁盘空间不足";
    return undefined;
  };

  const persistImportPrefs = (usedDest: string) => {
    if (!hasCommand("SaveImportConfig")) return;
    const prev = loadedConfig();
    const baseRecents = recentDestinations();
    const nextRecents =
      usedDest.length > 0
        ? [usedDest, ...baseRecents.filter((p) => !pathsEqual(p, usedDest))].slice(0, 6)
        : baseRecents;
    dispatchState({
      kind: "SaveImportConfig",
      lastDestination: usedDest.length > 0 ? usedDest : (prev?.lastDestination ?? null),
      recentDestinations: nextRecents,
      mode: isRemovableSource() ? "copy" : mode(),
      subdirRule: subdirRule(),
      nameTemplate: template(),
      skipDuplicates: skipDuplicates(),
      pairRawAndXmp: pairRawAndXmp(),
      recursive: recursive(),
      autoOpenDestination: autoOpenDestination(),
      autoRecognize: autoRecognize(),
    });
  };

  const submit = () => {
    if (!canImport || !valid()) return;
    if (mode() === "add") {
      const dirs = allIngestDirs();
      if (dirs.length === 0) return;
      if (hasCommand("IngestInPlace")) {
        runFileCommandCompat(
          {
            kind: "IngestInPlace",
            dirs,
            recursive: recursive(),
            addToFavorites: true,
            autoRecognize: autoRecognize(),
          },
          (res) => {
            if (res.ok) {
              persistImportPrefs("");
              closeImportGridPreview();
              closeDialog();
              return;
            }
            // 若宿主尚未挂载 IngestInPlace（或返回不支持），在单目录场景平滑降级 openDirectory
            if (dirs.length === 1 && canOpenDirectory()) {
              openDirectoryCompat(dirs[0], recursive(), (fallback) => {
                if (fallback.ok) {
                  closeImportGridPreview();
                  closeDialog();
                } else {
                  if (alive) message.set(res.error ?? fallback.error ?? "原地入库未启动");
                }
              });
              return;
            }
            if (alive) message.set(res.error ?? "原地入库未启动");
          },
        );
        return;
      }
      openDirectoryCompat(dirs[0], recursive(), (opened) => {
        if (opened.ok) {
          closeImportGridPreview();
          closeDialog();
        } else if (alive) {
          message.set(opened.error ?? "无法打开目录");
        }
      });
      return;
    }

    const trimmedDest = dest().trim();
    const payload: Record<string, unknown> = {
      kind: "ImportFolder",
      source: source().trim(),
      template: template(),
      onConflict: conflict(),
      recursive: recursive(),
    };
    if (trimmedDest.length > 0) payload.dest = trimmedDest;
    if (mode() !== "copy") payload.mode = mode();
    if (subdirRule() !== "none") payload.subdirRule = subdirRule();
    const pickedPaths = shellUi.importGrid().selectedPaths;
    if (pickedPaths.length > 0) {
      payload.selectedPaths = [...pickedPaths];
    } else if (skipDuplicates() && duplicateCount() > 0) {
      payload.selectedPaths = grid().items.filter((it) => !isDuplicateItem(it)).map((it) => it.path);
    }
    // 仅在偏离默认或显式开启时附加可选新字段，确保既有测试精确载荷断言 100% 兼容。
    if (!skipDuplicates()) payload.skipDuplicates = false;
    if (!pairRawAndXmp()) payload.pairRawAndXmp = false;
    if (!autoOpenDestination()) payload.autoOpenDestination = false;
    if (autoRecognize()) payload.autoRecognize = true;

    runFileCommandCompat(payload, (result) => {
      if (result.ok) {
        persistImportPrefs(trimmedDest);
        closeImportGridPreview();
        closeDialog();
      } else if (alive) {
        message.set(result.error ?? "导入未启动");
      }
    });
  };

  // 响应 ImportSubmit（Ctrl+Enter）键位动作触发提交。
  let lastSubmitReq = initialSubmitReq;
  effect(() => {
    const req = shellUi.importGrid().submitRequest;
    if (req !== lastSubmitReq) {
      lastSubmitReq = req;
      queueMicrotask(() => submit());
    }
  });

  const pickSource = async () => {
    try {
      const folder = await pickFolderDialog({ title: "选择来源目录", initialDir: source().trim() || undefined });
      if (folder != null) {
        userTouchedForm = true;
        applySourceChange(folder, { resolveDcim: true });
      }
    } catch {
      message.set("无法选择来源目录");
    }
  };

  const addIngestDirectory = async () => {
    userTouchedForm = true;
    const cur = source().trim();
    if (cur.length > 0) {
      const existing = queuedAddDirs();
      if (!existing.some((p) => pathsEqual(p, cur))) {
        queuedAddDirs.set([...existing, cur]);
      }
      source.set("");
    }
    try {
      const folder = await pickFolderDialog({
        title: "添加目录",
        initialDir: cur || queuedAddDirs()[queuedAddDirs().length - 1] || currentDirectory() || undefined,
      });
      if (folder != null && folder.trim().length > 0) {
        const picked = folder.trim();
        const existing = queuedAddDirs();
        if (!existing.some((p) => pathsEqual(p, picked))) {
          queuedAddDirs.set([...existing, picked]);
        }
      }
    } catch {
      // 用户取消或平台无选择器时保留已入队目录
    }
  };

  const removeIngestDirectory = (targetPath: string) => {
    userTouchedForm = true;
    const remaining = queuedAddDirs().filter((p) => !pathsEqual(p, targetPath));
    queuedAddDirs.set(remaining);
    if (pathsEqual(source(), targetPath)) {
      source.set("");
    }
  };

  const pickDest = async () => {
    try {
      const folder = await pickFolderDialog({
        title: "选择目标目录",
        initialDir: dest().trim() || currentDirectory() || undefined,
      });
      if (folder != null) {
        userTouchedForm = true;
        dest.set(folder);
        message.set("");
      }
    } catch {
      message.set("无法选择目标目录");
    }
  };

  const openPicked = () => {
    const path = source().trim();
    if (path.length === 0) return;
    openDirectoryCompat(path, recursive(), (result) => {
      if (!alive) return;
      message.set(result.ok ? "已打开 " + path : result.error ?? "无法打开目录");
      if (result.ok && grid().previewOpen) {
        refreshPreview(path, { autoSelectOnRemovable: true });
      }
    });
  };

  const sourceHeaderLabel = () => {
    const drive = matchedDrive();
    if (drive != null) return drive.label;
    const src = source().trim();
    if (src.length === 0) return "-";
    return baseNameOf(src) || src;
  };
  const destHeaderLabel = () => {
    const dst = (dest().trim() || currentDirectory() || "").trim();
    if (dst.length === 0) return "-";
    return baseNameOf(dst) || dst;
  };

  return (
    <DialogFrame
      testID="import-dialog"
      title="导入"
      size="workspace"
      flushBody
      hint={hint()}
      headerCenter={
        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "center", gap: 8, minWidth: 0 }}>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 4, minWidth: 0, maxWidth: 160 }}>
            <Text style={[textStyle("caption", "foreground", "500"), { flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }]}>
              {sourceHeaderLabel()}
            </Text>
            <If when={isRemovableSource()}>
              <Badge testID="import-source-kind" label="存储卡" tone="info" />
            </If>
            <If when={isReadOnlySource()}>
              <Badge testID="import-source-readonly" label="只读" tone="warning" />
            </If>
          </View>
          <Icon name="arrowRight" size={12} color={token("muted-foreground")} />
          <ImportModeChips
            value={mode()}
            lockCopy={isRemovableSource()}
            onChange={(value) => {
              userTouchedForm = true;
              mode.set(value);
              if (value !== "add") queuedAddDirs.set([]);
              message.set("");
            }}
          />
          <If when={mode() !== "add"}>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 6, minWidth: 0, maxWidth: 150 }}>
              <Icon name="arrowRight" size={12} color={token("muted-foreground")} />
              <Text style={[textStyle("caption", "foreground", "500"), { flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }]}>
                {destHeaderLabel()}
              </Text>
            </View>
          </If>
        </View>
      }
      footerLeft={
        <View style={{ flexDirection: "row", alignItems: "center", gap: 12, flexWrap: "wrap", minWidth: 0 }}>
          <If when={mode() !== "add" && (source().trim().length > 0 || grid().items.length > 0)}>
            {() => {
              const plan = () => effectivePlan();
              return (
                <View
                  testID="import-plan-bar"
                  style={{ flexDirection: "row", alignItems: "center", gap: 10, flexWrap: "wrap" }}
                >
                  <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                    <Text style={textStyle("caption", "muted-foreground")}>{"待处理"}</Text>
                    <Text testID="import-plan-transfer" style={textStyle("caption", "foreground", "600")}>
                      {String(plan().toTransfer)}
                    </Text>
                  </View>
                  <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                    <Text style={textStyle("caption", "muted-foreground")}>{"跳过重复"}</Text>
                    <Text testID="import-plan-duplicates" style={textStyle("caption", "foreground", "600")}>
                      {String(plan().duplicateCount)}
                    </Text>
                  </View>
                  <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                    <Text style={textStyle("caption", "muted-foreground")}>{"预计大小"}</Text>
                    <Text testID="import-plan-size" style={textStyle("caption", "foreground", "600")}>
                      {formatBytesShort(plan().totalBytes)}
                    </Text>
                  </View>
                  <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                    <Text style={textStyle("caption", "muted-foreground")}>{"可用空间"}</Text>
                    <Text
                      testID="import-plan-avail"
                      style={textStyle("caption", plan().insufficientSpace ? "danger" : "foreground", "600")}
                    >
                      {formatBytesShort(plan().availableBytes)}
                    </Text>
                  </View>
                  <If when={plan().insufficientSpace}>
                    <Badge testID="import-plan-space-error" label="空间不足" tone="danger" />
                  </If>
                </View>
              );
            }}
          </If>
          <If when={message() !== ""}>
            <BodyText testID="import-message">{message()}</BodyText>
          </If>
          <ValidationMessage testID="import-missing" error={!canImport ? missing : ""} />
        </View>
      }
      onClose={() => {
        closeImportGridPreview();
        props.onClose();
      }}
      actions={
        <SubmitAction
          testID="import-submit"
          label={mode() === "add" ? "原地入库" : "导入"}
          disabled={!canImport || !valid()}
          hint={hint()}
          onPress={submit}
        />
      }
    >
      <View style={{ flex: 1, minHeight: 0, flexDirection: "row", overflow: "hidden" }}>
        {/* 左栏：源 */}
        <Scroll
          style={{ width: 196, flexShrink: 0, backgroundColor: token("card") }}
          contentStyle={{ flexDirection: "column", padding: 10, gap: 8 }}
        >
          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 4 }}>
            <Text style={textStyle("caption", "muted-foreground", "600")}>{"源"}</Text>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
              <Button testID="import-pick" label="选择" variant="ghost" size="sm" onPress={() => { pickSource().catch(() => {}); }} />
              <If when={mode() === "add" && !isRemovableSource()}>
                <Button
                  testID="import-add-dir"
                  label="添加目录"
                  variant="ghost"
                  size="sm"
                  onPress={() => { addIngestDirectory().catch(() => {}); }}
                />
              </If>
            </View>
          </View>

          <View style={{ flexDirection: "column", gap: 4 }}>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
              <View style={{ flex: 1, minWidth: 0 }}>
                <DialogInput
                  testID="import-source"
                  label="来源目录"
                  value={source()}
                  placeholder="来源目录路径"
                  invalid={sourceError() !== ""}
                  autoFocus
                  onChange={(value) => {
                    userTouchedForm = true;
                    applySourceChange(value);
                  }}
                />
              </View>
              <If when={dcimSwitchTarget() != null}>
                <Button
                  testID="import-switch-dcim"
                  label="DCIM"
                  variant="secondary"
                  size="sm"
                  onPress={() => {
                    const target = dcimSwitchTarget();
                    if (target != null) selectSourcePath(target);
                  }}
                />
              </If>
            </View>
            <ValidationMessage testID="import-source-error" error={sourceError()} />
            <Button
              testID="import-recursive"
              label={recursive() ? "子目录：开" : "子目录：关"}
              variant="secondary"
              size="sm"
              block
              onPress={() => {
                userTouchedForm = true;
                const next = !recursive();
                recursive.set(next);
                if (grid().previewOpen && source().trim().length > 0) refreshPreview();
              }}
            />
          </View>

          <If when={mode() === "add" && allIngestDirs().length > 1}>
            <View testID="import-ingest-dirs" style={{ flexDirection: "row", alignItems: "center", gap: 4, flexWrap: "wrap" }}>
              <Each of={allIngestDirs()} key={(p) => p}>
                {(p, idx) => (
                  <View
                    testID={"import-ingest-dir-" + String(idx())}
                    style={{
                      flexDirection: "row",
                      alignItems: "center",
                      gap: 4,
                      height: 22,
                      maxWidth: 170,
                      paddingLeft: 6,
                      paddingRight: 3,
                      borderRadius: RADIUS.inner,
                      backgroundColor: token("selection"),
                      borderWidth: HAIRLINE,
                      borderStyle: "solid",
                      borderColor: token("primary"),
                    }}
                  >
                    <Text
                      style={[
                        textStyle("caption", "foreground", "500"),
                        { flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" },
                      ]}
                    >
                      {baseNameOf(p()) || p()}
                    </Text>
                    <View
                      testID={"import-ingest-dir-remove-" + String(idx())}
                      accessible
                      role="button"
                      accessibilityLabel={"移除 " + (baseNameOf(p()) || p())}
                      onPress={() => removeIngestDirectory(p())}
                      style={{ width: 16, height: 16, alignItems: "center", justifyContent: "center", borderRadius: RADIUS.inner }}
                      hoverStyle={{ backgroundColor: token("accent") }}
                    >
                      <Icon name="close" size={10} color={token("muted-foreground")} />
                    </View>
                  </View>
                )}
              </Each>
            </View>
          </If>

          <If when={hasSourceTree()}>
            <Separator style={{ height: HAIRLINE, backgroundColor: token("border") }} />
            <View testID="import-source-tree" style={{ flexDirection: "column", gap: 8 }}>
              <If when={sourceTree().removableDrives.length > 0}>
                <View style={{ flexDirection: "column", gap: 2 }}>
                  <Text style={textStyle("caption", "muted-foreground", "600")}>{"存储设备"}</Text>
                  <Each of={sourceTree().removableDrives} key={(d) => d.path}>
                    {(d) => {
                      const driveDcim = () => d().dcimPath ?? joinDcimPath(d().path);
                      const driveSelected = () =>
                        pathsEqual(source(), d().path) || (d().dcimPath != null && pathsEqual(source(), d().dcimPath!));
                      return (
                        <View style={{ flexDirection: "column", gap: 1 }}>
                          <View
                            testID={"import-tree-drive-" + d().path}
                            accessible
                            role="button"
                            accessibilityLabel={d().label}
                            onPress={() => selectSourcePath(d().dcimPath ?? d().path)}
                            style={{
                              minHeight: 24,
                              paddingHorizontal: 6,
                              borderRadius: RADIUS.inner,
                              flexDirection: "row",
                              alignItems: "center",
                              justifyContent: "space-between",
                              gap: 4,
                              backgroundColor: driveSelected() ? token("selection") : "transparent",
                            }}
                            hoverStyle={{ backgroundColor: token("accent") }}
                          >
                            <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flex: 1, minWidth: 0 }}>
                              <Icon name="hardDrive" size={12} color={driveSelected() ? token("primary") : token("muted-foreground")} />
                              <Text style={[textStyle("caption", "foreground"), { flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }]}>
                                {d().label}
                              </Text>
                            </View>
                            <If when={d().isReadOnly}>
                              <Badge label="只读" tone="warning" />
                            </If>
                          </View>
                          <View
                            testID={"import-tree-dcim-" + d().path}
                            accessible
                            role="button"
                            accessibilityLabel={d().label + " DCIM"}
                            onPress={() => selectSourcePath(driveDcim())}
                            style={{
                              minHeight: 22,
                              paddingLeft: 22,
                              paddingRight: 6,
                              flexDirection: "row",
                              alignItems: "center",
                              gap: 4,
                              borderRadius: RADIUS.inner,
                              backgroundColor: pathsEqual(source(), driveDcim()) ? token("selection") : "transparent",
                            }}
                            hoverStyle={{ backgroundColor: token("accent") }}
                          >
                            <Icon name="folder" size={11} color={token("muted-foreground")} />
                            <Text style={textStyle("caption", "muted-foreground")}>{"DCIM"}</Text>
                          </View>
                        </View>
                      );
                    }}
                  </Each>
                </View>
              </If>
              <If when={sourceTree().favorites.length > 0}>
                <View style={{ flexDirection: "column", gap: 2 }}>
                  <Text style={textStyle("caption", "muted-foreground", "600")}>{"收藏"}</Text>
                  <Each of={sourceTree().favorites} key={(d) => d.path}>
                    {(d) => (
                      <View
                        testID={"import-tree-fav-" + d().path}
                        accessible
                        role="button"
                        accessibilityLabel={d().name}
                        onPress={() => selectSourcePath(d().path)}
                        style={{
                          minHeight: 24,
                          paddingHorizontal: 6,
                          flexDirection: "row",
                          alignItems: "center",
                          gap: 4,
                          borderRadius: RADIUS.inner,
                          backgroundColor: pathsEqual(source(), d().path) ? token("selection") : "transparent",
                        }}
                        hoverStyle={{ backgroundColor: token("accent") }}
                      >
                        <Icon name="folder" size={11} color={token("muted-foreground")} />
                        <Text style={[textStyle("caption", "foreground"), { flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }]}>
                          {d().name}
                        </Text>
                      </View>
                    )}
                  </Each>
                </View>
              </If>
              <If when={sourceTree().currentDir != null}>
                <View style={{ flexDirection: "column", gap: 2 }}>
                  <Text style={textStyle("caption", "muted-foreground", "600")}>{"当前目录"}</Text>
                  <View
                    testID="import-tree-current"
                    accessible
                    role="button"
                    accessibilityLabel={baseNameOf(sourceTree().currentDir!) || sourceTree().currentDir!}
                    onPress={() => selectSourcePath(sourceTree().currentDir!)}
                    style={{
                      minHeight: 24,
                      paddingHorizontal: 6,
                      flexDirection: "row",
                      alignItems: "center",
                      gap: 4,
                      borderRadius: RADIUS.inner,
                      backgroundColor: pathsEqual(source(), sourceTree().currentDir) ? token("selection") : "transparent",
                    }}
                    hoverStyle={{ backgroundColor: token("accent") }}
                  >
                    <Icon name="folderOpen" size={11} color={token("muted-foreground")} />
                    <Text style={[textStyle("caption", "foreground"), { flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }]}>
                      {baseNameOf(sourceTree().currentDir!) || sourceTree().currentDir!}
                    </Text>
                  </View>
                </View>
              </If>
              <If when={sourceTree().recents.length > 0}>
                <View style={{ flexDirection: "column", gap: 2 }}>
                  <Text style={textStyle("caption", "muted-foreground", "600")}>{"最近"}</Text>
                  <Each of={sourceTree().recents} key={(d) => d.path}>
                    {(d) => (
                      <View
                        testID={"import-tree-recent-" + d().path}
                        accessible
                        role="button"
                        accessibilityLabel={d().name}
                        onPress={() => selectSourcePath(d().path)}
                        style={{
                          minHeight: 24,
                          paddingHorizontal: 6,
                          flexDirection: "row",
                          alignItems: "center",
                          gap: 4,
                          borderRadius: RADIUS.inner,
                          backgroundColor: pathsEqual(source(), d().path) ? token("selection") : "transparent",
                        }}
                        hoverStyle={{ backgroundColor: token("accent") }}
                      >
                        <Icon name="folder" size={11} color={token("muted-foreground")} />
                        <Text style={[textStyle("caption", "muted-foreground"), { flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }]}>
                          {d().name}
                        </Text>
                      </View>
                    )}
                  </Each>
                </View>
              </If>
            </View>
          </If>
        </Scroll>

        <Separator orientation="vertical" style={{ width: HAIRLINE, backgroundColor: token("border") }} />

        {/* 中栏：暗房照片接触印相网格 */}
        <View style={{ flex: 1, minWidth: 0, minHeight: 0, flexDirection: "column", backgroundColor: token("zone-a-well") }}>
          {/* 顶部筛选栏 */}
          <View
            style={{
              flexDirection: "column",
              gap: 4,
              paddingHorizontal: 10,
              paddingVertical: 6,
              flexShrink: 0,
              backgroundColor: token("pitta-title-bar"),
              borderBottomWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("border"),
            }}
          >
            <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6, flexWrap: "wrap" }}>
              <View testID="import-format-filters" style={{ flexDirection: "row", alignItems: "center", gap: 2, flexWrap: "wrap" }}>
                <Button
                  testID="import-format-filter-all"
                  label={"全部 " + String(formatCounts().all)}
                  variant={formatFilter() === "all" ? "secondary" : "ghost"}
                  size="sm"
                  onPress={() => formatFilter.set("all")}
                />
                <Button
                  testID="import-format-filter-jpeg"
                  label={"JPEG " + String(formatCounts().jpeg)}
                  variant={formatFilter() === "jpeg" ? "secondary" : "ghost"}
                  size="sm"
                  onPress={() => formatFilter.set("jpeg")}
                />
                <Button
                  testID="import-format-filter-raw"
                  label={"RAW " + String(formatCounts().raw)}
                  variant={formatFilter() === "raw" ? "secondary" : "ghost"}
                  size="sm"
                  onPress={() => formatFilter.set("raw")}
                />
                <Button
                  testID="import-format-filter-video"
                  label={"视频 " + String(formatCounts().video)}
                  variant={formatFilter() === "video" ? "secondary" : "ghost"}
                  size="sm"
                  onPress={() => formatFilter.set("video")}
                />
              </View>
              <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexWrap: "wrap" }}>
                <Button
                  testID="import-hide-duplicates"
                  label={hideDuplicates() ? "隐藏重复：开" : "隐藏重复：关"}
                  variant={hideDuplicates() ? "secondary" : "ghost"}
                  size="sm"
                  onPress={() => hideDuplicates.set(!hideDuplicates())}
                />
                <If when={duplicateCount() > 0}>
                  <Badge testID="import-duplicate-count" label={"重复 " + String(duplicateCount())} tone="warning" />
                </If>
                <Button testID="import-grid-refresh" label="刷新" variant="ghost" size="sm" onPress={() => refreshPreview()} />
              </View>
            </View>
            <If when={grid().previewOpen && showDateBucketBar()}>
              <View
                testID="import-date-buckets"
                style={{ flexDirection: "row", alignItems: "center", gap: 2, flexWrap: "wrap" }}
              >
                <Button
                  testID="import-date-bucket-all"
                  label={"全部 " + String(grid().items.length)}
                  variant={dateFilter() === "all" ? "secondary" : "ghost"}
                  size="sm"
                  onPress={() => dateFilter.set("all")}
                />
                <If when={unimportedCount() > 0}>
                  <Button
                    testID="import-date-bucket-new"
                    label={"未导入 " + String(unimportedCount())}
                    variant={dateFilter() === "new" ? "secondary" : "ghost"}
                    size="sm"
                    onPress={() => dateFilter.set("new")}
                  />
                </If>
                <Each of={dateBuckets()} key={(b) => b.date}>
                  {(b) => (
                    <Button
                      testID={"import-date-bucket-" + b().date}
                      label={b().date + " (" + String(b().count) + ")"}
                      variant={dateFilter() === b().date ? "secondary" : "ghost"}
                      size="sm"
                      onPress={() => dateFilter.set(b().date)}
                    />
                  )}
                </Each>
              </View>
            </If>
          </View>

          {/* 主网格区 */}
          <If
            when={grid().previewOpen}
            else={
              <View style={{ flex: 1, minHeight: 0, alignItems: "center", justifyContent: "center", gap: 8, padding: 16 }}>
                <Text style={textStyle("caption", "muted-foreground")}>
                  {source().trim().length > 0 ? source().trim() : "未选择来源目录"}
                </Text>
                <Button
                  label="预览网格"
                  variant="secondary"
                  size="sm"
                  onPress={() => toggleGrid()}
                />
              </View>
            }
          >
            <View testID="import-grid" style={{ flex: 1, minHeight: 0, flexDirection: "column" }}>
              <If when={scanning() && visibleGridEntries().length === 0}>
                <View testID="import-grid-scanning" style={{ flex: 1, alignItems: "center", justifyContent: "center" }}>
                  <Text style={textStyle("caption", "muted-foreground")}>{"正在扫描…"}</Text>
                </View>
              </If>
              <If when={!scanning() && visibleGridEntries().length === 0}>
                <View testID="import-grid-empty" style={{ flex: 1, alignItems: "center", justifyContent: "center" }}>
                  <Text style={textStyle("caption", "muted-foreground")}>{"暂无预览"}</Text>
                </View>
              </If>
              <If when={visibleGridEntries().length > 0}>
                <Scroll
                  testID="import-grid-scroll"
                  style={{ flex: 1, minHeight: 0 }}
                  contentStyle={{ flexDirection: "row", flexWrap: "wrap", padding: 10, gap: 8 }}
                >
                  <Each of={visibleGridEntries()} key={(entry) => entry.item.path}>
                    {(entry) => {
                      const item = () => entry().item;
                      const idx = () => entry().originalIndex;
                      const selected = () => grid().selectedPaths.includes(item().path);
                      const focused = () => grid().focusIndex === idx();
                      const hasPairedRaw = () => item().pairedRawPath != null && item().pairedRawPath !== "";
                      return (
                        <View
                          testID={"import-grid-item-" + idx()}
                          accessible
                          role="checkbox"
                          accessibilityLabel={item().name}
                          accessibilityState={{ checked: selected() }}
                          focusable
                          onPress={(e) => {
                            const visIndices = visibleGridEntries().map((x) => x.originalIndex);
                            toggleImportGridSelectionAt(idx(), {
                              shift: e?.modifiers?.shift === true,
                              visibleIndices: visIndices,
                            });
                          }}
                          style={{
                            position: "relative",
                            width: 142,
                            padding: 4,
                            gap: 4,
                            borderRadius: RADIUS.inner,
                            backgroundColor: selected() ? token("selection") : token("card"),
                            borderWidth: HAIRLINE,
                            borderStyle: "solid",
                            borderColor: selected() ? token("primary") : focused() ? token("ring") : token("border"),
                            opacity: entry().isDup ? 0.48 : selected() ? 1 : 0.62,
                            boxShadow: selected() ? cardShadow() : undefined,
                          }}
                        >
                          <If when={item().thumb != null && item().thumb !== ""}>
                            <Image
                              testID={"import-grid-thumb-" + idx()}
                              src={item().thumb!}
                              style={{ width: "100%", height: 94, borderRadius: 2, objectFit: "contain", backgroundColor: token("zone-a-well") }}
                            />
                          </If>
                          <If when={item().thumb == null || item().thumb === ""}>
                            <View
                              style={{
                                width: "100%",
                                height: 94,
                                borderRadius: 2,
                                alignItems: "center",
                                justifyContent: "center",
                                backgroundColor: token("zone-a-well"),
                              }}
                            >
                              <Text style={textStyle("caption", "muted-foreground")}>
                                {item().isVideo ? "视频" : "图片"}
                              </Text>
                            </View>
                          </If>
                          <View
                            accessible={false}
                            style={{
                              position: "absolute",
                              top: 7,
                              left: 7,
                              flexDirection: "row",
                              alignItems: "center",
                              gap: 3,
                            }}
                          >
                            <If when={entry().isDup}>
                              <View
                                style={{
                                  paddingHorizontal: 4,
                                  borderRadius: 2,
                                  backgroundColor: token("zone-a-badge-bg"),
                                }}
                              >
                                <Text style={{ fontSize: TEXT.caption, color: token("zone-a-badge-fg") }}>{"重复"}</Text>
                              </View>
                            </If>
                            <If when={hasPairedRaw()}>
                              <View
                                testID={"import-grid-rawpair-" + idx()}
                                style={{
                                  paddingHorizontal: 4,
                                  borderRadius: 2,
                                  backgroundColor: token("zone-a-badge-bg"),
                                }}
                              >
                                <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("zone-a-badge-fg") }}>{"RAW+J"}</Text>
                              </View>
                            </If>
                          </View>
                          <View
                            accessible={false}
                            style={{
                              position: "absolute",
                              top: 7,
                              right: 7,
                              width: 16,
                              height: 16,
                              borderRadius: RADIUS.pill,
                              backgroundColor: selected() ? token("primary") : token("zone-a-badge-bg"),
                              borderWidth: selected() ? 0 : 1,
                              borderStyle: "solid",
                              borderColor: token("zone-a-badge-fg"),
                              alignItems: "center",
                              justifyContent: "center",
                            }}
                          >
                            <If when={selected()}>
                              <Icon name="check" size={10} color={token("primary-foreground")} />
                            </If>
                          </View>
                          <Text style={{ fontSize: TEXT.caption, color: token("foreground"), numberOfLines: 1, textOverflow: "ellipsis" }}>
                            {item().name}
                          </Text>
                        </View>
                      );
                    }}
                  </Each>
                </Scroll>
              </If>
            </View>
          </If>

          {/* 底部选择工具条 */}
          <View
            style={{
              height: 34,
              paddingHorizontal: 10,
              flexDirection: "row",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 6,
              flexShrink: 0,
              backgroundColor: token("pitta-title-bar"),
              borderTopWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("border"),
            }}
          >
            <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
              <Button
                testID="import-grid-select-all"
                label="全选"
                variant="ghost"
                size="sm"
                onPress={() => selectAllImportGrid(hasActiveGridFilter() ? visibleGridEntries().map((e) => e.item.path) : undefined)}
              />
              <Button
                testID="import-grid-clear"
                label="清空"
                variant="ghost"
                size="sm"
                onPress={() => clearImportGridSelection(hasActiveGridFilter() ? visibleGridEntries().map((e) => e.item.path) : undefined)}
              />
              <Button
                testID="import-grid-invert"
                label="反选"
                variant="ghost"
                size="sm"
                onPress={() => invertImportGridSelection(hasActiveGridFilter() ? visibleGridEntries().map((e) => e.item.path) : undefined)}
              />
              <Separator orientation="vertical" style={{ width: HAIRLINE, height: 14, backgroundColor: token("border") }} />
              <Text testID="import-grid-count" style={textStyle("caption", "muted-foreground")}>
                {"已选 " + grid().selectedPaths.length + " / " + grid().items.length + " 项"}
              </Text>
            </View>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
              <Button
                testID="import-open"
                label="打开该目录"
                variant="ghost"
                size="sm"
                disabled={!canOpenDirectory() || source().trim().length === 0}
                hint={canOpenDirectory() ? undefined : missingCommandHint("TaskApi.openDirectory")}
                onPress={() => openPicked()}
              />
              <Button
                testID="import-grid-toggle"
                label={grid().previewOpen ? "收起预览" : "预览网格"}
                variant={grid().previewOpen ? "secondary" : "ghost"}
                size="sm"
                onPress={() => toggleGrid()}
              />
            </View>
          </View>
        </View>

        <Separator orientation="vertical" style={{ width: HAIRLINE, backgroundColor: token("border") }} />

        {/* 右栏：检查器 */}
        <Scroll
          style={{ width: 268, flexShrink: 0, backgroundColor: token("card") }}
          contentStyle={{ flexDirection: "column" }}
        >
          {/* 文件处理 */}
          <View style={{ flexDirection: "column", padding: 12, gap: 8 }}>
            <Text style={textStyle("caption", "muted-foreground", "600")}>{"文件处理"}</Text>
            <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6, flexWrap: "wrap" }}>
              <Button
                testID="import-skip-duplicates"
                label={skipDuplicates() ? "跳过重复：开" : "跳过重复：关"}
                variant={skipDuplicates() ? "secondary" : "ghost"}
                size="sm"
                onPress={() => {
                  userTouchedForm = true;
                  skipDuplicates.set(!skipDuplicates());
                }}
              />
              <If when={mode() !== "add"}>
                <CompactCheckSwitch
                  testID="import-pair-raw"
                  label="RAW+XMP 成对"
                  checked={pairRawAndXmp()}
                  onChange={(next) => {
                    userTouchedForm = true;
                    pairRawAndXmp.set(next);
                  }}
                />
              </If>
            </View>
            <If when={mode() !== "add"}>
              <View style={{ flexDirection: "column", gap: 4 }}>
                <FieldLabel label="冲突处理" />
                <OptionChips
                  testID="import-conflict"
                  value={conflict()}
                  options={CONFLICT_OPTIONS}
                  ariaLabel="冲突处理"
                  onChange={(value) => {
                    userTouchedForm = true;
                    conflict.set(value);
                  }}
                />
              </View>
            </If>
            <View
              testID="import-post-actions"
              style={{ flexDirection: "row", alignItems: "center", gap: 10, flexWrap: "wrap" }}
            >
              <If when={mode() !== "add"}>
                <CompactCheckSwitch
                  testID="import-auto-open"
                  label="完成后打开"
                  checked={autoOpenDestination()}
                  onChange={(next) => {
                    userTouchedForm = true;
                    autoOpenDestination.set(next);
                  }}
                />
              </If>
              <CompactCheckSwitch
                testID="import-auto-recognize"
                label="自动识别鸟种"
                checked={autoRecognize()}
                onChange={(next) => {
                  userTouchedForm = true;
                  autoRecognize.set(next);
                }}
              />
            </View>
          </View>

          <If when={mode() !== "add"}>
            <Separator style={{ height: HAIRLINE, backgroundColor: token("border") }} />

            {/* 文件重命名 */}
            <View style={{ flexDirection: "column", padding: 12, gap: 6 }}>
              <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 4, flexWrap: "wrap" }}>
                <Text style={textStyle("caption", "muted-foreground", "600")}>{"文件重命名"}</Text>
                <View testID="import-template-presets" style={{ flexDirection: "row", alignItems: "center", gap: 2, flexWrap: "wrap" }}>
                  <Each of={TEMPLATE_PRESETS} key={(p) => p.id}>
                    {(p) => (
                      <Button
                        testID={"import-template-preset-" + p().id}
                        label={p().label}
                        variant={template().trim() === p().value ? "secondary" : "ghost"}
                        size="sm"
                        onPress={() => {
                          userTouchedForm = true;
                          template.set(p().value);
                        }}
                      />
                    )}
                  </Each>
                </View>
              </View>
              <DialogInput
                testID="import-template"
                label="命名模板"
                value={template()}
                placeholder="{date}_{name}_{seq:3}"
                invalid={templateError() !== ""}
                onChange={(value) => {
                  userTouchedForm = true;
                  template.set(value);
                }}
              />
              <ValidationMessage testID="import-template-error" error={templateError()} />
            </View>

            <Separator style={{ height: HAIRLINE, backgroundColor: token("border") }} />

            {/* 目标位置 */}
            <View style={{ flexDirection: "column", padding: 12, gap: 6 }}>
              <Text style={textStyle("caption", "muted-foreground", "600")}>{"目标位置"}</Text>
              <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                <View style={{ flex: 1, minWidth: 0 }}>
                  <DialogInput
                    testID="import-dest"
                    label="目标目录"
                    value={dest()}
                    placeholder="目标目录路径"
                    invalid={destError() !== ""}
                    onChange={(value) => {
                      userTouchedForm = true;
                      dest.set(value);
                      message.set("");
                    }}
                  />
                </View>
                <Button testID="import-dest-pick" label="选择" variant="secondary" size="sm" onPress={() => { pickDest().catch(() => {}); }} />
              </View>
              <ValidationMessage testID="import-dest-error" error={destError()} />

              <If when={recentDestinations().length > 0}>
                <View testID="import-recent-dests" style={{ flexDirection: "row", alignItems: "center", gap: 2, flexWrap: "wrap" }}>
                  <Each of={recentDestinations().slice(0, 4)} key={(p) => p}>
                    {(p, idx) => {
                      const active = () => pathsEqual(dest(), p());
                      return (
                        <Button
                          testID={"import-recent-dest-" + String(idx())}
                          label={baseNameOf(p()) || p()}
                          hint={p()}
                          variant={active() ? "primary" : "ghost"}
                          size="sm"
                          onPress={() => {
                            userTouchedForm = true;
                            dest.set(p());
                            message.set("");
                          }}
                        />
                      );
                    }}
                  </Each>
                </View>
              </If>

              <FieldLabel label="子目录归档" />
              <OptionChips
                testID="import-subdir-rule"
                value={subdirRule()}
                options={SUBDIR_OPTIONS}
                ariaLabel="子目录归档"
                onChange={(value) => {
                  userTouchedForm = true;
                  subdirRule.set(value);
                }}
              />

              <If when={source().trim().length > 0 || grid().items.length > 0}>
                {() => (
                  <View style={{ flexDirection: "column", gap: 2, paddingTop: 2 }}>
                    <Text style={textStyle("caption", "muted-foreground")}>{"路径示例"}</Text>
                    <Text
                      testID="import-plan-sample"
                      style={[
                        textStyle("caption", "foreground"),
                        { numberOfLines: 2, textOverflow: "ellipsis" },
                      ]}
                    >
                      {effectivePlan().sampleDestination ?? "-"}
                    </Text>
                  </View>
                )}
              </If>
            </View>
          </If>
        </Scroll>
      </View>
    </DialogFrame>
  );
}
