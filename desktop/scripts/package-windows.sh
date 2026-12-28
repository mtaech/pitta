#!/usr/bin/env bash
# Linux 宿主机交叉打包 Windows x64 便携包（GPUI + DirectML + ExifTool）
#
# 前置依赖（Fedora 示例）：
#   sudo dnf install -y clang lld llvm vkd3d-compiler zip
#   rustup target add x86_64-pc-windows-msvc
#   cargo install cargo-xwin
#
# 用法：
#   scripts/package-windows.sh [选项]
#
# 选项：
#   -c, --configuration <档位>  构建档，默认 release
#   -v, --version <版本号>      覆盖版本号；缺省取根 Cargo.toml 的 [workspace.package].version
#   -p, --profile <档位>        发行形态：core（0 模型）| bird（默认，鸟类专精）| full（全物种离线）
#       --include-birdtrace     包含 BirdTrace 插件（bird/full 默认包含）
#       --no-birdtrace          跳过 BirdTrace 插件
#       --allow-missing-assets  缺少未入库大资产时仅告警（CI 干跑用）
#       --no-plugins            不构建、不预装、不打包任何外部插件（纯宿主应用包）
#       --verify-only           仅校验工具链与发布资产，不构建不打包
#   -h, --help                  显示帮助
#
# 产物：
#   dist/pitta-<Version>-windows-x64.zip（解压即用，与 scripts/package.ps1 产出结构一致）

set -euo pipefail

die() { echo "错误：$*" >&2; exit 1; }

write_sha256() {
    local file="$1"
    local sha_file="${file}.sha256"
    local dir base hash
    dir="$(dirname "$file")"
    base="$(basename "$file")"
    if command -v sha256sum >/dev/null 2>&1; then
        hash="$(cd "$dir" && sha256sum "$base" | awk '{print $1}')"
    elif command -v shasum >/dev/null 2>&1; then
        hash="$(cd "$dir" && shasum -a 256 "$base" | awk '{print $1}')"
    else
        die "缺少校验和工具：sha256sum / shasum 均不可用"
    fi
    printf '%s  %s\n' "$hash" "$base" > "$sha_file"
    echo "$hash"
}

usage() {
    cat <<'EOF'
用法：scripts/package-windows.sh [选项]
  -c, --configuration <档位>  构建档，默认 release
  -v, --version <版本号>      覆盖版本号（缺省取根 Cargo.toml 的 workspace.version）
  -p, --profile <档位>        发行形态：core（0 模型）| bird（默认，鸟类专精）| full（全物种离线）
      --include-birdtrace     包含 BirdTrace 插件（默认）
      --no-birdtrace          跳过 BirdTrace 插件
      --allow-missing-assets  缺少未入库大资产时仅告警
      --no-plugins            不构建、不预装、不打包任何外部插件（纯宿主应用包）
      --verify-only           只校验工具与资产，不构建不打包
  -h, --help                  显示帮助
EOF
}

configuration="release"
version=""
profile="bird"
include_birdtrace=1
allow_missing_assets=0
no_plugins=0
verify_only=0

while [ $# -gt 0 ]; do
    case "$1" in
        -c|--configuration) configuration="${2:?缺少 --configuration 参数值}"; shift 2 ;;
        -v|--version)       version="${2:?缺少 --version 参数值}"; shift 2 ;;
        -p|--profile)       profile="${2:?缺少 --profile 参数值}"; shift 2 ;;
        --include-birdtrace) include_birdtrace=1; shift ;;
        --no-birdtrace|--exclude-birdtrace) include_birdtrace=0; shift ;;
        --allow-missing-assets) allow_missing_assets=1; shift ;;
        --no-plugins)       no_plugins=1; shift ;;
        --verify-only)      verify_only=1; shift ;;
        -h|--help)          usage; exit 0 ;;
        *)                  echo "未知参数：$1" >&2; usage; exit 2 ;;
    esac
