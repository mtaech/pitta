// 左栏资源与视图：打开文件夹、快捷视图计数、存储设备、当前目录（锚定多级目录树）、收藏目录与最近打开。
// 目录数据来自 StateApi.directories() 与 StateApi.listSubdirs()；点击目录项按上下文决定是否更新 recent_dirs。
import { Scroll, Text, View, signal, token, effect, untracked } from "nsh";
import { StateApi, TaskApi } from "pitta-native";
import { Badge, Button, EmptyState, Icon, IconButton } from "../../kit";
import { HAIRLINE, RADIUS } from "../../kit/tokens";
import { pickFolderDialog } from "../folderPicker";
import {
  baseNameOf,
  dirNameOf,
  isDestSameOrInside,
  isUncPath,
  isWindowsDrivePath,
  normalizePathForCompare,
  pathsEqual,
} from "../pathUtils";
import { cardSurface, insetSurface, shellFocus, textStyle } from "../style";
import { getBuiltinHostApi } from "../plugins/hostApi";
import { shellUi, type Snapshot } from "../state";
import { readBusSnapshot, subscribeStateBus } from "../stateBus";
import { dispatchState } from "../zones/commands";
import { readSettings } from "../dialogs/api";
import { setPendingImportSource } from "../dialogs/ImportDialog";

/** 目录条目：StateApi.directories() 与 StateApi.listSubdirs() 列表项。 */
export type DirEntry = { name: string; path: string; hasSubdirs?: boolean };

/** 可移动存储设备条目。 */
export type RemovableDrive = {
  path: string;
  label: string;
  isReadOnly: boolean;
  availableBytes?: number | null;
  totalBytes?: number | null;
  dcimPath?: string | null;
  volumeId?: string;
};

/** 快捷视图计数摘要。 */
export type SmartCounts = {
  all: number;
  pick: number;
  review: number;
  unrecognized: number;
  lifer: number;
  protected: number;
  inFlight: number;
};

/** 左栏目录数据：StateApi.directories() 的返回形状。 */
export type Directories = {
  currentDir: string | null;
  subdirs: DirEntry[];
  favorites: DirEntry[];
  recents: DirEntry[];
  removableDrives: RemovableDrive[];
  smartCounts: SmartCounts;
};

const EMPTY_SMART_COUNTS: SmartCounts = {
  all: 0,
  pick: 0,
  review: 0,
  unrecognized: 0,
  lifer: 0,
  protected: 0,
  inFlight: 0,
};

const EMPTY_DIRECTORIES: Directories = {
  currentDir: null,
  subdirs: [],
  favorites: [],
  recents: [],
  removableDrives: [],
  smartCounts: EMPTY_SMART_COUNTS,
};

const MAX_TREE_DEPTH = 6;

function numOr0(v: unknown): number {
  return typeof v === "number" && Number.isFinite(v) ? v : 0;
}

function isPromiseLike(value: unknown): value is PromiseLike<unknown> {
  return value != null && typeof value === "object" && typeof (value as { then?: unknown }).then === "function";
}

function pathKey(raw: string): string {
  const norm = normalizePathForCompare(raw);
  if (isWindowsDrivePath(norm) || isUncPath(norm)) return norm.toLowerCase();
  return norm;
}

function ancestorsFromRootToParent(root: string, target: string): string[] {
  if (!isDestSameOrInside(root, target) || pathsEqual(root, target)) return [];
  const chain: string[] = [];
  let cur = dirNameOf(target);
  let guard = 0;
  while (cur != null && guard < 32 && isDestSameOrInside(root, cur)) {
    chain.push(cur);
    if (pathsEqual(cur, root)) break;
    const next = dirNameOf(cur);
    if (next == null || pathsEqual(next, cur)) break;
    cur = next;
    guard += 1;
  }
  chain.reverse();
  return chain;
}

function normalizeDirEntries(value: unknown): DirEntry[] {
  if (!Array.isArray(value)) return [];
  const out: DirEntry[] = [];
  for (const item of value) {
    if (item == null || typeof item !== "object") continue;
    const e = item as { name?: unknown; path?: unknown; hasSubdirs?: unknown };
    if (typeof e.path !== "string" || e.path.length === 0) continue;
    const path = e.path;
    const name = typeof e.name === "string" && e.name.length > 0 ? e.name : path;
    const entry: DirEntry = { name, path };
    if (typeof e.hasSubdirs === "boolean") {
      entry.hasSubdirs = e.hasSubdirs;
    }
    out.push(entry);
  }
  return out;
}

