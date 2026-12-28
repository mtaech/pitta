// 动作到真实行为的映射：StateApi.dispatch 命令、界面信号与空处理器。
// 其余动作（无法映射到 StateApi 命令或界面信号）注册为空处理器，清单见 UNHANDLED_ACTIONS。
import { TaskApi } from "pitta-native";
import { ACTION_NAMES } from "./actions";
import { keymapDispatcher, type ActionHandler, type ActionName } from "./index";
import { pickFolderDialog } from "../folderPicker";
import { baseNameOf, fileUriToPath, pickedFolderPath } from "../pathUtils";
import { clipboardHostApi, findRegisteredDialog } from "../plugins/hostApi";
import {
  clearImportGridSelection,
  invertImportGridSelection,
  moveImportGridFocus,
  requestImportSubmit,
  selectAllImportGrid,
  shellUi,
  toggleGridBirdCrop,
  toggleImportGridPreview,
  toggleImportGridSelectionAt,
  updateImportGrid,
  updateQuickIdentify,
  zoomQuickIdentify,
} from "../state";

/** 从 Picker.pickFolder 选中的文件列表里推导所选文件夹路径（全平台统一口径）。 */
export const folderPathOf = pickedFolderPath;

/** 打开目录：原生选目录（降级 Picker.pickFolder）→ TaskApi.openDirectory → TaskApi.buildThumbnails。 */
export async function openDirectoryFlow(): Promise<boolean> {
  const folder = await pickFolderDialog({ title: "打开文件夹" });
  if (folder == null || folder.length === 0) return false;
  let result: unknown;
  try {
    result = TaskApi.openDirectory(JSON.stringify({ path: folder, recursive: true }));
  } catch {
    return false;
  }
  const ok = result != null && typeof result === "object" && (result as { ok?: unknown }).ok === true;
  if (!ok) return false;
  try {
    TaskApi.buildThumbnails();
  } catch {
    // 缩略图任务启动失败不影响目录已打开
  }
  return true;
}

/** 重扫当前目录：调 TaskApi.rescan()。 */
export function rescanDirectory(): unknown {
  try {
    return TaskApi.rescan();
  } catch {
    return { ok: false };
  }
}

export type DispatchCommand = (command: Record<string, unknown>) => unknown;

export type ActionCommandSpec = {
  action: ActionName;
  command: Record<string, unknown>;
};

export type ActionContext = {
  dispatch: DispatchCommand;
  /** 打开命令面板。 */
  openCommandPalette: () => void;
  /** 切换任务中心开合。 */
  toggleTaskCenter: () => void;
  /** 切换某个停靠区的开合。 */
  toggleDock: (placement: "left" | "right" | "bottom") => void;
  /** 激活右侧信息/调整面板（右栏展开并切到该面板）。 */
  activateRightPanel: (panel: "info" | "adjust" | "review") => void;
  /** 聚焦筛选栏检索框。 */
  focusSearch?: () => void;
  /** 覆盖默认的复制当前选中图片实现。 */
  copyImage?: () => unknown;
  /** 覆盖默认的粘贴快速识图实现。 */
  pasteQuickIdentify?: () => unknown;
  /** 打开校核台物种名录搜索。 */
  openReviewCatalogSearch?: () => void;
};