done

case "$profile" in
    core|bird|full) ;;
    *) die "不支持的 --profile：$profile（可选：core | bird | full）" ;;
esac

plugin_bin_specs=(
    "external-plugins/photo-plugin-xmp/Cargo.toml:photo-plugin-xmp"
    "external-plugins/photo-plugin-records/Cargo.toml:photo-plugin-records"
    "external-plugins/photo-plugin-studio/Cargo.toml:photo-plugin-studio"
    "external-plugins/photo-plugin-archive/Cargo.toml:photo-plugin-archive"
    "external-plugins/photo-plugin-birdreport/Cargo.toml:photo-plugin-birdreport"
    "external-plugins/photo-plugin-ebird/Cargo.toml:photo-plugin-ebird"
    "external-plugins/photo-plugin-footprint/Cargo.toml:photo-plugin-footprint"
    "external-plugins/photo-plugin-atlas/Cargo.toml:photo-plugin-atlas"
    "external-plugins/photo-plugin-recognition-workbench/Cargo.toml:photo-plugin-recognition-workbench"
)

target_profile="$configuration"
[ "$configuration" = "dev" ] && target_profile="debug"

cargo_profile_args=()
cargo_profile_hint=""
if [ "$configuration" = "release" ]; then
    cargo_profile_args=(--release)
    cargo_profile_hint="--release"
elif [ "$configuration" != "debug" ] && [ "$configuration" != "dev" ]; then
    cargo_profile_args=(--profile "$configuration")
    cargo_profile_hint="--profile $configuration"
fi

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd -- "$script_dir/.." && pwd)"
repo_root="$(cd -- "$root/.." && pwd)"
pitta_pack_dir="$repo_root/tools/pitta-pack"
pitta_pack_bin="${PITTA_PACK_BIN:-$root/target/pitta-pack}"
templates_dir="$repo_root/external-plugins"
manifest="$root/Cargo.toml"
target_triple="x86_64-pc-windows-msvc"

ensure_pitta_pack() {
    if [ -n "${PITTA_PACK_BIN:-}" ] && [ -x "$PITTA_PACK_BIN" ]; then
        pitta_pack_bin="$PITTA_PACK_BIN"
        return 0
    fi
    command -v go >/dev/null 2>&1 || die "预装插件需要 go 构建 $pitta_pack_dir（或通过 PITTA_PACK_BIN 指定已编译的 pitta-pack）"
    [ -d "$pitta_pack_dir" ] || die "缺少插件打包器源码目录：$pitta_pack_dir"
    mkdir -p "$(dirname "$pitta_pack_bin")"
    (cd "$pitta_pack_dir" && go build -o "$pitta_pack_bin" .) || die "构建 pitta-pack 失败"
}

# 解析版本号
if [ -z "$version" ]; then
    version="$(python3 - "$manifest" <<'PY'
import re, sys
text = open(sys.argv[1], "r", encoding="utf-8").read()
m = re.search(r'(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"', text)
if not m:
    sys.exit(1)
print(m.group(1))
PY
    )" || die "无法从 $manifest 的 [workspace.package] 解析 version"
fi

# 前置工具检查
for cmd in cargo cargo-xwin clang-cl lld-link llvm-rc vkd3d-compiler python3 zip; do
    command -v "$cmd" >/dev/null 2>&1 || die "缺少命令：$cmd"
done

# 解析 target 目录与 gpui-pre-d3d11 的 shaders.hlsl 路径
meta_info="$(python3 - "$manifest" <<'PY'
import json, subprocess, sys
raw = subprocess.check_output(
    ["cargo", "metadata", "--format-version", "1", "--manifest-path", sys.argv[1]],
    text=True,
)
meta = json.loads(raw)
target_dir = meta["target_directory"]
hlsl = ""
for pkg in meta.get("packages", []):
    if pkg.get("name") == "gpui-pre-d3d11":
        hlsl = pkg["manifest_path"].rsplit("/", 1)[0] + "/src/shaders.hlsl"
        break