function normalizeDrives(value: unknown): RemovableDrive[] {
  if (!Array.isArray(value)) return [];
  const out: RemovableDrive[] = [];
  for (const item of value) {
    if (item == null || typeof item !== "object") continue;
    const d = item as Record<string, unknown>;
    if (typeof d.path !== "string" || d.path.length === 0) continue;
    out.push({
      path: d.path,
      label: typeof d.label === "string" && d.label.length > 0 ? d.label : d.path,
      isReadOnly: d.isReadOnly === true,
      availableBytes: typeof d.availableBytes === "number" && Number.isFinite(d.availableBytes) ? d.availableBytes : null,
      totalBytes: typeof d.totalBytes === "number" && Number.isFinite(d.totalBytes) ? d.totalBytes : null,
      dcimPath: typeof d.dcimPath === "string" && d.dcimPath.trim().length > 0 ? d.dcimPath.trim() : null,
      volumeId: typeof d.volumeId === "string" && d.volumeId.length > 0 ? d.volumeId : undefined,
    });
  }
  return out;
}

function normalizeSmartCounts(raw: unknown): SmartCounts {
  if (raw == null || typeof raw !== "object") return { ...EMPTY_SMART_COUNTS };
  const s = raw as Record<string, unknown>;
  return {
    all: numOr0(s.all),
    pick: numOr0(s.pick),
    review: numOr0(s.review),
    unrecognized: numOr0(s.unrecognized),
    lifer: numOr0(s.lifer),
    protected: numOr0(s.protected),
    inFlight: numOr0(s.inFlight),
  };
}

function formatCapacity(bytes: number | null | undefined): string | null {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes < 0) return null;
  const gb = bytes / (1024 * 1024 * 1024);
  if (gb >= 1) return gb.toFixed(gb >= 100 ? 0 : 1) + " GB 可用";
  const mb = bytes / (1024 * 1024);
  return mb.toFixed(0) + " MB 可用";
}

/** 把 StateApi.directories() 的原始值规范化为 Directories，缺字段时回落空集合。 */
export function normalizeDirectories(raw: unknown): Directories {
  const obj = raw != null && typeof raw === "object" ? (raw as Record<string, unknown>) : {};
  return {
    currentDir: typeof obj.currentDir === "string" && obj.currentDir.length > 0 ? obj.currentDir : null,
    subdirs: normalizeDirEntries(obj.subdirs),
    favorites: normalizeDirEntries(obj.favorites),
    recents: normalizeDirEntries(obj.recents),
    removableDrives: normalizeDrives(obj.removableDrives),
    smartCounts: normalizeSmartCounts(obj.smartCounts),
  };
}

/** 读取当前左栏目录数据；桥暂不可用或抛错时返回空集合。 */
export function readDirectories(): Directories {
  try {
    const api = StateApi as unknown as { directories?: () => unknown };
    if (typeof api.directories !== "function") return EMPTY_DIRECTORIES;
    const raw = api.directories();
    if (isPromiseLike(raw)) return EMPTY_DIRECTORIES;
    return normalizeDirectories(raw);
  } catch {
    return EMPTY_DIRECTORIES;
  }
}

function parseListSubdirsPayload(raw: unknown): DirEntry[] | null {
  if (raw == null || typeof raw !== "object") return null;
  const obj = raw as { ok?: unknown; subdirs?: unknown };
  if (obj.ok !== true) return null;
  return normalizeDirEntries(obj.subdirs);
}

/** 读取指定目录的直接子目录列表（同时兼容同步原生桥与 nsh/test 异步函数替身）；不可读时返回 null。 */
function fetchSubdirsFor(path: string, onLoaded: (entries: DirEntry[]) => void): void {
  try {
    const api = StateApi as unknown as { listSubdirs?: (p: string) => unknown };
    if (typeof api.listSubdirs !== "function") return;
    const raw = api.listSubdirs(path);
    if (isPromiseLike(raw)) {
      void raw.then(
        (resolved) => {
          const parsed = parseListSubdirsPayload(resolved);
          if (parsed != null) onLoaded(parsed);
        },
        () => {},
      );
      return;
    }
    const parsed = parseListSubdirsPayload(raw);
    if (parsed != null) onLoaded(parsed);
  } catch {
    // 忽略桥异常
  }
}

