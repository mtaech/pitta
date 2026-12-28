// 跨平台路径工具：统一兼容 POSIX（/）、Windows 盘符（C:\...）、UNC（\\server\share）、
// Windows 扩展前缀（\\?\）与 RFC 8089 file:// URI，避免业务代码手写 "/" 切分或拼接。

const WINDOWS_DRIVE_RE = /^[A-Za-z]:(?:[\\/]|$)/;
const WINDOWS_ABS_DRIVE_RE = /^[A-Za-z]:[\\/]/;
const WINDOWS_DRIVE_ROOT_RE = /^[A-Za-z]:[\\/]+$/;
const UNC_PATH_RE = /^(?:\\\\|\/\/)[^\\/]+[\\/][^\\/]+/;
const UNC_ROOT_RE = /^(?:\\\\|\/\/)[^\\/]+[\\/][^\\/]+[\\/]*$/;

const SUPPORTED_IMAGE_EXTENSIONS = new Set([
  "jpg",
  "jpeg",
  "png",
  "webp",
  "bmp",
  "tif",
  "tiff",
  "gif",
  "heif",
  "heic",
  "cr2",
  "cr3",
  "nef",
  "arw",
  "rw2",
  "orf",
  "raf",
  "dng",
  "pef",
  "srw",
  "sr2",
  "nrw",
  "3fr",
  "iiq",
  "x3f",
  "raw",
]);

/** 判断是否为 Windows 盘符路径（如 C:\...、C:/... 或 C:）。 */
export function isWindowsDrivePath(raw: string): boolean {
  return WINDOWS_DRIVE_RE.test(raw);
}

/** 判断是否为 UNC 网络路径（如 \\server\share 或 //server/share）。 */
export function isUncPath(raw: string): boolean {
  return UNC_PATH_RE.test(raw);
}

/** 剥离 Windows 扩展路径前缀（\\?\C:\... 与 \\?\UNC\server\share\...）。 */
export function stripExtendedWindowsPrefix(raw: string): string {
  if (/^(?:\\\\\?\\|\/\/\?\/)UNC[\\/]/i.test(raw)) {
    const rest = raw.slice(8);
    return (raw.startsWith("//") ? "//" : "\\\\") + rest;
  }
  if (/^(?:\\\\\?\\|\/\/\?\/)[A-Za-z]:[\\/]/.test(raw)) {
    return raw.slice(4);
  }
  return raw;
}

/** 判断是否为绝对路径（POSIX、Windows 盘符、UNC 或扩展前缀路径）。 */
export function isAbsolutePath(raw: string): boolean {
  const cleaned = stripExtendedWindowsPrefix(raw.trim());
  if (cleaned.length === 0) return false;
  return cleaned.startsWith("/") || WINDOWS_ABS_DRIVE_RE.test(cleaned) || UNC_PATH_RE.test(cleaned);
}

/** 去除末尾路径分隔符，同时保留根目录（/、C:\、C:/、\\server\share）。 */
export function stripTrailingSeparators(raw: string): string {
  if (raw.length === 0) return "";
  if (/^[\\/]+$/.test(raw)) {
    return raw[0];
  }
  if (WINDOWS_DRIVE_ROOT_RE.test(raw)) {
    return raw.slice(0, 3);
  }
  if (UNC_ROOT_RE.test(raw)) {
    return raw.replace(/[\\/]+$/, "");
  }
  return raw.replace(/[\\/]+$/, "");
}