print(target_dir)
print(hlsl)
PY
)"
target_root="$(printf '%s\n' "$meta_info" | sed -n '1p')"
hlsl_path="$(printf '%s\n' "$meta_info" | sed -n '2p')"
[ -n "$target_root" ] || die "无法解析 cargo target_directory"
[ -f "$hlsl_path" ] || die "未找到 gpui-pre-d3d11/src/shaders.hlsl：$hlsl_path"

# 资产校验（与 scripts/package.ps1 保持一致）
fail_or_warn_asset() {
    if [ "$allow_missing_assets" -eq 1 ]; then
        echo "警告：$*" >&2
    else
        die "$*"
    fi
}

models_dir="$root/models"
if [ ! -e "$models_dir" ] && [ -d "$repo_root/models" ]; then
    models_dir="$repo_root/models"
fi
catalog_db="$root/data/bird_catalog.db"
taxon_dir="$root/data/taxon"
cn_protection_jsonl=""
if [ -f "$root/data/cn-protection.jsonl" ]; then
    cn_protection_jsonl="$root/data/cn-protection.jsonl"
elif [ -f "$repo_root/data/cn-protection.jsonl" ]; then
    cn_protection_jsonl="$repo_root/data/cn-protection.jsonl"
fi
notice="$root/NOTICE"
license="$root/LICENSE"
agpl="$root/LICENSE-AGPL-3.0.txt"
icon_png="$root/icon.png"
icon_svg="$root/assets/pitta.svg"
exiftool_win_dir="$root/local-lib/exiftool/windows"

for req in "$notice" "$license" "$agpl"; do
    [ -e "$req" ] || die "缺少发布资产：$req"
done

external_plugins_dir="${PITTA_PLUGINS_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/pitta/plugins}"
bird_det_ext_dir="$external_plugins_dir/pitta.detector.bird"
general_det_ext_dir="$external_plugins_dir/pitta.detector.general"
bioclip_ext_dir="$external_plugins_dir/pitta.classifier.bioclip25"

if [ "$no_plugins" -eq 0 ] && [ "$profile" != "core" ] && [ ! -d "$models_dir" ] && [ ! -d "$external_plugins_dir" ]; then
    fail_or_warn_asset "缺少模型目录与外部插件目录：$models_dir / $external_plugins_dir（--profile $profile 需要检测/识别资产）"
fi

has_catalog_db=0
if [ -f "$catalog_db" ]; then
    has_catalog_db=1
else
    fail_or_warn_asset "缺少发布资产：$catalog_db"
fi

has_taxon_dir=0
base_taxon_files=()
if [ -d "$taxon_dir" ]; then
    has_taxon_dir=1
    [ -f "$taxon_dir/zh_names.json" ] || fail_or_warn_asset "data/taxon/ 缺少文件：zh_names.json"
    for meta_f in zh_names.json bird_regions.json bird_countries.json taxonomy.json; do
        [ -f "$taxon_dir/$meta_f" ] && base_taxon_files+=("$meta_f")
    done
else
    fail_or_warn_asset "缺少发布资产：$taxon_dir"
fi

has_bird_det=0
has_birdtrace=0
has_org_det=0
has_bioclip=0

