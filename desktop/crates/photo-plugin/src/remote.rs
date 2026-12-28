use crate::PluginError;
use crate::installer;
use crate::registry::{InstalledPlugin, hex_lower};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const HTTP_RECV_RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
const HTTP_PER_READ_TIMEOUT: Duration = Duration::from_secs(30);
const HTTP_REGISTRY_GLOBAL_TIMEOUT: Duration = Duration::from_secs(60);

fn registry_http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(HTTP_CONNECT_TIMEOUT))
        .timeout_recv_response(Some(HTTP_RECV_RESPONSE_TIMEOUT))
        .timeout_per_read(Some(HTTP_PER_READ_TIMEOUT))
        .timeout_global(Some(HTTP_REGISTRY_GLOBAL_TIMEOUT))
        .build()
        .into()
}

fn download_http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(HTTP_CONNECT_TIMEOUT))
        .timeout_recv_response(Some(HTTP_RECV_RESPONSE_TIMEOUT))
        .timeout_per_read(Some(HTTP_PER_READ_TIMEOUT))
        .build()
        .into()
}

/// 远端 `registry.json` 索引根结构（Desktop 与 Android Pica 共用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteRegistry {
    pub schema: u32,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub mirrors: Vec<String>,
    #[serde(default)]
    pub bundles: Vec<RemoteBundle>,
    #[serde(default)]
    pub plugins: Vec<RemotePlugin>,
}

/// 远端套装条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteBundle {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub plugins: Vec<String>,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub estimated_ram_mb: u32,
}

/// 远端插件条目（含多版本 `releases[]`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemotePlugin {
    pub id: String,
    pub name: String,
    pub category: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub vendor: Option<String>,
    #[serde(default)]
    pub targets: Vec<String>,
    pub license: String,
    #[serde(default)]
    pub commercial_ok: bool,
    #[serde(default)]
    pub estimated_ram_mb: Option<u32>,
    #[serde(default)]
    pub releases: Vec<RemoteRelease>,
}

/// 远端单文件摘要（Android 与客户端校验共用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFileInfo {
    pub path: String,
    pub size_bytes: u64,
    pub sha256: String,
}

/// 远端发布的单个版本条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteRelease {
    pub version: String,
    pub pitta_version: String,
    #[serde(default)]
    pub wit_world: Option<String>,
    #[serde(default)]
    pub onnx_opset: Option<u32>,
    pub archive: String,
    /// 可选的备用下载外链列表（按序回退，供 Pipit 外链归集站填写主/备直链）。
    #[serde(default)]
    pub archive_mirrors: Vec<String>,
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(default)]
    pub files: Vec<RemoteFileInfo>,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub recommends: Vec<String>,
    #[serde(default)]
    pub enhances: Vec<String>,
}

/// 面向当前宿主挑选出的最优兼容发布版。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRelease {
    pub release: RemoteRelease,
    pub skipped_newer_version: Option<String>,
}

/// 单个远端插件的版本解析结论。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseResolution {
    pub plugin_id: String,
    pub resolved: Option<ResolvedRelease>,
    pub latest_version: Option<String>,
    pub incompatible_reason: Option<String>,
}

/// 按语义化版本降序过滤 `releases[]`，为当前宿主挑选最高兼容发布版；
/// 若更高版本仅因 `pittaVersion` / ABI 不兼容而被跳过，通过 `skipped_newer_version` 温和提示而非误报更新红点。
pub fn resolve_best_release(
    plugin: &RemotePlugin,
    host_version: &semver::Version,
    host_max_opset: u32,
    supported_wit_worlds: &[&str],
    target: &str,
) -> ReleaseResolution {
    if !plugin.targets.is_empty() && !plugin.targets.iter().any(|t| t == target) {
        return ReleaseResolution {
            plugin_id: plugin.id.clone(),
            resolved: None,
            latest_version: plugin.releases.first().map(|r| r.version.clone()),
            incompatible_reason: Some(format!("目标平台 {:?} 不包含 '{}'", plugin.targets, target)),
        };
    }

    let mut parsed: Vec<(semver::Version, &RemoteRelease)> = plugin
        .releases
        .iter()
        .filter_map(|r| {
            semver::Version::parse(r.version.trim())
                .ok()
                .map(|v| (v, r))
        })
        .collect();
    parsed.sort_by(|a, b| b.0.cmp(&a.0));

    let latest_version = parsed.first().map(|(v, _)| v.to_string());
    let mut skipped_newer: Option<String> = None;
    let mut last_reason: Option<String> = None;

    for (ver, rel) in parsed {
        let req_ok = semver::VersionReq::parse(rel.pitta_version.trim())
            .map(|req| req.matches(host_version))
            .unwrap_or(false);
        let opset_ok = rel
            .onnx_opset
            .map(|op| op <= host_max_opset)
            .unwrap_or(true);
        let wit_ok = rel
            .wit_world
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|w| supported_wit_worlds.contains(&w))
            .unwrap_or(true);

        if req_ok && opset_ok && wit_ok {
            return ReleaseResolution {
                plugin_id: plugin.id.clone(),
                resolved: Some(ResolvedRelease {
                    release: rel.clone(),
                    skipped_newer_version: skipped_newer,
                }),
                latest_version,
                incompatible_reason: None,
            };
        }

        if skipped_newer.is_none() {
            skipped_newer = Some(ver.to_string());
        }
        last_reason = Some(if !req_ok {
            format!("需 Pitta {}", rel.pitta_version)
        } else if !opset_ok {
            format!("需 ONNX opset <= {}", host_max_opset)
        } else {
            "WIT ABI 版本不兼容".to_string()
        });
    }

    ReleaseResolution {
        plugin_id: plugin.id.clone(),
        resolved: None,
        latest_version,
        incompatible_reason: last_reason,
    }
}

