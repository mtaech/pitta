// Pitta nsh 应用入口：组装五区壳体、StateApi 状态桥、扩展面板与键位分发。
import { accentColor as systemAccentColor, cleanup, effect, keymap, mount, setColorScheme, setTheme, signal, Storage, Text, token, View } from "nsh";
import { Window } from "nsh/desktop";
import { Extensions } from "nsh/extensions";
import { setTranslator } from "nsh-longbridge";
import { PluginApi, StateApi, TaskApi } from "pitta-native";
import { Button } from "./src/kit";
import { floatingShadow, HAIRLINE, RADIUS } from "./src/kit/tokens";
import { textStyle } from "./src/shell/style";
import {
  Shell,
  isPreviewOnlyRightPanel,
  layoutForView,
  shouldCollapseSideDocksForView,
  viewModeForView,
} from "./src/shell/Shell";
import { keymapDispatcher, registerActionHandlers, type ActionName } from "./src/shell/keymap";
import { suppressNextKeymapDispatchThisTurn } from "./src/shell/keymap/dispatcher";
import { DialogHost, isHostedDialog } from "./src/shell/dialogs/DialogHost";
import { tryConsumeQuickIdentifyEscape } from "./src/shell/dialogs/PluginModalDialog";
import {
  activateBuiltinPlugins,
  createHostApi,
  findRegisteredPanel,
  recordExtensionActivations,
  syncDisabledPluginsInRegistry,
} from "./src/shell/plugins";
import { setBuiltinHostApi } from "./src/shell/plugins/hostApi";
import { baseNameOf, dirNameOf, fileUriToPath, isImageFilePath } from "./src/shell/pathUtils";
import { setPendingImportSource } from "./src/shell/dialogs/ImportDialog";
import { toggleGlobalOriginalCompare } from "./src/shell/views/PreviewView";
import { setSlideshowReturnView } from "./src/shell/views/SlideshowView";
import {
  LAYOUT_STORAGE_KEY,
  activeTaskCount,
  defaultLayoutPrefs,
  isDockOpen,
  layoutFromPrefs,
  parseLayoutPrefs,
  prefsFromLayout,
  shellUi,
  updateQuickIdentify,
  viewModeOf,
  withDockOpen,
  type LeftPanel,
  type RightPanel,
  type ShellLayoutPrefs,
  type ShellView,
  type Snapshot,
  type ViewMode,
} from "./src/shell/state";
import { dispatchStateWithBus, readMergedSnapshot, subscribeStateBus } from "./src/shell/stateBus";

/** 派发状态命令；返回结果 JSON，失败不抛出。 */
function dispatchCommand(command: Record<string, unknown>): unknown {
  return dispatchStateWithBus(command);
}

type HostRuntimeCallbacks = {
  openCenterView: (viewId: string) => void;
  openToolWindow: (slotId: string, placement?: "left" | "right" | "bottom") => void;
  openDialog: (dialogId: string, pluginId?: string) => void;
  closeDialog: () => void;
  notify: (message: string, isError?: boolean) => void;
};

let runtimeCallbacks: HostRuntimeCallbacks | null = null;

const hostApiDeps = {
  snapshot: () => StateApi.snapshot(),
  shell: () => {
    const api = StateApi as unknown as { shell?: () => unknown };
    return typeof api.shell === "function" ? api.shell() : null;
  },
  dispatch: (command: string) => StateApi.dispatch(command),
  notify: (message: string, isError?: boolean) => {
    if (runtimeCallbacks != null) {
      runtimeCallbacks.notify(message, isError);
    } else {
      dispatchCommand({ kind: "SetStatusMessage", text: message });
    }
  },
  openCenterView: (viewId: string) => runtimeCallbacks?.openCenterView(viewId),
  openToolWindow: (slotId: string, placement?: "left" | "right" | "bottom") => runtimeCallbacks?.openToolWindow(slotId, placement),
  openDialog: (dialogId: string, pluginId?: string) => {
    if (runtimeCallbacks != null) {
      runtimeCallbacks.openDialog(dialogId, pluginId);
    } else {
      dispatchCommand({ kind: "OpenDialog", dialog: { kind: "pluginModal", pluginId: pluginId ?? "", slotId: dialogId } });
    }
  },
  closeDialog: () => {
    if (runtimeCallbacks != null) {
      runtimeCallbacks.closeDialog();
    } else {
      dispatchCommand({ kind: "CloseDialog" });
    }
  },
};

// 内置与外部扩展分离宿主 API，确保外部注册可覆盖内置，而内置永不覆盖外部。
const builtinHostApi = createHostApi(hostApiDeps, { source: "builtin" });
const externalHostApi = createHostApi(hostApiDeps, { source: "external" });
setBuiltinHostApi(builtinHostApi);