if [ "$no_plugins" -eq 0 ] && { [ "$profile" = "bird" ] || [ "$profile" = "full" ]; }; then
    bird_det_onnx=""
    if [ -f "$bird_det_ext_dir/bird_det.onnx" ]; then
        bird_det_onnx="$bird_det_ext_dir/bird_det.onnx"
    elif [ -f "$models_dir/bird_det.onnx" ]; then
        bird_det_onnx="$models_dir/bird_det.onnx"
    fi
    bird_det_map=""
    if [ -f "$bird_det_ext_dir/class_map.json" ]; then
        bird_det_map="$bird_det_ext_dir/class_map.json"
    elif [ -f "$templates_dir/pitta.detector.bird/class_map.json" ]; then
        bird_det_map="$templates_dir/pitta.detector.bird/class_map.json"
    fi
    if [ -n "$bird_det_onnx" ] && [ -n "$bird_det_map" ]; then
        has_bird_det=1
        echo "==> [profile=$profile] 专职鸟类检测插件：pitta.detector.bird (bird_det.onnx + class_map.json) 已就绪"
    else
        fail_or_warn_asset "[profile=$profile] 缺少外部插件 pitta.detector.bird 资产（已查 $bird_det_ext_dir 与 models/bird_det.onnx + $templates_dir）"
    fi
    if [ "$include_birdtrace" -eq 1 ]; then
        if [ -f "$models_dir/birdtrace.onnx" ] && [ -f "$taxon_dir/birdtrace_map.json" ]; then
            has_birdtrace=1
        else
            fail_or_warn_asset "[profile=$profile] 缺少 BirdTrace 资产（models/birdtrace.onnx 或 data/taxon/birdtrace_map.json）"
        fi
    fi
fi

if [ "$no_plugins" -eq 0 ] && [ "$profile" = "full" ]; then
    org_det_onnx=""
    if [ -f "$general_det_ext_dir/org_det.onnx" ]; then
        org_det_onnx="$general_det_ext_dir/org_det.onnx"
    elif [ -f "$models_dir/org_det.onnx" ]; then
        org_det_onnx="$models_dir/org_det.onnx"
    fi
    org_det_map=""
    if [ -f "$general_det_ext_dir/class_map.json" ]; then
        org_det_map="$general_det_ext_dir/class_map.json"
    elif [ -f "$templates_dir/pitta.detector.general/class_map.json" ]; then
        org_det_map="$templates_dir/pitta.detector.general/class_map.json"
    fi
    if [ -n "$org_det_onnx" ] && [ -n "$org_det_map" ]; then
        has_org_det=1
        echo "==> [profile=full] 通用生物检测插件：pitta.detector.general (org_det.onnx + class_map.json) 已就绪"
    else
        fail_or_warn_asset "[profile=full] 缺少外部插件 pitta.detector.general 资产（已查 $general_det_ext_dir 与 models/org_det.onnx + $templates_dir）"
    fi
    bioclip_missing=""
    bioclip_ver=""
    if [ ! -f "$bioclip_ext_dir/bioclip25h_visual_int8.onnx" ] && [ ! -f "$models_dir/bioclip25h_visual_int8.onnx" ]; then
        bioclip_missing="bioclip25h_visual_int8.onnx"
    fi
    for tf in txt_emb_bioclip-2.5.npy txt_emb_bioclip-2.5.json VERSION; do
        if [ -f "$bioclip_ext_dir/$tf" ]; then
            [ "$tf" = "VERSION" ] && bioclip_ver="$bioclip_ext_dir/$tf"
        elif [ -f "$taxon_dir/$tf" ]; then
            [ "$tf" = "VERSION" ] && bioclip_ver="$taxon_dir/$tf"
        else
            bioclip_missing="$bioclip_missing $tf"
        fi
    done
    if [ -n "$bioclip_missing" ]; then
        fail_or_warn_asset "[profile=full] 缺少外部插件 pitta.classifier.bioclip25 资产：$bioclip_missing"
    else
        has_bioclip=1
        if [ -n "$bioclip_ver" ]; then
            python3 - "$bioclip_ver" <<'PY'
import json, sys
v = json.load(open(sys.argv[1], "r", encoding="utf-8"))
for k in ("schema", "dim", "labels"):
    if k not in v:
        sys.exit(f"VERSION 缺少字段：{k}")
print(f"==> 名录子集包：schema {v['schema']} / dim {v['dim']} / labels {v['labels']}")
PY
        fi
    fi
