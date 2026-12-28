//! 原生多模态媒体与鸟鸣录音工作室桥（`MediaStudioApi` 模块）。
//!
//! 导出项（`#[module]` 自动映射为 JS 小驼峰方法）：
//! - `capabilities()`：检测 `ffmpeg`、`ffprobe` 与可用录音后端（`pw-record`/`parecord`/`ffmpeg`/`arecord`）。
//! - `listInputDevices()`：非阻塞枚举系统麦克风与系统内录（`.monitor` Loopback）音源。
//! - `probeMedia(path)`：纯 Rust 解析 WAV（8/16/24/32-bit PCM & 32-bit Float）或通过 `ffprobe`+`ffmpeg`
//!   探测音视频元数据、96 柱归一化波形包络、`peakDb` 与 300Hz–12kHz 鸟鸣主频 `dominantFreqHz`（带 LRU 缓存）。
//! - `startRecording(requestJson)` / `recordingStatus()` / `pauseRecording()` / `resumeRecording()` / `stopRecording(optionsJson)`：
//!   真实子进程录音与确定性合成鸟鸣（`syntheticTest`）双引擎，支持实时 dBFS VU 表、48 柱滚动波形、暂停冻结计时、
//!   WAV 块头自愈修复、纯 Rust 二阶 Butterworth 高通滤波（切风噪）、-1.0 dBFS 峰值归一化及物种预标注落库。
//! - `captureVideoFrame(requestJson)`：`ffmpeg` 精准视频抓帧入库，自动继承源视频物种识别与 GPS 位置覆写。
//! - `processAudioClip(requestJson)`：A-B 选段裁剪 + 二阶 Butterworth 低切降噪 + -1.0 dBFS 归一化导出新 WAV。
//! - `listPhotoVoiceMemos(photoPath)`：检索指定照片同目录下的伴生声记音频清单。

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{Cursor, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nsh_core::JsonValue;
use nsh_core::prelude::*;
use parking_lot::Mutex;
use photo_domain::ImageFormat;
use serde_json::json;

use crate::clipboard::strip_windows_verbatim_prefix;
use crate::geotag_records::parse_json_param;
use crate::state::with_store;

/// 默认生物声学录音采样率（48 kHz）。
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;
/// `probeMedia` 波形柱数量。
pub const WAVEFORM_PEAK_BARS: usize = 96;
/// `recordingStatus` 实时滚动包络柱数量。
pub const LIVE_PEAK_BARS: usize = 48;
/// `probeMedia` LRU 缓存上限。
const PROBE_CACHE_CAPACITY: usize = 128;
/// `listInputDevices` 外部命令单次超时（毫秒），保证总耗时 <= 1500ms。
const DEVICE_ENUM_TIMEOUT_MS: u64 = 700;
/// `ffprobe` 超时（毫秒）。
const FFPROBE_TIMEOUT_MS: u64 = 5_000;
/// `ffmpeg` 解码/抓帧超时（毫秒）。
const FFMPEG_TIMEOUT_MS: u64 = 12_000;
/// 压缩音视频 PCM 解码最大时长（秒）。
const FFMPEG_PROBE_MAX_SECONDS: u32 = 180;
/// 子进程 stdout 最大读取字节数（防止超大媒体占满内存；180s @ 16kHz s16le 约 5.76MB，放宽至 32MB 以兼容音频裁剪）。
const MAX_SUBPROCESS_STDOUT_BYTES: u64 = 32 * 1024 * 1024;
/// 子进程 stderr 最大读取字节数。
const MAX_SUBPROCESS_STDERR_BYTES: u64 = 64 * 1024;
/// `-1.0 dBFS` 归一化目标线性峰值（`10^(-1/20)`）。
const NORMALIZE_TARGET_PEAK: f32 = 0.891_250_94;

// ============================================================================
// 1. 工具检测、进程超时执行与路径/时间辅助
// ============================================================================

fn find_executable_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    #[cfg(target_os = "windows")]
    let candidates = [
        format!("{name}.exe"),
        format!("{name}.cmd"),
        format!("{name}.bat"),
        name.to_owned(),
    ];
    #[cfg(not(target_os = "windows"))]
    let candidates = [name.to_owned()];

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

#[derive(Debug, Clone)]
struct DetectedTools {
    ffmpeg: Option<PathBuf>,
    ffprobe: Option<PathBuf>,
    pw_record: Option<PathBuf>,
    parecord: Option<PathBuf>,
    arecord: Option<PathBuf>,
}

impl DetectedTools {
    fn detect() -> Self {
        Self {
            ffmpeg: find_executable_in_path("ffmpeg"),
            ffprobe: find_executable_in_path("ffprobe"),
            pw_record: find_executable_in_path("pw-record"),
            parecord: find_executable_in_path("parecord"),
            arecord: find_executable_in_path("arecord"),
        }
    }

    fn record_backends(&self) -> Vec<&'static str> {
        let mut out = Vec::with_capacity(4);
        if self.pw_record.is_some() {
            out.push("pw-record");
        }
        if self.parecord.is_some() {
            out.push("parecord");
        }
        if self.ffmpeg.is_some() {
            out.push("ffmpeg");
        }
        if self.arecord.is_some() {
            out.push("arecord");
        }
        out
    }

    fn best_record_backend(&self) -> &'static str {
        self.record_backends()
            .first()
            .copied()
            .unwrap_or("synthetic")
    }
}

/// 带严格超时与并发管道排空的子进程执行器（防止管道缓冲区写满死锁或僵尸进程）。
fn run_command_with_timeout(
    program: &Path,
    args: &[&str],
    timeout: Duration,
    max_stdout: u64,
) -> Result<Vec<u8>, String> {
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
        .spawn()
        .map_err(|e| format!("无法启动 {}: {e}", program.display()))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_handle = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(pipe) = stdout_pipe {
            let _ = pipe.take(max_stdout).read_to_end(&mut buf);
        }
        buf
    });
    let stderr_handle = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(pipe) = stderr_pipe {
            let _ = pipe
                .take(MAX_SUBPROCESS_STDERR_BYTES)
                .read_to_end(&mut buf);
        }
        buf
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(format!("执行 {} 超时", program.display()));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("等待子进程失败: {e}"));
            }
        }
    };

    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();
    if !status.success() {
        let err_msg = String::from_utf8_lossy(&stderr).trim().to_owned();
        return Err(if err_msg.is_empty() {
            format!("{} 退出码 {:?}", program.display(), status.code())
        } else {
            err_msg
        });
    }
    Ok(stdout)
}

/// 纯安全 Rust 将 Unix 秒时间戳转换为 `(year, month, day, hour, min, sec)`（Howard Hinnant 算法）。
fn civil_datetime_from_unix_secs(unix_secs: u64) -> (i32, u32, u32, u32, u32, u32) {
    let days = (unix_secs / 86_400) as i64;
    let rem = (unix_secs % 86_400) as u32;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
    (year, m, d, hour, min, sec)
}

fn current_timestamp_stamps() -> (String, String) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (y, m, d, hh, mm, ss) = civil_datetime_from_unix_secs(secs);
    (
        format!("{y:04}{m:02}{d:02}_{hh:02}{mm:02}{ss:02}"),
        format!("{hh:02}{mm:02}{ss:02}"),
    )
}

fn sanitize_filename_token(raw: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars() {
        if ch.is_control()
            || matches!(
                ch,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            )
        {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let cleaned = out.trim_matches(|c: char| c == '.' || c.is_whitespace() || c == '_');
    if cleaned.is_empty() {
        fallback.to_owned()
    } else {
        cleaned.to_owned()
    }
}

/// 在 `dir` 下为 `<base_stem>.<ext>` 生成不覆盖已有文件的唯一路径（冲突时追加 `_2`, `_3`, ...）。
fn unique_output_path(dir: &Path, base_stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{base_stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    for idx in 2..10_000u32 {
        let cand = dir.join(format!("{base_stem}_{idx}.{ext}"));
        if !cand.exists() {
            return cand;
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(99_999);
    dir.join(format!("{base_stem}_{nanos}.{ext}"))
}

fn fallback_recordings_dir() -> PathBuf {
    if let Some(xdg_music) = std::env::var_os("XDG_MUSIC_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg_music).join("PittaRecordings");
    }
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from);
    if let Some(home_dir) = home {
        let music_en = home_dir.join("Music");
        if music_en.is_dir() {
            return music_en.join("PittaRecordings");
        }
        let music_zh = home_dir.join("音乐");
        if music_zh.is_dir() {
            return music_zh.join("PittaRecordings");
        }
        return music_en.join("PittaRecordings");
    }
    std::env::temp_dir().join("PittaRecordings")
}

fn read_str_field(val: &JsonValue, keys: &[&str]) -> Option<String> {
    for &k in keys {
        if let Some(s) = val.get(k).and_then(JsonValue::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn read_f64_field(val: &JsonValue, keys: &[&str]) -> Option<f64> {
    for &k in keys {
        if let Some(v) = val.get(k) {
            if v.is_null() {
                continue;
            }
            if let Some(n) = v.as_f64().filter(|f| f.is_finite()) {
                return Some(n);
            }
            if let Some(n) = v
                .as_str()
                .and_then(|s| s.trim().parse::<f64>().ok())
                .filter(|f| f.is_finite())
            {
                return Some(n);
            }
        }
    }
    None
}

fn read_bool_field(val: &JsonValue, keys: &[&str], default: bool) -> bool {
    for &k in keys {
        if let Some(b) = val.get(k).and_then(JsonValue::as_bool) {
            return b;
        }
    }
    default
}

#[inline]
fn round_f64(val: f64, scale: f64) -> f64 {
    if val.is_finite() {
        (val * scale).round() / scale
    } else {
        0.0
    }
}

// ============================================================================
// 2. 音源设备枚举（非阻塞，支持麦克风与系统内录 Monitor）
// ============================================================================

#[derive(Debug, Clone)]
struct InputDeviceEntry {
    id: String,
    label: String,
    is_default: bool,
    backend: String,
}

fn humanize_pulse_source_label(source_id: &str, monitor_index: usize) -> (bool, String) {
    if source_id.ends_with(".monitor") || source_id.contains(".monitor.") {
        let label = if monitor_index == 0 {
            "系统内录 (Monitor)".to_owned()
        } else {
            let short = source_id
                .trim_end_matches(".monitor")
                .rsplit('.')
                .next()
                .unwrap_or(source_id);
            format!("系统内录 (Monitor · {short})")
        };
        return (true, label);
    }
    let lower = source_id.to_ascii_lowercase();
    let suffix = source_id.rsplit('.').next().unwrap_or(source_id);
    let label = if lower.contains("usb") {
        format!("USB 麦克风 ({suffix})")
    } else if lower.contains("bluez") || lower.contains("bluetooth") {
        format!("蓝牙麦克风 ({suffix})")
    } else if lower.contains("analog") || lower.contains("internal") || lower.contains("pci") {
        format!("内置麦克风 ({suffix})")
    } else {
        source_id.to_owned()
    };
    (false, label)
}

/// 解析 `pactl list short sources` 输出行（纯函数，便于单测）。
fn parse_pactl_short_sources(text: &str, backend: &str) -> Vec<InputDeviceEntry> {
    let mut normal_devices = Vec::new();
    let mut monitor_devices = Vec::new();
    let mut monitor_idx = 0usize;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut cols = trimmed.split('\t').filter(|s| !s.trim().is_empty());
        let first = cols.next().unwrap_or("");
        let source_name = if first.chars().all(|c| c.is_ascii_digit()) {
            cols.next().unwrap_or("")
        } else {
            first
        }
        .trim();
        if source_name.is_empty() || source_name == "default" {
            continue;
        }
        let (is_monitor, label) = humanize_pulse_source_label(source_name, monitor_idx);
        let entry = InputDeviceEntry {
            id: source_name.to_owned(),
            label,
            is_default: false,
            backend: backend.to_owned(),
        };
        if is_monitor {
            monitor_idx += 1;
            monitor_devices.push(entry);
        } else {
            normal_devices.push(entry);
        }
    }

    // 真实麦克风在前，系统内录（Monitor）紧随其后，清晰标注供录制在线鸟鸣声对比
    normal_devices.extend(monitor_devices);
    normal_devices
}

/// 解析 `arecord -L` 输出（纯函数，便于单测）。
fn parse_arecord_devices(text: &str) -> Vec<InputDeviceEntry> {
    let mut out = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        if line.starts_with(char::is_whitespace) || line.trim().is_empty() {
            continue;
        }
        let id = line.trim();
        let desc = lines
            .peek()
            .filter(|l| l.starts_with(char::is_whitespace))
            .map(|l| l.trim())
            .unwrap_or("");
        if matches!(id, "null" | "default" | "oss" | "pulse" | "pipewire")
            || id.starts_with("surround")
            || id.starts_with("iec958")
            || id.starts_with("hdmi")
            || id.starts_with("dmix")
        {
            continue;
        }
        if !(id.starts_with("sysdefault")
            || id.starts_with("hw:")
            || id.starts_with("plughw:")
            || id.starts_with("front:"))
        {
            continue;
        }
        let label = if desc.is_empty() {
            format!("ALSA ({id})")
        } else {
            format!("{desc} ({id})")
        };
        out.push(InputDeviceEntry {
            id: id.to_owned(),
            label,
            is_default: false,
            backend: "arecord".to_owned(),
        });
        if out.len() >= 12 {
            break;
        }
    }
    out
}

pub fn list_input_devices_json() -> JsonValue {
    let tools = DetectedTools::detect();
    let best_backend = tools.best_record_backend();
    let mut devices = vec![InputDeviceEntry {
        id: "default".to_owned(),
        label: "系统默认麦克风".to_owned(),
        is_default: true,
        backend: best_backend.to_owned(),
    }];

    let budget_start = Instant::now();
    let mut found_extra = false;

    if let Some(pactl) = find_executable_in_path("pactl") {
        let pulse_backend = if tools.pw_record.is_some() {
            "pw-record"
        } else if tools.parecord.is_some() {
            "parecord"
        } else if tools.ffmpeg.is_some() {
            "ffmpeg"
        } else {
            best_backend
        };
        if let Ok(stdout) = run_command_with_timeout(
            &pactl,
            &["list", "short", "sources"],
            Duration::from_millis(DEVICE_ENUM_TIMEOUT_MS),
            256 * 1024,
        ) {
            let text = String::from_utf8_lossy(&stdout);
            let parsed = parse_pactl_short_sources(&text, pulse_backend);
            if !parsed.is_empty() {
                found_extra = true;
                for item in parsed {
                    if !devices.iter().any(|d| d.id == item.id) {
                        devices.push(item);
                    }
                }
            }
        }
    }

    if !found_extra
        && budget_start.elapsed() < Duration::from_millis(900)
        && let Some(arecord) = tools.arecord.as_deref()
        && let Ok(stdout) = run_command_with_timeout(
            arecord,
            &["-L"],
            Duration::from_millis(600),
            256 * 1024,
        )
    {
        let text = String::from_utf8_lossy(&stdout);
        for item in parse_arecord_devices(&text) {
            if !devices.iter().any(|d| d.id == item.id) {
                devices.push(item);
            }
        }
    }

    let list: Vec<JsonValue> = devices
        .into_iter()
        .map(|d| {
            json!({
                "id": d.id,
                "label": d.label,
                "isDefault": d.is_default,
                "backend": d.backend,
            })
        })
        .collect();

    json!({
        "ok": true,
        "devices": list,
    })
}

// ============================================================================
// 3. 纯 Rust WAV 读写、修复、FFT 主频估计与 Butterworth 高通滤波 DSP
// ============================================================================

#[derive(Debug, Clone, Copy)]
enum WavEncoding {
    PcmU8,
    PcmI16,
    PcmI24,
    PcmI32,
    Float32,
    Float64,
}

#[derive(Debug, Clone, Copy)]
struct ParsedWavHeader {
    encoding: WavEncoding,
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    block_align: u16,
    data_offset: u64,
    data_size: u64,
}

impl ParsedWavHeader {
    fn total_frames(&self) -> u64 {
        if self.block_align == 0 {
            0
        } else {
            self.data_size / u64::from(self.block_align)
        }
    }

    fn duration_sec(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.total_frames() as f64 / f64::from(self.sample_rate)
        }
    }

    fn codec_name(&self) -> &'static str {
        match self.encoding {
            WavEncoding::Float32 | WavEncoding::Float64 => "PCM Float",
            _ => "PCM",
        }
    }

    fn bitrate_kbps(&self) -> Option<u32> {
        let kbps = (u64::from(self.sample_rate)
            * u64::from(self.channels)
            * u64::from(self.bits_per_sample))
            / 1000;
        (kbps > 0).then_some(kbps as u32)
    }
}

fn parse_wav_header<R: std::io::Read + std::io::Seek>(
    reader: &mut R,
) -> Result<ParsedWavHeader, String> {
    let total_len = reader
        .seek(SeekFrom::End(0))
        .map_err(|e| format!("WAV seek 失败: {e}"))?;
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| format!("WAV seek 失败: {e}"))?;
    if total_len < 12 {
        return Err("文件过短，不是有效的 RIFF/WAVE 文件".to_owned());
    }

    let mut riff = [0u8; 12];
    reader
        .read_exact(&mut riff)
        .map_err(|e| format!("读取 RIFF 头失败: {e}"))?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err("文件缺少 RIFF/WAVE 标识".to_owned());
    }

    let mut fmt_info: Option<(WavEncoding, u16, u32, u16, u16)> = None;
    let mut data_span: Option<(u64, u64)> = None;

    let mut pos = 12u64;
    while pos + 8 <= total_len {
        reader
            .seek(SeekFrom::Start(pos))
            .map_err(|e| format!("WAV chunk seek 失败: {e}"))?;
        let mut hdr = [0u8; 8];
        if reader.read_exact(&mut hdr).is_err() {
            break;
        }
        let chunk_id = &hdr[0..4];
        let raw_size = u64::from(u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]));
        let data_start = pos + 8;
        let avail = total_len.saturating_sub(data_start);
        // 兼容录音被中断尚未回填 data chunk size（常见 0 或 0x7FFFFFFF / 0xFFFFFFFF）
        let clamped_size = if chunk_id == b"data" && (raw_size == 0 || raw_size > avail) {
            avail
        } else {
            raw_size.min(avail)
        };

        if chunk_id == b"fmt " {
            if clamped_size < 16 {
                return Err("WAV fmt 块小于 16 字节".to_owned());
            }
            let read_len = (clamped_size as usize).min(64);
            let mut buf = vec![0u8; read_len];
            reader
                .read_exact(&mut buf)
                .map_err(|e| format!("读取 WAV fmt 失败: {e}"))?;

            let mut audio_fmt = u16::from_le_bytes([buf[0], buf[1]]);
            let channels = u16::from_le_bytes([buf[2], buf[3]]);
            let sample_rate = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
            let block_align = u16::from_le_bytes([buf[12], buf[13]]);
            let bits_per_sample = u16::from_le_bytes([buf[14], buf[15]]);

            if audio_fmt == 0xFFFE && buf.len() >= 26 {
                audio_fmt = u16::from_le_bytes([buf[24], buf[25]]);
            }
            if channels == 0 || sample_rate == 0 {
                return Err("WAV 声道数或采样率为 0".to_owned());
            }
            let bytes_per_sample = bits_per_sample / 8;
            let expected_align = channels.saturating_mul(bytes_per_sample);
            let eff_align = if block_align >= expected_align && block_align > 0 {
                block_align
            } else {
                expected_align
            };
            if eff_align == 0 {
                return Err("WAV block_align 为 0".to_owned());
            }

            let encoding = match (audio_fmt, bits_per_sample) {
                (1, 8) => WavEncoding::PcmU8,
                (1, 16) => WavEncoding::PcmI16,
                (1, 24) => WavEncoding::PcmI24,
                (1, 32) => WavEncoding::PcmI32,
                (3, 32) => WavEncoding::Float32,
                (3, 64) => WavEncoding::Float64,
                (f, b) => return Err(format!("不支持的 WAV 编码 format={f}, bits={b}")),
            };
            fmt_info = Some((encoding, channels, sample_rate, bits_per_sample, eff_align));
        } else if chunk_id == b"data" {
            data_span = Some((data_start, clamped_size));
            if fmt_info.is_some() {
                break;
            }
        }

        let padded = raw_size.saturating_add(raw_size & 1);
        pos = match data_start.checked_add(padded) {
            Some(next) if next > pos => next,
            _ => break,
        };
    }

    let (encoding, channels, sample_rate, bits_per_sample, block_align) =
        fmt_info.ok_or_else(|| "WAV 缺少 fmt 块".to_owned())?;
    let (data_offset, data_size) = data_span.ok_or_else(|| "WAV 缺少 data 块".to_owned())?;

    Ok(ParsedWavHeader {
        encoding,
        channels,
        sample_rate,
        bits_per_sample,
        block_align,
        data_offset,
        data_size,
    })
}

