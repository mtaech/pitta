//! 多模态媒体预览与元数据引擎（Wave 3 / P2-9）：
//!
//! - **视频**：优先调用 `ffprobe` / `ffmpeg`（带严格超时）探测时长/分辨率/编码并抽取首帧海报表；
//!   当系统未安装 `ffmpeg` 或解码失败时，纯 Rust 渲染暗房风格视频海报卡片（含格式与时长徽标）。
//! - **鸟声录音**：纯 Rust 原生解析未压缩 PCM/IEEE-Float WAV（支持 8/16/24/32-bit 与扩展头、
//!   跳过野外录音机常见的 `bext`/`JUNK`/`LIST` 块）；MP3/FLAC/M4A 优先借 `ffmpeg` 提取单声道 PCM，
//!   不可用时优雅降级为纯 Rust 音频元数据卡片。
//! - **波形 + STFT 频谱双视图**：内置纯 Rust 基-2 Cooley-Tukey FFT + Hann 窗 + Inferno/Magma 色带，
//!   渲染高对比度「波形 + 0–12 kHz 鸟声频谱图」PNG，供网格缩略图与主预览视图复用。
//! - **跨平台原生外部播放**：Linux `xdg-open` / macOS `open` / Windows `cmd /C start ""`。

use std::io::{Cursor, Read as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use image::{Rgb, RgbImage};
use photo_domain::{MediaInfo, MediaKind};
use thiserror::Error;

/// 网格/胶片条媒体缩略图尺寸（3:2 暗房画幅）
pub const MEDIA_THUMB_WIDTH: u32 = 480;
pub const MEDIA_THUMB_HEIGHT: u32 = 320;

/// 主预览舞台媒体预览尺寸（高分辨率海报 / 波形 + 频谱图）
pub const MEDIA_PREVIEW_WIDTH: u32 = 1200;
pub const MEDIA_PREVIEW_HEIGHT: u32 = 680;

/// `ffprobe` 元数据探测超时（毫秒）
const FFPROBE_TIMEOUT_MS: u64 = 5_000;
/// `ffmpeg` 抽帧或 PCM 解码超时（毫秒）
const FFMPEG_TIMEOUT_MS: u64 = 10_000;
/// 子进程 stdout 读取上限（24 MiB，防止超大文件耗尽内存）
const MAX_SUBPROCESS_STDOUT_BYTES: usize = 24 * 1024 * 1024;
/// 子进程 stderr 读取上限（64 KiB，仅用于诊断日志）
const MAX_SUBPROCESS_STDERR_BYTES: usize = 64 * 1024;

/// 音频全量解码帧数上限（约 60 秒 @ 48 kHz）；超长录音改用等距分段采样窗口保持全时长覆盖与频谱保真
const MAX_FULL_ANALYSIS_FRAMES: usize = 2_880_000;
/// 超长录音分段采样数（对齐高分辨率预览列数）
const LONG_AUDIO_SEGMENTS: usize = 1200;
/// 超长录音每段连续帧数（满足 1024 点 STFT 窗要求）
const LONG_AUDIO_SEGMENT_FRAMES: usize = 1024;

/// 媒体预览引擎错误
#[derive(Debug, Error)]
pub enum MediaPreviewError {
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("WAV 解析失败: {0}")]
    InvalidWav(String),
    #[error("不支持的媒体格式: {0}")]
    UnsupportedFormat(String),
    #[error("外部媒体工具执行超时")]
    SubprocessTimeout,
    #[error("外部媒体工具执行失败: {0}")]
    SubprocessFailed(String),
    #[error("图像编解码失败: {0}")]
    Image(#[from] image::ImageError),
    #[error("无法启动外部播放器 {program}: {message}")]
    LaunchFailed { program: String, message: String },
}

/// 可注入的 `ffmpeg` / `ffprobe` 工具定位（测试可构造 `FfmpegTools::none()` 验证无工具降级路径）。
#[derive(Debug, Clone, Default)]
pub struct FfmpegTools {
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
}

impl FfmpegTools {
    /// 检测系统中是否安装 `ffmpeg` / `ffprobe`（进程级缓存，零重复探测开销）。
    pub fn detect() -> Self {
        static DETECTED: OnceLock<FfmpegTools> = OnceLock::new();
        DETECTED
            .get_or_init(|| FfmpegTools {
                ffmpeg: find_executable_in_path("ffmpeg"),
                ffprobe: find_executable_in_path("ffprobe"),
            })
            .clone()
    }

    /// 显式禁用所有外部工具（用于确定性测试纯 Rust 降级渲染路径）。
    pub fn none() -> Self {
        Self {
            ffmpeg: None,
            ffprobe: None,
        }
    }
}

fn find_executable_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    #[cfg(target_os = "windows")]
    let candidates = [
        format!("{name}.exe"),
        format!("{name}.cmd"),
        format!("{name}.bat"),
        name.to_string(),
    ];
    #[cfg(not(target_os = "windows"))]
    let candidates = [name.to_string()];

    for dir in std::env::split_paths(&path_var) {
        for cand in &candidates {
            let full = dir.join(cand);
            if full.is_file() {
                return Some(full);
            }
        }
    }
    None
}

/// 带严格超时与输出字节上限的子进程执行器：
/// 双后台线程并发排空 stdout/stderr，彻底杜绝管道满阻塞死锁；超时立即 `kill()` + `wait()` 回收进程。
fn run_command_with_timeout(
    program: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<Vec<u8>, MediaPreviewError> {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_handle = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(pipe) = stdout_pipe {
            let _ = pipe
                .take(MAX_SUBPROCESS_STDOUT_BYTES as u64)
                .read_to_end(&mut buf);
        }
        buf
    });
    let stderr_handle = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(pipe) = stderr_pipe {
            let _ = pipe
                .take(MAX_SUBPROCESS_STDERR_BYTES as u64)
                .read_to_end(&mut buf);
        }
        buf
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(MediaPreviewError::SubprocessTimeout);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };

    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();
    if !status.success() {
        let err_msg = String::from_utf8_lossy(&stderr).trim().to_string();
        return Err(MediaPreviewError::SubprocessFailed(if err_msg.is_empty() {
            format!("退出码 {:?}", status.code())
        } else {
            err_msg
        }));
    }
    Ok(stdout)
}

// ============================================================================
// 1. 跨平台原生外部播放
// ============================================================================

/// 目标操作系统枚举（用于可单测的外部播放命令规划）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetOs {
    Linux,
    MacOs,
    Windows,
}

impl TargetOs {
    pub fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self::Linux
        }
    }
}

/// 规划好的原生播放器启动命令（纯数据，便于跨平台单测）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackCommand {
    pub program: String,
    pub args: Vec<String>,
}

/// 根据目标操作系统构造跨平台原生外部播放命令：
/// - Linux: `xdg-open <path>`
/// - macOS: `open <path>`
/// - Windows: `cmd /C start "" <path>`
pub fn plan_native_playback_command(path: &Path, os: TargetOs) -> PlaybackCommand {
    let path_str = path.to_string_lossy().to_string();
    match os {
        TargetOs::Linux => PlaybackCommand {
            program: "xdg-open".to_string(),
            args: vec![path_str],
        },
        TargetOs::MacOs => PlaybackCommand {
            program: "open".to_string(),
            args: vec![path_str],
        },
        TargetOs::Windows => PlaybackCommand {
            program: "cmd".to_string(),
            args: vec![
                "/C".to_string(),
                "start".to_string(),
                String::new(),
                path_str,
            ],
        },
    }
}

/// 使用操作系统默认播放器打开视频或鸟声录音（非阻塞派生子进程）。
pub fn open_with_native_player(path: &Path) -> Result<(), MediaPreviewError> {
    if !path.exists() {
        return Err(MediaPreviewError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("媒体文件不存在: {}", path.display()),
        )));
    }
    #[cfg(windows)]
    {
        // Windows 直接走 ShellExecuteW，不经过 cmd.exe（避免闪黑框及 &/^/%/空格转义漏洞），
        // 且先剥离 \\?\ 扩展前缀以免 ShellExecuteW 报错。
        windows_shell_open(path).map_err(|message| MediaPreviewError::LaunchFailed {
            program: "ShellExecuteW".to_string(),
            message,
        })?;
        return Ok(());
    }
    #[cfg(not(windows))]
    {
        let plan = plan_native_playback_command(path, TargetOs::current());
        Command::new(&plan.program)
            .args(&plan.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| MediaPreviewError::LaunchFailed {
                program: plan.program,
                message: e.to_string(),
            })?;
        Ok(())
    }
}