fi

if [ "$no_plugins" -eq 1 ]; then
    echo "==> --no-plugins：不构建、不预装、不打包任何外部插件"
elif [ "$profile" = "core" ]; then
    echo "==> [profile=core] 轻量核心版：0 个 AI 模型权重，预装基础业务插件"
fi

if [ "$verify_only" -eq 1 ]; then
    target_out="$target_root/$target_triple/$target_profile"
    exe_planned="$target_out/pitta.exe"
    broker_binary="$target_out/photo-inference-broker.exe"
    vision_planned="$target_out/photo-plugin-vision.exe"
    tools_planned="$target_out/photo-plugin-tools.exe"
    if [ -f "$exe_planned" ]; then
        echo "==> 主程序产物：$exe_planned"
    else
        echo "==> 提示：主程序产物尚不存在（$exe_planned）；--verify-only 下允许（未构建）"
    fi
    if [ -f "$broker_binary" ]; then
        echo "==> 推理服务产物：$broker_binary（将复制到 pitta.exe 同级）"
    else
        echo "==> 提示：推理服务产物尚不存在（$broker_binary）；--verify-only 下允许（未构建）"
    fi
    if [ "$no_plugins" -eq 0 ]; then
        for pbin in "$vision_planned" "$tools_planned"; do
            if [ -f "$pbin" ]; then
                echo "==> 插件产物：$pbin（将预装到 plugins/<id>/bin/）"
            else
                echo "==> 提示：插件进程产物尚不存在（$pbin）；--verify-only 下允许（未构建）"
            fi
        done
        for spec in "${plugin_bin_specs[@]}"; do
            plugin_bin="${spec##*:}"
            plugin_bin_path="$target_out/$plugin_bin.exe"
            if [ -f "$plugin_bin_path" ]; then
                echo "==> 业务插件产物：$plugin_bin_path（将预装到 plugins/<id>/bin/）"
            else
                echo "==> 提示：业务插件进程产物尚不存在（$plugin_bin_path）；--verify-only 下允许（未构建）"
            fi
        done
    fi
    echo ""
    echo "==> 预计打包内容（pitta-$version-windows-x64.zip，profile=$profile，no_plugins=$no_plugins）："
    echo "    pitta.exe / photo-inference-broker.exe / *.dll"
    [ "$has_catalog_db" -eq 1 ] && echo "    data/bird_catalog.db"
    [ -n "$cn_protection_jsonl" ] && echo "    data/cn-protection.jsonl"
    for meta_f in "${base_taxon_files[@]}"; do
        echo "    data/taxon/$meta_f"
    done
    if [ "$no_plugins" -eq 0 ]; then
        echo "    plugins/（profile=$profile）"
        echo "    plugins/<bird-pose-tagger|模型插件>/bin/photo-plugin-vision.exe"
        echo "    plugins/<业务插件>/bin/{photo-plugin-tools,photo-plugin-xmp,photo-plugin-records,photo-plugin-studio,photo-plugin-archive,photo-plugin-footprint,photo-plugin-birdreport,photo-plugin-ebird,photo-plugin-atlas,photo-plugin-recognition-workbench}.exe"
        [ "$has_bird_det" -eq 1 ] && echo "    plugins/pitta.detector.bird/{plugin.toml,bird_det.onnx,class_map.json,bin/photo-plugin-vision.exe}"
        [ "$has_birdtrace" -eq 1 ] && echo "    plugins/pitta.classifier.birdtrace/{plugin.toml,birdtrace.onnx,birdtrace_map.json,bin/photo-plugin-vision.exe}"
        [ "$has_org_det" -eq 1 ] && echo "    plugins/pitta.detector.general/{plugin.toml,org_det.onnx,class_map.json,bin/photo-plugin-vision.exe}"
        [ "$has_bioclip" -eq 1 ] && echo "    plugins/pitta.classifier.bioclip25/{plugin.toml,bioclip25h_visual_int8.onnx,txt_emb_bioclip-2.5.npy,txt_emb_bioclip-2.5.json,VERSION,bin/photo-plugin-vision.exe}"
    else
        echo "    （--no-plugins：不预装外部插件与插件进程二进制）"
    fi
    echo "    NOTICE / LICENSE / LICENSE-AGPL-3.0.txt"
    echo "==> --verify-only：工具链与发布资产校验通过（version=$version, profile=$profile）"
    exit 0