/** 归一化路径用于目录比较（剥离扩展前缀、统一正斜杠、去除非根目录尾斜杠）。 */
export function normalizePathForCompare(raw: string): string {
  const stripped = stripExtendedWindowsPrefix(raw.trim());
  if (stripped.length === 0) return "";

  const uncMatch = /^(?:\\\\|\/\/)([^\\/]+)[\\/]([^\\/]+)(.*)$/.exec(stripped);
  if (uncMatch != null) {
    const host = uncMatch[1];
    const share = uncMatch[2];
    const rest = uncMatch[3].replace(/\\/g, "/").replace(/\/+/g, "/").replace(/\/+$/, "");
    return "//" + host + "/" + share + rest;
  }

  const driveMatch = /^([A-Za-z]):(.*)$/.exec(stripped);
  if (driveMatch != null) {
    const drive = driveMatch[1];
    const rest = driveMatch[2].replace(/\\/g, "/").replace(/\/+/g, "/");
    if (rest.length === 0 || rest === "/") {
      return drive + ":/";
    }
    return drive + ":" + rest.replace(/\/+$/, "");
  }

  const unified = stripped.replace(/\\/g, "/").replace(/\/+/g, "/");
  if (unified === "/") return "/";
  return unified.replace(/\/+$/, "");
}

/** 检查目标目录是否与源目录相同或位于源目录内部（Windows 盘符与 UNC 大小写不敏感）。 */
export function isDestSameOrInside(sourceDir: string | null | undefined, destDir: string): boolean {
  if (typeof sourceDir !== "string" || sourceDir.trim().length === 0) return false;
  let src = normalizePathForCompare(sourceDir);
  let dst = normalizePathForCompare(destDir);
  if (src.length === 0 || dst.length === 0) return false;
  if (isWindowsDrivePath(src) || isWindowsDrivePath(dst) || isUncPath(src) || isUncPath(dst)) {
    src = src.toLowerCase();
    dst = dst.toLowerCase();
  }
  if (dst === src) return true;
  const prefix = src.endsWith("/") ? src : src + "/";
  return dst.startsWith(prefix);
}

/** 判断两个路径是否指向同一位置（兼容分隔符、尾斜杠与 Windows 大小写）。 */
export function pathsEqual(a: string | null | undefined, b: string | null | undefined): boolean {
  if (typeof a !== "string" || typeof b !== "string") return false;
  let na = normalizePathForCompare(a);
  let nb = normalizePathForCompare(b);
  if (na.length === 0 || nb.length === 0) return na === nb;
  if (isWindowsDrivePath(na) || isWindowsDrivePath(nb) || isUncPath(na) || isUncPath(nb)) {
    na = na.toLowerCase();
    nb = nb.toLowerCase();
  }
  return na === nb;
}

/** 从完整路径提取末尾文件或文件夹名称（兼容 / 与 \，保留根目录）。 */
export function baseNameOf(path: string): string {
  const stripped = stripExtendedWindowsPrefix(path.trim());
  if (stripped.length === 0) return "";
  const cleaned = stripTrailingSeparators(stripped);
  if (cleaned === "/" || cleaned === "\\" || WINDOWS_DRIVE_ROOT_RE.test(cleaned) || UNC_ROOT_RE.test(cleaned)) {
    return cleaned;
  }
  const cut = Math.max(cleaned.lastIndexOf("/"), cleaned.lastIndexOf("\\"));
  return cut >= 0 ? cleaned.slice(cut + 1) : cleaned;
}

/** 提取路径的上级目录；无分隔符时返回 null，根目录原样保留。 */
export function dirNameOf(path: string): string | null {
  const stripped = stripExtendedWindowsPrefix(path.trim());
  if (stripped.length === 0) return null;
  const cleaned = stripTrailingSeparators(stripped);
  if (cleaned === "/" || cleaned === "\\" || WINDOWS_DRIVE_ROOT_RE.test(cleaned) || UNC_ROOT_RE.test(cleaned)) {
    return cleaned;
  }
  const cut = Math.max(cleaned.lastIndexOf("/"), cleaned.lastIndexOf("\\"));
  if (cut < 0) return null;
  if (cut === 0) return cleaned[0];
  if (cut === 2 && WINDOWS_ABS_DRIVE_RE.test(cleaned)) {
    return cleaned.slice(0, 3);
  }
  return cleaned.slice(0, cut);
}

function safePercentDecode(input: string): string {
  try {
    return decodeURIComponent(input);
  } catch {
    return input.replace(/(?:%[0-9a-fA-F]{2})+/g, (seq) => {
      try {
        return decodeURIComponent(seq);
      } catch {
        return seq;
      }
    });
  }
}

