use crate::PluginError;
use crate::extension_points::{ActionGroupId, ExtensionPointId, PluginPermission};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// 原生进程插件运行配置（`[process]`）。宿主直接启动该进程，不提供沙箱隔离。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProcessDecl {
    /// 可执行文件：相对插件目录的路径，或 `PATH` 中的命令名。
    pub command: String,
    /// 命令行参数。
    pub args: Vec<String>,
    /// 附加环境变量。
    pub env: BTreeMap<String, String>,
    /// 单次请求超时（毫秒）；缺省由宿主使用默认值。
    pub timeout_ms: Option<u64>,
}

/// 插件依赖声明（支持 `id@^1.0` 与 `extension:<point>(k=v)` 语法）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DependenciesDecl {
    pub requires: Vec<String>,
    pub recommends: Vec<String>,
    pub enhances: Vec<String>,
}

/// 单个扩展点挂载声明（`[[extensions]]`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtensionDecl {
    pub point: ExtensionPointId,
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub priority: Option<i32>,
    #[serde(flatten)]
    pub params: toml::Table,
}

impl ExtensionDecl {
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.params.get(key).and_then(|v| v.as_str())
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.params.get(key).and_then(|v| v.as_bool())
    }

    pub fn get_i64(&self, key: &str) -> Option<i64> {
        self.params.get(key).and_then(|v| v.as_integer())
    }

    pub fn get_f64(&self, key: &str) -> Option<f64> {
        self.params.get(key).and_then(|v| match v {
            toml::Value::Float(f) => Some(*f),
            toml::Value::Integer(i) => Some(*i as f64),
            _ => None,
        })
    }

    pub fn get_f32(&self, key: &str) -> Option<f32> {
        self.get_f64(key).map(|v| v as f32)
    }

    pub fn get_u32(&self, key: &str) -> Option<u32> {
        self.get_i64(key).and_then(|v| u32::try_from(v).ok())
    }

    pub fn get_string_list(&self, key: &str) -> Vec<String> {
        self.params
            .get(key)
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn get_table(&self, key: &str) -> Option<&toml::Table> {
        self.params.get(key).and_then(|v| v.as_table())
    }

    pub fn embed_space(&self) -> Option<&str> {
        self.get_str("embed_space")
    }

    pub fn dim(&self) -> Option<u32> {
        self.get_i64("dim").and_then(|v| u32::try_from(v).ok())
    }

    pub fn domains(&self) -> Vec<String> {
        self.get_string_list("domains")
    }

    pub fn trigger_classes(&self) -> Vec<String> {
        self.get_string_list("trigger_classes")
    }

    pub fn can_verify_coarse(&self) -> bool {
        self.get_bool("can_verify_coarse").unwrap_or(false)
    }

    pub fn placement(&self) -> Option<&str> {
        self.get_str("placement")
    }

    pub fn model_file(&self) -> Option<&str> {
        self.get_str("model_file")
    }

    pub fn map_file(&self) -> Option<&str> {
        self.get_str("map_file")
    }

    pub fn emb_npy(&self) -> Option<&str> {
        self.get_str("emb_npy")
    }

    pub fn labels_json(&self) -> Option<&str> {
        self.get_str("labels_json")
    }

    pub fn namespace(&self) -> Option<&str> {
        self.get_str("namespace")
    }

    pub fn threshold(&self) -> Option<f32> {
        self.get_f64("threshold").map(|v| v as f32)
    }

    pub fn prototypes_file(&self) -> Option<&str> {
        self.get_str("prototypes_file")
    }

    pub fn labels_file(&self) -> Option<&str> {
        self.get_str("labels_file")
    }

    pub fn badge_tags(&self) -> Vec<String> {
        self.get_string_list("badge_tags")
    }

    pub fn requires_domains(&self) -> Vec<String> {
        self.get_string_list("requires_domains")
    }

    pub fn class_map_file(&self) -> Option<&str> {
        self.get_str("class_map_file")
    }

    pub fn provided_classes(&self) -> Vec<String> {
        let primary = self.get_string_list("provided_classes");
        if !primary.is_empty() {
            primary
        } else {
            self.get_string_list("classes")
        }
    }

    pub fn is_bird_specialist(&self) -> bool {
        self.get_bool("is_bird_specialist").unwrap_or(false)
    }

    pub fn visible_when(&self) -> Option<&str> {
        self.get_str("visible_when")
    }

    pub fn order(&self) -> i32 {
        self.get_i64("order")
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(0)
    }

    pub fn width(&self) -> Option<f32> {
        self.get_f32("width")
    }

    pub fn badge(&self) -> Option<&str> {
        self.get_str("badge")
    }

    pub fn predicate(&self) -> Option<&str> {
        self.get_str("predicate")
    }
}

