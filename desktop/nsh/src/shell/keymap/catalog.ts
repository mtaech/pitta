// 动作目录：中文名、英文名与所属分组。命令面板检索、快捷键提示与动作处理器共用。
import { ACTION_GROUPS, ACTION_NAMES, type ActionGroup, type ActionName } from "./actions";

export type ActionMeta = {
  name: ActionName;
  /** 中文名：命令面板主标题与检索。 */
  label: string;
  /** 英文名：检索词与次要显示。 */
  english: string;
  group: ActionGroup;
  /** 分组中文名。 */
  groupLabel: string;
};

const LABELS: Record<ActionName, { label: string; english: string }> = {
  // 导航与视图
  Prev: { label: "上一张", english: "Previous" },
  Next: { label: "下一张", english: "Next" },
  Home: { label: "第一张", english: "Home" },
  End: { label: "最后一张", english: "End" },
  PrevMember: { label: "同组上一成员", english: "Previous Member" },
  NextMember: { label: "同组下一成员", english: "Next Member" },
  ToggleView: { label: "切换视图", english: "Toggle View" },
  Slideshow: { label: "幻灯片放映", english: "Slideshow" },
  TogglePlay: { label: "暂停或播放", english: "Toggle Play" },
  ZoomIn: { label: "放大", english: "Zoom In" },
  ZoomOut: { label: "缩小", english: "Zoom Out" },
  Escape: { label: "取消或返回", english: "Escape" },
  // 标记与连拍选优
  Rate0: { label: "清除评分", english: "Rate 0" },
  Rate1: { label: "评一星", english: "Rate 1" },
  Rate2: { label: "评二星", english: "Rate 2" },
  Rate3: { label: "评三星", english: "Rate 3" },
  Rate4: { label: "评四星", english: "Rate 4" },
  Rate5: { label: "评五星", english: "Rate 5" },
  SetColorRed: { label: "标红色", english: "Color Red" },
  SetColorYellow: { label: "标黄色", english: "Color Yellow" },
  SetColorGreen: { label: "标绿色", english: "Color Green" },
  SetColorBlue: { label: "标蓝色", english: "Color Blue" },
  SetColorPurple: { label: "标紫色", english: "Color Purple" },
  SetFlagPick: { label: "标为入选", english: "Flag Pick" },
  SetFlagReject: { label: "标为剔除", english: "Flag Reject" },
  ClearFlag: { label: "清除旗标", english: "Clear Flag" },
  RunImageTaggers: { label: "运行图像标签", english: "Run Image Taggers" },
  Delete: { label: "删除", english: "Delete" },
  // 识别与叠加
  RecognizeSelected: { label: "识别选中项", english: "Recognize Selected" },
  RecognizeAllUnrecognized: { label: "识别全部未识别项", english: "Recognize All Unrecognized" },
  ReRecognizeAll: { label: "重新识别全部", english: "Re-recognize All" },
  ToggleBbox: { label: "显示或隐藏检测框", english: "Toggle Bounding Box" },
  ToggleFocus: { label: "显示或隐藏对焦区域", english: "Toggle Focus" },
  ToggleClipping: { label: "显示或隐藏过曝提示", english: "Toggle Clipping" },
  CycleFocusPeaking: { label: "切换峰值对焦", english: "Cycle Focus Peaking" },
  ToggleShadowBoost: { label: "切换暗部提亮", english: "Toggle Shadow Boost" },
  OpenSpeciesCorrect: { label: "物种校正", english: "Species Correct" },
  ToggleRegionSelect: { label: "框选识别", english: "Region Select" },
  // 预览显示人机工程
  CenterSubject: { label: "主体居中放大", english: "Center Subject" },
  ToggleGridBirdCrop: { label: "鸟体裁切视图", english: "Bird Crop View" },
  ToggleLightsOut: { label: "切换关灯模式", english: "Toggle Lights Out" },
  FocusSearch: { label: "聚焦检索框", english: "Focus Search" },
  ToggleCompare: { label: "双图对比", english: "Toggle Compare" },
  // BioCLIP 语义检索
  FindSimilar: { label: "找相似画面", english: "Find Similar" },
  ExtractEmbeddings: { label: "提取语义向量", english: "Extract Embeddings" },
  ToggleSemanticBar: { label: "展开或收起语义栏", english: "Toggle Semantic Bar" },
  // 调整参数复制粘贴
  CopyAdjustments: { label: "复制调整参数", english: "Copy Adjustments" },
  PasteAdjustments: { label: "粘贴调整参数", english: "Paste Adjustments" },
  // 曝光微调
  AdjustExposureUp: { label: "提高曝光", english: "Exposure Up" },
  AdjustExposureDown: { label: "降低曝光", english: "Exposure Down" },
  AdjustExposureUpCoarse: { label: "大幅提高曝光", english: "Exposure Up Coarse" },
  AdjustExposureDownCoarse: { label: "大幅降低曝光", english: "Exposure Down Coarse" },
  // 选择与撤销
  SelectAll: { label: "全选", english: "Select All" },
  DeselectAll: { label: "取消全选", english: "Deselect All" },
  Undo: { label: "撤销", english: "Undo" },
  // 面板与系统
  CopyImage: { label: "复制图像", english: "Copy Image" },
  ToggleLeftPanel: { label: "切换左侧面板", english: "Toggle Left Panel" },
  ToggleRightPanel: { label: "切换右侧面板", english: "Toggle Right Panel" },
  ToggleBottomPanel: { label: "切换底部面板", english: "Toggle Bottom Panel" },
  OpenCommandPalette: { label: "打开命令面板", english: "Command Palette" },
  OpenPlugins: { label: "打开插件中心", english: "Plugins" },
  ActivateRightInfo: { label: "右侧信息面板", english: "Right Info Panel" },
  ActivateRightAdjust: { label: "右侧调整面板", english: "Right Adjust Panel" },
  ActivateRightReview: { label: "右侧校核面板", english: "Right Review Panel" },
  ToggleTaskCenter: { label: "任务中心", english: "Task Center" },
  Rescan: { label: "重新扫描", english: "Rescan" },
  OpenDirectory: { label: "打开目录", english: "Open Directory" },
  OpenImport: { label: "导入照片", english: "Import" },
  OpenQuickIdentify: { label: "快速识图", english: "Quick Identify" },
  PasteQuickIdentify: { label: "粘贴图像识图", english: "Paste Quick Identify" },
  QuickIdentifyPickFile: { label: "快速识图选择文件", english: "Quick Identify Pick File" },
  QuickIdentifyToggleBbox: { label: "快速识图检测框", english: "Quick Identify Bounding Box" },
  QuickIdentifyZoomIn: { label: "快速识图放大", english: "Quick Identify Zoom In" },
  QuickIdentifyZoomOut: { label: "快速识图缩小", english: "Quick Identify Zoom Out" },
  QuickIdentifyZoomReset: { label: "快速识图重置缩放", english: "Quick Identify Zoom Reset" },
  QuickIdentifyCenterSubject: { label: "快速识图主体居中", english: "Quick Identify Center Subject" },
  ImportSubmit: { label: "提交导入", english: "Import Submit" },
  ImportTogglePreview: { label: "切换导入预览", english: "Import Toggle Preview" },
  ImportInvertSelection: { label: "导入反选", english: "Import Invert Selection" },
  ImportSelectPrev: { label: "导入选择上一项", english: "Import Select Previous" },
  ImportSelectNext: { label: "导入选择下一项", english: "Import Select Next" },
  ImportSelectUp: { label: "导入选择上一行", english: "Import Select Up" },
  ImportSelectDown: { label: "导入选择下一行", english: "Import Select Down" },
  OpenSettings: { label: "打开设置", english: "Settings" },
  OpenBirdLookup: { label: "鸟名速查词典", english: "Bird Lookup Dictionary" },
  // 导出
  Export: { label: "导出", english: "Export" },
  // 保存到电脑
  StartCopy: { label: "开始保存到电脑", english: "Start Copy" },
  CancelCopy: { label: "取消保存到电脑", english: "Cancel Copy" },
  RefreshRemovableDrives: { label: "刷新可移动磁盘", english: "Refresh Removable Drives" },
  ToggleThemeMode: { label: "切换主题模式", english: "Toggle Theme Mode" },
  // 群鸟多主体校核台
  OpenSubjectReview: { label: "打开校核台", english: "Subject Review" },
  ReviewPrevSubject: { label: "上一主体", english: "Previous Subject" },
  ReviewNextSubject: { label: "下一主体", english: "Next Subject" },
  ReviewPickCandidate1: { label: "选择候选一", english: "Pick Candidate 1" },
  ReviewPickCandidate2: { label: "选择候选二", english: "Pick Candidate 2" },
  ReviewPickCandidate3: { label: "选择候选三", english: "Pick Candidate 3" },
  ReviewPickCandidate4: { label: "选择候选四", english: "Pick Candidate 4" },
  ReviewPickCandidate5: { label: "选择候选五", english: "Pick Candidate 5" },
  ReviewConfirmSubject: { label: "确认主体", english: "Confirm Subject" },
  ReviewConfirmAllSubjects: { label: "确认整张主体", english: "Confirm All Subjects" },
  ReviewSkipSubject: { label: "跳过当前主体", english: "Skip Subject" },
  ReviewDeleteSubject: { label: "删除主体", english: "Delete Subject" },
  ReviewOpenCatalogSearch: { label: "打开物种检索", english: "Catalog Search" },
  ReviewToggleNeedsReviewOnly: { label: "仅看待复核主体", english: "Toggle Needs Review Only" },
  ReviewToggleClusterWall: { label: "同种聚合核对", english: "Toggle Cluster Wall" },
  ReviewExit: { label: "退出校核台", english: "Exit Review" },
  ReviewNextPhoto: { label: "下一张照片", english: "Next Photo" },
  ReviewPrevPhoto: { label: "上一张照片", english: "Previous Photo" },
  // 裁切与拉直
  ToggleCropOverlay: { label: "裁切", english: "Crop" },
  ConfirmCrop: { label: "确认裁切", english: "Confirm Crop" },
  CancelCrop: { label: "取消裁切", english: "Cancel Crop" },
  ResetCrop: { label: "重置裁切", english: "Reset Crop" },
  CycleCropGuide: { label: "切换裁切参考线", english: "Cycle Crop Guide" },
  FlipCropGuideOrientation: { label: "翻转参考线方向", english: "Flip Guide Orientation" },
  FlipCropOrientation: { label: "翻转裁切方向", english: "Flip Crop Orientation" },
  ToggleCropAspectLock: { label: "锁定裁切比例", english: "Lock Crop Aspect" },
  CycleCropOverlayVisibility: { label: "切换裁切遮罩", english: "Cycle Crop Overlay" },
  ToggleCropStraighten: { label: "拉直", english: "Straighten" },
  Rotate90Cw: { label: "顺时针旋转 90 度", english: "Rotate 90 CW" },
  Rotate90Ccw: { label: "逆时针旋转 90 度", english: "Rotate 90 CCW" },
  FlipHorizontal: { label: "水平翻转", english: "Flip Horizontal" },
  FlipVertical: { label: "垂直翻转", english: "Flip Vertical" },
};