#[inline]
fn decode_single_sample(bytes: &[u8], encoding: WavEncoding) -> f32 {
    match encoding {
        WavEncoding::PcmU8 => ((f32::from(bytes[0]) - 128.0) / 128.0).clamp(-1.0, 1.0),
        WavEncoding::PcmI16 => {
            let v = i16::from_le_bytes([bytes[0], bytes[1]]);
            (f32::from(v) / 32_768.0).clamp(-1.0, 1.0)
        }
        WavEncoding::PcmI24 => {
            let b0 = i32::from(bytes[0]);
            let b1 = i32::from(bytes[1]);
            let b2 = i32::from(bytes[2]);
            let signed = ((b0 | (b1 << 8) | (b2 << 16)) << 8) >> 8;
            ((signed as f32) / 8_388_608.0).clamp(-1.0, 1.0)
        }
        WavEncoding::PcmI32 => {
            let v = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            ((v as f64 / 2_147_483_648.0) as f32).clamp(-1.0, 1.0)
        }
        WavEncoding::Float32 => {
            let f = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            if f.is_finite() {
                f.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        }
        WavEncoding::Float64 => {
            let f = f64::from_le_bytes([
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            ]);
            if f.is_finite() {
                (f as f32).clamp(-1.0, 1.0)
            } else {
                0.0
            }
        }
    }
}

/// 解码后的多声道浮点缓冲。
struct MultiChannelPcm {
    sample_rate: u32,
    channels_data: Vec<Vec<f32>>,
}

fn decode_wav_multichannel_from_reader<R: std::io::Read + std::io::Seek>(
    reader: &mut R,
) -> Result<(ParsedWavHeader, MultiChannelPcm), String> {
    let hdr = parse_wav_header(reader)?;
    let ch_count = usize::from(hdr.channels);
    let sample_bytes = usize::from(hdr.bits_per_sample / 8);
    let align = usize::from(hdr.block_align);
    let total_frames = hdr.total_frames() as usize;

    let mut channels_data: Vec<Vec<f32>> = (0..ch_count)
        .map(|_| Vec::with_capacity(total_frames))
        .collect();

    if total_frames > 0 {
        reader
            .seek(SeekFrom::Start(hdr.data_offset))
            .map_err(|e| format!("seek WAV data 失败: {e}"))?;
        let byte_len = total_frames.saturating_mul(align);
        let mut raw = vec![0u8; byte_len];
        let mut read_total = 0usize;
        while read_total < byte_len {
            match reader.read(&mut raw[read_total..]) {
                Ok(0) => break,
                Ok(n) => read_total += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("读取 WAV PCM 数据失败: {e}")),
            }
        }
        let valid_bytes = (read_total / align) * align;
        for frame in raw[..valid_bytes].chunks_exact(align) {
            for (ch, ch_vec) in channels_data.iter_mut().enumerate() {
                let off = ch * sample_bytes;
                if off + sample_bytes <= frame.len() {
                    ch_vec.push(decode_single_sample(
                        &frame[off..off + sample_bytes],
                        hdr.encoding,
                    ));
                }
            }
        }
    }

    Ok((
        hdr,
        MultiChannelPcm {
            sample_rate: hdr.sample_rate,
            channels_data,
        },
    ))
}

fn build_wav_16le_header(sample_rate: u32, channels: u16, data_bytes_len: u32) -> [u8; 44] {
    let block_align = channels.saturating_mul(2);
    let byte_rate = sample_rate.saturating_mul(u32::from(block_align));
    let riff_size = 36u32.saturating_add(data_bytes_len);

    let mut hdr = [0u8; 44];
    hdr[0..4].copy_from_slice(b"RIFF");
    hdr[4..8].copy_from_slice(&riff_size.to_le_bytes());
    hdr[8..12].copy_from_slice(b"WAVE");
    hdr[12..16].copy_from_slice(b"fmt ");
    hdr[16..20].copy_from_slice(&16u32.to_le_bytes());
    hdr[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    hdr[22..24].copy_from_slice(&channels.to_le_bytes());
    hdr[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    hdr[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    hdr[32..34].copy_from_slice(&block_align.to_le_bytes());
    hdr[34..36].copy_from_slice(&16u16.to_le_bytes());
    hdr[36..40].copy_from_slice(b"data");
    hdr[40..44].copy_from_slice(&data_bytes_len.to_le_bytes());
    hdr
}

/// 将多声道浮点采样编码写盘为干净的 16-bit Little-Endian 标准 WAV 文件。
fn write_wav_16le_file(path: &Path, pcm: &MultiChannelPcm) -> Result<u64, String> {
    let channels = pcm.channels_data.len().max(1) as u16;
    let frames = pcm.channels_data.first().map_or(0, Vec::len);
    let data_bytes_len = (frames * usize::from(channels) * 2).min(u32::MAX as usize) as u32;
    let hdr = build_wav_16le_header(pcm.sample_rate, channels, data_bytes_len);

    let mut out = Vec::with_capacity(44 + data_bytes_len as usize);
    out.extend_from_slice(&hdr);
    for i in 0..frames {
        for ch in 0..usize::from(channels) {
            let s = pcm
                .channels_data
                .get(ch)
                .and_then(|v| v.get(i))
                .copied()
                .unwrap_or(0.0);
            let q = (s.clamp(-1.0, 1.0) * 32_767.0)
                .round()
                .clamp(-32_768.0, 32_767.0) as i16;
            out.extend_from_slice(&q.to_le_bytes());
        }
    }

    let mut file = File::create(path).map_err(|e| format!("创建 WAV 文件失败: {e}"))?;
    file.write_all(&out)
        .map_err(|e| format!("写入 WAV 文件失败: {e}"))?;
    file.sync_all()
        .map_err(|e| format!("同步 WAV 文件失败: {e}"))?;
    Ok(out.len() as u64)
}

/// 修复因中断结束的子进程录音 WAV 头（修正 `RIFF` 总长度、`data` 块长度与残缺尾部帧）。
fn repair_wav_chunk_lengths(
    path: &Path,
    fallback_rate: u32,
    fallback_channels: u16,
) -> Result<ParsedWavHeader, String> {
    let meta_len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if meta_len < 44 {
        let hdr = build_wav_16le_header(fallback_rate, fallback_channels.max(1), 0);
        let mut f = File::create(path).map_err(|e| format!("重写空 WAV 头失败: {e}"))?;
        f.write_all(&hdr)
            .map_err(|e| format!("写入空 WAV 头失败: {e}"))?;
        f.sync_all().ok();
    }

    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("打开待修复 WAV 失败: {e}"))?;
    let total_len = file
        .seek(SeekFrom::End(0))
        .map_err(|e| format!("seek 失败: {e}"))?;

    // 查找 data 块头偏移与 fmt block_align
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("seek 失败: {e}"))?;
    let mut riff = [0u8; 12];
    if file.read_exact(&mut riff).is_err() || &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err("录制输出不是有效的 RIFF/WAVE 文件".to_owned());
    }

    let mut block_align: u16 = fallback_channels.max(1) * 2;
    let mut data_hdr_pos: Option<u64> = None;
    let mut pos = 12u64;
    while pos + 8 <= total_len {
        file.seek(SeekFrom::Start(pos)).ok();
        let mut chdr = [0u8; 8];
        if file.read_exact(&mut chdr).is_err() {
            break;
        }
        let cid = &chdr[0..4];
        let csize = u64::from(u32::from_le_bytes([chdr[4], chdr[5], chdr[6], chdr[7]]));
        if cid == b"fmt " && csize >= 16 && pos + 8 + 16 <= total_len {
            let mut fbuf = [0u8; 16];
            if file.read_exact(&mut fbuf).is_ok() {
                let ch = u16::from_le_bytes([fbuf[2], fbuf[3]]).max(1);
                let align = u16::from_le_bytes([fbuf[12], fbuf[13]]);
                let bps = u16::from_le_bytes([fbuf[14], fbuf[15]]).max(8);
                block_align = if align > 0 { align } else { ch * (bps / 8) };
            }
        } else if cid == b"data" {
            data_hdr_pos = Some(pos);
            break;
        }
        let padded = csize.saturating_add(csize & 1);
        pos = match (pos + 8).checked_add(padded) {
            Some(n) if n > pos => n,
            _ => break,
        };
    }

    if let Some(dpos) = data_hdr_pos {
        let data_start = dpos + 8;
        let raw_payload = total_len.saturating_sub(data_start);
        let align_u64 = u64::from(block_align.max(1));
        let aligned_payload = (raw_payload / align_u64) * align_u64;
        let final_file_len = data_start + aligned_payload;
        if final_file_len < total_len {
            let _ = file.set_len(final_file_len);
        }
        let riff_size = final_file_len
            .saturating_sub(8)
            .min(u64::from(u32::MAX)) as u32;
        let data_size = aligned_payload.min(u64::from(u32::MAX)) as u32;

        file.seek(SeekFrom::Start(4))
            .map_err(|e| format!("seek RIFF size 失败: {e}"))?;
        file.write_all(&riff_size.to_le_bytes())
            .map_err(|e| format!("回填 RIFF size 失败: {e}"))?;
        file.seek(SeekFrom::Start(dpos + 4))
            .map_err(|e| format!("seek data size 失败: {e}"))?;
        file.write_all(&data_size.to_le_bytes())
            .map_err(|e| format!("回填 data size 失败: {e}"))?;
        file.sync_all().ok();
    }

    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("seek 失败: {e}"))?;
    parse_wav_header(&mut file)
}

