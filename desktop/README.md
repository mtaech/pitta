# Pitta

一款面向生态与观鸟摄影、基于 **GPUI**（[gpui-kit](https://gpui-kit.com)）的桌面照片管理、极速选片（Culling）与物种识别应用。

![截图](screenshot.png)

## 功能

- **目录扫描** — 打开文件夹自动扫描 JPEG + RAW（单层/递归可配）
- **网格浏览** — 缩略图虚拟网格，堆叠分组（同画面多格式/连拍），RAW 内嵌预览快速加载
- **标记筛选** — 评分（1-5★）、颜色标签、旗标（Pick/Reject），多维筛选 + 排序
- **预览模式** — 全尺寸查看，滚轮缩放，拖拽平移，1:1 全分辨率
- **物种识别** — org_det + bird_det 双检测器融合 → BioCLIP 2 全物种零样本分类 + 可选 BirdTrace-FastViT-MA36-10K 专职鸟类精认 → 名录映射（单张/批量/群鸟多主体校核）
- **文件操作** — 删除（回收站/永久）、移动、复制、批量重命名（可撤销）
- **格式转换** — RAW 内嵌预览→JPEG、缩放导出、调整参数烘焙
- **信息面板** — EXIF 元数据（相机/镜头/拍摄参数）、全局物种统计
- **双主题** — 亮色 / 交易终端风格近黑暗色

## 截图

*(待补充)*

## 构建

### 前置条件

- Rust **stable** 频道（≥ 1.85，见 `rust-toolchain.toml`，已支持 edition 2024）
- Linux：运行 GPUI 需要 X11/Wayland（无头环境用 `xvfb-run`）；RAW 解码由纯 Rust `flashraw` 静态编译，无需安装 `libraw`
- Windows：原生终端直接运行 `cargo` 时请附加 `--config 'build.rustc-wrapper=""'` 以跳过 Linux 专用包装脚本（打包脚本与 CI 已自动处理）
- macOS：需 Xcode Command Line Tools（Apple Silicon / Intel / Universal）
- ExifTool：优先使用随包或仓库 `local-lib/exiftool/` 运行时（见 `docs/exiftool-update.md`），缺失时自动回退系统 `PATH` / macOS Homebrew 路径 / `FlashRaw`

### 命令

```bash
# Rust 全量构建
cargo build

# 前端检查 / 单测（GPUI 版，crates/photo-ui）
cargo check -p photo-ui
cargo test -p photo-ui

# 核心测试
cargo test -p photo-engine -p photo-recognize -p photo-domain -p photo-config

# 开发运行（GPUI 桌面窗口）
cargo run -p photo-ui

# 无头冒烟（无需真实显示器）
XDG_CONFIG_HOME=/tmp/ptlease-config xvfb-run -a cargo run -p photo-ui --example lease_smoke
```

### 发布打包（Linux / Windows / macOS）

完整的三端前置依赖、ExifTool 捆绑、签名/公证与 CI 发布流程见 [`docs/packaging.md`](docs/packaging.md)。常用命令如下：

```bash
# Linux：校验资产与工具链 / 打包 tar.gz / AppImage
scripts/package.sh --verify-only
scripts/package.sh                  # → dist/pitta-<version>-linux-x64.tar.gz (+ .sha256)
scripts/package.sh --appimage       # → dist/pitta-<version>-x86_64.AppImage (+ .sha256)
scripts/package.sh --format all     # 同时产出 tar.gz 与 AppImage

# macOS：构建 Pitta.app 并打包 .dmg / .tar.gz（支持 arm64 | x64 | universal）
scripts/package-macos.sh --verify-only --arch arm64
scripts/package-macos.sh --arch arm64 --format all
```

```powershell
# Windows（PowerShell）：校验 / 标准包 / 便携版（内置 PT.toml）
pwsh -File scripts/package-windows.ps1 -VerifyOnly
pwsh -File scripts/package-windows.ps1               # → dist/pitta-<version>-windows-x64.zip (+ .sha256)
pwsh -File scripts/package-windows.ps1 -Portable
```

- **可选参数与环境变量**：Linux 支持 `--comp zstd|gzip|xz`（默认 `zstd` level 3）、`--appdir-only`（仅组装并自检 `dist/pitta.AppDir`）、`APPIMAGETOOL`、`APPIMAGE_RUNTIME_FILE`；三端脚本均支持 `--no-birdtrace` / `-NoBirdTrace` 与 CI 用的 `--allow-missing-assets` / `-AllowMissingAssets`。
- **应用图标与桌面集成**：默认使用仓库根 `icon.png` 与 `assets/pitta.svg`。Linux AppImage 首次启动时自动将多尺寸 `hicolor` PNG（`48/128/256/512`）与 SVG 图标安装到 `${XDG_DATA_HOME:-~/.local/share}/icons/hicolor/` 并写入 `applications/pitta.desktop`（`Exec=` 指向真实 `$APPIMAGE` 路径，`Icon=pitta`，`StartupWMClass=pitta`，设置 `PHOTO_SKIP_DESKTOP_ENTRY=1` 可跳过）；macOS 自动生成 `AppIcon.icns` 与含 JPEG/RAW 关联的 `Info.plist`。
- **只读挂载兼容与三端配置目录**：模型（`models/manifest.json` + 权重）、名录库（`data/bird_catalog.db`）、标签向量（`data/taxon/`）与 ExifTool 作为只读资产随包分发；可写配置（`config.toml`）、日志（`logs/`）、全局物种索引（`global.db`）与导入账本（`import_ledger.db`）统一落在用户配置目录（Linux `~/.config/pt/`、Windows `%APPDATA%\pt\`、macOS `~/Library/Application Support/pt/`，或 exe 同级存在 `PT.toml` 时自动启用便携模式；均遵循 `PHOTO_CONFIG_DIR` / `XDG_CONFIG_HOME`）。

## 技术栈

| 层 | 技术 |
|---|---|
| 前端 | [GPUI](https://gpui.rs/)（经 [gpui-kit](https://gpui-kit.com) 0.12.0；`crates/photo-ui`，Dock 三栏 + Material You 主题） |
| 后端 | Rust（`photo-engine` / `photo-recognize` / `photo-config` / `photo-domain`） |
| RAW 解码 | [flashraw](https://crates.io/crates/flashraw)（纯 Rust + SIMD/多核，零 C++ 依赖） |
| EXIF | exiftool 主后端 + FlashRaw 回退后端 |
| 图片管线 | 进程内解码：缩略图 / 2560 母版 / 1:1 全分辨率（`ImageManager`，无 IPC） |
| 缩略图 | 磁盘缓存 + Lanczos3 缩放 |
| 配置 | TOML + 便携模式优先 |
| 许可 | MIT |

## 许可

本程序：[MIT](LICENSE)。

随发布包分发的模型与生物名录资产来自第三方，各自许可与署名要求见 [NOTICE](NOTICE)
（BioCLIP 2 = MIT；TreeOfLife-200M = CC0-1.0；Catalogue of Life China = CC BY）。
⚠️ `models/org_det.onnx`（YOLOv8s-OIV7）与 `models/bird_det.onnx`（YOLO11s）基于 Ultralytics，为 **AGPL-3.0**（copyleft，与收不收费无关）：
包含该权重的发布包整体按 AGPL-3.0 分发（文本见 [LICENSE-AGPL-3.0.txt](LICENSE-AGPL-3.0.txt)），
本仓库源码仍为 MIT；只是想搬进闭源产品的人需要先换模型或买商业许可。