/** 从 PluginApi.list() 收集已启用与已禁用的插件 id / legacyId；桥缺失或返回异常时回退默认全部启用。 */
function readPluginEnablementFromBridge(): {
  enabledIds?: Set<string>;
  disabledEntries: Array<{ id: string; legacyId?: string }>;
} {
  try {
    const listFn = (PluginApi as unknown as { list?: () => unknown }).list;
    if (typeof listFn !== "function") return { disabledEntries: [] };
    const raw = listFn() as { plugins?: unknown } | null | undefined;
    if (raw == null || typeof raw !== "object" || !Array.isArray(raw.plugins)) {
      return { disabledEntries: [] };
    }
    const enabledIds = new Set<string>();
    const disabledEntries: Array<{ id: string; legacyId?: string }> = [];
    for (const item of raw.plugins) {
      if (item == null || typeof item !== "object") continue;
      const entry = item as { id?: unknown; legacyId?: unknown; enabled?: unknown };
      const id = typeof entry.id === "string" && entry.id.length > 0 ? entry.id : "";
      const legacyId = typeof entry.legacyId === "string" && entry.legacyId.length > 0 ? entry.legacyId : undefined;
      if (!id) continue;
      if (entry.enabled === false) {
        disabledEntries.push({ id, legacyId });
      } else {
        enabledIds.add(id);
        if (legacyId) enabledIds.add(legacyId);
      }
    }
    return { enabledIds, disabledEntries };
  } catch {
    return { disabledEntries: [] };
  }
}

let builtinsActivated = false;
let activated = false;
let registeredHandlers: (() => void) | null = null;

function ensureBuiltinsActivated(): void {
  if (builtinsActivated) return;
  builtinsActivated = true;
  try {
    const { enabledIds, disabledEntries } = readPluginEnablementFromBridge();
    activateBuiltinPlugins(builtinHostApi, enabledIds);
    if (disabledEntries.length > 0) {
      syncDisabledPluginsInRegistry(disabledEntries);
    }
  } catch {
    // 忽略单个内置插件初始化异常，不阻塞壳体启动
  }
}

// 在模块顶层（组件渲染栈与 effect 之外）预激活内置插件并对齐初始壳体信号，零组件体/effect 同步信号写入。
function initBootSnapshot(): Snapshot {
  ensureBuiltinsActivated();
  const bootSnap = readMergedSnapshot();
  const bootMode = viewModeOf(bootSnap.viewMode);
  const bootPrefs = defaultLayoutPrefs();
  const bootBase = layoutFromPrefs(bootPrefs);
  shellUi.prefs.set(bootPrefs);
  shellUi.layout.set(layoutForView(bootMode, bootPrefs, bootBase));
  shellUi.view.set(bootMode);
  shellUi.bottomPanel.set("console");
  return bootSnap;
}

const initialBootSnapshot = initBootSnapshot();

/** 设置键位上下文栈：默认在照片视图压入 PhotoBrowser；物种视图压入 SpeciesPending/SpeciesModal；浮层/菜单/弹窗严格分层隔离。 */
function syncContext(
  overlayOpen: boolean,
  dialogOpen: boolean,
  contextMenuOpen: boolean,
  cropMode: boolean,
  subjectReviewModalOpen: boolean,
  subjectReviewFocus: boolean,
  importDialogOpen = false,
  importGridOpen = false,
  quickIdentifyOpen = false,
  currentView: ShellView = "grid",
  speciesPendingActive = false,
  speciesModalOpen = false,
) {
  keymapDispatcher.reset();
  if (overlayOpen || contextMenuOpen) return;
  if (speciesModalOpen) {
    keymapDispatcher.push("SpeciesModal");
    return;
  }
  if (quickIdentifyOpen) {
    keymapDispatcher.push("QuickIdentifyModal");
    keymapDispatcher.push("QuickIdentifyDialog");
    return;
  }
  if (importDialogOpen) {
    keymapDispatcher.push("ImportDialog");
    if (importGridOpen) {
      keymapDispatcher.push("ImportGrid");
    }
    return;
  }
  if (subjectReviewModalOpen) {
    keymapDispatcher.push("SubjectReview");
    return;
  }
  if (dialogOpen) return;
  if (subjectReviewFocus) {
    keymapDispatcher.push("SubjectReview");
    return;
  }
  if (cropMode) {
    keymapDispatcher.push("CropOverlay");
    return;
  }
  if (currentView === "quick_identify") {
    keymapDispatcher.push("QuickIdentifyModal");
    keymapDispatcher.push("QuickIdentifyDialog");
    return;
  }
  if (currentView === "species" || currentView === "species_atlas") {
    if (speciesPendingActive) {
      keymapDispatcher.push("SpeciesPending");
    }
    return;
  }
  if (currentView === "grid" || currentView === "preview" || currentView === "slideshow") {
    keymapDispatcher.push("PhotoBrowser");
  }
}

const UI_LABELS: Record<string, string> = {
  loading: "加载中",
  close: "关闭",
  back: "返回",
  search: "搜索",
  clear: "清空",
  remove: "移除",
  cancel: "取消",
  apply: "应用",
  done: "完成",
  create: "新建",
  "no-items": "暂无匹配项",
  "select-all": "全选",
  "select-row": "选择行",
  "clear-selection": "清除选择",
  "command-palette": "命令面板",
  "more-tabs": "更多页签",
  previous: "上一页",
  next: "下一页",
};

try {
  setTranslator((key) => UI_LABELS[key] ?? null);
} catch {
  // 测试桩或旧宿主不支持时忽略
}

