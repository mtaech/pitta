#!/usr/bin/env bash
# macOS release packaging script (GPUI / photo-ui -> Pitta.app + .dmg / .tar.gz + SHA256)
#
# Usage:
#   scripts/package-macos.sh [options]
#
# Options:
#   -c, --configuration <profile>      Cargo profile, default release
#   -v, --version <version>            Override version; defaults to desktop/Cargo.toml [workspace.package].version
#   -a, --arch <arm64|x64|universal>   Target architecture (default: host arch on macOS, arm64 otherwise)
#   -f, --format <dmg|tar|all>         Output format (default: dmg on macOS if hdiutil present, else tar)
#   -p, --profile <core|bird|full>     Distribution profile: core (0 AI models), bird (default), full (all models)
#       --include-birdtrace            Include pitta.classifier.birdtrace (default in bird/full)
#       --no-birdtrace                 Exclude pitta.classifier.birdtrace (CC BY-NC 4.0)
#       --no-plugins                   Do not build, stage, or bundle any external plugins (host-only bundle)
#       --bundle-only                  Assemble dist/Pitta.app only (skip .dmg / .tar.gz)
#       --allow-missing-assets         Warn instead of failing when gitignored weights/catalog/taxon are absent
#       --verify-only                  Validate toolchain, targets, version, and assets without building/copying
#   -h, --help                         Show this help
#
# Environment variables:
#   MACOS_SIGN_IDENTITY                Optional Developer ID Application identity for codesign (default: ad-hoc "-" on macOS)
#   MACOS_MIN_VERSION                  Minimum macOS deployment target (default: 12.0)
#
# Outputs:
#   dist/Pitta.app
#   dist/pitta-<version>-macos-<arch>.dmg (+ .sha256)
#   dist/pitta-<version>-macos-<arch>.tar.gz (+ .sha256)

set -euo pipefail

die() { echo "Error: $*" >&2; exit 1; }
warn() { echo "Warning: $*" >&2; }

usage() {
    cat <<'EOF'
Usage: scripts/package-macos.sh [options]
  -c, --configuration <profile>      Cargo profile, default release
  -v, --version <version>            Override version (default: desktop/Cargo.toml workspace.version)
  -a, --arch <arm64|x64|universal>   Target arch: arm64 | x64 | universal (default: host arch)
  -f, --format <dmg|tar|all>         Archive format: dmg | tar | all (default: dmg on macOS, tar otherwise)
  -p, --profile <core|bird|full>     Distribution profile: core | bird (default) | full
      --include-birdtrace            Include pitta.classifier.birdtrace (default in bird/full)
      --no-birdtrace                 Skip pitta.classifier.birdtrace (CC BY-NC 4.0)
      --no-plugins                   Do not build, stage, or bundle any external plugins (host-only bundle)
      --bundle-only                  Assemble dist/Pitta.app only
      --allow-missing-assets         Warn instead of failing when gitignored weights/catalog/taxon are absent
      --verify-only                  Validate tools, version, and assets without building or packaging
  -h, --help                         Show this help

Environment variables:
  MACOS_SIGN_IDENTITY                Optional codesign identity (default: ad-hoc "-" on macOS)
  MACOS_MIN_VERSION                  LSMinimumSystemVersion / MACOSX_DEPLOYMENT_TARGET (default: 12.0)
EOF
}

host_os="$(uname -s)"
host_machine="$(uname -m)"

default_arch() {
    case "$host_machine" in
        arm64|aarch64) echo "arm64" ;;
        x86_64|amd64)  echo "x64" ;;
        *)             echo "arm64" ;;
    esac
}

configuration="release"
version=""
arch="$(default_arch)"
format=""
profile="bird"
include_birdtrace=1
no_plugins=0
bundle_only=0
allow_missing_assets=0
verify_only=0

while [ $# -gt 0 ]; do
    case "$1" in
        -c|--configuration)      configuration="${2:?missing value for --configuration}"; shift 2 ;;
        -v|--version)            version="${2:?missing value for --version}"; shift 2 ;;
        -a|--arch)               arch="${2:?missing value for --arch}"; shift 2 ;;
        -f|--format)             format="${2:?missing value for --format}"; shift 2 ;;
        -p|--profile)            profile="${2:?missing value for --profile}"; shift 2 ;;
        --include-birdtrace)     include_birdtrace=1; shift ;;
        --no-birdtrace|--exclude-birdtrace) include_birdtrace=0; shift ;;
        --no-plugins)            no_plugins=1; shift ;;
        --bundle-only)           bundle_only=1; shift ;;
        --allow-missing-assets)  allow_missing_assets=1; shift ;;
        --verify-only)           verify_only=1; shift ;;
        -h|--help)               usage; exit 0 ;;
        *)                       echo "Unknown argument: $1" >&2; usage; exit 2 ;;
    esac
done

case "$profile" in
    core|bird|full) ;;
    *) die "Unsupported --profile: $profile (expected: core | bird | full)" ;;
esac

case "$arch" in
    arm64|x64|universal) ;;
    *) die "Unsupported --arch: $arch (expected: arm64 | x64 | universal)" ;;