/// 纯 Rust 二阶 Butterworth 高通滤波器（双线性变换预扭曲 Direct Form II Transposed）。
#[derive(Debug, Clone, Copy)]
struct ButterworthHighPass2 {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl ButterworthHighPass2 {
    fn new(cutoff_hz: f64, sample_rate: u32) -> Self {
        let fs = f64::from(sample_rate.max(100));
        let fc = cutoff_hz.clamp(10.0, fs * 0.45);
        let k = (std::f64::consts::PI * fc / fs).tan();
        let k2 = k * k;
        let sqrt2 = std::f64::consts::SQRT_2;
        let norm = 1.0 / (1.0 + sqrt2 * k + k2);
        Self {
            b0: norm,
            b1: -2.0 * norm,
            b2: norm,
            a1: 2.0 * (k2 - 1.0) * norm,
            a2: (1.0 - sqrt2 * k + k2) * norm,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process_sample(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    fn apply_in_place(&mut self, samples: &mut [f32], sample_rate: u32) {
        if samples.is_empty() {
            return;
        }
        // 使用 C^1 连续奇对称反射预热滤波器内部状态，彻底消除起点阶跃瞬态尖峰
        let warmup = samples.len().min((sample_rate as usize / 10).max(64));
        let x0 = f64::from(samples[0]);
        for idx in (1..warmup).rev() {
            let reflected = (2.0 * x0 - f64::from(samples[idx])).clamp(-1.5, 1.5);
            let _ = self.process_sample(reflected);
        }
        for s in samples.iter_mut() {
            let y = self.process_sample(f64::from(*s));
            *s = (y as f32).clamp(-1.0, 1.0);
        }
    }
}

fn apply_dsp_in_place(pcm: &mut MultiChannelPcm, high_pass_hz: Option<f64>, normalize: bool) {
    if let Some(fc) = high_pass_hz.filter(|&hz| hz > 0.0) {
        let sr = pcm.sample_rate;
        for ch in &mut pcm.channels_data {
            let mut hp = ButterworthHighPass2::new(fc, sr);
            hp.apply_in_place(ch, sr);
        }
    }
    if normalize {
        let mut max_abs = 0.0f32;
        for ch in &pcm.channels_data {
            for &s in ch {
                let a = s.abs();
                if a > max_abs {
                    max_abs = a;
                }
            }
        }
        if max_abs > 1e-5 {
            let gain = NORMALIZE_TARGET_PEAK / max_abs;
            for ch in &mut pcm.channels_data {
                for s in ch.iter_mut() {
                    *s = (*s * gain).clamp(-1.0, 1.0);
                }
            }
        }
    }
}

/// 原地基-2 Cooley-Tukey FFT（长度须为 2 的幂）。
fn fft_radix2_in_place(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    if n <= 1 || !n.is_power_of_two() || n != im.len() {
        return;
    }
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
    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let angle = -std::f32::consts::TAU / (len as f32);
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

/// 在 `300 Hz ..= 12000 Hz` 鸟鸣频段内基于高能量帧 2048 点 Hann-STFT + 抛物线插值估计主频（Hz）。
pub fn estimate_dominant_bird_freq_hz(mono: &[f32], sample_rate: u32) -> Option<f64> {
    const FFT_N: usize = 2048;
    if mono.len() < 64 || sample_rate < 800 {
        return None;
    }
    let min_hz = 300.0_f64;
    let max_hz = 12_000.0_f64.min(f64::from(sample_rate) * 0.48);
    if max_hz <= min_hz {
        return None;
    }

    let bin_hz = f64::from(sample_rate) / (FFT_N as f64);
    let k_min = ((min_hz / bin_hz).ceil() as usize).max(1);
    let k_max = ((max_hz / bin_hz).floor() as usize).min(FFT_N / 2 - 1);
    if k_min > k_max {
        return None;
    }

    let mut power_acc = vec![0.0f64; FFT_N / 2];
    let mut re = vec![0.0f32; FFT_N];
    let mut im = vec![0.0f32; FFT_N];

    if mono.len() <= FFT_N {
        let len = mono.len();
        let mut energy = 0.0f64;
        for (i, &s) in mono.iter().enumerate() {
            let w = 0.5 * (1.0 - (std::f32::consts::TAU * (i as f32) / ((len - 1).max(1) as f32)).cos());
            re[i] = s * w;
            energy += f64::from(s) * f64::from(s);
        }
        if energy <= 1e-10 {
            return None;
        }
        fft_radix2_in_place(&mut re, &mut im);
        for k in k_min.saturating_sub(1)..=(k_max + 1).min(FFT_N / 2 - 1) {
            power_acc[k] += f64::from(re[k]).powi(2) + f64::from(im[k]).powi(2);
        }
    } else {
        let span = mono.len() - FFT_N;
        let max_candidates = 192usize;
        let hop = (span / max_candidates).max(512);
        let mut candidates: Vec<(f64, usize)> = Vec::new();
        let mut start = 0usize;
        while start + FFT_N <= mono.len() {
            let slice = &mono[start..start + FFT_N];
            // 一阶差分能量：天然抑制 DC 与 <150Hz 风噪低频隆隆声，锁定高频鸟鸣脉冲帧
            let mut hf_energy = 0.0f64;
            let mut prev = slice[0];
            for &s in &slice[1..] {
                let d = f64::from(s - prev);
                hf_energy += d * d;
                prev = s;
            }
            if hf_energy > 1e-9 {
                candidates.push((hf_energy, start));
            }
            start += hop;
        }
        if candidates.is_empty() {
            return None;
        }
        candidates.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let top_n = candidates.len().min(24);

        let hann: Vec<f32> = (0..FFT_N)
            .map(|i| {
                0.5 * (1.0 - (std::f32::consts::TAU * (i as f32) / ((FFT_N - 1) as f32)).cos())
            })
            .collect();

        for &(_, offset) in &candidates[..top_n] {
            let slice = &mono[offset..offset + FFT_N];
            for i in 0..FFT_N {
                re[i] = slice[i] * hann[i];
                im[i] = 0.0;
            }
            fft_radix2_in_place(&mut re, &mut im);
            for k in k_min.saturating_sub(1)..=(k_max + 1).min(FFT_N / 2 - 1) {
                power_acc[k] += f64::from(re[k]).powi(2) + f64::from(im[k]).powi(2);
            }
        }
    }

    let mut best_k = k_min;
    let mut best_p = 0.0f64;
    for (k, &p) in power_acc.iter().enumerate().take(k_max + 1).skip(k_min) {
        if p > best_p {
            best_p = p;
            best_k = k;
        }
    }
    if best_p <= 1e-10 {
        return None;
    }

    let delta = if best_k > 0 && best_k + 1 < power_acc.len() {
        let m0 = power_acc[best_k - 1].sqrt();
        let m1 = power_acc[best_k].sqrt();
        let m2 = power_acc[best_k + 1].sqrt();
        let denom = m0 - 2.0 * m1 + m2;
        if denom.abs() > 1e-12 {
            (0.5 * (m0 - m2) / denom).clamp(-0.5, 0.5)
        } else {
            0.0
        }
    } else {
        0.0
    };

    let freq_hz = ((best_k as f64 + delta) * bin_hz).clamp(min_hz, max_hz);
    Some(round_f64(freq_hz, 10.0))
}

/// 从单声道采样计算指定柱数（如 96 柱）的 `0.0..=1.0` 归一化波形包络与线性峰值。
fn compute_waveform_peaks_and_max(mono: &[f32], bar_count: usize) -> (Vec<f64>, f32) {
    if bar_count == 0 {
        return (Vec::new(), 0.0);
    }
    if mono.is_empty() {
        return (vec![0.0; bar_count], 0.0);
    }
    let mut raw_bars = vec![0.0f32; bar_count];
    let mut global_max = 0.0f32;
    let total = mono.len();

    for (bar_idx, slot) in raw_bars.iter_mut().enumerate() {
        let start = (bar_idx * total) / bar_count;
        let end = (((bar_idx + 1) * total) / bar_count).max(start + 1).min(total);
        let mut bucket_max = 0.0f32;
        for &s in &mono[start..end] {
            let a = s.abs();
            if a > bucket_max {
                bucket_max = a;
            }
        }
        if bucket_max > global_max {
            global_max = bucket_max;
        }
        *slot = bucket_max;
    }

    let denom = global_max.max(0.02);
    let normalized = raw_bars
        .into_iter()
        .map(|v| round_f64(f64::from((v / denom).clamp(0.0, 1.0)), 10_000.0))
        .collect();
    (normalized, global_max)
}

#[inline]
fn linear_peak_to_dbfs(peak: f32) -> Option<f64> {
    if peak <= 0.0 {
        Some(-96.0)
    } else {
        let db = (20.0 * f64::from(peak).log10()).clamp(-96.0, 6.0);
        Some(round_f64(db, 10.0))
    }
}

// ============================================================================
// 4. `probe_media` 与有界 LRU 缓存
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProbeCacheKey {
    path: PathBuf,
    mtime_nanos: u128,
    size: u64,
}

static PROBE_CACHE: LazyLock<Mutex<VecDeque<(ProbeCacheKey, JsonValue)>>> =
    LazyLock::new(|| Mutex::new(VecDeque::with_capacity(PROBE_CACHE_CAPACITY)));

fn make_probe_cache_key(path: &Path) -> Option<ProbeCacheKey> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Some(ProbeCacheKey {
        path: path.to_path_buf(),
        mtime_nanos,
        size: meta.len(),
    })
}

fn invalidate_probe_cache(path: &Path) {
    let mut cache = PROBE_CACHE.lock();
    cache.retain(|(k, _)| k.path != path);
}

fn classify_media_kind_str(path: &Path) -> &'static str {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return "other";
    };
    let lower = ext.trim_start_matches('.').to_ascii_lowercase();
    if ImageFormat::is_video_extension(&lower)
        || matches!(
            lower.as_str(),
            "mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v" | "mts" | "m2ts" | "3gp"
        )
    {
        "video"
    } else if ImageFormat::is_audio_extension(&lower)
        || matches!(
            lower.as_str(),
            "wav" | "mp3" | "flac" | "m4a" | "ogg" | "opus" | "aac" | "wma" | "aiff" | "aif"
        )
    {
        "audio"
    } else {
        "other"
    }
}

fn normalize_codec_label(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "h264" | "avc" | "avc1" => "H.264".to_owned(),
        "hevc" | "h265" | "hvc1" | "hev1" => "H.265".to_owned(),
        "vp9" => "VP9".to_owned(),
        "av1" | "av01" => "AV1".to_owned(),
        "prores" => "ProRes".to_owned(),
        "mjpeg" => "MJPEG".to_owned(),
        "aac" => "AAC".to_owned(),
        "mp3" => "MP3".to_owned(),
        "flac" => "FLAC".to_owned(),
        "opus" => "Opus".to_owned(),
        "vorbis" => "Vorbis".to_owned(),
        "alac" => "ALAC".to_owned(),
        s if s.starts_with("pcm_f") => "PCM Float".to_owned(),
        s if s.starts_with("pcm_") => "PCM".to_owned(),
        other => other.to_ascii_uppercase(),
    }
}

fn parse_rational_fps(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let fps = if let Some((num_s, den_s)) = trimmed.split_once('/') {
        let num: f64 = num_s.trim().parse().ok()?;
        let den: f64 = den_s.trim().parse().ok()?;
        if den <= 0.0 {
            return None;
        }
        num / den
    } else {
        trimmed.parse::<f64>().ok()?
    };
    if fps.is_finite() && (0.1..=1000.0).contains(&fps) {
        Some(round_f64(fps, 100.0))
    } else {
        None
    }
}

#[derive(Default)]
struct FfprobeParsed {
    duration_sec: Option<f64>,
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<f64>,
    video_codec: Option<String>,
    audio_codec: Option<String>,
    sample_rate: Option<u32>,
    channels: Option<u16>,
    bit_depth: Option<u16>,
    bitrate_kbps: Option<u32>,
    has_audio_stream: bool,
}

fn parse_ffprobe_output(json_bytes: &[u8], media_kind: &str) -> Option<FfprobeParsed> {
    let val: JsonValue = serde_json::from_slice(json_bytes).ok()?;
    let mut out = FfprobeParsed::default();

    let parse_u64 = |v: &JsonValue| -> Option<u64> {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
    };
    let parse_f64 = |v: &JsonValue| -> Option<f64> {
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
            .filter(|f| f.is_finite() && *f >= 0.0)
    };

    if let Some(fmt) = val.get("format") {
        out.duration_sec = fmt.get("duration").and_then(parse_f64).map(|d| round_f64(d, 1000.0));
        out.bitrate_kbps = fmt
            .get("bit_rate")
            .and_then(parse_u64)
            .filter(|&b| b > 0)
            .map(|b| (b / 1000) as u32);
    }

    if let Some(streams) = val.get("streams").and_then(JsonValue::as_array) {
        let video_stream = streams.iter().find(|s| {
            let is_video = s.get("codec_type").and_then(JsonValue::as_str) == Some("video");
            let attached_pic = s
                .get("disposition")
                .and_then(|d| d.get("attached_pic"))
                .and_then(JsonValue::as_i64)
                == Some(1);
            is_video && (!attached_pic || media_kind == "video")
        });
        let audio_stream = streams
            .iter()
            .find(|s| s.get("codec_type").and_then(JsonValue::as_str) == Some("audio"));

        if let Some(vs) = video_stream {
            let mut w = vs.get("width").and_then(parse_u64).map(|v| v as u32);
            let mut h = vs.get("height").and_then(parse_u64).map(|v| v as u32);
            let rotated_90 = vs
                .get("tags")
                .and_then(|t| t.get("rotate"))
                .and_then(JsonValue::as_str)
                .and_then(|s| s.trim().parse::<i32>().ok())
                .or_else(|| {
                    vs.get("side_data_list")
                        .and_then(JsonValue::as_array)
                        .and_then(|arr| {
                            arr.iter()
                                .find_map(|d| d.get("rotation").and_then(JsonValue::as_i64))
                                .map(|r| r as i32)
                        })
                })
                .is_some_and(|deg| deg.abs() % 180 == 90);
            if rotated_90 {
                std::mem::swap(&mut w, &mut h);
            }
            out.width = w.filter(|&v| v > 0);
            out.height = h.filter(|&v| v > 0);
            out.fps = vs
                .get("avg_frame_rate")
                .and_then(JsonValue::as_str)
                .and_then(parse_rational_fps)
                .or_else(|| {
                    vs.get("r_frame_rate")
                        .and_then(JsonValue::as_str)
                        .and_then(parse_rational_fps)
                });
            out.video_codec = vs
                .get("codec_name")
                .and_then(JsonValue::as_str)
                .map(normalize_codec_label);
            if out.duration_sec.is_none() {
                out.duration_sec = vs
                    .get("duration")
                    .and_then(parse_f64)
                    .map(|d| round_f64(d, 1000.0));
            }
        }

        if let Some(aus) = audio_stream {
            out.has_audio_stream = true;
            out.audio_codec = aus
                .get("codec_name")
                .and_then(JsonValue::as_str)
                .map(normalize_codec_label);
            out.sample_rate = aus
                .get("sample_rate")
                .and_then(parse_u64)
                .filter(|&v| v > 0)
                .map(|v| v as u32);
            out.channels = aus
                .get("channels")
                .and_then(parse_u64)
                .filter(|&v| v > 0)
                .map(|v| v as u16);
            out.bit_depth = aus
                .get("bits_per_raw_sample")
                .or_else(|| aus.get("bits_per_sample"))
                .and_then(parse_u64)
                .filter(|&v| v > 0 && v <= 64)
                .map(|v| v as u16);
            if out.duration_sec.is_none() {
                out.duration_sec = aus
                    .get("duration")
                    .and_then(parse_f64)
                    .map(|d| round_f64(d, 1000.0));
            }
            if out.bitrate_kbps.is_none() {
                out.bitrate_kbps = aus
                    .get("bit_rate")
                    .and_then(parse_u64)
                    .filter(|&b| b > 0)
                    .map(|b| (b / 1000) as u32);
            }
        }
    }

    Some(out)
}

fn probe_error_json(path_str: &str, media_kind: &str, error: impl Into<String>) -> JsonValue {
    json!({
        "ok": false,
        "path": path_str,
        "mediaKind": media_kind,
        "durationSec": null,
        "width": null,
        "height": null,
        "fps": null,
        "videoCodec": null,
        "audioCodec": null,
        "sampleRate": null,
        "channels": null,
        "bitDepth": null,
        "bitrateKbps": null,
        "dominantFreqHz": null,
        "peakDb": null,
        "waveformPeaks": [],
        "error": error.into(),
    })
}

fn probe_wav_pure_rust(path: &Path, path_str: &str) -> Result<JsonValue, String> {
    let mut file = File::open(path).map_err(|e| format!("打开 WAV 失败: {e}"))?;
    let hdr = parse_wav_header(&mut file)?;
    let total_frames = hdr.total_frames() as usize;
    let align = usize::from(hdr.block_align);
    let ch_count = usize::from(hdr.channels);
    let sample_bytes = usize::from(hdr.bits_per_sample / 8);

    // 上限 180s 全量读取，超长录音等距抽样保证快速响应与 O(1) 内存
    let max_direct_frames = (hdr.sample_rate as usize).saturating_mul(FFMPEG_PROBE_MAX_SECONDS as usize);

    let mut mono_samples: Vec<f32>;
    let mut all_channel_peak = 0.0f32;

    if total_frames == 0 {
        mono_samples = Vec::new();
    } else if total_frames <= max_direct_frames {
        file.seek(SeekFrom::Start(hdr.data_offset))
            .map_err(|e| format!("seek WAV data 失败: {e}"))?;
        let byte_len = total_frames.saturating_mul(align);
        let mut raw = vec![0u8; byte_len];
        let mut read_total = 0usize;
        while read_total < byte_len {
            match file.read(&mut raw[read_total..]) {
                Ok(0) => break,
                Ok(n) => read_total += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("读取 WAV 失败: {e}")),
            }
        }
        let valid_bytes = (read_total / align) * align;
        mono_samples = Vec::with_capacity(valid_bytes / align);
        for frame in raw[..valid_bytes].chunks_exact(align) {
            let mut sum = 0.0f32;
            for ch in 0..ch_count {
                let off = ch * sample_bytes;
                let s = decode_single_sample(&frame[off..off + sample_bytes], hdr.encoding);
                let a = s.abs();
                if a > all_channel_peak {
                    all_channel_peak = a;
                }
                sum += s;
            }
            mono_samples.push((sum / ch_count as f32).clamp(-1.0, 1.0));
        }
    } else {
        let seg_count = WAVEFORM_PEAK_BARS * 2;
        let seg_frames = 2048usize.min(total_frames);
        let max_start = total_frames.saturating_sub(seg_frames);
        let mut raw = vec![0u8; seg_frames * align];
        mono_samples = Vec::with_capacity(seg_count * seg_frames);
        for idx in 0..seg_count {
            let start_frame = (u128::from(max_start as u64) * u128::from(idx as u64)
                / u128::from((seg_count - 1).max(1) as u64)) as u64;
            let byte_off = hdr.data_offset + start_frame * (align as u64);
            if file.seek(SeekFrom::Start(byte_off)).is_err()
                || file.read_exact(&mut raw).is_err()
            {
                break;
            }
            for frame in raw.chunks_exact(align) {
                let mut sum = 0.0f32;
                for ch in 0..ch_count {
                    let off = ch * sample_bytes;
                    let s = decode_single_sample(&frame[off..off + sample_bytes], hdr.encoding);
                    let a = s.abs();
                    if a > all_channel_peak {
                        all_channel_peak = a;
                    }
                    sum += s;
                }
                mono_samples.push((sum / ch_count as f32).clamp(-1.0, 1.0));
            }
        }
    }

    let (waveform_peaks, mono_peak) =
        compute_waveform_peaks_and_max(&mono_samples, WAVEFORM_PEAK_BARS);
    let true_peak = all_channel_peak.max(mono_peak);
    let peak_db = if total_frames == 0 {
        None
    } else {
        linear_peak_to_dbfs(true_peak)
    };
    let dominant_freq_hz = estimate_dominant_bird_freq_hz(&mono_samples, hdr.sample_rate);

    Ok(json!({
        "ok": true,
        "path": path_str,
        "mediaKind": "audio",
        "durationSec": round_f64(hdr.duration_sec(), 1000.0),
        "width": null,
        "height": null,
        "fps": null,
        "videoCodec": null,
        "audioCodec": hdr.codec_name(),
        "sampleRate": hdr.sample_rate,
        "channels": hdr.channels,
        "bitDepth": hdr.bits_per_sample,
        "bitrateKbps": hdr.bitrate_kbps(),
        "dominantFreqHz": dominant_freq_hz,
        "peakDb": peak_db,
        "waveformPeaks": waveform_peaks,
    }))
}