#[cfg(windows)]
fn windows_shell_open(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt as _;
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut core::ffi::c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> *mut core::ffi::c_void;
    }
    let clean = strip_windows_verbatim_path(path);
    let wide_path: Vec<u16> = clean.as_os_str().encode_wide().chain(Some(0)).collect();
    let operation: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
    let handle = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            wide_path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        )
    } as isize;
    if handle <= 32 {
        Err(format!("ShellExecuteW 返回错误码 {handle}"))
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn strip_windows_verbatim_path(path: &Path) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path.to_path_buf();
    };
    if let Some(rest) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix(r"\\?\unc\"))
    {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

// ============================================================================
// 2. 元数据探测（纯 Rust WAV 头 + ffprobe）
// ============================================================================

/// 规范化常见视频/音频编解码器显示名。
fn normalize_codec_name(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "h264" | "avc" | "avc1" => "H.264".to_string(),
        "hevc" | "h265" | "hvc1" | "hev1" => "H.265".to_string(),
        "vp9" => "VP9".to_string(),
        "av1" | "av01" => "AV1".to_string(),
        "prores" => "ProRes".to_string(),
        "mjpeg" => "MJPEG".to_string(),
        "aac" => "AAC".to_string(),
        "mp3" => "MP3".to_string(),
        "flac" => "FLAC".to_string(),
        "opus" => "Opus".to_string(),
        "alac" => "ALAC".to_string(),
        s if s.starts_with("pcm_") => "PCM".to_string(),
        other => other.to_ascii_uppercase(),
    }
}

/// 解析 `ffprobe -print_format json -show_format -show_streams` 输出为 `MediaInfo`。
pub fn parse_ffprobe_json(json_bytes: &[u8], kind: MediaKind) -> Option<MediaInfo> {
    let val: serde_json::Value = serde_json::from_slice(json_bytes).ok()?;
    let format = val.get("format");
    let streams = val.get("streams").and_then(|s| s.as_array());

    let parse_dur_ms = |v: &serde_json::Value| -> Option<u64> {
        let secs = match v {
            serde_json::Value::String(s) => s.trim().parse::<f64>().ok()?,
            serde_json::Value::Number(n) => n.as_f64()?,
            _ => return None,
        };
        if secs.is_finite() && secs >= 0.0 {
            Some((secs * 1000.0).round() as u64)
        } else {
            None
        }
    };

    let parse_u64 = |v: &serde_json::Value| -> Option<u64> {
        match v {
            serde_json::Value::String(s) => s.trim().parse::<u64>().ok(),
            serde_json::Value::Number(n) => n.as_u64(),
            _ => None,
        }
    };

    let mut info = MediaInfo::default();
    if let Some(fmt) = format {
        info.duration_ms = fmt.get("duration").and_then(parse_dur_ms);
        info.bitrate_kbps = fmt
            .get("bit_rate")
            .and_then(parse_u64)
            .filter(|&bps| bps > 0)
            .map(|bps| (bps / 1000) as u32);
    }

    if let Some(streams) = streams {
        let video_stream = streams
            .iter()
            .find(|s| s.get("codec_type").and_then(|t| t.as_str()) == Some("video"));
        let audio_stream = streams
            .iter()
            .find(|s| s.get("codec_type").and_then(|t| t.as_str()) == Some("audio"));

        if let Some(vs) = video_stream {
            let mut w = vs.get("width").and_then(parse_u64).map(|v| v as u32);
            let mut h = vs.get("height").and_then(parse_u64).map(|v| v as u32);
            // 处理手机/相机竖拍视频的旋转标签（90°/270° 交换宽高）
            let rotated_90 = vs
                .get("tags")
                .and_then(|t| t.get("rotate"))
                .and_then(|r| r.as_str())
                .and_then(|s| s.trim().parse::<i32>().ok())
                .or_else(|| {
                    vs.get("side_data_list")
                        .and_then(|a| a.as_array())
                        .and_then(|arr| {
                            arr.iter()
                                .find_map(|d| d.get("rotation").and_then(|r| r.as_i64()))
                                .map(|r| r as i32)
                        })
                })
                .is_some_and(|deg| deg.abs() % 180 == 90);
            if rotated_90 {
                std::mem::swap(&mut w, &mut h);
            }
            info.width = w.filter(|&v| v > 0);
            info.height = h.filter(|&v| v > 0);
            if info.duration_ms.is_none() {
                info.duration_ms = vs.get("duration").and_then(parse_dur_ms);
            }
            if kind == MediaKind::Video {
                info.codec = vs
                    .get("codec_name")
                    .and_then(|c| c.as_str())
                    .map(normalize_codec_name);
            }
        }

        if let Some(a) = audio_stream {
            info.sample_rate = a
                .get("sample_rate")
                .and_then(parse_u64)
                .filter(|&v| v > 0)
                .map(|v| v as u32);
            info.channels = a
                .get("channels")
                .and_then(parse_u64)
                .filter(|&v| v > 0)
                .map(|v| v as u16);
            info.bit_depth = a
                .get("bits_per_raw_sample")
                .or_else(|| a.get("bits_per_sample"))
                .and_then(parse_u64)
                .filter(|&v| v > 0 && v <= 64)
                .map(|v| v as u16);
            if info.duration_ms.is_none() {
                info.duration_ms = a.get("duration").and_then(parse_dur_ms);
            }
            if kind == MediaKind::Audio || info.codec.is_none() {
                info.codec = a
                    .get("codec_name")
                    .and_then(|c| c.as_str())
                    .map(normalize_codec_name);
            }
        }
    }

    if info == MediaInfo::default() {
        None
    } else {
        Some(info)
    }
}

/// 探测单个视频或音频文件的元数据（WAV 优先纯 Rust 零子进程读头，其余回退 `ffprobe`）。
pub fn probe_media_info(path: &Path, kind: MediaKind) -> Option<MediaInfo> {
    probe_media_info_with_tools(path, kind, &FfmpegTools::detect())
}

/// 带显式工具集的媒体元数据探测（测试可注入 `FfmpegTools::none()`）。
pub fn probe_media_info_with_tools(
    path: &Path,
    kind: MediaKind,
    tools: &FfmpegTools,
) -> Option<MediaInfo> {
    if kind.is_image() || !path.is_file() {
        return None;
    }
    if kind.is_audio()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
        && let Ok(info) = probe_wav_header_file(path)
    {
        return Some(info);
    }
    let ffprobe = tools.ffprobe.as_deref()?;
    let path_str = path.to_string_lossy();
    let stdout = run_command_with_timeout(
        ffprobe,
        &[
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            &path_str,
        ],
        Duration::from_millis(FFPROBE_TIMEOUT_MS),
    )
    .ok()?;
    parse_ffprobe_json(&stdout, kind)
}

// ============================================================================
// 3. 纯 Rust WAV PCM 解析器
// ============================================================================

/// 解码后的单声道归一化音频缓冲（幅值范围 `[-1.0, 1.0]`）与音频参数。
#[derive(Debug, Clone)]
pub struct DecodedAudio {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u16,
    pub bit_depth: Option<u16>,
    pub duration_ms: u64,
    pub codec: String,
}

impl DecodedAudio {
    pub fn to_media_info(&self) -> MediaInfo {
        MediaInfo {
            duration_ms: Some(self.duration_ms),
            width: None,
            height: None,
            sample_rate: Some(self.sample_rate),
            channels: Some(self.channels),
            bit_depth: self.bit_depth,
            codec: Some(self.codec.clone()),
            bitrate_kbps: self.bit_depth.map(|bd| {
                ((u64::from(self.sample_rate) * u64::from(self.channels) * u64::from(bd)) / 1000)
                    as u32
            }),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum WavSampleEncoding {
    PcmU8,
    PcmI16,
    PcmI24,
    PcmI32,
    Float32,
}

#[derive(Debug, Clone, Copy)]
struct WavHeader {
    encoding: WavSampleEncoding,
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    block_align: u16,
    data_offset: u64,
    data_size: u64,
}

impl WavHeader {
    fn total_frames(&self) -> u64 {
        if self.block_align == 0 {
            0
        } else {
            self.data_size / u64::from(self.block_align)
        }
    }

    fn duration_ms(&self) -> u64 {
        if self.sample_rate == 0 {
            return 0;
        }
        ((u128::from(self.total_frames()) * 1000) / u128::from(self.sample_rate)) as u64
    }

    fn codec_name(&self) -> &'static str {
        match self.encoding {
            WavSampleEncoding::Float32 => "PCM Float",
            _ => "PCM",
        }
    }
}

fn parse_wav_header<R: std::io::Read + std::io::Seek>(
    reader: &mut R,
) -> Result<WavHeader, MediaPreviewError> {
    let total_len = reader.seek(SeekFrom::End(0))?;
    reader.seek(SeekFrom::Start(0))?;
    if total_len < 12 {
        return Err(MediaPreviewError::InvalidWav(
            "文件过短，缺少 RIFF/WAVE 头".into(),
        ));
    }

    let mut riff = [0u8; 12];
    reader.read_exact(&mut riff)?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err(MediaPreviewError::InvalidWav(
            "非标准 RIFF/WAVE 文件头".into(),
        ));
    }

    let mut fmt_parsed: Option<(WavSampleEncoding, u16, u32, u16, u16)> = None;
    let mut data_span: Option<(u64, u64)> = None;

    let mut pos = 12u64;
    while pos + 8 <= total_len {
        reader.seek(SeekFrom::Start(pos))?;
        let mut chunk_hdr = [0u8; 8];
        if reader.read_exact(&mut chunk_hdr).is_err() {
            break;
        }
        let chunk_id = &chunk_hdr[0..4];
        let chunk_size = u64::from(u32::from_le_bytes([
            chunk_hdr[4],
            chunk_hdr[5],
            chunk_hdr[6],
            chunk_hdr[7],
        ]));
        let chunk_data_start = pos + 8;
        let clamped_size = chunk_size.min(total_len.saturating_sub(chunk_data_start));

        if chunk_id == b"fmt " {
            if clamped_size < 16 {
                return Err(MediaPreviewError::InvalidWav(
                    "fmt 块长度不足 16 字节".into(),
                ));
            }
            let to_read = (clamped_size as usize).min(64);
            let mut fmt_buf = vec![0u8; to_read];
            reader.read_exact(&mut fmt_buf)?;

            let mut audio_format = u16::from_le_bytes([fmt_buf[0], fmt_buf[1]]);
            let channels = u16::from_le_bytes([fmt_buf[2], fmt_buf[3]]);
            let sample_rate = u32::from_le_bytes([fmt_buf[4], fmt_buf[5], fmt_buf[6], fmt_buf[7]]);
            let block_align = u16::from_le_bytes([fmt_buf[12], fmt_buf[13]]);
            let bits_per_sample = u16::from_le_bytes([fmt_buf[14], fmt_buf[15]]);

            // WAVE_FORMAT_EXTENSIBLE (0xFFFE)：读取 SubFormat GUID 前两字节确定真实格式
            if audio_format == 0xFFFE && fmt_buf.len() >= 26 {
                audio_format = u16::from_le_bytes([fmt_buf[24], fmt_buf[25]]);
            }

            if channels == 0 || sample_rate == 0 {
                return Err(MediaPreviewError::InvalidWav(
                    "WAV 声道数或采样率为 0".into(),
                ));
            }
            let bytes_per_sample = bits_per_sample / 8;
            let effective_align =
                if block_align >= channels.saturating_mul(bytes_per_sample) && block_align > 0 {
                    block_align
                } else {
                    channels.saturating_mul(bytes_per_sample)
                };
            if effective_align == 0 {
                return Err(MediaPreviewError::InvalidWav("WAV 帧字节对齐为 0".into()));
            }

            let encoding = match (audio_format, bits_per_sample) {
                (1, 8) => WavSampleEncoding::PcmU8,
                (1, 16) => WavSampleEncoding::PcmI16,
                (1, 24) => WavSampleEncoding::PcmI24,
                (1, 32) => WavSampleEncoding::PcmI32,
                (3, 32) => WavSampleEncoding::Float32,
                (fmt, bps) => {
                    return Err(MediaPreviewError::InvalidWav(format!(
                        "不支持的 WAV 编码 format={fmt} bits={bps}"
                    )));
                }
            };
            fmt_parsed = Some((
                encoding,
                channels,
                sample_rate,
                bits_per_sample,
                effective_align,
            ));
        } else if chunk_id == b"data" {
            data_span = Some((chunk_data_start, clamped_size));
            if fmt_parsed.is_some() {
                break;
            }
        }

        // RIFF 规范：奇数长度块末尾带 1 字节零填充
        let padded = chunk_size + (chunk_size & 1);
        pos = match chunk_data_start.checked_add(padded) {
            Some(next) if next > pos => next,
            _ => break,
        };
    }

    let (encoding, channels, sample_rate, bits_per_sample, block_align) =
        fmt_parsed.ok_or_else(|| MediaPreviewError::InvalidWav("缺少 fmt 格式块".into()))?;
    let (data_offset, data_size) =
        data_span.ok_or_else(|| MediaPreviewError::InvalidWav("缺少 data 数据块".into()))?;

    Ok(WavHeader {
        encoding,
        channels,
        sample_rate,
        bits_per_sample,
        block_align,
        data_offset,
        data_size,
    })
}

/// 仅解析 WAV 文件头获取 `MediaInfo`（不读取 PCM 采样体，微秒级）。
pub fn probe_wav_header_file(path: &Path) -> Result<MediaInfo, MediaPreviewError> {
    let mut file = std::fs::File::open(path)?;
    let hdr = parse_wav_header(&mut file)?;
    let bitrate_kbps =
        ((u64::from(hdr.sample_rate) * u64::from(hdr.channels) * u64::from(hdr.bits_per_sample))
            / 1000) as u32;
    Ok(MediaInfo {
        duration_ms: Some(hdr.duration_ms()),
        width: None,
        height: None,
        sample_rate: Some(hdr.sample_rate),
        channels: Some(hdr.channels),
        bit_depth: Some(hdr.bits_per_sample),
        codec: Some(hdr.codec_name().to_string()),
        bitrate_kbps: (bitrate_kbps > 0).then_some(bitrate_kbps),
    })
}

#[inline]
fn decode_wav_frame_mono(frame: &[u8], hdr: WavHeader) -> f32 {
    let channels = usize::from(hdr.channels);
    let sample_bytes = usize::from(hdr.bits_per_sample / 8);
    if channels == 0 || sample_bytes == 0 || frame.len() < channels * sample_bytes {
        return 0.0;
    }
    let mut sum = 0.0f32;
    for ch in 0..channels {
        let off = ch * sample_bytes;
        let v = match hdr.encoding {
            WavSampleEncoding::PcmU8 => (f32::from(frame[off]) - 128.0) / 128.0,
            WavSampleEncoding::PcmI16 => {
                let s = i16::from_le_bytes([frame[off], frame[off + 1]]);
                f32::from(s) / 32768.0
            }
            WavSampleEncoding::PcmI24 => {
                // 24-bit 有符号小端符号扩展至 i32
                let b0 = i32::from(frame[off]);
                let b1 = i32::from(frame[off + 1]);
                let b2 = i32::from(frame[off + 2]);
                let raw = ((b0 | (b1 << 8) | (b2 << 16)) << 8) >> 8;
                (raw as f32) / 8_388_608.0
            }
            WavSampleEncoding::PcmI32 => {
                let s = i32::from_le_bytes([
                    frame[off],
                    frame[off + 1],
                    frame[off + 2],
                    frame[off + 3],
                ]);
                (s as f64 / 2_147_483_648.0) as f32
            }
            WavSampleEncoding::Float32 => {
                let f = f32::from_le_bytes([
                    frame[off],
                    frame[off + 1],
                    frame[off + 2],
                    frame[off + 3],
                ]);
                if f.is_finite() {
                    f.clamp(-1.0, 1.0)
                } else {
                    0.0
                }
            }
        };
        sum += v;
    }
    (sum / channels as f32).clamp(-1.0, 1.0)
}

fn decode_wav_from_reader<R: std::io::Read + std::io::Seek>(
    reader: &mut R,
) -> Result<DecodedAudio, MediaPreviewError> {
    let hdr = parse_wav_header(reader)?;
    let total_frames = hdr.total_frames() as usize;
    let align = usize::from(hdr.block_align);

    let samples = if total_frames == 0 {
        Vec::new()
    } else if total_frames <= MAX_FULL_ANALYSIS_FRAMES {
        let byte_len = total_frames * align;
        let mut raw = vec![0u8; byte_len];
        reader.seek(SeekFrom::Start(hdr.data_offset))?;
        reader.read_exact(&mut raw)?;
        let mut out = Vec::with_capacity(total_frames);
        for frame in raw.chunks_exact(align) {
            out.push(decode_wav_frame_mono(frame, hdr));
        }
        out
    } else {
        // 超长录音（>60s）：等距抽取 1200 段各 1024 帧连续窗口，兼顾全时长覆盖与 STFT 频率准确性
        let seg_count = LONG_AUDIO_SEGMENTS;
        let seg_frames = LONG_AUDIO_SEGMENT_FRAMES.min(total_frames);
        let max_start = total_frames.saturating_sub(seg_frames);
        let mut raw = vec![0u8; seg_frames * align];
        let mut out = Vec::with_capacity(seg_count * seg_frames);
        for s in 0..seg_count {
            let start_frame = if seg_count <= 1 {
                0
            } else {
                (u128::from(max_start as u64) * u128::from(s as u64)
                    / u128::from((seg_count - 1) as u64)) as usize
            };
            let offset = hdr.data_offset + (start_frame as u64) * (align as u64);
            reader.seek(SeekFrom::Start(offset))?;
            if reader.read_exact(&mut raw).is_err() {
                break;
            }
            for frame in raw.chunks_exact(align) {
                out.push(decode_wav_frame_mono(frame, hdr));
            }
        }
        out
    };

    Ok(DecodedAudio {
        samples,
        sample_rate: hdr.sample_rate,
        channels: hdr.channels,
        bit_depth: Some(hdr.bits_per_sample),
        duration_ms: hdr.duration_ms(),
        codec: hdr.codec_name().to_string(),
    })
}

/// 纯 Rust 解析内存中的 WAV 字节流为单声道 `f32` PCM 缓冲。
pub fn parse_wav_bytes(bytes: &[u8]) -> Result<DecodedAudio, MediaPreviewError> {
    let mut cursor = Cursor::new(bytes);
    decode_wav_from_reader(&mut cursor)
}

/// 纯 Rust 解析磁盘 WAV 文件为单声道 `f32` PCM 缓冲。
pub fn parse_wav_file(path: &Path) -> Result<DecodedAudio, MediaPreviewError> {
    let mut file = std::fs::File::open(path)?;
    decode_wav_from_reader(&mut file)
}

/// 通过 `ffmpeg` 将 MP3/FLAC/M4A 等音频提取为单声道 22050 Hz f32le PCM（带 10s 超时与 60s 截断上限）。
fn decode_audio_via_ffmpeg(
    path: &Path,
    tools: &FfmpegTools,
    known_info: Option<&MediaInfo>,
) -> Result<DecodedAudio, MediaPreviewError> {
    let ffmpeg = tools
        .ffmpeg
        .as_deref()
        .ok_or_else(|| MediaPreviewError::SubprocessFailed("未安装 ffmpeg".into()))?;
    const DECODE_RATE: u32 = 22_050;
    let path_str = path.to_string_lossy();
    let stdout = run_command_with_timeout(
        ffmpeg,
        &[
            "-v", "error", "-i", &path_str, "-t", "60", "-vn", "-ac", "1", "-ar", "22050", "-f",
            "f32le", "-",
        ],
        Duration::from_millis(FFMPEG_TIMEOUT_MS),
    )?;
    let sample_count = stdout.len() / 4;
    if sample_count == 0 {
        return Err(MediaPreviewError::SubprocessFailed(
            "ffmpeg 未输出有效 PCM 采样".into(),
        ));
    }
    let mut samples = Vec::with_capacity(sample_count);
    for chunk in stdout.chunks_exact(4) {
        let f = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        samples.push(if f.is_finite() {
            f.clamp(-1.0, 1.0)
        } else {
            0.0
        });
    }
    let fallback_dur_ms = ((sample_count as u128 * 1000) / u128::from(DECODE_RATE)) as u64;
    let duration_ms = known_info
        .and_then(|i| i.duration_ms)
        .unwrap_or(fallback_dur_ms);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_uppercase())
        .unwrap_or_else(|| "AUDIO".to_string());
    Ok(DecodedAudio {
        samples,
        sample_rate: DECODE_RATE,
        channels: known_info.and_then(|i| i.channels).unwrap_or(1),
        bit_depth: known_info.and_then(|i| i.bit_depth),
        duration_ms,
        codec: known_info.and_then(|i| i.codec.clone()).unwrap_or(ext),
    })
}

// ============================================================================
// 4. 纯 Rust 基-2 Cooley-Tukey FFT 与双视图「波形 + STFT 频谱图」渲染
// ============================================================================

/// 原地基-2 Cooley-Tukey FFT（输入长度须为 2 的幂）。
fn fft_in_place(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    debug_assert_eq!(n, im.len());
    if n <= 1 || !n.is_power_of_two() {
        return;
    }
    // 位反转重排
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    // 蝶形迭代
    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let angle = -std::f32::consts::TAU / len as f32;
        let w_step_r = angle.cos();
        let w_step_i = angle.sin();
        let mut i = 0usize;
        while i < n {
            let mut wr = 1.0f32;
            let mut wi = 0.0f32;
            for k in 0..half {
                let u_r = re[i + k];
                let u_i = im[i + k];
                let v_r = re[i + k + half] * wr - im[i + k + half] * wi;
                let v_i = re[i + k + half] * wi + im[i + k + half] * wr;
                re[i + k] = u_r + v_r;
                im[i + k] = u_i + v_i;
                re[i + k + half] = u_r - v_r;
                im[i + k + half] = u_i - v_i;
                let next_wr = wr * w_step_r - wi * w_step_i;
                wi = wr * w_step_i + wi * w_step_r;
                wr = next_wr;
            }
            i += len;
        }
        len <<= 1;
    }
}