esac

if [ -z "$format" ]; then
    if [ "$host_os" = "Darwin" ] && command -v hdiutil >/dev/null 2>&1; then
        format="dmg"
    else
        format="tar"
    fi
fi

case "$format" in
    dmg|tar|all) ;;
    *) die "Unsupported --format: $format (expected: dmg | tar | all)" ;;
esac

need_dmg=0
need_tar=0
case "$format" in
    dmg) need_dmg=1 ;;
    tar) need_tar=1 ;;
    all) need_dmg=1; need_tar=1 ;;
esac

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd -- "$script_dir/.." && pwd)"
repo_root="$(cd -- "$root/.." && pwd)"
pitta_pack_dir="$repo_root/tools/pitta-pack"
pitta_pack_bin="${PITTA_PACK_BIN:-$root/target/pitta-pack}"
templates_dir="$repo_root/external-plugins"
manifest="$root/Cargo.toml"

ensure_pitta_pack() {
    if [ -n "${PITTA_PACK_BIN:-}" ] && [ -x "$PITTA_PACK_BIN" ]; then
        pitta_pack_bin="$PITTA_PACK_BIN"
        return 0
    fi
    command -v go >/dev/null 2>&1 || die "go is required to build $pitta_pack_dir (or set PITTA_PACK_BIN)"
    [ -d "$pitta_pack_dir" ] || die "Missing plugin packager source: $pitta_pack_dir"
    mkdir -p "$(dirname "$pitta_pack_bin")"
    (cd "$pitta_pack_dir" && go build -o "$pitta_pack_bin" .) || die "Failed to build pitta-pack"
}

app_name="Pitta"
bundle_id="io.github.mtaech.pitta"
exe_name="pitta"
broker_bin_name="photo-inference-broker"
min_macos_version="${MACOS_MIN_VERSION:-12.0}"

# Resolve version from desktop/Cargo.toml [workspace.package].version
if [ -z "$version" ]; then
    version=$(awk '
        /^\[workspace\.package\]/ { inws = 1; next }
        /^\[/                     { inws = 0 }
        inws && $0 ~ /^version[[:space:]]*=/ {
            sub(/^version[[:space:]]*=[[:space:]]*"/, ""); sub(/".*$/, ""); print; exit
        }
    ' "$manifest")
    [ -n "$version" ] || die "Failed to parse [workspace.package].version from $manifest; specify --version"
fi

# Prerequisites
command -v cargo >/dev/null 2>&1 || die "Missing required command: cargo"

target_root=$(cargo metadata --format-version 1 --no-deps --manifest-path "$manifest" \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])' 2>/dev/null \
    || cargo metadata --format-version 1 --no-deps --manifest-path "$manifest" \
    | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
[ -n "$target_root" ] || die "Failed to resolve cargo target_directory"

target_profile="$configuration"
[ "$configuration" = "dev" ] && target_profile="debug"
universal_dir="$target_root/universal/$target_profile"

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

dist_dir="$root/dist"
app_bundle="$dist_dir/${app_name}.app"
dmg_name="pitta-${version}-macos-${arch}.dmg"
tar_name="pitta-${version}-macos-${arch}.tar.gz"
dmg_path="$dist_dir/$dmg_name"
tar_path="$dist_dir/$tar_name"

# Map --arch to Rust target triples
target_triples=()
case "$arch" in
    arm64)     target_triples=("aarch64-apple-darwin") ;;
    x64)       target_triples=("x86_64-apple-darwin") ;;
    universal) target_triples=("aarch64-apple-darwin" "x86_64-apple-darwin") ;;
esac

fail_or_warn_asset() {
    if [ "$allow_missing_assets" -eq 1 ]; then
        warn "$*"
    else
        die "$*"
    fi
}

write_sha256() {
    local file="$1"
    local sha_file="${file}.sha256"
    local dir base hash
    dir="$(dirname "$file")"
    base="$(basename "$file")"
    if command -v shasum >/dev/null 2>&1; then
        hash="$(cd "$dir" && shasum -a 256 "$base" | awk '{print $1}')"
    elif command -v sha256sum >/dev/null 2>&1; then
        hash="$(cd "$dir" && sha256sum "$base" | awk '{print $1}')"
    else
        die "Missing checksum tool: neither shasum nor sha256sum found"
    fi
    printf '%s  %s\n' "$hash" "$base" > "$sha_file"
    echo "$hash"
}

# Sign one Mach-O executable. Never pass --deep here: plugin binaries are
# signed individually before pitta-pack computes their [[files]] hashes.
sign_macos_binary() {
    local path="$1"
    if [ -n "${MACOS_SIGN_IDENTITY:-}" ]; then
        codesign --force --options runtime --timestamp --sign "$MACOS_SIGN_IDENTITY" "$path"
    else
        codesign --force --sign - "$path"
    fi
}

# Asset discovery (desktop/models -> fallback to monorepo ../models)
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
icon_png="$root/icon.png"
icon_svg="$root/assets/pitta.svg"
notice="$root/NOTICE"
license="$root/LICENSE"
agpl="$root/LICENSE-AGPL-3.0.txt"

