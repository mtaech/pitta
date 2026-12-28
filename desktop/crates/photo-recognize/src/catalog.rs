//! 名录查询：读取 bird_catalog.db 只读库，给识别结论补上名录主键与中文名。
//!
//! 表结构（2026-09-22 已瘦身，见 AGENTS「识别资产」）：
//! - `animal_info(id PK, latin_name, cn_name)` —— 物种信息
//!
//! BioCLIP 的标签本身就是学名，所以主路径是**按学名**查（[`CatalogDb::resolve_latin`]）：
//! 全物种下查不到是常态（本地名录只有 5.6 万条动物，植物/真菌都不在里面），
//! 查不到不是错误——识别结果照样成立，只是没有 taxon_id 与名录侧中文名。

use std::collections::{HashMap, HashSet};
use std::path::Path;

use photo_domain::{CnLevel, TaxonMatch};
use rusqlite::Connection;

use crate::RecognizeError;
use crate::pinyin::{is_subsequence, pinyin_initials};

/// 名录库只读连接
pub struct CatalogDb {
    conn: Connection,
}

impl CatalogDb {
    /// 以只读方式打开名录库。
    pub fn open(path: &Path) -> Result<Self, RecognizeError> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        Ok(Self { conn })
    }

    /// 创建空的内存名录库（缺少宿主名录时的回退，避免写临时文件）。
    pub fn open_in_memory() -> Result<Self, RecognizeError> {
        let conn = Connection::open_in_memory()?;
        conn.execute(
            "CREATE TABLE animal_info (id INTEGER PRIMARY KEY, latin_name TEXT, cn_name TEXT)",
            [],
        )?;
        Ok(Self { conn })
    }

    /// 按**学名**直接解析（标签本身就是学名，不经过类别号映射表）。
    ///
    /// 全物种下查不到是常态（名录只有 5.6 万条动物，植物/真菌都不在里面），
    /// 返回 None 不是错误 —— 识别结果照样成立，只是没有名录主键与名录侧的中文名。
    /// 同名多行时优先取有中文名的那条。
    pub fn resolve_latin(&self, latin: &str) -> Option<TaxonMatch> {
        let mut stmt = match self.conn.prepare_cached(
            "SELECT id, cn_name, latin_name FROM animal_info \
             WHERE latin_name = ?1 \
             ORDER BY CASE WHEN cn_name IS NULL OR cn_name = '' THEN 1 ELSE 0 END \
             LIMIT 1",
        ) {
            Ok(stmt) => stmt,
            Err(e) => {
                tracing::warn!("[名录] 学名查询编译失败（schema 不符？）: {e}");
                return None;
            }
        };
        stmt.query_row(rusqlite::params![latin], |row| {
            let cn: Option<String> = row.get(1)?;
            Ok(TaxonMatch {
                taxon_id: Some(row.get(0)?),
                cn_name: cn.unwrap_or_default(),
                latin_name: row.get(2)?,
                cn_level: CnLevel::Species,
                ranks: vec![],
            })
        })
        .ok()
    }

    /// 按中文名精确反查拉丁学名（鸟种名录档案页将 `global.db` 物种中文名补全学名与科属用）。
    ///
    /// 空串/纯空白、表结构不符或未命中时安静返回 `None`；跳过 `latin_name` 为空的行。
    pub fn lookup_latin_by_cn(&self, cn_name: &str) -> Option<String> {
        let cn = cn_name.trim();
        if cn.is_empty() {
            return None;
        }
        let mut stmt = match self.conn.prepare_cached(
            "SELECT latin_name FROM animal_info \
             WHERE cn_name = ?1 AND latin_name IS NOT NULL AND latin_name != '' \
             ORDER BY id ASC \
             LIMIT 1",
        ) {
            Ok(stmt) => stmt,
            Err(e) => {
                tracing::warn!("[名录] 中文名反查学名编译失败（schema 不符？）: {e}");
                return None;
            }
        };
        stmt.query_row(rusqlite::params![cn], |row| row.get::<_, String>(0))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    /// 按中文名 / 学名 / 拼音首字母模糊检索名录库（§6.4 校核手定与快捷修正物种用）。
    ///
    /// - 空串 / 纯空白 / `limit == 0` 返回空列表；
    /// - `limit` 硬上限 50；
    /// - 支持：中文名（精确 > 前缀 > 子串）、拉丁学名（大小写无关精确 > 前缀 > 子串）、
    ///   纯字母拼音首字母（如 `bl` → 白鹭、`blfc` → 白领翡翠、`bld` → 白领鸫 / 白鹭大亚种）；
    /// - 排序优先级：匹配等级 > 有中文名优先 > 中文名更短优先 > 学名字典序。
    pub fn search(&self, query: &str, limit: usize) -> Vec<TaxonMatch> {
        let q = query.trim();
        let cap = limit.min(50);
        if q.is_empty() || cap == 0 {
            return Vec::new();
        }
        let q_lower = q.to_ascii_lowercase();
        let is_ascii_alpha = q.bytes().all(|b| b.is_ascii_alphabetic());

        let escaped = escape_like(q);
        let contains = format!("%{escaped}%");
        let prefix = format!("{escaped}%");

        let mut ranked: Vec<(u8, TaxonMatch)> = Vec::new();
        let mut seen_ids: HashSet<i64> = HashSet::new();

        // 1. SQL 检索中文名与拉丁学名
        if let Ok(mut stmt) = self.conn.prepare_cached(
            "SELECT id, cn_name, latin_name FROM animal_info \
             WHERE cn_name LIKE ?1 ESCAPE '\\' OR latin_name LIKE ?1 ESCAPE '\\' \
             ORDER BY \
                 CASE \
                     WHEN cn_name = ?2 OR LOWER(latin_name) = LOWER(?2) THEN 0 \
                     WHEN cn_name LIKE ?3 ESCAPE '\\' OR latin_name LIKE ?3 ESCAPE '\\' THEN 1 \
                     ELSE 2 \
                 END, \
                 CASE WHEN cn_name IS NULL OR cn_name = '' THEN 1 ELSE 0 END, \
                 LENGTH(COALESCE(cn_name, '')), \
                 latin_name ASC \
             LIMIT ?4",
        ) {
            if let Ok(rows) = stmt.query_map(
                rusqlite::params![contains, q, prefix, (cap * 2).min(100) as i64],
                |row| {
                    let id: i64 = row.get(0)?;
                    let cn: String = row.get::<_, Option<String>>(1)?.unwrap_or_default();
                    let latin: String = row.get::<_, Option<String>>(2)?.unwrap_or_default();
                    Ok((id, cn, latin))
                },
            ) {
                for row in rows.filter_map(|r| r.ok()) {
                    let (id, cn, latin) = row;
                    let latin_lower = latin.to_ascii_lowercase();
                    let initials = if is_ascii_alpha && !cn.is_empty() {
                        pinyin_initials(&cn)
                    } else {
                        String::new()
                    };
                    if let Some(score) = score_species_match(
                        &cn,
                        &latin_lower,
                        &initials,
                        q,
                        &q_lower,
                        is_ascii_alpha,
                    ) {
                        seen_ids.insert(id);
                        ranked.push((score, taxon_from_parts(Some(id), cn, latin)));
                    }
                }
            }
        } else {
            tracing::warn!("[名录] 模糊搜索编译失败（schema 不符？）");
            return Vec::new();
        }

        // 2. 纯 ASCII 字母查询补充扫描中文名拼音首字母（如 `bl` / `bld` / `blfc` / `dsq`）
        if is_ascii_alpha
            && let Ok(mut stmt) = self.conn.prepare_cached(
                "SELECT id, cn_name, latin_name FROM animal_info \
                 WHERE cn_name IS NOT NULL AND cn_name != ''",
            )
            && let Ok(rows) = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                ))
            })
        {
            for (id, cn, latin) in rows.filter_map(|r| r.ok()) {
                if seen_ids.contains(&id) {
                    continue;
                }
                let initials = pinyin_initials(&cn);
                if let Some(score) = score_pinyin_only(&initials, &q_lower) {
                    seen_ids.insert(id);
                    ranked.push((score, taxon_from_parts(Some(id), cn, latin)));
                }
            }
        }

        sort_and_truncate_ranked(&mut ranked, cap);
        ranked.into_iter().map(|(_, t)| t).collect()
    }

    /// 导出全部 `animal_info` 物种条目（供 [`SpeciesSearchIndex`] 构建内存索引）。
    pub fn load_all_entries(&self) -> Vec<TaxonMatch> {
        let mut stmt = match self
            .conn
            .prepare("SELECT id, cn_name, latin_name FROM animal_info")
        {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("[名录] 全量加载编译失败: {e}");
                return Vec::new();
            }
        };
        let Ok(rows) = stmt.query_map([], |row| {
            let id: i64 = row.get(0)?;
            let cn: String = row.get::<_, Option<String>>(1)?.unwrap_or_default();
            let latin: String = row.get::<_, Option<String>>(2)?.unwrap_or_default();
            Ok(taxon_from_parts(Some(id), cn, latin))
        }) else {
            return Vec::new();
        };
        rows.filter_map(|r| r.ok()).collect()
    }
}