/// 鸟声频谱图 Inferno/Magma 感知均匀色带（0.0 = 深岩黑，1.0 = 暖白高能峰）。
#[inline]
fn spectrogram_color(t: f32) -> Rgb<u8> {
    const STOPS: &[(f32, [f32; 3])] = &[
        (0.00, [11.0, 12.0, 20.0]),
        (0.18, [35.0, 16.0, 74.0]),
        (0.38, [104.0, 24.0, 110.0]),
        (0.58, [178.0, 50.0, 88.0]),
        (0.76, [231.0, 108.0, 46.0]),
        (0.90, [252.0, 182.0, 32.0]),
        (1.00, [252.0, 250.0, 178.0]),
    ];
    let t = t.clamp(0.0, 1.0);
    for w in STOPS.windows(2) {
        let (t0, c0) = w[0];
        let (t1, c1) = w[1];
        if t <= t1 {
            let f = if (t1 - t0).abs() < 1e-6 {
                0.0
            } else {
                (t - t0) / (t1 - t0)
            };
            return Rgb([
                (c0[0] + (c1[0] - c0[0]) * f).round().clamp(0.0, 255.0) as u8,
                (c0[1] + (c1[1] - c0[1]) * f).round().clamp(0.0, 255.0) as u8,
                (c0[2] + (c1[2] - c0[2]) * f).round().clamp(0.0, 255.0) as u8,
            ]);
        }
    }
    Rgb([252, 250, 178])
}