/** 能直接映射到单条 StateApi.dispatch 命令的动作。 */
export const STATE_COMMANDS: readonly ActionCommandSpec[] = [
  // 导航与视图
  { action: "Escape", command: { kind: "CloseDialog" } },
  { action: "Prev", command: { kind: "NavigateStackGroup", delta: -1 } },
  { action: "Next", command: { kind: "NavigateStackGroup", delta: 1 } },
  { action: "Home", command: { kind: "NavigateFirst" } },
  { action: "End", command: { kind: "NavigateLast" } },
  { action: "PrevMember", command: { kind: "NavigateIntraStack", delta: -1 } },
  { action: "NextMember", command: { kind: "NavigateIntraStack", delta: 1 } },
  { action: "Slideshow", command: { kind: "SetViewMode", mode: "slideshow" } },
  { action: "TogglePlay", command: { kind: "ToggleSlideshowPlay" } },
  { action: "ToggleCompare", command: { kind: "ToggleCompare" } },
  { action: "ZoomIn", command: { kind: "ZoomPreviewStep", factor: 1.25 } },
  { action: "ZoomOut", command: { kind: "ZoomPreviewStep", factor: 0.8 } },
  // 标记（评分、旗标、色标）
  { action: "Rate0", command: { kind: "SetRating", rating: 0 } },
  { action: "Rate1", command: { kind: "SetRating", rating: 1 } },
  { action: "Rate2", command: { kind: "SetRating", rating: 2 } },
  { action: "Rate3", command: { kind: "SetRating", rating: 3 } },
  { action: "Rate4", command: { kind: "SetRating", rating: 4 } },
  { action: "Rate5", command: { kind: "SetRating", rating: 5 } },
  { action: "SetFlagPick", command: { kind: "SetFlag", flag: "pick" } },
  { action: "SetFlagReject", command: { kind: "SetFlag", flag: "reject" } },
  { action: "ClearFlag", command: { kind: "SetFlag", flag: null } },
  { action: "SetColorRed", command: { kind: "SetColorLabel", label: "red" } },
  { action: "SetColorYellow", command: { kind: "SetColorLabel", label: "yellow" } },
  { action: "SetColorGreen", command: { kind: "SetColorLabel", label: "green" } },
  { action: "SetColorBlue", command: { kind: "SetColorLabel", label: "blue" } },
  { action: "SetColorPurple", command: { kind: "SetColorLabel", label: "purple" } },
  // 选择、撤销与调整参数
  { action: "SelectAll", command: { kind: "SelectAll" } },
  { action: "DeselectAll", command: { kind: "DeselectAll" } },
  { action: "Undo", command: { kind: "Undo" } },
  { action: "CopyAdjustments", command: { kind: "CopyAdjustments" } },
  { action: "PasteAdjustments", command: { kind: "PasteAdjustments" } },
  { action: "AdjustExposureDown", command: { kind: "StepAdjustField", field: "exposure", delta: -0.3 } },
  { action: "AdjustExposureUp", command: { kind: "StepAdjustField", field: "exposure", delta: 0.3 } },
  { action: "AdjustExposureDownCoarse", command: { kind: "StepAdjustField", field: "exposure", delta: -0.9 } },
  { action: "AdjustExposureUpCoarse", command: { kind: "StepAdjustField", field: "exposure", delta: 0.9 } },
  // 叠加层与主题
  { action: "ToggleBbox", command: { kind: "ToggleBbox" } },
  { action: "ToggleFocus", command: { kind: "ToggleFocus" } },
  { action: "ToggleClipping", command: { kind: "ToggleClipping" } },
  { action: "CycleFocusPeaking", command: { kind: "CycleFocusPeaking" } },
  { action: "ToggleShadowBoost", command: { kind: "ToggleShadowBoost" } },
  { action: "ToggleThemeMode", command: { kind: "ToggleThemeMode" } },
  // 裁切与旋转翻转
  { action: "ToggleCropOverlay", command: { kind: "EnterCropMode" } },
  { action: "ConfirmCrop", command: { kind: "CommitCrop" } },
  { action: "CancelCrop", command: { kind: "CancelCrop" } },
  { action: "ResetCrop", command: { kind: "ResetCrop" } },
  { action: "CycleCropGuide", command: { kind: "CycleCropGuide" } },
  { action: "FlipCropGuideOrientation", command: { kind: "FlipCropGuideOrientation" } },
  { action: "FlipCropOrientation", command: { kind: "FlipCropOrientation" } },
  { action: "ToggleCropAspectLock", command: { kind: "ToggleCropAspectLock" } },
  { action: "CycleCropOverlayVisibility", command: { kind: "CycleCropOverlayVisibility" } },
  { action: "ToggleCropStraighten", command: { kind: "ToggleCropStraighten" } },
  { action: "Rotate90Cw", command: { kind: "Rotate90Cw" } },
  { action: "Rotate90Ccw", command: { kind: "Rotate90Ccw" } },
  { action: "FlipHorizontal", command: { kind: "FlipHorizontal" } },
  { action: "FlipVertical", command: { kind: "FlipVertical" } },
  // 群鸟多主体校核台
  { action: "ReviewPrevSubject", command: { kind: "ReviewPrevSubject" } },
  { action: "ReviewNextSubject", command: { kind: "ReviewNextSubject" } },
  { action: "ReviewPickCandidate1", command: { kind: "ReviewPickCandidate", index: 0 } },
  { action: "ReviewPickCandidate2", command: { kind: "ReviewPickCandidate", index: 1 } },
  { action: "ReviewPickCandidate3", command: { kind: "ReviewPickCandidate", index: 2 } },
  { action: "ReviewPickCandidate4", command: { kind: "ReviewPickCandidate", index: 3 } },
  { action: "ReviewPickCandidate5", command: { kind: "ReviewPickCandidate", index: 4 } },
  { action: "ReviewConfirmSubject", command: { kind: "ReviewConfirmSubject" } },
  { action: "ReviewConfirmAllSubjects", command: { kind: "ReviewConfirmAllSubjects" } },
  { action: "ReviewSkipSubject", command: { kind: "ReviewSkipSubject" } },
  { action: "ReviewDeleteSubject", command: { kind: "ReviewDeleteSubject" } },
  { action: "ReviewExit", command: { kind: "ReviewExit" } },
  { action: "ReviewNextPhoto", command: { kind: "ReviewNextPhoto" } },
  { action: "ReviewPrevPhoto", command: { kind: "ReviewPrevPhoto" } },
  // 识别触发与语义检索
  { action: "RecognizeSelected", command: { kind: "RecognizeSelected" } },
  { action: "RecognizeAllUnrecognized", command: { kind: "RecognizeAllUnrecognized" } },
  { action: "ReRecognizeAll", command: { kind: "ReRecognizeAll" } },
  { action: "RunImageTaggers", command: { kind: "RunImageTaggers" } },
  { action: "ToggleRegionSelect", command: { kind: "ToggleRegionSelect" } },
  { action: "CenterSubject", command: { kind: "CenterSubject" } },
  { action: "FindSimilar", command: { kind: "FindSimilar" } },
  { action: "ExtractEmbeddings", command: { kind: "ExtractEmbeddings" } },
  { action: "ToggleSemanticBar", command: { kind: "ToggleSemanticBar" } },
  // 拷盘任务
  { action: "StartCopy", command: { kind: "StartCopy" } },
  { action: "CancelCopy", command: { kind: "CancelCopy" } },
  // 对话框与插件入口
  { action: "OpenSettings", command: { kind: "OpenDialog", dialog: { kind: "settings" } } },
  { action: "Export", command: { kind: "OpenDialog", dialog: { kind: "export" } } },
  { action: "OpenImport", command: { kind: "OpenDialog", dialog: { kind: "import" } } },
  { action: "Delete", command: { kind: "OpenDialog", dialog: { kind: "deleteConfirm" } } },
  { action: "OpenQuickIdentify", command: { kind: "OpenDialog", dialog: { kind: "pluginModal", pluginId: "com.pitta.ext.recognition-workbench", slotId: "quick_identify" } } },
  { action: "OpenPlugins", command: { kind: "OpenDialog", dialog: { kind: "plugins" } } },
  { action: "OpenSpeciesCorrect", command: { kind: "OpenDialog", dialog: { kind: "pluginModal", pluginId: "com.pitta.ext.recognition-workbench", slotId: "species_correct" } } },
];