fi

# 1. 预编译 16 个 D3D11 DXBC-TPF 着色器（缓存复用，hlsl 未变时跳过）
shaders_dir="$target_root/gpui-d3d11-shaders"
mkdir -p "$shaders_dir"
hlsl_hash="$(sha256sum "$hlsl_path" | awk '{print $1}')"
hash_stamp="$shaders_dir/.hlsl.sha256"

need_shaders=1
if [ -f "$hash_stamp" ] && [ "$(cat "$hash_stamp")" = "$hlsl_hash" ]; then
    need_shaders=0
    for m in quad opaque_quad shadow path_tile underline monochrome_sprite subpixel_sprite polychrome_sprite; do
        if [ ! -s "$shaders_dir/${m}_vs.cso" ] || [ ! -s "$shaders_dir/${m}_ps.cso" ]; then
            need_shaders=1
            break
        fi
    done
fi

if [ "$need_shaders" -eq 1 ]; then
    echo "==> 编译 16 个 D3D11 着色器（vkd3d-compiler → $shaders_dir）"
    patched_hlsl="$shaders_dir/shaders_patched.hlsl"
    # vkd3d-compiler 1.19 暂不支持 SV_ClipDistance 语义，等效替换为 TEXCOORD0 + PS clip(input.clip_distance)
    python3 - "$hlsl_path" "$patched_hlsl" <<'PY'
import sys
src = open(sys.argv[1], "r", encoding="utf-8").read()
if "float4 clip_distance: SV_ClipDistance;" in src:
    src = src.replace(
        "float4 clip_distance: SV_ClipDistance;",
        "float4 clip_distance: TEXCOORD0;",
        1,
    )
    src = src.replace(
        "float4 monochrome_sprite_fragment(MonochromeSpriteFragmentInput input): SV_Target {\n",
        "float4 monochrome_sprite_fragment(MonochromeSpriteFragmentInput input): SV_Target {\n    clip(input.clip_distance);\n",
        1,
    )
    src = src.replace(
        "SubpixelSpriteFragmentOutput subpixel_sprite_fragment(MonochromeSpriteFragmentInput input) {\n",
        "SubpixelSpriteFragmentOutput subpixel_sprite_fragment(MonochromeSpriteFragmentInput input) {\n    clip(input.clip_distance);\n",
        1,
    )