/// 渲染双视图「上方波形 + 下方 STFT 频谱图」RGB 图像。
pub fn render_audio_waveform_spectrogram_image(
    audio: &DecodedAudio,
    width: u32,
    height: u32,
) -> RgbImage {
    let w = width.max(120);
    let h = height.max(90);
    let mut img = RgbImage::from_pixel(w, h, Rgb([12, 15, 20]));

    // 布局分区：顶部 31% 波形区 + 1px 发丝分隔线 + 底部 69% STFT 频谱区
    let pad_x = if w >= 600 { 12u32 } else { 6u32 };
    let pad_top = if h >= 400 { 12u32 } else { 6u32 };
    let pad_bottom = if h >= 400 { 12u32 } else { 6u32 };
    let plot_x0 = pad_x;
    let plot_x1 = w.saturating_sub(pad_x).max(plot_x0 + 16);
    let plot_w = (plot_x1 - plot_x0) as usize;

    let inner_h = h.saturating_sub(pad_top + pad_bottom).max(40);
    let wave_h = ((inner_h as f32 * 0.30).round() as u32).max(20);
    let wave_y0 = pad_top;
    let wave_y1 = (wave_y0 + wave_h).min(h.saturating_sub(pad_bottom + 18));
    let divider_y = wave_y1;
    let spec_y0 = (divider_y + 2).min(h.saturating_sub(pad_bottom + 1));
    let spec_y1 = h.saturating_sub(pad_bottom).max(spec_y0 + 1);
    let spec_h = (spec_y1 - spec_y0) as usize;

    // 波形区背景与水平参考线
    fill_rect(
        &mut img,
        plot_x0,
        wave_y0,
        plot_x1,
        wave_y1,
        Rgb([15, 20, 27]),
    );
    let wave_mid = (wave_y0 + wave_y1) / 2;
    let wave_half = ((wave_y1 - wave_y0) as f32 * 0.44).max(2.0);
    let q_hi = (wave_mid as f32 - wave_half * 0.5).round() as u32;
    let q_lo = (wave_mid as f32 + wave_half * 0.5).round() as u32;
    draw_hline(&mut img, plot_x0, plot_x1, q_hi, Rgb([23, 30, 40]));
    draw_hline(&mut img, plot_x0, plot_x1, q_lo, Rgb([23, 30, 40]));
    draw_hline(&mut img, plot_x0, plot_x1, wave_mid, Rgb([36, 48, 62]));

    // ── 1. 绘制波形（峰包络 + RMS 核） ──
    let n_samples = audio.samples.len();
    if n_samples > 0 {
        let peak_color = Rgb([46, 134, 130]);
        let rms_color = Rgb([124, 232, 218]);
        // 全局归一化参考（避免极低电平野外录音波形细成一条线，但静音不强拉噪声）
        let max_abs = audio
            .samples
            .iter()
            .fold(0.0f32, |acc, &s| acc.max(s.abs()));
        let gain = if max_abs > 0.02 {
            (0.95 / max_abs).clamp(1.0, 6.0)
        } else {
            1.0
        };

        for col in 0..plot_w {
            let s0 = col * n_samples / plot_w;
            let s1 = (((col + 1) * n_samples) / plot_w)
                .max(s0 + 1)
                .min(n_samples);
            let mut mn = 0.0f32;
            let mut mx = 0.0f32;
            let mut sum_sq = 0.0f32;
            let slice = &audio.samples[s0..s1];
            for &v in slice {
                let sv = (v * gain).clamp(-1.0, 1.0);
                if sv < mn {
                    mn = sv;
                }
                if sv > mx {
                    mx = sv;
                }
                sum_sq += sv * sv;
            }
            let rms = (sum_sq / slice.len().max(1) as f32).sqrt().min(1.0);
            let x = plot_x0 + col as u32;

            let y_top = (wave_mid as f32 - mx * wave_half)
                .round()
                .clamp(wave_y0 as f32, (wave_y1 - 1) as f32) as u32;
            let y_bot = (wave_mid as f32 - mn * wave_half)
                .round()
                .clamp(wave_y0 as f32, (wave_y1 - 1) as f32) as u32;
            for y in y_top..=y_bot {
                img.put_pixel(x, y, peak_color);
            }

            let ry_top = (wave_mid as f32 - rms * wave_half)
                .round()
                .clamp(wave_y0 as f32, (wave_y1 - 1) as f32) as u32;
            let ry_bot = (wave_mid as f32 + rms * wave_half)
                .round()
                .clamp(wave_y0 as f32, (wave_y1 - 1) as f32) as u32;
            for y in ry_top..=ry_bot {
                img.put_pixel(x, y, rms_color);
            }
        }
    }

    // 中间 1px 分隔发丝线
    draw_hline(&mut img, plot_x0, plot_x1, divider_y, Rgb([42, 53, 69]));

    // ── 2. 绘制 STFT 频谱图 ──
    fill_rect(
        &mut img,
        plot_x0,
        spec_y0,
        plot_x1,
        spec_y1,
        Rgb([11, 12, 20]),
    );
    if n_samples > 0 && spec_h >= 8 {
        let desired_fft = if w >= 800 { 1024usize } else { 512usize };
        let fft_size = desired_fft;
        let half_bins = fft_size / 2;
        let hann: Vec<f32> = (0..fft_size)
            .map(|i| 0.5 * (1.0 - (std::f32::consts::TAU * i as f32 / (fft_size - 1) as f32).cos()))
            .collect();
        let inv_fft_norm = 2.0 / (fft_size as f32 * 0.5);

        let nyquist = (audio.sample_rate.max(1000) as f32) * 0.5;
        // 鸟类鸣声主要集中在 0–12 kHz，高采样率文件聚焦 12 kHz 以下让声纹纹路更清晰
        let max_display_hz = nyquist.min(12_000.0);
        let max_bin = ((max_display_hz / nyquist) * half_bins as f32)
            .round()
            .clamp(2.0, half_bins as f32) as usize;

        let mut db_grid = vec![-120.0f32; plot_w * spec_h];
        let mut re = vec![0.0f32; fft_size];
        let mut im = vec![0.0f32; fft_size];
        let mut peak_db = -120.0f32;
        let max_start = n_samples.saturating_sub(fft_size);

        for col in 0..plot_w {
            let start = if plot_w <= 1 {
                0
            } else {
                (u128::from(max_start as u64) * u128::from(col as u64)
                    / u128::from((plot_w - 1) as u64)) as usize
            };
            for i in 0..fft_size {
                let s = audio.samples.get(start + i).copied().unwrap_or(0.0);
                re[i] = s * hann[i];
                im[i] = 0.0;
            }
            fft_in_place(&mut re, &mut im);

            for row in 0..spec_h {
                // 自下而上（底 = 0 Hz，顶 = max_display_hz）
                let freq_frac = 1.0 - (row as f32 / (spec_h.saturating_sub(1).max(1)) as f32);
                let bin_f = freq_frac * (max_bin - 1) as f32;
                let b0 = (bin_f.floor() as usize).min(half_bins - 1);
                let b1 = (b0 + 1).min(half_bins - 1);
                let frac = bin_f - b0 as f32;
                let mag0 = (re[b0] * re[b0] + im[b0] * im[b0]).sqrt() * inv_fft_norm;
                let mag1 = (re[b1] * re[b1] + im[b1] * im[b1]).sqrt() * inv_fft_norm;
                let mag = mag0 * (1.0 - frac) + mag1 * frac;
                let db = 20.0 * (mag + 1e-6).log10();
                if db > peak_db {
                    peak_db = db;
                }
                db_grid[col * spec_h + row] = db;
            }
        }

        // 动态范围窗口 [ref_peak - 68 dB, ref_peak]，静音兜底避免放大本底噪声
        let ref_peak = peak_db.max(-42.0);
        let floor_db = ref_peak - 68.0;
        let span_db = (ref_peak - floor_db).max(1.0);

        for col in 0..plot_w {
            let x = plot_x0 + col as u32;
            let base = col * spec_h;
            for row in 0..spec_h {
                let norm = ((db_grid[base + row] - floor_db) / span_db).clamp(0.0, 1.0);
                let curved = norm.powf(0.88);
                img.put_pixel(x, spec_y0 + row as u32, spectrogram_color(curved));
            }
        }

        // 高分辨率视图叠加轻量频率刻度线（每 2 kHz）与标签
        let step_hz = if max_display_hz >= 8_000.0 {
            2_000.0f32
        } else {
            1_000.0f32
        };
        let mut hz = step_hz;
        while hz < max_display_hz - 200.0 {
            let frac = hz / max_display_hz;
            let y = spec_y1.saturating_sub((frac * spec_h as f32).round() as u32);
            if y > spec_y0 + 4 && y + 4 < spec_y1 {
                draw_dashed_hline(&mut img, plot_x0, plot_x1, y, Rgb([52, 60, 74]), 4, 8);
                if w >= 520 {
                    let label = format!("{}K", (hz / 1000.0).round() as u32);
                    draw_text_pill(
                        &mut img,
                        plot_x0 + 4,
                        y.saturating_sub(5),
                        &label,
                        1,
                        Rgb([188, 198, 212]),
                        Rgb([15, 19, 26]),
                    );
                }
            }
            hz += step_hz;
        }
    }

    // 外框 1px 细描边
    draw_rect_outline(
        &mut img,
        plot_x0,
        wave_y0,
        plot_x1,
        spec_y1,
        Rgb([36, 46, 60]),
    );

    // 高分辨率下左上角轻标 `WAVE / STFT`，右上角标采样率与时长
    if w >= 520 {
        draw_text_pill(
            &mut img,
            plot_x0 + 6,
            wave_y0 + 5,
            "WAVEFORM",
            1,
            Rgb([145, 224, 215]),
            Rgb([14, 22, 28]),
        );
        let dur = MediaInfo::format_duration_ms(audio.duration_ms);
        let sr_khz = if audio.sample_rate % 1000 == 0 {
            format!("{}KHZ", audio.sample_rate / 1000)
        } else {
            format!("{:.1}KHZ", audio.sample_rate as f32 / 1000.0)
        };
        let tag = format!("{sr_khz} {dur}");
        let tw = measure_text_width(&tag, 1) + 8;
        draw_text_pill(
            &mut img,
            plot_x1.saturating_sub(tw + 6),
            wave_y0 + 5,
            &tag,
            1,
            Rgb([214, 222, 232]),
            Rgb([18, 24, 33]),
        );
    }

    img
}