/** 其余可映射到 StateApi 命令但不适合单条固定命令的动作（需要切换态或运行时参数）。 */
export const RUNTIME_COMMAND_ACTIONS: readonly ActionName[] = [
  "ToggleLightsOut",
  "ToggleView",
  "OpenDirectory",
  "Rescan",
  "RefreshRemovableDrives",
  "CopyImage",
  "PasteQuickIdentify",
];

/** 应用级动作：接到界面信号。 */
export const UI_ACTIONS: readonly ActionName[] = [
  "OpenCommandPalette",
  "ToggleTaskCenter",
  "ToggleLeftPanel",
  "ToggleRightPanel",
  "ToggleBottomPanel",
  "ActivateRightInfo",
  "ActivateRightAdjust",
  "ActivateRightReview",
  "FocusSearch",
  "QuickIdentifyPickFile",
  "QuickIdentifyToggleBbox",
  "QuickIdentifyZoomIn",
  "QuickIdentifyZoomOut",
  "QuickIdentifyZoomReset",
  "QuickIdentifyCenterSubject",
  "ImportSubmit",
  "ImportTogglePreview",
  "ImportInvertSelection",
  "ImportSelectPrev",
  "ImportSelectNext",
  "ImportSelectUp",
  "ImportSelectDown",
  "OpenSubjectReview",
  "ReviewOpenCatalogSearch",
  "ReviewToggleNeedsReviewOnly",
  "ReviewToggleClusterWall",
  "ToggleGridBirdCrop",
  "OpenBirdLookup",
];