/** 用 TaskApi.openDirectory 打开并扫描目录（携带 recursive 与可选 recordRecent 设置）；失败时返回 `{ ok: false }`。 */
export function openDirectory(path: string, recursive?: boolean, recordRecent?: boolean): unknown {
  try {
    const rec = recursive ?? readSettings().includeSubdirectories;
    const payload: Record<string, unknown> = { path, recursive: rec };
    if (typeof recordRecent === "boolean") {
      payload.recordRecent = recordRecent;
    }
    return TaskApi.openDirectory(JSON.stringify(payload));
  } catch {
    return { ok: false };
  }
}

/** 安全刷新可移动设备列表（兼容缺少方法的测试 stub）。 */
export function refreshRemovableDrives(): unknown {
  try {
    const api = TaskApi as unknown as { refreshRemovableDrives?: () => unknown };
    if (typeof api.refreshRemovableDrives === "function") return api.refreshRemovableDrives();
  } catch {
    // 忽略
  }
  return { ok: false };
}

type TreeNodeItem = {
  name: string;
  path: string;
  depth: number;
  hasSubdirs: boolean;
  expanded: boolean;
};

/** 锚定目录树节点行：左侧 20×24 展开槽位与中间打开目录按钮严格分离，右侧为独立收藏按钮。 */
function TreeDirRow(props: {
  node: TreeNodeItem;
  current: boolean;
  favorite: boolean;
  onToggleExpand: (path: string) => void;
  onSelectFolder: (node: TreeNodeItem) => void;
  onToggleFavorite: (path: string) => void;
}) {
  const canExpand = () => props.node.hasSubdirs && props.node.depth < MAX_TREE_DEPTH;
  const labelTestID = () => (props.node.depth === 0 ? "left-current-dir" : "left-subdir-" + props.node.path);

  return (
    <View
      style={{
        flexDirection: "row",
        alignItems: "center",
        gap: 2,
        height: 28,
        paddingLeft: props.node.depth * 14,
        paddingRight: 2,
        borderRadius: RADIUS.inner,
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: props.current ? token("border") : "transparent",
        backgroundColor: props.current ? token("selection") : "transparent",
      }}
      hoverStyle={{ backgroundColor: props.current ? token("selection") : token("accent") }}
    >
      <If
        when={canExpand()}
        else={
          <View
            style={{
              width: 20,
              height: 24,
              alignItems: "center",
              justifyContent: "center",
              flexShrink: 0,
            }}
          >
            <Icon name="folder" size={12} color={props.current ? token("primary") : token("muted-foreground")} />
          </View>
        }
      >
        {() => (
          <View
            testID={"left-tree-toggle-" + props.node.path}
            accessible
            role="button"
            focusable
            accessibilityLabel={(props.node.expanded ? "收起 " : "展开 ") + props.node.name}
            accessibilityState={{ expanded: props.node.expanded }}
            onPress={() => props.onToggleExpand(props.node.path)}
            style={{
              width: 20,
              height: 24,
              alignItems: "center",
              justifyContent: "center",
              borderRadius: RADIUS.inner,
              flexShrink: 0,
            }}
            hoverStyle={{ backgroundColor: token("pitta-button-hover") }}
            focusStyle={shellFocus()}
          >
            <Icon
              name={props.node.expanded ? "chevronDown" : "chevronRight"}
              size={12}
              color={props.current ? token("primary") : token("muted-foreground")}
            />
          </View>
        )}
      </If>

      <View
        testID={labelTestID()}
        accessible
        role="button"
        accessibilityLabel={props.node.name}
        accessibilityState={{ selected: props.current }}
        focusable
        onPress={() => props.onSelectFolder(props.node)}
        style={{
          flex: 1,
          minWidth: 0,
          height: 24,
          flexDirection: "row",
          alignItems: "center",
          paddingHorizontal: 4,
          borderRadius: RADIUS.inner,
        }}
        focusStyle={shellFocus()}
      >
        <Text
          style={[
            { flexShrink: 1, minWidth: 0, lineHeight: 18, numberOfLines: 1, textOverflow: "ellipsis" },
            textStyle("label", props.current ? "foreground" : "muted-foreground", props.current ? "600" : "400"),
          ]}
        >
          {props.node.name}
        </Text>
      </View>

      <View
        testID={"left-fav-toggle-" + props.node.path}
        accessible
        role="button"
        focusable
        accessibilityLabel={props.favorite ? "取消收藏" : "收藏目录"}
        onPress={() => props.onToggleFavorite(props.node.path)}
        style={{ width: 22, height: 22, alignItems: "center", justifyContent: "center", borderRadius: RADIUS.inner, flexShrink: 0 }}
        hoverStyle={{ backgroundColor: token("pitta-button-hover") }}
      >
        <Text style={{ fontSize: 12, lineHeight: 14, color: props.favorite ? token("color-rating") : token("muted-foreground") }}>
          {props.favorite ? "★" : "☆"}
        </Text>
      </View>
    </View>
  );
}