const GROUP_OF = new Map<ActionName, ActionGroup>();
for (const group of Object.keys(ACTION_GROUPS) as ActionGroup[]) {
  for (const action of ACTION_GROUPS[group].actions) GROUP_OF.set(action, group);
}

/** 116 个动作的目录，顺序与 ACTION_NAMES 一致。 */
export const ACTION_CATALOG: readonly ActionMeta[] = ACTION_NAMES.map((name) => {
  const group = GROUP_OF.get(name) ?? "system";
  const meta = LABELS[name];
  return { name, label: meta.label, english: meta.english, group, groupLabel: ACTION_GROUPS[group].label };
});

const BY_NAME = new Map<ActionName, ActionMeta>(ACTION_CATALOG.map((m) => [m.name, m]));

export function actionMeta(name: ActionName): ActionMeta {
  return BY_NAME.get(name) as ActionMeta;
}

export type CatalogMatch = ActionMeta & { shortcut: string; score: number };

/** 按中文名、英文名、动作名与分组名检索动作；空查询返回全部。 */
export function searchActions(query: string, shortcutOf: (name: ActionName) => string): CatalogMatch[] {
  const q = query.trim().toLowerCase();
  const out: CatalogMatch[] = [];
  for (const meta of ACTION_CATALOG) {
    const shortcut = shortcutOf(meta.name);
    const haystack = [meta.label, meta.english, meta.name, meta.groupLabel, shortcut].join(" ").toLowerCase();
    if (q !== "" && !haystack.includes(q)) continue;
    let score = 0;
    if (q !== "") {
      const lowerLabel = meta.label.toLowerCase();
      const lowerEnglish = meta.english.toLowerCase();
      if (lowerLabel.startsWith(q)) score = 4;
      else if (lowerEnglish.startsWith(q)) score = 3;
      else if (lowerLabel.includes(q)) score = 2;
      else if (lowerEnglish.includes(q)) score = 2;
      else score = 1;
    }
    out.push({ ...meta, shortcut, score });
  }
  out.sort((a, b) => b.score - a.score);
  return out;
}
