use crate::PluginError;
use crate::extension_points::{ActionGroupId, ExtensionPointId, PluginPermission};
use crate::manifest::{ActionDecl, ExtensionDecl, MenuDecl, PluginManifest, ProcessDecl};
use crate::registry::PluginOrigin;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;

/// 四维版本兼容性校验报告。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompatibilityReport {
    pub compatible: bool,
    pub reasons: Vec<String>,
}

impl CompatibilityReport {
    pub fn summary(&self) -> Option<String> {
        if self.compatible {
            None
        } else {
            Some(self.reasons.join("; "))
        }
    }
}

/// 执行四维版本兼容性检查（Schema / 宿主 Pitta SemVer / Target / Runtime ABI）。
pub fn check_manifest_compat(
    manifest: &PluginManifest,
    host_version: &semver::Version,
    host_max_schema: u32,
    host_max_opset: u32,
    supported_wit_worlds: &[&str],
    target: &str,
) -> CompatibilityReport {
    let mut reasons = Vec::new();

    // 1. 清单语法层
    if manifest.schema == 0 || manifest.schema > host_max_schema {
        reasons.push(format!(
            "清单 schema={} 不受当前宿主支持 (最高支持 v{})",
            manifest.schema, host_max_schema
        ));
    }

    // 2. 宿主版本层
    match manifest.effective_pitta_version_req() {
        Ok(req) => {
            if !req.matches(host_version) {
                reasons.push(format!("需要 Pitta {}，当前宿主为 {}", req, host_version));
            }
        }
        Err(e) => reasons.push(format!("pitta_version 声明无效: {e}")),
    }

    // 3. 消费端目标
    if !manifest.targets.is_empty() && !manifest.targets.iter().any(|t| t == target) {
        reasons.push(format!(
            "插件仅支持 targets={:?}，当前目标为 '{}'",
            manifest.targets, target
        ));
    }

    // 4. 运行时 ABI 层（onnx_opset / wit_world）
    if let Some(opset) = manifest.onnx_opset
        && opset > host_max_opset
    {
        reasons.push(format!(
            "onnx_opset={} 超出当前运行时上限 {}",
            opset, host_max_opset
        ));
    }
    if let Some(world) = manifest
        .wit_world
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !supported_wit_worlds.contains(&world)
    {
        reasons.push(format!(
            "wit_world='{}' 不在当前支持列表 {:?} 中",
            world, supported_wit_worlds
        ));
    }

    CompatibilityReport {
        compatible: reasons.is_empty(),
        reasons,
    }
}

/// 解析后的依赖表达式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencySpec {
    Plugin {
        id: String,
        version_req: Option<semver::VersionReq>,
    },
    Extension {
        point: ExtensionPointId,
        constraints: Vec<(String, String)>,
    },
}

impl DependencySpec {
    /// 解析 `id`, `id@^1.0`, 或 `extension:<point>(k=v, ...)`。
    pub fn parse(raw: &str) -> Result<Self, PluginError> {
        let s = raw.trim();
        if let Some(rest) = s.strip_prefix("extension:") {
            let (point_str, constraints) = if let Some(open) = rest.find('(') {
                let close = rest.rfind(')').ok_or_else(|| {
                    PluginError::InvalidManifest(format!("依赖括号未闭合: {raw}"))
                })?;
                let p = &rest[..open];
                let body = &rest[open + 1..close];
                let mut pairs = Vec::new();
                for item in body.split(',') {
                    let trimmed = item.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let (k, v) = trimmed.split_once('=').ok_or_else(|| {
                        PluginError::InvalidManifest(format!("依赖约束缺少 '=': {raw}"))
                    })?;
                    pairs.push((
                        k.trim().to_string(),
                        v.trim().trim_matches('"').trim_matches('\'').to_string(),
                    ));
                }
                (p, pairs)
            } else {
                (rest, Vec::new())
            };

            let point = ExtensionPointId::parse(point_str).ok_or_else(|| {
                PluginError::InvalidManifest(format!("依赖引用未知扩展点: '{point_str}'"))
            })?;
            return Ok(Self::Extension { point, constraints });
        }

        if let Some((id_part, req_part)) = s.split_once('@') {
            let req = semver::VersionReq::parse(req_part.trim())?;
            return Ok(Self::Plugin {
                id: id_part.trim().to_string(),
                version_req: Some(req),
            });
        }

        if s.is_empty() {
            return Err(PluginError::InvalidManifest("空依赖表达式".into()));
        }

        Ok(Self::Plugin {
            id: s.to_string(),
            version_req: None,
        })
    }

    pub fn is_satisfied_by(&self, enabled_plugins: &[&PluginManifest]) -> bool {
        match self {
            Self::Plugin { id, version_req } => enabled_plugins.iter().any(|p| {
                if p.id != *id {
                    return false;
                }
                match version_req {
                    None => true,
                    Some(req) => p.parsed_version().map(|v| req.matches(&v)).unwrap_or(false),
                }
            }),
            Self::Extension { point, constraints } => enabled_plugins.iter().any(|p| {
                p.extensions.iter().any(|ext| {
                    let point_ok = ext.point == *point
                        || (*point == ExtensionPointId::RecognizeClassifier
                            && ext.point.is_classifier());
                    if !point_ok {
                        return false;
                    }
                    constraints
                        .iter()
                        .all(|(k, expected)| extension_param_matches(ext, k, expected))
                })
            }),
        }
    }

    pub fn references_plugin(&self, target: &PluginManifest) -> bool {
        match self {
            Self::Plugin { id, .. } => id == &target.id,
            Self::Extension { point, constraints } => target.extensions.iter().any(|ext| {
                let point_ok = ext.point == *point
                    || (*point == ExtensionPointId::RecognizeClassifier
                        && ext.point.is_classifier());
                point_ok
                    && constraints
                        .iter()
                        .all(|(k, expected)| extension_param_matches(ext, k, expected))
            }),
        }
    }
}