export function App() {
  const initialSnap = initialBootSnapshot;
  const snap = signal<Snapshot>(initialSnap);
  let lastEngineViewMode: ViewMode = viewModeOf(initialSnap.viewMode);
  const view = shellUi.view;
  const prefs = shellUi.prefs;
  const layout = shellUi.layout;
  const extraRightPanel = signal<string | null>(null);
  const closeConfirmOpen = signal(false);
  const extensionStatus = signal("extensions: pending");
  const zoom = signal(1);
  const events = signal(0);

  // 统一以 shellUi.{layout,prefs,view} 为单一布局真源，避免组件体内与 effect 内同步 .set()。
  const setLayoutState = (next: ReturnType<typeof layout>) => {
    shellUi.layout.set(next);
  };
  const setPrefsState = (next: ShellLayoutPrefs) => {
    shellUi.prefs.set(next);
  };
  const setViewState = (next: ShellView) => {
    shellUi.view.set(next);
  };

  // 主题设置同步到 nsh 全局配色方案（在快照变更时调用，避免在 effect 里同步写内部信号）。
  let lastTheme: string | undefined;
  let lastAccentKey: string | undefined;
  const readSystemAccentSeed = (): string => {
    try {
      if (typeof systemAccentColor === "function") {
        const raw = systemAccentColor();
        return typeof raw === "string" ? raw : "";
      }
    } catch {
      // 平台或测试环境不支持时忽略
    }
    return "";
  };
  const syncTheme = (next: Snapshot, isInit = false) => {
    const theme = next.settings?.theme;
    if ((theme === "dark" || theme === "light" || theme === "system") && theme !== lastTheme) {
      lastTheme = theme;
      try {
        setColorScheme(theme);
      } catch {
        // 平台或测试环境不支持时忽略
      }
    }
    const accent = next.settings?.accentColor ?? "moss";
    const font = next.settings?.fontFamily ?? "";
    const sysSeed = accent === "system" ? readSystemAccentSeed() : "";
    const accentKey = accent + "\0" + sysSeed + "\0" + font;
    if (accentKey !== lastAccentKey) {
      lastAccentKey = accentKey;
      if (isInit && (accent === "moss" || accent === "default") && font.length === 0) return;
      try {
        const api = StateApi as unknown as {
          themeJson?: () => unknown;
          themeJsonFor?: (seed: string) => unknown;
        };
        const raw =
          accent === "system" && typeof api.themeJsonFor === "function"
            ? api.themeJsonFor(sysSeed)
            : typeof api.themeJson === "function"
              ? api.themeJson()
              : null;
        if (typeof raw !== "string" || raw.length === 0) return;
        const parsed = JSON.parse(raw);
        if (parsed != null && typeof parsed === "object") {
          setTheme(parsed);
        }
      } catch {
        // 测试桩或旧宿主不支持时忽略
      }
    }
  };
  syncTheme(initialSnap, true);

  effect(() => {
    void readSystemAccentSeed();
    if (snap().settings?.accentColor === "system") {
      syncTheme(snap());
    }
  });

  // 读取应用持有的停靠布局；存储不可用时退回默认值。
  Storage.getItem(LAYOUT_STORAGE_KEY)
    .then((raw) => {
      const loaded = parseLayoutPrefs(raw);
      setPrefsState(loaded);
      setLayoutState(layoutForView(view(), loaded));
    })
    .catch(() => {});

  const applySnapshot = (next: Snapshot) => {
    snap.set(next);
    syncTheme(next);
    const engineMode = viewModeOf(next.viewMode);
    if (engineMode !== lastEngineViewMode) {
      if (engineMode === "slideshow" && view() !== "slideshow") {
        setSlideshowReturnView(view());
      } else if (engineMode !== "slideshow") {
        setSlideshowReturnView(engineMode);
      }
      lastEngineViewMode = engineMode;
      if (engineMode !== "preview" && isPreviewOnlyRightPanel(shellUi.rightPanel())) {
        shellUi.rightPanel.set("info");
      }
      setViewState(engineMode);
      setLayoutState(layoutForView(engineMode, prefs(), layout()));
    }
  };

  const syncFromState = () => {
    applySnapshot(readMergedSnapshot());
  };

  // 订阅共享状态总线：全应用复用唯一 StateApi.subscribe()，每次事件直接消费总线合并后的快照。
  effect(() => {
    const stop = subscribeStateBus((_ev, next) => {
      events.set(events() + 1);
      applySnapshot(next);
    });
    return stop ?? undefined;
  });

  // 后台提交由 Rust 侧 commit-wake 直接唤醒总线自动 drain；空闲时零定时器，
  // 仅在存在活动任务时开启低频进度刷新并在任务归零时立即停表+终态 drain。
  let drainTimer: ReturnType<typeof setInterval> | null = null;
  let hadActiveTasks = false;
  const stopDrainTimer = () => {
    if (drainTimer != null) {
      clearInterval(drainTimer);
      drainTimer = null;
    }
  };
  const drainOnce = (alwaysRefresh: boolean) => {
    try {
      const result = TaskApi.drainCommits() as { drained?: number } | undefined;
      if (alwaysRefresh || (result != null && typeof result.drained === "number" && result.drained > 0)) {
        syncFromState();
      }
    } catch {
      // 引擎尚未就绪时忽略。
    }
  };
  effect(() => {
    const hasActive = activeTaskCount(snap()) > 0;
    if (hasActive) {
      hadActiveTasks = true;
      if (drainTimer == null) {
        drainTimer = setInterval(() => drainOnce(true), 150);
      }
    } else {
      stopDrainTimer();
      if (hadActiveTasks) {
        hadActiveTasks = false;
        queueMicrotask(() => drainOnce(false));
      }
    }
  });
  cleanup(stopDrainTimer);

  // 30s 识别器空闲自动卸载定时器（按 recognizerIdleUnloadMinutes 由 Rust 判定）。
  const idleTimer = setInterval(() => {
    try {
      const api = TaskApi as unknown as { checkRecognizerIdle?: () => unknown };
      if (typeof api.checkRecognizerIdle === "function") api.checkRecognizerIdle();
    } catch {
      // 旧桥或 stub 缺失时忽略
    }
  }, 30_000);
  cleanup(() => clearInterval(idleTimer));

  // 窗口关闭保护：存在活动任务或导入弹窗打开时拦截关闭并提示确认。
  const handleWindowClosePress = () => {
    const busy = activeTaskCount(snap()) > 0 || snap().activeDialog?.kind === "import";
    if (!busy) {
      try {
        Window.get("main")?.close();
      } catch {
        // 测试或非桌面环境忽略
      }
      return;
    }
    closeConfirmOpen.set(true);
  };
  const cancelTasksAndClose = () => {
    closeConfirmOpen.set(false);
    try {
      const api = TaskApi as unknown as { cancel?: (key: string) => unknown };
      if (typeof api.cancel === "function") {
        for (const t of snap().tasks ?? []) {
          if (t.running && typeof t.key === "string" && t.key.length > 0) api.cancel(t.key);
        }
      }
    } catch {
      // 忽略取消异常
    }
    try {
      Window.get("main")?.close();
    } catch {
      // 测试或非桌面环境忽略
    }
  };
  effect(() => {
    try {
      const win = Window.get("main");
      if (!win || typeof win.on !== "function") return;
      return win.on("closePress", () => handleWindowClosePress());
    } catch {
      return;
    }
  });

  // 若测试调用 resetExtensionRegistry 清空了注册表，异步微任务补激活（不在组件体或 effect 中同步写信号）。
  queueMicrotask(() => {
    if (!builtinsActivated) {
      ensureBuiltinsActivated();
    } else {
      const { disabledEntries } = readPluginEnablementFromBridge();
      if (disabledEntries.length > 0) {
        syncDisabledPluginsInRegistry(disabledEntries);
      }
    }
  });

  // 启动自动扫描上次打开的目录（snap.settings.lastDirectory）。
  let autoScanned = false;
  effect(() => {
    if (autoScanned) return;
    autoScanned = true;
    const lastDir = initialSnap.settings?.lastDirectory;
    if (typeof lastDir === "string" && lastDir.length > 0 && !initialSnap.currentDir) {
      const triggerThumbs = (res: unknown) => {
        if (res != null && typeof res === "object" && (res as { ok?: unknown }).ok === true) {
          try {
            TaskApi.buildThumbnails();
          } catch {
            // 缩略图任务启动失败不阻塞目录打开
          }
        }
      };
      try {
        const res = TaskApi.openDirectory(
          JSON.stringify({
            path: lastDir,
            recursive: initialSnap.settings?.includeSubdirectories ?? true,
          }),
        );
        if (res != null && typeof (res as Promise<unknown>).then === "function") {
          (res as Promise<unknown>).then(triggerThumbs).catch(() => {});
        } else {
          triggerThumbs(res);
        }
      } catch {
        // 测试 stub 或桥不可用时忽略
      }
    }
  });

  if (!activated) {
    activated = true;
    queueMicrotask(async () => {
      const results = await Extensions.activate(externalHostApi);
      recordExtensionActivations(results);
      extensionStatus.set(results.length === 0 ? "extensions: 0" : "extensions: " + results.map((r) => r.id + (r.ok ? "=ok" : "=failed")).join(", "));
    });
  }

  const applyLayout = (next: ReturnType<typeof layout>) => {
    setLayoutState(next);
    const prevPrefs = prefs();
    const rawPrefs = prefsFromLayout(next, prevPrefs);
    const nextPrefs =
      shouldCollapseSideDocksForView(view())
        ? { ...rawPrefs, leftOpen: prevPrefs.leftOpen, rightOpen: prevPrefs.rightOpen }
        : rawPrefs;
    setPrefsState(nextPrefs);
    Storage.setItem(LAYOUT_STORAGE_KEY, JSON.stringify(nextPrefs)).catch(() => {});
  };

  const selectView = (next: ShellView) => {
    if (next === "slideshow" && view() !== "slideshow") {
      setSlideshowReturnView(view());
    } else if (next !== "slideshow") {
      setSlideshowReturnView(next);
    }
    shellUi.subjectReviewFocus.set(false);
    shellUi.reviewInlineSearchOpen.set(false);
    shellUi.reviewClusterSpecies.set(null);
    shellUi.reviewCheckedIndices.set([]);
    shellUi.reviewGroupFocusMode.set(false);
    if (next !== "preview" && isPreviewOnlyRightPanel(shellUi.rightPanel())) {
      shellUi.rightPanel.set("info");
    }
    setViewState(next);
    setLayoutState(layoutForView(next, prefs(), layout()));
    const nextEngineMode: ViewMode | null =
      next === "grid" ? "grid" : next === "preview" ? "preview" : next === "slideshow" ? "slideshow" : null;
    if (nextEngineMode != null) {
      lastEngineViewMode = nextEngineMode;
      dispatchCommand({ kind: "SetViewMode", mode: nextEngineMode });
      syncFromState();
    }
  };

  /** 切换停靠区开合，并把布局偏好持久化。 */
  const togglePanelDock = (placement: "left" | "right" | "bottom") => {
    const current = layout();
    const region = current[placement];
    if (region == null) return;
    const nextOpen = region.open === false;
    if (placement === "right" && !nextOpen) {
      shellUi.subjectReviewFocus.set(false);
      shellUi.reviewInlineSearchOpen.set(false);
      shellUi.reviewClusterSpecies.set(null);
    }
    applyLayout({ ...current, [placement]: { ...region, open: nextOpen } });
  };

  const toggleLeft = () => togglePanelDock("left");
  const toggleRight = () => togglePanelDock("right");
  const toggleBottom = () => togglePanelDock("bottom");

  const resetReviewOverlays = () => {
    shellUi.reviewInlineSearchOpen.set(false);
    shellUi.reviewClusterSpecies.set(null);
    shellUi.reviewCheckedIndices.set([]);
    shellUi.reviewGroupFocusMode.set(false);
  };

  const leaveSubjectReview = () => {
    shellUi.subjectReviewFocus.set(false);
    resetReviewOverlays();
  };

  const enterSubjectReview = () => {
    extraRightPanel.set(null);
    applyLayout(withDockOpen(layout(), "right", true));
    shellUi.rightPanel.set("review");
    shellUi.subjectReviewFocus.set(true);
    let dispatched = false;
    if (view() !== "preview" && (snap().items ?? 0) > 0) {
      dispatchCommand({ kind: "SetViewMode", mode: "preview" });
      dispatched = true;
    }
    if (snap().showBbox !== true) {
      dispatchCommand({ kind: "SetShowBbox", enabled: true });
      dispatched = true;
    }
    if (dispatched) {
      syncFromState();
    }
  };

  const activateRightPanel = (panel: RightPanel) => {
    if (panel === "review") {
      enterSubjectReview();
      return;
    }
    leaveSubjectReview();
    extraRightPanel.set(null);
    if (isPreviewOnlyRightPanel(panel) && view() !== "preview") {
      setViewState("preview");
      lastEngineViewMode = "preview";
      const nextLayout = withDockOpen(layoutForView("preview", prefs(), layout()), "right", true);
      applyLayout(nextLayout);
      shellUi.rightPanel.set(panel);
      dispatchCommand({ kind: "SetViewMode", mode: "preview" });
      syncFromState();
      return;
    }
    applyLayout(withDockOpen(layout(), "right", true));
    shellUi.rightPanel.set(panel);
  };

  const selectRightPanelFromStripe = (panel: RightPanel) => {
    if (isDockOpen(layout(), "right") && extraRightPanel() == null && shellUi.rightPanel() === panel) {
      leaveSubjectReview();
      applyLayout(withDockOpen(layout(), "right", false));
      return;
    }
    activateRightPanel(panel);
  };

  const selectExtraRightPanel = (slotId: string) => {
    leaveSubjectReview();
    if (isDockOpen(layout(), "right") && extraRightPanel() === slotId) {
      applyLayout(withDockOpen(layout(), "right", false));
      return;
    }
    extraRightPanel.set(slotId);
    applyLayout(withDockOpen(layout(), "right", true));
  };

  const selectLeftPanelFromRail = (panel: LeftPanel) => {
    if (isDockOpen(layout(), "left") && shellUi.leftPanel() === panel) {
      applyLayout(withDockOpen(layout(), "left", false));
      return;
    }
    applyLayout(withDockOpen(layout(), "left", true));
    shellUi.leftPanel.set(panel);
  };

  const handleFileDrop = (e: { uris: string[]; files: { name: string }[] }) => {
    const rawUri = Array.isArray(e.uris) && e.uris.length > 0 ? e.uris[0] : "";
    const targetPath = fileUriToPath(rawUri);
    if (!targetPath || targetPath.length === 0) return;

    const dialog = snap().activeDialog;
    const lower = targetPath.toLowerCase();
    const isImage = isImageFilePath(targetPath);
    const isMediaFile =
      isImage ||
      /\.(mp4|mov|mkv|avi|m4v|webm|mts|wav|mp3|flac|aac|ogg|m4a|opus|wma)$/i.test(lower);
    const parentDir = dirNameOf(targetPath);

    if (dialog?.kind === "import") {
      setPendingImportSource(isMediaFile ? (parentDir ?? targetPath) : targetPath);
      return;
    }

    if ((dialog?.kind === "pluginModal" && dialog.slotId === "quick_identify") || isImage) {
      const cur = shellUi.quickIdentify();
      updateQuickIdentify({
        open: true,
        imagePath: targetPath,
        imageDataUri: null,
        annotatedDataUri: null,
        displayName: baseNameOf(targetPath) || targetPath,
        imageWidth: null,
        imageHeight: null,
        selectedSubjectIndex: 0,
        lastResult: null,
        status: "正在加载 " + (baseNameOf(targetPath) || targetPath),
        pasteRequest: cur.pasteRequest + 1,
      });
      if (!(dialog?.kind === "pluginModal" && dialog.slotId === "quick_identify")) {
        if (dialog != null) {
          dispatchCommand({ kind: "CloseDialog" });
          syncFromState();
        }
        selectView("quick_identify");
      }
      return;
    }

    const openDirAndThumbs = (dir: string): boolean => {
      try {
        const res = TaskApi.openDirectory(JSON.stringify({ path: dir, recursive: true })) as { ok?: boolean } | null | undefined;
        if (res != null && res.ok === true) {
          try {
            TaskApi.buildThumbnails();
          } catch {
            // 缩略图启动失败不阻断目录打开
          }
          return true;
        }
      } catch {
        // 测试 stub 或桥不可用时忽略
      }
      return false;
    };

    if (isMediaFile) {
      if (parentDir != null && openDirAndThumbs(parentDir)) return;
      setPendingImportSource(parentDir ?? targetPath);
      dispatchCommand({ kind: "OpenDialog", dialog: { kind: "import" } });
      syncFromState();
      return;
    }

    if (!openDirAndThumbs(targetPath)) {
      setPendingImportSource(targetPath || (parentDir ?? ""));
      dispatchCommand({ kind: "OpenDialog", dialog: { kind: "import" } });
      syncFromState();
    }
  };

  const openCommandPalette = () => {
    shellUi.closePopoversRequest.set(shellUi.closePopoversRequest() + 1);
    shellUi.commandPaletteOpen.set(true);
  };
  const closeCommandPalette = () => shellUi.commandPaletteOpen.set(false);
  const toggleTaskCenter = () => shellUi.taskCenterOpen.set(!shellUi.taskCenterOpen());

  const executeAction = (name: ActionName, _shortcut: string) => {
    keymapDispatcher.runAction(name);
  };

  /** 关闭对话框：派发 CloseDialog（插件回收站确认框同步派发 CancelPluginTrash 释放待删队列），复位主体校核焦点态并刷新快照。 */
  const closeDialog = () => {
    if (shellUi.subjectReviewFocus()) {
      shellUi.subjectReviewFocus.set(false);
    }
    if (snap().activeDialog?.kind === "pluginTrashConfirm") {
      dispatchCommand({ kind: "CancelPluginTrash" });
    }
    dispatchCommand({ kind: "CloseDialog" });
    syncFromState();
  };

  runtimeCallbacks = {
    openCenterView: (viewId: string) => {
      if (
        viewId === "grid" ||
        viewId === "preview" ||
        viewId === "slideshow" ||
        viewId === "quick_identify" ||
        viewId === "species" ||
        viewId === "species_atlas" ||
        viewId === "map" ||
        viewId === "plugins" ||
        viewId === "ebird" ||
        viewId === "birdreport" ||
        findRegisteredPanel(viewId, "center_view") != null
      ) {
        selectView(viewId === "species_atlas" ? "species" : viewId);
      }
    },
    openToolWindow: (slotId: string, placement?: "left" | "right" | "bottom") => {
      const target = placement ?? "right";
      applyLayout(withDockOpen(layout(), target, true));
      if (target === "left" && (slotId === "left-explorer" || slotId === "left-batch")) {
        shellUi.leftPanel.set(slotId);
      } else if (target === "bottom") {
        if (slotId === "audio_spectrogram" || slotId === "timeline") {
          shellUi.bottomPanel.set("audio_spectrogram");
        } else {
          shellUi.bottomPanel.set("console");
        }
      } else if (target === "right") {
        if (slotId === "review" || slotId === "subject_review") {
          enterSubjectReview();
        } else if (slotId === "info" || slotId === "adjust" || slotId === "denoise" || slotId === "save") {
          leaveSubjectReview();
          extraRightPanel.set(null);
          shellUi.rightPanel.set(slotId);
        } else {
          leaveSubjectReview();
          extraRightPanel.set(slotId);
        }
      }
    },
    openDialog: (dialogId: string, pluginId?: string) => {
      if (dialogId === "quick_identify" || dialogId === "plugins") {
        shellUi.closePopoversRequest.set(shellUi.closePopoversRequest() + 1);
        if (snap().activeDialog != null) {
          dispatchCommand({ kind: "CloseDialog" });
          syncFromState();
        }
        selectView(dialogId);
        return;
      }
      const builtin = new Set(["settings", "import", "export", "rename", "deleteConfirm", "plugins", "commandPalette", "pluginTrashConfirm"]);
      const dialog = builtin.has(dialogId)
        ? { kind: dialogId }
        : { kind: "pluginModal", pluginId: pluginId ?? "", slotId: dialogId };
      dispatchCommand({ kind: "OpenDialog", dialog });
      syncFromState();
    },
    closeDialog: () => {
      closeDialog();
      syncFromState();
    },
    notify: (message: string) => {
      dispatchCommand({ kind: "SetStatusMessage", text: message });
      syncFromState();
    },
  };

  /** 关闭右键菜单：派发 CloseContextMenu 并刷新快照。 */
  const closeContextMenu = () => {
    dispatchCommand({ kind: "CloseContextMenu" });
    syncFromState();
  };

  /** 执行右键菜单项：派发 RunContextMenuItem 并刷新快照。 */
  const runContextMenuItem = (id: string) => {
    dispatchCommand({ kind: "RunContextMenuItem", id });
    syncFromState();
  };

  // 动作处理器只注册一次（模块级），回调里读取当前信号。
  if (registeredHandlers == null) {
    registeredHandlers = registerActionHandlers(
      {
        dispatch: (cmd) => {
          if (cmd.kind === "OpenDialog" && cmd.dialog != null && typeof cmd.dialog === "object") {
            const dlg = cmd.dialog as { kind?: unknown; slotId?: unknown };
            if (dlg.kind === "pluginModal" && dlg.slotId === "quick_identify") {
              shellUi.closePopoversRequest.set(shellUi.closePopoversRequest() + 1);
              if (snap().activeDialog != null) {
                dispatchCommand({ kind: "CloseDialog" });
                syncFromState();
              }
              selectView("quick_identify");
              return { ok: true };
            }
            if (dlg.kind === "plugins") {
              shellUi.closePopoversRequest.set(shellUi.closePopoversRequest() + 1);
              if (snap().activeDialog != null) {
                dispatchCommand({ kind: "CloseDialog" });
                syncFromState();
              }
              selectView("plugins");
              return { ok: true };
            }
          }
          const res = dispatchCommand(cmd);
          syncFromState();
          return res;
        },
        openCommandPalette,
        toggleTaskCenter,
        toggleDock: togglePanelDock,
        activateRightPanel,
        focusSearch: () => shellUi.focusSearchRequest.set(shellUi.focusSearchRequest() + 1),
      },
      { readViewMode: () => view(), onError: () => {} },
    ).dispose;
  }
  cleanup(() => {
    if (registeredHandlers != null) {
      registeredHandlers();
      registeredHandlers = null;
    }
  });

  // 挂载手动分发器：按当前上下文栈解析绑定（处于 keymap LIFO 栈底，高程浮层与子视图的后置绑定优先拦截）。
  cleanup(keymapDispatcher.mount());
  let wasSubjectReviewModalOpen = false;
  // 上下文栈随浮层开合、导入/快速识图对话框、裁切模式、物种核验台与主体校核态切换。
  effect(() => {
    const dialog = snap().activeDialog ?? null;
    const importDialogOpen = dialog?.kind === "import";
    const importGridOpen = importDialogOpen && shellUi.importGrid().previewOpen;
    const quickIdentifyOpen = dialog?.kind === "pluginModal" && dialog.slotId === "quick_identify";
    const subjectReviewModalOpen = dialog?.kind === "pluginModal" && dialog.slotId === "subject_review";
    if (wasSubjectReviewModalOpen && !subjectReviewModalOpen && shellUi.subjectReviewFocus()) {
      queueMicrotask(() => {
        if (shellUi.subjectReviewFocus()) {
          shellUi.subjectReviewFocus.set(false);
        }
      });
    }
    wasSubjectReviewModalOpen = subjectReviewModalOpen;
    syncContext(
      shellUi.commandPaletteOpen() || shellUi.taskCenterOpen() || shellUi.birdLookupOpen(),
      isHostedDialog(dialog),
      snap().contextMenu?.open === true,
      snap().cropMode === true,
      subjectReviewModalOpen,
      shellUi.subjectReviewFocus(),
      importDialogOpen,
      importGridOpen,
      quickIdentifyOpen,
      view(),
      shellUi.speciesPendingActive(),
      shellUi.speciesModalOpen(),
    );
  });

  // 高程浮层 Esc 单层拦截与右键菜单/预览媒体键：后于根分发器绑定以占据 keymap LIFO 栈顶，命中时抑制根分发器二次派发。
  cleanup(
    keymap.bind({
      "escape": () => {
        if (shellUi.commandPaletteOpen()) {
          suppressNextKeymapDispatchThisTurn();
          shellUi.commandPaletteOpen.set(false);
          return;
        }
        if (shellUi.taskCenterOpen()) {
          suppressNextKeymapDispatchThisTurn();
          shellUi.taskCenterOpen.set(false);
          return;
        }
        if (snap().contextMenu?.open === true) {
          suppressNextKeymapDispatchThisTurn();
          closeContextMenu();
          return;
        }
        if (shellUi.birdLookupOpen()) {
          suppressNextKeymapDispatchThisTurn();
          shellUi.birdLookupOpen.set(false);
          return;
        }
        if (tryConsumeQuickIdentifyEscape()) {
          suppressNextKeymapDispatchThisTurn();
          return;
        }
        if (isHostedDialog(snap().activeDialog ?? null)) {
          suppressNextKeymapDispatchThisTurn();
          closeDialog();
          return;
        }
        if (shellUi.subjectReviewFocus()) {
          suppressNextKeymapDispatchThisTurn();
          if (shellUi.reviewInlineSearchOpen()) {
            shellUi.reviewInlineSearchOpen.set(false);
            return;
          }
          if (shellUi.reviewClusterSpecies() != null) {
            shellUi.reviewClusterSpecies.set(null);
            return;
          }
          leaveSubjectReview();
          dispatchCommand({ kind: "ReviewExit" });
          syncFromState();
        }
      },
      "up": () => {
        if (snap().contextMenu?.open !== true) return;
        dispatchCommand({ kind: "MoveContextMenuSelection", delta: -1 });
        syncFromState();
      },
      "down": () => {
        if (snap().contextMenu?.open !== true) return;
        dispatchCommand({ kind: "MoveContextMenuSelection", delta: 1 });
        syncFromState();
      },
      "enter": () => {
        const menu = snap().contextMenu;
        if (menu?.open === true) {
          const item = menu.items[menu.selected];
          if (item != null && !item.disabled) {
            runContextMenuItem(item.id);
          }
          return;
        }
        if (
          shellUi.commandPaletteOpen() ||
          shellUi.taskCenterOpen() ||
          shellUi.birdLookupOpen() ||
          shellUi.speciesModalOpen() ||
          shellUi.subjectReviewFocus() ||
          isHostedDialog(snap().activeDialog ?? null) ||
          snap().cropMode === true
        ) {
          return;
        }
        if (view() === "preview") {
          try {
            const api = StateApi as unknown as { selectionInfo?: () => unknown };
            const info = typeof api.selectionInfo === "function" ? api.selectionInfo() : null;
            if (info != null && typeof info === "object") {
              const rec = info as { mediaKind?: unknown; path?: unknown };
              const mk = typeof rec.mediaKind === "string" ? rec.mediaKind.toLowerCase() : "";
              if (mk === "video" || mk === "audio") {
                const payload: Record<string, unknown> = { kind: "OpenMediaExternal" };
                if (typeof rec.path === "string" && rec.path.length > 0) payload.path = rec.path;
                dispatchCommand(payload);
              }
            }
          } catch {
            // 忽略桥读取异常
          }
        }
      },
      "\\": () => {
        if (
          shellUi.commandPaletteOpen() ||
          shellUi.taskCenterOpen() ||
          shellUi.birdLookupOpen() ||
          shellUi.speciesModalOpen() ||
          snap().contextMenu?.open === true ||
          shellUi.subjectReviewFocus() ||
          isHostedDialog(snap().activeDialog ?? null) ||
          snap().cropMode === true
        ) {
          return;
        }
        if (view() === "preview") {
          toggleGlobalOriginalCompare();
        }
      },
    }, { when: "always", passThrough: true }),
  );

  return (
    <View testID="app-root" onFileDrop={handleFileDrop} style={{ width: "100%", height: "100%", flex: 1, minWidth: 0, minHeight: 0, flexDirection: "column" }}>
      <Shell
        snapshot={snap()}
        viewMode={viewModeForView(view())}
        shellView={view()}
        leftOpen={isDockOpen(layout(), "left")}
        rightOpen={isDockOpen(layout(), "right")}
        bottomOpen={isDockOpen(layout(), "bottom")}
        layout={layout()}
        activeExtraRightPanel={extraRightPanel()}
        onLayoutChange={applyLayout}
        onSelectView={selectView}
        onToggleLeft={toggleLeft}
        onToggleRight={toggleRight}
        onToggleBottom={toggleBottom}
        onSelectRightPanel={selectRightPanelFromStripe}
        onSelectExtraRightPanel={selectExtraRightPanel}
        onExtraRightPanelChange={(slotId) => extraRightPanel.set(slotId)}
        onSelectLeftPanel={selectLeftPanelFromRail}
        onRequestClose={handleWindowClosePress}
        onOpenTaskCenter={() => shellUi.taskCenterOpen.set(true)}
        onOpenCommandPalette={openCommandPalette}
        onCloseTaskCenter={() => shellUi.taskCenterOpen.set(false)}
        onCloseCommandPalette={closeCommandPalette}
        onRunCommand={executeAction}
        onRunContextMenuItem={runContextMenuItem}
        onCloseContextMenu={closeContextMenu}
      />
      <DialogHost
        activeDialog={snap().activeDialog ?? null}
        snapshot={{ total: snap().items, selected: snap().selected, visible: snap().visible, hasActiveFilter: snap().hasActiveFilter === true }}
        onClose={closeDialog}
      />
      <If when={closeConfirmOpen()}>
        <View
          testID="close-guard-dialog"
          style={{
            position: "absolute",
            top: 0,
            left: 0,
            right: 0,
            bottom: 0,
            alignItems: "center",
            justifyContent: "center",
            backgroundColor: token("pitta-overlay"),
          }}
        >
          <View
            role="alertdialog"
            accessibilityLabel="确认退出"
            style={{
              width: 340,
              padding: 16,
              gap: 12,
              borderRadius: RADIUS.outer,
              borderWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("border"),
              backgroundColor: token("popover"),
              boxShadow: floatingShadow(),
            }}
          >
            <Text style={textStyle("body", "foreground", "600")}>{"确认退出"}</Text>
            <Text style={textStyle("label", "muted-foreground")}>
              {activeTaskCount(snap()) > 0
                ? "有 " + String(activeTaskCount(snap())) + " 个任务运行中"
                : "导入窗口尚未关闭"}
            </Text>
            <View style={{ flexDirection: "row", justifyContent: "flex-end", gap: 8 }}>
              <Button testID="close-guard-wait" label="继续等待" variant="secondary" size="sm" onPress={() => closeConfirmOpen.set(false)} />
              <Button testID="close-guard-exit" label="取消并退出" variant="primary" size="sm" onPress={cancelTasksAndClose} />
            </View>
          </View>
        </View>
      </If>
    </View>
  );
}

function Root() {
  return (
    <Window
      id="main"
      title="Pitta"
      defaultSize={{ width: 1366, height: 760 }}
      minSize={{ width: 1024, height: 600 }}
      defaultPosition="center"
      closeOnPress={false}
    >
      <App />
    </Window>
  );
}

mount(Root);
