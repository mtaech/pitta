#!/usr/bin/env bash
# Package the Pitta nsh desktop app for Linux (portable tar.gz and optional Type-2 AppImage).
#
# Usage:
#   desktop/scripts/package-nsh-linux.sh [--out <dir>] [--version <ver>] [--appimage] [--comp <zstd|gzip|xz>]
#
# Options:
#   --out <dir>       Output directory (default: <repo>/.scratch/nsh-pkg-out)
#   --version <ver>   Override app version (default: [workspace.package].version from desktop/Cargo.toml)
#   --appimage        Also assemble Pitta.AppDir and build pitta-<version>-<arch>.AppImage
#   --comp <alg>      AppImage SquashFS compression: zstd (default) | gzip | xz
#   -h, --help        Show this help text

set -euo pipefail

die() {
  echo "错误：$*" >&2
  exit 1
}

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
desktop_dir="${repo_root}/desktop"
nsh_dir="${desktop_dir}/nsh"
out_dir="${repo_root}/.scratch/nsh-pkg-out"
app_version=""
build_appimage=0
comp="zstd"
arch="${ARCH:-$(uname -m)}"
app_id="com.pitta.desktop"

while [ "$#" -gt 0 ]; do
  case "$1" in
    --out)
      [ "$#" -ge 2 ] || die "--out 需要指定输出目录"
      out_dir="$2"
      shift 2
      ;;
    --out=*)
      out_dir="${1#--out=}"
      shift
      ;;
    --version)
      [ "$#" -ge 2 ] || die "--version 需要指定版本号"
      app_version="$2"
      shift 2
      ;;
    --version=*)
      app_version="${1#--version=}"
      shift
      ;;
    --appimage)
      build_appimage=1
      shift
      ;;
    --comp)
      [ "$#" -ge 2 ] || die "--comp 需要指定压缩算法（zstd|gzip|xz）"
      comp="$2"
      shift 2
      ;;
    --comp=*)
      comp="${1#--comp=}"
      shift
      ;;
    -h|--help)
      sed -n '2,12p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      die "未知参数：$1"
      ;;
  esac
done

case "$comp" in
  zstd|gzip|xz) ;;
  *) die "不支持的 --comp：$comp（可选：zstd | gzip | xz）" ;;
esac

if ! command -v nsh >/dev/null 2>&1; then
  if [ -x "$HOME/.local/bin/nsh" ]; then
    export PATH="$HOME/.local/bin:$PATH"
  else
    die "PATH 上没有 nsh（也未找到 $HOME/.local/bin/nsh）。"
  fi
fi

if ! pkg-config --exists gtk4 2>/dev/null && [ -f "$HOME/local/nsh-deps/setup-env.sh" ]; then
  echo "== 加载本地 GTK4 构建环境：$HOME/local/nsh-deps/setup-env.sh =="
  # shellcheck disable=SC1091
  source "$HOME/local/nsh-deps/setup-env.sh"
fi