/** 能映射到 StateApi 命令或界面信号的动作名集合。 */
export const HANDLED_ACTIONS: readonly ActionName[] = Array.from(
  new Set<ActionName>([...STATE_COMMANDS.map((spec) => spec.action), ...RUNTIME_COMMAND_ACTIONS, ...UI_ACTIONS]),
);

const HANDLED_SET = new Set<ActionName>(HANDLED_ACTIONS);

/** 其余动作：注册空处理器，留待后续阶段接线。 */
export const UNHANDLED_ACTIONS: readonly ActionName[] = ACTION_NAMES.filter((name) => !HANDLED_SET.has(name));

export type HandlerRegistration = {
  /** 已注册处理器的动作数（含空处理器）。 */
  registered: number;
  /** 非空处理器动作的清单。 */
  handled: ActionName[];
  /** 空处理器动作的清单。 */
  unhandled: ActionName[];
  /** 解除全部处理器。 */
  dispose: () => void;
};

export type HandlerOptions = {
  /** 状态快照读取：ToggleView / ToggleLightsOut 这类需要当前状态决定下一条命令。 */
  readViewMode?: () => string;
  /** 命令派发失败时通知调用方。 */
  onError?: (name: ActionName, error: unknown) => void;
};

/**
 * 在分发器上注册动作处理器：
 * 1. StateApi 命令动作 → 调 ctx.dispatch(JSON)。
 * 2. 应用级动作 → 界面信号。
 * 3. 其余动作 → 空处理器，仅保留在清单里。
 */