fn default_action_group() -> ActionGroupId {
    ActionGroupId::CommandPalette
}

/// 顶部菜单栏新建顶层菜单声明（`[[menus]]`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuDecl {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub anchor: Option<String>,
    #[serde(default)]
    pub order: i32,
    #[serde(default)]
    pub when: Option<String>,
}

/// 动作组挂载声明（`[[actions]]`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionDecl {
    pub id: String,
    pub label: String,
    #[serde(default = "default_action_group")]
    pub add_to_group: ActionGroupId,
    #[serde(default)]
    pub add_to_menu: Option<String>,
    #[serde(default)]
    pub separator_before: bool,
    #[serde(default)]
    pub separator_after: bool,
    #[serde(default)]
    pub when: Option<String>,
    #[serde(default)]
    pub shortcut: Option<String>,
    #[serde(default)]
    pub priority: Option<i32>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub variant: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub popover_slot: Option<String>,
    #[serde(default)]
    pub anchor: Option<String>,
    #[serde(default)]
    pub visible_when: Option<String>,
    #[serde(default)]
    pub enable_when: Option<String>,
    #[serde(default)]
    pub dynamic_presentation: bool,
}

impl ActionDecl {
    /// 归属的顶部菜单 ID：优先 `add_to_menu`，否则由 `ActionGroupId::MenuBar*` 推导。
    pub fn effective_menu_id(&self) -> Option<&str> {
        self.add_to_menu
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| self.add_to_group.menu_bar_id())
    }
    /// 有效可用性条件表达式：优先读取 `enable_when`，兼容旧 `when` 字段。
    pub fn effective_enable_when(&self) -> Option<&str> {
        self.enable_when
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.when
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
    }

    /// 动作交互形态（`button` / `split_button` / `popover` / `toggle`）。
    pub fn effective_kind(&self) -> &str {
        self.kind
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("button")
    }

    /// 按钮视觉变体（`primary` / `secondary` / `ghost` / `danger`）。
    pub fn effective_variant(&self) -> &str {
        self.variant
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("secondary")
    }
}

/// 包内受校验文件清单（`[[files]]`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDecl {
    pub path: String,
    pub size_bytes: u64,
    pub sha256: String,
}