pub fn probe_media_json(raw_path: &str) -> JsonValue {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return probe_error_json("", "other", "媒体文件路径为空");
    }
    let clean_path = strip_windows_verbatim_prefix(PathBuf::from(trimmed));
    let path_str = clean_path.to_string_lossy().into_owned();
    let media_kind = classify_media_kind_str(&clean_path);

    if !clean_path.is_file() {
        return probe_error_json(&path_str, media_kind, format!("文件不存在: {path_str}"));
    }

    let cache_key = make_probe_cache_key(&clean_path);
    if let Some(ref key) = cache_key {
        let mut cache = PROBE_CACHE.lock();
        if let Some(idx) = cache.iter().position(|(k, _)| k == key) {
            let entry = cache.remove(idx).expect("checked index");
            let val = entry.1.clone();
            cache.push_back(entry);
            return val;
        }
    }

    let is_wav = clean_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"));

    let result = if is_wav {
        match probe_wav_pure_rust(&clean_path, &path_str) {
            Ok(val) => val,
            Err(wav_err) => {
                // 若是特殊压缩 WAV（如 ADPCM/GSM），回退 ffprobe + ffmpeg
                probe_via_ffmpeg_suite(&path_str, "audio")
                    .unwrap_or_else(|_| probe_error_json(&path_str, "audio", wav_err))
            }
        }
    } else if media_kind == "video" || media_kind == "audio" {
        match probe_via_ffmpeg_suite(&path_str, media_kind) {
            Ok(val) => val,
            Err(err) => probe_error_json(&path_str, media_kind, err),
        }
    } else {
        json!({
            "ok": true,
            "path": path_str,
            "mediaKind": "other",
            "durationSec": null,
            "width": null,
            "height": null,
            "fps": null,
            "videoCodec": null,
            "audioCodec": null,
            "sampleRate": null,
            "channels": null,
            "bitDepth": null,
            "bitrateKbps": null,
            "dominantFreqHz": null,
            "peakDb": null,
            "waveformPeaks": [],
        })
    };

    if result.get("ok").and_then(JsonValue::as_bool) == Some(true)
        && let Some(key) = cache_key
    {
        let mut cache = PROBE_CACHE.lock();
        cache.retain(|(k, _)| k.path != key.path);
        if cache.len() >= PROBE_CACHE_CAPACITY {
            cache.pop_front();
        }
        cache.push_back((key, result.clone()));
    }

    result
}

fn probe_via_ffmpeg_suite(
    path_str: &str,
    media_kind: &str,
) -> Result<JsonValue, String> {
    let tools = DetectedTools::detect();
    if tools.ffprobe.is_none() && tools.ffmpeg.is_none() {
        return Err("系统未安装 ffprobe / ffmpeg，无法探测压缩音视频".to_owned());
    }

    let mut parsed = FfprobeParsed::default();
    if let Some(ffprobe) = tools.ffprobe.as_deref()
        && let Ok(stdout) = run_command_with_timeout(
            ffprobe,
            &[
                "-v",
                "quiet",
                "-print_format",
                "json",
                "-show_format",
                "-show_streams",
                path_str,
            ],
            Duration::from_millis(FFPROBE_TIMEOUT_MS),
            2 * 1024 * 1024,
        )
        && let Some(p) = parse_ffprobe_output(&stdout, media_kind)
    {
        parsed = p;
    }

    let mut waveform_peaks: Vec<f64> = Vec::new();
    let mut peak_db: Option<f64> = None;
    let mut dominant_freq_hz: Option<f64> = None;

    let should_decode_pcm =
        media_kind == "audio" || parsed.has_audio_stream || tools.ffprobe.is_none();
    if should_decode_pcm
        && let Some(ffmpeg) = tools.ffmpeg.as_deref()
    {
        let cap_str = FFMPEG_PROBE_MAX_SECONDS.to_string();
        let max_pcm_bytes = u64::from(FFMPEG_PROBE_MAX_SECONDS) * 16_000 * 2 + 4096;
        if let Ok(pcm_bytes) = run_command_with_timeout(
            ffmpeg,
            &[
                "-v", "quiet", "-t", &cap_str, "-i", path_str, "-vn", "-ac", "1", "-ar", "16000",
                "-f", "s16le", "-",
            ],
            Duration::from_millis(FFMPEG_TIMEOUT_MS),
            max_pcm_bytes,
        ) {
            let sample_count = pcm_bytes.len() / 2;
            if sample_count > 0 {
                let mut mono = Vec::with_capacity(sample_count);
                for pair in pcm_bytes.chunks_exact(2) {
                    let v = i16::from_le_bytes([pair[0], pair[1]]);
                    mono.push((f32::from(v) / 32_768.0).clamp(-1.0, 1.0));
                }
                let (peaks, max_abs) = compute_waveform_peaks_and_max(&mono, WAVEFORM_PEAK_BARS);
                waveform_peaks = peaks;
                peak_db = linear_peak_to_dbfs(max_abs);
                dominant_freq_hz = estimate_dominant_bird_freq_hz(&mono, 16_000);
                if parsed.duration_sec.is_none()
                    && (sample_count as u32) < FFMPEG_PROBE_MAX_SECONDS * 16_000
                {
                    parsed.duration_sec = Some(round_f64(sample_count as f64 / 16_000.0, 1000.0));
                }
                if parsed.sample_rate.is_none() {
                    parsed.sample_rate = Some(16_000);
                }
                if parsed.channels.is_none() {
                    parsed.channels = Some(1);
                }
            }
        }
    }

    Ok(json!({
        "ok": true,
        "path": path_str,
        "mediaKind": media_kind,
        "durationSec": parsed.duration_sec,
        "width": parsed.width,
        "height": parsed.height,
        "fps": parsed.fps,
        "videoCodec": parsed.video_codec,
        "audioCodec": parsed.audio_codec,
        "sampleRate": parsed.sample_rate,
        "channels": parsed.channels,
        "bitDepth": parsed.bit_depth,
        "bitrateKbps": parsed.bitrate_kbps,
        "dominantFreqHz": dominant_freq_hz,
        "peakDb": peak_db,
        "waveformPeaks": waveform_peaks,
    }))
}

// ============================================================================
// 5. 录音会话管理（合成 3.8kHz 脉冲鸟鸣 & 真实音频采集子进程）
// ============================================================================

enum RecordingBackendHandle {
    Synthetic {
        stop_flag: Arc<AtomicBool>,
        paused_flag: Arc<AtomicBool>,
        join_handle: Option<JoinHandle<()>>,
    },
    Process {
        child: Child,
    },
}

struct ActiveRecordingSession {
    session_id: String,
    output_path: PathBuf,
    related_photo_path: Option<String>,
    sample_rate: u32,
    channels: u16,
    started_at: Instant,
    paused_at: Option<Instant>,
    accumulated_paused: Duration,
    last_error: Option<String>,
    handle: RecordingBackendHandle,
}

impl ActiveRecordingSession {
    fn elapsed_ms(&self) -> u64 {
        let now = Instant::now();
        let total = now.saturating_duration_since(self.started_at);
        let extra_paused = self
            .paused_at
            .map(|p| now.saturating_duration_since(p))
            .unwrap_or(Duration::ZERO);
        total
            .saturating_sub(self.accumulated_paused.saturating_add(extra_paused))
            .as_millis() as u64
    }

