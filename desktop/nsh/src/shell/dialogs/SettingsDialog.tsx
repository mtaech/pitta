// 偏好设置中心（5 页）：通用设置、界面字体、识别与插件、快捷键指南、关于与诊断。
// 引擎有 SetSetting 命令时读取初始值并在保存时派发变更；缺失时按钮置灰并提示缺命令。
import { Scroll, setColorScheme, signal, Text, token, View } from "nsh";
import type { JSX } from "nsh";
import { Switch, ToggleGroup, ToggleGroupItem } from "nsh-longbridge";
import { StateApi, TaskApi } from "pitta-native";
import { Badge, Button, CompositeInput, EmptyState, Icon } from "../../kit";
import { focusRing, HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { registeredPanelsByKind } from "../plugins";
import { getBuiltinHostApi } from "../plugins/hostApi";
import { formatShortcutForPlatform } from "../platform";
import {
  legacyModeForClassifierModel,
  readClassifierModelCatalog,
  resolveSelectedClassifierModel,
  type ClassifierModelOption,
} from "../state";
import { textStyle } from "../style";
import {
  closeDialog,
  dispatchState,
  hasCommand,
  readSettings,
  readShellState,
  runFileCommand,
  type DensityMode,
  type DetectionSource,
  type DialogSettings,
  type FilterGuardMode,
  type RecognitionClassifierMode,
  type StackMode,
  type ThemeMode,
  type TileDetectionMode,
  type ViewingBackground,
} from "./api";
import { DialogInput, missingCommandHint } from "./common";
import { DialogFrame, SubmitAction } from "./DialogFrame";
import { ClassifierModelSelect } from "./PluginModalDialog";

type SettingsTab = "general" | "typography" | "recognition" | "shortcuts" | "about";

/** 设置项写入命令缺失时的说明。 */
export const SETTINGS_MISSING_COMMAND = missingCommandHint("SetSetting");

const NAV_TABS: { id: SettingsTab; label: string; icon: string; testID: string }[] = [
  { id: "general", label: "通用设置", icon: "sliders", testID: "settings-nav-general" },
  { id: "typography", label: "界面字体", icon: "edit", testID: "settings-nav-typography" },
  { id: "recognition", label: "识别与插件", icon: "sparkles", testID: "settings-nav-recognition" },
  { id: "shortcuts", label: "快捷键指南", icon: "terminal", testID: "settings-nav-shortcuts" },
  { id: "about", label: "关于与诊断", icon: "info", testID: "settings-nav-about" },
];

const THEME_OPTIONS: { value: ThemeMode; label: string }[] = [
  { value: "dark", label: "深色" },
  { value: "light", label: "浅色" },
  { value: "system", label: "跟随系统" },
];

const ACCENT_OPTIONS: { value: string; label: string; swatchToken: "primary" | "pitta-success" | "chart-3" | "chart-1" | "foreground" }[] = [
  { value: "system", label: "跟随系统", swatchToken: "primary" },
  { value: "moss", label: "林苔绿", swatchToken: "pitta-success" },
  { value: "kingfisher", label: "翠羽蓝", swatchToken: "chart-3" },
  { value: "sandstone", label: "暖岩棕", swatchToken: "chart-1" },
  { value: "ink", label: "极简墨白", swatchToken: "foreground" },
];

const DENSITY_OPTIONS: { value: DensityMode; label: string }[] = [
  { value: "comfortable", label: "标准" },
  { value: "compact", label: "紧凑" },
];

const GRID_COLUMNS_OPTIONS: { value: string; label: string }[] = [
  { value: "2", label: "2 列" },
  { value: "3", label: "3 列" },
  { value: "4", label: "4 列" },
  { value: "5", label: "5 列" },
];

const STACK_MODE_OPTIONS: { value: StackMode; label: string }[] = [
  { value: "none", label: "不堆叠" },
  { value: "by_file_name", label: "同名合并" },
  { value: "by_time", label: "时间连拍" },
];

const VIEWING_BG_OPTIONS: { value: ViewingBackground; label: string }[] = [
  { value: "follow_theme", label: "跟随主题" },
  { value: "black", label: "纯黑" },
  { value: "charcoal", label: "深炭灰" },
  { value: "mid_gray", label: "中灰" },
  { value: "gray18", label: "18% 灰" },
];

const FILTER_GUARD_OPTIONS: { value: FilterGuardMode; label: string }[] = [
  { value: "lock", label: "无筛选时锁定批量操作" },
  { value: "confirm", label: "每次批量操作前确认" },
];

const FONT_PRESET_OPTIONS: { value: string; label: string }[] = [
  { value: "Noto Sans SC", label: "Noto Sans SC" },
  { value: "Source Han Sans CN", label: "Source Han Sans CN" },
  { value: "Microsoft YaHei", label: "Microsoft YaHei" },
  { value: "PingFang SC", label: "PingFang SC" },
  { value: "System", label: "System" },
];

const DETECTION_SOURCE_OPTIONS: { value: DetectionSource; label: string }[] = [
  { value: "yolo", label: "全图 YOLO" },
  { value: "focus", label: "优先对焦点" },
];

const COUNTRY_OPTIONS: { value: string; label: string }[] = [
  { value: "CN", label: "中国 CN" },
  { value: "GLOBAL", label: "全球 GLOBAL" },
];

const PROVINCE_OPTIONS: readonly { value: string; label: string }[] = [
  { value: "", label: "全国" },
  { value: "北京市", label: "北京" },
  { value: "天津市", label: "天津" },
  { value: "河北省", label: "河北" },
  { value: "山西省", label: "山西" },
  { value: "内蒙古自治区", label: "内蒙古" },
  { value: "辽宁省", label: "辽宁" },
  { value: "吉林省", label: "吉林" },
  { value: "黑龙江省", label: "黑龙江" },
  { value: "上海市", label: "上海" },
  { value: "江苏省", label: "江苏" },
  { value: "浙江省", label: "浙江" },
  { value: "安徽省", label: "安徽" },
  { value: "福建省", label: "福建" },
  { value: "江西省", label: "江西" },
  { value: "山东省", label: "山东" },
  { value: "河南省", label: "河南" },
  { value: "湖北省", label: "湖北" },
  { value: "湖南省", label: "湖南" },
  { value: "广东省", label: "广东" },
  { value: "广西壮族自治区", label: "广西" },
  { value: "海南省", label: "海南" },
  { value: "重庆市", label: "重庆" },
  { value: "四川省", label: "四川" },
  { value: "贵州省", label: "贵州" },
  { value: "云南省", label: "云南" },
  { value: "西藏自治区", label: "西藏" },
  { value: "陕西省", label: "陕西" },
  { value: "甘肃省", label: "甘肃" },
  { value: "青海省", label: "青海" },
  { value: "宁夏回族自治区", label: "宁夏" },
  { value: "新疆维吾尔自治区", label: "新疆" },
  { value: "台湾省", label: "台湾" },
  { value: "香港特别行政区", label: "香港" },
  { value: "澳门特别行政区", label: "澳门" },
];

/** 将旧版简写省份（如「江西」「内蒙古」）归一化为标准全称（如「江西省」「内蒙古自治区」）；全国或空串返回 `""`。 */
export function normalizeProvinceValue(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed === "" || trimmed === "全国") return "";
  for (const opt of PROVINCE_OPTIONS) {
    if (opt.value !== "" && (trimmed === opt.value || trimmed === opt.label)) {
      return opt.value;
    }
  }
  const stem = trimmed.replace(/(?:壮族自治区|回族自治区|维吾尔自治区|特别行政区|自治区|省|市)$/u, "");
  if (stem === "内蒙") return "内蒙古自治区";
  for (const opt of PROVINCE_OPTIONS) {
    if (opt.value !== "" && stem === opt.label) {
      return opt.value;
    }
  }
  return trimmed;
}

const TILE_DETECTION_OPTIONS: { value: TileDetectionMode; label: string }[] = [
  { value: "auto", label: "自动" },
  { value: "always", label: "始终" },
  { value: "off", label: "关闭" },
];

const MAX_SUBJECTS_OPTIONS: { value: string; label: string }[] = [
  { value: "4", label: "4 个" },
  { value: "8", label: "8 个" },
  { value: "16", label: "16 个" },
  { value: "32", label: "32 个" },
];

const REVIEW_THRESHOLD_OPTIONS: { value: string; label: string }[] = [
  { value: "30", label: "30%" },
  { value: "50", label: "50%" },
  { value: "70", label: "70%" },
  { value: "80", label: "80%" },
];

const IDLE_UNLOAD_OPTIONS: { value: string; label: string }[] = [
  { value: "0", label: "关闭" },
  { value: "5", label: "5 分钟" },
  { value: "15", label: "15 分钟" },
  { value: "30", label: "30 分钟" },
];

type PluginSettingsPageSummary = {
  id: string;
  name: string;
  description: string;
};

const PLUGIN_SETTINGS_PAGES: PluginSettingsPageSummary[] = [
  {
    id: "com.pitta.ext.recognition-workbench",
    name: "识别工作台",
    description: "管理主体检测、物种分类管线与复核队列行为",
  },
  {
    id: "com.pitta.ext.birding-atlas",
    name: "鸟类图鉴",
    description: "配置本地物种名录显示与分布检索策略",
  },
  {
    id: "com.pitta.ext.footprint-map",
    name: "足迹地图",
    description: "配置拍摄点聚类精度与地图底图偏好",
  },
];

