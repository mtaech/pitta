# 跨平台构建与发布打包指南（Linux / Windows / macOS）

本文档说明 `nest/desktop`（二进制名 `pitta`，应用名 `Pitta`）在 Linux、Windows 与 macOS 三个平台的构建前置条件、资产准备、ExifTool 捆绑、签名公证注意事项以及发布打包命令。

---

## 1. 前置条件

### 通用要求
- **Rust 工具链**：`stable`（≥ 1.85，见 [`desktop/rust-toolchain.toml`](../rust-toolchain.toml)，已原生支持 Rust 2024 edition；也兼容 `nightly`）。
- **RAW 解码**：纯 Rust [`flashraw`](https://crates.io/crates/flashraw) 静态编译，三端均无需安装 `libraw` 或 C++ 工具链。
- **ONNX Runtime**：`ort` 静态链接；Windows 上额外启用 DirectML GPU 加速（构建时自动将 `DirectML.dll` 拷贝至 `target/<profile>/`）。

### Linux（x86_64）
- 图形与窗口开发依赖（Ubuntu/Debian 示例）：
  ```bash
  sudo apt-get install -y \
    pkg-config libssl-dev libx11-dev libxcb1-dev \
    libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
    libvulkan-dev libfontconfig1-dev libfreetype6-dev perl
  ```
- AppImage 打包工具（仅 `--format appimage|all` 需要）：`patchelf`、`desktop-file-utils`、`appstream`、`imagemagick`（可选）与 `appimagetool`（放到 `~/.local/bin/appimagetool` 或通过 `APPIMAGETOOL=/path/to/appimagetool` 指定；无 FUSE 的容器/CI 环境设置 `APPIMAGE_EXTRACT_AND_RUN=1`）。
- 无头冒烟测试需要 `xvfb-run`。

### Windows（x64）
- **Visual Studio Build Tools**（Desktop development with C++ + Windows 10/11 SDK）与 `x86_64-pc-windows-msvc` Rust target。
- **PowerShell**：Windows PowerShell 5.1 或 PowerShell 7+ (`pwsh`)。
- **`rustc-wrapper` 说明**：仓库 [`desktop/.cargo/config.toml`](../.cargo/config.toml) 默认为本地 Linux 开发设置了 `rustc-wrapper = "scripts/nice-rustc.sh"`。在 Windows 原生终端直接跑 `cargo build` / `cargo test` 时，请通过 `--config` 参数覆盖该配置（Windows 上设空环境变量会被系统删除，无法覆盖 `config.toml`）：
  ```powershell
  cargo --config 'build.rustc-wrapper=""' test --workspace
  ```
  > `scripts/package-windows.ps1` 与 GitHub Actions 工作流已自动附加 `--config 'build.rustc-wrapper=""'`，无需手动设置。

### macOS（Apple Silicon `arm64` / Intel `x64` / Universal）
- **Xcode Command Line Tools**（`xcode-select --install`，提供 `clang`、`lipo`、`sips`、`iconutil`、`codesign`、`hdiutil`、`plutil`）。
- Rust targets：
  ```bash
  rustup target add aarch64-apple-darwin
  # 构建 x64 或 universal 二进制时额外添加：
  rustup target add x86_64-apple-darwin
  ```
- 最低部署版本默认 `MACOS_MIN_VERSION=12.0`（macOS Monterey）。

---

## 2. 运行时资产与目录布局

### 只读发布资产（随包分发）
以下大体积二进制资产不纳入 Git，打包前需就位（或在 CI 演练/骨架包中显式传 `--allow-missing-assets` / `-AllowMissingAssets`）：

| 资产路径 | 必需/可选 | 说明与许可 |
| --- | --- | --- |
| `models/manifest.json` | 必需（在 Git 中） | 模型版本与 SHA-256 清单（`desktop/models` 缺失时脚本自动回退读取仓库根 `../models`） |
| `models/org_det.onnx` | 必需 | 通用生物主体检测器（YOLOv8s-OIV7，**AGPL-3.0**） |
| `models/bioclip25h_visual_int8.onnx` | 必需 | 全物种零样本视觉编码器（BioCLIP 2.5 ViT-H/14 INT8，MIT） |
| `models/bird_det.onnx` | 可选 | 专职鸟类检测器（YOLO11s，**AGPL-3.0**） |
| `models/birdtrace.onnx` | 可选 | 专职鸟类精认（10,480 种，**CC BY-NC 4.0**，仅限非商业分发；传 `--no-birdtrace` / `-NoBirdTrace` 跳过） |
| `data/bird_catalog.db` | 必需 | 鸟类物种名录 SQLite 数据库 |
| `data/taxon/` | 必需 | `txt_emb_bioclip-2.5.npy`、`txt_emb_bioclip-2.5.json`、`zh_names.json`、`VERSION`（及可选 `birdtrace_map.json`、`bird_regions.json`、`bird_countries.json`） |
| `local-lib/exiftool/` | 强烈推荐 | 平台对应的 ExifTool 本地运行时（见第 3 节） |
| `icon.png` / `assets/pitta.svg` | 必需（在 Git 中） | 应用图标（macOS 自动派生 `AppIcon.icns`，Linux AppImage 派生多尺寸 `hicolor` PNG） |
| `NOTICE` / `LICENSE` / `LICENSE-AGPL-3.0.txt` | 必需（在 Git 中） | 第三方署名与许可全文（含 `org_det.onnx`/`bird_det.onnx` 的包整体遵循 AGPL-3.0） |

打包脚本还会构建并随包分发以下可执行文件：`pitta`（主程序，photo-ui）；`photo-plugin-vision`（放入进程插件的 `bin/photo-plugin-vision`，供 BioCLIP 2.5 / BirdTrace / SCUNet 进程模板使用）；`photo-inference-broker`（复制到主程序 `pitta` / `pitta.exe` 同级，宿主通过 `PITTA_INFERENCE_BROKER` 或可执行文件同级查找；AppImage 位于 `usr/bin/`，macOS 位于 `Contents/MacOS/`）。`--verify-only` / `-VerifyOnly` 下这些构建产物缺失只提示不失败。

在仓库根可校验本地模型权重哈希：
```bash
python3 scripts/sync_taxonomy_assets.py --verify-models
```

### 运行时读写分离（配置 / 缓存 / 只读包路径）

| 平台与形态 | 只读资产定位（`data_root()`） | 默认可写配置目录（`config_dir()`） | 默认缩略图缓存（`thumb_cache_dir()`） |
| --- | --- | --- | --- |
| **Linux tar.gz** | `<exe_dir>/` | `~/.config/pt/` | `~/.config/pt/thumbs/` |
| **Linux AppImage** | `$APPDIR/usr/share/pitta/` | `~/.config/pt/` | `~/.config/pt/thumbs/` |
| **Windows zip** | `<exe_dir>/` | `%APPDATA%\pt\` | `%LOCALAPPDATA%\pt\thumbs\` |
| **macOS `.app`** | `Pitta.app/Contents/Resources/` | `~/Library/Application Support/pt/` | `~/Library/Caches/pt/thumbs/` |
| **便携模式（任意平台）** | `<exe_dir>/` | `<exe_dir>/`（同级存在 `PT.toml` 时自动启用） | `<exe_dir>/thumbs/` |

> - 环境变量优先级：`PHOTO_CONFIG_DIR` > `XDG_CONFIG_HOME` > 便携模式（`PT.toml`）> 平台原生目录；缩略图缓存支持 `PHOTO_CACHE_DIR` 覆盖。
> - 平滑升级：Windows / macOS 若检测到旧版 `~/.config/pt/config.toml` 已存在且新原生目录尚无配置，将自动沿用旧目录，避免老用户丢失设置。

---

## 3. ExifTool 捆绑与解析顺序

详细升级步骤见 [`docs/exiftool-update.md`](exiftool-update.md)。推荐本地目录布局（均不入 Git）：

```text
desktop/local-lib/exiftool/
├── VERSION.txt           # 如 13.59
├── windows/              # 官方 exiftool-<ver>_64.zip 解压内容
│   ├── exiftool.exe      # 由 exiftool(-k).exe 复制/重命名（去除 -k 阻塞）
│   └── exiftool_files/   # perl.exe + exiftool.pl + lib/（Windows 首选调用路径）
├── linux/                # 官方 Image-ExifTool-<ver>.tar.gz 解压内容
│   ├── exiftool
│   └── lib/
└── macos/                # 可选；缺失时 macOS 打包脚本自动复用纯 Perl 的 linux/ 目录
    ├── exiftool
    └── lib/
```

运行时 `ExifToolProvider` 的跨平台查找优先级：
1. `PHOTO_EXIFTOOL` 环境变量（指向文件或目录）。
2. 随包内置目录：
   - 便携 / Windows：`<exe_dir>/exiftool/`（或 `<exe_dir>/exiftool.exe`）
   - Linux AppImage / FHS：`<prefix>/share/pitta/exiftool/`（兼容旧版 `share/ftpt/exiftool/`）
   - macOS `.app`：`Pitta.app/Contents/Resources/exiftool/`
3. 开发仓库回退：向上查找 `local-lib/exiftool/`。
4. 系统 `PATH`（Windows 匹配 `exiftool.exe` 等；Unix 匹配 `exiftool`）。
5. macOS Finder/Spotlight 无 shell `PATH` 时的标准安装位置兜底：`/opt/homebrew/bin/exiftool`（Apple Silicon Homebrew）、`/usr/local/bin/exiftool`（Intel Homebrew / 官方 `.pkg`）、`/opt/local/bin/exiftool`（MacPorts）。

> Windows 上调用 `ExifTool` 子进程时自动设置 `CREATE_NO_WINDOW`，不会闪现黑色控制台窗口；同时优先执行 `exiftool_files/perl.exe exiftool.pl`，彻底规避 `exiftool(-k).exe` 等待按回车的问题。

---

## 4. 各平台构建与打包命令

所有命令均在 `desktop/` 目录下执行。

### Linux（tar.gz + AppImage）
```bash
# 仅校验资产、版本与工具链（不构建）
scripts/package.sh --verify-only
scripts/package.sh --verify-only --appimage

# 打包便携 tar.gz → dist/pitta-<version>-linux-x64.tar.gz (+ .sha256)
scripts/package.sh

# 打包跨发行版 AppImage → dist/pitta-<version>-x86_64.AppImage (+ .sha256)
scripts/package.sh --appimage

# 同时产出 tar.gz 与 AppImage
scripts/package.sh --format all
```

### Windows（原生 PowerShell）
```powershell
# 仅校验版本与发布资产（Linux/macOS 上装有 pwsh 也可运行校验）
pwsh -File scripts/package-windows.ps1 -VerifyOnly

# 打包标准 Windows x64 zip → dist/pitta-<version>-windows-x64.zip (+ .sha256)
pwsh -File scripts/package-windows.ps1

# 打包便携版（内置起始 PT.toml，解压到 U 盘即可独立携带配置/日志/缓存）
pwsh -File scripts/package-windows.ps1 -Portable

# 排除非商业 BirdTrace 模型（CC BY-NC 4.0）
pwsh -File scripts/package-windows.ps1 -NoBirdTrace
```
> 注：如需在 Linux 宿主机交叉构建 Windows x64 包，可使用 `scripts/package-windows.sh`（需 `cargo-xwin`、`clang-cl`、`lld-link`、`vkd3d-compiler`）。

### macOS（`.app` Bundle + `.dmg` / `.tar.gz`）
```bash
# 仅校验目标架构、工具链与发布资产（Linux 上也可校验）
scripts/package-macos.sh --verify-only --arch arm64

# Apple Silicon (arm64) 打包 .dmg → dist/pitta-<version>-macos-arm64.dmg (+ .sha256)
scripts/package-macos.sh --arch arm64

# Intel (x64) 打包
scripts/package-macos.sh --arch x64

# Universal (arm64 + x64 合并胖二进制 via lipo) 并同时产出 .dmg 与 .tar.gz
scripts/package-macos.sh --arch universal --format all

# 仅组装 dist/Pitta.app（不封装 dmg/tar.gz）
scripts/package-macos.sh --arch arm64 --bundle-only
```

---

## 5. 代码签名与公证说明

### macOS（Developer ID 签名与 Apple Notarization）
1. **默认 ad-hoc 签名**：未设置 `MACOS_SIGN_IDENTITY` 时，`package-macos.sh` 在 macOS 上会对 `Pitta.app` 执行 `codesign --force --deep --sign -`，保证 Apple Silicon 原生可执行；但首次从互联网下载打开时 Gatekeeper 会拦截，用户需在「系统设置 → 隐私与安全性」放行或执行：
   ```bash
   xattr -dr com.apple.quarantine "/Applications/Pitta.app"
   ```
2. **正式分发（Hardened Runtime + 公证）**：
   ```bash
   export MACOS_SIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)"
   scripts/package-macos.sh --arch universal --format dmg

   # 提交 Apple 公证服务（需预先通过 xcrun notarytool store-credentials 配置 profile）
   xcrun notarytool submit dist/pitta-<version>-macos-universal.dmg \
     --keychain-profile "nest-notary" \
     --wait

   # 装订公证票据（离线校验通过 Gatekeeper）
   xcrun stapler staple dist/pitta-<version>-macos-universal.dmg
   ```
   - 如将 ExifTool 等脚本/动态库打进 `Contents/Resources/`，建议在打包前确保权限干净并校验 `codesign --verify --deep --strict "dist/Pitta.app"`。

### Windows（Authenticode 代码签名与 SmartScreen）
- 未签名构建在 Windows 首次运行时可能触发 Microsoft Defender SmartScreen 提示（「更多信息 → 仍要运行」）。
- 正式发布可使用 EV / OV 代码签名证书（或 Azure Trusted Signing）对 `dist/pitta/pitta.exe` 与打包前后的可执行文件执行 `signtool.exe` 签名：
  ```powershell
  signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 /a dist\pitta\pitta.exe
  ```
  完成后再重新压缩 zip 并更新 `.sha256` 校验和。

---

## 6. GitHub Actions 自动发布流水线

工作流位于 [`.github/workflows/desktop-release.yml`](../../.github/workflows/desktop-release.yml)：
- **触发条件**：
  - 推送 `desktop-v*` 标签（如 `git tag desktop-v0.1.4 && git push origin desktop-v0.1.4`），自动构建三端并发布 GitHub Release；
  - GitHub UI 手动触发 `workflow_dispatch`（可选覆盖版本号、`stable`/`nightly` 工具链、macOS 架构、`include_birdtrace` 与 `allow_missing_assets`）。
- **构建矩阵**：
  - `ubuntu-latest`：核心单测 + `xvfb-run` UI 单测 → `tar.gz` + `AppImage` + `.sha256`
  - `windows-latest`：核心单测 + `photo-ui` 编译检查 → `windows-x64.zip` + `.sha256`
  - `macos-14`：核心单测 + `photo-ui` 编译检查 → `Pitta.app` → `macos-<arch>.dmg` + `.tar.gz` + `.sha256`
- **校验和聚合**：最终 `release` Job 汇总并校验全平台 `SHA256SUMS.txt` 后统一附到 Release 资产中。