# Always-required repository files
for req in "$notice" "$license" "$agpl"; do
    [ -e "$req" ] || die "Missing required repository asset: $req"
done

if [ -n "${PITTA_PLUGINS_DIR:-}" ]; then
    external_plugins_dir="$PITTA_PLUGINS_DIR"
elif [ "$host_os" = "Darwin" ]; then
    external_plugins_dir="$HOME/Library/Application Support/pitta/plugins"
else
    external_plugins_dir="${XDG_DATA_HOME:-$HOME/.local/share}/pitta/plugins"
fi

if [ "$no_plugins" -eq 0 ] && [ "$profile" != "core" ] && [ ! -d "$models_dir" ] && [ ! -d "$external_plugins_dir" ]; then
    fail_or_warn_asset "Missing models/external plugins directory: $models_dir / $external_plugins_dir (--profile $profile requires model weights)"
fi

has_catalog_db=0
if [ -f "$catalog_db" ]; then
    has_catalog_db=1
else
    fail_or_warn_asset "Missing catalog database: $catalog_db"
fi

has_taxon_dir=0
base_taxon_files=()
if [ -d "$taxon_dir" ]; then
    has_taxon_dir=1
    if [ ! -f "$taxon_dir/zh_names.json" ]; then
        fail_or_warn_asset "data/taxon/ missing required base metadata: zh_names.json"
    fi
    for meta_f in zh_names.json bird_regions.json bird_countries.json taxonomy.json; do
        [ -f "$taxon_dir/$meta_f" ] && base_taxon_files+=("$meta_f")
    done
else
    fail_or_warn_asset "Missing taxon pack directory: $taxon_dir"
fi

bird_det_ext_dir="$external_plugins_dir/pitta.detector.bird"
general_det_ext_dir="$external_plugins_dir/pitta.detector.general"
bioclip_ext_dir="$external_plugins_dir/pitta.classifier.bioclip25"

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
        echo "==> [profile=$profile] Bird detector plugin: pitta.detector.bird (bird_det.onnx + class_map.json) ready"
    else
        fail_or_warn_asset "[profile=$profile] Missing pitta.detector.bird assets (checked $bird_det_ext_dir and models/bird_det.onnx + $templates_dir)"
    fi
    if [ "$include_birdtrace" -eq 1 ]; then
        if [ -f "$models_dir/birdtrace.onnx" ] && [ -f "$taxon_dir/birdtrace_map.json" ]; then
            has_birdtrace=1
            echo "==> [profile=$profile] BirdTrace plugin: pitta.classifier.birdtrace ready (CC BY-NC 4.0)"
        else
            fail_or_warn_asset "[profile=$profile] Missing BirdTrace assets (models/birdtrace.onnx or data/taxon/birdtrace_map.json)"
        fi
    else
        echo "==> [profile=$profile] BirdTrace plugin skipped via --no-birdtrace"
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
        echo "==> [profile=full] General detector plugin: pitta.detector.general (org_det.onnx + class_map.json) ready"
    else
        fail_or_warn_asset "[profile=full] Missing pitta.detector.general assets (checked $general_det_ext_dir and models/org_det.onnx + $templates_dir)"
    fi
    bioclip_missing=""
    bioclip_ver=""
    if [ ! -f "$bioclip_ext_dir/bioclip25h_visual_int8.onnx" ] && [ ! -f "$models_dir/bioclip25h_visual_int8.onnx" ]; then
        bioclip_missing="bioclip25h_visual_int8.onnx"
    fi
    for tf in "txt_emb_bioclip-2.5.npy" "txt_emb_bioclip-2.5.json" "VERSION"; do
        if [ -f "$bioclip_ext_dir/$tf" ]; then
            [ "$tf" = "VERSION" ] && bioclip_ver="$bioclip_ext_dir/$tf"
        elif [ -f "$taxon_dir/$tf" ]; then
            [ "$tf" = "VERSION" ] && bioclip_ver="$taxon_dir/$tf"
        else
            bioclip_missing="$bioclip_missing $tf"
        fi
    done
    if [ -n "$bioclip_missing" ]; then
        fail_or_warn_asset "[profile=full] Missing pitta.classifier.bioclip25 assets:$bioclip_missing (checked $bioclip_ext_dir and host models/data/taxon)"
    else
        has_bioclip=1
        echo "==> [profile=full] BioCLIP 2.5 plugin: pitta.classifier.bioclip25 ready"
        if command -v python3 >/dev/null 2>&1; then
            python3 - "$bioclip_ver" <<'PYEOF' || die "Invalid pitta.classifier.bioclip25 VERSION"
import json, sys
with open(sys.argv[1], encoding="utf-8") as fp:
    d = json.load(fp)
missing = [k for k in ("schema", "dim", "labels") if d.get(k) is None]
if missing:
    sys.exit("VERSION missing fields: " + ", ".join(missing))
print(f"==> Taxon pack: schema {d['schema']} / dim {d['dim']} / labels {d['labels']}")
PYEOF
        fi
    fi
fi