/// 内存聚合名录检索索引（合并 `bird_catalog.db` + `taxon/zh_names.json` + 可选 `taxonomy.json`），
/// 预计算每条物种的拼音首字母与小写学名，支持毫秒级中/拉/拼音首字母实时检索（含非鸟生物）。
pub struct SpeciesSearchIndex {
    entries: Vec<IndexedSpecies>,
}

struct IndexedSpecies {
    taxon: TaxonMatch,
    cn_initials: String,
    latin_lower: String,
}

impl SpeciesSearchIndex {
    /// 从 `<data_dir>` 加载并聚合名录索引：
    /// - `<data_dir>/bird_catalog.db`（`animal_info` 动物名录，含 `taxon_id`）
    /// - `<data_dir>/taxon/zh_names.json`（BioCLIP 全物种中文名表，补齐植物/昆虫/真菌与缺失中文名）
    /// - `<data_dir>/taxon/taxonomy.json` 或 `<data_dir>/taxonomy.json`（可选扩展分类表）
    ///
    /// 任一文件缺失均优雅跳过，不报错。
    pub fn load_from_data_dir(data_dir: &Path) -> Self {
        let mut merged: Vec<TaxonMatch> = Vec::new();
        let mut latin_index: HashMap<String, usize> = HashMap::new();
        let mut cn_only_seen: HashSet<String> = HashSet::new();

        let mut push_or_enrich = |item: TaxonMatch| {
            let latin_key = item.latin_name.trim().to_ascii_lowercase();
            let cn_trimmed = item.cn_name.trim();
            if !latin_key.is_empty() {
                if let Some(&pos) = latin_index.get(&latin_key) {
                    let existing = &mut merged[pos];
                    if existing.cn_name.is_empty() && !cn_trimmed.is_empty() {
                        existing.cn_name = cn_trimmed.to_string();
                        existing.cn_level = CnLevel::Species;
                    }
                    if existing.taxon_id.is_none() && item.taxon_id.is_some() {
                        existing.taxon_id = item.taxon_id;
                    }
                    return;
                }
                let pos = merged.len();
                latin_index.insert(latin_key, pos);
                merged.push(item);
            } else if !cn_trimmed.is_empty() && cn_only_seen.insert(cn_trimmed.to_string()) {
                merged.push(item);
            }
        };

        // 1. bird_catalog.db（主名录，含 taxon_id）
        let db_path = data_dir.join("bird_catalog.db");
        if db_path.is_file()
            && let Ok(db) = CatalogDb::open(&db_path)
        {
            for entry in db.load_all_entries() {
                push_or_enrich(entry);
            }
        }

        // 2. taxon/zh_names.json（{ latin_name: cn_name }，覆盖鸟类以外的花卉/昆虫/真菌）
        let zh_path = data_dir.join("taxon").join("zh_names.json");
        if zh_path.is_file()
            && let Ok(bytes) = std::fs::read(&zh_path)
            && let Ok(zh_map) = serde_json::from_slice::<HashMap<String, String>>(&bytes)
        {
            for (latin, cn) in zh_map {
                let latin_t = latin.trim().to_string();
                let cn_t = cn.trim().to_string();
                if latin_t.is_empty() && cn_t.is_empty() {
                    continue;
                }
                push_or_enrich(taxon_from_parts(None, cn_t, latin_t));
            }
        }

        // 3. 可选 taxonomy.json（支持对象数组 [{latin_name/scientific_name, cn_name/zh_name}] 或 {latin: cn} 映射）
        for tax_path in [
            data_dir.join("taxon").join("taxonomy.json"),
            data_dir.join("taxonomy.json"),
        ] {
            if tax_path.is_file()
                && let Ok(bytes) = std::fs::read(&tax_path)
                && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes)
            {
                for item in parse_taxonomy_json(&val) {
                    push_or_enrich(item);
                }
            }
        }

