# 共享推理模型目录（`models/`）

本目录集中存放 `desktop/` 与 `android/` 共用的宿主侧 ONNX 推理权重（已加入 `.gitignore` 不入库）；仅 `manifest.json` 入库用于版本与校验和对齐。

> 下列 Desktop AI 模型已拆分为纯外部插件，安装于 `$PITTA_PLUGINS_DIR` / `~/.local/share/pitta/plugins/`（macOS `~/Library/Application Support/pitta/plugins/`、Windows `%LOCALAPPDATA%\pitta\plugins\`），不再存放在本目录中：
> - `pitta.detector.bird/`（`bird_det.onnx` + `class_map.json` + `plugin.toml`）
> - `pitta.detector.general/`（`org_det.onnx` + `class_map.json` + `plugin.toml`）
> - `pitta.classifier.bioclip25/`（`bioclip25h_visual_int8.onnx`、`txt_emb_bioclip-2.5.{npy,json}`、`VERSION`、`plugin.toml`）

## 校验与同步

```bash
# 校验本机模型权重 sha256 与尺寸是否与 manifest.json 一致
python3 scripts/sync_taxonomy_assets.py --verify-models
```

## 端侧使用方式

- **Desktop（`desktop/`）**：通过软链 `desktop/models -> ../models`（或打包脚本自动回退 `../models`）读取本目录仍共用的可选权重（`birdtrace.onnx`）；检测器与全物种分类模型均通过外部插件目录加载。
- **Android（`android/`）**：`birdtrace.onnx`（213 MiB）不打进 APK，可通过 `adb push` 推送至真机外部目录或在 App 内导入：
  ```bash
  adb push models/birdtrace.onnx /sdcard/Android/data/cn.cyber_nest.pica/files/birdtrace/birdtrace.onnx
  ```

## 许可边界

| 文件 | 许可 | 消费端 | 说明 |
| --- | --- | --- | --- |
| `birdtrace.onnx` | CC BY-NC 4.0 | Desktop, Android | 仅限非商业分发 |