/** 平铺目录行（收藏目录 / 最近打开）：使用文件夹图标（无误导性的展开箭头），固定 28px 行高与透明/实线同宽边框消除点击抖动。 */
function DirRow(props: {
  entry: DirEntry;
  current: boolean;
  testID: string;
  onOpen: (path: string) => void;
  favorite?: boolean;
  onToggleFavorite?: (path: string) => void;
  onRemoveRecent?: (path: string) => void;
}) {
  return (
    <View
      style={{
        flexDirection: "row",
        alignItems: "center",
        gap: 2,
        height: 28,
        paddingRight: 2,
        borderRadius: RADIUS.inner,
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: props.current ? token("border") : "transparent",
        backgroundColor: props.current ? token("selection") : "transparent",
      }}
      hoverStyle={{ backgroundColor: props.current ? token("selection") : token("accent") }}
    >
      <View
        testID={props.testID}
        accessible
        role="button"
        accessibilityLabel={props.entry.name}
        accessibilityState={{ selected: props.current }}
        focusable
        onPress={() => props.onOpen(props.entry.path)}
        style={{
          flex: 1,
          minWidth: 0,
          flexDirection: "row",
          alignItems: "center",
          gap: 6,
          height: 24,
          paddingHorizontal: 6,
          borderRadius: RADIUS.inner,
        }}
        focusStyle={shellFocus()}
      >
        <Icon name="folder" size={12} color={props.current ? token("primary") : token("muted-foreground")} />
        <Text
          style={[
            { flexShrink: 1, minWidth: 0, lineHeight: 18, numberOfLines: 1, textOverflow: "ellipsis" },
            textStyle("label", props.current ? "foreground" : "muted-foreground", props.current ? "600" : "400"),
          ]}
        >
          {props.entry.name}
        </Text>
      </View>
      <If when={props.onToggleFavorite != null}>
        {() => (
          <View
            testID={"left-fav-toggle-" + props.entry.path}
            accessible
            role="button"
            focusable
            accessibilityLabel={props.favorite ? "取消收藏" : "收藏目录"}
            onPress={() => props.onToggleFavorite?.(props.entry.path)}
            style={{ width: 22, height: 22, alignItems: "center", justifyContent: "center", borderRadius: RADIUS.inner, flexShrink: 0 }}
            hoverStyle={{ backgroundColor: token("pitta-button-hover") }}
          >
            <Text style={{ fontSize: 12, lineHeight: 14, color: props.favorite ? token("color-rating") : token("muted-foreground") }}>
              {props.favorite ? "★" : "☆"}
            </Text>
          </View>
        )}
      </If>
      <If when={props.onRemoveRecent != null}>
        {() => (
          <View
            testID={"left-recent-remove-" + props.entry.path}
            accessible
            role="button"
            focusable
            accessibilityLabel="移除最近记录"
            onPress={() => props.onRemoveRecent?.(props.entry.path)}
            style={{ width: 22, height: 22, alignItems: "center", justifyContent: "center", borderRadius: RADIUS.inner, flexShrink: 0 }}
            hoverStyle={{ backgroundColor: token("pitta-button-hover") }}
          >
            <Icon name="close" size={12} color={token("muted-foreground")} />
          </View>
        )}
      </If>
    </View>
  );
}

/** 分区卡片：标题行固定 minHeight 20 确保有无 trailing 图标高度恒定，0.5px 边框 + 轻阴影勾勒区间与间隔。 */
function Section(props: { title: string; testID: string; first?: boolean; trailing?: any; children?: any }) {
  return (
    <View
      testID={props.testID}
      style={cardSurface({ padding: 8, gap: 4 })}
    >
      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 4, minHeight: 20 }}>
        <Text style={textStyle("caption", "foreground", "600")}>{props.title}</Text>
        {props.trailing}
      </View>
      {props.children}
    </View>
  );
}

function sameEntries(a: DirEntry[], b: DirEntry[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i].path !== b[i].path || a[i].name !== b[i].name || a[i].hasSubdirs !== b[i].hasSubdirs) return false;
  }
  return true;
}