if [ "$no_plugins" -eq 1 ]; then
    echo "==> --no-plugins: skipping external plugin builds and staging"
elif [ "$profile" = "core" ]; then
    echo "==> [profile=core] Lightweight core bundle: 0 AI weights, preinstalled business plugins"
fi

# ExifTool: prefer macos/, fall back to pure-Perl linux/ (Phil Harvey's Perl tarball is identical for Linux/macOS)
exiftool_src=""
exiftool_subdir=""
if [ -d "$root/local-lib/exiftool/macos" ]; then
    exiftool_src="$root/local-lib/exiftool/macos"
    exiftool_subdir="macos"
elif [ -d "$root/local-lib/exiftool/linux" ]; then
    exiftool_src="$root/local-lib/exiftool/linux"
    exiftool_subdir="linux"
fi

# Check macOS toolchain helpers
check_macos_tools() {
    echo "==> macOS toolchain check (host=$host_os/$host_machine, target_arch=$arch):"
    local cmd
    for cmd in cargo rustup lipo codesign sips iconutil hdiutil shasum; do
        if command -v "$cmd" >/dev/null 2>&1; then
            printf "    %-14s: %s\n" "$cmd" "$(command -v "$cmd")"
        else
            printf "    %-14s: not installed\n" "$cmd"
        fi
    done
    if command -v rustup >/dev/null 2>&1; then
        local installed_targets
        installed_targets="$(rustup target list --installed 2>/dev/null || true)"
        local triple
        for triple in "${target_triples[@]}"; do
            if printf '%s\n' "$installed_targets" | grep -qx "$triple"; then
                printf "    target %-22s: installed\n" "$triple"
            else
                printf "    target %-22s: NOT installed (run: rustup target add %s)\n" "$triple" "$triple"
            fi
        done
    fi
}

# --verify-only: validate & print planned bundle layout, then exit
if [ "$verify_only" -eq 1 ]; then
    echo ""
    echo "==> --verify-only: version=$version, arch=$arch, profile=$profile, no_plugins=$no_plugins, format=$format, config=$configuration"
    check_macos_tools
    if [ "$arch" = "universal" ]; then
        planned_bin_dir="$universal_dir"
    else
        planned_bin_dir="$target_root/${target_triples[0]}/$target_profile"
    fi
    echo ""
    echo "==> Planned bundle layout (${app_name}.app):"
    echo "    Contents/Info.plist (CFBundleIdentifier=${bundle_id}, JPEG/PNG/TIFF/WebP/HEIF/RAW associations)"
    echo "    Contents/PkgInfo"
    echo "    Contents/MacOS/${exe_name} (targets: ${target_triples[*]})"
    [ -f "$planned_bin_dir/$exe_name" ] || echo "    (note: $planned_bin_dir/$exe_name not built yet; allowed under --verify-only)"
    echo "    Contents/MacOS/${broker_bin_name} (cargo build -p photo-inference-broker --bin photo-inference-broker; shared ONNX Runtime service)"
    [ -f "$planned_bin_dir/$broker_bin_name" ] || echo "    (note: $planned_bin_dir/$broker_bin_name not built yet; allowed under --verify-only)"
    echo "    Contents/Resources/AppIcon.icns (from icon.png via sips + iconutil on macOS)"
    [ "$has_catalog_db" -eq 1 ] && echo "    Contents/Resources/data/bird_catalog.db"
    [ -n "$cn_protection_jsonl" ] && echo "    Contents/Resources/data/cn-protection.jsonl"
    for meta_f in "${base_taxon_files[@]}"; do
        echo "    Contents/Resources/data/taxon/$meta_f"
    done
    if [ "$no_plugins" -eq 1 ]; then
        echo "    (--no-plugins: skipping preinstalled plugins and plugin binaries)"
    else
        echo "    Contents/Resources/plugins/ (profile=$profile)"
        echo "    Contents/Resources/plugins/<bird-pose-tagger|model plugins>/bin/photo-plugin-vision"
        echo "    Contents/Resources/plugins/<business plugins>/bin/{photo-plugin-tools,photo-plugin-xmp,photo-plugin-records,photo-plugin-studio,photo-plugin-archive,photo-plugin-footprint,photo-plugin-birdreport,photo-plugin-ebird,photo-plugin-atlas,photo-plugin-recognition-workbench}"
        for check_bin in photo-plugin-vision photo-plugin-tools; do
            [ -f "$planned_bin_dir/$check_bin" ] || echo "    (note: $planned_bin_dir/$check_bin not built yet; allowed under --verify-only)"
        done
        for spec in "${plugin_bin_specs[@]}"; do
            plugin_bin="${spec##*:}"
            [ -f "$planned_bin_dir/$plugin_bin" ] || echo "    (note: $planned_bin_dir/$plugin_bin not built yet; allowed under --verify-only)"
        done
        [ "$has_bird_det" -eq 1 ] && echo "    Contents/Resources/plugins/pitta.detector.bird/{plugin.toml,bird_det.onnx,class_map.json,bin/photo-plugin-vision}"
        [ "$has_birdtrace" -eq 1 ] && echo "    Contents/Resources/plugins/pitta.classifier.birdtrace/{plugin.toml,birdtrace.onnx,birdtrace_map.json,bin/photo-plugin-vision}"
        [ "$has_org_det" -eq 1 ] && echo "    Contents/Resources/plugins/pitta.detector.general/{plugin.toml,org_det.onnx,class_map.json,bin/photo-plugin-vision}"
        [ "$has_bioclip" -eq 1 ] && echo "    Contents/Resources/plugins/pitta.classifier.bioclip25/{plugin.toml,bioclip25h_visual_int8.onnx,txt_emb_bioclip-2.5.npy,txt_emb_bioclip-2.5.json,VERSION,bin/photo-plugin-vision}"
    fi
    if [ -n "$exiftool_src" ]; then
        echo "    Contents/Resources/exiftool/${exiftool_subdir}/ (system /usr/bin/perl)"
    else
        echo "    (no bundled exiftool: runtime probes PATH and Homebrew /opt/homebrew/bin/exiftool, /usr/local/bin/exiftool)"
    fi
    echo "    Contents/Resources/{NOTICE,LICENSE,LICENSE-AGPL-3.0.txt}"
    echo ""
    echo "==> Planned outputs:"
    echo "    $app_bundle/"
    if [ "$bundle_only" -eq 0 ]; then
        [ "$need_dmg" -eq 1 ] && echo "    $dmg_path (+ .sha256)"
        [ "$need_tar" -eq 1 ] && echo "    $tar_path (+ .sha256)"
    fi
    echo ""
    echo "==> --verify-only complete (no build, copy, or archive performed)"
    exit 0