        Self::from_entries(merged)
    }

    /// 从物种列表构造内存检索索引（便于单元测试与离线注入）。
    pub fn from_entries(entries: Vec<TaxonMatch>) -> Self {
        let indexed = entries
            .into_iter()
            .map(|taxon| {
                let cn_initials = pinyin_initials(&taxon.cn_name);
                let latin_lower = taxon.latin_name.to_ascii_lowercase();
                IndexedSpecies {
                    taxon,
                    cn_initials,
                    latin_lower,
                }
            })
            .collect();
        Self { entries: indexed }
    }

    /// 索引包含的总物种数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 索引是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 按中文名 / 拉丁学名 / 拼音首字母极速检索（limit 上限 50）。
    pub fn search(&self, query: &str, limit: usize) -> Vec<TaxonMatch> {
        let q = query.trim();
        let cap = limit.min(50);
        if q.is_empty() || cap == 0 || self.entries.is_empty() {
            return Vec::new();
        }
        let q_lower = q.to_ascii_lowercase();
        let is_ascii_alpha = q.bytes().all(|b| b.is_ascii_alphabetic());

        let mut ranked: Vec<(u8, TaxonMatch)> = Vec::new();
        for entry in &self.entries {
            if let Some(score) = score_species_match(
                &entry.taxon.cn_name,
                &entry.latin_lower,
                &entry.cn_initials,
                q,
                &q_lower,
                is_ascii_alpha,
            ) {
                ranked.push((score, entry.taxon.clone()));
            }
        }
        sort_and_truncate_ranked(&mut ranked, cap);
        ranked.into_iter().map(|(_, t)| t).collect()
    }
}