export function registerActionHandlers(ctx: ActionContext, options: HandlerOptions = {}): HandlerRegistration {
  const removers: (() => void)[] = [];
  const register = (name: ActionName, handler: ActionHandler) => {
    removers.push(keymapDispatcher.registerActionHandler(name, handler));
  };
  const send = (name: ActionName, command: Record<string, unknown>) => {
    try {
      const result = ctx.dispatch(command) as { ok?: boolean; error?: string } | null | undefined;
      if (result != null && result.ok === false) options.onError?.(name, new Error(String(result.error ?? "dispatch failed")));
    } catch (error) {
      options.onError?.(name, error);
    }
  };

  for (const spec of STATE_COMMANDS) {
    const command = spec.command;
    register(spec.action, (info) => {
      if (spec.action === "ReviewExit" && shellUi.subjectReviewFocus()) {
        if (shellUi.reviewInlineSearchOpen()) {
          shellUi.reviewInlineSearchOpen.set(false);
          return;
        }
        if (shellUi.reviewClusterSpecies() != null) {
          shellUi.reviewClusterSpecies.set(null);
          return;
        }
        shellUi.subjectReviewFocus.set(false);
      }
      if (info.context === "ImportGrid") {
        const cur = shellUi.importGrid();
        const cols = Math.max(1, cur.columns);
        switch (spec.action) {
          case "PrevMember":
            moveImportGridFocus(-cols);
            return;
          case "NextMember":
            moveImportGridFocus(cols);
            return;
          case "Home":
            if (cur.items.length > 0) updateImportGrid({ focusIndex: 0 });
            return;
          case "End":
            if (cur.items.length > 0) updateImportGrid({ focusIndex: cur.items.length - 1 });
            return;
          case "Prev":
            moveImportGridFocus(-1);
            return;
          case "Next":
            moveImportGridFocus(1);
            return;
          case "SelectAll":
            selectAllImportGrid();
            return;
          case "DeselectAll":
            clearImportGridSelection();
            return;
          case "TogglePlay":
            toggleImportGridSelectionAt(cur.focusIndex);
            return;
          default:
            break;
        }
      }
      if (spec.action === "CenterSubject" && options.readViewMode?.() === "grid") {
        toggleGridBirdCrop();
        return;
      }
      if (spec.action === "ReviewExit") {
        shellUi.subjectReviewFocus.set(false);
      }
      send(spec.action, command);
    });
  }

  register("ToggleView", () => {
    const mode = options.readViewMode?.() ?? "grid";
    send("ToggleView", { kind: "SetViewMode", mode: mode === "preview" ? "grid" : "preview" });
  });
  register("ToggleLightsOut", () => send("ToggleLightsOut", { kind: "CycleLightsOut" }));
  register("OpenDirectory", () => {
    openDirectoryFlow().catch(() => options.onError?.("OpenDirectory", new Error("open directory failed")));
  });
  register("Rescan", () => {
    const result = rescanDirectory() as { ok?: boolean; error?: string } | null | undefined;
    if (result != null && result.ok === false) options.onError?.("Rescan", new Error(String(result.error ?? "rescan failed")));
  });
  register("RefreshRemovableDrives", () => {
    try {
      const api = TaskApi as unknown as { refreshRemovableDrives?: () => unknown };
      if (typeof api.refreshRemovableDrives === "function") {
        api.refreshRemovableDrives();
      }
    } catch (error) {
      options.onError?.("RefreshRemovableDrives", error);
    }
  });
  register("CopyImage", () => {
    try {
      const result = (ctx.copyImage ? ctx.copyImage() : clipboardHostApi.copySelectedImage()) as
        | { ok?: boolean; error?: string }
        | null
        | undefined;
      if (result != null && result.ok === false) {
        const msg = String(result.error ?? "复制图片失败");
        send("CopyImage", { kind: "SetStatusMessage", text: msg });
        options.onError?.("CopyImage", new Error(msg));
      } else {
        send("CopyImage", { kind: "SetStatusMessage", text: "已复制图片到剪贴板" });
      }
    } catch (error) {
      options.onError?.("CopyImage", error);
    }
  });
  register("PasteQuickIdentify", () => {
    try {
      if (ctx.pasteQuickIdentify) {
        ctx.pasteQuickIdentify();
      } else {
        const img = clipboardHostApi.readImage();
        const cur = shellUi.quickIdentify();
        const resolvedPath = img.path ? (fileUriToPath(img.path) ?? img.path) : null;
        if (img.ok && !img.empty && (img.dataUri || resolvedPath)) {
          const displayName = resolvedPath ? (baseNameOf(resolvedPath) || "剪贴板图片") : "剪贴板图片";
          updateQuickIdentify({
            open: true,
            imageDataUri: img.dataUri ?? null,
            annotatedDataUri: null,
            imagePath: resolvedPath,
            displayName,
            imageWidth: img.width ?? null,
            imageHeight: img.height ?? null,
            selectedSubjectIndex: 0,
            lastResult: null,
            status: "已从剪贴板读取图片",
            pasteRequest: cur.pasteRequest + 1,
          });
        } else {
          updateQuickIdentify({
            open: true,
            status: img.error ?? "剪贴板中未检测到图片",
            pasteRequest: cur.pasteRequest + 1,
          });
        }
      }
      send("PasteQuickIdentify", {
        kind: "OpenDialog",
        dialog: { kind: "pluginModal", pluginId: "com.pitta.ext.recognition-workbench", slotId: "quick_identify" },
      });
    } catch (error) {
      options.onError?.("PasteQuickIdentify", error);
    }
  });

  for (const name of UI_ACTIONS) {
    const handler: ActionHandler = () => {
      switch (name) {
        case "OpenCommandPalette":
          ctx.openCommandPalette();
          return;
        case "ToggleTaskCenter":
          ctx.toggleTaskCenter();
          return;
        case "ToggleLeftPanel":
          ctx.toggleDock("left");
          return;
        case "ToggleRightPanel":
          ctx.toggleDock("right");
          return;
        case "ToggleBottomPanel":
          ctx.toggleDock("bottom");
          return;
        case "ActivateRightInfo":
          ctx.activateRightPanel("info");
          return;
        case "ActivateRightAdjust":
          ctx.activateRightPanel("adjust");
          return;
        case "ActivateRightReview":
          ctx.activateRightPanel("review");
          return;
        case "FocusSearch":
          ctx.focusSearch?.();
          return;
        case "QuickIdentifyPickFile": {
          const cur = shellUi.quickIdentify();
          updateQuickIdentify({ pickFileRequest: cur.pickFileRequest + 1 });
          return;
        }
        case "QuickIdentifyToggleBbox": {
          const cur = shellUi.quickIdentify();
          updateQuickIdentify({ showBbox: !cur.showBbox });
          return;
        }
        case "QuickIdentifyZoomIn":
          zoomQuickIdentify(1.25);
          return;
        case "QuickIdentifyZoomOut":
          zoomQuickIdentify(0.8);
          return;
        case "QuickIdentifyZoomReset":
          zoomQuickIdentify("reset");
          return;
        case "QuickIdentifyCenterSubject": {
          const cur = shellUi.quickIdentify();
          updateQuickIdentify({ centerRequest: cur.centerRequest + 1 });
          return;
        }
        case "ImportSubmit":
          requestImportSubmit();
          return;
        case "ImportTogglePreview":
          toggleImportGridPreview();
          return;
        case "ImportInvertSelection":
          invertImportGridSelection();
          return;
        case "ImportSelectPrev":
          moveImportGridFocus(-1, true);
          return;
        case "ImportSelectNext":
          moveImportGridFocus(1, true);
          return;
        case "ImportSelectUp":
          moveImportGridFocus(-Math.max(1, shellUi.importGrid().columns), true);
          return;
        case "ImportSelectDown":
          moveImportGridFocus(Math.max(1, shellUi.importGrid().columns), true);
          return;
        case "OpenSubjectReview":
          ctx.activateRightPanel("review");
          return;
        case "ReviewOpenCatalogSearch":
          if (ctx.openReviewCatalogSearch) {
            ctx.openReviewCatalogSearch();
          } else {
            ctx.activateRightPanel("review");
            shellUi.reviewGroupFocusMode.set(false);
            shellUi.reviewInlineSearchOpen.set(true);
            shellUi.catalogSearchRequest.set(shellUi.catalogSearchRequest() + 1);
          }
          return;
        case "ReviewToggleNeedsReviewOnly": {
          const next = !shellUi.reviewNeedsReviewOnly();
          if (next) {
            shellUi.reviewClusterSpecies.set(null);
            shellUi.reviewCheckedIndices.set([]);
            shellUi.reviewGroupFocusMode.set(true);
          } else {
            shellUi.reviewGroupFocusMode.set(false);
          }
          shellUi.reviewNeedsReviewOnly.set(next);
          return;
        }
        case "ReviewToggleClusterWall":
          if (shellUi.reviewClusterSpecies() != null) {
            shellUi.reviewClusterSpecies.set(null);
            shellUi.reviewCheckedIndices.set([]);
            shellUi.reviewGroupFocusMode.set(false);
          } else {
            shellUi.reviewInlineSearchOpen.set(false);
            shellUi.reviewNeedsReviewOnly.set(false);
            shellUi.reviewCheckedIndices.set([]);
            shellUi.reviewGroupFocusMode.set(true);
            shellUi.reviewClusterSpecies.set("");
          }
          return;
        case "ToggleGridBirdCrop":
          toggleGridBirdCrop();
          return;
        case "OpenBirdLookup": {
          const dlg = findRegisteredDialog(undefined, "bird_lookup");
          if (dlg == null) return;
          shellUi.closePopoversRequest.set(shellUi.closePopoversRequest() + 1);
          ctx.dispatch({
            kind: "OpenDialog",
            dialog: { kind: "pluginModal", pluginId: dlg.pluginId, slotId: dlg.slotId },
          });
          return;
        }
        default:
          return;
      }
    };
    register(name, handler);
  }

  for (const name of UNHANDLED_ACTIONS) {
    register(name, () => {});
  }

  return {
    registered: removers.length,
    handled: [...HANDLED_ACTIONS],
    unhandled: [...UNHANDLED_ACTIONS],
    dispose: () => {
      for (const remove of removers) remove();
    },
  };
}