fn strip_ascii_scheme<'a>(s: &'a str, scheme: &str) -> Option<&'a str> {
    let prefix = s.get(..scheme.len())?;
    prefix
        .eq_ignore_ascii_case(scheme)
        .then(|| &s[scheme.len()..])
}

fn has_http_scheme(s: &str) -> bool {
    strip_ascii_scheme(s, "http://").is_some() || strip_ascii_scheme(s, "https://").is_some()
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// 将 `file://` URI 解析为本地文件路径（兼容 `file:///C:/...`、`file://localhost/C:/...`、
/// `file://C:\...`、`file://server/share/...` 以及 UTF-8 百分号编码）。
fn file_uri_to_local_path(url: &str) -> Option<PathBuf> {
    let rest = strip_ascii_scheme(url.trim(), "file://")?;
    if rest.is_empty() {
        return None;
    }
    let decoded_or_raw =
        |s: &str| -> String { percent_decode_utf8(s).unwrap_or_else(|| s.to_string()) };
    if let Some(after_local) = strip_ascii_scheme(rest, "localhost/") {
        let path_str = decoded_or_raw(&format!("/{after_local}"));
        return Some(normalize_decoded_file_uri_path(path_str));
    }
    if rest.starts_with('/') {
        let path_str = decoded_or_raw(rest);
        return Some(normalize_decoded_file_uri_path(path_str));
    }
    let decoded = decoded_or_raw(rest);
    // 兼容历史 `format!("file://{}", path.display())` 产生的 `file://C:\...`
    let b = decoded.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return Some(PathBuf::from(decoded));
    }
    #[cfg(windows)]
    {
        if let Some((host, share)) = decoded.split_once('/')
            && !host.is_empty()
            && !share.is_empty()
        {
            return Some(PathBuf::from(format!(
                r"\\{}\{}",
                host,
                share.replace('/', "\\")
            )));
        }
    }
    Some(PathBuf::from(decoded))
}

fn normalize_decoded_file_uri_path(decoded: String) -> PathBuf {
    #[cfg(windows)]
    {
        let b = decoded.as_bytes();
        if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
            return PathBuf::from(decoded[1..].replace('/', "\\"));
        }
    }
    PathBuf::from(decoded)
}

/// 读取远端或本地 `registry.json`（支持 `http://`, `https://` 与 `file://`，协议名大小写不敏感）。
pub fn fetch_registry(url: &str) -> Result<RemoteRegistry, PluginError> {
    let trimmed = url.trim();
    if let Some(file_path) = file_uri_to_local_path(trimmed) {
        let content = std::fs::read_to_string(&file_path)?;
        let reg: RemoteRegistry = serde_json::from_str(&content)?;
        return Ok(reg);
    }
    if has_http_scheme(trimmed) {
        let agent = registry_http_agent();
        let body = agent
            .get(trimmed)
            .call()
            .map_err(|e| PluginError::Http(e.to_string()))?
            .into_body()
            .read_to_string()
            .map_err(|e| PluginError::Http(e.to_string()))?;
        let reg: RemoteRegistry = serde_json::from_str(&body)?;
        return Ok(reg);
    }
    // 兜底允许直接传入本地路径
    let content = std::fs::read_to_string(Path::new(trimmed))?;
    Ok(serde_json::from_str(&content)?)
}