fn taxon_from_parts(taxon_id: Option<i64>, cn_name: String, latin_name: String) -> TaxonMatch {
    let cn_level = if cn_name.is_empty() {
        CnLevel::Missing
    } else {
        CnLevel::Species
    };
    TaxonMatch {
        taxon_id,
        cn_name,
        latin_name,
        cn_level,
        ranks: vec![],
    }
}

/// 综合评分（值越小越靠前）：
/// - 0：中文或拉丁学名精确匹配
/// - 1：拼音首字母精确匹配（如 `bl` → 白鹭、`bld` → 白领鸫、`blfc` → 白领翡翠）
/// - 2：中文或拉丁学名前缀匹配
/// - 3：拼音首字母前缀匹配（如 `bl` → 白领翡翠、`bld` → 白鹭大亚种）
/// - 4：中文或拉丁学名子串匹配
/// - 5：拼音首字母子串匹配（如 `bl` → 大白鹭 / 中白鹭）
/// - 6：拼音首字母有序子序列匹配（长度 ≥ 2，如 `blc` → 白领翡翠 `blfc`）
fn score_species_match(
    cn_name: &str,
    latin_lower: &str,
    cn_initials: &str,
    q: &str,
    q_lower: &str,
    is_ascii_alpha: bool,
) -> Option<u8> {
    if (!cn_name.is_empty() && cn_name == q) || (!latin_lower.is_empty() && latin_lower == q_lower)
    {
        return Some(0);
    }
    if is_ascii_alpha && !cn_initials.is_empty() && cn_initials == q_lower {
        return Some(1);
    }
    if (!cn_name.is_empty() && cn_name.starts_with(q))
        || (!latin_lower.is_empty() && latin_lower.starts_with(q_lower))
    {
        return Some(2);
    }
    if is_ascii_alpha && !cn_initials.is_empty() && cn_initials.starts_with(q_lower) {
        return Some(3);
    }
    if (!cn_name.is_empty() && cn_name.contains(q))
        || (!latin_lower.is_empty() && latin_lower.contains(q_lower))
    {
        return Some(4);
    }
    if is_ascii_alpha {
        return score_pinyin_only(cn_initials, q_lower);
    }
    None
}