/// 渲染双视图「波形 + STFT 频谱图」并编码为 PNG 字节。
pub fn render_audio_waveform_spectrogram_png(
    audio: &DecodedAudio,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, MediaPreviewError> {
    let img = render_audio_waveform_spectrogram_image(audio, width, height);
    encode_rgb8_png(&img)
}

// ============================================================================
// 5. 纯 Rust 降级海报卡（无 ffmpeg 或无法解码时的优雅呈现）
// ============================================================================

/// 渲染暗房风格视频海报降级卡（无 `ffmpeg` 或视频抽帧失败时使用）。
pub fn render_video_fallback_card_png(
    width: u32,
    height: u32,
    ext_label: &str,
    info: Option<&MediaInfo>,
) -> Result<Vec<u8>, MediaPreviewError> {
    let w = width.max(120);
    let h = height.max(90);
    let mut img = RgbImage::new(w, h);

    // 暗房微妙纵向渐变背景
    for y in 0..h {
        let f = y as f32 / h.max(1) as f32;
        let r = (18.0 + f * 10.0) as u8;
        let g = (22.0 + f * 11.0) as u8;
        let b = (28.0 + f * 14.0) as u8;
        for x in 0..w {
            img.put_pixel(x, y, Rgb([r, g, b]));
        }
    }

    // 顶部与底部暗房胶片齿孔装饰带
    let band_h = (h / 14).clamp(10, 24);
    fill_rect(&mut img, 0, 0, w, band_h, Rgb([12, 14, 18]));
    fill_rect(&mut img, 0, h - band_h, w, h, Rgb([12, 14, 18]));
    draw_hline(&mut img, 0, w, band_h, Rgb([42, 50, 62]));
    draw_hline(
        &mut img,
        0,
        w,
        h.saturating_sub(band_h + 1),
        Rgb([42, 50, 62]),
    );

    let hole_w = (band_h as f32 * 0.9) as u32;
    let hole_h = (band_h as f32 * 0.45).max(4.0) as u32;
    let hole_step = (hole_w * 2).max(16);
    let mut hx = 10u32;
    while hx + hole_w < w {
        let top_y = (band_h - hole_h) / 2;
        let bot_y = h - band_h + top_y;
        fill_rect(
            &mut img,
            hx,
            top_y,
            hx + hole_w,
            top_y + hole_h,
            Rgb([30, 36, 46]),
        );
        fill_rect(
            &mut img,
            hx,
            bot_y,
            hx + hole_w,
            bot_y + hole_h,
            Rgb([30, 36, 46]),
        );
        hx += hole_step;
    }

    // 居中圆形播放徽标
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.48;
    let radius = (w.min(h) as f32 * 0.14).clamp(22.0, 56.0);
    draw_filled_circle(&mut img, cx, cy, radius, Rgb([30, 38, 48]));
    draw_circle_ring(&mut img, cx, cy, radius, 1.8, Rgb([110, 178, 168]));
    draw_play_triangle(
        &mut img,
        cx + radius * 0.08,
        cy,
        radius * 0.42,
        Rgb([235, 242, 246]),
    );

    let scale = if w >= 800 { 2u32 } else { 1u32 };
    // 左上角格式胶囊
    let fmt_tag = if ext_label.trim().is_empty() {
        "VIDEO".to_string()
    } else {
        ext_label.trim().to_ascii_uppercase()
    };
    draw_text_pill(
        &mut img,
        14,
        band_h + 10,
        &fmt_tag,
        scale,
        Rgb([232, 238, 244]),
        Rgb([24, 30, 38]),
    );

    // 底部信息行（分辨率 / 编码）与右下角时长徽标
    let mut sub_parts = Vec::new();
    if let Some(meta) = info {
        if let (Some(vw), Some(vh)) = (meta.width, meta.height) {
            sub_parts.push(format!("{vw}X{vh}"));
        }
        if let Some(codec) = meta.codec.as_deref() {
            sub_parts.push(codec.to_ascii_uppercase());
        }
    }
    let sub_line = if sub_parts.is_empty() {
        "VIDEO CLIP".to_string()
    } else {
        sub_parts.join("  ")
    };
    let sub_w = measure_text_width(&sub_line, scale);
    let sub_x = (w.saturating_sub(sub_w)) / 2;
    let sub_y = (cy + radius + (12 * scale) as f32).min((h - band_h - 14 * scale) as f32) as u32;
    draw_text(
        &mut img,
        sub_x,
        sub_y,
        &sub_line,
        scale,
        Rgb([166, 178, 194]),
    );

    if let Some(dur) = info.and_then(MediaInfo::formatted_duration) {
        let pill_w = measure_text_width(&dur, scale) + 10;
        let pill_h = 7 * scale + 6;
        draw_text_pill(
            &mut img,
            w.saturating_sub(pill_w + 14),
            h.saturating_sub(band_h + pill_h + 10),
            &dur,
            scale,
            Rgb([242, 246, 250]),
            Rgb([16, 20, 26]),
        );
    }

    encode_rgb8_png(&img)
}

/// 渲染暗房风格音频元数据降级卡（压缩音频且无 `ffmpeg` 时使用）。
pub fn render_audio_fallback_card_png(
    width: u32,
    height: u32,
    ext_label: &str,
    info: Option<&MediaInfo>,
) -> Result<Vec<u8>, MediaPreviewError> {
    let w = width.max(120);
    let h = height.max(90);
    let mut img = RgbImage::new(w, h);

    for y in 0..h {
        let f = y as f32 / h.max(1) as f32;
        let r = (13.0 + f * 8.0) as u8;
        let g = (17.0 + f * 12.0) as u8;
        let b = (23.0 + f * 15.0) as u8;
        for x in 0..w {
            img.put_pixel(x, y, Rgb([r, g, b]));
        }
    }

    // 居中对称声波柱状图装饰
    let bar_count = 36u32;
    let total_bars_w = (w as f32 * 0.68) as u32;
    let bar_stride = (total_bars_w / bar_count).max(3);
    let bar_w = (bar_stride * 55 / 100).max(2);
    let start_x = (w.saturating_sub(bar_count * bar_stride)) / 2;
    let mid_y = (h as f32 * 0.47) as u32;
    let max_bar_half = (h as f32 * 0.22).max(12.0);

    draw_hline(
        &mut img,
        start_x.saturating_sub(8),
        (start_x + bar_count * bar_stride + 8).min(w),
        mid_y,
        Rgb([36, 52, 64]),
    );
    for i in 0..bar_count {
        let t = i as f32 / (bar_count - 1) as f32;
        let env = (t * std::f32::consts::PI).sin();
        let mod1 = (t * 17.0).sin().abs() * 0.65 + 0.35;
        let mod2 = (t * 9.0 + 0.8).cos().abs() * 0.45 + 0.55;
        let half_h = (max_bar_half * env * mod1 * mod2).max(3.0) as u32;
        let x0 = start_x + i * bar_stride;
        let x1 = (x0 + bar_w).min(w);
        let color = if env > 0.65 {
            Rgb([112, 224, 210])
        } else {
            Rgb([58, 146, 142])
        };
        fill_rect(
            &mut img,
            x0,
            mid_y.saturating_sub(half_h),
            x1,
            (mid_y + half_h).min(h),
            color,
        );
    }

    let scale = if w >= 800 { 2u32 } else { 1u32 };
    let fmt_tag = if ext_label.trim().is_empty() {
        "AUDIO".to_string()
    } else {
        ext_label.trim().to_ascii_uppercase()
    };
    draw_text_pill(
        &mut img,
        14,
        14,
        &fmt_tag,
        scale,
        Rgb([145, 232, 220]),
        Rgb([18, 28, 34]),
    );

    let mut sub_parts = Vec::new();
    if let Some(meta) = info {
        if let Some(sr) = meta.sample_rate {
            if sr % 1000 == 0 {
                sub_parts.push(format!("{}KHZ", sr / 1000));
            } else {
                sub_parts.push(format!("{:.1}KHZ", sr as f32 / 1000.0));
            }
        }
        if let Some(ch) = meta.channels {
            sub_parts.push(format!("{ch}CH"));
        }
        if let Some(dur) = meta.formatted_duration() {
            sub_parts.push(dur);
        }
    }
    let sub_line = if sub_parts.is_empty() {
        "BIRD AUDIO".to_string()
    } else {
        sub_parts.join("  ")
    };
    let sub_w = measure_text_width(&sub_line, scale);
    let sub_x = (w.saturating_sub(sub_w)) / 2;
    let sub_y =
        (mid_y as f32 + max_bar_half + (14 * scale) as f32).min((h - 16 * scale) as f32) as u32;
    draw_text(
        &mut img,
        sub_x,
        sub_y,
        &sub_line,
        scale,
        Rgb([176, 192, 206]),
    );

    draw_rect_outline(&mut img, 0, 0, w, h, Rgb([34, 44, 56]));
    encode_rgb8_png(&img)
}

// ============================================================================
// 6. 统一生成与磁盘缓存（视频海报 + 音频波形频谱图）
// ============================================================================

fn extract_video_poster_via_ffmpeg(
    path: &Path,
    width: u32,
    height: u32,
    tools: &FfmpegTools,
    info: Option<&MediaInfo>,
) -> Option<Vec<u8>> {
    let ffmpeg = tools.ffmpeg.as_deref()?;
    let seek_secs = match info.and_then(|i| i.duration_ms) {
        Some(ms) if ms >= 4_000 => ((ms as f64 / 1000.0) * 0.12).clamp(0.5, 3.0),
        Some(ms) if ms >= 1_500 => 0.4,
        _ => 0.0,
    };
    let seek_arg = format!("{seek_secs:.2}");
    let scale_arg =
        format!("scale='min({width},iw)':'min({height},ih)':force_original_aspect_ratio=decrease");
    let path_str = path.to_string_lossy();

    let try_seek = |ss: &str| -> Option<Vec<u8>> {
        let bytes = run_command_with_timeout(
            ffmpeg,
            &[
                "-v",
                "error",
                "-ss",
                ss,
                "-i",
                &path_str,
                "-frames:v",
                "1",
                "-vf",
                &scale_arg,
                "-f",
                "image2pipe",
                "-vcodec",
                "png",
                "-",
            ],
            Duration::from_millis(FFMPEG_TIMEOUT_MS),
        )
        .ok()?;
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && image::load_from_memory(&bytes).is_ok() {
            Some(bytes)
        } else {
            None
        }
    };

    try_seek(&seek_arg).or_else(|| if seek_secs > 0.0 { try_seek("0") } else { None })
}

/// 生成视频海报或音频波形+频谱图 PNG 字节，同时顺带返回探测到的 `MediaInfo`。
pub fn generate_media_preview_png(
    path: &Path,
    kind: MediaKind,
    width: u32,
    height: u32,
    known_info: Option<&MediaInfo>,
) -> Result<(Vec<u8>, Option<MediaInfo>), MediaPreviewError> {
    generate_media_preview_png_with_tools(
        path,
        kind,
        width,
        height,
        known_info,
        &FfmpegTools::detect(),
    )
}

/// 带显式工具集的媒体预览生成入口（支持无 ffmpeg 降级路径单测）。
pub fn generate_media_preview_png_with_tools(
    path: &Path,
    kind: MediaKind,
    width: u32,
    height: u32,
    known_info: Option<&MediaInfo>,
    tools: &FfmpegTools,
) -> Result<(Vec<u8>, Option<MediaInfo>), MediaPreviewError> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    match kind {
        MediaKind::Image => Err(MediaPreviewError::UnsupportedFormat(
            "图片请走标准 ThumbnailCache 管线".into(),
        )),
        MediaKind::Video => {
            let info = known_info
                .cloned()
                .or_else(|| probe_media_info_with_tools(path, MediaKind::Video, tools));
            if let Some(poster_png) =
                extract_video_poster_via_ffmpeg(path, width, height, tools, info.as_ref())
            {
                return Ok((poster_png, info));
            }
            let fallback = render_video_fallback_card_png(width, height, ext, info.as_ref())?;
            Ok((fallback, info))
        }
        MediaKind::Audio => {
            // 1. WAV：纯 Rust 零依赖原生解析（支持未压缩 PCM / IEEE Float）
            if ext.eq_ignore_ascii_case("wav")
                && let Ok(decoded) = parse_wav_file(path)
            {
                let info = Some(decoded.to_media_info());
                let png = render_audio_waveform_spectrogram_png(&decoded, width, height)?;
                return Ok((png, info));
            }

            // 2. 其他音频格式（MP3 / FLAC / M4A / 压缩 WAV）：先探测元数据再借 ffmpeg 提取 PCM
            let info = known_info
                .cloned()
                .or_else(|| probe_media_info_with_tools(path, MediaKind::Audio, tools));
            if let Ok(decoded) = decode_audio_via_ffmpeg(path, tools, info.as_ref()) {
                let merged_info = Some(info.unwrap_or_else(|| decoded.to_media_info()));
                let png = render_audio_waveform_spectrogram_png(&decoded, width, height)?;
                return Ok((png, merged_info));
            }

            // 3. 无 ffmpeg 或无法解码：输出干净的暗房音频元数据卡片
            let fallback = render_audio_fallback_card_png(width, height, ext, info.as_ref())?;
            Ok((fallback, info))
        }
    }
}

