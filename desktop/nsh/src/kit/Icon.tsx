import { Icon as NshIcon } from "nsh-icon";
import {
  ArrowDown,
  ArrowLeft,
  ArrowUp,
  BookOpen,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  CircleDot,
  CircleX,
  ClipboardList,
  Copy,
  Crop,
  Download,
  Ellipsis,
  Eye,
  Filter,
  Flag,
  Folder,
  FolderOpen,
  Globe,
  HardDrive,
  Image as ImageIcon,
  Info,
  Layers,
  LayoutGrid,
  Link2,
  Map as MapIcon,
  Maximize2,
  Minus,
  Moon,
  PanelBottom,
  PanelLeft,
  PanelRight,
  Pencil,
  Play,
  Plus,
  Puzzle,
  RefreshCw,
  RotateCcw,
  RotateCw,
  Save,
  Scan,
  Search,
  Settings,
  SlidersHorizontal,
  Sparkles,
  Star,
  Terminal,
  Trash2,
  Upload,
  X,
} from "nsh-icon-lucide";

export type IconProps = {
  /** 图标名（见 ICON_NAMES）。 */
  name: string;
  size?: number;
  color: string;
  strokeWidth?: number;
};

/** 映射语义图标名到 nsh-icon-lucide 矢量常量（按需 tree-shake）。 */
export const LUCIDE_ICONS: Record<string, string> = {
  dot: CircleDot,
  check: Check,
  close: X,
  x: X,
  copy: Copy,
  link: Link2,
  edit: Pencil,
  play: Play,
  folderOpen: FolderOpen,
  "folder-open": FolderOpen,
  chevronDown: ChevronDown,
  chevronUp: ChevronUp,
  chevronRight: ChevronRight,
  chevronLeft: ChevronLeft,
  plus: Plus,
  minus: Minus,
  maximize: Maximize2,
  search: Search,
  image: ImageIcon,
  grid: LayoutGrid,
  book: BookOpen,
  clipboardList: ClipboardList,
  globe: Globe,
  map: MapIcon,
  puzzle: Puzzle,
  folder: Folder,
  hardDrive: HardDrive,
  layers: Layers,
  sparkles: Sparkles,
  settings: Settings,
  info: Info,
  sliders: SlidersHorizontal,
  scan: Scan,
  eye: Eye,
  save: Save,
  terminal: Terminal,
  panelBottom: PanelBottom,
  panelLeft: PanelLeft,
  panelRight: PanelRight,
  arrowDown: ArrowDown,
  arrowLeft: ArrowLeft,
  arrowUp: ArrowUp,
  refresh: RefreshCw,
  download: Download,
  upload: Upload,
  moon: Moon,
  flag: Flag,
  xCircle: CircleX,
  trash: Trash2,
  filter: Filter,
  moreHorizontal: Ellipsis,
  crop: Crop,
  rotateCw: RotateCw,
  rotateCcw: RotateCcw,
  star: Star,
};

/** 所有支持的图标名。 */
export const ICON_NAMES: readonly string[] = Object.keys(LUCIDE_ICONS);

export { NshIcon };

function tintIcon(uri: string, color: string): string {
  if (!color) return uri;
  return uri.replaceAll("currentColor", encodeURIComponent(color));
}

/**
 * 线性图标：基于 nsh-icon 与 nsh-icon-lucide 绘制矢量 SVG，按需打包。
 * 图标是装饰元素，不进入无障碍树（父元素负责命名）。
 */
export function Icon(props: IconProps) {
  return (
    <NshIcon
      icon={tintIcon(LUCIDE_ICONS[props.name] ?? CircleDot, props.color)}
      size={props.size ?? 16}
      strokeWidth={props.strokeWidth ?? 1.8}
      style={{ flexShrink: 0 }}
    />
  );
}
