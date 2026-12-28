#!/usr/bin/env bash
# nsh 迁移验证：框架无关 crate 测试、nsh 应用与设计套件的 check 与 test、界面规范静态检查。
#
# 用法：
#   scripts/verify-nsh.sh
#
# 环境：
#   nsh           0.11.0，在 PATH 上（~/.local/bin）
#   pkg-config    能解析 gtk4；本机先 source ~/local/nsh-deps/setup-env.sh
#   CARGO_TARGET_DIR  可选；缺省用 desktop/target

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

if ! command -v nsh >/dev/null 2>&1; then
  if [ -x "$HOME/.local/bin/nsh" ]; then
    export PATH="$HOME/.local/bin:$PATH"
  else
    echo "错误：PATH 上没有 nsh。安装：curl -fsSL https://nsh.dev/install.sh | sh" >&2
    exit 1
  fi
fi

echo "== nsh 版本 =="
nsh --version

echo "== cargo test：pitta-* 框架无关 crate =="
cargo test -p pitta-model -p pitta-theme -p pitta-imaging -p pitta-state -p pitta-tasks -p pitta-gpu

echo "== cargo check：photo-ui 仍可编译 =="
cargo check -p photo-ui

echo "== nsh check 与 test：应用（desktop/nsh）=="
( cd nsh && nsh check && nsh test )

echo "== nsh check 与 test：设计套件（desktop/nsh-kit）=="
( cd nsh-kit && nsh check && nsh test )

# 界面规范静态检查：只看 TSX 与 TS 源码，排除测试文件（测试里会出现断言用的色值）。
sources=("nsh/App.tsx" "nsh/src" "nsh-kit/App.tsx" "nsh-kit/src")
failed=0

echo "== 静态检查：界面文案不用中点分隔符 =="
if hits="$(grep -rn '·' "${sources[@]}" --include='*.tsx' --include='*.ts' 2>/dev/null | grep -v '\.test\.' || true)"; [ -n "$hits" ]; then
  echo "$hits"
  echo "错误：界面文案出现中点分隔符" >&2
  failed=1
fi

echo "== 静态检查：颜色只用主题 token =="
if hits="$(grep -rnE '#[0-9a-fA-F]{6}([0-9a-fA-F]{2})?\b' "${sources[@]}" --include='*.tsx' --include='*.ts' 2>/dev/null | grep -v '\.test\.' || true)"; [ -n "$hits" ]; then
  echo "$hits"
  echo "错误：源码出现硬编码颜色，改为 token()" >&2
  failed=1
fi

echo "== 静态检查：字号只允许 14、13、12 =="
while IFS= read -r line; do
  [ -z "$line" ] && continue
  size="${line##*: }"
  case "$size" in
    12|13|14) ;;
    *) echo "$line"; echo "错误：字号 $size 不在 14、13、12 之内" >&2; failed=1 ;;
  esac
done < <(grep -rhoE 'fontSize: *[0-9]+' "${sources[@]}" --include='*.tsx' --include='*.ts' 2>/dev/null | sed -E 's/.*: *//' | sort -u | sed 's/^/size: /')

echo "== 静态检查：边框宽度只允许 0.5 或 0 =="
while IFS= read -r line; do
  [ -z "$line" ] && continue
  width="${line##*: }"
  case "$width" in
    0|0.5) ;;
    *) echo "$line"; echo "错误：边框宽度 $width 不是 0.5px" >&2; failed=1 ;;
  esac
done < <(grep -rhoE 'border[A-Za-z]*Width: *[0-9.]+' "${sources[@]}" --include='*.tsx' --include='*.ts' 2>/dev/null | sort -u | sed 's/^/width: /')

if [ "$failed" -ne 0 ]; then
  echo "静态检查未通过" >&2
  exit 1
fi

echo "== 全部检查通过 =="