/// 媒体预览 PNG 磁盘缓存（存放于 `<thumb_cache_dir>/media/{hash}.png`）。
#[derive(Debug, Clone)]
pub struct MediaPreviewCache {
    cache_dir: PathBuf,
}

impl MediaPreviewCache {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self { cache_dir }
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// 计算确定性缓存文件名（FNV-1a 128-bit 折叠，含路径/文件大小/尺寸/变体）。
    pub fn cache_key(
        &self,
        path: &Path,
        file_size: Option<u64>,
        variant: &str,
        width: u32,
        height: u32,
    ) -> String {
        const CACHE_VERSION: u8 = 1;
        let path_norm = path.to_string_lossy().replace('\\', "/");
        let mut h = MediaHasher::new();
        h.write_u8(CACHE_VERSION);
        h.write_str(variant);
        h.write_str(&path_norm);
        h.write_u32(width);
        h.write_u32(height);
        match file_size {
            Some(sz) => {
                h.write_u8(1);
                h.write_u64(sz);
            }
            None => h.write_u8(0),
        }
        format!("{:016x}.png", h.finish64())
    }

    pub fn expected_path(
        &self,
        path: &Path,
        file_size: Option<u64>,
        variant: &str,
        width: u32,
        height: u32,
    ) -> PathBuf {
        self.cache_dir
            .join(self.cache_key(path, file_size, variant, width, height))
    }

    /// 命中磁盘缓存则直接返回路径（无写盘）。
    pub fn get_cached_path(
        &self,
        path: &Path,
        file_size: Option<u64>,
        variant: &str,
        width: u32,
        height: u32,
    ) -> Option<PathBuf> {
        let p = self.expected_path(path, file_size, variant, width, height);
        p.is_file().then_some(p)
    }

    /// 获取或生成并原子落盘媒体预览 PNG，返回 `(缓存 PNG 路径, 可选新探测到的 MediaInfo)`。
    pub fn get_or_generate(
        &self,
        path: &Path,
        kind: MediaKind,
        file_size: Option<u64>,
        variant: &str,
        width: u32,
        height: u32,
        known_info: Option<&MediaInfo>,
    ) -> Result<(PathBuf, Option<MediaInfo>), MediaPreviewError> {
        self.get_or_generate_with_tools(
            path,
            kind,
            file_size,
            variant,
            width,
            height,
            known_info,
            &FfmpegTools::detect(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn get_or_generate_with_tools(
        &self,
        path: &Path,
        kind: MediaKind,
        file_size: Option<u64>,
        variant: &str,
        width: u32,
        height: u32,
        known_info: Option<&MediaInfo>,
        tools: &FfmpegTools,
    ) -> Result<(PathBuf, Option<MediaInfo>), MediaPreviewError> {
        let target = self.expected_path(path, file_size, variant, width, height);
        if target.is_file() {
            return Ok((target, known_info.cloned()));
        }
        let (png_bytes, info) =
            generate_media_preview_png_with_tools(path, kind, width, height, known_info, tools)?;
        write_file_atomic(&target, &png_bytes)?;
        Ok((target, info))
    }
}

fn write_file_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("media");
    let tmp = path.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&tmp, bytes)?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

struct MediaHasher(u128);

impl MediaHasher {
    const OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

    fn new() -> Self {
        Self(Self::OFFSET_BASIS)
    }
    fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u128::from(b);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }
    fn write_u8(&mut self, v: u8) {
        self.write_bytes(&[v]);
    }
    fn write_u32(&mut self, v: u32) {
        self.write_bytes(&v.to_le_bytes());
    }
    fn write_u64(&mut self, v: u64) {
        self.write_bytes(&v.to_le_bytes());
    }
    fn write_str(&mut self, s: &str) {
        self.write_u64(s.len() as u64);
        self.write_bytes(s.as_bytes());
    }
    fn finish64(self) -> u64 {
        ((self.0 >> 64) as u64) ^ (self.0 as u64)
    }
}

fn encode_rgb8_png(img: &RgbImage) -> Result<Vec<u8>, MediaPreviewError> {
    let mut buf = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img.clone()).write_to(&mut buf, image::ImageFormat::Png)?;
    Ok(buf.into_inner())
}

// ============================================================================
// 7. 轻量纯 Rust 像素绘制与 5×7 位图字体（零外部字体依赖）
// ============================================================================

fn fill_rect(img: &mut RgbImage, x0: u32, y0: u32, x1: u32, y1: u32, color: Rgb<u8>) {
    let (w, h) = img.dimensions();
    let x1 = x1.min(w);
    let y1 = y1.min(h);
    for y in y0.min(h)..y1 {
        for x in x0.min(w)..x1 {
            img.put_pixel(x, y, color);
        }
    }
}