fn extension_param_matches(ext: &ExtensionDecl, key: &str, expected: &str) -> bool {
    let val = if key == "driver" {
        return ext.driver.as_deref() == Some(expected);
    } else {
        ext.params.get(key)
    };
    let Some(v) = val else {
        return false;
    };
    match v {
        toml::Value::String(s) => s == expected,
        toml::Value::Boolean(b) => b.to_string() == expected,
        toml::Value::Integer(i) => i.to_string() == expected,
        toml::Value::Float(f) => f.to_string() == expected,
        toml::Value::Array(arr) => arr.iter().any(|item| match item {
            toml::Value::String(s) => s == expected,
            toml::Value::Integer(i) => i.to_string() == expected,
            _ => false,
        }),
        _ => false,
    }
}

/// 返回插件尚未满足的 `requires` 列表（若依赖语法本身无效也视为缺失项）。
pub fn missing_requires_for(
    manifest: &PluginManifest,
    enabled_plugins: &[&PluginManifest],
) -> Vec<String> {
    manifest
        .dependencies
        .requires
        .iter()
        .filter(|raw| match DependencySpec::parse(raw) {
            Ok(spec) => !spec.is_satisfied_by(enabled_plugins),
            Err(_) => true,
        })
        .cloned()
        .collect()
}

/// 计算禁用 `target_id` 后会失去必要依赖而需连带禁用的上层插件 ID 列表。
pub fn dependents_affected_by_disable(
    target_id: &str,
    enabled_plugins: &[&PluginManifest],
) -> Vec<String> {
    let mut disabled_set: BTreeSet<String> = BTreeSet::new();
    disabled_set.insert(target_id.to_string());
    let mut affected = Vec::new();

    loop {
        let mut changed = false;
        let remaining_enabled: Vec<&PluginManifest> = enabled_plugins
            .iter()
            .copied()
            .filter(|p| !disabled_set.contains(&p.id))
            .collect();

        for plugin in &remaining_enabled {
            let broken = !missing_requires_for(plugin, &remaining_enabled).is_empty();
            if broken && disabled_set.insert(plugin.id.clone()) {
                affected.push(plugin.id.clone());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    affected
}

/// 解析待安装队列：自动补齐缺失的 `requires`（优先由 `available` 匹配插件或扩展提供），按依赖在前拓扑返回 ID。
pub fn resolve_install_queue(
    requested_ids: &[String],
    already_enabled: &[&PluginManifest],
    available: &[&PluginManifest],
) -> Vec<String> {
    // 已启用集合本身就是已满足依赖的插件，必须和本次待安装插件一起参与依赖判定。
    let mut planned: BTreeMap<String, &PluginManifest> =
        already_enabled.iter().map(|m| (m.id.clone(), *m)).collect();
    let mut order = Vec::new();
    let mut visiting = BTreeSet::new();
    let mut stack: VecDeque<String> = requested_ids.iter().cloned().collect();

    fn visit<'a>(
        id: &str,
        available: &[&'a PluginManifest],
        planned: &mut BTreeMap<String, &'a PluginManifest>,
        visiting: &mut BTreeSet<String>,
        order: &mut Vec<String>,
    ) {
        if planned.contains_key(id) || visiting.contains(id) {
            return;
        }
        let Some(manifest) = available.iter().copied().find(|m| m.id == id) else {
            return;
        };
        visiting.insert(id.to_string());
        for raw_req in &manifest.dependencies.requires {
            if let Ok(spec) = DependencySpec::parse(raw_req) {
                let satisfied = {
                    let planned_refs: Vec<&PluginManifest> = planned.values().copied().collect();
                    spec.is_satisfied_by(&planned_refs)
                };
                if !satisfied {
                    let provider = match &spec {
                        DependencySpec::Plugin {
                            id: dep_id,
                            version_req,
                        } => available.iter().copied().find(|m| {
                            m.id == *dep_id
                                && version_req.as_ref().map_or(true, |req| {
                                    m.parsed_version().map(|v| req.matches(&v)).unwrap_or(false)
                                })
                        }),
                        DependencySpec::Extension { .. } => available
                            .iter()
                            .copied()
                            .find(|m| spec.references_plugin(m)),
                    };
                    if let Some(dep_manifest) = provider {
                        visit(&dep_manifest.id, available, planned, visiting, order);
                    }
                }
            }
        }
        visiting.remove(id);
        if !planned.contains_key(id) {
            planned.insert(id.to_string(), manifest);
            order.push(id.to_string());
        }
    }

    while let Some(id) = stack.pop_front() {
        visit(&id, available, &mut planned, &mut visiting, &mut order);
    }

    order
}

/// 已启用插件向某一扩展点注册的具体绑定。
#[derive(Debug, Clone, PartialEq)]
pub struct ExtensionBinding {
    pub plugin_id: String,
    pub plugin_name: String,
    pub decl: ExtensionDecl,
    /// 所属插件的原生进程配置（`[process]`）。
    pub process: Option<ProcessDecl>,
    /// 所属插件的安装目录（进程插件解析相对命令用）。
    pub install_dir: Option<PathBuf>,
}

/// 已启用插件向某一动作组注册的动作条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundAction {
    pub plugin_id: String,
    pub decl: ActionDecl,
}

/// 已启用插件声明的顶部菜单栏顶层菜单。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundMenu {
    pub plugin_id: String,
    pub decl: MenuDecl,
}

/// 宿主当前已启用能力快照（供 `photo-recognize` 与 `photo-ui` 按扩展点动态裁剪/装配）。
#[derive(Debug, Clone, Default)]
pub struct EffectiveCapabilities {
    pub enabled_plugins: BTreeSet<String>,
    /// 已启用插件的来源层映射（`plugin_id -> origin`），用于区分内置与外部插件。
    pub origins: BTreeMap<String, PluginOrigin>,
    /// 已启用插件的权限快照映射（`plugin_id -> permissions`），供进程池直接透传权限，免去启动时重读 `plugin.toml`。
    pub permissions: BTreeMap<String, Vec<PluginPermission>>,
    pub bindings: Vec<ExtensionBinding>,
    pub menus: Vec<BoundMenu>,
    pub actions: Vec<BoundAction>,
    pub has_any_recognition: bool,
    pub has_image_taggers: bool,
    pub has_image_denoisers: bool,
    pub has_coarse_verifier: bool,
    pub has_aves_capability: bool,
    pub total_estimated_ram_mb: u32,
}

/// 通用锚点排序（支持 `first`、`last`、`before:<id>`、`after:<id>`，未知锚点安全落到 `last` 之前）。
fn sort_by_anchor<'a, T>(
    raw: Vec<&'a T>,
    anchor_of: impl Fn(&T) -> Option<&str>,
    matches_target: impl Fn(&T, &str) -> bool,
) -> Vec<&'a T> {
    if raw.iter().all(|item| anchor_of(item).is_none()) {
        return raw;
    }

    let mut first = Vec::new();
    let mut middle = Vec::new();
    let mut last = Vec::new();
    let mut relative: Vec<(&'a T, bool, String)> = Vec::new();

    for item in raw {
        match anchor_of(item).map(str::trim) {
            Some("first") => first.push(item),
            Some("last") => last.push(item),
            Some(spec) if spec.starts_with("before:") => {
                let target = spec["before:".len()..].trim();
                if target.is_empty() {
                    middle.push(item);
                } else {
                    relative.push((item, true, target.to_string()));
                }
            }
            Some(spec) if spec.starts_with("after:") => {
                let target = spec["after:".len()..].trim();
                if target.is_empty() {
                    middle.push(item);
                } else {
                    relative.push((item, false, target.to_string()));
                }
            }
            _ => middle.push(item),
        }
    }

    let last_count = last.len();
    let mut ordered = Vec::with_capacity(first.len() + middle.len() + last.len() + relative.len());
    ordered.extend(first);
    ordered.extend(middle);
    ordered.extend(last);

    let mut pending = relative;
    for _ in 0..=pending.len() {
        if pending.is_empty() {
            break;
        }
        let mut next_pending = Vec::new();
        let mut progressed = false;
        for (item, is_before, target) in pending {
            if let Some(pos) = ordered.iter().position(|e| matches_target(e, &target)) {
                let insert_idx = if is_before { pos } else { pos + 1 };
                ordered.insert(insert_idx, item);
                progressed = true;
            } else {
                next_pending.push((item, is_before, target));
            }
        }
        pending = next_pending;
        if !progressed {
            break;
        }
    }

    if !pending.is_empty() {
        let insert_at = ordered.len().saturating_sub(last_count);
        for (idx, (item, _, _)) in pending.into_iter().enumerate() {
            ordered.insert(insert_at + idx, item);
        }
    }

    ordered
}