fi

# Non-verify packaging must run on macOS
if [ "$host_os" != "Darwin" ]; then
    die "macOS app/dmg packaging must run on macOS (current host: $host_os). Use --verify-only to validate assets on Linux."
fi

export MACOSX_DEPLOYMENT_TARGET="$min_macos_version"

# 1. Build Rust binary for selected architecture(s)
profile_flag_args=()
if [ "$configuration" = "release" ]; then
    profile_flag_args+=(--release)
elif [ "$configuration" != "debug" ] && [ "$configuration" != "dev" ]; then
    profile_flag_args+=(--profile "$configuration")
fi
build_args=(-p photo-ui --manifest-path "$manifest" "${profile_flag_args[@]}")
vision_build_args=(--manifest-path "$repo_root/external-plugins/photo-plugin-vision/Cargo.toml" --target-dir "$target_root" --bin photo-plugin-vision "${profile_flag_args[@]}")
tools_build_args=(--manifest-path "$repo_root/external-plugins/photo-plugin-tools/Cargo.toml" --target-dir "$target_root" --bin photo-plugin-tools "${profile_flag_args[@]}")
broker_build_args=(-p photo-inference-broker --bin photo-inference-broker --manifest-path "$manifest" "${profile_flag_args[@]}")

built_bins=()
vision_built_bins=()
tools_built_bins=()
broker_built_bins=()
for triple in "${target_triples[@]}"; do
    echo "==> cargo build ${build_args[*]} --target $triple"
    cargo build "${build_args[@]}" --target "$triple" || die "cargo build failed for $triple"
    bin_path="$target_root/$triple/$target_profile/$exe_name"
    [ -f "$bin_path" ] || die "Missing built binary: $bin_path"
    built_bins+=("$bin_path")
    if [ "$no_plugins" -eq 0 ]; then
        echo "==> cargo build ${vision_build_args[*]} --target $triple"
        cargo build "${vision_build_args[@]}" --target "$triple" || die "cargo build photo-plugin-vision failed for $triple"
        vision_bin_path="$target_root/$triple/$target_profile/photo-plugin-vision"
        [ -f "$vision_bin_path" ] || die "Missing built vision plugin binary: $vision_bin_path"
        vision_built_bins+=("$vision_bin_path")
        echo "==> cargo build ${tools_build_args[*]} --target $triple"
        cargo build "${tools_build_args[@]}" --target "$triple" || die "cargo build photo-plugin-tools failed for $triple"
        tools_bin_path="$target_root/$triple/$target_profile/photo-plugin-tools"
        [ -f "$tools_bin_path" ] || die "Missing built tools plugin binary: $tools_bin_path"
        tools_built_bins+=("$tools_bin_path")
    fi
    echo "==> cargo build ${broker_build_args[*]} --target $triple"
    cargo build "${broker_build_args[@]}" --target "$triple" || die "cargo build photo-inference-broker failed for $triple"
    broker_bin_path="$target_root/$triple/$target_profile/$broker_bin_name"
    [ -f "$broker_bin_path" ] || die "Missing built inference broker binary: $broker_bin_path"
    broker_built_bins+=("$broker_bin_path")
done

if [ "$arch" = "universal" ]; then
    command -v lipo >/dev/null 2>&1 || die "lipo is required for --arch universal"
    mkdir -p "$universal_dir"
fi