function sameDrives(a: RemovableDrive[], b: RemovableDrive[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (
      a[i].path !== b[i].path ||
      a[i].label !== b[i].label ||
      a[i].isReadOnly !== b[i].isReadOnly ||
      a[i].dcimPath !== b[i].dcimPath ||
      a[i].volumeId !== b[i].volumeId ||
      a[i].availableBytes !== b[i].availableBytes
    ) {
      return false;
    }
  }
  return true;
}

function sameSmartCounts(a: SmartCounts, b: SmartCounts): boolean {
  return (
    a.all === b.all &&
    a.pick === b.pick &&
    a.review === b.review &&
    a.unrecognized === b.unrecognized &&
    a.lifer === b.lifer &&
    a.protected === b.protected &&
    a.inFlight === b.inFlight
  );
}

function sameDirectories(a: Directories, b: Directories): boolean {
  return (
    a.currentDir === b.currentDir &&
    sameEntries(a.subdirs, b.subdirs) &&
    sameEntries(a.favorites, b.favorites) &&
    sameEntries(a.recents, b.recents) &&
    sameDrives(a.removableDrives, b.removableDrives) &&
    sameSmartCounts(a.smartCounts, b.smartCounts)
  );
}

type SmartViewId = "all" | "pick" | "review" | "unrecognized" | "lifer" | "protected";

const SMART_VIEWS: readonly { id: SmartViewId; label: string; countKey: keyof SmartCounts }[] = [
  { id: "all", label: "全部", countKey: "all" },
  { id: "pick", label: "入选", countKey: "pick" },
  { id: "review", label: "待复核", countKey: "review" },
  { id: "unrecognized", label: "未识别", countKey: "unrecognized" },
  { id: "lifer", label: "个人新种", countKey: "lifer" },
  { id: "protected", label: "重点保护", countKey: "protected" },
];