fn draw_hline(img: &mut RgbImage, x0: u32, x1: u32, y: u32, color: Rgb<u8>) {
    let (w, h) = img.dimensions();
    if y >= h {
        return;
    }
    for x in x0.min(w)..x1.min(w) {
        img.put_pixel(x, y, color);
    }
}

fn draw_dashed_hline(
    img: &mut RgbImage,
    x0: u32,
    x1: u32,
    y: u32,
    color: Rgb<u8>,
    dash: u32,
    gap: u32,
) {
    let (w, h) = img.dimensions();
    if y >= h {
        return;
    }
    let period = (dash + gap).max(1);
    for x in x0.min(w)..x1.min(w) {
        if (x - x0) % period < dash {
            let dst = img.get_pixel_mut(x, y);
            dst[0] = ((u16::from(dst[0]) * 3 + u16::from(color[0])) / 4) as u8;
            dst[1] = ((u16::from(dst[1]) * 3 + u16::from(color[1])) / 4) as u8;
            dst[2] = ((u16::from(dst[2]) * 3 + u16::from(color[2])) / 4) as u8;
        }
    }
}

fn draw_rect_outline(img: &mut RgbImage, x0: u32, y0: u32, x1: u32, y1: u32, color: Rgb<u8>) {
    let (w, h) = img.dimensions();
    if x1 <= x0 || y1 <= y0 || x0 >= w || y0 >= h {
        return;
    }
    let rx = x1.min(w) - 1;
    let by = y1.min(h) - 1;
    draw_hline(img, x0, rx + 1, y0, color);
    draw_hline(img, x0, rx + 1, by, color);
    for y in y0..=by {
        img.put_pixel(x0, y, color);
        img.put_pixel(rx, y, color);
    }
}

fn draw_filled_circle(img: &mut RgbImage, cx: f32, cy: f32, r: f32, color: Rgb<u8>) {
    let (w, h) = img.dimensions();
    let x0 = ((cx - r - 1.0).floor().max(0.0)) as u32;
    let x1 = ((cx + r + 1.0).ceil().min(w as f32)) as u32;
    let y0 = ((cy - r - 1.0).floor().max(0.0)) as u32;
    let y1 = ((cy + r + 1.0).ceil().min(h as f32)) as u32;
    for y in y0..y1 {
        for x in x0..x1 {
            let d = ((x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy)) - r;
            if d < 0.75 {
                let alpha = (0.75 - d).clamp(0.0, 1.0);
                blend_pixel(img, x, y, color, alpha);
            }
        }
    }
}

fn draw_circle_ring(img: &mut RgbImage, cx: f32, cy: f32, r: f32, thickness: f32, color: Rgb<u8>) {
    let (w, h) = img.dimensions();
    let half_t = thickness * 0.5;
    let x0 = ((cx - r - half_t - 1.0).floor().max(0.0)) as u32;
    let x1 = ((cx + r + half_t + 1.0).ceil().min(w as f32)) as u32;
    let y0 = ((cy - r - half_t - 1.0).floor().max(0.0)) as u32;
    let y1 = ((cy + r + half_t + 1.0).ceil().min(h as f32)) as u32;
    for y in y0..y1 {
        for x in x0..x1 {
            let dist = ((x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy) - r).abs();
            if dist < half_t + 0.75 {
                let alpha = (half_t + 0.75 - dist).clamp(0.0, 1.0);
                blend_pixel(img, x, y, color, alpha);
            }
        }
    }
}

fn draw_play_triangle(img: &mut RgbImage, cx: f32, cy: f32, size: f32, color: Rgb<u8>) {
    let (w, h) = img.dimensions();
    let p0 = (cx - size * 0.55, cy - size * 0.72);
    let p1 = (cx - size * 0.55, cy + size * 0.72);
    let p2 = (cx + size * 0.80, cy);

    let min_x = p0.0.min(p1.0).min(p2.0).floor().max(0.0) as u32;
    let max_x = p0.0.max(p1.0).max(p2.0).ceil().min(w as f32) as u32;
    let min_y = p0.1.min(p1.1).min(p2.1).floor().max(0.0) as u32;
    let max_y = p0.1.max(p1.1).max(p2.1).ceil().min(h as f32) as u32;

    let edge = |a: (f32, f32), b: (f32, f32), p: (f32, f32)| -> f32 {
        (p.0 - a.0) * (b.1 - a.1) - (p.1 - a.1) * (b.0 - a.0)
    };
    let area = edge(p0, p1, p2);
    if area.abs() < 1e-3 {
        return;
    }

    for y in min_y..max_y {
        for x in min_x..max_x {
            let p = (x as f32 + 0.5, y as f32 + 0.5);
            let e0 = edge(p0, p1, p);
            let e1 = edge(p1, p2, p);
            let e2 = edge(p2, p0, p);
            if (e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0) || (e0 <= 0.0 && e1 <= 0.0 && e2 <= 0.0) {
                img.put_pixel(x, y, color);
            }
        }
    }
}

#[inline]
fn blend_pixel(img: &mut RgbImage, x: u32, y: u32, fg: Rgb<u8>, alpha: f32) {
    let dst = img.get_pixel_mut(x, y);
    let inv = 1.0 - alpha;
    dst[0] = (f32::from(dst[0]) * inv + f32::from(fg[0]) * alpha).round() as u8;
    dst[1] = (f32::from(dst[1]) * inv + f32::from(fg[1]) * alpha).round() as u8;
    dst[2] = (f32::from(dst[2]) * inv + f32::from(fg[2]) * alpha).round() as u8;
}

fn measure_text_width(text: &str, scale: u32) -> u32 {
    let count = text.chars().count() as u32;
    if count == 0 {
        0
    } else {
        count * 6 * scale - scale
    }
}

fn draw_text_pill(
    img: &mut RgbImage,
    x: u32,
    y: u32,
    text: &str,
    scale: u32,
    fg: Rgb<u8>,
    bg: Rgb<u8>,
) {
    let tw = measure_text_width(text, scale);
    let th = 7 * scale;
    let pad_x = 4 * scale.min(2);
    let pad_y = 2 * scale.min(2);
    fill_rect(img, x, y, x + tw + pad_x * 2, y + th + pad_y * 2, bg);
    draw_rect_outline(
        img,
        x,
        y,
        x + tw + pad_x * 2,
        y + th + pad_y * 2,
        Rgb([56, 70, 86]),
    );
    draw_text(img, x + pad_x, y + pad_y, text, scale, fg);
}

fn draw_text(img: &mut RgbImage, x: u32, y: u32, text: &str, scale: u32, color: Rgb<u8>) {
    let (w, h) = img.dimensions();
    let scale = scale.max(1);
    let mut cx = x;
    for ch in text.chars() {
        let rows = glyph_5x7(ch.to_ascii_uppercase());
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5u32 {
                if (bits & (1 << (4 - rx))) != 0 {
                    let px0 = cx + rx * scale;
                    let py0 = y + (ry as u32) * scale;
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let px = px0 + dx;
                            let py = py0 + dy;
                            if px < w && py < h {
                                img.put_pixel(px, py, color);
                            }
                        }
                    }
                }
            }
        }
        cx = cx.saturating_add(6 * scale);
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        '3' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b00001, 0b10001, 0b01110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        ':' => [
            0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000,
        ],
        '.' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100,
        ],
        '-' => [
            0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000,
        ],
        '/' => [
            0b00001, 0b00010, 0b00100, 0b00100, 0b01000, 0b10000, 0b00000,
        ],
        _ => [0; 7],
    }
}