open(sys.argv[2], "w", encoding="utf-8").write(src)
PY
    for m in quad opaque_quad shadow path_tile underline monochrome_sprite subpixel_sprite polychrome_sprite; do
        vkd3d-compiler -x hlsl -b dxbc-tpf -p vs_4_1 -e "${m}_vertex" --strip-debug -o "$shaders_dir/${m}_vs.cso" "$patched_hlsl"
        vkd3d-compiler -x hlsl -b dxbc-tpf -p ps_4_1 -e "${m}_fragment" --strip-debug -o "$shaders_dir/${m}_ps.cso" "$patched_hlsl"
    done
    rm -f "$patched_hlsl"
    for f in "$shaders_dir"/*.cso; do
        magic="$(head -c 4 "$f")"
        [ "$magic" = "DXBC" ] || die "着色器校验失败（非 DXBC 容器）：$f"
    done
    printf '%s\n' "$hlsl_hash" > "$hash_stamp"
else
    echo "==> 复用已缓存的 16 个 D3D11 着色器：$shaders_dir"
fi

# 2. 修复 Linux 大小写敏感下 cargo-xwin 缺少 CamelCase 导入库软链接的问题
xwin_um="${XWIN_CACHE_DIR:-$HOME/.cache/cargo-xwin}/xwin/sdk/lib/um/x86_64"
if [ -d "$xwin_um" ]; then
    [ -f "$xwin_um/directml.lib" ] && ln -sf directml.lib "$xwin_um/DirectML.lib"
    [ -f "$xwin_um/pathcch.lib" ] && ln -sf pathcch.lib "$xwin_um/PathCch.lib"
fi

# 3. 交叉编译 Windows 二进制
echo "==> cargo xwin build (profile=$configuration) --target $target_triple -p photo-ui"
GPUI_SHADERS_DIR="$shaders_dir" cargo xwin build "${cargo_profile_args[@]}" --target "$target_triple" -p photo-ui --manifest-path "$manifest"

target_out="$target_root/$target_triple/$target_profile"
exe="$target_out/pitta.exe"
[ -f "$exe" ] || die "缺少构建产物：$exe"

vision_plugin_binary=""
tools_plugin_binary=""
if [ "$no_plugins" -eq 0 ]; then
    echo "==> cargo xwin build (profile=$configuration) --target $target_triple --manifest-path $repo_root/external-plugins/photo-plugin-vision/Cargo.toml --bin photo-plugin-vision"
    GPUI_SHADERS_DIR="$shaders_dir" cargo xwin build "${cargo_profile_args[@]}" --target "$target_triple" \
        --manifest-path "$repo_root/external-plugins/photo-plugin-vision/Cargo.toml" --target-dir "$target_root" --bin photo-plugin-vision \
        || die "cargo xwin build photo-plugin-vision 失败"
    vision_plugin_binary="$target_out/photo-plugin-vision.exe"
    [ -f "$vision_plugin_binary" ] || die "缺少 photo-plugin-vision 构建产物：$vision_plugin_binary"
    echo "==> cargo xwin build (profile=$configuration) --target $target_triple --manifest-path $repo_root/external-plugins/photo-plugin-tools/Cargo.toml --bin photo-plugin-tools"
    GPUI_SHADERS_DIR="$shaders_dir" cargo xwin build "${cargo_profile_args[@]}" --target "$target_triple" \
        --manifest-path "$repo_root/external-plugins/photo-plugin-tools/Cargo.toml" --target-dir "$target_root" --bin photo-plugin-tools \
        || die "cargo xwin build photo-plugin-tools 失败"
    tools_plugin_binary="$target_out/photo-plugin-tools.exe"
    [ -f "$tools_plugin_binary" ] || die "缺少 photo-plugin-tools 构建产物：$tools_plugin_binary"
    for spec in "${plugin_bin_specs[@]}"; do
        plugin_manifest="$repo_root/${spec%%:*}"
        plugin_bin="${spec##*:}"
        GPUI_SHADERS_DIR="$shaders_dir" cargo xwin build "${cargo_profile_args[@]}" --target "$target_triple" \
            --manifest-path "$plugin_manifest" --target-dir "$target_root" --bin "$plugin_bin" \
            || die "cargo xwin build $plugin_bin 失败"
        [ -f "$target_out/$plugin_bin.exe" ] || die "缺少 $plugin_bin 构建产物：$target_out/$plugin_bin.exe"
    done
fi

broker_binary="$target_out/photo-inference-broker.exe"
echo "==> cargo xwin build (profile=$configuration) --target $target_triple -p photo-inference-broker --bin photo-inference-broker"
cargo xwin build "${cargo_profile_args[@]}" --target "$target_triple" \
    -p photo-inference-broker --bin photo-inference-broker --manifest-path "$manifest" \
    || die "cargo xwin build photo-inference-broker 失败"
[ -f "$broker_binary" ] || die "缺少 photo-inference-broker 构建产物：$broker_binary"

# 4. 组装暂存目录（结构与 scripts/package.ps1 一致）
dist_dir="$root/dist"
stage_dir="$dist_dir/pitta"
zip_path="$dist_dir/pitta-$version-windows-x64.zip"

rm -rf "$stage_dir"
mkdir -p "$stage_dir/data/taxon"
[ "$no_plugins" -eq 0 ] && mkdir -p "$stage_dir/plugins"

cp -L "$exe" "$stage_dir/pitta.exe"
cp -L "$broker_binary" "$stage_dir/photo-inference-broker.exe"
# 收集运行时 DLL（主要是 DirectML.dll；使用 -L 解引用符号链接）
shopt -s nullglob
for dll in "$target_out"/*.dll; do
    cp -L "$dll" "$stage_dir/"
done
shopt -u nullglob

[ "$has_catalog_db" -eq 1 ] && cp -L "$catalog_db" "$stage_dir/data/bird_catalog.db"
[ -n "$cn_protection_jsonl" ] && cp -L "$cn_protection_jsonl" "$stage_dir/data/cn-protection.jsonl"
for meta_f in "${base_taxon_files[@]}"; do
    cp -L "$taxon_dir/$meta_f" "$stage_dir/data/taxon/$meta_f"
done

if [ "$no_plugins" -eq 0 ]; then
    ensure_pitta_pack
    stage_args=(
        stage
        --profile "$profile"
        --out "$stage_dir/plugins"
        --vision-plugin-binary "$vision_plugin_binary"
        --tools-plugin-binary "$tools_plugin_binary"
        --plugin-binaries-dir "$target_out"
    )
    if [ "$profile" != "core" ]; then
        stage_args+=(
            --models-dir "$models_dir"
            --taxon-dir "$taxon_dir"
        )
        [ -d "$external_plugins_dir" ] && stage_args+=(--external-plugins-dir "$external_plugins_dir")
        [ "$allow_missing_assets" -eq 1 ] && stage_args+=(--allow-missing)
    fi
    "$pitta_pack_bin" "${stage_args[@]}" || die "预装插件组装失败（profile=$profile）"
    if [ "$profile" != "core" ] && [ "$include_birdtrace" -eq 0 ] && [ -d "$stage_dir/plugins/pitta.classifier.birdtrace" ]; then
        rm -rf "$stage_dir/plugins/pitta.classifier.birdtrace"
    fi
fi

cp -L "$notice" "$stage_dir/NOTICE"
cp -L "$license" "$stage_dir/LICENSE"
cp -L "$agpl" "$stage_dir/LICENSE-AGPL-3.0.txt"
[ -f "$icon_png" ] && cp -L "$icon_png" "$stage_dir/icon.png"
[ -f "$icon_svg" ] && cp -L "$icon_svg" "$stage_dir/pitta.svg"

if [ -d "$exiftool_win_dir" ]; then
    mkdir -p "$stage_dir/exiftool"
    cp -rL "$exiftool_win_dir" "$stage_dir/exiftool/windows"
    [ -f "$root/local-lib/exiftool/VERSION.txt" ] && cp -L "$root/local-lib/exiftool/VERSION.txt" "$stage_dir/exiftool/"
fi

# 5. 打 zip（.onnx/.npy 已是高熵权重，使用 -n 直接存储跳过无意义压缩）
rm -f "$zip_path"
(
    cd "$dist_dir"
    zip -q -r -1 -n .onnx:.npy "$(basename "$zip_path")" "$(basename "$stage_dir")"
)

zip_size="$(du -h "$zip_path" | awk '{print $1}')"
sha_path="${zip_path}.sha256"
rm -f "$sha_path"
zip_sha="$(write_sha256 "$zip_path")"
echo ""
echo "==> 完成：$zip_path（$zip_size）"
echo "==> SHA256：$zip_sha（$sha_path）"