    fn stop_capture(&mut self) {
        match &mut self.handle {
            RecordingBackendHandle::Synthetic {
                stop_flag,
                paused_flag,
                join_handle,
            } => {
                paused_flag.store(false, Ordering::SeqCst);
                stop_flag.store(true, Ordering::SeqCst);
                if let Some(jh) = join_handle.take() {
                    let _ = jh.join();
                }
            }
            RecordingBackendHandle::Process { child } => {
                let pid = child.id();
                #[cfg(unix)]
                {
                    if self.paused_at.is_some() {
                        send_unix_signal(pid, "-CONT");
                    }
                    send_unix_signal(pid, "-INT");
                }
                let deadline_int = Instant::now() + Duration::from_millis(400);
                while Instant::now() < deadline_int {
                    if matches!(child.try_wait(), Ok(Some(_))) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                #[cfg(unix)]
                {
                    send_unix_signal(pid, "-TERM");
                    let deadline_term = Instant::now() + Duration::from_millis(250);
                    while Instant::now() < deadline_term {
                        if matches!(child.try_wait(), Ok(Some(_))) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(15));
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

impl Drop for ActiveRecordingSession {
    fn drop(&mut self) {
        self.stop_capture();
    }
}

#[cfg(unix)]
fn send_unix_signal(pid: u32, signal_flag: &str) {
    let _ = Command::new("kill")
        .args([signal_flag, &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);
static ACTIVE_RECORDING: LazyLock<Mutex<Option<ActiveRecordingSession>>> =
    LazyLock::new(|| Mutex::new(None));

/// 生成一段逼真的 3.8 kHz 双音节脉冲雀形目鸟鸣采样（峰值约 -3.5 dBFS，主频稳定在 ~3800 Hz）。
fn synthesize_birdsong_chunk_i16(
    out_bytes: &mut Vec<u8>,
    start_frame: u64,
    frame_count: usize,
    sample_rate: u32,
    channels: u16,
    phase: &mut f64,
) {
    out_bytes.clear();
    out_bytes.reserve(frame_count * usize::from(channels) * 2);
    let sr = f64::from(sample_rate.max(8000));

    for idx in 0..frame_count {
        let t_sec = (start_frame + idx as u64) as f64 / sr;
        // 260ms 鸣叫周期：音节 1 (0..90ms) + 音节 2 (115..205ms) + 间隔微弱林间底噪
        let cycle_pos = t_sec % 0.26;
        let (env, inst_freq) = if cycle_pos < 0.090 {
            let u = cycle_pos / 0.090;
            let e = (std::f64::consts::PI * u).sin().powf(0.65);
            // 围绕 3800 Hz 轻微啁啾滑音（3760 -> 3840 Hz，平均能量中心精确位于 3800 Hz）
            (0.66 * e, 3760.0 + 80.0 * u)
        } else if (0.115..0.205).contains(&cycle_pos) {
            let u = (cycle_pos - 0.115) / 0.090;
            let e = (std::f64::consts::PI * u).sin().powf(0.65);
            (0.62 * e, 3840.0 - 80.0 * u)
        } else {
            (0.0025, 3800.0)
        };

        *phase = (*phase + std::f64::consts::TAU * inst_freq / sr) % std::f64::consts::TAU;
        let val = (env * phase.sin()).clamp(-1.0, 1.0);
        let q = (val * 32_767.0).round().clamp(-32_768.0, 32_767.0) as i16;
        let le = q.to_le_bytes();
        for _ in 0..channels {
            out_bytes.extend_from_slice(&le);
        }
    }
}

fn spawn_synthetic_recorder(
    output_path: PathBuf,
    sample_rate: u32,
    channels: u16,
) -> Result<RecordingBackendHandle, String> {
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&output_path)
        .map_err(|e| format!("创建合成录音文件失败: {e}"))?;

    // 先写入标准 WAV 头 + 首段 80ms 鸟鸣脉冲，确保调用返回瞬间文件即具备完整头与可测波形
    let init_frames = ((sample_rate as usize) * 80) / 1000;
    let mut phase = 0.0f64;
    let mut chunk_buf = Vec::new();
    synthesize_birdsong_chunk_i16(
        &mut chunk_buf,
        0,
        init_frames,
        sample_rate,
        channels,
        &mut phase,
    );
    let init_hdr = build_wav_16le_header(sample_rate, channels, chunk_buf.len() as u32);
    file.write_all(&init_hdr)
        .and_then(|()| file.write_all(&chunk_buf))
        .and_then(|()| file.flush())
        .map_err(|e| format!("写入初始合成 WAV 失败: {e}"))?;

    let stop_flag = Arc::new(AtomicBool::new(false));
    let paused_flag = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop_flag);
    let paused_clone = Arc::clone(&paused_flag);

    let join_handle = std::thread::spawn(move || {
        let step_frames = ((sample_rate as usize) * 40 / 1000).max(160);
        let mut written_frames = init_frames as u64;
        let mut total_data_bytes = chunk_buf.len() as u64;
        let mut pcm_buf = Vec::new();

        while !stop_clone.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(40));
            if stop_clone.load(Ordering::Relaxed) {
                break;
            }
            if paused_clone.load(Ordering::Relaxed) {
                continue;
            }
            synthesize_birdsong_chunk_i16(
                &mut pcm_buf,
                written_frames,
                step_frames,
                sample_rate,
                channels,
                &mut phase,
            );
            if file.seek(SeekFrom::End(0)).is_err() || file.write_all(&pcm_buf).is_err() {
                break;
            }
            written_frames += step_frames as u64;
            total_data_bytes += pcm_buf.len() as u64;

            let data_u32 = total_data_bytes.min(u64::from(u32::MAX)) as u32;
            let riff_u32 = 36u32.saturating_add(data_u32);
            if file.seek(SeekFrom::Start(4)).is_ok() {
                let _ = file.write_all(&riff_u32.to_le_bytes());
            }
            if file.seek(SeekFrom::Start(40)).is_ok() {
                let _ = file.write_all(&data_u32.to_le_bytes());
            }
            let _ = file.flush();
        }
        let _ = file.sync_all();
    });

    Ok(RecordingBackendHandle::Synthetic {
        stop_flag,
        paused_flag,
        join_handle: Some(join_handle),
    })
}

fn spawn_real_recorder_process(
    tools: &DetectedTools,
    output_path: &Path,
    device_id: Option<&str>,
    sample_rate: u32,
    channels: u16,
) -> Result<(String, Child), String> {
    let out_str = output_path.to_string_lossy().into_owned();
    let rate_str = sample_rate.to_string();
    let ch_str = channels.to_string();
    let custom_dev = device_id
        .map(str::trim)
        .filter(|d| !d.is_empty() && *d != "default");
    let is_monitor = custom_dev.is_some_and(|d| d.ends_with(".monitor"));

    let mut attempts: Vec<(&'static str, PathBuf, Vec<String>)> = Vec::new();

    // 若录制 `.monitor` 系统内录且装有 parecord，优先用原生识别 `.monitor` 源名的 parecord；
    // pw-record 则剥离 `.monitor` 后配合 `stream.capture.sink=true` 捕获扬声器回路。
    if is_monitor
        && let Some(ref pa) = tools.parecord
        && let Some(dev) = custom_dev
    {
        attempts.push((
            "parecord",
            pa.clone(),
            vec![
                "--file-format=wav".into(),
                "--format=s16le".into(),
                format!("--rate={rate_str}"),
                format!("--channels={ch_str}"),
                format!("--device={dev}"),
                out_str.clone(),
            ],
        ));
    }

    if let Some(ref pw) = tools.pw_record {
        let mut args = vec![
            "--format".into(),
            "s16".into(),
            "--rate".into(),
            rate_str.clone(),
            "--channels".into(),
            ch_str.clone(),
        ];
        if let Some(dev) = custom_dev {
            if let Some(sink_target) = dev.strip_suffix(".monitor") {
                args.push("-P".into());
                args.push("stream.capture.sink=true".into());
                args.push("--target".into());
                args.push(sink_target.to_owned());
            } else {
                args.push("--target".into());
                args.push(dev.to_owned());
            }
        }
        args.push(out_str.clone());
        attempts.push(("pw-record", pw.clone(), args));
    }

    if !is_monitor
        && let Some(ref pa) = tools.parecord
    {
        let mut args = vec![
            "--file-format=wav".into(),
            "--format=s16le".into(),
            format!("--rate={rate_str}"),
            format!("--channels={ch_str}"),
        ];
        if let Some(dev) = custom_dev {
            args.push(format!("--device={dev}"));
        }
        args.push(out_str.clone());
        attempts.push(("parecord", pa.clone(), args));
    }

    if let Some(ref ff) = tools.ffmpeg {
        #[cfg(target_os = "macos")]
        {
            let input_spec = format!(":{}", custom_dev.unwrap_or("0"));
            attempts.push((
                "ffmpeg",
                ff.clone(),
                vec![
                    "-y".into(),
                    "-loglevel".into(),
                    "error".into(),
                    "-f".into(),
                    "avfoundation".into(),
                    "-i".into(),
                    input_spec,
                    "-ac".into(),
                    ch_str.clone(),
                    "-ar".into(),
                    rate_str.clone(),
                    "-c:a".into(),
                    "pcm_s16le".into(),
                    out_str.clone(),
                ],
            ));
        }
        #[cfg(target_os = "windows")]
        {
            let input_spec = format!("audio={}", custom_dev.unwrap_or("default"));
            attempts.push((
                "ffmpeg",
                ff.clone(),
                vec![
                    "-y".into(),
                    "-loglevel".into(),
                    "error".into(),
                    "-f".into(),
                    "dshow".into(),
                    "-i".into(),
                    input_spec,
                    "-ac".into(),
                    ch_str.clone(),
                    "-ar".into(),
                    rate_str.clone(),
                    "-c:a".into(),
                    "pcm_s16le".into(),
                    out_str.clone(),
                ],
            ));
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let pulse_in = custom_dev.unwrap_or("default").to_owned();
            attempts.push((
                "ffmpeg",
                ff.clone(),
                vec![
                    "-y".into(),
                    "-loglevel".into(),
                    "error".into(),
                    "-f".into(),
                    "pulse".into(),
                    "-i".into(),
                    pulse_in,
                    "-ac".into(),
                    ch_str.clone(),
                    "-ar".into(),
                    rate_str.clone(),
                    "-c:a".into(),
                    "pcm_s16le".into(),
                    out_str.clone(),
                ],
            ));
            let alsa_in = custom_dev
                .filter(|d| !d.contains("alsa_input") && !d.ends_with(".monitor"))
                .unwrap_or("default")
                .to_owned();
            attempts.push((
                "ffmpeg",
                ff.clone(),
                vec![
                    "-y".into(),
                    "-loglevel".into(),
                    "error".into(),
                    "-f".into(),
                    "alsa".into(),
                    "-i".into(),
                    alsa_in,
                    "-ac".into(),
                    ch_str.clone(),
                    "-ar".into(),
                    rate_str.clone(),
                    "-c:a".into(),
                    "pcm_s16le".into(),
                    out_str.clone(),
                ],
            ));
        }
    }

    if let Some(ref ar) = tools.arecord {
        let mut args = vec![
            "-q".into(),
            "-f".into(),
            "S16_LE".into(),
            "-r".into(),
            rate_str,
            "-c".into(),
            ch_str,
            "-t".into(),
            "wav".into(),
        ];
        if let Some(dev) = custom_dev.filter(|d| !d.contains("alsa_input") && !d.ends_with(".monitor")) {
            args.push("-D".into());
            args.push(dev.to_owned());
        }
        args.push(out_str);
        attempts.push(("arecord", ar.clone(), args));
    }

    let mut last_err = "系统未检测到可用的录音工具（pw-record / parecord / ffmpeg / arecord）".to_owned();
    for (backend_name, bin_path, args) in attempts {
        let mut cmd = Command::new(&bin_path);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        match cmd
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(mut child) => {
                // 短暂观察 45ms，确认采集进程未因无效设备或守护未启动而秒退
                std::thread::sleep(Duration::from_millis(45));
                match child.try_wait() {
                    Ok(None) => return Ok((backend_name.to_owned(), child)),
                    Ok(Some(st)) => {
                        let mut err_buf = String::new();
                        if let Some(mut pipe) = child.stderr.take() {
                            let _ = pipe.read_to_string(&mut err_buf);
                        }
                        let detail = err_buf.trim();
                        last_err = if detail.is_empty() {
                            format!("{backend_name} 启动后立即退出 ({st})")
                        } else {
                            format!("{backend_name} 启动失败: {detail}")
                        };
                    }
                    Err(e) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        last_err = format!("{backend_name} 状态检查失败: {e}");
                    }
                }
            }
            Err(e) => {
                last_err = format!("启动 {backend_name} 失败: {e}");
            }
        }
    }

    Err(last_err)
}

fn should_use_synthetic_capture(
    synthetic_requested: bool,
    has_real_backend: bool,
    env_flag: Option<&str>,
) -> bool {
    synthetic_requested || (!has_real_backend && env_flag == Some("1"))
}

pub fn start_recording_val(params: JsonValue) -> JsonValue {
    let req = match parse_json_param(params) {
        Ok(v) => v,
        Err(e) => return json!({ "ok": false, "error": e }),
    };

    // 检查是否已有正在运行的会话（若旧子进程其实已异常退出则清理后允许新录）
    {
        let mut slot = ACTIVE_RECORDING.lock();
        if let Some(existing) = slot.as_mut() {
            let still_alive = match &mut existing.handle {
                RecordingBackendHandle::Synthetic { .. } => true,
                RecordingBackendHandle::Process { child } => {
                    matches!(child.try_wait(), Ok(None))
                }
            };
            if still_alive {
                return json!({
                    "ok": false,
                    "error": "当前已有正在进行的录音会话，请先停止或保存当前录音",
                });
            }
            *slot = None;
        }
    }

    let output_dir_opt = read_str_field(&req, &["outputDir", "output_dir"]);
    let related_photo_opt = read_str_field(&req, &["relatedPhotoPath", "related_photo_path"]);
    let file_prefix_opt = read_str_field(&req, &["filePrefix", "file_prefix"]);
    let device_id_opt = read_str_field(&req, &["deviceId", "device_id"]);

    let sample_rate = read_f64_field(&req, &["sampleRate", "sample_rate"])
        .map(|v| (v.round() as u32).clamp(16_000, 96_000))
        .unwrap_or(DEFAULT_SAMPLE_RATE);
    let channels = read_f64_field(&req, &["channels"])
        .map(|v| (v.round() as u16).clamp(1, 2))
        .unwrap_or(1);
    let synthetic_req = read_bool_field(&req, &["syntheticTest", "synthetic_test"], false);

    // 目标目录优先级：outputDir -> relatedPhotoPath 父目录 -> State.current_dir -> 系统音乐目录/PittaRecordings
    let target_dir = if let Some(ref dir_s) = output_dir_opt {
        strip_windows_verbatim_prefix(PathBuf::from(dir_s))
    } else if let Some(ref photo_s) = related_photo_opt
        && let Some(parent) = Path::new(photo_s).parent()
        && !parent.as_os_str().is_empty()
    {
        strip_windows_verbatim_prefix(parent.to_path_buf())
    } else if let Some(cur_dir) = with_store(|store| store.read(|s| s.current_dir.clone())) {
        strip_windows_verbatim_prefix(cur_dir)
    } else {
        fallback_recordings_dir()
    };

    if let Err(e) = std::fs::create_dir_all(&target_dir) {
        return json!({
            "ok": false,
            "error": format!("创建录音目标目录失败 ({}): {e}", target_dir.display()),
        });
    }

    let (ymd_hms, hms) = current_timestamp_stamps();
    let base_stem = if let Some(ref photo_s) = related_photo_opt {
        let raw_stem = Path::new(photo_s)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("照片");
        let clean_stem = sanitize_filename_token(raw_stem, "照片");
        format!("{clean_stem}_声记_{hms}")
    } else {
        let prefix = file_prefix_opt
            .as_deref()
            .map(|p| sanitize_filename_token(p, "鸟鸣"))
            .unwrap_or_else(|| "鸟鸣".to_owned());
        format!("{prefix}_{ymd_hms}")
    };

    let output_path = unique_output_path(&target_dir, &base_stem, "wav");
    let tools = DetectedTools::detect();
    let has_real_backend = !tools.record_backends().is_empty();
    let env_synth = std::env::var("PITTA_SYNTHETIC_AUDIO").ok();
    let use_synthetic =
        should_use_synthetic_capture(synthetic_req, has_real_backend, env_synth.as_deref());

    let (backend_name, handle) = if use_synthetic {
        match spawn_synthetic_recorder(output_path.clone(), sample_rate, channels) {
            Ok(h) => ("synthetic".to_owned(), h),
            Err(e) => return json!({ "ok": false, "error": e }),
        }
    } else {
        match spawn_real_recorder_process(
            &tools,
            &output_path,
            device_id_opt.as_deref(),
            sample_rate,
            channels,
        ) {
            Ok((name, child)) => (name, RecordingBackendHandle::Process { child }),
            Err(e) if env_synth.as_deref() == Some("1") => {
                match spawn_synthetic_recorder(output_path.clone(), sample_rate, channels) {
                    Ok(h) => ("synthetic".to_owned(), h),
                    Err(se) => return json!({ "ok": false, "error": format!("{e}; 合成回退失败: {se}") }),
                }
            }
            Err(e) => return json!({ "ok": false, "error": e }),
        }
    };

    let seq = SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
    let session_id = format!("rec_{seq}");
    let out_str = output_path.to_string_lossy().into_owned();

    let session = ActiveRecordingSession {
        session_id: session_id.clone(),
        output_path,
        related_photo_path: related_photo_opt,
        sample_rate,
        channels,
        started_at: Instant::now(),
        paused_at: None,
        accumulated_paused: Duration::ZERO,
        last_error: None,
        handle,
    };

    *ACTIVE_RECORDING.lock() = Some(session);

    json!({
        "ok": true,
        "sessionId": session_id,
        "outputPath": out_str,
        "sampleRate": sample_rate,
        "channels": channels,
        "backend": backend_name,
    })
}

/// 读取活动录音文件末尾 ~96 KB PCM 采样，计算实时 VU dBFS、削波与 48 柱滚动波形。
fn compute_live_recording_metrics(
    path: &Path,
    sample_rate: u32,
    channels: u16,
) -> (u64, f64, f64, f64, bool, Vec<f64>) {
    const TAIL_WINDOW_BYTES: u64 = 96 * 1024;
    let Ok(mut file) = File::open(path) else {
        return (0, -60.0, -60.0, 0.0, false, vec![0.0; LIVE_PEAK_BARS]);
    };
    let Ok(meta) = file.metadata() else {
        return (0, -60.0, -60.0, 0.0, false, vec![0.0; LIVE_PEAK_BARS]);
    };
    let total_bytes = meta.len();
    if total_bytes <= 44 {
        return (
            total_bytes,
            -60.0,
            -60.0,
            0.0,
            false,
            vec![0.0; LIVE_PEAK_BARS],
        );
    }

    let frame_bytes = u64::from(channels.max(1)) * 2;
    let pcm_avail = total_bytes - 44;
    let raw_tail_len = pcm_avail.min(TAIL_WINDOW_BYTES);
    let aligned_tail_len = (raw_tail_len / frame_bytes) * frame_bytes;
    if aligned_tail_len == 0 {
        return (
            total_bytes,
            -60.0,
            -60.0,
            0.0,
            false,
            vec![0.0; LIVE_PEAK_BARS],
        );
    }

    let start_pos = total_bytes - aligned_tail_len;
    let start_aligned = 44 + ((start_pos.saturating_sub(44)) / frame_bytes) * frame_bytes;
    let to_read = (total_bytes - start_aligned) as usize;
    if file.seek(SeekFrom::Start(start_aligned)).is_err() {
        return (
            total_bytes,
            -60.0,
            -60.0,
            0.0,
            false,
            vec![0.0; LIVE_PEAK_BARS],
        );
    }
    let mut buf = vec![0u8; to_read];
    let Ok(n_read) = file.read(&mut buf) else {
        return (
            total_bytes,
            -60.0,
            -60.0,
            0.0,
            false,
            vec![0.0; LIVE_PEAK_BARS],
        );
    };
    let valid_len = (n_read / frame_bytes as usize) * (frame_bytes as usize);
    if valid_len == 0 {
        return (
            total_bytes,
            -60.0,
            -60.0,
            0.0,
            false,
            vec![0.0; LIVE_PEAK_BARS],
        );
    }

    let ch_usize = usize::from(channels.max(1));
    let frame_count = valid_len / (ch_usize * 2);
    let mut frame_peaks = Vec::with_capacity(frame_count);
    let mut frame_sq = Vec::with_capacity(frame_count);

    for frame in buf[..valid_len].chunks_exact(ch_usize * 2) {
        let mut f_peak = 0.0f32;
        let mut f_energy = 0.0f64;
        for ch in 0..ch_usize {
            let s = i16::from_le_bytes([frame[ch * 2], frame[ch * 2 + 1]]);
            let v = (f32::from(s) / 32_768.0).clamp(-1.0, 1.0);
            let a = v.abs();
            if a > f_peak {
                f_peak = a;
            }
            f_energy += f64::from(v) * f64::from(v);
        }
        frame_peaks.push(f_peak);
        frame_sq.push(f_energy / (ch_usize as f64));
    }

    // 近期 ~240ms 窗口计算瞬时 VU 表头（灵敏响应实时鸣叫与削波）
    let meter_frames = ((sample_rate as usize) * 240 / 1000)
        .max(256)
        .min(frame_count);
    let meter_start = frame_count - meter_frames;
    let mut peak = 0.0f32;
    let mut sum_sq = 0.0f64;
    for idx in meter_start..frame_count {
        if frame_peaks[idx] > peak {
            peak = frame_peaks[idx];
        }
        sum_sq += frame_sq[idx];
    }
    let rms = (sum_sq / (meter_frames as f64)).sqrt();
    let rms_db = if rms <= 1e-3 {
        -60.0
    } else {
        round_f64((20.0 * rms.log10()).clamp(-60.0, 0.0), 10.0)
    };
    let peak_db = if peak <= 1e-3 {
        -60.0
    } else {
        round_f64((20.0 * f64::from(peak).log10()).clamp(-60.0, 0.0), 10.0)
    };
    let level_norm = round_f64(((rms_db + 54.0) / 54.0).clamp(0.0, 1.0), 10_000.0);
    let clipping = peak >= 0.98;

    // 48 柱滚动包络（满窗约 1 秒；刚开始不足 48 柱时右对齐推入）
    let mut live_peaks = vec![0.0f64; LIVE_PEAK_BARS];
    if frame_count < LIVE_PEAK_BARS {
        let pad = LIVE_PEAK_BARS - frame_count;
        for (i, &fp) in frame_peaks.iter().enumerate() {
            live_peaks[pad + i] = round_f64(f64::from(fp.clamp(0.0, 1.0)), 10_000.0);
        }
    } else {
        for (bar_idx, out_bar) in live_peaks.iter_mut().enumerate() {
            let s = (bar_idx * frame_count) / LIVE_PEAK_BARS;
            let e = (((bar_idx + 1) * frame_count) / LIVE_PEAK_BARS)
                .max(s + 1)
                .min(frame_count);
            let mut bmax = 0.0f32;
            for &fp in &frame_peaks[s..e] {
                if fp > bmax {
                    bmax = fp;
                }
            }
            *out_bar = round_f64(f64::from(bmax.clamp(0.0, 1.0)), 10_000.0);
        }
    }

    (total_bytes, rms_db, peak_db, level_norm, clipping, live_peaks)
}

pub fn recording_status_json() -> JsonValue {
    let mut slot = ACTIVE_RECORDING.lock();
    let Some(sess) = slot.as_mut() else {
        return json!({
            "ok": true,
            "active": false,
            "paused": false,
            "sessionId": null,
            "outputPath": null,
            "relatedPhotoPath": null,
            "elapsedMs": 0,
            "bytesWritten": 0,
            "sampleRate": DEFAULT_SAMPLE_RATE,
            "channels": 1,
            "rmsDb": -60.0,
            "peakDb": -60.0,
            "levelNorm": 0.0,
            "clipping": false,
            "livePeaks": vec![0.0f64; LIVE_PEAK_BARS],
            "error": null,
        });
    };

    if let RecordingBackendHandle::Process { child } = &mut sess.handle
        && let Ok(Some(status)) = child.try_wait()
        && !status.success()
        && sess.last_error.is_none()
    {
        sess.last_error = Some(format!("录音进程异常退出 ({status})"));
    }

    let paused = sess.paused_at.is_some();
    let elapsed_ms = sess.elapsed_ms();
    let (bytes_written, rms_db, peak_db, level_norm, clipping, live_peaks) =
        compute_live_recording_metrics(&sess.output_path, sess.sample_rate, sess.channels);

    json!({
        "ok": true,
        "active": true,
        "paused": paused,
        "sessionId": sess.session_id,
        "outputPath": sess.output_path.to_string_lossy(),
        "relatedPhotoPath": sess.related_photo_path,
        "elapsedMs": elapsed_ms,
        "bytesWritten": bytes_written,
        "sampleRate": sess.sample_rate,
        "channels": sess.channels,
        "rmsDb": rms_db,
        "peakDb": peak_db,
        "levelNorm": level_norm,
        "clipping": clipping,
        "livePeaks": live_peaks,
        "error": sess.last_error,
    })
}

pub fn pause_recording_json() -> JsonValue {
    let mut slot = ACTIVE_RECORDING.lock();
    let Some(sess) = slot.as_mut() else {
        return json!({
            "ok": false,
            "active": false,
            "paused": false,
            "sessionId": null,
            "error": "当前没有正在进行的录音会话",
        });
    };
    if sess.paused_at.is_none() {
        match &sess.handle {
            RecordingBackendHandle::Synthetic { paused_flag, .. } => {
                paused_flag.store(true, Ordering::SeqCst);
            }
            RecordingBackendHandle::Process { child } => {
                #[cfg(unix)]
                send_unix_signal(child.id(), "-STOP");
                #[cfg(not(unix))]
                let _ = child.id();
            }
        }
        sess.paused_at = Some(Instant::now());
    }
    json!({
        "ok": true,
        "active": true,
        "paused": true,
        "sessionId": sess.session_id,
        "elapsedMs": sess.elapsed_ms(),
    })
}

pub fn resume_recording_json() -> JsonValue {
    let mut slot = ACTIVE_RECORDING.lock();
    let Some(sess) = slot.as_mut() else {
        return json!({
            "ok": false,
            "active": false,
            "paused": false,
            "sessionId": null,
            "error": "当前没有正在进行的录音会话",
        });
    };
    if let Some(paused_since) = sess.paused_at.take() {
        sess.accumulated_paused = sess
            .accumulated_paused
            .saturating_add(Instant::now().saturating_duration_since(paused_since));
        match &sess.handle {
            RecordingBackendHandle::Synthetic { paused_flag, .. } => {
                paused_flag.store(false, Ordering::SeqCst);
            }
            RecordingBackendHandle::Process { child } => {
                #[cfg(unix)]
                send_unix_signal(child.id(), "-CONT");
                #[cfg(not(unix))]
                let _ = child.id();
            }
        }
    }
    json!({
        "ok": true,
        "active": true,
        "paused": false,
        "sessionId": sess.session_id,
        "elapsedMs": sess.elapsed_ms(),
    })
}

fn build_manual_confirmed_recognition(
    species_cn: &str,
    species_latin: Option<&str>,
) -> Option<photo_domain::Recognition> {
    let taxon = photo_domain::TaxonMatch::custom(species_cn, species_latin)?;
    let now_iso = photo_engine::species_decisions::now_iso_utc();
    Some(photo_domain::Recognition {
        status: photo_domain::RecognitionStatus::Confirmed,
        taxon: Some(taxon.clone()),
        class_index: None,
        confidence: Some(100.0),
        bbox: Some(photo_domain::BBox::full()),
        candidates: Vec::new(),
        failure_stage: photo_domain::RecognitionFailureStage::None,
        recognized_at: now_iso,
        subjects: vec![photo_domain::SubjectRecognition {
            index: 0,
            bbox: photo_domain::BBox::full(),
            taxon: Some(taxon),
            class_index: None,
            confidence: Some(100.0),
            candidates: Vec::new(),
            failure: photo_domain::RecognitionFailureStage::None,
            source: photo_domain::SubjectSource::Manual,
            verified: true,
            backend: None,
        }],
        human_verified: true,
        backend: None,
        ..Default::default()
    })
}

fn persist_recording_species_to_folder_db(
    saved_path: &Path,
    species_cn: &str,
    species_latin: Option<&str>,
) {
    let Some(rec) = build_manual_confirmed_recognition(species_cn, species_latin) else {
        return;
    };
    let saved_str = saved_path.to_string_lossy().into_owned();
    let handled_in_state = with_store(|store| {
        store.read(|state| {
            let Some(ref db) = state.folder_db else {
                return false;
            };
            let Some(ref cur_dir) = state.current_dir else {
                return false;
            };
            if !saved_path.starts_with(cur_dir) {
                return false;
            }
            let rel_path =
                pitta_state::state::rel_path_for_capture(Some(cur_dir.as_path()), &saved_str);
            let _ = db.upsert_recognition(&rel_path, &rec);
            if let Some(ref gdb) = state.global_db {
                let (folder_str, file_rel) =
                    photo_engine::global_db::canonical_photo_key(cur_dir, &rel_path);
                let rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                    &folder_str,
                    &file_rel,
                    &rec,
                    None,
                    None,
                    None,
                    None,
                    None,
                );
                let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
            }
            true
        })
    });

    if !handled_in_state
        && let Some(parent) = saved_path.parent()
        && parent.join(".pt").join("data.db").is_file()
        && let Some(file_name) = saved_path.file_name().and_then(|n| n.to_str())
        && let Ok(db) = photo_engine::folder_db::FolderDb::open_in_dir(parent)
    {
        let _ = db.upsert_recognition(file_name, &rec);
    }
}

pub fn stop_recording_val(params: JsonValue) -> JsonValue {
    let opts = match parse_json_param(params) {
        Ok(v) => v,
        Err(e) => return json!({ "ok": false, "error": e }),
    };

    let mut session = match ACTIVE_RECORDING.lock().take() {
        Some(s) => s,
        None => {
            return json!({
                "ok": false,
                "error": "当前没有正在进行的录音会话",
            });
        }
    };

    session.stop_capture();
    let output_path = session.output_path.clone();
    invalidate_probe_cache(&output_path);

    let discard = read_bool_field(&opts, &["discard"], false);
    if discard {
        let _ = std::fs::remove_file(&output_path);
        return json!({
            "ok": true,
            "discarded": true,
            "savedPath": null,
            "fileName": null,
            "durationSec": 0,
            "sizeBytes": 0,
        });
    }

    let mut hdr = match repair_wav_chunk_lengths(&output_path, session.sample_rate, session.channels)
    {
        Ok(h) => h,
        Err(e) => {
            return json!({
                "ok": false,
                "discarded": false,
                "savedPath": output_path.to_string_lossy(),
                "error": e,
            });
        }
    };

    let high_pass_hz = read_f64_field(&opts, &["highPassHz", "high_pass_hz"]).filter(|&v| v > 0.0);
    let normalize = read_bool_field(&opts, &["normalize"], false);

    if high_pass_hz.is_some() || normalize {
        if let Ok(mut f) = File::open(&output_path)
            && let Ok((_, mut pcm)) = decode_wav_multichannel_from_reader(&mut f)
        {
            drop(f);
            apply_dsp_in_place(&mut pcm, high_pass_hz, normalize);
            if write_wav_16le_file(&output_path, &pcm).is_ok()
                && let Ok(mut rf) = File::open(&output_path)
                && let Ok(new_hdr) = parse_wav_header(&mut rf)
            {
                hdr = new_hdr;
            }
        }
        invalidate_probe_cache(&output_path);
    }

    if let Some(species_cn) = read_str_field(&opts, &["speciesCn", "species_cn"]) {
        let species_latin = read_str_field(&opts, &["speciesLatin", "species_latin"]);
        persist_recording_species_to_folder_db(
            &output_path,
            &species_cn,
            species_latin.as_deref(),
        );
    }

    let size_bytes = std::fs::metadata(&output_path).map_or(0, |m| m.len());
    let file_name = output_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_owned();
    let saved_str = output_path.to_string_lossy().into_owned();

    json!({
        "ok": true,
        "discarded": false,
        "savedPath": saved_str,
        "fileName": file_name,
        "durationSec": round_f64(hdr.duration_sec(), 1000.0),
        "sizeBytes": size_bytes,
    })
}

// ============================================================================
// 6. 视频精准抓帧入库（`capture_video_frame`）
// ============================================================================

fn format_frame_timestamp_token(time_sec: f64) -> String {
    let total_ms = (time_sec.max(0.0) * 1000.0).round() as u64;
    let mins = total_ms / 60_000;
    let secs = (total_ms % 60_000) / 1_000;
    let millis = total_ms % 1_000;
    format!("{mins:02}m{secs:02}s_{millis:03}")
}

fn copy_video_metadata_to_captured_frame(video_path: &Path, frame_path: &Path) {
    let video_str = video_path.to_string_lossy().into_owned();
    let frame_str = frame_path.to_string_lossy().into_owned();

    let handled_in_state = with_store(|store| {
        store.read(|state| {
            let Some(ref db) = state.folder_db else {
                return false;
            };
            let Some(ref cur_dir) = state.current_dir else {
                return false;
            };
            if !frame_path.starts_with(cur_dir) {
                return false;
            }
            let video_rel =
                pitta_state::state::rel_path_for_capture(Some(cur_dir.as_path()), &video_str);
            let frame_rel =
                pitta_state::state::rel_path_for_capture(Some(cur_dir.as_path()), &frame_str);
            let meta_opt = state.items.iter().find(|m| {
                strip_windows_verbatim_prefix(PathBuf::from(&m.primary_path)) == video_path
            });

            // 1. 继承物种识别记录
            let rec_opt = db
                .get_recognition(&video_rel)
                .ok()
                .flatten()
                .or_else(|| {
                    let meta = meta_opt?;
                    let cn = meta.taxon_name.as_deref()?;
                    let latin = meta
                        .subjects
                        .first()
                        .map(|s| s.latin_name.trim())
                        .filter(|s| !s.is_empty());
                    build_manual_confirmed_recognition(cn, latin)
                });
            if let Some(ref rec) = rec_opt {
                let _ = db.upsert_recognition(&frame_rel, rec);
            }

            // 2. 继承 GPS 位置覆写（或源视频 EXIF 经纬度）
            let geo_opt = db
                .get_geo_override(&video_rel)
                .ok()
                .flatten()
                .map(|mut ov| {
                    ov.rel_path = frame_rel.clone();
                    ov.updated_at = photo_engine::species_decisions::now_iso_utc();
                    ov
                })
                .or_else(|| {
                    let meta = meta_opt?;
                    let (lat, lon) = (meta.gps_lat?, meta.gps_lon?);
                    Some(photo_engine::folder_db::GeoOverride {
                        rel_path: frame_rel.clone(),
                        lat,
                        lon,
                        altitude: None,
                        location_name: None,
                        source: "video_frame".to_owned(),
                        updated_at: photo_engine::species_decisions::now_iso_utc(),
                    })
                });
            if let Some(ref ov) = geo_opt {
                let _ = db.set_geo_overrides_batch(std::slice::from_ref(ov));
            }

            if let (Some(gdb), Some(rec)) = (state.global_db.as_ref(), rec_opt.as_ref()) {
                let (folder_str, file_rel) =
                    photo_engine::global_db::canonical_photo_key(cur_dir, &frame_rel);
                let (lat, lon, loc_name) = match &geo_opt {
                    Some(g) => (Some(g.lat), Some(g.lon), g.location_name.as_deref()),
                    None => (
                        meta_opt.and_then(|m| m.gps_lat),
                        meta_opt.and_then(|m| m.gps_lon),
                        None,
                    ),
                };
                let rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                    &folder_str,
                    &file_rel,
                    rec,
                    meta_opt.and_then(|m| m.date_taken.as_deref()),
                    lat,
                    lon,
                    loc_name,
                    None,
                );
                let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
            }
            true
        })
    });

    if !handled_in_state
        && let (Some(v_parent), Some(f_parent)) = (video_path.parent(), frame_path.parent())
        && v_parent == f_parent
        && f_parent.join(".pt").join("data.db").is_file()
        && let (Some(v_name), Some(f_name)) = (
            video_path.file_name().and_then(|n| n.to_str()),
            frame_path.file_name().and_then(|n| n.to_str()),
        )
        && let Ok(db) = photo_engine::folder_db::FolderDb::open_in_dir(f_parent)
    {
        if let Ok(Some(rec)) = db.get_recognition(v_name) {
            let _ = db.upsert_recognition(f_name, &rec);
        }
        if let Ok(Some(mut ov)) = db.get_geo_override(v_name) {
            ov.rel_path = f_name.to_owned();
            ov.updated_at = photo_engine::species_decisions::now_iso_utc();
            let _ = db.set_geo_overrides_batch(&[ov]);
        }
    }
}

pub fn capture_video_frame_val(params: JsonValue) -> JsonValue {
    let req = match parse_json_param(params) {
        Ok(v) => v,
        Err(e) => {
            return json!({
                "ok": false,
                "savedPath": null,
                "fileName": null,
                "timeSec": 0.0,
                "error": e,
            });
        }
    };

    let time_sec = read_f64_field(&req, &["timeSec", "time_sec"])
        .unwrap_or(0.0)
        .max(0.0);
    let Some(video_raw) = read_str_field(&req, &["videoPath", "video_path"]) else {
        return json!({
            "ok": false,
            "savedPath": null,
            "fileName": null,
            "timeSec": time_sec,
            "error": "缺少 videoPath 参数",
        });
    };
    let video_path = strip_windows_verbatim_prefix(PathBuf::from(&video_raw));
    if !video_path.is_file() {
        return json!({
            "ok": false,
            "savedPath": null,
            "fileName": null,
            "timeSec": time_sec,
            "error": format!("视频文件不存在: {}", video_path.display()),
        });
    }

    let Some(ffmpeg) = find_executable_in_path("ffmpeg") else {
        return json!({
            "ok": false,
            "savedPath": null,
            "fileName": null,
            "timeSec": time_sec,
            "error": "系统未安装 ffmpeg，无法抓取视频帧",
        });
    };

    let out_dir = if let Some(dir_raw) = read_str_field(&req, &["outputDir", "output_dir"]) {
        strip_windows_verbatim_prefix(PathBuf::from(dir_raw))
    } else if let Some(parent) = video_path.parent()
        && !parent.as_os_str().is_empty()
    {
        parent.to_path_buf()
    } else {
        std::env::temp_dir()
    };

    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        return json!({
            "ok": false,
            "savedPath": null,
            "fileName": null,
            "timeSec": time_sec,
            "error": format!("创建抓帧输出目录失败: {e}"),
        });
    }