vision_plugin_binary=""
tools_plugin_binary=""
plugin_binaries_dir=""
biz_plugin_binaries=()
if [ "$no_plugins" -eq 0 ]; then
    # Universal binaries MUST keep their final basename before codesign so the embedded
    # Mach-O code signing identifier matches the shipped executable name.
    if [ "$arch" = "universal" ]; then
        vision_plugin_binary="$universal_dir/photo-plugin-vision"
        lipo -create "${vision_built_bins[@]}" -output "$vision_plugin_binary" || die "lipo failed for photo-plugin-vision"
        chmod 755 "$vision_plugin_binary"
        tools_plugin_binary="$universal_dir/photo-plugin-tools"
        lipo -create "${tools_built_bins[@]}" -output "$tools_plugin_binary" || die "lipo failed for photo-plugin-tools"
        chmod 755 "$tools_plugin_binary"
        plugin_binaries_dir="$universal_dir"
    else
        vision_plugin_binary="${vision_built_bins[0]}"
        tools_plugin_binary="${tools_built_bins[0]}"
        plugin_binaries_dir="$target_root/${target_triples[0]}/$target_profile"
    fi
    [ -f "$vision_plugin_binary" ] || die "Missing vision plugin binary: $vision_plugin_binary"
    [ -f "$tools_plugin_binary" ] || die "Missing tools plugin binary: $tools_plugin_binary"

    for spec in "${plugin_bin_specs[@]}"; do
        plugin_manifest="$repo_root/${spec%%:*}"
        plugin_bin="${spec##*:}"
        plugin_built_bins=()
        for triple in "${target_triples[@]}"; do
            cargo build --manifest-path "$plugin_manifest" --target-dir "$target_root" --bin "$plugin_bin" "${profile_flag_args[@]}" --target "$triple" \
                || die "cargo build $plugin_bin failed for $triple"
            plugin_bin_path="$target_root/$triple/$target_profile/$plugin_bin"
            [ -f "$plugin_bin_path" ] || die "Missing built plugin binary: $plugin_bin_path"
            plugin_built_bins+=("$plugin_bin_path")
        done
        if [ "$arch" = "universal" ]; then
            lipo -create "${plugin_built_bins[@]}" -output "$universal_dir/$plugin_bin" || die "lipo failed for $plugin_bin"
            chmod 755 "$universal_dir/$plugin_bin"
        fi
        plugin_final_path="$plugin_binaries_dir/$plugin_bin"
        [ -f "$plugin_final_path" ] || die "Missing built plugin binary: $plugin_final_path"
        biz_plugin_binaries+=("$plugin_final_path")
    done
fi

broker_binary=""
if [ "$arch" = "universal" ]; then
    broker_binary="$universal_dir/$broker_bin_name"
    lipo -create "${broker_built_bins[@]}" -output "$broker_binary" || die "lipo failed for photo-inference-broker"
    chmod 755 "$broker_binary"
else
    broker_binary="${broker_built_bins[0]}"
fi
[ -f "$broker_binary" ] || die "Missing inference broker binary: $broker_binary"

# Sign all 9 bundled plugin binaries BEFORE pitta-pack stages and hashes
# them. Signing afterwards would change their bytes and break [[files]] sha256.
if [ "$no_plugins" -eq 0 ] && command -v codesign >/dev/null 2>&1; then
    echo "==> Signing bundled plugin binaries"
    for plugin_bin_path in "$vision_plugin_binary" "$tools_plugin_binary" "${biz_plugin_binaries[@]}"; do
        sign_macos_binary "$plugin_bin_path"
    done
fi

# 2. Assemble Pitta.app bundle
echo "==> Assembling $app_bundle"
rm -rf "$app_bundle"
macos_dir="$app_bundle/Contents/MacOS"
resources_dir="$app_bundle/Contents/Resources"
mkdir -p "$macos_dir" "$resources_dir/data/taxon"
[ "$no_plugins" -eq 0 ] && mkdir -p "$resources_dir/plugins"

final_bin="$macos_dir/$exe_name"
if [ "$arch" = "universal" ]; then
    command -v lipo >/dev/null 2>&1 || die "lipo is required for --arch universal"
    echo "==> Creating universal binary via lipo"
    lipo -create "${built_bins[@]}" -output "$final_bin"
else
    cp -p "${built_bins[0]}" "$final_bin"
fi
chmod 755 "$final_bin"
cp -p "$broker_binary" "$macos_dir/$broker_bin_name"
chmod 755 "$macos_dir/$broker_bin_name"