if [ -z "$app_version" ]; then
  app_version="$(awk '
    /^\[workspace\.package\]/ { inws = 1; next }
    /^\[/                     { inws = 0 }
    inws && $0 ~ /^version[[:space:]]*=/ {
      sub(/^version[[:space:]]*=[[:space:]]*"/, ""); sub(/".*$/, ""); print; exit
    }
  ' "${desktop_dir}/Cargo.toml")"
  [ -n "$app_version" ] || app_version="0.3.6"
fi

# AppImage excludelist：禁止将宿主核心 glibc/C++ 运行时与图形驱动/显示栈打入包内
is_excluded_lib() {
  local name="$1"
  case "$name" in
    linux-vdso.so*|linux-gate.so*|ld-linux*.so*) return 0 ;;
    libc.so.*|libm.so.*|libdl.so.*|libpthread.so.*|librt.so.*|libresolv.so.*) return 0 ;;
    libnsl.so.*|libnss_*.so*|libutil.so.*|libcrypt.so.*|libanl.so.*) return 0 ;;
    libBrokenLocale.so.*|libcidn.so.*|libthread_db.so.*) return 0 ;;
    libstdc++.so.*|libgcc_s.so.*) return 0 ;;
    libGL.so.*|libGLX.so.*|libGLdispatch.so.*|libOpenGL.so.*) return 0 ;;
    libEGL.so.*|libGLES*.so.*|libvulkan.so.*) return 0 ;;
    libdrm.so.*|libdrm_*.so.*|libgbm.so.*|libwayland-*.so.*) return 0 ;;
    libX11.so.*|libX11-xcb.so.*|libXau.so.*|libXdmcp.so.*|libXext.so.*) return 0 ;;
    libXrender.so.*|libXfixes.so.*|libXi.so.*|libXrandr.so.*|libXcursor.so.*) return 0 ;;
    libXinerama.so.*|libXcomposite.so.*|libXdamage.so.*|libXxf86vm.so.*|libXss.so.*) return 0 ;;
    libICE.so.*|libSM.so.*|libxcb.so.*|libxcb-*.so.*) return 0 ;;
    libfontconfig.so.*|libfreetype.so.*|libharfbuzz*.so.*|libfribidi.so.*|libthai.so.*) return 0 ;;
    libpango*.so.*|libcairo*.so.*|libgtk-4.so.*|libgraphene-1.0.so.*|libgdk_pixbuf-2.0.so.*|libepoxy.so.*) return 0 ;;
    libasound.so.*|libjack.so.*|libpipewire*.so.*|libpulse*.so.*) return 0 ;;
    libdbus-1.so.*|libsystemd.so.*|libudev.so.*) return 0 ;;
    libglib-2.0.so.*|libgobject-2.0.so.*|libgio-2.0.so.*|libgmodule-2.0.so.*|libgthread-2.0.so.*) return 0 ;;
    libz.so.*|libexpat.so.*|libuuid.so.*|libgpg-error.so.*|libgmp.so.*) return 0 ;;
    libcom_err.so.*|libkeyutils.so.*|libkrb5*.so.*|libk5crypto.so.*|libgssapi_krb5.so.*) return 0 ;;
    libselinux.so.*|libpcre*.so.*|libffi.so.*|libmount.so.*|libblkid.so.*|libcap.so.*) return 0 ;;
    liblzma.so.*|libzstd.so.*|libbz2.so.*) return 0 ;;
    *) return 1 ;;
  esac
}

find_appimagetool() {
  if [ -n "${APPIMAGETOOL:-}" ]; then
    [ -x "$APPIMAGETOOL" ] || die "APPIMAGETOOL 指定的路径不可执行：$APPIMAGETOOL"
    echo "$APPIMAGETOOL"
    return 0
  fi
  local cand
  for cand in appimagetool "appimagetool-${arch}.AppImage" appimagetool-x86_64.AppImage; do
    if command -v "$cand" >/dev/null 2>&1; then
      command -v "$cand"
      return 0
    fi
  done
  if [ -x "$HOME/.local/bin/appimagetool" ]; then
    echo "$HOME/.local/bin/appimagetool"
    return 0
  fi
  return 1
}

resize_png_icon() {
  local src="$1"
  local dst="$2"
  local sz="$3"
  mkdir -p "$(dirname "$dst")"
  if command -v magick >/dev/null 2>&1; then
    magick "$src" -filter Lanczos -resize "${sz}x${sz}!" "PNG32:$dst"
  elif command -v convert >/dev/null 2>&1; then
    convert "$src" -filter Lanczos -resize "${sz}x${sz}!" "PNG32:$dst"
  elif command -v python3 >/dev/null 2>&1 && python3 -c 'import PIL' 2>/dev/null; then
    python3 - "$src" "$dst" "$sz" <<'PYEOF'
import sys
from PIL import Image
im = Image.open(sys.argv[1]).convert("RGBA")
im = im.resize((int(sys.argv[3]), int(sys.argv[3])), Image.Resampling.LANCZOS)
im.save(sys.argv[2], format="PNG")
PYEOF
  else
    cp -pf "$src" "$dst"
  fi
}