function LeftExplorerPanelActive() {
  const initialDirs = readDirectories();
  const initialRoot = initialDirs.currentDir;
  const dirs = signal<Directories>(initialDirs);
  const treeRoot = signal<string | null>(initialRoot);
  const expandedPaths = signal<Record<string, boolean>>(
    initialRoot != null ? { [pathKey(initialRoot)]: true } : {},
  );
  const childrenMap = signal<Record<string, DirEntry[]>>(
    initialRoot != null ? { [pathKey(initialRoot)]: initialDirs.subdirs } : {},
  );
  const activeFilter = signal<string>(readBusSnapshot()?.quickFilter ?? "all");
  const opening = signal(false);
  const smartOpen = signal(true);
  let lastObservedCurrentDir: string | null = initialRoot;

  const setChildrenFor = (dirPath: string, entries: DirEntry[]) => {
    const k = pathKey(dirPath);
    const prev = childrenMap()[k];
    if (prev != null && sameEntries(prev, entries)) return;
    childrenMap.set({ ...childrenMap(), [k]: entries });
  };

  const ensureChildrenLoaded = (dirPath: string) => {
    fetchSubdirsFor(dirPath, (entries) => {
      setChildrenFor(dirPath, entries);
    });
  };

  const anchorTreeTo = (nextRoot: string, keepExpandedChild?: string | null) => {
    const rootKey = pathKey(nextRoot);
    const nextExp: Record<string, boolean> = { [rootKey]: true };
    if (keepExpandedChild != null) {
      for (const [k, v] of Object.entries(expandedPaths())) {
        if (v) nextExp[k] = true;
      }
      nextExp[pathKey(keepExpandedChild)] = true;
    }
    treeRoot.set(nextRoot);
    expandedPaths.set(nextExp);
    if (childrenMap()[rootKey] == null) {
      ensureChildrenLoaded(nextRoot);
    }
  };

  const syncDirs = () => {
    const next = readDirectories();
    if (!sameDirectories(dirs(), next)) {
      dirs.set(next);
    }
    if (next.currentDir != null) {
      setChildrenFor(next.currentDir, next.subdirs);
    }
    if (!pathsEqual(next.currentDir, lastObservedCurrentDir)) {
      lastObservedCurrentDir = next.currentDir;
      if (next.currentDir == null) {
        treeRoot.set(null);
        expandedPaths.set({});
        childrenMap.set({});
      } else {
        const curRoot = treeRoot();
        if (curRoot == null) {
          anchorTreeTo(next.currentDir);
        } else if (isDestSameOrInside(curRoot, next.currentDir)) {
          const ancestors = ancestorsFromRootToParent(curRoot, next.currentDir);
          if (ancestors.length > 0) {
            const prevExp = expandedPaths();
            let changed = false;
            const nextExp = { ...prevExp };
            for (const anc of ancestors) {
              const k = pathKey(anc);
              if (!nextExp[k]) {
                nextExp[k] = true;
                changed = true;
              }
              if (childrenMap()[k] == null) {
                ensureChildrenLoaded(anc);
              }
            }
            if (changed) expandedPaths.set(nextExp);
          }
        } else {
          const prevParent = dirNameOf(curRoot);
          const wasDirectChild = prevParent != null && pathsEqual(prevParent, next.currentDir);
          anchorTreeTo(next.currentDir, wasDirectChild ? curRoot : null);
        }
      }
    }
    const snap = readBusSnapshot();
    if (snap?.quickFilter != null && snap.quickFilter !== activeFilter()) {
      activeFilter.set(snap.quickFilter);
    }
  };

  effect(() => {
    if (initialRoot != null) {
      untracked(() => ensureChildrenLoaded(initialRoot));
    }
    const stop = subscribeStateBus(syncDirs, { domains: ["library", "config", "filter", "pipeline"] });
    return stop ?? undefined;
  });

  const current = () => dirs().currentDir;

  /** 从「打开文件夹」「存储设备」「收藏目录」或「最近打开」打开：重设 treeRoot 并按上下文控制是否重排 recent_dirs。 */
  const openExternalRoot = (path: string, recordRecent: boolean, recursiveOverride?: boolean) => {
    const alreadyActive = pathsEqual(path, current());
    anchorTreeTo(path);
    ensureChildrenLoaded(path);
    if (!alreadyActive) {
      openDirectory(path, recursiveOverride, recordRecent ? undefined : false);
    }
    dispatchState({ kind: "SetViewMode", mode: "grid" });
    syncDirs();
  };

  /** 仅原地展开/折叠树节点（绝不调用 openDirectory，绝不改变 currentDir）。 */
  const toggleTreeExpand = (path: string) => {
    const k = pathKey(path);
    const nextOpen = !expandedPaths()[k];
    expandedPaths.set({ ...expandedPaths(), [k]: nextOpen });
    if (nextOpen && childrenMap()[k] == null) {
      ensureChildrenLoaded(path);
    }
  };

  /** 点击目录树节点名称：若已选中则不重扫；否则以 recordRecent:false 打开并保持 treeRoot、父目录与兄弟目录完全锚定。 */
  const selectTreeFolder = (node: TreeNodeItem) => {
    if (pathsEqual(node.path, current())) {
      if (node.hasSubdirs && !node.expanded) {
        const k = pathKey(node.path);
        expandedPaths.set({ ...expandedPaths(), [k]: true });
        if (childrenMap()[k] == null) ensureChildrenLoaded(node.path);
      }
      return;
    }
    if (node.hasSubdirs) {
      const k = pathKey(node.path);
      if (!expandedPaths()[k]) {
        expandedPaths.set({ ...expandedPaths(), [k]: true });
      }
      ensureChildrenLoaded(node.path);
    }
    openDirectory(node.path, undefined, false);
    dispatchState({ kind: "SetViewMode", mode: "grid" });
    syncDirs();
  };

  const toggleFavorite = (path: string) => {
    dispatchState({ kind: "ToggleFavoriteDir", path });
    syncDirs();
  };

  const removeRecent = (path: string) => {
    dispatchState({ kind: "RemoveRecentDir", path });
    syncDirs();
  };

  const onSmartPress = (id: SmartViewId) => {
    if (id === "lifer" || id === "protected") {
      activeFilter.set(id);
      const host = getBuiltinHostApi();
      if (host != null) {
        host.openCenterView("species");
      } else {
        shellUi.view.set("species");
      }
      return;
    }
    activeFilter.set(id);
    dispatchState({ kind: "SetQuickFilter", filter: id });
    if (shellUi.view() !== "grid") {
      const host = getBuiltinHostApi();
      if (host != null) host.openCenterView("grid");
      else dispatchState({ kind: "SetViewMode", mode: "grid" });
    }
  };

  const pickAndOpen = async () => {
    if (opening()) return;
    opening.set(true);
    try {
      const folder = await pickFolderDialog({ title: "打开文件夹", initialDir: current() });
      if (folder != null) openExternalRoot(folder, true);
    } catch {
      // 用户取消或平台不支持文件夹选择
    } finally {
      opening.set(false);
    }
  };

  const visibleTreeNodes = (): TreeNodeItem[] => {
    const rootPath = treeRoot() ?? current();
    if (rootPath == null) return [];
    const exp = expandedPaths();
    const cmap = childrenMap();
    const out: TreeNodeItem[] = [];
    const visited = new Set<string>();

    const visit = (entry: DirEntry, depth: number) => {
      const k = pathKey(entry.path);
      if (visited.has(k)) return;
      visited.add(k);
      const knownChildren = cmap[k];
      const hasSubdirs = knownChildren != null ? knownChildren.length > 0 : entry.hasSubdirs === true;
      const isExpanded = hasSubdirs && depth < MAX_TREE_DEPTH && exp[k] === true;
      out.push({
        name: entry.name,
        path: entry.path,
        depth,
        hasSubdirs,
        expanded: isExpanded,
      });
      if (isExpanded && knownChildren != null) {
        for (const child of knownChildren) {
          visit(child, depth + 1);
        }
      }
    };

    visit({ name: baseNameOf(rootPath) || rootPath, path: rootPath }, 0);
    return out;
  };

  const isFavorite = (path: string) => dirs().favorites.some((d) => pathsEqual(d.path, path));
  const hasAny = () => {
    const d = dirs();
    return (
      d.currentDir != null ||
      d.subdirs.length > 0 ||
      d.favorites.length > 0 ||
      d.recents.length > 0 ||
      d.removableDrives.length > 0
    );
  };
  const same = (a: string, b: string) => pathsEqual(a, b);
  const countOf = (key: keyof SmartCounts) => dirs().smartCounts[key];

  return (
    <View style={{ flex: 1, minHeight: 0, flexDirection: "column", backgroundColor: token("background") }}>
      <View style={{ paddingHorizontal: 8, paddingTop: 8, paddingBottom: 4 }}>
        <Button testID="left-open-folder" label="打开文件夹" icon="plus" variant="secondary" size="sm" block busy={opening()} onPress={() => void pickAndOpen()} />
      </View>
      <If when={hasAny()} else={<EmptyState testID="left-explorer-empty" icon="folder" title="未打开目录" />}>
        <Scroll style={{ flex: 1, minHeight: 0 }} contentStyle={{ padding: 8 }}>
          <View testID="left-explorer-list" style={{ flexDirection: "column", gap: 8 }}>
            <Section
              first
              title="快捷视图"
              testID="left-section-smart"
              trailing={
                <View
                  testID="left-smart-toggle"
                  accessible
                  role="button"
                  focusable
                  accessibilityLabel={smartOpen() ? "收起快捷视图" : "展开快捷视图"}
                  onPress={() => smartOpen.set(!smartOpen())}
                  style={{ paddingHorizontal: 4, paddingVertical: 1, borderRadius: RADIUS.inner }}
                >
                  <Icon name={smartOpen() ? "chevronDown" : "chevronRight"} size={12} color={token("muted-foreground")} />
                </View>
              }
            >
              <If when={smartOpen()}>
                {() => (
                  <View testID="left-smart-list" style={{ flexDirection: "column", gap: 2 }}>
                    <Each of={SMART_VIEWS} key={(item) => item.id}>
                      {(item) => {
                        const isSelected = () => activeFilter() === item().id;
                        return (
                          <View
                            testID={"left-smart-" + item().id}
                            accessible
                            role="button"
                            focusable
                            accessibilityLabel={item().label}
                            accessibilityState={{ selected: isSelected() }}
                            onPress={() => onSmartPress(item().id)}
                            style={{
                              flexDirection: "row",
                              alignItems: "center",
                              justifyContent: "space-between",
                              gap: 6,
                              minHeight: 24,
                              paddingHorizontal: 8,
                              borderRadius: RADIUS.inner,
                              backgroundColor: isSelected() ? token("selection") : "transparent",
                            }}
                            hoverStyle={{ backgroundColor: isSelected() ? token("selection") : token("accent") }}
                          >
                            <Text style={textStyle("caption", isSelected() ? "primary" : "foreground", isSelected() ? "600" : "400")}>
                              {item().label}
                            </Text>
                            <Text style={textStyle("caption", isSelected() ? "primary" : "muted-foreground")}>
                              {String(countOf(item().countKey))}
                            </Text>
                          </View>
                        );
                      }}
                    </Each>
                  </View>
                )}
              </If>
            </Section>

            <Section
              title="存储设备"
              testID="left-section-drives"
              trailing={
                <IconButton
                  testID="left-refresh-drives"
                  size="sm"
                  icon="refresh"
                  label="刷新存储设备"
                  onPress={() => {
                    refreshRemovableDrives();
                    syncDirs();
                  }}
                />
              }
            >
              <If
                when={dirs().removableDrives.length > 0}
                else={<Text style={textStyle("caption", "muted-foreground")}>{"无设备"}</Text>}
              >
                {() => (
                  <View testID="left-drives-list" style={{ flexDirection: "column", gap: 4 }}>
                    <Each of={dirs().removableDrives} key={(d) => d.path}>
                      {(d) => {
                        const cap = () => formatCapacity(d().availableBytes);
                        return (
                          <View
                            testID={"left-drive-" + d().path}
                            style={insetSurface({ padding: 6, gap: 4 })}
                          >
                            <View
                              accessible
                              role="button"
                              focusable
                              accessibilityLabel={d().label}
                              onPress={() => openExternalRoot(d().dcimPath ?? d().path, true, true)}
                              style={{
                                flexDirection: "row",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 4,
                                minHeight: 22,
                              }}
                            >
                              <Text style={[textStyle("caption", "foreground", "500"), { flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }]}>
                                {d().label}
                              </Text>
                              <If when={d().isReadOnly}>
                                {() => <Badge label="只读" tone="warning" />}
                              </If>
                            </View>
                            <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 4 }}>
                              <Text style={textStyle("caption", "muted-foreground")}>
                                {cap() ?? ""}
                              </Text>
                              <Button
                                testID={"left-drive-import-" + d().path}
                                label="导入"
                                variant="secondary"
                                size="sm"
                                onPress={() => {
                                  setPendingImportSource(d().dcimPath ?? d().path);
                                  dispatchState({ kind: "OpenDialog", dialog: { kind: "import" } });
                                }}
                              />
                            </View>
                          </View>
                        );
                      }}
                    </Each>
                  </View>
                )}
              </If>
            </Section>

            <If when={current() != null}>
              <Section title="当前目录" testID="left-section-current">
                <View testID="left-tree" style={{ flexDirection: "column", gap: 2 }}>
                  <Each of={visibleTreeNodes()} key={(node) => node.path}>
                    {(node) => (
                      <TreeDirRow
                        node={node()}
                        current={current() != null && same(node().path, current()!)}
                        favorite={isFavorite(node().path)}
                        onToggleExpand={toggleTreeExpand}
                        onSelectFolder={selectTreeFolder}
                        onToggleFavorite={toggleFavorite}
                      />
                    )}
                  </Each>
                </View>
              </Section>
            </If>

            <Section title="收藏目录" testID="left-section-favorites">
              <If
                when={dirs().favorites.length > 0}
                else={<Text style={textStyle("caption", "muted-foreground")}>{"无"}</Text>}
              >
                <View testID="left-favorites" style={{ flexDirection: "column", gap: 2 }}>
                  <Each of={dirs().favorites} key={(d) => d.path}>
                    {(d) => (
                      <DirRow
                        testID={"left-favorite-" + d().path}
                        entry={d()}
                        current={current() != null && same(d().path, current()!)}
                        favorite={true}
                        onOpen={(path) => openExternalRoot(path, true)}
                        onToggleFavorite={toggleFavorite}
                      />
                    )}
                  </Each>
                </View>
              </If>
            </Section>

            <Section title="最近打开" testID="left-section-recents">
              <If
                when={dirs().recents.length > 0}
                else={<Text style={textStyle("caption", "muted-foreground")}>{"无"}</Text>}
              >
                <View testID="left-recents" style={{ flexDirection: "column", gap: 2 }}>
                  <Each of={dirs().recents} key={(d) => d.path}>
                    {(d) => (
                      <DirRow
                        testID={"left-recent-" + d().path}
                        entry={d()}
                        current={current() != null && same(d().path, current()!)}
                        favorite={isFavorite(d().path)}
                        onOpen={(path) => openExternalRoot(path, false)}
                        onToggleFavorite={toggleFavorite}
                        onRemoveRecent={removeRecent}
                      />
                    )}
                  </Each>
                </View>
              </If>
            </Section>
          </View>
        </Scroll>
      </If>
    </View>
  );
}

/** 左栏资源与视图面板：仅在激活时订阅目录更新并渲染列表。 */
export function LeftExplorerPanel(props: { snapshot: Snapshot; active?: () => boolean }) {
  const isActive = () => (props.active ? props.active() : true);
  return (
    <View testID="panel-left-explorer" style={{ flex: 1, minHeight: 0, flexDirection: "column" }}>
      <If when={isActive()}>
        {() => <LeftExplorerPanelActive />}
      </If>
    </View>
  );
}
