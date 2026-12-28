//! AI 识别工作台进程插件入口（无权重 UI 外壳插件，经 JSON-RPC 2.0 与宿主通信）。

fn main() {
    photo_plugin_recognition_workbench::run();
}
