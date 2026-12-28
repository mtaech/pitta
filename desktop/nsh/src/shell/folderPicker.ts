// 跨平台文件夹选择入口：优先调用 pitta-native 原生选文件夹对话框（PluginApi.pickFolder），
// 仅在原生接口不可用或失败时安全降级到 nsh 0.11.0 的 FileDialog.openFolder()。
import { FileDialog } from "nsh/desktop";
import { PluginApi } from "pitta-native";
import { fileUriToPath } from "./pathUtils";

export type PickFolderOptions = {
  title?: string;
  initialDir?: string | null;
};

function isAbsoluteDirPath(p: string): boolean {
  return p.startsWith("/") || /^[a-zA-Z]:[\\/]/.test(p) || p.startsWith("\\\\");
}

/** 弹出系统原生文件夹选择器，返回选中的绝对目录路径；用户取消返回 null。 */
export async function pickFolderDialog(options?: PickFolderOptions): Promise<string | null> {
  const title = typeof options?.title === "string" && options.title.trim().length > 0 ? options.title.trim() : undefined;
  const initialDir =
    typeof options?.initialDir === "string" && options.initialDir.trim().length > 0
      ? options.initialDir.trim()
      : undefined;

  const api = PluginApi as unknown as {
    pickFolder?: (requestJson: string) => Promise<unknown>;
  };
  if (typeof api.pickFolder === "function") {
    try {
      const payload: Record<string, string> = {};
      if (title != null) payload.title = title;
      if (initialDir != null) payload.initialDir = initialDir;
      const raw = (await api.pickFolder(JSON.stringify(payload))) as {
        ok?: unknown;
        cancelled?: unknown;
        path?: unknown;
      } | null;
      if (raw != null && raw.ok === true) {
        if (raw.cancelled === true) return null;
        if (typeof raw.path === "string" && raw.path.trim().length > 0) {
          return fileUriToPath(raw.path) ?? raw.path.trim();
        }
        return null;
      }
    } catch {
      // 原生接口异常时降级到 FileDialog.openFolder
    }
  }

  try {
    const folder = await FileDialog.openFolder({
      title,
      directory: initialDir != null && isAbsoluteDirPath(initialDir) ? initialDir : undefined,
    });
    if (typeof folder === "string" && folder.trim().length > 0) {
      return fileUriToPath(folder) ?? folder.trim();
    }
    return null;
  } catch {
    return null;
  }
}