function unwrapQuotes(raw: string): string {
  const trimmed = raw.trim();
  if (
    trimmed.length >= 2 &&
    ((trimmed.startsWith('"') && trimmed.endsWith('"')) || (trimmed.startsWith("'") && trimmed.endsWith("'")))
  ) {
    return trimmed.slice(1, -1).trim();
  }
  return trimmed;
}

/** 将 file:// URI 或本地绝对路径解析为当前系统可用的本地路径。 */
export function fileUriToPath(raw: string | null | undefined): string | null {
  if (typeof raw !== "string") return null;
  const text = unwrapQuotes(raw);
  if (text.length === 0) return null;

  if (/^file:\/\//i.test(text)) {
    let rest = text.slice("file://".length);
    if (/^localhost\//i.test(rest)) {
      rest = rest.slice("localhost".length);
    }
    const decoded = safePercentDecode(rest);
    if (decoded.length === 0) return null;

    // file:///C:/Users/... -> C:\Users\...
    if (/^\/+[A-Za-z]:[\\/]/.test(decoded)) {
      const stripped = decoded.replace(/^\/+/, "");
      return stripped.replace(/\//g, "\\");
    }
    // file://C:/Users/... -> C:\Users\...
    if (/^[A-Za-z]:[\\/]/.test(decoded)) {
      return decoded.replace(/\//g, "\\");
    }
    // file://///server/share/... 或 file:////server/share/... -> \\server\share\...
    if (/^\/{2,}[^/]/.test(decoded)) {
      const uncBody = decoded.replace(/^\/+/, "").replace(/\//g, "\\");
      return "\\\\" + uncBody;
    }
    // file://server/share/... -> \\server\share\...
    if (!decoded.startsWith("/")) {
      return "\\\\" + decoded.replace(/\//g, "\\");
    }
    return decoded;
  }

  if (isAbsolutePath(text)) {
    return stripExtendedWindowsPrefix(text);
  }
  return null;
}

export type PickedFolderEntry = {
  path?: string | null;
  name?: string | null;
  relativePath?: string | null;
};

/** 从 Picker.pickFolder 返回的文件列表推导所选目录路径（全平台统一口径）。 */
export function pickedFolderPath(files: readonly PickedFolderEntry[] | null | undefined): string | null {
  if (!Array.isArray(files)) return null;
  for (const file of files) {
    if (file == null || typeof file !== "object") continue;
    const fullPath = typeof file.path === "string" ? stripExtendedWindowsPrefix(file.path.trim()) : "";
    if (fullPath.length > 0) {
      const dir = dirNameOf(fullPath);
      if (dir != null && dir.length > 0) return dir;
    }

    const rel = typeof file.relativePath === "string" ? stripExtendedWindowsPrefix(file.relativePath.trim()) : "";
    const name = typeof file.name === "string" ? file.name.trim() : "";
    if (rel.length > 0) {
      if (name.length > 0 && (rel.endsWith("/" + name) || rel.endsWith("\\" + name))) {
        const cut = rel.length - name.length - 1;
        if (cut === 0) return rel[0];
        if (cut === 2 && WINDOWS_ABS_DRIVE_RE.test(rel)) return rel.slice(0, 3);
        if (cut > 0) return rel.slice(0, cut);
      }
      const dir = dirNameOf(rel);
      if (dir != null && dir.length > 0) return dir;
    }

    if (name.length > 0) {
      const dir = dirNameOf(name);
      if (dir != null && dir.length > 0) return dir;
    }
  }
  return null;
}

/** 判断文件路径是否为受支持的图片或 RAW 扩展名。 */
export function isImageFilePath(path: string | null | undefined): boolean {
  if (typeof path !== "string" || path.trim().length === 0) return false;
  const name = baseNameOf(path);
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot >= name.length - 1) return false;
  return SUPPORTED_IMAGE_EXTENSIONS.has(name.slice(dot + 1).toLowerCase());
}