    let raw_stem = video_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("video");
    let clean_stem = sanitize_filename_token(raw_stem, "video");
    let ts_token = format_frame_timestamp_token(time_sec);
    let out_path = unique_output_path(&out_dir, &format!("{clean_stem}_帧_{ts_token}"), "jpg");

    let video_str = video_path.to_string_lossy().into_owned();
    let out_str = out_path.to_string_lossy().into_owned();
    let ss_str = format!("{time_sec:.3}");

    let run_res = run_command_with_timeout(
        &ffmpeg,
        &[
            "-y",
            "-ss",
            &ss_str,
            "-i",
            &video_str,
            "-frames:v",
            "1",
            "-q:v",
            "2",
            &out_str,
        ],
        Duration::from_millis(FFMPEG_TIMEOUT_MS),
        256 * 1024,
    );

    // 若恰好停在视频末尾最后一刻导致 `-ss` 越过末尾包而未产出文件，回退尾帧提取兜底
    if (!out_path.is_file() || std::fs::metadata(&out_path).map_or(0, |m| m.len()) == 0)
        && time_sec > 0.05
    {
        let fallback_ss = format!("{:.3}", (time_sec - 0.1).max(0.0));
        let _ = run_command_with_timeout(
            &ffmpeg,
            &[
                "-y",
                "-ss",
                &fallback_ss,
                "-i",
                &video_str,
                "-frames:v",
                "1",
                "-q:v",
                "2",
                &out_str,
            ],
            Duration::from_millis(FFMPEG_TIMEOUT_MS),
            256 * 1024,
        );
    }

    if !out_path.is_file() || std::fs::metadata(&out_path).map_or(0, |m| m.len()) == 0 {
        let _ = std::fs::remove_file(&out_path);
        let err_msg = run_res
            .err()
            .unwrap_or_else(|| "ffmpeg 未能抓取到有效视频帧".to_owned());
        return json!({
            "ok": false,
            "savedPath": null,
            "fileName": null,
            "timeSec": round_f64(time_sec, 1000.0),
            "error": err_msg,
        });
    }

    copy_video_metadata_to_captured_frame(&video_path, &out_path);

    let file_name = out_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_owned();

    json!({
        "ok": true,
        "savedPath": out_str,
        "fileName": file_name,
        "timeSec": round_f64(time_sec, 1000.0),
    })
}

// ============================================================================
// 7. 音频裁剪与降噪导出（`process_audio_clip`）及照片声记检索（`list_photo_voice_memos`）
// ============================================================================

fn decode_source_audio_multichannel(source_path: &Path) -> Result<MultiChannelPcm, String> {
    let is_wav = source_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"));

    if is_wav
        && let Ok(mut f) = File::open(source_path)
        && let Ok((_, pcm)) = decode_wav_multichannel_from_reader(&mut f)
    {
        return Ok(pcm);
    }

    let Some(ffmpeg) = find_executable_in_path("ffmpeg") else {
        return Err("非标准 WAV 音频处理需要安装 ffmpeg".to_owned());
    };
    let src_str = source_path.to_string_lossy();
    let wav_bytes = run_command_with_timeout(
        &ffmpeg,
        &[
            "-v",
            "error",
            "-i",
            &src_str,
            "-vn",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            "-",
        ],
        Duration::from_millis(FFMPEG_TIMEOUT_MS),
        MAX_SUBPROCESS_STDOUT_BYTES,
    )?;
    let mut cursor = Cursor::new(wav_bytes);
    let (_, pcm) = decode_wav_multichannel_from_reader(&mut cursor)?;
    Ok(pcm)
}

fn copy_audio_species_to_derived_clip(src_path: &Path, dst_path: &Path) {
    let src_str = src_path.to_string_lossy().into_owned();
    let dst_str = dst_path.to_string_lossy().into_owned();

    let handled = with_store(|store| {
        store.read(|state| {
            let (Some(db), Some(cur_dir)) = (state.folder_db.as_ref(), state.current_dir.as_ref())
            else {
                return false;
            };
            if !dst_path.starts_with(cur_dir) {
                return false;
            }
            let src_rel =
                pitta_state::state::rel_path_for_capture(Some(cur_dir.as_path()), &src_str);
            let dst_rel =
                pitta_state::state::rel_path_for_capture(Some(cur_dir.as_path()), &dst_str);
            if let Ok(Some(rec)) = db.get_recognition(&src_rel) {
                let _ = db.upsert_recognition(&dst_rel, &rec);
            }
            true
        })
    });

    if !handled
        && let (Some(sp), Some(dp)) = (src_path.parent(), dst_path.parent())
        && sp == dp
        && dp.join(".pt").join("data.db").is_file()
        && let (Some(sn), Some(dn)) = (
            src_path.file_name().and_then(|n| n.to_str()),
            dst_path.file_name().and_then(|n| n.to_str()),
        )
        && let Ok(db) = photo_engine::folder_db::FolderDb::open_in_dir(dp)
        && let Ok(Some(rec)) = db.get_recognition(sn)
    {
        let _ = db.upsert_recognition(dn, &rec);
    }
}

pub fn process_audio_clip_val(params: JsonValue) -> JsonValue {
    let req = match parse_json_param(params) {
        Ok(v) => v,
        Err(e) => {
            return json!({
                "ok": false,
                "savedPath": null,
                "fileName": null,
                "durationSec": 0.0,
                "error": e,
            });
        }
    };

    let Some(source_raw) = read_str_field(&req, &["sourcePath", "source_path"]) else {
        return json!({
            "ok": false,
            "savedPath": null,
            "fileName": null,
            "durationSec": 0.0,
            "error": "缺少 sourcePath 参数",
        });
    };
    let source_path = strip_windows_verbatim_prefix(PathBuf::from(&source_raw));
    if !source_path.is_file() {
        return json!({
            "ok": false,
            "savedPath": null,
            "fileName": null,
            "durationSec": 0.0,
            "error": format!("源音频文件不存在: {}", source_path.display()),
        });
    }

    let mut pcm = match decode_source_audio_multichannel(&source_path) {
        Ok(p) => p,
        Err(e) => {
            return json!({
                "ok": false,
                "savedPath": null,
                "fileName": null,
                "durationSec": 0.0,
                "error": e,
            });
        }
    };

    let total_frames = pcm.channels_data.first().map_or(0, Vec::len);
    if total_frames == 0 || pcm.sample_rate == 0 {
        return json!({
            "ok": false,
            "savedPath": null,
            "fileName": null,
            "durationSec": 0.0,
            "error": "源音频不包含任何 PCM 采样帧",
        });
    }

    let start_sec = read_f64_field(&req, &["startSec", "start_sec"]);
    let end_sec = read_f64_field(&req, &["endSec", "end_sec"]);
    if start_sec.is_some() || end_sec.is_some() {
        let mut s_frame = start_sec
            .map(|s| ((s.max(0.0) * f64::from(pcm.sample_rate)).round() as usize).min(total_frames))
            .unwrap_or(0);
        let mut e_frame = end_sec
            .map(|s| ((s.max(0.0) * f64::from(pcm.sample_rate)).round() as usize).min(total_frames))
            .unwrap_or(total_frames);
        if e_frame < s_frame {
            std::mem::swap(&mut s_frame, &mut e_frame);
        }
        if s_frame >= e_frame {
            return json!({
                "ok": false,
                "savedPath": null,
                "fileName": null,
                "durationSec": 0.0,
                "error": "裁剪区间时长为 0",
            });
        }
        for ch in &mut pcm.channels_data {
            let end_clamped = e_frame.min(ch.len());
            let start_clamped = s_frame.min(end_clamped);
            *ch = ch[start_clamped..end_clamped].to_vec();
        }
    }

    let high_pass_hz = read_f64_field(&req, &["highPassHz", "high_pass_hz"]).filter(|&v| v > 0.0);
    let normalize = read_bool_field(&req, &["normalize"], false);
    apply_dsp_in_place(&mut pcm, high_pass_hz, normalize);

    let out_dir = source_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(std::env::temp_dir, Path::to_path_buf);
    let raw_stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("audio");
    let clean_stem = sanitize_filename_token(raw_stem, "audio");
    let suffix = read_str_field(&req, &["outputSuffix", "output_suffix"])
        .map(|s| sanitize_filename_token(&s, "clip"))
        .unwrap_or_else(|| "clip".to_owned());
    let out_path = unique_output_path(&out_dir, &format!("{clean_stem}_{suffix}"), "wav");

    if let Err(e) = write_wav_16le_file(&out_path, &pcm) {
        return json!({
            "ok": false,
            "savedPath": null,
            "fileName": null,
            "durationSec": 0.0,
            "error": e,
        });
    }

    copy_audio_species_to_derived_clip(&source_path, &out_path);

    let out_frames = pcm.channels_data.first().map_or(0, Vec::len);
    let duration_sec = round_f64(out_frames as f64 / f64::from(pcm.sample_rate), 1000.0);
    let file_name = out_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_owned();

    json!({
        "ok": true,
        "savedPath": out_path.to_string_lossy(),
        "fileName": file_name,
        "durationSec": duration_sec,
    })
}