# 2.1 Info.plist with JPEG/PNG/TIFF/WebP/HEIF/RAW document associations
cat > "$app_bundle/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>zh_CN</string>
    <key>CFBundleDisplayName</key>
    <string>${app_name}</string>
    <key>CFBundleExecutable</key>
    <string>${exe_name}</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundleIdentifier</key>
    <string>${bundle_id}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>${app_name}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${version}</string>
    <key>CFBundleVersion</key>
    <string>${version}</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.photography</string>
    <key>LSMinimumSystemVersion</key>
    <string>${min_macos_version}</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSSupportsAutomaticGraphicsSwitching</key>
    <true/>
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeName</key>
            <string>JPEG Image</string>
            <key>CFBundleTypeRole</key>
            <string>Viewer</string>
            <key>LSHandlerRank</key>
            <string>Alternate</string>
            <key>LSItemContentTypes</key>
            <array>
                <string>public.jpeg</string>
            </array>
            <key>CFBundleTypeExtensions</key>
            <array>
                <string>jpg</string>
                <string>jpeg</string>
            </array>
        </dict>
        <dict>
            <key>CFBundleTypeName</key>
            <string>Standard Image</string>
            <key>CFBundleTypeRole</key>
            <string>Viewer</string>
            <key>LSHandlerRank</key>
            <string>Alternate</string>
            <key>LSItemContentTypes</key>
            <array>
                <string>public.png</string>
                <string>public.tiff</string>
                <string>org.webmproject.webp</string>
                <string>public.heif</string>
                <string>public.heic</string>
                <string>com.microsoft.bmp</string>
                <string>com.compuserve.gif</string>
            </array>
            <key>CFBundleTypeExtensions</key>
            <array>
                <string>png</string>
                <string>tif</string>
                <string>tiff</string>
                <string>webp</string>
                <string>heif</string>
                <string>heic</string>
                <string>bmp</string>
                <string>gif</string>
            </array>
        </dict>
        <dict>
            <key>CFBundleTypeName</key>
            <string>Camera RAW Image</string>
            <key>CFBundleTypeRole</key>
            <string>Viewer</string>
            <key>LSHandlerRank</key>
            <string>Alternate</string>
            <key>LSItemContentTypes</key>
            <array>
                <string>public.camera-raw-image</string>
                <string>com.adobe.raw-image</string>
                <string>com.nikon.raw-image</string>
                <string>com.canon.cr2-raw-image</string>
                <string>com.canon.cr3-raw-image</string>
                <string>com.sony.arw-raw-image</string>
                <string>com.fuji.raw-image</string>
                <string>com.panasonic.rw2-raw-image</string>
                <string>com.olympus.raw-image</string>
            </array>
            <key>CFBundleTypeExtensions</key>
            <array>
                <string>dng</string>
                <string>nef</string>
                <string>nrw</string>
                <string>cr2</string>
                <string>cr3</string>
                <string>crw</string>
                <string>arw</string>
                <string>srf</string>
                <string>sr2</string>
                <string>raf</string>
                <string>rw2</string>
                <string>orf</string>
                <string>pef</string>
                <string>srw</string>
                <string>3fr</string>
                <string>fff</string>
                <string>iiq</string>
                <string>rwl</string>
                <string>x3f</string>
                <string>erf</string>
                <string>mef</string>
                <string>mrw</string>
                <string>dcr</string>
                <string>kdc</string>
            </array>
        </dict>
    </array>
</dict>
</plist>
EOF

printf 'APPL????' > "$app_bundle/Contents/PkgInfo"

# 2.2 Application icon (.icns generated from icon.png via sips + iconutil)
if [ -f "$icon_png" ]; then
    cp -p "$icon_png" "$resources_dir/icon.png"
    if command -v sips >/dev/null 2>&1 && command -v iconutil >/dev/null 2>&1; then
        echo "==> Generating AppIcon.icns from $icon_png"
        iconset_dir="$(mktemp -d)/AppIcon.iconset"
        mkdir -p "$iconset_dir"
        sips -z 16 16     "$icon_png" --out "$iconset_dir/icon_16x16.png"      >/dev/null
        sips -z 32 32     "$icon_png" --out "$iconset_dir/icon_16x16@2x.png"   >/dev/null
        sips -z 32 32     "$icon_png" --out "$iconset_dir/icon_32x32.png"      >/dev/null
        sips -z 64 64     "$icon_png" --out "$iconset_dir/icon_32x32@2x.png"   >/dev/null
        sips -z 128 128   "$icon_png" --out "$iconset_dir/icon_128x128.png"    >/dev/null
        sips -z 256 256   "$icon_png" --out "$iconset_dir/icon_128x128@2x.png" >/dev/null
        sips -z 256 256   "$icon_png" --out "$iconset_dir/icon_256x256.png"    >/dev/null
        sips -z 512 512   "$icon_png" --out "$iconset_dir/icon_256x256@2x.png" >/dev/null
        sips -z 512 512   "$icon_png" --out "$iconset_dir/icon_512x512.png"    >/dev/null
        sips -z 1024 1024 "$icon_png" --out "$iconset_dir/icon_512x512@2x.png" >/dev/null
        iconutil -c icns "$iconset_dir" -o "$resources_dir/AppIcon.icns"
        rm -rf "$(dirname "$iconset_dir")"
    else
        warn "sips/iconutil unavailable; skipping AppIcon.icns generation"
    fi
fi
[ -f "$icon_svg" ] && cp -p "$icon_svg" "$resources_dir/pitta.svg"

# 2.3 Read-only base data, preinstalled plugins, ExifTool, and legal notices
[ "$has_catalog_db" -eq 1 ] && cp -p "$catalog_db" "$resources_dir/data/bird_catalog.db"
[ -n "$cn_protection_jsonl" ] && cp -p "$cn_protection_jsonl" "$resources_dir/data/cn-protection.jsonl"
for meta_f in "${base_taxon_files[@]}"; do
    cp -p "$taxon_dir/$meta_f" "$resources_dir/data/taxon/$meta_f"