type ShortcutEntry = {
  label: string;
  keys: string;
  description: string;
  keywords: string;
};

type ShortcutGroup = {
  id: string;
  testID: string;
  title: string;
  description: string;
  items: ShortcutEntry[];
};

const SHORTCUT_GROUPS: ShortcutGroup[] = [
  {
    id: "browse",
    testID: "settings-shortcuts-browse",
    title: "浏览与视图导航",
    description: "照片切换、缩放审焦与预览叠加开关",
    items: [
      { label: "切换照片 / 跳至首尾", keys: "← / → / Home / End", description: "在网格与预览中切换照片或跳转首尾", keywords: "导航 方向键 上一张 下一张 home end" },
      { label: "视图切换（网格 / 预览）", keys: "G / 双击", description: "在缩略图网格与大图预览间切换", keywords: "视图 网格 预览 大图 grid preview" },
      { label: "预览缩放", keys: "= / -", description: "在单张预览模式下放大或缩小画面", keywords: "缩放 放大 缩小 zoom" },
      { label: "幻灯片放映 / 暂停", keys: "S / Space", description: "全屏自动轮播放映，空格暂停或继续", keywords: "幻灯片 放映 全屏 slideshow space" },
      { label: "主体检测框叠加", keys: "V", description: "开关主体检测框与标注显示", keywords: "检测框 yolo 标注 box" },
      { label: "相机对焦点叠加", keys: "F", description: "叠加显示拍摄时硬件对焦点框", keywords: "对焦点 相机 focus" },
      { label: "高光/暗部溢出警告", keys: "O", description: "过曝红色高亮，欠曝蓝色高亮", keywords: "剪切 溢出 过曝 欠曝 clipping" },
      { label: "对焦峰值叠加", keys: "Shift+P", description: "高亮合焦像素检查羽丝与眼神光", keywords: "对焦 峰值 清晰度 peaking" },
      { label: "暗部提亮（仅预览）", keys: "Shift+S", description: "预览层强拉暗部，不修改原参数", keywords: "暗部 提亮 逆光 shadow boost" },
      { label: "按住对比原图", keys: "\\ (按住)", description: "按住反斜杠临时对比未处理原图", keywords: "对比 原图 before after" },
      { label: "快速手动物种修正", keys: "Shift+K", description: "打开物种修正弹窗并保护人工核实", keywords: "修正 物种 拼音 species" },
      { label: "堆叠内切换激活照片", keys: "Q / E", description: "在当前堆叠组中切换激活文件", keywords: "堆叠 raw jpeg 切换" },
      { label: "聚焦实时检索框", keys: "Ctrl+F", description: "聚焦筛选栏实时搜索框", keywords: "搜索 检索 过滤 search" },
      { label: "双图同步对比模式", keys: "C", description: "在预览模式下并排对比两张照片", keywords: "对比 双图 连拍 compare" },
      { label: "主体框放大居中", keys: "Z", description: "把主体框放大到视口 70% 并居中", keywords: "主体 居中 放大 subject" },
      { label: "熄灯模式", keys: "L", description: "淡出顶栏与侧栏只留照片", keywords: "熄灯 暗房 沉浸 lights out" },
    ],
  },
  {
    id: "mark",
    testID: "settings-shortcuts-mark",
    title: "评级色标旗标与识别",
    description: "星级评分、五色标签、旗标及 AI 识别触发",
    items: [
      { label: "1-5 星评级 / 清除", keys: "1-5 / 0", description: "快速设定星级或按 0 清除星级", keywords: "评级 评分 星级 star rate" },
      { label: "五色彩色标签", keys: "6 / 7 / 8 / 9 / Ctrl+6", description: "红、黄、绿、蓝、紫色标签", keywords: "色标 标签 红 黄 绿 蓝 紫 color" },
      { label: "旗标标记（入选/淘汰/清除）", keys: "P / X / U", description: "P 入选、X 淘汰、U 清除旗标", keywords: "旗标 入选 淘汰 pick reject unflag" },
      { label: "AI 识别所选照片", keys: "B", description: "对当前选中照片运行 AI 识别管线", keywords: "识别 鸟种 ai recognize" },
      { label: "批量识别 / 重新识别全部", keys: "Ctrl+B / Ctrl+Shift+B", description: "识别全部未识别或重新识别目录", keywords: "批量 识别 全部 重新识别" },
    ],
  },
  {
    id: "crop",
    testID: "settings-shortcuts-crop",
    title: "调色与裁切",
    description: "曝光微调、参数复制粘贴与独立裁切拉直上下文",
    items: [
      { label: "进入 / 确认裁切与拉直", keys: "R / Enter", description: "预览态按 R 进入，Enter 确认应用", keywords: "裁切 拉直 构图 crop" },
      { label: "曝光微调", keys: "[ / ] / Shift+[ / Shift+]", description: "单档 ±0.3 EV，Shift 三档 ±0.9 EV", keywords: "曝光 微调 调色 exposure" },
      { label: "复制 / 粘贴调整参数", keys: "Ctrl+Shift+C / Ctrl+Shift+V", description: "批量同步非破坏性调色参数", keywords: "调色 复制 粘贴 参数" },
      { label: "构图参考线 / 翻转方向", keys: "O / Shift+O", description: "循环辅助线与翻转黄金螺旋方向", keywords: "裁切 参考线 三分法 黄金分割" },
      { label: "翻转横竖 / 锁定宽高比", keys: "X / A", description: "切换横竖裁切框或宽高比锁定", keywords: "裁切 横竖 宽高比 锁定" },
      { label: "参考线显隐 / 重置裁切", keys: "H / Ctrl+Alt+R", description: "切换参考线显隐或重置裁切框", keywords: "裁切 参考线 重置" },
    ],
  },
  {
    id: "global",
    testID: "settings-shortcuts-global",
    title: "选择面板与全局",
    description: "命令面板、插件中心、侧栏底栏切换与文件操作",
    items: [
      { label: "打开命令面板", keys: "Ctrl+K / Ctrl+Shift+P", description: "搜索并执行内置命令与插件动作", keywords: "命令面板 搜索 command palette" },
      { label: "打开插件中心", keys: "Ctrl+Shift+X", description: "浏览与启停已安装插件和扩展", keywords: "插件 扩展 市场 plugins" },
      { label: "打开应用设置", keys: "Ctrl+,", description: "在任意上下文打开偏好设置中心", keywords: "设置 偏好 settings" },
      { label: "快速识图 / 粘贴识图", keys: "Ctrl+Shift+Q / Ctrl+V", description: "打开快速识图或粘贴剪贴板图片", keywords: "快速识图 粘贴 剪贴板" },
      { label: "复制当前照片", keys: "Ctrl+C", description: "复制选中照片到系统剪贴板", keywords: "复制 剪贴板 copy" },
      { label: "全选 / 取消全选", keys: "Ctrl+A / Ctrl+D", description: "选中全部可见照片或清除选中", keywords: "全选 取消全选 select" },
      { label: "删除到回收站", keys: "Delete / Backspace", description: "安全移至回收站（伴侣文件联动）", keywords: "删除 回收站 delete trash" },
      { label: "撤销操作", keys: "Ctrl+Z", description: "撤销上一次批量、调色或删主体", keywords: "撤销 undo" },
      { label: "左栏 / 右栏 / 底栏显隐", keys: "Ctrl+[ / Ctrl+] / Ctrl+J", description: "快速折叠或展开三处停靠面板", keywords: "侧边栏 底部面板 折叠 展开 dock" },
      { label: "切换右侧检查器页签", keys: "Alt+1 / Alt+2 / Alt+R", description: "信息、调整与主体校核台切换", keywords: "右栏 信息 调整 校核" },
      { label: "打开任务中心", keys: "Ctrl+Shift+T", description: "查看导出、下载与扫描任务进度", keywords: "任务 后台 进度 task" },
      { label: "打开目录 / 重扫目录", keys: "Ctrl+O / F5", description: "切换照片目录或重新扫描元数据", keywords: "打开 目录 刷新 重扫 rescan" },
      { label: "打开导入工作区", keys: "Ctrl+Shift+I", description: "打开导入窗口扫描并去重存储卡", keywords: "导入 存储卡 import" },
      { label: "导出照片 / 保存到电脑", keys: "Ctrl+E / Ctrl+Shift+S", description: "打开导出弹窗或启动复制任务", keywords: "导出 保存 复制 export" },
      { label: "关闭弹窗 / 取消", keys: "Esc", description: "按优先级关闭弹窗或退出当前模式", keywords: "退出 取消 关闭 esc" },
    ],
  },
  {
    id: "import",
    testID: "settings-shortcuts-import",
    title: "导入工作区",
    description: "导入窗口独立键盘上下文",
    items: [
      { label: "定位照片", keys: "← / → / ↑ / ↓ / Home / End", description: "在导入网格或预览中移动焦点", keywords: "导入 方向键 导航 import" },
      { label: "区间连选", keys: "Shift + 方向键", description: "从锚点位置连续勾选到目标照片", keywords: "导入 连选 多选 区间 shift" },
      { label: "切换当前项勾选", keys: "Space", description: "勾选或取消勾选当前照片组", keywords: "导入 勾选 空格 space" },
      { label: "切换单张高清预览", keys: "Enter / G / 双击", description: "网格与单张高清预览间切换", keywords: "导入 预览 双击 enter" },
      { label: "全选 / 清空 / 反选", keys: "Ctrl+A / Ctrl+D / Ctrl+I", description: "操作当前筛选可见的照片集合", keywords: "导入 全选 清空 反选" },
      { label: "执行导入", keys: "Ctrl+Enter", description: "按当前模式提交导入任务", keywords: "导入 提交 执行 ctrl+enter" },
      { label: "四层渐进退出", keys: "Esc", description: "失焦回网格 / 取消确认 / 退预览 / 关闭", keywords: "导入 退出 取消 esc" },
    ],
  },
  {
    id: "review",
    testID: "settings-shortcuts-review",
    title: "主体校核台",
    description: "校核面板聚焦时的独立键位上下文",
    items: [
      { label: "打开主体校核", keys: "Shift+R", description: "打开或聚焦右侧主体校核面板", keywords: "校核 主体 复核 review" },
      { label: "切换主体", keys: "← / →", description: "在上一只或下一只主体间切换", keywords: "校核 主体 切换 subject" },
      { label: "选定 Top-5 候选", keys: "1-5", description: "直接改判为对应候选物种", keywords: "校核 候选 改判 top5" },
      { label: "确认当前主体", keys: "Enter", description: "标为已确认并跳至下一只待复核", keywords: "校核 确认 verified enter" },
      { label: "删除当前主体", keys: "Delete / Backspace", description: "删除误检主体（支持 Ctrl+Z 撤销）", keywords: "校核 删除 误检 delete" },
      { label: "名录搜索手定", keys: "/", description: "按中文名或学名手动指定物种", keywords: "校核 名录 搜索 手定 catalog" },
      { label: "复核队列翻页", keys: "N / P", description: "跳至复核队列下一张或上一张", keywords: "校核 队列 翻页 n p" },
      { label: "退出校核台焦点", keys: "Esc", description: "退出焦点并返回照片浏览态", keywords: "校核 退出 返回 esc" },
    ],
  },
];