fn is_voice_memo_audio_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "wav" | "mp3" | "m4a" | "flac" | "ogg" | "opus"
    )
}

fn fast_audio_duration_sec(path: &Path) -> Option<f64> {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
        && let Ok(mut f) = File::open(path)
        && let Ok(hdr) = parse_wav_header(&mut f)
    {
        return Some(round_f64(hdr.duration_sec(), 1000.0));
    }
    if let Some(key) = make_probe_cache_key(path) {
        let cache = PROBE_CACHE.lock();
        if let Some((_, val)) = cache.iter().find(|(k, _)| k == &key)
            && let Some(d) = val.get("durationSec").and_then(JsonValue::as_f64)
        {
            return Some(d);
        }
    }
    let ffprobe = find_executable_in_path("ffprobe")?;
    let path_str = path.to_string_lossy();
    let stdout = run_command_with_timeout(
        &ffprobe,
        &[
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            &path_str,
        ],
        Duration::from_millis(2_000),
        1024 * 1024,
    )
    .ok()?;
    parse_ffprobe_output(&stdout, "audio").and_then(|p| p.duration_sec)
}

pub fn list_photo_voice_memos_json(photo_path_raw: &str) -> JsonValue {
    let trimmed = photo_path_raw.trim();
    if trimmed.is_empty() {
        return json!({ "ok": true, "memos": [] });
    }
    let photo_path = strip_windows_verbatim_prefix(PathBuf::from(trimmed));
    let Some(parent) = photo_path.parent() else {
        return json!({ "ok": true, "memos": [] });
    };
    let Some(photo_stem) = photo_path.file_stem().and_then(|s| s.to_str()) else {
        return json!({ "ok": true, "memos": [] });
    };
    if photo_stem.is_empty() || !parent.is_dir() {
        return json!({ "ok": true, "memos": [] });
    }

    let Ok(entries) = std::fs::read_dir(parent) else {
        return json!({ "ok": true, "memos": [] });
    };

    let prefix_zh = format!("{photo_stem}_声记");
    let prefix_en_lower = format!("{}_audio", photo_stem.to_lowercase());
    let stem_lower = photo_stem.to_lowercase();

    let mut matched: Vec<(String, PathBuf, u64)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path == photo_path || !path.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !is_voice_memo_audio_ext(ext) {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(cand_stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let cand_stem_lower = cand_stem.to_lowercase();
        let is_companion = cand_stem.starts_with(&prefix_zh)
            || cand_stem_lower.starts_with(&prefix_en_lower)
            || cand_stem_lower == stem_lower;
        if !is_companion {
            continue;
        }
        let size_bytes = entry.metadata().map_or(0, |m| m.len());
        matched.push((file_name.to_owned(), path, size_bytes));
    }

    matched.sort_by(|a, b| a.0.cmp(&b.0));

    let memos: Vec<JsonValue> = matched
        .into_iter()
        .map(|(name, path, size_bytes)| {
            let duration_sec = fast_audio_duration_sec(&path);
            json!({
                "path": path.to_string_lossy(),
                "name": name,
                "durationSec": duration_sec,
                "sizeBytes": size_bytes,
            })
        })
        .collect();

    json!({
        "ok": true,
        "memos": memos,
    })
}

// ============================================================================
// 8. `#[module]` 导出桥（`MediaStudioApi`）
// ============================================================================

/// 原生多模态媒体探测、鸟鸣录音、DSP 低切归一化与视频抓帧工作室桥。
#[module]
pub struct MediaStudioApi;

#[module]
impl MediaStudioApi {
    /// 检测当前环境音视频编解码与录音能力：`{ ok: true, hasFfmpeg, hasFfprobe, recordBackends, defaultSampleRate }`。
    pub fn capabilities() -> JsonValue {
        let tools = DetectedTools::detect();
        json!({
            "ok": true,
            "hasFfmpeg": tools.ffmpeg.is_some(),
            "hasFfprobe": tools.ffprobe.is_some(),
            "recordBackends": tools.record_backends(),
            "defaultSampleRate": DEFAULT_SAMPLE_RATE,
        })
    }

    /// 非阻塞枚举系统输入麦克风与系统内录（Monitor Loopback）设备。
    pub fn list_input_devices() -> JsonValue {
        list_input_devices_json()
    }

    /// 探测音视频媒体元数据、96 柱波形包络、`peakDb` 与 300Hz–12kHz 鸟鸣主频 `dominantFreqHz`（带 LRU 缓存）。
    pub fn probe_media(path: String) -> JsonValue {
        probe_media_json(&path)
    }

    /// 启动独立鸟鸣录音或照片伴生声记录制（兼容 JSON 字符串或对象入参，支持 `syntheticTest` 合成鸟鸣模式）。
    pub fn start_recording(request_json: JsonValue) -> JsonValue {
        start_recording_val(request_json)
    }

    /// 读取活动录音实时遥测（`elapsedMs`、`bytesWritten`、`rmsDb`、`peakDb`、`levelNorm`、`clipping`、48 柱 `livePeaks`）。
    pub fn recording_status() -> JsonValue {
        recording_status_json()
    }

    /// 暂停当前活动录音并冻结 `elapsedMs` 计时。
    pub fn pause_recording() -> JsonValue {
        pause_recording_json()
    }

    /// 继续当前已暂停的录音。
    pub fn resume_recording() -> JsonValue {
        resume_recording_json()
    }

    /// 结束当前录音：修复 WAV 块头长度，可选丢弃、二阶 Butterworth 高通滤波、-1 dBFS 归一化并写入物种标注。
    pub fn stop_recording(options_json: JsonValue) -> JsonValue {
        stop_recording_val(options_json)
    }

    /// 使用 `ffmpeg` 按指定秒数抓取视频高清静态帧入库，并自动继承源视频物种与 GPS 覆写。
    pub fn capture_video_frame(request_json: JsonValue) -> JsonValue {
        capture_video_frame_val(request_json)
    }

    /// 音频片段裁剪（`[startSec, endSec]`）、二阶 Butterworth 低切降噪与 -1 dBFS 归一化导出新 WAV。
    pub fn process_audio_clip(request_json: JsonValue) -> JsonValue {
        process_audio_clip_val(request_json)
    }

    /// 扫描指定照片同目录下的伴生声记音频文件列表（`<stem>_声记*` / `<stem>_audio*` / `<stem>.<ext>`）。
    pub fn list_photo_voice_memos(photo_path: String) -> JsonValue {
        list_photo_voice_memos_json(&photo_path)
    }
}

// ============================================================================
// 9. 单元测试
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn make_temp_test_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "pitta_media_studio_test_{tag}_{}_{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    /// 计算测试信号在指定目标频率处的归一化 Goertzel / DFT 幅度，用于精确验证滤波器频响。
    fn measure_tone_amplitude(samples: &[f32], sample_rate: u32, target_hz: f64) -> f64 {
        if samples.is_empty() {
            return 0.0;
        }
        let n = samples.len();
        let sr = f64::from(sample_rate);
        let mut re = 0.0f64;
        let mut im = 0.0f64;
        for (i, &s) in samples.iter().enumerate() {
            let phase = std::f64::consts::TAU * target_hz * (i as f64) / sr;
            re += f64::from(s) * phase.cos();
            im -= f64::from(s) * phase.sin();
        }
        2.0 * (re * re + im * im).sqrt() / (n as f64)
    }

    #[test]
    fn test_capabilities_and_input_device_parsing() {
        let caps = MediaStudioApi::capabilities();
        assert_eq!(caps["ok"], true);
        assert_eq!(caps["defaultSampleRate"], 48_000);
        assert!(caps["recordBackends"].is_array());

        let pactl_sample = "\
56\talsa_output.pci-0000_07_00.6.analog-stereo.monitor\tPipeWire\ts32le 2ch 48000Hz\tSUSPENDED
57\talsa_input.pci-0000_07_00.6.analog-stereo\tPipeWire\ts32le 2ch 48000Hz\tSUSPENDED
58\talsa_input.usb-Zoom_H1n-00.analog-stereo\tPipeWire\ts16le 2ch 48000Hz\tIDLE
";
        let parsed = parse_pactl_short_sources(pactl_sample, "pw-record");
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].id, "alsa_input.pci-0000_07_00.6.analog-stereo");
        assert!(parsed[0].label.contains("内置麦克风"));
        assert!(parsed[1].label.contains("USB 麦克风"));
        assert_eq!(
            parsed[2].id,
            "alsa_output.pci-0000_07_00.6.analog-stereo.monitor"
        );
        assert_eq!(parsed[2].label, "系统内录 (Monitor)");

        let devs = MediaStudioApi::list_input_devices();
        assert_eq!(devs["ok"], true);
        let arr = devs["devices"].as_array().expect("devices array");
        assert!(!arr.is_empty());
        assert_eq!(arr[0]["id"], "default");
        assert_eq!(arr[0]["label"], "系统默认麦克风");
        assert_eq!(arr[0]["isDefault"], true);
    }

    #[test]
    fn test_pure_rust_wav_synthesis_probe_media_and_cache() {
        let dir = make_temp_test_dir("probe_wav");
        let wav_path = dir.join("birdsong_3800hz.wav");

        let sr = 48_000u32;
        let frames = sr as usize; // 1.0s
        let mut mono = Vec::with_capacity(frames);
        for i in 0..frames {
            let t = i as f64 / f64::from(sr);
            // 0.5 幅度 (-6.02 dBFS) 的 3800 Hz 鸟鸣脉冲（中间 0.6s 发声，首尾静音）
            let s = if (0.15..0.85).contains(&t) {
                (0.5 * (std::f64::consts::TAU * 3_800.0 * t).sin()) as f32
            } else {
                0.0
            };
            mono.push(s);
        }

        write_wav_16le_file(
            &wav_path,
            &MultiChannelPcm {
                sample_rate: sr,
                channels_data: vec![mono],
            },
        )
        .expect("write test wav");

        let res = MediaStudioApi::probe_media(wav_path.to_string_lossy().into_owned());
        assert_eq!(res["ok"], true);
        assert_eq!(res["mediaKind"], "audio");
        assert_eq!(res["audioCodec"], "PCM");
        assert_eq!(res["sampleRate"], 48_000);
        assert_eq!(res["channels"], 1);
        assert_eq!(res["bitDepth"], 16);

        let dur = res["durationSec"].as_f64().expect("durationSec");
        assert!((dur - 1.0).abs() < 0.01, "expected ~1.0s, got {dur}");

        let peaks = res["waveformPeaks"].as_array().expect("waveformPeaks");
        assert_eq!(peaks.len(), 96);
        assert!(
            peaks
                .iter()
                .all(|v| v.as_f64().is_some_and(|x| (0.0..=1.0).contains(&x)))
        );
        // 首柱静音接近 0，中段脉冲归一化峰值接近 1.0
        assert!(peaks[0].as_f64().unwrap() < 0.05);
        assert!(peaks[48].as_f64().unwrap() > 0.95);

        let dom_hz = res["dominantFreqHz"].as_f64().expect("dominantFreqHz");
        assert!(
            (dom_hz - 3_800.0).abs() < 35.0,
            "dominantFreqHz should be near 3800Hz, got {dom_hz}"
        );

        let peak_db = res["peakDb"].as_f64().expect("peakDb");
        assert!(
            (peak_db - (-6.0)).abs() < 0.3,
            "peakDb should be near -6.0 dBFS, got {peak_db}"
        );

        // 第二次调用命中 LRU 缓存，结果完全一致
        let cached = MediaStudioApi::probe_media(wav_path.to_string_lossy().into_owned());
        assert_eq!(res, cached);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_recording_lifecycle_synthetic_pause_resume_dsp_species_and_discard() {
        let dir = make_temp_test_dir("record_lifecycle");
        let fdb = photo_engine::folder_db::FolderDb::open_in_dir(&dir).expect("init folder_db");
        drop(fdb);

        let photo_path = dir.join("DSC_8801.JPG");
        std::fs::write(&photo_path, b"fake-jpeg").expect("write dummy photo");

        // 1. 启动合成照片声记录音（传 JSON 字符串验证兼容）
        let start_res = MediaStudioApi::start_recording(JsonValue::String(
            json!({
                "relatedPhotoPath": photo_path.to_string_lossy(),
                "sampleRate": 48000,
                "channels": 1,
                "syntheticTest": true,
            })
            .to_string(),
        ));
        assert_eq!(start_res["ok"], true, "start failed: {start_res}");
        assert_eq!(start_res["backend"], "synthetic");
        assert_eq!(start_res["sampleRate"], 48_000);
        let out_path_str = start_res["outputPath"]
            .as_str()
            .expect("outputPath")
            .to_owned();
        assert!(out_path_str.contains("DSC_8801_声记_"));

        std::thread::sleep(Duration::from_millis(130));

        // 2. 查询实时状态：48 柱波形、非静音 VU 表
        let st1 = MediaStudioApi::recording_status();
        assert_eq!(st1["ok"], true);
        assert_eq!(st1["active"], true);
        assert_eq!(st1["paused"], false);
        assert!(st1["bytesWritten"].as_u64().unwrap_or(0) > 44);
        assert_eq!(st1["livePeaks"].as_array().map(Vec::len), Some(48));
        assert!(st1["rmsDb"].as_f64().unwrap() > -55.0);

        // 3. 暂停后验证 elapsedMs 冻结
        let p_res = MediaStudioApi::pause_recording();
        assert_eq!(p_res["ok"], true);
        assert_eq!(p_res["paused"], true);
        let frozen_t1 = MediaStudioApi::recording_status()["elapsedMs"]
            .as_u64()
            .unwrap();
        std::thread::sleep(Duration::from_millis(90));
        let frozen_t2 = MediaStudioApi::recording_status()["elapsedMs"]
            .as_u64()
            .unwrap();
        assert!(
            frozen_t2.saturating_sub(frozen_t1) <= 10,
            "elapsedMs should stay frozen while paused: {frozen_t1} vs {frozen_t2}"
        );

        // 4. 恢复继续录制
        let r_res = MediaStudioApi::resume_recording();
        assert_eq!(r_res["ok"], true);
        assert_eq!(r_res["paused"], false);
        std::thread::sleep(Duration::from_millis(90));

        // 5. 停止保存：开启 300Hz 高通 + -1.0 dBFS 归一化 + 物种写入 folder_db
        let stop_res = MediaStudioApi::stop_recording(json!({
            "discard": false,
            "highPassHz": 300,
            "normalize": true,
            "speciesCn": "强脚树莺",
            "speciesLatin": "Horornis fortipes",
        }));
        assert_eq!(stop_res["ok"], true, "stop failed: {stop_res}");
        assert_eq!(stop_res["discarded"], false);
        let saved_path = PathBuf::from(stop_res["savedPath"].as_str().unwrap());
        let saved_name = stop_res["fileName"].as_str().unwrap().to_owned();
        assert!(saved_path.is_file());
        assert!(stop_res["durationSec"].as_f64().unwrap() >= 0.15);

        // 验证归一化后峰值接近 -1.0 dBFS 且主频保持在 ~3800 Hz
        let probed = MediaStudioApi::probe_media(saved_path.to_string_lossy().into_owned());
        assert_eq!(probed["ok"], true);
        let peak_db = probed["peakDb"].as_f64().unwrap();
        assert!(
            (peak_db - (-1.0)).abs() < 0.35,
            "normalized peakDb expected ~-1.0 dB, got {peak_db}"
        );
        let dom_hz = probed["dominantFreqHz"].as_f64().unwrap();
        assert!(
            (dom_hz - 3_800.0).abs() < 120.0,
            "synthetic birdsong dominantFreqHz expected ~3800Hz, got {dom_hz}"
        );

        // 验证物种已作为 Confirmed 人工记录落入 folder_db
        let fdb = photo_engine::folder_db::FolderDb::open_in_dir(&dir).expect("reopen folder_db");
        let rec = fdb
            .get_recognition(&saved_name)
            .expect("query rec")
            .expect("recognition persisted");
        assert_eq!(rec.status, photo_domain::RecognitionStatus::Confirmed);
        assert!(rec.human_verified);
        assert_eq!(
            rec.taxon.as_ref().map(|t| t.cn_name.as_str()),
            Some("强脚树莺")
        );

        // 验证 list_photo_voice_memos 可检索到该照片声记
        let memos_res =
            MediaStudioApi::list_photo_voice_memos(photo_path.to_string_lossy().into_owned());
        assert_eq!(memos_res["ok"], true);
        let memos = memos_res["memos"].as_array().expect("memos array");
        assert_eq!(memos.len(), 1);
        assert_eq!(memos[0]["name"], saved_name);

        // 6. 验证 discard: true 会彻底删除临时录音文件
        let start_discard = MediaStudioApi::start_recording(json!({
            "outputDir": dir.to_string_lossy(),
            "filePrefix": "待丢弃测试",
            "syntheticTest": true,
        }));
        assert_eq!(start_discard["ok"], true);
        let discard_target = PathBuf::from(start_discard["outputPath"].as_str().unwrap());
        assert!(discard_target.exists());

        let stop_discard = MediaStudioApi::stop_recording(json!({ "discard": true }));
        assert_eq!(stop_discard["ok"], true);
        assert_eq!(stop_discard["discarded"], true);
        assert!(stop_discard["savedPath"].is_null());
        assert!(!discard_target.exists(), "discarded file must be removed");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_process_audio_clip_ab_trim_and_highpass_attenuates_80hz_preserves_4khz() {
        let dir = make_temp_test_dir("process_clip");
        let src_path = dir.join("field_recording.wav");

        // 构造 2.0s 48kHz 混合信号：0.45 幅度 80Hz 低频风噪隆隆声 + 0.35 幅度 4000Hz 鸟鸣
        let sr = 48_000u32;
        let total_frames = (sr as usize) * 2;
        let mut samples = Vec::with_capacity(total_frames);
        for i in 0..total_frames {
            let t = i as f64 / f64::from(sr);
            let rumble = 0.45 * (std::f64::consts::TAU * 80.0 * t).sin();
            let bird = 0.35 * (std::f64::consts::TAU * 4_000.0 * t).sin();
            samples.push((rumble + bird) as f32);
        }
        write_wav_16le_file(
            &src_path,
            &MultiChannelPcm {
                sample_rate: sr,
                channels_data: vec![samples.clone()],
            },
        )
        .expect("write mixed wav");

        let before_80 = measure_tone_amplitude(&samples, sr, 80.0);
        let before_4k = measure_tone_amplitude(&samples, sr, 4_000.0);
        assert!((before_80 - 0.45).abs() < 0.02);
        assert!((before_4k - 0.35).abs() < 0.02);

        // A-B 裁剪 [0.25s, 1.25s]（时长 1.0s）+ 300Hz 二阶 Butterworth 低切（先不归一化以检验绝对增益）
        let clip_res = MediaStudioApi::process_audio_clip(json!({
            "sourcePath": src_path.to_string_lossy(),
            "startSec": 0.25,
            "endSec": 1.25,
            "highPassHz": 300.0,
            "normalize": false,
            "outputSuffix": "降噪选段",
        }));
        assert_eq!(clip_res["ok"], true, "process_audio_clip failed: {clip_res}");
        let clip_dur = clip_res["durationSec"].as_f64().unwrap();
        assert!((clip_dur - 1.0).abs() < 0.01, "expected 1.0s, got {clip_dur}");

        let saved_clip = PathBuf::from(clip_res["savedPath"].as_str().unwrap());
        assert!(
            saved_clip
                .file_name()
                .unwrap()
                .to_string_lossy()
                .contains("field_recording_降噪选段.wav")
        );

        let mut f = File::open(&saved_clip).expect("open processed wav");
        let (_, out_pcm) = decode_wav_multichannel_from_reader(&mut f).expect("decode processed");
        let out_mono = &out_pcm.channels_data[0];

        let after_80 = measure_tone_amplitude(out_mono, sr, 80.0);
        let after_4k = measure_tone_amplitude(out_mono, sr, 4_000.0);

        // 300Hz 二阶 Butterworth 在 80Hz 处理论衰减 ~ -23 dB（幅度降至原来的 ~7%），4kHz 处通带增益 ~1.0
        assert!(
            after_80 < before_80 * 0.12,
            "80Hz rumble must be attenuated >18dB: before={before_80:.4}, after={after_80:.4}"
        );
        assert!(
            (after_4k - before_4k).abs() < before_4k * 0.05,
            "4kHz birdsong must be preserved: before={before_4k:.4}, after={after_4k:.4}"
        );

        // 再测试开启 normalize: true 后峰值直达 -1.0 dBFS，主频锁定 4000 Hz
        let norm_res = MediaStudioApi::process_audio_clip(json!({
            "sourcePath": src_path.to_string_lossy(),
            "startSec": 0.2,
            "endSec": 1.0,
            "highPassHz": 300.0,
            "normalize": true,
            "outputSuffix": "归一",
        }));
        assert_eq!(norm_res["ok"], true);
        let norm_probe =
            MediaStudioApi::probe_media(norm_res["savedPath"].as_str().unwrap().to_owned());
        assert!(
            (norm_probe["peakDb"].as_f64().unwrap() - (-1.0)).abs() < 0.3,
            "normalized peakDb expected -1.0dB, got {}",
            norm_probe["peakDb"]
        );
        assert!(
            (norm_probe["dominantFreqHz"].as_f64().unwrap() - 4_000.0).abs() < 35.0,
            "dominantFreqHz expected ~4000Hz, got {}",
            norm_probe["dominantFreqHz"]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_list_photo_voice_memos_matching_and_sorting() {
        let dir = make_temp_test_dir("voice_memos");
        let photo = dir.join("IMG_2026.CR3");
        std::fs::write(&photo, b"raw").unwrap();

        let sr = 16_000u32;
        let half_sec = vec![0.2f32; (sr / 2) as usize];
        for name in [
            "IMG_2026_声记_091500.wav",
            "IMG_2026_声记_080100.wav",
            "IMG_2026_audio_note.wav",
            "IMG_2026.wav",
            "IMG_2027_声记_080100.wav", // 其他照片声记，不应混入
            "IMG_2026_声记_readme.txt", // 非音频扩展名，不应混入
        ] {
            let p = dir.join(name);
            if name.ends_with(".wav") {
                write_wav_16le_file(
                    &p,
                    &MultiChannelPcm {
                        sample_rate: sr,
                        channels_data: vec![half_sec.clone()],
                    },
                )
                .unwrap();
            } else {
                std::fs::write(&p, b"note").unwrap();
            }
        }

        let res = MediaStudioApi::list_photo_voice_memos(photo.to_string_lossy().into_owned());
        assert_eq!(res["ok"], true);
        let memos = res["memos"].as_array().expect("memos");
        let names: Vec<&str> = memos.iter().filter_map(|m| m["name"].as_str()).collect();
        assert_eq!(
            names,
            vec![
                "IMG_2026.wav",
                "IMG_2026_audio_note.wav",
                "IMG_2026_声记_080100.wav",
                "IMG_2026_声记_091500.wav",
            ]
        );
        for m in memos {
            let d = m["durationSec"].as_f64().expect("duration");
            assert!((d - 0.5).abs() < 0.02);
            assert!(m["sizeBytes"].as_u64().unwrap() > 44);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_capture_video_frame_and_compressed_probe_when_ffmpeg_available() {
        let Some(ffmpeg) = find_executable_in_path("ffmpeg") else {
            return;
        };
        let dir = make_temp_test_dir("video_capture");
        let fdb = photo_engine::folder_db::FolderDb::open_in_dir(&dir).expect("open folder_db");

        let video_path = dir.join("kingfisher_clip.mp4");
        let video_str = video_path.to_string_lossy().into_owned();

        // 生成一段 1.2s 的真实 H.264/MPEG-4 测试视频 + 4200Hz 正弦鸟鸣音轨
        let gen_res = run_command_with_timeout(
            &ffmpeg,
            &[
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=0x1e3a2f:s=320x240:r=25:d=1.2",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=4200:sample_rate=44100:duration=1.2",
                "-shortest",
                "-pix_fmt",
                "yuv420p",
                &video_str,
            ],
            Duration::from_secs(10),
            1024 * 1024,
        );
        if gen_res.is_err() || !video_path.is_file() {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }

        // 在 folder_db 为源视频预先写入物种识别与 GPS 覆写，验证抓帧后自动继承
        let rec = build_manual_confirmed_recognition("普通翠鸟", Some("Alcedo atthis")).unwrap();
        fdb.upsert_recognition("kingfisher_clip.mp4", &rec).unwrap();
        fdb.set_geo_overrides_batch(&[photo_engine::folder_db::GeoOverride {
            rel_path: "kingfisher_clip.mp4".to_owned(),
            lat: 30.2456,
            lon: 120.1345,
            altitude: None,
            location_name: Some("杭州西湖".to_owned()),
            source: "manual".to_owned(),
            updated_at: "2026-05-01T08:00:00Z".to_owned(),
        }])
        .unwrap();
        drop(fdb);

        // 验证压缩视频 probe_media
        let probed = MediaStudioApi::probe_media(video_str.clone());
        assert_eq!(probed["ok"], true, "video probe failed: {probed}");
        assert_eq!(probed["mediaKind"], "video");
        assert_eq!(probed["width"], 320);
        assert_eq!(probed["height"], 240);
        assert_eq!(probed["waveformPeaks"].as_array().map(Vec::len), Some(96));
        if let Some(dom) = probed["dominantFreqHz"].as_f64() {
            assert!(
                (dom - 4_200.0).abs() < 80.0,
                "expected ~4200Hz in mp4 audio track, got {dom}"
            );
        }

        // 验证抓帧入库 + 物种/GPS 继承
        let cap_res = MediaStudioApi::capture_video_frame(json!({
            "videoPath": video_str,
            "timeSec": 0.52,
        }));
        assert_eq!(cap_res["ok"], true, "capture_video_frame failed: {cap_res}");
        let frame_name = cap_res["fileName"].as_str().unwrap().to_owned();
        assert!(
            frame_name.starts_with("kingfisher_clip_帧_00m00s_520"),
            "unexpected frame fileName: {frame_name}"
        );
        let frame_path = PathBuf::from(cap_res["savedPath"].as_str().unwrap());
        assert!(frame_path.is_file());
        let decoded_img = image::open(&frame_path).expect("captured frame must be valid JPEG");
        assert_eq!((decoded_img.width(), decoded_img.height()), (320, 240));

        let fdb2 = photo_engine::folder_db::FolderDb::open_in_dir(&dir).unwrap();
        let inherited_rec = fdb2
            .get_recognition(&frame_name)
            .unwrap()
            .expect("frame should inherit video recognition");
        assert_eq!(
            inherited_rec.taxon.as_ref().map(|t| t.cn_name.as_str()),
            Some("普通翠鸟")
        );
        let inherited_geo = fdb2
            .get_geo_override(&frame_name)
            .unwrap()
            .expect("frame should inherit video GPS override");
        assert!((inherited_geo.lat - 30.2456).abs() < 1e-5);
        assert_eq!(inherited_geo.location_name.as_deref(), Some("杭州西湖"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_wav_24bit_and_float32_probing_header_repair_and_clipping_metrics() {
        let dir = make_temp_test_dir("wav_formats_repair");

        // 1. 构造 32-bit IEEE Float WAV（含 JUNK 扩展块 + 5200 Hz 鸟鸣）验证纯 Rust 解析
        let f32_path = dir.join("float32_bird.wav");
        {
            let sr = 48_000u32;
            let frames = 24_000usize; // 0.5s
            let data_bytes = (frames * 4) as u32;
            let junk_payload = [0u8; 10];
            let riff_size = 4 + (8 + 10) + (8 + 16) + (8 + data_bytes);
            let mut buf = Vec::with_capacity((8 + riff_size) as usize);
            buf.extend_from_slice(b"RIFF");
            buf.extend_from_slice(&riff_size.to_le_bytes());
            buf.extend_from_slice(b"WAVE");
            buf.extend_from_slice(b"JUNK");
            buf.extend_from_slice(&10u32.to_le_bytes());
            buf.extend_from_slice(&junk_payload);
            buf.extend_from_slice(b"fmt ");
            buf.extend_from_slice(&16u32.to_le_bytes());
            buf.extend_from_slice(&3u16.to_le_bytes()); // IEEE Float
            buf.extend_from_slice(&1u16.to_le_bytes()); // mono
            buf.extend_from_slice(&sr.to_le_bytes());
            buf.extend_from_slice(&(sr * 4).to_le_bytes());
            buf.extend_from_slice(&4u16.to_le_bytes());
            buf.extend_from_slice(&32u16.to_le_bytes());
            buf.extend_from_slice(b"data");
            buf.extend_from_slice(&data_bytes.to_le_bytes());
            for i in 0..frames {
                let t = i as f64 / f64::from(sr);
                let s = (0.25 * (std::f64::consts::TAU * 5_200.0 * t).sin()) as f32;
                buf.extend_from_slice(&s.to_le_bytes());
            }
            std::fs::write(&f32_path, &buf).unwrap();
        }

        let probed_f32 = MediaStudioApi::probe_media(f32_path.to_string_lossy().into_owned());
        assert_eq!(probed_f32["ok"], true);
        assert_eq!(probed_f32["audioCodec"], "PCM Float");
        assert_eq!(probed_f32["bitDepth"], 32);
        assert!((probed_f32["durationSec"].as_f64().unwrap() - 0.5).abs() < 0.005);
        assert!(
            (probed_f32["dominantFreqHz"].as_f64().unwrap() - 5_200.0).abs() < 35.0,
            "got {}",
            probed_f32["dominantFreqHz"]
        );

        // 2. 构造 24-bit PCM WAV 验证纯 Rust 解析
        let pcm24_path = dir.join("pcm24_bird.wav");
        {
            let sr = 44_100u32;
            let frames = 22_050usize; // 0.5s
            let data_bytes = (frames * 3) as u32;
            let riff_size = 36 + data_bytes;
            let mut buf = Vec::with_capacity((8 + riff_size) as usize);
            buf.extend_from_slice(b"RIFF");
            buf.extend_from_slice(&riff_size.to_le_bytes());
            buf.extend_from_slice(b"WAVEfmt ");
            buf.extend_from_slice(&16u32.to_le_bytes());
            buf.extend_from_slice(&1u16.to_le_bytes());
            buf.extend_from_slice(&1u16.to_le_bytes());
            buf.extend_from_slice(&sr.to_le_bytes());
            buf.extend_from_slice(&(sr * 3).to_le_bytes());
            buf.extend_from_slice(&3u16.to_le_bytes());
            buf.extend_from_slice(&24u16.to_le_bytes());
            buf.extend_from_slice(b"data");
            buf.extend_from_slice(&data_bytes.to_le_bytes());
            for i in 0..frames {
                let t = i as f64 / f64::from(sr);
                let s = (0.5 * (std::f64::consts::TAU * 2_400.0 * t).sin() * 8_388_607.0).round()
                    as i32;
                let le = s.to_le_bytes();
                buf.extend_from_slice(&[le[0], le[1], le[2]]);
            }
            std::fs::write(&pcm24_path, &buf).unwrap();
        }
        let probed_24 = MediaStudioApi::probe_media(pcm24_path.to_string_lossy().into_owned());
        assert_eq!(probed_24["ok"], true);
        assert_eq!(probed_24["bitDepth"], 24);
        assert!(
            (probed_24["dominantFreqHz"].as_f64().unwrap() - 2_400.0).abs() < 35.0,
            "got {}",
            probed_24["dominantFreqHz"]
        );

        // 3. 模拟被 SIGINT 中断的子进程 WAV（RIFF=0, data=0x7FFFFFFF + 尾部多 1 个残缺字节）及满幅削波检测
        let broken_path = dir.join("interrupted.wav");
        {
            let mut raw = Vec::new();
            let mut hdr = build_wav_16le_header(48_000, 1, 0x7FFF_FFFF);
            hdr[4..8].copy_from_slice(&0u32.to_le_bytes());
            raw.extend_from_slice(&hdr);
            for _ in 0..12_000 {
                raw.extend_from_slice(&32_600i16.to_le_bytes()); // 0.995 >= 0.98 触发削波告警
            }
            raw.push(0xAB); // 奇数残缺尾字节
            std::fs::write(&broken_path, &raw).unwrap();
        }

        let (_, rms_db, peak_db, level_norm, clipping, live_peaks) =
            compute_live_recording_metrics(&broken_path, 48_000, 1);
        assert!(clipping, "peak ~0.995 must flag clipping=true");
        assert!(peak_db > -0.2 && rms_db > -0.5);
        assert!((level_norm - 1.0).abs() < 0.02);
        assert_eq!(live_peaks.len(), 48);

        let repaired = repair_wav_chunk_lengths(&broken_path, 48_000, 1).expect("repair wav");
        assert_eq!(repaired.total_frames(), 12_000);
        assert!((repaired.duration_sec() - 0.25).abs() < 0.001);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