done

if [ "$no_plugins" -eq 0 ]; then
    ensure_pitta_pack
    stage_args=(
        stage
        --profile "$profile"
        --out "$resources_dir/plugins"
        --vision-plugin-binary "$vision_plugin_binary"
        --tools-plugin-binary "$tools_plugin_binary"
        --plugin-binaries-dir "$plugin_binaries_dir"
    )
    if [ "$profile" != "core" ]; then
        stage_args+=(
            --models-dir "$models_dir"
            --taxon-dir "$taxon_dir"
        )
        [ -d "$external_plugins_dir" ] && stage_args+=(--external-plugins-dir "$external_plugins_dir")
        [ "$allow_missing_assets" -eq 1 ] && stage_args+=(--allow-missing)
    fi
    "$pitta_pack_bin" "${stage_args[@]}" || die "Failed to stage preinstalled plugins (profile=$profile)"
    if [ "$profile" != "core" ] && [ "$include_birdtrace" -eq 0 ] && [ -d "$resources_dir/plugins/pitta.classifier.birdtrace" ]; then
        rm -rf "$resources_dir/plugins/pitta.classifier.birdtrace"
    fi
fi

if [ -n "$exiftool_src" ]; then
    mkdir -p "$resources_dir/exiftool"
    cp -a "$exiftool_src" "$resources_dir/exiftool/$exiftool_subdir"
    chmod +x "$resources_dir/exiftool/$exiftool_subdir/exiftool" 2>/dev/null || true
    [ -f "$root/local-lib/exiftool/VERSION.txt" ] && cp -p "$root/local-lib/exiftool/VERSION.txt" "$resources_dir/exiftool/"
fi

cp -p "$notice" "$resources_dir/NOTICE"
cp -p "$license" "$resources_dir/LICENSE"
cp -p "$agpl" "$resources_dir/LICENSE-AGPL-3.0.txt"

# 2.4 Validate Info.plist & code sign bundle (Developer ID or ad-hoc for Apple Silicon)
if command -v plutil >/dev/null 2>&1; then
    plutil -lint "$app_bundle/Contents/Info.plist" || die "Info.plist lint failed"
fi

if command -v codesign >/dev/null 2>&1; then
    echo "==> Signing main executable and inference broker"
    sign_macos_binary "$final_bin"
    sign_macos_binary "$macos_dir/$broker_bin_name"
    if [ -n "${MACOS_SIGN_IDENTITY:-}" ]; then
        echo "==> Signing $app_bundle with identity: $MACOS_SIGN_IDENTITY"
        codesign --force --options runtime --timestamp --sign "$MACOS_SIGN_IDENTITY" "$app_bundle"
    else
        echo "==> Ad-hoc signing $app_bundle (set MACOS_SIGN_IDENTITY for Developer ID distribution)"
        codesign --force --sign - "$app_bundle"
    fi
    codesign --verify --deep --strict "$app_bundle" || die "codesign verification failed"
fi

if [ "$bundle_only" -eq 1 ]; then
    bundle_size="$(du -sh "$app_bundle" | awk '{print $1}')"
    echo "==> --bundle-only complete: $app_bundle ($bundle_size)"
    exit 0
fi

# 3. Create .dmg via hdiutil (when requested)
if [ "$need_dmg" -eq 1 ]; then
    command -v hdiutil >/dev/null 2>&1 || die "hdiutil is required to build .dmg archives"
    echo "==> Creating $dmg_path"
    dmg_stage="$(mktemp -d)"
    trap 'rm -rf "$dmg_stage"' EXIT
    cp -a "$app_bundle" "$dmg_stage/"
    ln -s /Applications "$dmg_stage/Applications"
    rm -f "$dmg_path" "${dmg_path}.sha256"
    hdiutil create \
        -volname "${app_name} ${version}" \
        -srcfolder "$dmg_stage" \
        -ov \
        -format UDZO \
        "$dmg_path"
    rm -rf "$dmg_stage"
    trap - EXIT
    dmg_sha="$(write_sha256 "$dmg_path")"
    dmg_size="$(du -h "$dmg_path" | awk '{print $1}')"
    echo "==> [dmg] Done: $dmg_path ($dmg_size)"
    echo "==> [dmg] SHA256: $dmg_sha (${dmg_path}.sha256)"
fi

# 4. Create .tar.gz archive (when requested)
if [ "$need_tar" -eq 1 ]; then
    echo "==> Creating $tar_path"
    rm -f "$tar_path" "${tar_path}.sha256"
    COPYFILE_DISABLE=1 tar -czf "$tar_path" -C "$dist_dir" "${app_name}.app"
    tar_sha="$(write_sha256 "$tar_path")"
    tar_size="$(du -h "$tar_path" | awk '{print $1}')"
    echo "==> [tar] Done: $tar_path ($tar_size)"
    echo "==> [tar] SHA256: $tar_sha (${tar_path}.sha256)"
fi