const ARCH_STACK: { label: string; value: string }[] = [
  { label: "界面与运行时", value: "nsh 0.11.1" },
  { label: "原生桥接层", value: "pitta-native" },
  { label: "核心文件引擎", value: "photo-engine" },
  { label: "AI 物种识别管线", value: "ONNX Runtime" },
  { label: "RAW 与元数据后端", value: "ExifTool + FlashRaw" },
];

/** 组内行间 0.5px 内缩分割线。 */
function RowDivider() {
  return (
    <View
      style={{
        height: HAIRLINE,
        marginHorizontal: 14,
        backgroundColor: token("pitta-row-border"),
      }}
    />
  );
}

/** 凹陷轨道式分段单选控件（保持 radiogroup 与 checked 无障碍语义）。 */
function SettingSegment<T extends string>(props: {
  testID: string;
  value: T;
  options: { value: T; label: string }[];
  onChange: (value: T) => void;
  ariaLabel: string;
  wrap?: boolean;
}) {
  return (
    <View
      testID={props.testID}
      role="group"
      accessibilityLabel={props.ariaLabel}
      style={{ flexShrink: 1, minWidth: 0 }}
    >
      <ToggleGroup
        role="radiogroup"
        size="xs"
        spacing={1}
        accessibilityLabel={props.ariaLabel}
        value={[props.value]}
        onChange={(e) => {
          const next = e.value[0];
          if (next != null && next !== props.value) props.onChange(next as T);
        }}
        style={
          props.wrap
            ? { flexDirection: "row", flexWrap: "wrap", gap: 4 }
            : {
                flexDirection: "row",
                flexWrap: "wrap",
                alignItems: "center",
                gap: 2,
                padding: 2,
                borderRadius: 6,
                backgroundColor: token("pitta-tab-track"),
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: token("border"),
              }
        }
      >
        <Each of={props.options} key={(option) => option.value}>
          {(option) => {
            const selected = () => option().value === props.value;
            return (
              <ToggleGroupItem
                testID={props.testID + "-" + option().value}
                value={option().value}
                accessibilityLabel={option().label}
                style={
                  props.wrap
                    ? {
                        height: 26,
                        paddingHorizontal: 10,
                        borderRadius: RADIUS.inner,
                        backgroundColor: selected() ? token("selection") : token("pitta-list"),
                        borderWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: selected() ? token("primary") : token("border"),
                      }
                    : {
                        height: 24,
                        paddingHorizontal: 9,
                        borderRadius: RADIUS.inner,
                        backgroundColor: selected() ? token("selection") : "transparent",
                        borderWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: selected() ? token("primary") : "transparent",
                      }
                }
                labelStyle={{
                  fontSize: TEXT.caption,
                  fontWeight: selected() ? "600" : "400",
                  color: selected() ? token("primary") : token("muted-foreground"),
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

/** 对齐统一的设置行：默认左标题右控件，宽控件可设 stacked 上下排布。 */
function SettingRow(props: { label: string; stacked?: boolean; children: JSX.Element }) {
  if (props.stacked === true) {
    return (
      <View
        style={{
          flexDirection: "column",
          gap: 8,
          paddingHorizontal: 14,
          paddingVertical: 10,
        }}
      >
        <Text style={textStyle("label", "foreground", "500")}>{props.label}</Text>
        {props.children}
      </View>
    );
  }
  return (
    <View
      style={{
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "space-between",
        gap: 14,
        minHeight: 42,
        paddingHorizontal: 14,
        paddingVertical: 8,
      }}
    >
      <Text style={[{ flexShrink: 0 }, textStyle("label", "foreground", "500")]}>{props.label}</Text>
      <View style={{ flexShrink: 1, minWidth: 0, flexDirection: "row", justifyContent: "flex-end", alignItems: "center" }}>
        {props.children}
      </View>
    </View>
  );
}

/** 与 SettingRow 同左对齐、同字号（13px）的开关行。 */
function SettingToggleRow(props: {
  testID: string;
  label: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <View
      testID={props.testID}
      accessible
      role="button"
      accessibilityLabel={props.label}
      accessibilityState={{ checked: props.checked, disabled: false }}
      accessibilityValue={{ text: props.checked ? "on" : "off" }}
      focusable
      onPress={() => props.onChange(!props.checked)}
      style={{
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "space-between",
        gap: 14,
        minHeight: 42,
        paddingHorizontal: 14,
        paddingVertical: 8,
      }}
      hoverStyle={{ backgroundColor: token("accent") }}
      focusStyle={{ ...focusRing(), outlineOffset: -2 }}
    >
      <Text style={[{ flex: 1, minWidth: 0 }, textStyle("label", "foreground", "500")]}>{props.label}</Text>
      <Switch
        testID={props.testID + "-switch"}
        size="sm"
        checked={props.checked}
        accessibilityLabel={props.label}
        onChange={(e) => props.onChange(e.checked)}
      />
    </View>
  );
}

/** 静态键值展示行：左弱化标签，右等宽值。 */
function SettingInfoRow(props: { testID?: string; label: string; value: string }) {
  return (
    <View
      testID={props.testID}
      style={{
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "space-between",
        gap: 12,
        minHeight: 36,
        paddingHorizontal: 14,
        paddingVertical: 6,
      }}
    >
      <Text style={[{ flexShrink: 0 }, textStyle("label", "muted-foreground", "400")]}>{props.label}</Text>
      <Text
        style={[
          { flex: 1, minWidth: 0, textAlign: "right", numberOfLines: 1, textOverflow: "ellipsis", fontVariant: ["tabular-nums"] },
          textStyle("label", "foreground", "500"),
        ]}
      >
        {props.value}
      </Text>
    </View>
  );
}

/** 分组区块：外置 12px 静默组标题 + 扁平 0.5px 边框圆角容器。 */
function Section(props: { title: string; testID: string; trailing?: JSX.Element; children: JSX.Element }) {
  return (
    <View testID={props.testID} style={{ flexDirection: "column", gap: 6 }}>
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          paddingHorizontal: 2,
        }}
      >
        <Text style={textStyle("caption", "muted-foreground", "600")}>{props.title}</Text>
        <If when={props.trailing != null}>{props.trailing}</If>
      </View>
      <View
        style={{
          flexDirection: "column",
          borderRadius: RADIUS.outer,
          backgroundColor: token("card"),
          borderWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("border"),
          overflow: "hidden",
        }}
      >
        {props.children}
      </View>
    </View>
  );
}

/** 快捷键列表行：左动作名，右紧凑键帽。 */
function ShortcutRow(props: { entry: ShortcutEntry; divider?: boolean }) {
  return (
    <View style={{ flexDirection: "column" }}>
      <If when={props.divider === true}>
        <RowDivider />
      </If>
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 12,
          minHeight: 34,
          paddingHorizontal: 14,
          paddingVertical: 6,
        }}
      >
        <Text style={[{ flex: 1, minWidth: 0 }, textStyle("label", "foreground", "400")]}>{props.entry.label}</Text>
        <View
          style={{
            flexShrink: 0,
            paddingHorizontal: 7,
            paddingVertical: 2,
            borderRadius: RADIUS.inner,
            backgroundColor: token("kbd"),
            borderWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("border"),
          }}
        >
          <Text style={{ fontSize: TEXT.caption, fontWeight: "500", color: token("foreground") }}>
            {formatShortcutForPlatform(props.entry.keys)}
          </Text>
        </View>
      </View>
    </View>
  );
}

function matchesQuery(q: string, text: string): boolean {
  if (q === "") return true;
  return text.toLowerCase().includes(q);
}

/** 计算需要派发 SetSetting 的变更键值对（仅包含与初始值不同的项，向后兼容部分字段对象）。 */
export function buildSettingChanges(
  initial: Partial<DialogSettings & { recognitionClassifierModel?: string }>,
  current: Partial<DialogSettings & { recognitionClassifierModel?: string }>,
): [string, string][] {
  const changes: [string, string][] = [];
  if (current.theme !== undefined && current.theme !== initial.theme) {
    changes.push(["theme", current.theme]);
  }
  if (current.density !== undefined && current.density !== initial.density) {
    changes.push(["density", current.density]);
  }
  if (current.filterGuard !== undefined && current.filterGuard !== initial.filterGuard) {
    changes.push(["filter_guard", current.filterGuard]);
  }
  if (
    current.autoAdvanceAfterMark !== undefined &&
    current.autoAdvanceAfterMark !== initial.autoAdvanceAfterMark
  ) {
    changes.push(["auto_advance_after_mark", current.autoAdvanceAfterMark ? "true" : "false"]);
  }
  if (
    current.rememberBrowsePosition !== undefined &&
    current.rememberBrowsePosition !== initial.rememberBrowsePosition
  ) {
    changes.push(["remember_browse_position", current.rememberBrowsePosition ? "true" : "false"]);
  }
  if (current.accentColor !== undefined && current.accentColor !== initial.accentColor) {
    changes.push(["accent_color", current.accentColor]);
  }
  if (current.gridColumns !== undefined && current.gridColumns !== initial.gridColumns) {
    changes.push(["grid_columns", String(Math.round(current.gridColumns))]);
  }
  if (current.stackMode !== undefined && current.stackMode !== initial.stackMode) {
    changes.push(["stack_mode", current.stackMode]);
  }
  if (current.viewingBackground !== undefined && current.viewingBackground !== initial.viewingBackground) {
    changes.push(["viewing_background", current.viewingBackground]);
  }
  if (
    current.includeSubdirectories !== undefined &&
    current.includeSubdirectories !== initial.includeSubdirectories
  ) {
    changes.push(["include_subdirectories", current.includeSubdirectories ? "true" : "false"]);
  }
  if (current.skipRawOnRemovable !== undefined && current.skipRawOnRemovable !== initial.skipRawOnRemovable) {
    changes.push(["skip_raw_on_removable", current.skipRawOnRemovable ? "true" : "false"]);
  }
  if (current.fontFamily !== undefined) {
    const nextFont = current.fontFamily.trim();
    const prevFont = (initial.fontFamily ?? "").trim();
    if (nextFont !== "" && nextFont !== prevFont) {
      changes.push(["font_family", nextFont]);
    }
  }
  if (current.detectionSource !== undefined && current.detectionSource !== initial.detectionSource) {
    changes.push(["detection_source", current.detectionSource]);
  }
  if (
    current.recognitionClassifierMode !== undefined &&
    current.recognitionClassifierMode !== initial.recognitionClassifierMode
  ) {
    changes.push(["recognition_classifier_mode", current.recognitionClassifierMode]);
  }
  if (current.recognitionClassifierModel !== undefined) {
    const nextModel = current.recognitionClassifierModel.trim() || "auto";
    const prevModel = (initial.recognitionClassifierModel ?? "").trim() || "auto";
    if (nextModel !== prevModel) {
      changes.push(["recognition_classifier_model", nextModel]);
    }
  }
  if (current.recognitionCountry !== undefined) {
    const nextCountry = current.recognitionCountry.trim();
    const prevCountry = (initial.recognitionCountry ?? "").trim();
    if (nextCountry !== "" && nextCountry !== prevCountry) {
      changes.push(["recognition_country", nextCountry]);
    }
  }
  if (current.recognitionRegion !== undefined) {
    const nextRegion = current.recognitionRegion.trim();
    const prevRegion = (initial.recognitionRegion ?? "").trim();
    if (nextRegion !== prevRegion) {
      changes.push(["recognition_region", nextRegion]);
    }
  }
  if (current.tileDetection !== undefined && current.tileDetection !== initial.tileDetection) {
    changes.push(["tile_detection", current.tileDetection]);
  }
  if (
    current.recognitionMaxSubjects !== undefined &&
    current.recognitionMaxSubjects !== initial.recognitionMaxSubjects
  ) {
    changes.push(["recognition_max_subjects", String(Math.round(current.recognitionMaxSubjects))]);
  }
  if (
    current.recognitionReviewThreshold !== undefined &&
    Number(current.recognitionReviewThreshold) !== Number(initial.recognitionReviewThreshold)
  ) {
    changes.push(["recognition_review_threshold", String(current.recognitionReviewThreshold)]);
  }
  if (
    current.recognizerIdleUnloadMinutes !== undefined &&
    current.recognizerIdleUnloadMinutes !== initial.recognizerIdleUnloadMinutes
  ) {
    changes.push(["recognizer_idle_unload_minutes", String(Math.round(current.recognizerIdleUnloadMinutes))]);
  }
  return changes;
}

function isValidHexAccent(raw: string): boolean {
  const s = raw.trim();
  return s.length === 7 && s.startsWith("#") && /^[0-9a-fA-F]{6}$/.test(s.slice(1));
}

function readInitialClassifierModel(fallbackMode: RecognitionClassifierMode, bridgeSelected: string): string {
  const rawSettings = readShellState()?.settings;
  const obj = rawSettings != null && typeof rawSettings === "object" ? (rawSettings as Record<string, unknown>) : null;
  return resolveSelectedClassifierModel(bridgeSelected, obj?.recognitionClassifierModel, fallbackMode);
}

function readSystemFonts(): string[] {
  try {
    const fn = (StateApi as unknown as { listFonts?: () => unknown }).listFonts;
    if (typeof fn !== "function") return [];
    const raw = fn() as { fonts?: unknown } | string[] | null;
    const list = Array.isArray(raw) ? raw : Array.isArray(raw?.fonts) ? raw!.fonts : [];
    return list.filter((x): x is string => typeof x === "string" && x.trim().length > 0);
  } catch {
    return [];
  }
}

function invokeLogHelper(method: "openLogDir" | "openTodayLog"): { ok: boolean; error?: string } {
  try {
    const fn = (StateApi as unknown as Record<string, unknown>)[method];
    if (typeof fn !== "function") {
      return { ok: false, error: "当前环境暂不支持打开日志" };
    }
    const res = (fn as () => unknown)() as { ok?: unknown; error?: unknown } | null;
    if (res != null && res.ok === false) {
      return { ok: false, error: typeof res.error === "string" ? res.error : "打开失败" };
    }
    return { ok: true };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : "打开失败" };
  }
}

export function SettingsDialog(props: { onClose: () => void }) {
  const initial = readSettings();
  const activeTab = signal<SettingsTab>("general");
  const query = signal("");

  const theme = signal<ThemeMode>(initial.theme);
  const density = signal<DensityMode>(initial.density);
  const filterGuard = signal<FilterGuardMode>(initial.filterGuard);
  const autoAdvanceAfterMark = signal<boolean>(initial.autoAdvanceAfterMark);
  const rememberBrowsePosition = signal<boolean>(initial.rememberBrowsePosition);
  const accentColor = signal<string>(initial.accentColor);
  const customAccent = signal<string>(isValidHexAccent(initial.accentColor) ? initial.accentColor : "");
  const gridColumns = signal<string>(String(initial.gridColumns));
  const stackMode = signal<StackMode>(initial.stackMode);
  const viewingBackground = signal<ViewingBackground>(initial.viewingBackground);
  const includeSubdirectories = signal<boolean>(initial.includeSubdirectories);
  const skipRawOnRemovable = signal<boolean>(initial.skipRawOnRemovable);
  const fontFamily = signal<string>(initial.fontFamily);
  const fontSearch = signal<string>("");
  const systemFonts = signal<string[]>(readSystemFonts());
  const detectionSource = signal<DetectionSource>(initial.detectionSource);
  const initialModelCatalog = readClassifierModelCatalog(undefined, (resolved) => {
    classifierModels.set(resolved.models);
  });
  const initialClassifierModel = readInitialClassifierModel(
    initial.recognitionClassifierMode,
    initialModelCatalog.selectedModel,
  );
  const classifierModels = signal<ClassifierModelOption[]>(initialModelCatalog.models);
  const recognitionClassifierModel = signal<string>(initialClassifierModel);
  const recognitionCountry = signal<string>(initial.recognitionCountry);
  const recognitionRegion = signal<string>(initial.recognitionRegion);
  const tileDetection = signal<TileDetectionMode>(initial.tileDetection);
  const recognitionMaxSubjects = signal<string>(String(initial.recognitionMaxSubjects));
  const recognitionReviewThreshold = signal<string>(String(initial.recognitionReviewThreshold));
  const recognizerIdleUnloadMinutes = signal<string>(String(initial.recognizerIdleUnloadMinutes));

  const message = signal("");
  // 探测在渲染时进行：只在对话框打开后派发，避免应用启动时产生多余派发。
  const canSave = hasCommand("SetSetting");

  const clearMsg = () => {
    if (message() !== "") message.set("");
  };

  const hint = () => {
    if (message() !== "") return message();
    return canSave ? undefined : SETTINGS_MISSING_COMMAND;
  };

  const openPlugins = () => {
    const hostApi = getBuiltinHostApi();
    if (hostApi != null) {
      props.onClose();
      hostApi.openCenterView("plugins");
      return;
    }
    dispatchState({ kind: "OpenDialog", dialog: { kind: "plugins" } });
  };

  const submit = () => {
    if (!canSave) return;
    const changes = buildSettingChanges(
      { ...initial, recognitionClassifierModel: initialClassifierModel },
      {
        theme: theme(),
        density: density(),
        filterGuard: filterGuard(),
        autoAdvanceAfterMark: autoAdvanceAfterMark(),
        rememberBrowsePosition: rememberBrowsePosition(),
        accentColor: accentColor(),
        gridColumns: Number(gridColumns()),
        stackMode: stackMode(),
        viewingBackground: viewingBackground(),
        includeSubdirectories: includeSubdirectories(),
        skipRawOnRemovable: skipRawOnRemovable(),
        fontFamily: fontFamily(),
        detectionSource: detectionSource(),
        recognitionClassifierModel: recognitionClassifierModel(),
        recognitionCountry: recognitionCountry(),
        recognitionRegion: recognitionRegion(),
        tileDetection: tileDetection(),
        recognitionMaxSubjects: Number(recognitionMaxSubjects()),
        recognitionReviewThreshold: Number(recognitionReviewThreshold()),
        recognizerIdleUnloadMinutes: Number(recognizerIdleUnloadMinutes()),
      },
    );
    let needsRescan = false;
    for (const [key, value] of changes) {
      let result = runFileCommand({ kind: "SetSetting", key, value });
      if (!result.ok && key === "recognition_classifier_model" && (result.error ?? "").includes("未知")) {
        result = runFileCommand({
          kind: "SetSetting",
          key: "recognition_classifier_mode",
          value: legacyModeForClassifierModel(value),
        });
      }
      if (!result.ok) {
        message.set(result.error ?? "保存设置失败");
        return;
      }
      if (key === "include_subdirectories" || key === "skip_raw_on_removable") {
        needsRescan = true;
      }
    }
    if (needsRescan) {
      try {
        const rescanFn = (TaskApi as unknown as { rescan?: () => unknown }).rescan;
        if (typeof rescanFn === "function") {
          rescanFn();
        }
      } catch {
        // 无目录打开时忽略重扫错误
      }
    }
    closeDialog();
  };

  const normalizedQuery = () => query().trim().toLowerCase();
  const isSearching = () => normalizedQuery() !== "";

  const showCulling = () =>
    isSearching()
      ? matchesQuery(normalizedQuery(), "浏览 筛片 标记 自动 下一张 记住 浏览位置 advance resume")
      : activeTab() === "general";
  const showAppearance = () =>
    isSearching()
      ? matchesQuery(normalizedQuery(), "外观 主题 深色 浅色 系统 自然 强调色 林苔 翠羽 暖岩 墨白 theme accent moss kingfisher sandstone ink")
      : activeTab() === "general";
  const showGrid = () =>
    isSearching()
      ? matchesQuery(normalizedQuery(), "网格 缩略图 密度 标准 紧凑 列数 堆叠 同名 时间 连拍 画布 背景 纯黑 深炭 中灰 18% grid density stack background")
      : activeTab() === "general";
  const showScan = () =>
    isSearching()
      ? matchesQuery(normalizedQuery(), "文件 扫描 递归 子目录 可移动 设备 跳过 raw sd cfexpress scan")
      : activeTab() === "general";
  const showBatch = () =>
    isSearching()
      ? matchesQuery(normalizedQuery(), "批量 操作 筛选 边界 锁定 确认 batch filter guard")
      : activeTab() === "general";

  const showFontPresets = () =>
    isSearching()
      ? matchesQuery(normalizedQuery(), "界面 字体 预设 noto source han microsoft yahei pingfang system font")
      : activeTab() === "typography";
  const showFontCustom = () =>
    isSearching()
      ? matchesQuery(normalizedQuery(), "自定义 字体 名称 font custom")
      : activeTab() === "typography";
  const showFontPreview = () =>
    isSearching()
      ? matchesQuery(normalizedQuery(), "排印 预览 字体 样张 exif preview typography")
      : activeTab() === "typography";

  const showRecogStrategy = () =>
    isSearching()
      ? matchesQuery(normalizedQuery(), "识别 策略 定位 来源 yolo 对焦点 默认 识别 模型 birdtrace bioclip 物种 范围 鸟类 全物种 国家 地区 省份 recognition detection focus classifier model country region")
      : activeTab() === "recognition";
  const showRecogPerf = () =>
    isSearching()
      ? matchesQuery(normalizedQuery(), "群鸟 切片 检测 单张 主体 上限 待复核 相似度 阈值 常驻 识别器 空闲 释放 tile subject threshold idle unload")
      : activeTab() === "recognition";
  const showPluginPages = () =>
    isSearching()
      ? matchesQuery(normalizedQuery(), "扩展 插件 设置 页面 识别工作台 鸟类图鉴 足迹地图 plugin extension workbench atlas map")
      : activeTab() === "recognition";

  const visibleShortcutGroups = () => {
    const q = normalizedQuery();
    if (q === "") {
      return activeTab() === "shortcuts" ? SHORTCUT_GROUPS : [];
    }
    const result: ShortcutGroup[] = [];
    for (const g of SHORTCUT_GROUPS) {
      const items = g.items.filter((item) => {
        const displayKeys = formatShortcutForPlatform(item.keys);
        return matchesQuery(
          q,
          g.title + " " + g.description + " " + item.label + " " + item.keys + " " + displayKeys + " " + item.description + " " + item.keywords,
        );
      });
      if (items.length > 0) {
        result.push({ ...g, items });
      }
    }
    return result;
  };

  const showAboutVersion = () =>
    isSearching()
      ? matchesQuery(normalizedQuery(), "关于 版本 pitta version " + initial.appVersion)
      : activeTab() === "about";
  const showAboutArch = () =>
    isSearching()
      ? matchesQuery(normalizedQuery(), "架构 技术栈 nsh pitta-native photo-engine onnx exiftool flashraw")
      : activeTab() === "about";
  const showAboutDiag = () =>
    isSearching()
      ? matchesQuery(normalizedQuery(), "诊断 日志 目录 log diag " + initial.logDir)
      : activeTab() === "about";

  const hasSearchMatch = () => {
    if (!isSearching()) return true;
    return (
      showCulling() ||
      showAppearance() ||
      showGrid() ||
      showScan() ||
      showBatch() ||
      showFontPresets() ||
      showFontCustom() ||
      showFontPreview() ||
      showRecogStrategy() ||
      showRecogPerf() ||
      showPluginPages() ||
      visibleShortcutGroups().length > 0 ||
      showAboutVersion() ||
      showAboutArch() ||
      showAboutDiag()
    );
  };

  const cancelAndRestorePreview = () => {
    if (theme() !== initial.theme) {
      try {
        setColorScheme(initial.theme);
      } catch {
        // 测试或旧宿主不支持时忽略
      }
    }
    props.onClose();
  };

  const activeTabTitle = () => NAV_TABS.find((t) => t.id === activeTab())?.label ?? "通用设置";

  return (
    <DialogFrame
      testID="settings-dialog"
      title="设置"
      size="xl"
      flushBody
      hint={hint()}
      onClose={cancelAndRestorePreview}
      actions={<SubmitAction testID="settings-submit" label="保存" disabled={!canSave} hint={hint()} onPress={submit} />}
    >
      {/* 贴边双栏分屏主体：高度 468 确保 1024x600 居中且零外层双滚动 */}
      <View style={{ flexDirection: "row", height: 468 }}>
        {/* 左侧边栏：搜索 + 5 页导航 + 底部插件中心入口 */}
        <View
          style={{
            width: 196,
            flexShrink: 0,
            backgroundColor: token("sidebar"),
            borderRightWidth: HAIRLINE,
            borderRightColor: token("sidebar-border"),
            borderStyle: "solid",
            flexDirection: "column",
          }}
        >
          <View style={{ paddingHorizontal: 10, paddingTop: 10, paddingBottom: 8 }}>
            <CompositeInput
              testID="settings-search"
              size="sm"
              value={query()}
              placeholder="搜索设置"
              label="搜索设置项或快捷键"
              onChange={(v) => query.set(v)}
            />
          </View>

          <View
            role="tablist"
            accessibilityLabel="设置分页"
            style={{
              flex: 1,
              minHeight: 0,
              paddingHorizontal: 8,
              paddingVertical: 2,
              flexDirection: "column",
              gap: 2,
            }}
          >
            <Each of={NAV_TABS} key={(tab) => tab.id}>
              {(tab) => {
                const selected = () => !isSearching() && activeTab() === tab().id;
                return (
                  <View
                    testID={tab().testID}
                    accessible
                    role="tab"
                    accessibilityLabel={tab().label}
                    accessibilityState={{ selected: selected() }}
                    focusable
                    onPress={() => {
                      query.set("");
                      activeTab.set(tab().id);
                    }}
                    style={{
                      height: 32,
                      paddingHorizontal: 10,
                      flexDirection: "row",
                      alignItems: "center",
                      gap: 8,
                      borderRadius: RADIUS.inner,
                      backgroundColor: selected() ? token("selection") : "transparent",
                    }}
                    hoverStyle={{ backgroundColor: selected() ? token("selection") : token("sidebar-accent") }}
                    activeStyle={{ backgroundColor: token("pitta-button-active") }}
                    focusStyle={focusRing()}
                  >
                    <Icon
                      name={tab().icon}
                      size={14}
                      color={selected() ? token("primary") : token("muted-foreground")}
                    />
                    <Text
                      style={{
                        flex: 1,
                        minWidth: 0,
                        fontSize: TEXT.label,
                        fontWeight: selected() ? "600" : "400",
                        color: selected() ? token("primary") : token("sidebar-foreground"),
                      }}
                    >
                      {tab().label}
                    </Text>
                  </View>
                );
              }}
            </Each>
          </View>

          {/* 侧栏底部入口：插件中心 */}
          <View
            style={{
              padding: 8,
              borderTopWidth: HAIRLINE,
              borderTopColor: token("sidebar-border"),
              borderStyle: "solid",
            }}
          >
            <View
              testID="settings-open-plugins"
              accessible
              role="button"
              accessibilityLabel="插件中心"
              focusable
              onPress={openPlugins}
              style={{
                height: 32,
                paddingHorizontal: 10,
                flexDirection: "row",
                alignItems: "center",
                gap: 8,
                borderRadius: RADIUS.inner,
                backgroundColor: "transparent",
              }}
              hoverStyle={{ backgroundColor: token("sidebar-accent") }}
              activeStyle={{ backgroundColor: token("pitta-button-active") }}
              focusStyle={focusRing()}
            >
              <Icon name="puzzle" size={14} color={token("muted-foreground")} />
              <Text style={{ flex: 1, minWidth: 0, fontSize: TEXT.label, fontWeight: "400", color: token("sidebar-foreground") }}>
                {"插件中心"}
              </Text>
              <Icon name="chevronRight" size={13} color={token("muted-foreground")} />
            </View>
          </View>
        </View>

        {/* 右侧可滚动内容区 */}
        <Scroll style={{ flex: 1, minWidth: 0, minHeight: 0, backgroundColor: token("background") }}>
          <View
            testID="settings-content"
            style={{
              flexDirection: "column",
              paddingHorizontal: 22,
              paddingVertical: 16,
              gap: 16,
            }}
          >
            <If when={!isSearching()}>
              <Text style={textStyle("body", "foreground", "600")}>{activeTabTitle()}</Text>
            </If>

            <If when={!hasSearchMatch()}>
              <EmptyState
                testID="settings-search-empty"
                icon="search"
                title="未找到匹配的设置项"
              />
            </If>

            {/* Page 1：通用设置 */}
            <If when={showAppearance()}>
              <Section title="外观与主题" testID="settings-section-appearance">
                <View style={{ flexDirection: "column" }}>
                  <SettingRow label="主题">
                    <SettingSegment
                      testID="settings-theme"
                      value={theme()}
                      options={THEME_OPTIONS}
                      ariaLabel="主题"
                      onChange={(value) => {
                        theme.set(value);
                        try {
                          setColorScheme(value);
                        } catch {
                          // 测试或旧宿主不支持时忽略
                        }
                        clearMsg();
                      }}
                    />
                  </SettingRow>
                  <RowDivider />
                  <SettingRow label="强调色" stacked>
                    <View
                      testID="settings-accent"
                      role="radiogroup"
                      accessibilityLabel="自然主题强调色"
                      style={{ flexDirection: "row", flexWrap: "wrap", gap: 6 }}
                    >
                      <Each of={ACCENT_OPTIONS} key={(option) => option.value}>
                        {(option) => {
                          const active = () => accentColor() === option().value;
                          return (
                            <View
                              testID={"settings-accent-" + option().value}
                              accessible
                              role="radio"
                              focusable
                              accessibilityLabel={option().label}
                              accessibilityState={{ checked: active(), selected: active() }}
                              onPress={() => {
                                accentColor.set(option().value);
                                clearMsg();
                              }}
                              style={{
                                height: 26,
                                paddingHorizontal: 10,
                                flexDirection: "row",
                                alignItems: "center",
                                gap: 6,
                                borderRadius: RADIUS.inner,
                                backgroundColor: active() ? token("selection") : token("pitta-list"),
                                borderWidth: HAIRLINE,
                                borderStyle: "solid",
                                borderColor: active() ? token("primary") : token("border"),
                              }}
                              hoverStyle={{ backgroundColor: active() ? token("selection") : token("accent") }}
                              focusStyle={focusRing()}
                            >
                              <View
                                style={{
                                  width: 10,
                                  height: 10,
                                  borderRadius: RADIUS.pill,
                                  backgroundColor: token(option().swatchToken),
                                }}
                              />
                              <Text
                                style={{
                                  fontSize: TEXT.caption,
                                  fontWeight: active() ? "600" : "400",
                                  color: active() ? token("primary") : token("foreground"),
                                }}
                              >
                                {option().label}
                              </Text>
                            </View>
                          );
                        }}
                      </Each>
                    </View>
                  </SettingRow>
                  <RowDivider />
                  <SettingRow label="自定义色值">
                    <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                      <View
                        testID="settings-accent-custom-swatch"
                        style={{
                          width: 22,
                          height: 22,
                          borderRadius: RADIUS.pill,
                          borderWidth: HAIRLINE,
                          borderStyle: "solid",
                          borderColor: token("border"),
                          backgroundColor: isValidHexAccent(customAccent()) ? customAccent().trim() : token("muted"),
                        }}
                      />
                      <View style={{ width: 112 }}>
                        <DialogInput
                          testID="settings-accent-custom-input"
                          value={customAccent()}
                          placeholder="#RRGGBB"
                          label="自定义强调色"
                          onChange={(v) => {
                            customAccent.set(v);
                            clearMsg();
                          }}
                        />
                      </View>
                      <Button
                        testID="settings-accent-custom-apply"
                        label="应用"
                        variant="secondary"
                        size="sm"
                        disabled={!isValidHexAccent(customAccent())}
                        onPress={() => {
                          if (!isValidHexAccent(customAccent())) {
                            message.set("请输入有效的 #RRGGBB 色值");
                            return;
                          }
                          accentColor.set(customAccent().trim());
                          clearMsg();
                        }}
                      />
                    </View>
                  </SettingRow>
                </View>
              </Section>
            </If>

            <If when={showGrid()}>
              <Section title="照片网格与画布" testID="settings-section-grid">
                <View style={{ flexDirection: "column" }}>
                  <SettingRow label="网格密度">
                    <SettingSegment
                      testID="settings-density"
                      value={density()}
                      options={DENSITY_OPTIONS}
                      ariaLabel="网格密度"
                      onChange={(value) => {
                        density.set(value);
                        clearMsg();
                      }}
                    />
                  </SettingRow>
                  <RowDivider />
                  <SettingRow label="每行列数">
                    <SettingSegment
                      testID="settings-grid-columns"
                      value={gridColumns()}
                      options={GRID_COLUMNS_OPTIONS}
                      ariaLabel="网格每行列数"
                      onChange={(value) => {
                        gridColumns.set(value);
                        clearMsg();
                      }}
                    />
                  </SettingRow>
                  <RowDivider />
                  <SettingRow label="堆叠模式">
                    <SettingSegment
                      testID="settings-stack-mode"
                      value={stackMode()}
                      options={STACK_MODE_OPTIONS}
                      ariaLabel="照片堆叠模式"
                      onChange={(value) => {
                        stackMode.set(value);
                        clearMsg();
                      }}
                    />
                  </SettingRow>
                  <RowDivider />
                  <SettingRow label="画布背景">
                    <SettingSegment
                      testID="settings-viewing-bg"
                      value={viewingBackground()}
                      options={VIEWING_BG_OPTIONS}
                      ariaLabel="画布背景"
                      onChange={(value) => {
                        viewingBackground.set(value);
                        clearMsg();
                      }}
                    />
                  </SettingRow>
                </View>
              </Section>
            </If>

            <If when={showCulling()}>
              <Section title="浏览与筛片" testID="settings-section-culling">
                <View style={{ flexDirection: "column" }}>
                  <SettingToggleRow
                    testID="settings-auto-advance"
                    label="标记后自动下一张"
                    checked={autoAdvanceAfterMark()}
                    onChange={(checked) => {
                      autoAdvanceAfterMark.set(checked);
                      clearMsg();
                    }}
                  />
                  <RowDivider />
                  <SettingToggleRow
                    testID="settings-remember-browse"
                    label="记住浏览位置"
                    checked={rememberBrowsePosition()}
                    onChange={(checked) => {
                      rememberBrowsePosition.set(checked);
                      clearMsg();
                    }}
                  />
                </View>
              </Section>
            </If>

            <If when={showScan()}>
              <Section title="文件扫描" testID="settings-section-scan">
                <View style={{ flexDirection: "column" }}>
                  <SettingToggleRow
                    testID="settings-recursive-scan"
                    label="包含递归子目录"
                    checked={includeSubdirectories()}
                    onChange={(checked) => {
                      includeSubdirectories.set(checked);
                      clearMsg();
                    }}
                  />
                  <RowDivider />
                  <SettingToggleRow
                    testID="settings-skip-raw"
                    label="可移动设备上跳过 RAW"
                    checked={skipRawOnRemovable()}
                    onChange={(checked) => {
                      skipRawOnRemovable.set(checked);
                      clearMsg();
                    }}
                  />
                </View>
              </Section>
            </If>

            <If when={showBatch()}>
              <Section title="批量操作" testID="settings-section-batch">
                <SettingRow label="筛选边界">
                  <SettingSegment
                    testID="settings-filter-guard"
                    value={filterGuard()}
                    options={FILTER_GUARD_OPTIONS}
                    ariaLabel="筛选边界"
                    onChange={(value) => {
                      filterGuard.set(value);
                      clearMsg();
                    }}
                  />
                </SettingRow>
              </Section>
            </If>

            {/* Page 2：界面字体 */}
            <If when={showFontPreview()}>
              <Section
                title="排印预览"
                testID="settings-section-font-preview"
                trailing={<Badge label={fontFamily().trim() || "Noto Sans SC"} tone="primary" />}
              >
                <View
                  testID="settings-font-preview"
                  style={{
                    flexDirection: "column",
                    gap: 8,
                    paddingHorizontal: 16,
                    paddingVertical: 14,
                  }}
                >
                  <Text
                    style={{
                      fontSize: TEXT.body,
                      fontWeight: "600",
                      color: token("foreground"),
                      fontFamily:
                        fontFamily().trim().length > 0 && fontFamily().trim().toLowerCase() !== "system"
                          ? fontFamily().trim()
                          : undefined,
                    }}
                  >
                    {"林栖鸟影 永字八法 清晰羽丝与眼神光"}
                  </Text>
                  <Text
                    style={{
                      fontSize: TEXT.label,
                      color: token("foreground"),
                      fontFamily:
                        fontFamily().trim().length > 0 && fontFamily().trim().toLowerCase() !== "system"
                          ? fontFamily().trim()
                          : undefined,
                    }}
                  >
                    {"Pitta Desktop 2026 ABCDEFGHIJKLMN abcdefghijklmn"}
                  </Text>
                  <View
                    style={{
                      paddingTop: 6,
                      borderTopWidth: HAIRLINE,
                      borderTopColor: token("pitta-row-border"),
                      borderStyle: "solid",
                    }}
                  >
                    <Text
                      style={{
                        fontSize: TEXT.caption,
                        color: token("muted-foreground"),
                        fontVariant: ["tabular-nums"],
                        fontFamily:
                          fontFamily().trim().length > 0 && fontFamily().trim().toLowerCase() !== "system"
                            ? fontFamily().trim()
                            : undefined,
                      }}
                    >
                      {"600mm  f/4.0  1/2000s  ISO 800  3840x2160  +0.3 EV"}
                    </Text>
                  </View>
                </View>
              </Section>
            </If>

            <If when={showFontPresets()}>
              <Section title="预设字体" testID="settings-section-font-presets">
                <View style={{ paddingHorizontal: 14, paddingVertical: 12 }}>
                  <SettingSegment
                    testID="settings-font-presets"
                    value={fontFamily()}
                    options={FONT_PRESET_OPTIONS}
                    ariaLabel="界面字体预设"
                    wrap
                    onChange={(value) => {
                      fontFamily.set(value);
                      clearMsg();
                    }}
                  />
                </View>
              </Section>
            </If>

            <If when={showFontCustom()}>
              <Section title="自定义与系统字体" testID="settings-section-font-custom">
                <View style={{ flexDirection: "column" }}>
                  <SettingRow label="字体名称">
                    <View style={{ width: 240 }}>
                      <DialogInput
                        testID="settings-font-input"
                        value={fontFamily()}
                        placeholder="字体名称"
                        label="自定义字体"
                        onChange={(value) => {
                          fontFamily.set(value);
                          clearMsg();
                        }}
                      />
                    </View>
                  </SettingRow>
                  <If when={systemFonts().length > 0}>
                    <View style={{ flexDirection: "column" }}>
                      <RowDivider />
                      <View style={{ flexDirection: "column", gap: 8, paddingHorizontal: 14, paddingVertical: 10 }}>
                        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 10 }}>
                          <Text style={textStyle("caption", "muted-foreground", "500")}>{"已安装字体"}</Text>
                          <View style={{ width: 200 }}>
                            <CompositeInput
                              testID="settings-font-search"
                              size="sm"
                              value={fontSearch()}
                              placeholder="筛选字体"
                              label="搜索系统字体"
                              onChange={(v) => fontSearch.set(v)}
                            />
                          </View>
                        </View>
                        <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 5 }}>
                          <Each
                            of={systemFonts()
                              .filter((f) => fontSearch().trim() === "" || f.toLowerCase().includes(fontSearch().trim().toLowerCase()))
                              .slice(0, 18)}
                            key={(f) => f}
                          >
                            {(f) => {
                              const active = () => fontFamily() === f();
                              return (
                                <View
                                  testID={"settings-sys-font-" + f()}
                                  accessible
                                  role="button"
                                  accessibilityLabel={f()}
                                  focusable
                                  onPress={() => {
                                    fontFamily.set(f());
                                    clearMsg();
                                  }}
                                  style={{
                                    height: 24,
                                    paddingHorizontal: 8,
                                    justifyContent: "center",
                                    borderRadius: RADIUS.inner,
                                    backgroundColor: active() ? token("selection") : token("pitta-list"),
                                    borderWidth: HAIRLINE,
                                    borderStyle: "solid",
                                    borderColor: active() ? token("primary") : token("border"),
                                  }}
                                  hoverStyle={{ backgroundColor: active() ? token("selection") : token("accent") }}
                                  focusStyle={focusRing()}
                                >
                                  <Text
                                    style={{
                                      fontSize: TEXT.caption,
                                      fontWeight: active() ? "600" : "400",
                                      color: active() ? token("primary") : token("foreground"),
                                    }}
                                  >
                                    {f()}
                                  </Text>
                                </View>
                              );
                            }}
                          </Each>
                        </View>
                      </View>
                    </View>
                  </If>
                </View>
              </Section>
            </If>

            {/* Page 3：识别与插件 */}
            <If when={showRecogStrategy()}>
              <Section title="识别策略与定位" testID="settings-section-recognition">
                <View style={{ flexDirection: "column" }}>
                  <SettingRow label="鸟体定位">
                    <SettingSegment
                      testID="settings-detection-source"
                      value={detectionSource()}
                      options={DETECTION_SOURCE_OPTIONS}
                      ariaLabel="识别鸟体定位来源"
                      onChange={(value) => {
                        detectionSource.set(value);
                        clearMsg();
                      }}
                    />
                  </SettingRow>
                  <RowDivider />
                  <SettingRow label="默认识别模型">
                    <View
                      testID="settings-classifier-mode"
                      style={{ width: 240, flexDirection: "row", alignItems: "center" }}
                    >
                      <ClassifierModelSelect
                        testID="settings-model-select"
                        optionTestIDPrefix="settings-model-opt-"
                        models={classifierModels()}
                        value={recognitionClassifierModel()}
                        fullWidth
                        onChange={(modelId) => {
                          recognitionClassifierModel.set(modelId);
                          clearMsg();
                        }}
                      />
                    </View>
                  </SettingRow>
                  <RowDivider />
                  <SettingRow label="国家/地区">
                    <SettingSegment
                      testID="settings-recognition-country"
                      value={recognitionCountry()}
                      options={COUNTRY_OPTIONS}
                      ariaLabel="识别国家/地区"
                      onChange={(value) => {
                        recognitionCountry.set(value);
                        clearMsg();
                      }}
                    />
                  </SettingRow>
                  <RowDivider />
                  <SettingRow label="识别省份" stacked>
                    <View
                      testID="settings-recognition-region"
                      role="radiogroup"
                      accessibilityLabel="识别省份"
                      style={{
                        flexShrink: 1,
                        minWidth: 0,
                        padding: 8,
                        borderRadius: RADIUS.inner,
                        backgroundColor: token("pitta-list"),
                        borderWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: token("pitta-row-border"),
                      }}
                    >
                      <Scroll style={{ maxHeight: 120 }}>
                        <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 4 }}>
                          <Each of={PROVINCE_OPTIONS} key={(opt) => opt.value || "all"}>
                            {(opt) => {
                              const disabled = () => recognitionCountry() !== "CN";
                              const active = () => normalizeProvinceValue(recognitionRegion()) === opt().value;
                              return (
                                <View
                                  testID={"settings-recognition-region-" + (opt().value || "all")}
                                  accessible
                                  role="radio"
                                  accessibilityLabel={opt().label}
                                  accessibilityState={{ checked: active(), selected: active(), disabled: disabled() }}
                                  disabled={disabled()}
                                  focusable={!disabled()}
                                  onPress={() => {
                                    if (!disabled()) {
                                      recognitionRegion.set(opt().value);
                                      clearMsg();
                                    }
                                  }}
                                  style={{
                                    height: 24,
                                    paddingHorizontal: 9,
                                    justifyContent: "center",
                                    borderRadius: RADIUS.inner,
                                    backgroundColor: active() ? token("selection") : token("card"),
                                    borderWidth: HAIRLINE,
                                    borderStyle: "solid",
                                    borderColor: active() ? token("primary") : token("border"),
                                    opacity: disabled() ? 0.45 : 1,
                                  }}
                                  hoverStyle={{ backgroundColor: active() ? token("selection") : token("accent") }}
                                  focusStyle={focusRing()}
                                >
                                  <Text
                                    style={{
                                      fontSize: TEXT.caption,
                                      fontWeight: active() ? "600" : "400",
                                      color: active() ? token("primary") : token("foreground"),
                                    }}
                                  >
                                    {opt().label}
                                  </Text>
                                </View>
                              );
                            }}
                          </Each>
                        </View>
                      </Scroll>
                    </View>
                  </SettingRow>
                </View>
              </Section>
            </If>

            <If when={showRecogPerf()}>
              <Section title="检测与资源调度" testID="settings-section-detection-perf">
                <View style={{ flexDirection: "column" }}>
                  <SettingRow label="群鸟切片检测">
                    <SettingSegment
                      testID="settings-tile-detection"
                      value={tileDetection()}
                      options={TILE_DETECTION_OPTIONS}
                      ariaLabel="群鸟切片检测"
                      onChange={(value) => {
                        tileDetection.set(value);
                        clearMsg();
                      }}
                    />
                  </SettingRow>
                  <RowDivider />
                  <SettingRow label="单张主体上限">
                    <SettingSegment
                      testID="settings-max-subjects"
                      value={recognitionMaxSubjects()}
                      options={MAX_SUBJECTS_OPTIONS}
                      ariaLabel="单张主体上限"
                      onChange={(value) => {
                        recognitionMaxSubjects.set(value);
                        clearMsg();
                      }}
                    />
                  </SettingRow>
                  <RowDivider />
                  <SettingRow label="待复核阈值">
                    <SettingSegment
                      testID="settings-review-threshold"
                      value={recognitionReviewThreshold()}
                      options={REVIEW_THRESHOLD_OPTIONS}
                      ariaLabel="待复核相似度阈值"
                      onChange={(value) => {
                        recognitionReviewThreshold.set(value);
                        clearMsg();
                      }}
                    />
                  </SettingRow>
                  <RowDivider />
                  <SettingRow label="空闲自动释放">
                    <SettingSegment
                      testID="settings-idle-unload"
                      value={recognizerIdleUnloadMinutes()}
                      options={IDLE_UNLOAD_OPTIONS}
                      ariaLabel="常驻识别器空闲释放"
                      onChange={(value) => {
                        recognizerIdleUnloadMinutes.set(value);
                        clearMsg();
                      }}
                    />
                  </SettingRow>
                </View>
              </Section>
            </If>

            <If when={showPluginPages()}>
              <Section
                title="插件设置页面"
                testID="settings-section-plugin-pages"
                trailing={
                  <Button
                    testID="settings-recognition-open-plugins"
                    label="打开插件中心"
                    variant="ghost"
                    size="sm"
                    onPress={openPlugins}
                  />
                }
              >
                <View style={{ flexDirection: "column" }}>
                  <If
                    when={registeredPanelsByKind("settings_page").length > 0}
                    else={
                      <Each of={PLUGIN_SETTINGS_PAGES} key={(p) => p.id}>
                        {(p) => (
                          <View style={{ flexDirection: "column" }}>
                            <If when={p().id !== PLUGIN_SETTINGS_PAGES[0].id}>
                              <RowDivider />
                            </If>
                            <View
                              testID={"settings-plugin-page-" + p().id}
                              style={{
                                flexDirection: "row",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 10,
                                minHeight: 40,
                                paddingHorizontal: 14,
                                paddingVertical: 8,
                              }}
                            >
                              <Text style={textStyle("label", "foreground", "500")}>{p().name}</Text>
                              <Badge label={p().id} tone="neutral" />
                            </View>
                          </View>
                        )}
                      </Each>
                    }
                  >
                    {() => (
                      <Each of={registeredPanelsByKind("settings_page")} key={(p) => p.pluginId + ":" + p.slotId}>
                        {(p) => {
                          const Comp = p().render;
                          return (
                            <View
                              testID={"settings-plugin-page-" + p().pluginId}
                              style={{
                                flexDirection: "column",
                                gap: 6,
                                paddingHorizontal: 14,
                                paddingVertical: 10,
                              }}
                            >
                              <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                                <Text style={textStyle("label", "foreground", "600")}>{p().title}</Text>
                                <Badge label={p().pluginId} tone="neutral" />
                              </View>
                              <Comp />
                            </View>
                          );
                        }}
                      </Each>
                    )}
                  </If>
                </View>
              </Section>
            </If>

            {/* Page 4：快捷键指南 */}
            <Each of={visibleShortcutGroups()} key={(g) => g.id}>
              {(g) => (
                <Section title={g().title} testID={g().testID}>
                  <View style={{ flexDirection: "column" }}>
                    <Each of={g().items} key={(item) => item.label}>
                      {(item) => (
                        <ShortcutRow
                          entry={item()}
                          divider={item().label !== g().items[0]?.label}
                        />
                      )}
                    </Each>
                  </View>
                </Section>
              )}
            </Each>

            {/* Page 5：关于与诊断 */}
            <If when={showAboutVersion()}>
              <Section title="应用" testID="settings-section-about-version">
                <View
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 12,
                    paddingHorizontal: 14,
                    paddingVertical: 12,
                  }}
                >
                  <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
                    <View
                      style={{
                        width: 34,
                        height: 34,
                        borderRadius: RADIUS.outer,
                        backgroundColor: token("selection"),
                        borderWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: token("primary"),
                        alignItems: "center",
                        justifyContent: "center",
                      }}
                    >
                      <Icon name="sparkles" size={16} color={token("primary")} />
                    </View>
                    <View style={{ flexDirection: "column", gap: 2 }}>
                      <Text style={textStyle("body", "foreground", "600")}>{"Pitta 桌面端"}</Text>
                      <Text style={textStyle("caption", "muted-foreground")}>{"com.pitta.desktop"}</Text>
                    </View>
                  </View>
                  <Badge testID="settings-app-version" label={"v" + (initial.appVersion || "0.3.6")} tone="primary" />
                </View>
              </Section>
            </If>

            <If when={showAboutArch()}>
              <Section title="运行时与引擎" testID="settings-section-about-arch">
                <View style={{ flexDirection: "column" }}>
                  <Each of={ARCH_STACK} key={(row) => row.label}>
                    {(row) => (
                      <View style={{ flexDirection: "column" }}>
                        <If when={row().label !== ARCH_STACK[0].label}>
                          <RowDivider />
                        </If>
                        <SettingInfoRow label={row().label} value={row().value} />
                      </View>
                    )}
                  </Each>
                </View>
              </Section>
            </If>

            <If when={showAboutDiag()}>
              <Section title="诊断与日志" testID="settings-section-about-diag">
                <View style={{ flexDirection: "column" }}>
                  <SettingInfoRow
                    testID="settings-log-dir"
                    label="日志目录"
                    value={initial.logDir !== "" ? initial.logDir : "-"}
                  />
                  <RowDivider />
                  <View
                    style={{
                      flexDirection: "row",
                      alignItems: "center",
                      justifyContent: "flex-end",
                      gap: 8,
                      paddingHorizontal: 14,
                      paddingVertical: 10,
                    }}
                  >
                    <Button
                      testID="settings-open-log-dir"
                      label="打开日志目录"
                      variant="secondary"
                      size="sm"
                      onPress={() => {
                        const res = invokeLogHelper("openLogDir");
                        if (!res.ok) message.set(res.error ?? "打开日志目录失败");
                      }}
                    />
                    <Button
                      testID="settings-open-today-log"
                      label="查看今日日志"
                      variant="secondary"
                      size="sm"
                      onPress={() => {
                        const res = invokeLogHelper("openTodayLog");
                        if (!res.ok) message.set(res.error ?? "打开今日日志失败");
                      }}
                    />
                  </View>
                </View>
              </Section>
            </If>
          </View>
        </Scroll>
      </View>
    </DialogFrame>
  );
}