impl EffectiveCapabilities {
    pub fn from_enabled_manifests<'a>(
        manifests: impl IntoIterator<Item = &'a PluginManifest>,
    ) -> Self {
        let mut caps = Self::default();

        for m in manifests {
            caps.enabled_plugins.insert(m.id.clone());
            caps.permissions.insert(m.id.clone(), m.permissions.clone());
            caps.total_estimated_ram_mb = caps
                .total_estimated_ram_mb
                .saturating_add(m.estimated_ram_mb.unwrap_or(0));

            for ext in &m.extensions {
                match ext.point {
                    ExtensionPointId::RecognizeDetector => {
                        caps.has_any_recognition = true;
                        if ext.provided_classes().iter().any(|c| c == "bird")
                            || ext.is_bird_specialist()
                        {
                            caps.has_aves_capability = true;
                        }
                    }
                    ExtensionPointId::RecognizeVisualEmbedder => {
                        caps.has_any_recognition = true;
                    }
                    ExtensionPointId::RecognizeClassifier => {
                        caps.has_any_recognition = true;
                        let domains = ext.domains();
                        let triggers = ext.trigger_classes();
                        if (domains.is_empty() && triggers.is_empty())
                            || domains.iter().any(|d| d == "Aves")
                            || triggers.iter().any(|c| c == "bird")
                        {
                            caps.has_aves_capability = true;
                        }
                        if ext.can_verify_coarse() {
                            caps.has_coarse_verifier = true;
                        }
                    }
                    ExtensionPointId::RecognizeTaxonIndex => {
                        caps.has_any_recognition = true;
                        caps.has_aves_capability = true;
                        if ext.can_verify_coarse()
                            || ext.driver.as_deref() == Some("npy_cosine_index")
                        {
                            caps.has_coarse_verifier = true;
                        }
                    }
                    ExtensionPointId::RecognizeSpecialist => {
                        caps.has_any_recognition = true;
                        if ext.domains().iter().any(|d| d == "Aves")
                            || ext.trigger_classes().iter().any(|c| c == "bird")
                        {
                            caps.has_aves_capability = true;
                        }
                        if ext.can_verify_coarse() {
                            caps.has_coarse_verifier = true;
                        }
                    }
                    ExtensionPointId::RecognizeTextSemantic
                    | ExtensionPointId::RecognizeAudioClassifier => {
                        caps.has_any_recognition = true;
                    }
                    ExtensionPointId::RecognizeImageTagger => {
                        caps.has_image_taggers = true;
                    }
                    ExtensionPointId::EnhanceDenoiser => {
                        caps.has_image_denoisers = true;
                    }
                    _ => {}
                }

                caps.bindings.push(ExtensionBinding {
                    plugin_id: m.id.clone(),
                    plugin_name: m.name.clone(),
                    decl: ext.clone(),
                    process: m.process.clone(),
                    install_dir: None,
                });
            }

            for menu in &m.menus {
                caps.menus.push(BoundMenu {
                    plugin_id: m.id.clone(),
                    decl: menu.clone(),
                });
            }

            for act in &m.actions {
                caps.actions.push(BoundAction {
                    plugin_id: m.id.clone(),
                    decl: act.clone(),
                });
            }
        }

        // 按优先级降序排列，同优先级按插件 ID 稳定排序
        caps.bindings.sort_by(|a, b| {
            b.decl
                .priority
                .unwrap_or(0)
                .cmp(&a.decl.priority.unwrap_or(0))
                .then_with(|| a.plugin_id.cmp(&b.plugin_id))
        });
        caps.menus.sort_by(|a, b| {
            a.decl
                .order
                .cmp(&b.decl.order)
                .then_with(|| a.decl.id.cmp(&b.decl.id))
                .then_with(|| a.plugin_id.cmp(&b.plugin_id))
        });
        caps.actions.sort_by(|a, b| {
            b.decl
                .priority
                .unwrap_or(0)
                .cmp(&a.decl.priority.unwrap_or(0))
                .then_with(|| a.decl.id.cmp(&b.decl.id))
        });

        caps
    }

    pub fn bindings_for(&self, point: ExtensionPointId) -> Vec<&ExtensionBinding> {
        self.bindings
            .iter()
            .filter(|b| b.decl.point == point)
            .collect()
    }

    /// 返回所有物种分类识别模型绑定（含统一 `recognize.classifier` 与历史别名 `recognize.specialist` / `recognize.taxon_index`），
    /// 按优先级降序、同优先级按插件 ID 字典序确定性排列。
    pub fn classifier_bindings(&self) -> Vec<&ExtensionBinding> {
        let mut out: Vec<&ExtensionBinding> = self
            .bindings
            .iter()
            .filter(|b| b.decl.point.is_classifier())
            .collect();
        out.sort_by(|a, b| {
            b.decl
                .priority
                .unwrap_or(0)
                .cmp(&a.decl.priority.unwrap_or(0))
                .then_with(|| a.plugin_id.cmp(&b.plugin_id))
        });
        out
    }

    pub fn image_tagger_bindings(&self) -> Vec<&ExtensionBinding> {
        self.bindings_for(ExtensionPointId::RecognizeImageTagger)
    }

    pub fn image_denoiser_bindings(&self) -> Vec<&ExtensionBinding> {
        self.bindings_for(ExtensionPointId::EnhanceDenoiser)
    }

    pub fn actions_for(&self, group: ActionGroupId) -> Vec<&BoundAction> {
        let raw: Vec<&BoundAction> = self
            .actions
            .iter()
            .filter(|a| a.decl.add_to_group == group)
            .collect();
        sort_by_anchor(
            raw,
            |a| a.decl.anchor.as_deref(),
            |a, target| a.decl.id == target || format!("{}:{}", a.plugin_id, a.decl.id) == target,
        )
    }

    /// 返回所有已启用插件声明的新建顶层菜单，按 `anchor`（`first`/`last`/`before:<id>`/`after:<id>`）+ `order` 排序。
    pub fn menus(&self) -> Vec<&BoundMenu> {
        let raw: Vec<&BoundMenu> = self.menus.iter().collect();
        sort_by_anchor(
            raw,
            |m| m.decl.anchor.as_deref(),
            |m, target| m.decl.id == target || format!("{}:{}", m.plugin_id, m.decl.id) == target,
        )
    }

    /// 返回挂载到指定顶部菜单（内置 `file`/`view`/`recognize`/`birding`/`tools` 或自定义菜单 `id`）的全部动作，
    /// 自动合并显式 `add_to_menu == menu_id` 与对应 `ActionGroupId::MenuBar*`，按 `anchor` + `priority` 排序。
    pub fn actions_for_menu(&self, menu_id: &str) -> Vec<&BoundAction> {
        let target_menu = menu_id.trim();
        if target_menu.is_empty() {
            return Vec::new();
        }
        let raw: Vec<&BoundAction> = self
            .actions
            .iter()
            .filter(|a| a.decl.effective_menu_id() == Some(target_menu))
            .collect();
        sort_by_anchor(
            raw,
            |a| a.decl.anchor.as_deref(),
            |a, target| a.decl.id == target || format!("{}:{}", a.plugin_id, a.decl.id) == target,
        )
    }

    /// 按模式匹配已启用扩展点：`recognize.*` 匹配所有 `recognize.` 前缀，精确名匹配具体扩展点。
    pub fn has_extension_pattern(&self, pattern: &str) -> bool {
        let trimmed = pattern.trim();
        if trimmed.is_empty() {
            return false;
        }
        if trimmed == "*" {
            return !self.bindings.is_empty();
        }
        if let Some(prefix) = trimmed.strip_suffix('*') {
            return self
                .bindings
                .iter()
                .any(|b| b.decl.point.as_str().starts_with(prefix));
        }
        self.bindings
            .iter()
            .any(|b| b.decl.point.as_str() == trimmed)
    }

    pub fn is_enabled(&self, plugin_id: &str) -> bool {
        self.enabled_plugins.contains(plugin_id)
    }

    /// 返回指定已启用插件声明的权限列表（供进程池直接透传权限，免去启动时重读 `plugin.toml`）。
    pub fn permissions_for(&self, plugin_id: &str) -> Option<&[PluginPermission]> {
        self.permissions.get(plugin_id).map(Vec::as_slice)
    }

    /// 是否存在向指定扩展点注册的绑定。
    pub fn has_point(&self, point: ExtensionPointId) -> bool {
        self.bindings.iter().any(|b| b.decl.point == point)
    }

    /// 是否存在向指定扩展点注册且扩展参数 `key` 等于 `value` 的绑定。
    pub fn has_binding_with(&self, point: ExtensionPointId, key: &str, value: &str) -> bool {
        self.bindings
            .iter()
            .any(|b| b.decl.point == point && b.decl.get_str(key) == Some(value))
    }

    /// 是否存在向指定扩展点注册且驱动名为 `driver` 的绑定。
    pub fn has_driver(&self, point: ExtensionPointId, driver: &str) -> bool {
        self.bindings.iter().any(|b| {
            b.decl.point == point && b.decl.driver.as_deref().map(str::trim) == Some(driver.trim())
        })
    }
}