check_clean_env_ldd() {
  local bin="$1"
  local ldd_out
  ldd_out="$(env -i ldd "$bin" 2>&1 || true)"
  if echo "$ldd_out" | grep -q 'not found'; then
    echo "$ldd_out" >&2
    die "二进制存在未解析的动态库依赖（env -i ldd）：$bin"
  fi
}

mkdir -p "$out_dir"
out_dir="$(cd "$out_dir" && pwd)"

echo "== nsh 版本 =="
nsh --version

echo "== 打包 Linux 应用到 ${out_dir} (version=${app_version}) =="
rm -rf "${out_dir}/Pitta"
(
  cd "$nsh_dir"
  nsh package --target linux --app-version "$app_version" --out "$out_dir"
)

[ -d "${out_dir}/Pitta" ] || die "nsh package 未生成 ${out_dir}/Pitta"

shopt -s nullglob
ext_pkgs=("${nsh_dir}/extensions"/com.pitta.ext.*.nshpkg)
if [ "${#ext_pkgs[@]}" -gt 0 ]; then
  ext_dst="${out_dir}/Pitta/nsh/extensions"
  mkdir -p "$ext_dst"
  echo "== 复制扩展包到 ${ext_dst} =="
  cp -f "${ext_pkgs[@]}" "$ext_dst/"
else
  echo "== 未找到 desktop/nsh/extensions/com.pitta.ext.*.nshpkg，跳过复制 =="
fi
shopt -u nullglob

if [ -f "${desktop_dir}/data/bird_catalog.db" ]; then
  data_dst="${out_dir}/Pitta/data"
  mkdir -p "$data_dst"
  echo "== 复制识别名录数据到 ${data_dst} =="
  cp -f "${desktop_dir}/data/bird_catalog.db" "$data_dst/"
  if [ -d "${desktop_dir}/data/taxon" ]; then
    rm -rf "${data_dst}/taxon"
    cp -r "${desktop_dir}/data/taxon" "$data_dst/"
  fi
else
  echo "== 未找到 desktop/data/bird_catalog.db，跳过复制 =="
fi

if [ -d "${desktop_dir}/local-lib/exiftool/linux" ]; then
  exif_dst="${out_dir}/Pitta/exiftool"
  rm -rf "$exif_dst"
  mkdir -p "$exif_dst"
  echo "== 复制便携 ExifTool 运行时到 ${exif_dst}/linux =="
  cp -a "${desktop_dir}/local-lib/exiftool/linux" "${exif_dst}/linux"
  chmod +x "${exif_dst}/linux/exiftool" 2>/dev/null || true
else
  echo "== 未找到 desktop/local-lib/exiftool/linux，跳过复制 =="
fi

if [ -d "${desktop_dir}/assets/maps" ]; then
  maps_dst="${out_dir}/Pitta/assets/maps"
  rm -rf "$maps_dst"
  mkdir -p "${out_dir}/Pitta/assets"
  echo "== 复制离线行政区划地图资产到 ${maps_dst} =="
  cp -r "${desktop_dir}/assets/maps" "$maps_dst"
fi

echo "== 构建推理服务：photo-inference-broker (release) =="
cargo build --release -p photo-inference-broker --bin photo-inference-broker --manifest-path "${desktop_dir}/Cargo.toml"
target_dir="$(cargo metadata --format-version 1 --no-deps --manifest-path "${desktop_dir}/Cargo.toml" \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])' 2>/dev/null \
  || echo "${desktop_dir}/target")"