// ============================================================================
// 单元测试
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// 构造标准 16-bit PCM WAV 字节（含可选前置 JUNK 块，测试非连续块跳读）。
    fn synth_pcm16_wav(
        sample_rate: u32,
        channels: u16,
        duration_secs: f32,
        include_junk: bool,
        mut sample_fn: impl FnMut(f32, u16) -> f32,
    ) -> Vec<u8> {
        let frames = (sample_rate as f32 * duration_secs).round() as usize;
        let mut pcm = Vec::with_capacity(frames * usize::from(channels) * 2);
        for f in 0..frames {
            let t = f as f32 / sample_rate as f32;
            for ch in 0..channels {
                let v = sample_fn(t, ch).clamp(-1.0, 1.0);
                let s = (v * 32767.0).round() as i16;
                pcm.extend_from_slice(&s.to_le_bytes());
            }
        }
        let mut body = Vec::new();
        if include_junk {
            // 奇数长度块（5 字节）+ 1 字节零填充，验证 RIFF 偶对齐跳过
            body.extend_from_slice(b"JUNK");
            body.extend_from_slice(&5u32.to_le_bytes());
            body.extend_from_slice(b"hello\0");
        }
        body.extend_from_slice(b"fmt ");
        body.extend_from_slice(&16u32.to_le_bytes());
        body.extend_from_slice(&1u16.to_le_bytes()); // PCM
        body.extend_from_slice(&channels.to_le_bytes());
        body.extend_from_slice(&sample_rate.to_le_bytes());
        let block_align = channels * 2;
        let byte_rate = sample_rate * u32::from(block_align);
        body.extend_from_slice(&byte_rate.to_le_bytes());
        body.extend_from_slice(&block_align.to_le_bytes());
        body.extend_from_slice(&16u16.to_le_bytes());
        body.extend_from_slice(b"data");
        body.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        body.extend_from_slice(&pcm);

        let mut out = Vec::with_capacity(12 + body.len());
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&((4 + body.len()) as u32).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn test_wav_pcm16_parsing_and_chirp_waveform_spectrogram_png() {
        // 构造模拟鸟鸣扫频（1 kHz -> 6 kHz 线性 chirp，双声道 + 前置奇数长度 JUNK 块）
        let wav = synth_pcm16_wav(44_100, 2, 1.2, true, |t, ch| {
            let freq = 1000.0 + 4000.0 * t;
            let amp = if ch == 0 { 0.8 } else { 0.6 };
            amp * (std::f32::consts::TAU * freq * t).sin()
        });

        let decoded = parse_wav_bytes(&wav).expect("合成 PCM16 WAV 应解析成功");
        assert_eq!(decoded.sample_rate, 44_100);
        assert_eq!(decoded.channels, 2);
        assert_eq!(decoded.bit_depth, Some(16));
        assert!((1190..=1210).contains(&decoded.duration_ms));
        assert_eq!(decoded.samples.len(), (44_100.0 * 1.2f32).round() as usize);

        // 渲染双视图波形 + STFT 频谱图并校验 PNG 合法性与非纯黑内容
        let png = render_audio_waveform_spectrogram_png(&decoded, 480, 320)
            .expect("波形+频谱图 PNG 渲染应成功");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let img = image::load_from_memory(&png).unwrap().to_rgb8();
        assert_eq!(img.dimensions(), (480, 320));

        // 校验上方波形区与下方频谱区均有明显非背景能量像素
        let wave_bright = (6..474)
            .flat_map(|x| (6..96).map(move |y| (x, y)))
            .filter(|&(x, y)| {
                let p = img.get_pixel(x, y);
                p[1] > 100 // 青绿波形高亮通道
            })
            .count();
        let spec_bright = (6..474)
            .flat_map(|x| (110..314).map(move |y| (x, y)))
            .filter(|&(x, y)| {
                let p = img.get_pixel(x, y);
                p[0] > 150 // Inferno/Magma 频谱高能暖色通道
            })
            .count();
        assert!(wave_bright > 100, "波形区应绘制清晰峰包络: {wave_bright}");
        assert!(
            spec_bright > 200,
            "频谱区应绘制清晰扫频能量带: {spec_bright}"
        );
    }

    #[test]
    fn test_wav_24bit_and_float32_parsing() {
        // 32-bit IEEE Float WAV
        let sr = 48_000u32;
        let frames = 4800usize; // 0.1s
        let mut pcm = Vec::with_capacity(frames * 4);
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            let v = 0.75 * (std::f32::consts::TAU * 2000.0 * t).sin();
            pcm.extend_from_slice(&v.to_le_bytes());
        }
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&((36 + pcm.len()) as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&sr.to_le_bytes());
        wav.extend_from_slice(&(sr * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&32u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(&pcm);

        let decoded = parse_wav_bytes(&wav).expect("Float32 WAV 应解析成功");
        assert_eq!(decoded.sample_rate, 48_000);
        assert_eq!(decoded.duration_ms, 100);
        assert_eq!(decoded.codec, "PCM Float");
        let peak = decoded.samples.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
        assert!((peak - 0.75).abs() < 0.02);

        // 非法 WAV 应返回清晰错误而非 panic
        assert!(parse_wav_bytes(b"not a wav").is_err());
    }

    #[test]
    fn test_fft_in_place_detects_exact_sine_frequency() {
        let n = 512usize;
        let target_bin = 32usize;
        let mut re: Vec<f32> = (0..n)
            .map(|i| (std::f32::consts::TAU * target_bin as f32 * i as f32 / n as f32).cos())
            .collect();
        let mut im = vec![0.0f32; n];
        fft_in_place(&mut re, &mut im);
        let (peak_bin, _) = (0..n / 2)
            .map(|k| (k, re[k].hypot(im[k])))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        assert_eq!(peak_bin, target_bin);
    }

    #[test]
    fn test_video_and_audio_fallback_cards_without_ffmpeg_and_disk_cache() {
        let dir = TempDir::new().unwrap();
        let cache_dir = TempDir::new().unwrap();
        let cache = MediaPreviewCache::new(cache_dir.path().to_path_buf());
        let no_tools = FfmpegTools::none();

        // 模拟无 ffmpeg 环境下的视频海报降级卡片
        let video_path = dir.path().join("kingfisher.mp4");
        std::fs::write(&video_path, b"dummy mp4").unwrap();
        let v_info = MediaInfo {
            duration_ms: Some(15_200),
            width: Some(1920),
            height: Some(1080),
            codec: Some("H.264".into()),
            ..Default::default()
        };
        let (cached_video_png, _) = cache
            .get_or_generate_with_tools(
                &video_path,
                MediaKind::Video,
                Some(9),
                "thumb",
                MEDIA_THUMB_WIDTH,
                MEDIA_THUMB_HEIGHT,
                Some(&v_info),
                &no_tools,
            )
            .expect("无 ffmpeg 时视频海报降级卡应生成成功");
        assert!(cached_video_png.is_file());
        let dims = crate::thumbnail::read_png_dimensions(&cached_video_png);
        assert_eq!(dims, Some((MEDIA_THUMB_WIDTH, MEDIA_THUMB_HEIGHT)));

        // 无 ffmpeg 环境下压缩音频（mp3）元数据降级卡片
        let mp3_path = dir.path().join("robin.mp3");
        std::fs::write(&mp3_path, b"dummy mp3").unwrap();
        let (cached_mp3_png, _) = cache
            .get_or_generate_with_tools(
                &mp3_path,
                MediaKind::Audio,
                Some(9),
                "thumb",
                MEDIA_THUMB_WIDTH,
                MEDIA_THUMB_HEIGHT,
                None,
                &no_tools,
            )
            .expect("无 ffmpeg 时 MP3 降级卡应生成成功");
        assert!(cached_mp3_png.is_file());

        // 无 ffmpeg 环境下纯 Rust WAV 仍应产出真实波形+频谱图及准确 MediaInfo
        let wav_path = dir.path().join("pitta.wav");
        let wav_bytes = synth_pcm16_wav(48_000, 1, 0.5, false, |t, _| {
            0.7 * (std::f32::consts::TAU * 3200.0 * t).sin()
        });
        std::fs::write(&wav_path, &wav_bytes).unwrap();
        let (cached_wav_png, probed_info) = cache
            .get_or_generate_with_tools(
                &wav_path,
                MediaKind::Audio,
                Some(wav_bytes.len() as u64),
                "preview",
                MEDIA_PREVIEW_WIDTH,
                MEDIA_PREVIEW_HEIGHT,
                None,
                &no_tools,
            )
            .expect("无 ffmpeg 时纯 Rust WAV 应直接生成高分辨率波形+频谱图");
        assert!(cached_wav_png.is_file());
        assert_eq!(
            crate::thumbnail::read_png_dimensions(&cached_wav_png),
            Some((MEDIA_PREVIEW_WIDTH, MEDIA_PREVIEW_HEIGHT))
        );
        let probed = probed_info.expect("应返回 WAV 元数据");
        assert_eq!(probed.sample_rate, Some(48_000));
        assert_eq!(probed.duration_ms, Some(500));
    }

    #[test]
    fn test_parse_ffprobe_json_and_native_playback_plan() {
        let json = br#"{
            "format": { "duration": "14.62", "bit_rate": "12400000" },
            "streams": [
                { "codec_type": "video", "codec_name": "hevc", "width": 3840, "height": 2160 },
                { "codec_type": "audio", "codec_name": "aac", "sample_rate": "48000", "channels": 2 }
            ]
        }"#;
        let info = parse_ffprobe_json(json, MediaKind::Video).expect("应解析 ffprobe JSON");
        assert_eq!(info.duration_ms, Some(14_620));
        assert_eq!(info.width, Some(3840));
        assert_eq!(info.height, Some(2160));
        assert_eq!(info.codec.as_deref(), Some("H.265"));
        assert_eq!(info.bitrate_kbps, Some(12400));
        assert_eq!(info.sample_rate, Some(48_000));
        assert_eq!(info.channels, Some(2));

        let p = Path::new("/field/bird_clip.mp4");
        let linux = plan_native_playback_command(p, TargetOs::Linux);
        assert_eq!(linux.program, "xdg-open");
        assert_eq!(linux.args, vec!["/field/bird_clip.mp4"]);

        let mac = plan_native_playback_command(p, TargetOs::MacOs);
        assert_eq!(mac.program, "open");
        assert_eq!(mac.args, vec!["/field/bird_clip.mp4"]);

        let win = plan_native_playback_command(p, TargetOs::Windows);
        assert_eq!(win.program, "cmd");
        assert_eq!(win.args, vec!["/C", "start", "", "/field/bird_clip.mp4"]);
    }

    #[test]
    fn test_non_image_guards_across_image_only_pipelines() {
        let dir = TempDir::new().unwrap();
        let wav_path = dir.path().join("call.wav");
        std::fs::write(
            &wav_path,
            synth_pcm16_wav(44_100, 1, 0.2, false, |t, _| (t * 2000.0).sin()),
        )
        .unwrap();
        let mp4_path = dir.path().join("clip.mp4");
        std::fs::write(&mp4_path, b"dummy mp4").unwrap();

        let cache = crate::thumbnail::ThumbnailCache::new(dir.path().join("thumbs"));
        let wav_src = photo_domain::SourceFile {
            path: wav_path.clone(),
            format: photo_domain::ImageFormat::Other,
            file_size: Some(std::fs::metadata(&wav_path).unwrap().len()),
        };

        // 1. 常规缩略图管线安全拒绝非图片
        assert!(matches!(
            cache.get_or_generate(&wav_src, 440, None),
            Err(crate::thumbnail::ThumbnailError::UnsupportedMedia(_))
        ));
        assert!(matches!(
            cache.get_or_generate_fast_thumb(&wav_src, 440, None),
            Err(crate::thumbnail::ThumbnailError::UnsupportedMedia(_))
        ));
        assert!(
            crate::thumbnail::decode_image_for_recognition(
                &wav_path,
                &photo_domain::ImageFormat::Other,
                1024
            )
            .is_err()
        );

        // 2. 调整/导出烘焙安全拒绝非图片
        assert!(matches!(
            crate::convert::bake_rgb8(&wav_src, &photo_domain::AdjustParams::default(), None),
            Err(crate::convert::ConvertError::UnsupportedFormat)
        ));

        // 3. 直方图安全拒绝非图片
        assert!(crate::histogram::compute_histogram_from_file(&wav_path).is_err());

        // 4. FolderDb media_info 缓存表读写正常
        let db = crate::folder_db::FolderDb::open_in_dir(dir.path()).unwrap();
        let meta_info = probe_wav_header_file(&wav_path).unwrap();
        db.put_media_info(&wav_path, MediaKind::Audio, &meta_info)
            .unwrap();
        let loaded = db.get_media_info(&wav_path).unwrap().unwrap();
        assert_eq!(loaded.sample_rate, Some(44_100));
        assert_eq!(loaded.duration_ms, Some(200));
    }
}