fn score_pinyin_only(cn_initials: &str, q_lower: &str) -> Option<u8> {
    if cn_initials.is_empty() || q_lower.is_empty() {
        return None;
    }
    if cn_initials == q_lower {
        Some(1)
    } else if cn_initials.starts_with(q_lower) {
        Some(3)
    } else if cn_initials.contains(q_lower) {
        Some(5)
    } else if q_lower.len() >= 2 && is_subsequence(q_lower, cn_initials) {
        Some(6)
    } else {
        None
    }
}

fn sort_and_truncate_ranked(ranked: &mut Vec<(u8, TaxonMatch)>, cap: usize) {
    ranked.sort_by(|(sa, a), (sb, b)| {
        sa.cmp(sb)
            .then_with(|| a.cn_name.is_empty().cmp(&b.cn_name.is_empty()))
            .then_with(|| a.cn_name.chars().count().cmp(&b.cn_name.chars().count()))
            .then_with(|| a.latin_name.cmp(&b.latin_name))
            .then_with(|| a.cn_name.cmp(&b.cn_name))
    });
    ranked.truncate(cap);
}

/// 解析可选 `taxonomy.json`（兼容常见数组对象 / KV 映射格式）。
fn parse_taxonomy_json(val: &serde_json::Value) -> Vec<TaxonMatch> {
    let mut out = Vec::new();
    match val {
        serde_json::Value::Array(arr) => {
            for item in arr {
                if let Some(obj) = item.as_object() {
                    let cn = obj
                        .get("cn_name")
                        .or_else(|| obj.get("zh_name"))
                        .or_else(|| obj.get("cnName"))
                        .or_else(|| obj.get("name_zh"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let latin = obj
                        .get("latin_name")
                        .or_else(|| obj.get("scientific_name"))
                        .or_else(|| obj.get("latinName"))
                        .or_else(|| obj.get("sci_name"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !cn.is_empty() || !latin.is_empty() {
                        out.push(taxon_from_parts(None, cn, latin));
                    }
                }
            }
        }
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                if let Some(cn) = v.as_str() {
                    let latin = k.trim().to_string();
                    let cn = cn.trim().to_string();
                    if !cn.is_empty() || !latin.is_empty() {
                        out.push(taxon_from_parts(None, cn, latin));
                    }
                }
            }
        }
        _ => {}
    }
    out
}

/// 转义 SQL LIKE 通配符（`\`, `%`, `_`），配合 `ESCAPE '\'` 避免用户输入把模式放宽。
fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// 创建与瘦身后的 bird_catalog 同构的测试小库
    fn create_test_db() -> (TempDir, CatalogDb) {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("bird_catalog_test.db");
        let conn = Connection::open(&db_path).unwrap();

        conn.execute_batch(
            "CREATE TABLE animal_info (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                latin_name TEXT, cn_name TEXT
            );
            INSERT INTO animal_info (id, latin_name, cn_name) VALUES (1, 'Turdus merula', '乌鸫');
            INSERT INTO animal_info (id, latin_name, cn_name) VALUES (2, 'Parus major', '大山雀');
            INSERT INTO animal_info (id, latin_name, cn_name) VALUES (3, 'Fish Y', NULL);",
        )
        .unwrap();

        let db = CatalogDb {
            conn: Connection::open(&db_path).unwrap(),
        };
        (dir, db)
    }

    #[test]
    fn test_resolve_latin_species_and_miss() {
        let (_dir, db) = create_test_db();
        // 命中：名录里的种 → taxon_id + 名录侧中文名（BioCLIP 主路径）
        let m = db.resolve_latin("Turdus merula").expect("名录里应有乌鸫");
        assert_eq!(m.taxon_id, Some(1));
        assert_eq!(m.cn_name, "乌鸫");
        assert_eq!(m.cn_level, photo_domain::CnLevel::Species);
        assert!(m.ranks.is_empty(), "七级分类由标签路径补，名录不提供");
        // 未命中：全物种下植物/真菌不在本地名录 → None（不是错误）
        assert!(db.resolve_latin("Prunus mume").is_none());
        // 无中文名的行也能命中（中文名留空，交给标签路径的 zh_names 兜底）
        let fish = db.resolve_latin("Fish Y").expect("无中文名也可命中");
        assert_eq!(fish.taxon_id, Some(3));
        assert!(fish.cn_name.is_empty());
    }

    #[test]
    fn test_lookup_latin_by_cn_exact_miss_and_empty() {
        let (_dir, db) = create_test_db();
        assert_eq!(
            db.lookup_latin_by_cn("乌鸫").as_deref(),
            Some("Turdus merula")
        );
        assert_eq!(
            db.lookup_latin_by_cn("  大山雀  ").as_deref(),
            Some("Parus major")
        );
        assert_eq!(db.lookup_latin_by_cn("不存在鸟种"), None);
        assert_eq!(db.lookup_latin_by_cn(""), None);
        assert_eq!(db.lookup_latin_by_cn("   "), None);

        // 跳过空学名行，取到有效学名行
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE animal_info (id INTEGER PRIMARY KEY, latin_name TEXT, cn_name TEXT);
             INSERT INTO animal_info (id, latin_name, cn_name) VALUES (1, '', '普通翠鸟');
             INSERT INTO animal_info (id, latin_name, cn_name) VALUES (2, NULL, '普通翠鸟');
             INSERT INTO animal_info (id, latin_name, cn_name) VALUES (3, 'Alcedo atthis', '普通翠鸟');",
        )
        .unwrap();
        let mem = CatalogDb { conn };
        assert_eq!(
            mem.lookup_latin_by_cn("普通翠鸟").as_deref(),
            Some("Alcedo atthis")
        );
    }

    /// 内存 SQLite 构造丰富名录集，验证模糊搜索排序、学名大小写、通配符转义与上限 50
    fn create_in_memory_search_db() -> CatalogDb {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE animal_info (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                latin_name TEXT, cn_name TEXT
            );
            INSERT INTO animal_info (id, latin_name, cn_name) VALUES (1, 'Egretta garzetta', '白鹭');
            INSERT INTO animal_info (id, latin_name, cn_name) VALUES (2, 'Ardea intermedia', '中白鹭');
            INSERT INTO animal_info (id, latin_name, cn_name) VALUES (3, 'Egretta alba', '白鹭大亚种');
            INSERT INTO animal_info (id, latin_name, cn_name) VALUES (4, 'Ardea alba', '大白鹭');
            INSERT INTO animal_info (id, latin_name, cn_name) VALUES (5, 'Nycticorax nycticorax', '夜鹭');
            INSERT INTO animal_info (id, latin_name, cn_name) VALUES (6, 'Turdus merula', '乌鸫');
            INSERT INTO animal_info (id, latin_name, cn_name) VALUES (7, 'Egretta sacra', NULL);",
        )
        .unwrap();
        CatalogDb { conn }
    }

    #[test]
    fn test_search_empty_and_zero_limit() {
        let db = create_in_memory_search_db();
        assert!(db.search("", 20).is_empty());
        assert!(db.search("   ", 20).is_empty());
        assert!(db.search("白鹭", 0).is_empty());
    }

    #[test]
    fn test_search_chinese_exact_prefix_substring_priority() {
        let db = create_in_memory_search_db();
        let hits = db.search("白鹭", 20);
        let names: Vec<&str> = hits.iter().map(|m| m.cn_name.as_str()).collect();
        // 精确「白鹭」排第 1；前缀「白鹭大亚种」排第 2；子串「大白鹭 / 中白鹭」排后
        assert_eq!(names.len(), 4);
        assert_eq!(names[0], "白鹭");
        assert_eq!(names[1], "白鹭大亚种");
        assert!(names[2..].contains(&"中白鹭"));
        assert!(names[2..].contains(&"大白鹭"));
        assert!(hits[0].ranks.is_empty());
        assert_eq!(hits[0].taxon_id, Some(1));
        assert_eq!(hits[0].cn_level, CnLevel::Species);
    }

    #[test]
    fn test_search_latin_case_insensitive_and_null_cn_name() {
        let db = create_in_memory_search_db();
        // 精确学名（大小写无关）排最前
        let exact = db.search("egretta garzetta", 10);
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].cn_name, "白鹭");

        // 学名前缀命中 3 条，其中无中文名的排在有中文名之后且 cn_level = Missing
        let prefix = db.search("Egretta", 10);
        assert_eq!(prefix.len(), 3);
        let null_row = prefix
            .iter()
            .find(|m| m.latin_name == "Egretta sacra")
            .unwrap();
        assert!(null_row.cn_name.is_empty());
        assert_eq!(null_row.cn_level, CnLevel::Missing);
        assert_eq!(prefix.last().unwrap().latin_name, "Egretta sacra");

        // 学名 substring（种加词）也能搜到
        let sub = db.search("merula", 10);
        assert_eq!(sub.len(), 1);
        assert_eq!(sub[0].cn_name, "乌鸫");
    }

    #[test]
    fn test_search_escapes_like_wildcards_and_caps_at_50() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE animal_info (id INTEGER PRIMARY KEY, latin_name TEXT, cn_name TEXT);",
        )
        .unwrap();
        for i in 1..=80 {
            conn.execute(
                "INSERT INTO animal_info (id, latin_name, cn_name) VALUES (?1, ?2, ?3)",
                rusqlite::params![i, format!("Aves sp{i:03}"), format!("测试鸟{i:03}")],
            )
            .unwrap();
        }
        let db = CatalogDb { conn };
        // 通配符不应把全表扫出来
        assert!(db.search("%", 20).is_empty());
        assert!(db.search("___", 20).is_empty());
        // limit 超出 50 仍被硬截断到 50
        let capped = db.search("测试鸟", 100);
        assert_eq!(capped.len(), 50);
        let limited = db.search("测试鸟", 7);
        assert_eq!(limited.len(), 7);
    }

    #[cfg(unix)]
    #[test]
    fn test_catalog_db_opens_and_queries_on_readonly_filesystem_dir() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new().unwrap();
        let ro_dir = dir.path().join("ro_data");
        std::fs::create_dir_all(&ro_dir).unwrap();
        let db_path = ro_dir.join("bird_catalog.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "PRAGMA journal_mode=DELETE;
                 CREATE TABLE animal_info (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     latin_name TEXT, cn_name TEXT
                 );
                 INSERT INTO animal_info (id, latin_name, cn_name) VALUES (1, 'Turdus merula', '乌鸫');",
            )
            .unwrap();
        }
        // 模拟 AppImage 只读 SquashFS（目录 0555、数据库文件 0444）
        std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o444)).unwrap();
        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

        let opened = CatalogDb::open(&db_path);
        // 先恢复权限再断言，保证 TempDir Drop 总能清理干净
        let _ = std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o755));
        let _ = std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o644));

        let db = opened.expect("只读目录下的 DELETE 模式名录库必须可只读打开");
        let hit = db.resolve_latin("Turdus merula").expect("应查到乌鸫");
        assert_eq!(hit.cn_name, "乌鸫");
        assert_eq!(db.search("乌鸫", 5).len(), 1);
    }

    #[test]
    fn test_catalog_search_pinyin_initials_ranking() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE animal_info (id INTEGER PRIMARY KEY AUTOINCREMENT, latin_name TEXT, cn_name TEXT);
             INSERT INTO animal_info (id, latin_name, cn_name) VALUES (1, 'Egretta garzetta', '白鹭');
             INSERT INTO animal_info (id, latin_name, cn_name) VALUES (2, 'Todiramphus chloris', '白领翡翠');
             INSERT INTO animal_info (id, latin_name, cn_name) VALUES (3, 'Turdus albocinctus', '白领鸫');
             INSERT INTO animal_info (id, latin_name, cn_name) VALUES (4, 'Ardea alba', '大白鹭');
             INSERT INTO animal_info (id, latin_name, cn_name) VALUES (5, 'Parus major', '大山雀');
             INSERT INTO animal_info (id, latin_name, cn_name) VALUES (6, 'Alcedo atthis', '普通翠鸟');",
        )
        .unwrap();
        let db = CatalogDb { conn };

        // `bl`：精确首字母「白鹭」排第 1；前缀「白领鸫 / 白领翡翠」排前于子串「大白鹭」
        let bl = db.search("bl", 10);
        let bl_names: Vec<&str> = bl.iter().map(|m| m.cn_name.as_str()).collect();
        assert_eq!(bl_names[0], "白鹭");
        assert!(bl_names.contains(&"白领翡翠"));
        assert!(bl_names.contains(&"白领鸫"));
        assert!(bl_names.contains(&"大白鹭"));
        let pos_blfc = bl_names.iter().position(|&n| n == "白领翡翠").unwrap();
        let pos_dbl = bl_names.iter().position(|&n| n == "大白鹭").unwrap();
        assert!(
            pos_blfc < pos_dbl,
            "拼音前缀应排在拼音子串之前: {bl_names:?}"
        );

        // `bld`：精确命中「白领鸫」
        let bld = db.search("bld", 10);
        assert_eq!(bld.first().map(|m| m.cn_name.as_str()), Some("白领鸫"));

        // `blfc` / 大写 `BLFC`：大小写无关精确命中「白领翡翠」
        let blfc = db.search("BLFC", 10);
        assert_eq!(blfc.first().map(|m| m.cn_name.as_str()), Some("白领翡翠"));

        // `dsq` → 大山雀，`ptcn` → 普通翠鸟
        assert_eq!(
            db.search("dsq", 5).first().map(|m| m.cn_name.as_str()),
            Some("大山雀")
        );
        assert_eq!(
            db.search("ptcn", 5).first().map(|m| m.cn_name.as_str()),
            Some("普通翠鸟")
        );
    }

    #[test]
    fn test_species_search_index_merges_catalog_zh_names_and_taxonomy() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("bird_catalog.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE animal_info (id INTEGER PRIMARY KEY AUTOINCREMENT, latin_name TEXT, cn_name TEXT);
                 INSERT INTO animal_info (id, latin_name, cn_name) VALUES (1, 'Egretta garzetta', '白鹭');
                 INSERT INTO animal_info (id, latin_name, cn_name) VALUES (2, 'Alcedo atthis', NULL);",
            )
            .unwrap();
        }
        let taxon_dir = dir.path().join("taxon");
        std::fs::create_dir_all(&taxon_dir).unwrap();
        std::fs::write(
            taxon_dir.join("zh_names.json"),
            r#"{"Alcedo atthis": "普通翠鸟", "Prunus mume": "梅", "Entoloma": "粉褶蕈属"}"#,
        )
        .unwrap();
        std::fs::write(
            taxon_dir.join("taxonomy.json"),
            r#"[{"latin_name": "Papilio polytes", "cn_name": "玉带凤蝶"}]"#,
        )
        .unwrap();

        let index = SpeciesSearchIndex::load_from_data_dir(dir.path());
        assert_eq!(index.len(), 5);

        // bird_catalog.db 缺失中文名的行被 zh_names.json 补齐且保留原 taxon_id=2
        let kingfisher = index.search("ptcn", 10);
        assert_eq!(kingfisher.len(), 1);
        assert_eq!(kingfisher[0].taxon_id, Some(2));
        assert_eq!(kingfisher[0].cn_name, "普通翠鸟");
        assert_eq!(kingfisher[0].latin_name, "Alcedo atthis");

        // 非鸟生物（植物/真菌/昆虫）均可按中文、学名与拼音首字母检索
        assert_eq!(
            index.search("ydfd", 10).first().map(|m| m.cn_name.as_str()),
            Some("玉带凤蝶")
        );
        assert_eq!(
            index
                .search("Papilio", 10)
                .first()
                .map(|m| m.cn_name.as_str()),
            Some("玉带凤蝶")
        );
        assert_eq!(
            index
                .search("粉褶蕈", 10)
                .first()
                .map(|m| m.latin_name.as_str()),
            Some("Entoloma")
        );
        assert_eq!(
            index
                .search("Prunus mume", 10)
                .first()
                .map(|m| m.cn_name.as_str()),
            Some("梅")
        );
    }
}