broker_bin="${target_dir}/release/photo-inference-broker"
[ -f "$broker_bin" ] || die "缺少 photo-inference-broker 构建产物：${broker_bin}"
install -m 755 "$broker_bin" "${out_dir}/Pitta/photo-inference-broker"

check_clean_env_ldd "${out_dir}/Pitta/Pitta"
check_clean_env_ldd "${out_dir}/Pitta/photo-inference-broker"

echo "== 刷新压缩归档：Pitta.tar.gz =="
tar -czf "${out_dir}/Pitta.tar.gz" -C "$out_dir" Pitta
echo "== 计算 SHA-256：Pitta.tar.gz =="
(
  cd "$out_dir"
  sha256sum Pitta.tar.gz > Pitta.tar.gz.sha256
  cat Pitta.tar.gz.sha256
)

if [ "$build_appimage" -eq 1 ]; then
  appimagetool_bin="$(find_appimagetool)" || die "未找到 appimagetool（请安装到 ~/.local/bin/appimagetool 或设置 APPIMAGETOOL）"
  appdir="${out_dir}/Pitta.AppDir"
  app_payload="${appdir}/usr/lib/${app_id}"
  appimage_name="pitta-${app_version}-${arch}.AppImage"
  appimage_out="${out_dir}/${appimage_name}"

  echo "== 组装标准 Type-2 AppDir：${appdir} =="
  rm -rf "$appdir" "${out_dir}/Pitta-${arch}.AppImage"
  mkdir -p \
    "${appdir}/usr/bin" \
    "${appdir}/usr/lib" \
    "${appdir}/usr/share/applications" \
    "${appdir}/usr/share/metainfo"

  cp -a "${out_dir}/Pitta" "$app_payload"
  rm -f "${app_payload}/${app_id}.desktop" "${app_payload}/${app_id}.metainfo.xml"
  ln -sf "../lib/${app_id}/Pitta" "${appdir}/usr/bin/Pitta"
  ln -sf "../lib/${app_id}/photo-inference-broker" "${appdir}/usr/bin/photo-inference-broker"

  cat > "${appdir}/AppRun" <<'EOF'
#!/bin/sh
set -eu
HERE="$(dirname "$(readlink -f "$0")")"
export APPDIR="${APPDIR:-$HERE}"
exec "$HERE/usr/lib/com.pitta.desktop/Pitta" "$@"
EOF
  chmod 755 "${appdir}/AppRun"

  icon_png="${nsh_dir}/assets/icon.png"
  icon_svg="${desktop_dir}/assets/pitta.svg"
  [ -f "$icon_png" ] || die "缺少应用图标：${icon_png}"
  for sz in 48 128 256 512; do
    resize_png_icon "$icon_png" "${appdir}/usr/share/icons/hicolor/${sz}x${sz}/apps/${app_id}.png" "$sz"
  done
  cp -pf "${appdir}/usr/share/icons/hicolor/256x256/apps/${app_id}.png" "${appdir}/${app_id}.png"
  ln -sf "${app_id}.png" "${appdir}/.DirIcon"
  if [ -f "$icon_svg" ]; then
    mkdir -p "${appdir}/usr/share/icons/hicolor/scalable/apps"
    cp -pf "$icon_svg" "${appdir}/usr/share/icons/hicolor/scalable/apps/${app_id}.svg"
  fi

  desktop_file="${appdir}/${app_id}.desktop"
  cat > "$desktop_file" <<'EOF'
