//! ONNX Runtime 模型加载：进程级全局环境、CPU 线程配置与 Windows DirectML 回退。
//!
//! 从 `photo-recognize` 迁入，宿主不再直接依赖 `ort`，原生推理统一由 `photo-inference`
//! 提供给进程插件（如 `photo-plugin-vision`）复用。

use std::path::Path;

#[cfg(target_os = "windows")]
use ort::ep;
use ort::session::Session;
use photo_recognize::{Backend, RecognizeError};

/// 把 ort 的底层错误转换为不依赖 ort 类型的 `RecognizeError::Inference`。
pub(crate) fn ort_error(e: ort::Error) -> RecognizeError {
    RecognizeError::Inference(e.to_string())
}

/// 计算 CPU ONNX Session 的 intra-op 线程数：留一半核心给前台 UI 与并发解码，范围 `[2, 8]`。
pub(crate) fn cpu_intra_threads() -> usize {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    (cores / 2).clamp(2, 8)
}

/// 进程级全局 ONNX Runtime 环境（`ort 2.0.0-rc.15` 起 `Session::builder(&env)` 必须显式传入 `&Environment`，
/// 且同一进程只允许创建一次 `Environment`，因此常驻 `OnceLock` 供多次加载与测试复用）。
pub fn ort_environment() -> Result<&'static ort::environment::Environment, RecognizeError> {
    static ENV: std::sync::OnceLock<Result<ort::environment::Environment, String>> =
        std::sync::OnceLock::new();
    match ENV.get_or_init(|| {
        ort::init()
            .with_name("photo-inference")
            .build()
            .map_err(|e| format!("ONNX Runtime 环境初始化失败: {e}"))
    }) {
        Ok(env) => Ok(env),
        Err(msg) => Err(RecognizeError::ModelLoad(msg.clone())),
    }
}

/// CPU Session 加载：显式配置 `intra_threads`，避免识别期间吃满全部核心导致前台卡顿。
pub fn load_cpu_model(path: &Path) -> Result<Session, RecognizeError> {
    let env = ort_environment()?;
    let threads = cpu_intra_threads();
    let session = Session::builder(env)
        .map_err(|e| {
            RecognizeError::ModelLoad(format!("CPU session 创建失败 ({}): {e}", path.display()))
        })?
        .with_intra_threads(threads)
        .map_err(|e| {
            RecognizeError::ModelLoad(format!(
                "CPU session 线程配置失败 ({}, intra_threads={threads}): {e}",
                path.display()
            ))
        })?
        .commit_from_file(path)
        .map_err(|e| {
            RecognizeError::ModelLoad(format!("CPU session 创建失败 ({}): {e}", path.display()))
        })?;
    tracing::info!(
        "模型加载成功 (CPU, intra_threads={threads}): {}",
        path.display()
    );
    Ok(session)
}

/// 判断是否由环境变量显式强制使用 CPU 推理（用于故障排查或显存受限环境）。
pub fn force_cpu_requested() -> bool {
    std::env::var("PITTA_ORT_FORCE_CPU")
        .ok()
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

/// 当 DirectML Session 在运行期（`session.run`）遭遇显存不足或设备移除异常时，
/// 若记录了模型磁盘路径，自动重建 CPU Session 供调用方无缝重试一次。
pub fn try_fallback_session_to_cpu(
    session: &mut Session,
    backend: &mut Backend,
    model_path: Option<&Path>,
    run_err: &ort::Error,
) -> bool {
    if *backend == Backend::Cpu {
        return false;
    }
    let Some(path) = model_path else {
        return false;
    };
    tracing::warn!(
        "GPU/DirectML 推理运行期异常 ({})，自动重建 CPU Session 重试: {run_err}",
        path.display()
    );
    match load_cpu_model(path) {
        Ok(cpu_session) => {
            *session = cpu_session;
            *backend = Backend::Cpu;
            true
        }
        Err(load_err) => {
            tracing::warn!(
                "DirectML 运行期回退重建 CPU Session 失败 ({}): {load_err}",
                path.display()
            );
            false
        }
    }
}

/// 加载 ONNX 检测模型，返回 session 与实际使用的推理后端。
pub fn load_model(path: &Path) -> Result<(Session, Backend), RecognizeError> {
    #[cfg(target_os = "windows")]
    if !force_cpu_requested() {
        let env = ort_environment()?;
        // Windows: 先试 DirectML，失败回退 CPU。
        // 必须显式关闭 memory_pattern 与 parallel_execution（DirectML EP 官方约束，避免动态 batch / 并发堆损坏），
        // HighPerformance = DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE 优先绑定独显。
        match (|| -> Result<_, ort::Error> {
            let builder = Session::builder(env)?
                .with_memory_pattern(false)?
                .with_parallel_execution(false)?;
            let mut builder = builder.with_execution_providers([ep::DirectML::default()
                .with_performance_preference(ep::directml::PerformancePreference::HighPerformance)
                .build()])?;
            builder.commit_from_file(path)
        })() {
            Ok(session) => {
                tracing::info!(
                    "模型加载成功 (DirectML, memory_pattern=false, parallel=false): {}",
                    path.display()
                );
                return Ok((session, Backend::DirectML));
            }
            Err(e) => {
                tracing::warn!(
                    "DirectML 创建 session 失败，回退 CPU: {} — {e}",
                    path.display()
                );
            }
        }
    }

    // CPU 加载（Windows 回退 / PITTA_ORT_FORCE_CPU=1 / 非 Windows 默认）
    let session = load_cpu_model(path)?;
    Ok((session, Backend::Cpu))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CPU intra_threads 在 [2, 8] 合理范围内
    #[test]
    fn test_cpu_intra_threads_in_bounds() {
        let threads = cpu_intra_threads();
        assert!((2..=8).contains(&threads), "intra_threads={threads} 越界");
    }
}
