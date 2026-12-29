# Pitta

面向生态与观鸟摄影的开源桌面选片、RAW 解码与物种识别应用。

## 目录结构

| 目录 | 说明 |
| --- | --- |
| `desktop/` | **Pitta** 桌面端（Rust），见 [desktop/README.md](desktop/README.md) |
| `external-plugins/` | 外部插件源码与示例 |
| `models/` | 推理模型清单与校验元数据（不含权重文件），见 [models/README.md](models/README.md) |
| `data/` | 鸟种名录、保护级别与物种简介等编译期公开数据 |
| `android/` | **Pica** Android 客户端（Kotlin + Jetpack Compose） |

## 许可与说明

- 推理模型权重不随本仓库分发，请按 [models/README.md](models/README.md) 说明获取并校验。
- 本仓库由独立导出快照生成，不包含私有服务端与部署配置。
