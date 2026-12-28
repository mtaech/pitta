//! 原生进程识别/增强插件入口：连接宿主 Socket 的 JSON-RPC 2.0 双向服务。
//!
//! 具体协议与宿主推理服务调用见 `photo_plugin_vision` 库；本文件只负责启动服务循环。

fn main() {
    photo_plugin_vision::run();
}