fn push_candidate_url(out: &mut Vec<String>, raw: &str, mirrors: &[String]) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    if has_http_scheme(trimmed) || strip_ascii_scheme(trimmed, "file://").is_some() {
        if !out.iter().any(|u| u == trimmed) {
            out.push(trimmed.to_string());
        }
        return;
    }
    for m in mirrors {
        let base = m.trim().trim_end_matches(['/', '\\']);
        if base.is_empty() {
            continue;
        }
        let rel = trimmed.trim_start_matches(['/', '\\']);
        let url = format!("{base}/{rel}");
        if !out.iter().any(|u| u == &url) {
            out.push(url);
        }
    }
}

/// 按主归档与 `archiveMirrors` 回退流式下载 `.pp` 插件包，支持取消、字节进度回调与 SHA-256 校验，通过后原子安装。
pub fn download_and_install_release(
    mirrors: &[String],
    release: &RemoteRelease,
    user_plugins_dir: &Path,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<InstalledPlugin, PluginError> {
    let mut candidate_urls: Vec<String> = Vec::new();
    push_candidate_url(&mut candidate_urls, &release.archive, mirrors);
    for extra in &release.archive_mirrors {
        push_candidate_url(&mut candidate_urls, extra, mirrors);
    }

    if candidate_urls.is_empty() {
        return Err(PluginError::Http("未配置任何插件下载镜像源".into()));
    }

    let staging_dir = user_plugins_dir.join(".staging");
    std::fs::create_dir_all(&staging_dir)?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let part_path = staging_dir.join(format!("dl-{}-{nanos}.part", std::process::id()));

    let mut last_err: Option<PluginError> = None;

    for url in &candidate_urls {
        if cancel.load(Ordering::Relaxed) {
            let _ = std::fs::remove_file(&part_path);
            return Err(PluginError::Cancelled);
        }

        let res = stream_download_to_part(
            url,
            &part_path,
            release.size_bytes,
            &release.sha256,
            cancel,
            &mut on_progress,
        );
        match res {
            Ok(()) => {
                let installed = installer::install_archive(&part_path, user_plugins_dir);
                let _ = std::fs::remove_file(&part_path);
                return installed;
            }
            Err(PluginError::Cancelled) => {
                let _ = std::fs::remove_file(&part_path);
                return Err(PluginError::Cancelled);
            }
            Err(e) => {
                let _ = std::fs::remove_file(&part_path);
                last_err = Some(e);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| PluginError::Http("所有镜像源下载失败".into())))
}

fn stream_download_to_part(
    url: &str,
    part_path: &Path,
    expected_size: u64,
    expected_sha256: &str,
    cancel: &AtomicBool,
    on_progress: &mut impl FnMut(u64, u64),
) -> Result<(), PluginError> {
    let trimmed_url = url.trim();
    let trimmed_sha = expected_sha256.trim();
    let local_file = file_uri_to_local_path(trimmed_url);
    if local_file.is_none()
        && (trimmed_sha.len() != 64 || !trimmed_sha.chars().all(|c| c.is_ascii_hexdigit()))
    {
        return Err(PluginError::IntegrityMismatch {
            file: trimmed_url.to_string(),
            reason: "远端下载必须提供有效的 64 位 SHA-256 校验值".into(),
        });
    }

    let mut reader: Box<dyn Read> = if let Some(local) = local_file {
        Box::new(std::fs::File::open(&local)?)
    } else {
        let agent = download_http_agent();
        let resp = agent
            .get(trimmed_url)
            .call()
            .map_err(|e| PluginError::Http(e.to_string()))?;
        Box::new(resp.into_body().into_reader())
    };

    let mut out = std::fs::File::create(part_path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut downloaded = 0u64;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(PluginError::Cancelled);
        }
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
        downloaded += n as u64;
        on_progress(downloaded, expected_size);
    }
    out.flush()?;

    if expected_size > 0 && downloaded != expected_size {
        return Err(PluginError::IntegrityMismatch {
            file: url.to_string(),
            reason: format!(
                "下载字节数不匹配: 期望 {}, 实际 {}",
                expected_size, downloaded
            ),
        });
    }
    if !trimmed_sha.is_empty() {
        let actual_sha = hex_lower(&hasher.finalize());
        if !actual_sha.eq_ignore_ascii_case(trimmed_sha) {
            return Err(PluginError::IntegrityMismatch {
                file: url.to_string(),
                reason: format!(
                    "归档 SHA-256 不匹配: 期望 {}, 实际 {}",
                    trimmed_sha, actual_sha
                ),
            });
        }
    }

    Ok(())
}

/// 内置默认官方索引目录（断网时市场页也可展示官方套装与原子插件目录）。
pub fn builtin_default_registry() -> RemoteRegistry {
    RemoteRegistry {
        schema: 1,
        updated_at: "2026-12-16".to_string(),
        mirrors: vec![
            "https://github.com/mtaech/nest/releases/download/models-v1/".to_string(),
        ],
        bundles: vec![
            RemoteBundle {
                id: "bundle.birding".into(),
                name: "观鸟专精套装".into(),
                summary: "高召回鸟类检测与 10,480 种鸟类精认".into(),
                plugins: vec![
                    "pitta.detector.bird".into(),
                    "pitta.classifier.birdtrace".into(),
                    "pitta.recognition.workbench".into(),
                ],
                total_bytes: 262_573_245,
                estimated_ram_mb: 404,
            },
            RemoteBundle {
                id: "bundle.all-species".into(),
                name: "自然博物全物种套装".into(),
                summary: "8.69 万类动植物真菌识别与语义搜图".into(),
                plugins: vec![
                    "pitta.detector.general".into(),
                    "pitta.classifier.bioclip25".into(),
                    "pitta.recognition.workbench".into(),
                ],
                total_bytes: 1_048_946_468,
                estimated_ram_mb: 1154,
            },
            RemoteBundle {
                id: "bundle.full-synergy".into(),
                name: "全能协同套装".into(),
                summary: "鸟类精认 + BioCLIP 交叉核验 + 全物种识别 + 语义搜图".into(),
                plugins: vec![
                    "pitta.detector.bird".into(),
                    "pitta.classifier.birdtrace".into(),
                    "pitta.detector.general".into(),
                    "pitta.classifier.bioclip25".into(),
                    "pitta.recognition.workbench".into(),
                ],
                total_bytes: 1_311_519_713,
                estimated_ram_mb: 1534,
            },
        ],
        plugins: vec![
            RemotePlugin {
                id: "pitta.detector.bird".into(),
                name: "鸟类高召回检测器 (YOLO11s)".into(),
                category: "recognition".into(),
                summary: Some("专职鸟类与哺乳主体高召回外部可升级检测插件（含 COCO 类别映射）".into()),
                vendor: Some("Pitta Official".into()),
                targets: vec!["desktop".into()],
                license: "AGPL-3.0".into(),
                commercial_ok: false,
                estimated_ram_mb: Some(100),
                releases: vec![RemoteRelease {
                    version: "1.0.0".into(),
                    pitta_version: ">=0.2.0, <2.0.0".into(),
                    wit_world: None,
                    onnx_opset: Some(18),
                    archive: "pitta.detector.bird-1.0.0.pp".into(),
                    archive_mirrors: vec![],
                    size_bytes: 38_053_200,
                    sha256: String::new(),
                    files: vec![],
                    requires: vec![],
                    recommends: vec![],
                    enhances: vec![],
                }],
            },
            RemotePlugin {
                id: "pitta.classifier.birdtrace".into(),
                name: "BirdTrace 鸟类专精识别".into(),
                category: "recognition".into(),
                summary: Some("10,480 种全球鸟类细粒度分类，支持无 BioCLIP 独立防误检守卫".into()),
                vendor: Some("Pitta Official".into()),
                targets: vec!["desktop".into(), "android".into()],
                license: "CC-BY-NC-4.0".into(),
                commercial_ok: false,
                estimated_ram_mb: Some(280),
                releases: vec![RemoteRelease {
                    version: "1.0.0".into(),
                    pitta_version: ">=0.2.0, <2.0.0".into(),
                    wit_world: None,
                    onnx_opset: Some(18),
                    archive: "pitta.classifier.birdtrace-1.0.0.pp".into(),
                    archive_mirrors: vec![],
                    size_bytes: 224_521_462,
                    sha256: String::new(),
                    files: vec![],
                    requires: vec![],
                    recommends: vec!["pitta.detector.bird@^1.0".into()],
                    enhances: vec!["extension:recognize.taxon_index(can_verify_coarse=true)".into()],
                }],
            },
            RemotePlugin {
                id: "pitta.detector.general".into(),
                name: "通用生物主体检测器 (YOLOv8s-OIV7)".into(),
                category: "recognition".into(),
                summary: Some("覆盖昆虫、植物、真菌与野生动物的外部可升级检测插件（含 153 类 OIV7 映射）".into()),
                vendor: Some("Pitta Official".into()),
                targets: vec!["desktop".into()],
                license: "AGPL-3.0".into(),
                commercial_ok: false,
                estimated_ram_mb: Some(120),
                releases: vec![RemoteRelease {
                    version: "1.0.0".into(),
                    pitta_version: ">=0.2.0, <2.0.0".into(),
                    wit_world: None,
                    onnx_opset: Some(18),
                    archive: "pitta.detector.general-1.0.0.pp".into(),
                    archive_mirrors: vec![],
                    size_bytes: 45_690_500,
                    sha256: String::new(),
                    files: vec![],
                    requires: vec![],
                    recommends: vec![],
                    enhances: vec![],
                }],
            },
            RemotePlugin {
                id: "pitta.classifier.bioclip25".into(),
                name: "BioCLIP 2.5 全物种识别（中国 8.69 万类）".into(),
                category: "recognition".into(),
                summary: Some("ViT-H/14 INT8 视觉编码器 + 86,935 类动植物真菌零样本分类与以图搜图".into()),
                vendor: Some("Pitta Official".into()),
                targets: vec!["desktop".into()],
                license: "MIT".into(),
                commercial_ok: true,
                estimated_ram_mb: Some(1010),
                releases: vec![RemoteRelease {
                    version: "2026.12.0".into(),
                    pitta_version: ">=0.2.0, <2.0.0".into(),
                    wit_world: None,
                    onnx_opset: Some(18),
                    archive: "pitta.classifier.bioclip25-2026.12.0.pp".into(),
                    archive_mirrors: vec![],
                    size_bytes: 1_003_260_828,
                    sha256: String::new(),
                    files: vec![],
                    requires: vec![],
                    recommends: vec!["pitta.detector.general@^1.0".into()],
                    enhances: vec![],
                }],
            },
            RemotePlugin {
                id: "pitta.recognition.workbench".into(),
                name: "AI 识别工作台".into(),
                category: "recognition".into(),
                summary: Some("轻量化无权重 AI 识别交互工作台（识别浮层、主体校核、物种卡片、设置页、快速识图与物种修正）".into()),
                vendor: Some("Pitta Official".into()),
                targets: vec!["desktop".into()],
                license: "MIT".into(),
                commercial_ok: true,
                estimated_ram_mb: Some(24),
                releases: vec![RemoteRelease {
                    version: "1.0.0".into(),
                    pitta_version: ">=0.2.0, <2.0.0".into(),
                    wit_world: None,
                    onnx_opset: None,
                    archive: "pitta.recognition.workbench-1.0.0.pp".into(),
                    archive_mirrors: vec![],
                    size_bytes: 4_194_304,
                    sha256: String::new(),
                    files: vec![],
                    requires: vec![],
                    recommends: vec![],
                    enhances: vec![],
                }],
            },
            RemotePlugin {
                id: "pitta.enhance.scunet-psnr".into(),
                name: "SCUNet 高感图像降噪 (PSNR)".into(),
                category: "enhance".into(),
                summary: Some("高 ISO 飞羽/暗光实拍降噪，100% 还原细节质感（Apache-2.0 可商用）".into()),
                vendor: Some("Pitta Official".into()),
                targets: vec!["desktop".into()],
                license: "Apache-2.0".into(),
                commercial_ok: true,
                estimated_ram_mb: Some(450),
                releases: vec![RemoteRelease {
                    version: "1.0.0".into(),
                    pitta_version: ">=0.2.0, <2.0.0".into(),
                    wit_world: None,
                    onnx_opset: Some(18),
                    archive: "pitta.enhance.scunet-psnr-1.0.0.pp".into(),
                    archive_mirrors: vec![],
                    size_bytes: 76_936_854,
                    sha256: String::new(),
                    files: vec![],
                    requires: vec![],
                    recommends: vec![],
                    enhances: vec![],
                }],
            },
            bundled_remote_plugin(
                "pitta.bundled.archive-ingest",
                "存储卡增量导入与模板归档",
                "interop",
                "存储卡去重增量导入与按物种/日期命名模板归档",
                vec![],
            ),
            bundled_remote_plugin(
                "pitta.bundled.bird-pose-tagger",
                "鸟类姿态标签（飞版）",
                "tagging",
                "基于视觉几何与可选语义原型的鸟类飞行姿态（飞版）自动打标",
                vec![],
            ),
            bundled_remote_plugin(
                "pitta.bundled.birding-atlas",
                "观鸟名录与新种保护体系",
                "view",
                "鸟种名录视图、个人新种 Lifer 统计与国家重点保护名录叠加标注",
                vec![],
            ),
            bundled_remote_plugin(
                "pitta.bundled.birding-records",
                "观鸟记录互通",
                "interop",
                "eBird CSV 与中国观鸟记录中心台账导出及历史观测记录导入",
                vec!["pitta.bundled.birding-atlas".into()],
            ),
            bundled_remote_plugin(
                "pitta.bundled.birdreport-sync",
                "观鸟记录中心",
                "sync",
                "同步中国观鸟记录中心（birdreport.cn）个人观鸟报告与记录，并与本地照片双向绑定及多鸟同框非破坏物种反写",
                vec![],
            ),
            bundled_remote_plugin(
                "pitta.bundled.duplicates",
                "近重复照片检测",
                "culling",
                "基于 dHash 感知哈希的连拍/同景近重复照片聚类与清理助手",
                vec![],
            ),
            bundled_remote_plugin(
                "pitta.bundled.ebird-sync",
                "eBird 观鸟记录",
                "sync",
                "同步 eBird 个人观鸟清单（MyEBirdData CSV/ZIP 与官方 API 2.0 按清单号秒拉），并与本地照片双向绑定及多鸟同框非破坏物种反写",
                vec![],
            ),
            bundled_remote_plugin(
                "pitta.bundled.export-studio",
                "出图工坊",
                "studio",
                "EXIF 边框水印、物种名片与多图拼图卡排版导出",
                vec![],
            ),
            bundled_remote_plugin(
                "pitta.bundled.footprint-map",
                "离线足迹地图",
                "view",
                "离线省界底图、GPS 足迹点位聚类与拍摄地点探索",
                vec![],
            ),
            bundled_remote_plugin(
                "pitta.bundled.multimodal-media",
                "视频与鸟鸣录音预览",
                "view",
                "视频元数据卡片与底部宽幅声纹频谱预览抽屉",
                vec![],
            ),
            bundled_remote_plugin(
                "pitta.bundled.nest-sync",
                "Nest 四端个人记录同步",
                "sync",
                "同步观测物种名录、个人新种与精选照片元数据至 Nest 服务端",
                vec![],
            ),
            bundled_remote_plugin(
                "pitta.bundled.smart-cull",
                "AI 画质评分与连拍初筛",
                "culling",
                "主体锐度/鸟眼锐度评分与三档连拍自动选优",
                vec![],
            ),
            bundled_remote_plugin(
                "pitta.bundled.xmp-interop",
                "XMP 旁车与外部编辑器",
                "interop",
                "Adobe XMP 旁车无损读写互通与外部修图软件调起",
                vec![],
            ),
        ],
    }
}

fn bundled_remote_plugin(
    id: &str,
    name: &str,
    category: &str,
    summary: &str,
    requires: Vec<String>,
) -> RemotePlugin {
    RemotePlugin {
        id: id.into(),
        name: name.into(),
        category: category.into(),
        summary: Some(summary.into()),
        vendor: Some("Pitta Official".into()),
        targets: vec!["desktop".into()],
        license: "GPL-3.0-or-later".into(),
        commercial_ok: true,
        estimated_ram_mb: Some(0),
        releases: vec![RemoteRelease {
            version: "0.2.0".into(),
            pitta_version: ">=0.2.0, <2.0.0".into(),
            wit_world: None,
            onnx_opset: None,
            archive: format!("{id}-0.2.0.pp"),
            archive_mirrors: vec![],
            size_bytes: 0,
            sha256: String::new(),
            files: vec![],
            requires,
            recommends: vec![],
            enhances: vec![],
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::sha256_file_hex;
    use tempfile::TempDir;

    #[test]
    fn test_resolve_best_release_selects_highest_compatible_and_notes_newer() {
        let plugin = RemotePlugin {
            id: "pitta.classifier.birdtrace".into(),
            name: "BirdTrace".into(),
            category: "recognition".into(),
            summary: None,
            vendor: None,
            targets: vec!["desktop".into(), "android".into()],
            license: "CC-BY-NC-4.0".into(),
            commercial_ok: false,
            estimated_ram_mb: Some(280),
            releases: vec![
                RemoteRelease {
                    version: "1.0.0".into(),
                    pitta_version: ">=0.2.0, <2.0.0".into(),
                    wit_world: None,
                    onnx_opset: Some(18),
                    archive: "v1.0.0.pp".into(),
                    archive_mirrors: vec![],
                    size_bytes: 100,
                    sha256: "".into(),
                    files: vec![],
                    requires: vec![],
                    recommends: vec![],
                    enhances: vec![],
                },
                RemoteRelease {
                    version: "1.2.0".into(),
                    pitta_version: ">=0.3.0, <2.0.0".into(),
                    wit_world: None,
                    onnx_opset: Some(19),
                    archive: "v1.2.0.pp".into(),
                    archive_mirrors: vec![],
                    size_bytes: 100,
                    sha256: "".into(),
                    files: vec![],
                    requires: vec![],
                    recommends: vec![],
                    enhances: vec![],
                },
            ],
        };

        let host_020 = semver::Version::new(0, 2, 0);
        let res = resolve_best_release(&plugin, &host_020, 21, &["pitta:plugin@0.1.0"], "desktop");
        let resolved = res.resolved.unwrap();
        assert_eq!(resolved.release.version, "1.0.0");
        assert_eq!(resolved.skipped_newer_version.as_deref(), Some("1.2.0"));

        let host_030 = semver::Version::new(0, 3, 0);
        let res2 = resolve_best_release(&plugin, &host_030, 21, &["pitta:plugin@0.1.0"], "desktop");
        let resolved2 = res2.resolved.unwrap();
        assert_eq!(resolved2.release.version, "1.2.0");
        assert_eq!(resolved2.skipped_newer_version, None);
    }

    #[test]
    fn test_fetch_file_registry_and_download_install_with_mirror_fallback_and_cancel() {
        let tmp = TempDir::new().unwrap();
        let src_dir = tmp.path().join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("model.onnx"), b"model-bytes").unwrap();
        let file_sha = sha256_file_hex(&src_dir.join("model.onnx")).unwrap();
        std::fs::write(
            src_dir.join("plugin.toml"),
            format!(
                r#"
schema = 1
id = "pitta.test.remote"
name = "Remote Test"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0"
license = "MIT"
commercial_ok = true

[process]
command = "bin/photo-plugin-vision"

[[extensions]]
point = "recognize.detector"
driver = "process"

[[files]]
path = "model.onnx"
size_bytes = 11
sha256 = "{file_sha}"
"#
            ),
        )
        .unwrap();

        let mirror_dir = tmp.path().join("mirror");
        std::fs::create_dir_all(&mirror_dir).unwrap();
        let pack_path = mirror_dir.join("pitta.test.remote-1.0.0.pp");
        installer::create_plugin_archive(&src_dir, &pack_path).unwrap();
        let pack_sha = sha256_file_hex(&pack_path).unwrap();
        let pack_size = std::fs::metadata(&pack_path).unwrap().len();

        let reg = RemoteRegistry {
            schema: 1,
            updated_at: "2026-12-15".into(),
            mirrors: vec![
                format!("file://{}", tmp.path().join("missing_mirror").display()),
                format!("file://{}", mirror_dir.display()),
            ],
            bundles: vec![],
            plugins: vec![RemotePlugin {
                id: "pitta.test.remote".into(),
                name: "Remote Test".into(),
                category: "recognition".into(),
                summary: None,
                vendor: None,
                targets: vec!["desktop".into()],
                license: "MIT".into(),
                commercial_ok: true,
                estimated_ram_mb: Some(50),
                releases: vec![RemoteRelease {
                    version: "1.0.0".into(),
                    pitta_version: ">=0.2.0".into(),
                    wit_world: None,
                    onnx_opset: None,
                    archive: "pitta.test.remote-1.0.0.pp".into(),
                    archive_mirrors: vec![],
                    size_bytes: pack_size,
                    sha256: pack_sha,
                    files: vec![],
                    requires: vec![],
                    recommends: vec![],
                    enhances: vec![],
                }],
            }],
        };

        let reg_path = tmp.path().join("registry.json");
        std::fs::write(&reg_path, serde_json::to_string_pretty(&reg).unwrap()).unwrap();
        let fetched = fetch_registry(&format!("file://{}", reg_path.display())).unwrap();
        assert_eq!(fetched.plugins.len(), 1);
        // 标准三斜杠 file:/// URI（含 Windows `/C:/...` 形态）同样可读取
        let standard_uri = {
            let norm = reg_path.to_string_lossy().replace('\\', "/");
            if norm.starts_with('/') {
                format!("file://{norm}")
            } else {
                format!("file:///{norm}")
            }
        };
        let fetched_std = fetch_registry(&standard_uri).unwrap();
        assert_eq!(fetched_std.plugins.len(), 1);

        let user_dir = tmp.path().join("user_plugins");
        let cancel = AtomicBool::new(false);
        let mut last_progress = 0u64;
        let installed = download_and_install_release(
            &fetched.mirrors,
            &fetched.plugins[0].releases[0],
            &user_dir,
            &cancel,
            |done, _total| {
                last_progress = done;
            },
        )
        .unwrap();
        assert_eq!(installed.manifest.id, "pitta.test.remote");
        assert_eq!(last_progress, pack_size);

        // 取消标志生效
        cancel.store(true, Ordering::Relaxed);
        let cancelled = download_and_install_release(
            &fetched.mirrors,
            &fetched.plugins[0].releases[0],
            &user_dir,
            &cancel,
            |_, _| {},
        );
        assert!(matches!(cancelled, Err(PluginError::Cancelled)));
    }

    #[test]
    fn test_remote_http_download_rejects_empty_or_invalid_sha256() {
        let tmp = TempDir::new().unwrap();
        let part = tmp.path().join("dl.part");
        let cancel = AtomicBool::new(false);

        for (url, sha) in [
            ("https://example.invalid/plugin.pp", ""),
            ("http://example.invalid/plugin.pp", "   "),
            ("HTTPS://example.invalid/plugin.pp", ""),
            ("  https://example.invalid/plugin.pp  ", ""),
            ("HTTP://example.invalid/plugin.pp", ""),
            ("https://example.invalid/plugin.pp", "deadbeef"),
        ] {
            let err =
                stream_download_to_part(url, &part, 0, sha, &cancel, &mut |_, _| {}).unwrap_err();
            assert!(
                matches!(err, PluginError::IntegrityMismatch { .. }),
                "远端 URL {url} 缺少合法 sha256 应直接拒绝，实际: {err:?}"
            );
        }
    }

    #[test]
    fn test_builtin_default_registry_includes_all_12_bundled_plugins() {
        let reg = builtin_default_registry();
        let ids: std::collections::BTreeSet<&str> =
            reg.plugins.iter().map(|p| p.id.as_str()).collect();
        let expected_bundled = [
            "pitta.bundled.archive-ingest",
            "pitta.bundled.bird-pose-tagger",
            "pitta.bundled.birding-atlas",
            "pitta.bundled.birding-records",
            "pitta.bundled.birdreport-sync",
            "pitta.bundled.duplicates",
            "pitta.bundled.ebird-sync",
            "pitta.bundled.export-studio",
            "pitta.bundled.footprint-map",
            "pitta.bundled.multimodal-media",
            "pitta.bundled.nest-sync",
            "pitta.bundled.smart-cull",
            "pitta.bundled.xmp-interop",
            "pitta.recognition.workbench",
        ];
        for id in expected_bundled {
            assert!(
                ids.contains(id),
                "builtin_default_registry 缺少官方插件 {id}"
            );
        }
        assert_eq!(reg.plugins.len(), 19);
        let host_ver = crate::host_version();
        for plugin in &reg.plugins {
            let res = resolve_best_release(
                plugin,
                &host_ver,
                crate::HOST_MAX_ONNX_OPSET,
                crate::SUPPORTED_WIT_WORLDS,
                "desktop",
            );
            assert!(
                res.resolved.is_some(),
                "内置索引插件 {} 应解析出兼容版本",
                plugin.id
            );
        }
    }

    #[test]
    fn test_download_install_falls_back_to_archive_mirrors_with_sha256_check() {
        let tmp = TempDir::new().unwrap();
        let src_dir = tmp.path().join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("model.onnx"), b"mirror-bytes").unwrap();
        let file_sha = sha256_file_hex(&src_dir.join("model.onnx")).unwrap();
        std::fs::write(
            src_dir.join("plugin.toml"),
            format!(
                r#"
schema = 1
id = "pitta.test.mirror"
name = "Mirror Test"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0"
license = "MIT"
commercial_ok = true

[process]
command = "bin/photo-plugin-vision"

[[extensions]]
point = "recognize.detector"
driver = "process"

[[files]]
path = "model.onnx"
size_bytes = 12
sha256 = "{file_sha}"
"#
            ),
        )
        .unwrap();

        let pack_path = tmp.path().join("pitta.test.mirror-1.0.0.pp");
        installer::create_plugin_archive(&src_dir, &pack_path).unwrap();
        let pack_sha = sha256_file_hex(&pack_path).unwrap();
        let pack_size = std::fs::metadata(&pack_path).unwrap().len();

        let release = RemoteRelease {
            version: "1.0.0".into(),
            pitta_version: ">=0.2.0".into(),
            wit_world: None,
            onnx_opset: None,
            archive: format!("file://{}", tmp.path().join("missing-primary.pp").display()),
            archive_mirrors: vec![format!("file://{}", pack_path.display())],
            size_bytes: pack_size,
            sha256: pack_sha,
            files: vec![],
            requires: vec![],
            recommends: vec![],
            enhances: vec![],
        };

        let user_dir = tmp.path().join("user_plugins");
        let cancel = AtomicBool::new(false);
        let installed =
            download_and_install_release(&[], &release, &user_dir, &cancel, |_d, _t| {}).unwrap();
        assert_eq!(installed.manifest.id, "pitta.test.mirror");
    }
}