impl FileDecl {
    /// 校验包内相对路径合法性（严禁绝对路径、驱动器前缀、`..` 与反斜杠穿越）。
    pub fn validate_relative_path(raw: &str) -> Result<(), PluginError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(PluginError::PathTraversal("文件路径为空".into()));
        }
        if trimmed.starts_with('/') || trimmed.starts_with('\\') || trimmed.contains('\\') {
            return Err(PluginError::PathTraversal(format!(
                "非法绝对路径或反斜杠: {raw}"
            )));
        }
        // 拒绝 Windows 盘符前缀如 C:foo
        if trimmed.as_bytes().get(1) == Some(&b':') && trimmed.as_bytes()[0].is_ascii_alphabetic() {
            return Err(PluginError::PathTraversal(format!("非法驱动器路径: {raw}")));
        }
        let path = Path::new(trimmed);
        for comp in path.components() {
            match comp {
                std::path::Component::Normal(_) => {}
                _ => {
                    return Err(PluginError::PathTraversal(format!(
                        "路径包含非法组件: {raw}"
                    )));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingOption {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SettingFieldKind {
    Toggle,
    Slider {
        min: f64,
        max: f64,
        step: f64,
    },
    Select {
        options: Vec<SettingOption>,
    },
    Text {
        #[serde(default)]
        secret: bool,
        #[serde(default)]
        placeholder: Option<String>,
    },
    Number {
        #[serde(default)]
        min: Option<f64>,
        #[serde(default)]
        max: Option<f64>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingFieldSchema {
    pub key: String,
    pub label: String,
    #[serde(flatten)]
    pub kind: SettingFieldKind,
    #[serde(default)]
    pub default_value: Option<toml::Value>,
    #[serde(default)]
    pub description: Option<String>,
}

/// `plugin.toml`（Schema v1）完整清单。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub schema: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub category: String,
    #[serde(default)]
    pub vendor: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub pitta_version: Option<String>,
    #[serde(default)]
    pub min_pitta_version: Option<String>,
    /// 原生进程插件配置（`[process]`）。
    #[serde(default)]
    pub process: Option<ProcessDecl>,
    #[serde(default)]
    pub wit_world: Option<String>,
    #[serde(default)]
    pub onnx_opset: Option<u32>,
    pub license: String,
    #[serde(default)]
    pub commercial_ok: bool,
    #[serde(default)]
    pub estimated_ram_mb: Option<u32>,
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub permissions: Vec<PluginPermission>,
    #[serde(default)]
    pub dependencies: DependenciesDecl,
    #[serde(default)]
    pub extensions: Vec<ExtensionDecl>,
    #[serde(default)]
    pub menus: Vec<MenuDecl>,
    #[serde(default)]
    pub actions: Vec<ActionDecl>,
    #[serde(default)]
    pub files: Vec<FileDecl>,
    #[serde(default)]
    pub settings_schema: Vec<SettingFieldSchema>,
}

/// 校验插件 ID 格式：仅允许 `[a-z0-9._-]`，禁止空串、`..`、首尾点号/连字符。
pub fn validate_plugin_id(id: &str) -> Result<(), PluginError> {
    if id.is_empty() || id.len() > 128 {
        return Err(PluginError::InvalidManifest(format!(
            "插件 ID 长度非法: '{id}'"
        )));
    }
    if id.contains("..") {
        return Err(PluginError::PathTraversal(format!(
            "插件 ID 禁止包含 '..': '{id}'"
        )));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
    {
        return Err(PluginError::InvalidManifest(format!(
            "插件 ID 仅允许 [a-z0-9._-]: '{id}'"
        )));
    }
    let first = id.as_bytes()[0];
    let last = id.as_bytes()[id.len() - 1];
    if !first.is_ascii_alphanumeric() || !last.is_ascii_alphanumeric() {
        return Err(PluginError::InvalidManifest(format!(
            "插件 ID 首尾必须为字母或数字: '{id}'"
        )));
    }
    Ok(())
}

impl PluginManifest {
    pub fn from_toml_str(src: &str) -> Result<Self, PluginError> {
        let manifest: Self = toml::from_str(src)?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn from_toml_file(path: &Path) -> Result<Self, PluginError> {
        let content = std::fs::read_to_string(path)?;
        Self::from_toml_str(&content)
    }

    pub fn parsed_version(&self) -> Result<semver::Version, PluginError> {
        Ok(semver::Version::parse(self.version.trim())?)
    }

    /// 解析宿主版本兼容区间：优先读取 `pitta_version`，缺省回退兼容旧字段 `min_pitta_version`。
    pub fn effective_pitta_version_req(&self) -> Result<semver::VersionReq, PluginError> {
        if let Some(req) = self
            .pitta_version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(semver::VersionReq::parse(req)?);
        }
        if let Some(min_v) = self
            .min_pitta_version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let first = min_v.chars().next().unwrap_or_default();
            let expr = if matches!(first, '>' | '<' | '=' | '~' | '^') {
                min_v.to_string()
            } else {
                format!(">={min_v}")
            };
            return Ok(semver::VersionReq::parse(&expr)?);
        }
        Err(PluginError::InvalidManifest(format!(
            "插件 '{}' 缺少 pitta_version（或 min_pitta_version）声明",
            self.id
        )))
    }

    /// 校验清单语法与关键字段合法性。
    pub fn validate(&self) -> Result<(), PluginError> {
        if self.schema == 0 {
            return Err(PluginError::InvalidManifest("schema 不能为 0".into()));
        }
        validate_plugin_id(&self.id)?;
        if self.name.trim().is_empty() {
            return Err(PluginError::InvalidManifest("name 不能为空".into()));
        }
        if self.category.trim().is_empty() {
            return Err(PluginError::InvalidManifest("category 不能为空".into()));
        }
        if self.license.trim().is_empty() {
            return Err(PluginError::InvalidManifest("license 不能为空".into()));
        }
        let _ = self.parsed_version()?;
        let _ = self.effective_pitta_version_req()?;
        if self.extensions.is_empty() {
            return Err(PluginError::InvalidManifest(format!(
                "插件 '{}' 至少需声明一个 [[extensions]]",
                self.id
            )));
        }
        for menu in &self.menus {
            if menu.id.trim().is_empty() {
                return Err(PluginError::InvalidManifest(format!(
                    "插件 '{}' 的 [[menus]] 存在空 id",
                    self.id
                )));
            }
            if menu.label.trim().is_empty() {
                return Err(PluginError::InvalidManifest(format!(
                    "插件 '{}' 的菜单 '{}' label 不能为空",
                    self.id, menu.id
                )));
            }
        }
        for file in &self.files {
            FileDecl::validate_relative_path(&file.path)?;
            if !file.sha256.is_empty()
                && (file.sha256.len() != 64 || !file.sha256.chars().all(|c| c.is_ascii_hexdigit()))
            {
                return Err(PluginError::InvalidManifest(format!(
                    "文件 '{}' sha256 格式非法",
                    file.path
                )));
            }
        }
        if let Some(process) = &self.process {
            let command = process.command.trim();
            if command.is_empty() {
                return Err(PluginError::InvalidManifest(
                    "process.command 不能为空".into(),
                ));
            }
            // 无论是否包含路径分隔符，均校验禁止 `..`、`.`、绝对路径与 Windows 盘符前缀（如 `C:foo`）。
            FileDecl::validate_relative_path(command)?;
        }
        Ok(())
    }

    pub fn total_files_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size_bytes).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_manifest_parse_birdtrace_and_params() {
        let toml_src = r#"
schema = 1
id = "pitta.classifier.birdtrace"
name = "BirdTrace 鸟类专精识别"
version = "1.0.0"
category = "recognition"
vendor = "Pitta Official"
pitta_version = ">=0.2.0, <2.0.0"
onnx_opset = 18
license = "CC-BY-NC-4.0"
commercial_ok = false
estimated_ram_mb = 280
targets = ["desktop", "android"]
permissions = ["photo.read"]

[dependencies]
recommends = ["pitta.detector.bird@^1.0"]
enhances = ["extension:recognize.taxon_index(can_verify_coarse=true)"]

[[extensions]]
point = "recognize.specialist"
driver = "onnx_softmax_classifier"
domains = ["Aves"]
trigger_classes = ["bird"]
priority = 100
model_file = "birdtrace.onnx"
map_file = "birdtrace_map.json"

[extensions.preprocess]
input_size = 384
crop_mode = "square_context"
pad_scale = 1.30

[extensions.routing]
standalone_min_det_score = 0.45
standalone_min_confidence = 35.0
standalone_allow_whole_image = false

[[files]]
path = "birdtrace.onnx"
size_bytes = 222385590
sha256 = "0f2c02591ac1e85146b8964d33a174f29ecfb52334bf42e3e3bcf91743a46e31"
"#;

        let m = PluginManifest::from_toml_str(toml_src).unwrap();
        assert_eq!(m.id, "pitta.classifier.birdtrace");
        assert_eq!(m.onnx_opset, Some(18));
        assert!(!m.commercial_ok);
        let ext = &m.extensions[0];
        assert_eq!(ext.point, ExtensionPointId::RecognizeSpecialist);
        assert_eq!(ext.domains(), vec!["Aves".to_string()]);
        assert_eq!(ext.trigger_classes(), vec!["bird".to_string()]);
        assert_eq!(ext.model_file(), Some("birdtrace.onnx"));
        let routing = ext.get_table("routing").unwrap();
        assert_eq!(
            routing
                .get("standalone_allow_whole_image")
                .and_then(|v| v.as_bool()),
            Some(false)
        );
    }

    #[test]
    fn test_manifest_legacy_min_pitta_version_and_id_validation() {
        let toml_src = r#"
schema = 1
id = "org.example.custom-export"
name = "自定义导出"
version = "0.1.0"
category = "interop"
min_pitta_version = "0.2.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "record.exporter"
driver = "declarative_json"
"#;
        let m = PluginManifest::from_toml_str(toml_src).unwrap();
        let req = m.effective_pitta_version_req().unwrap();
        assert!(req.matches(&semver::Version::new(0, 2, 0)));
        assert!(!req.matches(&semver::Version::new(0, 1, 9)));

        // 非法 ID / 路径穿越拦截
        assert!(validate_plugin_id("../evil").is_err());
        assert!(validate_plugin_id("BadUpper").is_err());
        assert!(validate_plugin_id(".leading-dot").is_err());
        assert!(validate_plugin_id("a..b").is_err());
        assert!(FileDecl::validate_relative_path("../secret.txt").is_err());
        assert!(FileDecl::validate_relative_path("/etc/passwd").is_err());
        assert!(FileDecl::validate_relative_path("C:\\evil.dll").is_err());
        assert!(FileDecl::validate_relative_path("sub/model.onnx").is_ok());
    }

    #[test]
    fn test_process_command_rejects_traversal_and_drive_prefix_without_slashes() {
        let parse_with_cmd = |cmd: &str| {
            let src = format!(
                r#"
schema = 1
id = "org.example.proc-cmd"
name = "Cmd Test"
version = "1.0.0"
category = "interop"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "{cmd}"

[[extensions]]
point = "metadata.sidecar"
driver = "process"
"#
            );
            PluginManifest::from_toml_str(&src)
        };

        for bad in [
            "..",
            ".",
            "C:foo",
            "c:evil.exe",
            "/bin/sh",
            "../evil",
            "bin\\\\evil.exe",
        ] {
            assert!(
                parse_with_cmd(bad).is_err(),
                "process.command='{bad}' 应被拒绝"
            );
        }
        for good in ["python3", "plugin.py", "bin/photo-plugin-xmp"] {
            assert!(
                parse_with_cmd(good).is_ok(),
                "process.command='{good}' 应通过校验"
            );
        }
    }

    #[test]
    fn test_action_decl_backward_compat_and_phase2_fields() {
        let src = r#"
schema = 1
id = "org.example.action-phase2"
name = "Action Phase 2"
version = "1.0.0"
category = "view"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "ui.popover"
driver = "declarative_ui"
slot_id = "opts"
width = 320
order = 5

[[actions]]
id = "legacy.btn"
label = "旧动作"
add_to_group = "GridActionBar"
when = "has_selection"

[[actions]]
id = "modern.split"
label = "新分离按钮"
add_to_group = "HeaderPrimaryToolbar"
icon = "sparkles"
variant = "primary"
kind = "split_button"
popover_slot = "opts"
anchor = "first"
visible_when = "has_extension:recognize.*"
enable_when = "has_items && !is_recognizing"
dynamic_presentation = true
"#;
        let m = PluginManifest::from_toml_str(src).unwrap();
        assert_eq!(m.extensions[0].width(), Some(320.0));
        assert_eq!(m.extensions[0].order(), 5);
        assert_eq!(m.actions.len(), 2);

        let legacy = &m.actions[0];
        assert_eq!(legacy.effective_enable_when(), Some("has_selection"));
        assert_eq!(legacy.effective_kind(), "button");
        assert_eq!(legacy.effective_variant(), "secondary");
        assert!(!legacy.dynamic_presentation);

        let modern = &m.actions[1];
        assert_eq!(modern.add_to_group, ActionGroupId::HeaderPrimaryToolbar);
        assert_eq!(modern.icon.as_deref(), Some("sparkles"));
        assert_eq!(modern.effective_variant(), "primary");
        assert_eq!(modern.effective_kind(), "split_button");
        assert_eq!(modern.popover_slot.as_deref(), Some("opts"));
        assert_eq!(modern.anchor.as_deref(), Some("first"));
        assert_eq!(
            modern.visible_when.as_deref(),
            Some("has_extension:recognize.*")
        );
        assert_eq!(
            modern.effective_enable_when(),
            Some("has_items && !is_recognizing")
        );
        assert!(modern.dynamic_presentation);
        assert_eq!(modern.add_to_menu, None);
        assert!(!modern.separator_before);
        assert!(!modern.separator_after);
    }

    #[test]
    fn test_manifest_menus_and_menu_bar_actions() {
        let src = r#"
schema = 1
id = "org.example.menu-ext"
name = "菜单栏扩展测试"
version = "1.0.0"
category = "view"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "ui.menu_bar"
driver = "declarative_ui"

[[menus]]
id = "telemetry"
label = "观测"
anchor = "before:tools"
order = 10
when = "has_dir"

[[actions]]
id = "telemetry.sync"
label = "同步记录"
add_to_group = "menu_bar_birding"
separator_before = true
anchor = "after:bird_lookup"

[[actions]]
id = "telemetry.custom"
label = "自定义面板"
add_to_menu = "telemetry"
separator_after = true
priority = 50
"#;
        let m = PluginManifest::from_toml_str(src).unwrap();
        assert_eq!(m.menus.len(), 1);
        assert_eq!(m.menus[0].id, "telemetry");
        assert_eq!(m.menus[0].label, "观测");
        assert_eq!(m.menus[0].anchor.as_deref(), Some("before:tools"));
        assert_eq!(m.menus[0].order, 10);
        assert_eq!(m.menus[0].when.as_deref(), Some("has_dir"));

        assert_eq!(m.actions[0].add_to_group, ActionGroupId::MenuBarBirding);
        assert_eq!(m.actions[0].effective_menu_id(), Some("birding"));
        assert!(m.actions[0].separator_before);
        assert!(!m.actions[0].separator_after);

        assert_eq!(m.actions[1].effective_menu_id(), Some("telemetry"));
        assert!(!m.actions[1].separator_before);
        assert!(m.actions[1].separator_after);
    }
}