[Desktop Entry]
Type=Application
Name=Pitta
GenericName=Photo Management and Birding Culling
GenericName[zh_CN]=观鸟照片管理与筛选
Comment=Browse, cull, recognize species, and manage wildlife photos
Comment[zh_CN]=浏览、筛选、鸟种识别与生态摄影归档
Exec=Pitta %F
Icon=com.pitta.desktop
StartupWMClass=com.pitta.desktop
Terminal=false
Categories=Graphics;Photography;Viewer;
Keywords=pitta;photo;bird;wildlife;raw;cull;exif;viewer;
Keywords[zh_CN]=pitta;八色鸫;照片;筛片;观鸟;鸟类识别;RAW;
EOF
  cp -pf "$desktop_file" "${appdir}/usr/share/applications/${app_id}.desktop"

  release_date="$(date -u +%Y-%m-%d)"
  metainfo_file="${appdir}/usr/share/metainfo/${app_id}.metainfo.xml"
  cat > "$metainfo_file" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<component type="desktop-application">
  <id>${app_id}</id>
  <metadata_license>CC0-1.0</metadata_license>
  <project_license>AGPL-3.0-or-later</project_license>
  <name>Pitta</name>
  <summary>Desktop wildlife photo management, culling, and species recognition</summary>
  <developer id="com.pitta">
    <name>Pitta Contributors</name>
  </developer>
  <url type="homepage">https://github.com/mtaech/nest</url>
  <description>
    <p>
      Pitta is a desktop application for fast photo browsing, culling, RAW previewing,
      non-destructive adjustments, birding checklist workflows, and offline species recognition.
    </p>
  </description>
  <launchable type="desktop-id">${app_id}.desktop</launchable>
  <provides>
    <binary>Pitta</binary>
  </provides>
  <content_rating type="oars-1.1"/>
  <releases>
    <release version="${app_version}" date="${release_date}"/>
  </releases>
</component>
EOF

  # 校验 AppDir 内未混入宿主核心 glibc / 图形驱动库，且 env -i ldd 零 not found
  while IFS= read -r so_file; do
    [ -n "$so_file" ] || continue
    so_base="$(basename "$so_file")"
    if is_excluded_lib "$so_base"; then
      die "excludelist 违规：AppDir 不应打包宿主核心/图形栈库 $so_base ($so_file)"
    fi
  done < <(find "$appdir" -type f -name '*.so*' 2>/dev/null || true)

  check_clean_env_ldd "${app_payload}/Pitta"
  check_clean_env_ldd "${app_payload}/photo-inference-broker"
  sh -n "${appdir}/AppRun" || die "AppRun 语法校验失败"

  if command -v desktop-file-validate >/dev/null 2>&1; then
    desktop-file-validate "$desktop_file"
  fi
  if command -v appstreamcli >/dev/null 2>&1; then
    appstreamcli validate --no-net "$metainfo_file"
  fi

  tool_args=("--comp" "$comp" "--no-appstream")
  if [ "$comp" = "zstd" ]; then
    tool_args+=("--mksquashfs-opt" "-Xcompression-level" "--mksquashfs-opt" "3")
  fi
  if [ -n "${APPIMAGE_RUNTIME_FILE:-}" ]; then
    [ -f "$APPIMAGE_RUNTIME_FILE" ] || die "APPIMAGE_RUNTIME_FILE 不存在：$APPIMAGE_RUNTIME_FILE"
    tool_args+=("--runtime-file" "$APPIMAGE_RUNTIME_FILE")
  fi

  echo "== 封装 AppImage：${appimage_out} (comp=${comp}, arch=${arch}) =="
  rm -f "$appimage_out" "${appimage_out}.sha256"
  ARCH="$arch" "$appimagetool_bin" "${tool_args[@]}" "$appdir" "$appimage_out"
  chmod 755 "$appimage_out"
  (
    cd "$out_dir"
    sha256sum "$appimage_name" > "${appimage_name}.sha256"
    cat "${appimage_name}.sha256"
  )
fi

echo "== 产物清单 =="
ls -lh "$out_dir"
if [ -d "${out_dir}/Pitta" ]; then
  echo "== ${out_dir}/Pitta =="
  ls -lh "${out_dir}/Pitta"
fi
if [ -d "${out_dir}/Pitta/nsh/extensions" ]; then
  echo "== ${out_dir}/Pitta/nsh/extensions =="
  ls -lh "${out_dir}/Pitta/nsh/extensions"
fi