/// 官方推荐场景套装规格（屏蔽原子拆包细节）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub summary: &'static str,
    pub plugin_ids: &'static [&'static str],
    pub approx_total_bytes: u64,
    pub estimated_ram_mb: u32,
}

pub fn builtin_bundles() -> Vec<BundleSpec> {
    vec![
        BundleSpec {
            id: "bundle.birding",
            name: "观鸟专精套装",
            summary: "高召回鸟类检测与 10,480 种鸟类精认",
            plugin_ids: &[
                "pitta.detector.bird",
                "pitta.classifier.birdtrace",
                "pitta.recognition.workbench",
            ],
            approx_total_bytes: 262_573_245,
            estimated_ram_mb: 404,
        },
        BundleSpec {
            id: "bundle.all-species",
            name: "自然博物全物种套装",
            summary: "花草、昆虫、真菌与哺乳等全物种零样本识别与以图搜图",
            plugin_ids: &[
                "pitta.detector.general",
                "pitta.classifier.bioclip25",
                "pitta.recognition.workbench",
            ],
            approx_total_bytes: 1_048_946_468,
            estimated_ram_mb: 1154,
        },
        BundleSpec {
            id: "bundle.full-synergy",
            name: "全能协同套装",
            summary: "鸟类精认 + BioCLIP 交叉核验 + 全物种识别 + 语义搜图",
            plugin_ids: &[
                "pitta.detector.bird",
                "pitta.classifier.birdtrace",
                "pitta.detector.general",
                "pitta.classifier.bioclip25",
                "pitta.recognition.workbench",
            ],
            approx_total_bytes: 1_311_519_713,
            estimated_ram_mb: 1534,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extension_points::ExtensionPointId;
    use crate::manifest::{DependenciesDecl, ExtensionDecl};

    fn dummy_manifest(
        id: &str,
        version: &str,
        pitta_version: &str,
        requires: Vec<&str>,
        point: ExtensionPointId,
        extra: Vec<(&str, toml::Value)>,
    ) -> PluginManifest {
        let mut params = toml::Table::new();
        for (k, v) in extra {
            params.insert(k.to_string(), v);
        }
        PluginManifest {
            schema: 1,
            id: id.into(),
            name: id.into(),
            version: version.into(),
            category: "recognition".into(),
            vendor: None,
            summary: None,
            pitta_version: Some(pitta_version.into()),
            min_pitta_version: None,
            process: None,
            wit_world: None,
            onnx_opset: Some(18),
            license: "MIT".into(),
            commercial_ok: true,
            estimated_ram_mb: Some(100),
            targets: vec!["desktop".into()],
            permissions: vec![],
            dependencies: DependenciesDecl {
                requires: requires.into_iter().map(str::to_string).collect(),
                recommends: vec![],
                enhances: vec![],
            },
            extensions: vec![ExtensionDecl {
                point,
                driver: Some("test".into()),
                priority: Some(100),
                params,
            }],
            menus: vec![],
            actions: vec![],
            files: vec![],
            settings_schema: vec![],
        }
    }

    #[test]
    fn test_4d_compat_checks_all_dimensions() {
        let host = semver::Version::new(0, 2, 0);
        let ok = dummy_manifest(
            "pitta.test.ok",
            "1.0.0",
            ">=0.2.0, <2.0.0",
            vec![],
            ExtensionPointId::RecognizeDetector,
            vec![],
        );
        assert!(
            check_manifest_compat(&ok, &host, 1, 21, &["pitta:plugin@0.1.0"], "desktop").compatible
        );

        // 1. schema 越界
        let mut bad_schema = ok.clone();
        bad_schema.schema = 2;
        assert!(
            !check_manifest_compat(
                &bad_schema,
                &host,
                1,
                21,
                &["pitta:plugin@0.1.0"],
                "desktop"
            )
            .compatible
        );

        // 2. pitta_version 不命中
        let mut bad_ver = ok.clone();
        bad_ver.pitta_version = Some(">=0.3.0, <2.0.0".into());
        assert!(
            !check_manifest_compat(&bad_ver, &host, 1, 21, &["pitta:plugin@0.1.0"], "desktop")
                .compatible
        );

        // 3. targets 不含 desktop
        let mut bad_target = ok.clone();
        bad_target.targets = vec!["android".into()];
        assert!(
            !check_manifest_compat(
                &bad_target,
                &host,
                1,
                21,
                &["pitta:plugin@0.1.0"],
                "desktop"
            )
            .compatible
        );

        // 4a. onnx_opset 超限
        let mut bad_opset = ok.clone();
        bad_opset.onnx_opset = Some(25);
        assert!(
            !check_manifest_compat(&bad_opset, &host, 1, 21, &["pitta:plugin@0.1.0"], "desktop")
                .compatible
        );

        // 4b. wit_world 不匹配
        let mut bad_wit = ok.clone();
        bad_wit.wit_world = Some("pitta:plugin@9.9.9".into());
        assert!(
            !check_manifest_compat(&bad_wit, &host, 1, 21, &["pitta:plugin@0.1.0"], "desktop")
                .compatible
        );
    }

    #[test]
    fn test_dependency_resolution_cascade_disable_and_install_queue() {
        let embedder = dummy_manifest(
            "pitta.embedder.bioclip25",
            "1.0.0",
            ">=0.2.0",
            vec![],
            ExtensionPointId::RecognizeVisualEmbedder,
            vec![(
                "embed_space",
                toml::Value::String("bioclip-2.5-vit-h-14".into()),
            )],
        );
        let taxon = dummy_manifest(
            "pitta.taxon.bioclip25-cn",
            "2026.12.0",
            ">=0.2.0",
            vec!["extension:recognize.visual_embedder(embed_space=bioclip-2.5-vit-h-14)"],
            ExtensionPointId::RecognizeTaxonIndex,
            vec![("can_verify_coarse", toml::Value::Boolean(true))],
        );

        let enabled = vec![&embedder, &taxon];
        assert!(missing_requires_for(&taxon, &enabled).is_empty());
        assert_eq!(
            dependents_affected_by_disable("pitta.embedder.bioclip25", &enabled),
            vec!["pitta.taxon.bioclip25-cn".to_string()]
        );

        // 安装队列自动前置补齐 embedder
        let queue = resolve_install_queue(
            &["pitta.taxon.bioclip25-cn".to_string()],
            &[],
            &[&embedder, &taxon],
        );
        assert_eq!(
            queue,
            vec![
                "pitta.embedder.bioclip25".to_string(),
                "pitta.taxon.bioclip25-cn".to_string()
            ]
        );

        // 依赖带 version_req 时必须匹配可用版本，且已启用集合参与满足判定
        let req_v1 = dummy_manifest(
            "pitta.embedder.bioclip25",
            "1.0.0",
            ">=0.2.0",
            vec![],
            ExtensionPointId::RecognizeVisualEmbedder,
            vec![],
        );
        let req_v2 = dummy_manifest(
            "pitta.embedder.bioclip25",
            "2.0.0",
            ">=0.2.0",
            vec![],
            ExtensionPointId::RecognizeVisualEmbedder,
            vec![],
        );
        let taxon_v2 = dummy_manifest(
            "pitta.taxon.bioclip25-cn",
            "2026.12.0",
            ">=0.2.0",
            vec!["pitta.embedder.bioclip25@^2.0"],
            ExtensionPointId::RecognizeTaxonIndex,
            vec![],
        );
        // 可用列表里旧版在前、新版在后：仍必须选出满足 ^2.0 的 2.0.0
        let queue = resolve_install_queue(
            &["pitta.taxon.bioclip25-cn".to_string()],
            &[],
            &[&req_v1, &req_v2, &taxon_v2],
        );
        assert_eq!(
            queue,
            vec![
                "pitta.embedder.bioclip25".to_string(),
                "pitta.taxon.bioclip25-cn".to_string()
            ]
        );
        // 已启用 2.0.0（不在 available 中）满足 ^2.0，不需重复入队
        let queue = resolve_install_queue(
            &["pitta.taxon.bioclip25-cn".to_string()],
            &[&req_v2],
            &[&taxon_v2],
        );
        assert_eq!(queue, vec!["pitta.taxon.bioclip25-cn".to_string()]);
        // 只有不满足 version_req 的旧版可选时，不误把旧版排入队列
        let queue = resolve_install_queue(
            &["pitta.taxon.bioclip25-cn".to_string()],
            &[],
            &[&req_v1, &taxon_v2],
        );
        assert_eq!(queue, vec!["pitta.taxon.bioclip25-cn".to_string()]);

        // 已启用集合中已有提供者时，不因它不在 available 中而重复拉起另一个备选提供者
        let already_embedder = dummy_manifest(
            "pitta.embedder.bioclip25",
            "2.0.0",
            ">=0.2.0",
            vec![],
            ExtensionPointId::RecognizeVisualEmbedder,
            vec![(
                "embed_space",
                toml::Value::String("bioclip-2.5-vit-h-14".into()),
            )],
        );
        let alt_embedder = dummy_manifest(
            "org.example.alt-embedder",
            "1.0.0",
            ">=0.2.0",
            vec![],
            ExtensionPointId::RecognizeVisualEmbedder,
            vec![(
                "embed_space",
                toml::Value::String("bioclip-2.5-vit-h-14".into()),
            )],
        );
        let queue = resolve_install_queue(
            &["pitta.taxon.bioclip25-cn".to_string()],
            &[&already_embedder],
            &[&alt_embedder, &taxon],
        );
        assert_eq!(queue, vec!["pitta.taxon.bioclip25-cn".to_string()]);
    }

    #[test]
    fn test_enhance_denoiser_capability_and_manifest_parsing() {
        let toml_text = r#"
schema = 1
id = "pitta.enhance.scunet-psnr"
name = "SCUNet 高感图像降噪 (PSNR)"
version = "1.0.0"
category = "enhance"
pitta_version = ">=0.2.0, <2.0.0"
onnx_opset = 18
license = "Apache-2.0"
commercial_ok = true

[[extensions]]
point = "enhance.denoiser"
driver = "onnx_tiled_rgb"
priority = 100
model_file = "scunet_color_real_psnr.onnx"
tile_size = 640
overlap = 64
align_multiple = 64
default_strength = 1.0
"#;
        let manifest: PluginManifest = toml::from_str(toml_text).unwrap();
        let caps = EffectiveCapabilities::from_enabled_manifests([&manifest]);
        assert!(caps.has_image_denoisers);
        assert!(!caps.has_any_recognition);
        let bindings = caps.image_denoiser_bindings();
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].plugin_id, "pitta.enhance.scunet-psnr");
        assert_eq!(bindings[0].decl.driver.as_deref(), Some("onnx_tiled_rgb"));
    }

    #[test]
    fn test_merged_bioclip_plugin_provides_both_embedder_and_taxon_index() {
        let toml_text = r#"
schema = 1
id = "pitta.classifier.bioclip25"
name = "BioCLIP 2.5 全物种识别（中国 8.69 万类）"
version = "2026.12.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
onnx_opset = 18
license = "MIT"
commercial_ok = true
estimated_ram_mb = 1010

[[extensions]]
point = "recognize.visual_embedder"
driver = "onnx_clip_visual"
embed_space = "bioclip-2.5-vit-h-14"
dim = 1024
model_file = "bioclip25h_visual_int8.onnx"

[[extensions]]
point = "recognize.taxon_index"
driver = "npy_cosine_index"
embed_space = "bioclip-2.5-vit-h-14"
dim = 1024
can_verify_coarse = true
emb_npy = "txt_emb_bioclip-2.5.npy"
labels_json = "txt_emb_bioclip-2.5.json"
version_file = "VERSION"
"#;
        let manifest: PluginManifest = toml::from_str(toml_text).unwrap();
        let caps = EffectiveCapabilities::from_enabled_manifests([&manifest]);
        assert!(caps.has_any_recognition);
        assert!(caps.has_coarse_verifier);
        assert!(caps.has_aves_capability);
        assert_eq!(
            caps.bindings_for(ExtensionPointId::RecognizeVisualEmbedder)
                .len(),
            1
        );
        assert_eq!(
            caps.bindings_for(ExtensionPointId::RecognizeTaxonIndex)
                .len(),
            1
        );

        let dep_embedder = DependencySpec::parse(
            "extension:recognize.visual_embedder(embed_space=bioclip-2.5-vit-h-14)",
        )
        .unwrap();
        let dep_taxon =
            DependencySpec::parse("extension:recognize.taxon_index(can_verify_coarse=true)")
                .unwrap();
        assert!(dep_embedder.is_satisfied_by(&[&manifest]));
        assert!(dep_taxon.is_satisfied_by(&[&manifest]));
    }

    #[test]
    fn test_detector_provided_classes_and_specialist_flag_sets_aves_capability() {
        let toml_text = r#"
schema = 1
id = "org.thirdparty.avian-det"
name = "第三方鸟类检测器"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "recognize.detector"
driver = "onnx_yolo"
provided_classes = ["bird"]
is_bird_specialist = true
"#;
        let manifest: PluginManifest = toml::from_str(toml_text).unwrap();
        let caps = EffectiveCapabilities::from_enabled_manifests([&manifest]);
        assert!(caps.has_any_recognition);
        assert!(caps.has_aves_capability);
        assert_eq!(
            caps.bindings_for(ExtensionPointId::RecognizeDetector).len(),
            1
        );
    }

    #[test]
    fn test_capability_queries_by_binding() {
        let atlas_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../external-plugins/pitta.bundled.birding-atlas/plugin.toml");
        let atlas = PluginManifest::from_toml_file(&atlas_path).unwrap();
        let external_toml = r#"
schema = 1
id = "org.example.custom-panel"
name = "外部扩展示例"
version = "1.0.0"
category = "view"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "ui.tool_window"
driver = "declarative_ui"
slot_id = "custom.panel"

[[actions]]
id = "custom.run"
label = "运行自定义"
add_to_group = "CommandPalette"
"#;
        let external: PluginManifest = toml::from_str(external_toml).unwrap();
        let mut caps = EffectiveCapabilities::from_enabled_manifests([&atlas, &external]);
        caps.origins
            .insert(atlas.id.clone(), PluginOrigin::Preinstalled);
        caps.origins
            .insert(external.id.clone(), PluginOrigin::UserDownloaded);

        // 启用状态按插件 ID 查询
        assert!(caps.is_enabled(atlas.id.as_str()));
        assert!(!caps.is_enabled("pitta.bundled.nest-sync"));
        assert_eq!(
            caps.origins.get(atlas.id.as_str()),
            Some(&PluginOrigin::Preinstalled)
        );

        // has_point / has_binding_with
        assert!(caps.has_point(ExtensionPointId::UiCenterView));
        assert!(!caps.has_point(ExtensionPointId::UiMapLayer));
        assert!(caps.has_binding_with(ExtensionPointId::UiCenterView, "view_id", "species_atlas"));
        assert!(!caps.has_binding_with(ExtensionPointId::UiCenterView, "view_id", "other_view"));
        // 按驱动名查询
        assert!(caps.has_driver(ExtensionPointId::UiCenterView, "process"));
        assert!(caps.has_driver(ExtensionPointId::TaxonomyCatalogProvider, "sqlite_builtin"));
        assert!(!caps.has_driver(ExtensionPointId::UiCenterView, "declarative_ui"));
        // 所有已启用插件都按普通外部插件返回绑定与动作
        assert_eq!(caps.bindings_for(ExtensionPointId::UiCenterView).len(), 1);
        let ext_bindings = caps.bindings_for(ExtensionPointId::UiToolWindow);
        assert_eq!(ext_bindings.len(), 1);
        assert_eq!(ext_bindings[0].plugin_id, "org.example.custom-panel");
        assert_eq!(caps.actions_for(ActionGroupId::CommandPalette).len(), 2);
        let atlas_actions: Vec<_> = caps
            .actions_for(ActionGroupId::CommandPalette)
            .into_iter()
            .filter(|a| a.plugin_id == atlas.id)
            .collect();
        assert_eq!(atlas_actions.len(), 1);
    }
    #[test]
    fn test_detector_id_heuristic_removed_so_bird_in_id_does_not_set_aves() {
        let manifest = dummy_manifest(
            "org.example.bird-watcher",
            "1.0.0",
            ">=0.2.0, <2.0.0",
            vec![],
            ExtensionPointId::RecognizeDetector,
            vec![],
        );
        let caps = EffectiveCapabilities::from_enabled_manifests([&manifest]);
        assert!(caps.has_any_recognition);
        assert!(!caps.has_aves_capability);
    }

    #[test]
    fn test_has_extension_pattern_and_anchor_ordering() {
        let src = r#"
schema = 1
id = "org.example.anchors"
name = "Anchor Test"
version = "1.0.0"
category = "view"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "recognize.detector"
driver = "process"

[[actions]]
id = "mid"
label = "Middle"
add_to_group = "HeaderPrimaryToolbar"
priority = 50

[[actions]]
id = "tail"
label = "Last"
add_to_group = "HeaderPrimaryToolbar"
priority = 999
anchor = "last"

[[actions]]
id = "head"
label = "First"
add_to_group = "HeaderPrimaryToolbar"
priority = 1
anchor = "first"

[[actions]]
id = "before_mid"
label = "Before Mid"
add_to_group = "HeaderPrimaryToolbar"
anchor = "before:mid"

[[actions]]
id = "after_mid"
label = "After Mid"
add_to_group = "HeaderPrimaryToolbar"
anchor = "after:mid"

[[actions]]
id = "missing_anchor"
label = "Fallback Before Last"
add_to_group = "HeaderPrimaryToolbar"
anchor = "after:not_exist"
"#;
        let mut m: PluginManifest = toml::from_str(src).unwrap();
        m.process = Some(crate::manifest::ProcessDecl {
            command: "bin/mock".into(),
            ..Default::default()
        });
        let caps = EffectiveCapabilities::from_enabled_manifests([&m]);
        assert!(caps.has_extension_pattern("recognize.*"));
        assert!(caps.has_extension_pattern("recognize.detector"));
        assert!(!caps.has_extension_pattern("enhance.*"));

        let ids: Vec<&str> = caps
            .actions_for(ActionGroupId::HeaderPrimaryToolbar)
            .into_iter()
            .map(|a| a.decl.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec![
                "head",
                "before_mid",
                "mid",
                "after_mid",
                "missing_anchor",
                "tail"
            ]
        );
    }

    #[test]
    fn test_menus_and_actions_for_menu_anchor_and_merge() {
        let src = r#"
schema = 1
id = "org.example.menu-contrib"
name = "Menu Contributions"
version = "1.0.0"
category = "view"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "ui.menu_bar"
driver = "declarative_ui"

[[menus]]
id = "m_tail"
label = "末位"
anchor = "last"
order = 1

[[menus]]
id = "m_mid_b"
label = "中二"
order = 20

[[menus]]
id = "m_mid_a"
label = "中一"
order = 10

[[menus]]
id = "m_head"
label = "首位"
anchor = "first"
order = 99

[[menus]]
id = "m_before_b"
label = "中二前"
anchor = "before:m_mid_b"

[[menus]]
id = "m_after_a"
label = "中一后"
anchor = "after:m_mid_a"

[[actions]]
id = "bird.from_group"
label = "来自 MenuBarBirding"
add_to_group = "MenuBarBirding"
priority = 20

[[actions]]
id = "bird.from_menu"
label = "来自 add_to_menu"
add_to_group = "CommandPalette"
add_to_menu = "birding"
priority = 10
anchor = "before:bird.from_group"
separator_before = true

[[actions]]
id = "bird.tail"
label = "观鸟末尾"
add_to_group = "menu_bar_birding"
anchor = "last"
priority = 999
separator_after = true

[[actions]]
id = "custom.item"
label = "自定义菜单项"
add_to_group = "MenuBarTools"
add_to_menu = "m_mid_a"
priority = 30
"#;
        let m = PluginManifest::from_toml_str(src).unwrap();
        let caps = EffectiveCapabilities::from_enabled_manifests([&m]);

        let menu_ids: Vec<&str> = caps
            .menus()
            .into_iter()
            .map(|b| b.decl.id.as_str())
            .collect();
        assert_eq!(
            menu_ids,
            vec![
                "m_head",
                "m_mid_a",
                "m_after_a",
                "m_before_b",
                "m_mid_b",
                "m_tail"
            ]
        );

        let birding_actions = caps.actions_for_menu("birding");
        let birding_ids: Vec<&str> = birding_actions.iter().map(|a| a.decl.id.as_str()).collect();
        assert_eq!(
            birding_ids,
            vec!["bird.from_menu", "bird.from_group", "bird.tail"]
        );
        assert!(birding_actions[0].decl.separator_before);
        assert!(birding_actions[2].decl.separator_after);

        // add_to_menu 优先于 add_to_group，不得泄漏到 tools
        assert!(caps.actions_for_menu("tools").is_empty());
        let custom_ids: Vec<&str> = caps
            .actions_for_menu("m_mid_a")
            .into_iter()
            .map(|a| a.decl.id.as_str())
            .collect();
        assert_eq!(custom_ids, vec!["custom.item"]);
    }

    #[test]
    fn test_recognize_classifier_capabilities_and_classifier_bindings_order() {
        let mut m_custom = dummy_manifest(
            "org.example.insect-clf",
            "1.0.0",
            ">=0.2.0, <2.0.0",
            vec![],
            ExtensionPointId::RecognizeClassifier,
            vec![("domains", toml::Value::Array(vec![toml::Value::String("Insecta".into())]))],
        );
        m_custom.extensions[0].priority = Some(150);

        let caps_only_custom = EffectiveCapabilities::from_enabled_manifests([&m_custom]);
        assert!(caps_only_custom.has_any_recognition);
        assert!(!caps_only_custom.has_aves_capability);
        assert_eq!(caps_only_custom.classifier_bindings().len(), 1);
        assert_eq!(
            caps_only_custom.classifier_bindings()[0].plugin_id,
            "org.example.insect-clf"
        );

        let mut m_bird = dummy_manifest(
            "pitta.classifier.birdtrace",
            "1.0.0",
            ">=0.2.0, <2.0.0",
            vec![],
            ExtensionPointId::RecognizeSpecialist,
            vec![],
        );
        m_bird.extensions[0].priority = Some(200);

        let mut m_bio = dummy_manifest(
            "pitta.classifier.bioclip25",
            "1.0.0",
            ">=0.2.0, <2.0.0",
            vec![],
            ExtensionPointId::RecognizeTaxonIndex,
            vec![],
        );
        m_bio.extensions[0].priority = Some(150);

        let m_det = dummy_manifest(
            "pitta.detector.general",
            "1.0.0",
            ">=0.2.0, <2.0.0",
            vec![],
            ExtensionPointId::RecognizeDetector,
            vec![],
        );

        let caps =
            EffectiveCapabilities::from_enabled_manifests([&m_bio, &m_det, &m_custom, &m_bird]);
        let clf_ids: Vec<&str> = caps
            .classifier_bindings()
            .into_iter()
            .map(|b| b.plugin_id.as_str())
            .collect();
        // priority 200 first, then priority 150 sorted deterministically by plugin_id
        assert_eq!(
            clf_ids,
            vec![
                "pitta.classifier.birdtrace",
                "org.example.insect-clf",
                "pitta.classifier.bioclip25",
            ]
        );
    }
}
