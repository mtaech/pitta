// 运行平台探测与快捷键展示适配工具。
import { platform } from "nsh";

/** 读取当前运行平台标识（"windows" | "macos" | "linux" | ...），测试桩缺失时回退 "linux"。 */
export function currentPlatformOs(): string {
  try {
    const os = (platform as { os?: unknown } | undefined)?.os;
    if (typeof os === "string" && os.length > 0) return os.toLowerCase();
  } catch {
    // 测试环境或 stub 缺失时安全回退
  }
  return "linux";
}

/** 是否运行在 macOS 平台。 */
export function isMacPlatform(): boolean {
  return currentPlatformOs() === "macos";
}

/** 是否运行在 Windows 平台。 */
export function isWindowsPlatform(): boolean {
  return currentPlatformOs() === "windows";
}

/** 主修饰键展示名称：macOS 为 Cmd，其余平台为 Ctrl。 */
export function primaryModifierLabel(os: string = currentPlatformOs()): "Cmd" | "Ctrl" {
  return os === "macos" ? "Cmd" : "Ctrl";
}

/** 按运行平台格式化快捷键展示文案（macOS 将 Ctrl+ 转换为 Cmd+，其余平台保持 Ctrl+）。 */
export function formatShortcutForPlatform(text: string, os: string = currentPlatformOs()): string {
  if (text.length === 0) return "";
  if (os !== "macos") return text;
  return text.replace(/\bCtrl\+/g, "Cmd+");
}
