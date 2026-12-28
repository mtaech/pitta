//! 全局物种索引库（`<config_dir>/global.db`，跨文件夹汇总）。
//!
//! 与文件夹级 `folder_db.rs`（每目录 `.pt/data.db`）不同，本库聚合所有扫描过的
//! 文件夹的识别结果，供统计视图（物种列表 / 单物种照片网格）做全库查询。
//! 存放目录由调用方传入可写目录（`photo-ui` 侧为 `photo_config::config_dir()`，
//! 默认 `~/.config/pt/global.db`，兼容 AppImage 只读挂载），
//! 打开失败不阻塞主流程（调用方降级为 None）。
//!
//! 同步策略（`photo-ui` 侧接线，见 `crates/photo-ui/src/state/engine_ops.rs`）：
//! - 扫描完成 → `replace_folder`（当前目录识别行全量替换，幂等；空目录即清空该文件夹行）
//! - 单张识别完成 / 人工修正 → `upsert_rows`
//! - 文件删除 / 移出 → `delete_rows`（或整文件夹 `delete_folder_rows`）

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use parking_lot::Mutex;
use photo_domain::Recognition;
use rusqlite_migration::{M, Migrations};
use thiserror::Error;

/// 全局索引表迁移（对齐 folder_db.rs 模式：rusqlite_migration 版本化）。
/// 复合主键 (folder, rel_path)：folder = 目录完整路径，rel_path = 正斜杠相对路径
/// （键约定对齐 folder_db recognition 表）。
fn global_migrations() -> Migrations<'static> {
    Migrations::new(vec![
        M::up(
            "CREATE TABLE IF NOT EXISTS species_index (
                folder         TEXT NOT NULL,
                rel_path       TEXT NOT NULL,
                bird_name      TEXT NOT NULL,
                confidence     REAL,
                status         TEXT NOT NULL,
                eye_sharpness  REAL,
                date_taken     TEXT,
                updated_at     TEXT NOT NULL,
                PRIMARY KEY (folder, rel_path)
            );",
        ),
        // 人工修正审计日志（T 批次 Wave 2 历史建表）：随修正对话框一起下线（2026-09-22），
        // 表在链末尾的迁移里 DROP。保留历史建表语句不动，避免打乱既有库的 user_version。
        M::up(
            "CREATE TABLE IF NOT EXISTS correction_log (
                id             INTEGER PRIMARY KEY AUTOINCREMENT,
                folder         TEXT NOT NULL,
                rel_path       TEXT NOT NULL,
                old_bird       TEXT NOT NULL,
                new_bird       TEXT NOT NULL,
                old_confidence REAL,
                corrected_at   TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_correction_log_photo
                ON correction_log(folder, rel_path);",
        ),
        // 鸟眼锐度与人工修正审计一起下线（2026-09-22：锐度阶段删除、修正对话框删除）。
        // 历史建表留在链中间不动（删改序号会破坏既有库的 user_version 记账），末尾收敛。
        M::up(
            "DROP TABLE IF EXISTS correction_log;
             ALTER TABLE species_index DROP COLUMN eye_sharpness;",
        ),
        // 多主体索引（2026-09-22 ADR 0011 落地）：索引行从「一张照片一行」扩展为
        // 「每主体一行」，主键加 subject_index；bird_name 列随泛化更名为 species_name。
        // global.db 是派生索引（删除后重扫自动重建，见 crate 文档），直接重建表换主键
        // 最稳妥——旧库数据无保留价值，避免 ALTER 主键的繁琐与风险。
        M::up(
            "DROP TABLE IF EXISTS species_index;
             CREATE TABLE species_index (
                 folder        TEXT NOT NULL,
                 rel_path      TEXT NOT NULL,
                 subject_index INTEGER NOT NULL,
                 species_name  TEXT NOT NULL,
                 confidence    REAL,
                 status        TEXT NOT NULL,
                 date_taken    TEXT,
                 updated_at    TEXT NOT NULL,
                 PRIMARY KEY (folder, rel_path, subject_index)
             );",
        ),
    ])
}

#[derive(Error, Debug)]
pub enum GlobalDbError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Migration error: {0}")]
    Migration(#[from] rusqlite_migration::Error),
}

/// 将 `(base_dir, rel_path)` 规范化为照片**直接父目录 + 文件名**的全局索引键。
///
/// 无论从父目录递归扫描/识别（如 `base_dir="/Photos"`, `rel_path="2026-05/a.jpg"`），
/// 还是直接打开子目录（`base_dir="/Photos/2026-05"`, `rel_path="a.jpg"`），
/// 两者产出完全一致的 `(folder, rel_path) = ("/Photos/2026-05", "a.jpg")`，
/// 杜绝递归视图与子目录视图在 `species_index` 中产生双份重复统计。
pub fn canonical_photo_key(base_dir: &Path, rel_path: &str) -> (String, String) {
    let norm = rel_path.replace('\\', "/");
    if let Some((parent_rel, file_name)) = norm.rsplit_once('/')
        && !parent_rel.is_empty()
        && !file_name.is_empty()
    {
        let mut parent_dir = base_dir.to_path_buf();
        for seg in parent_rel.split('/') {
            if !seg.is_empty() {
                parent_dir.push(seg);
            }
        }
        return (
            parent_dir.to_string_lossy().to_string(),
            file_name.to_string(),
        );
    }
    (base_dir.to_string_lossy().to_string(), norm)
}

/// 全局索引单行（与 species_index 表一一对应；一张照片的多主体展开为多行）。
#[derive(Debug, Clone, PartialEq)]
pub struct SpeciesRow {
    pub folder: String,
    pub rel_path: String,
    /// 主体序号（0 = 主主体；旧数据/单主体恒为 0）
    pub subject_index: i32,
    /// 物种展示名（有中文名用中文名，否则学名）
    pub species_name: String,
    pub confidence: Option<f64>,
    pub status: String,
    pub date_taken: Option<String>,
    pub updated_at: String,
    pub subject_sharpness: Option<f64>,
    pub head_sharpness: Option<f64>,
    pub aesthetic_score: Option<f64>,
    pub quality_score: Option<f64>,
    pub is_in_flight: Option<bool>,
    pub gps_lat: Option<f64>,
    pub gps_lon: Option<f64>,
    pub province: Option<String>,
    pub location_name: Option<String>,
}

impl SpeciesRow {
    /// 为当前行附加 GPS 坐标与离线省/地点信息（未传省名时自动离线归属）。
    pub fn with_geo(
        mut self,
        lat: Option<f64>,
        lon: Option<f64>,
        province: Option<String>,
        location_name: Option<String>,
    ) -> Self {
        let valid_pair = match (lat, lon) {
            (Some(la), Some(lo))
                if la.is_finite()
                    && lo.is_finite()
                    && (-90.0..=90.0).contains(&la)
                    && (-180.0..=180.0).contains(&lo) =>
            {
                Some((la, lo))
            }
            _ => None,
        };
        self.gps_lat = valid_pair.map(|(la, _)| la);
        self.gps_lon = valid_pair.map(|(_, lo)| lo);
        self.province = province
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                valid_pair.and_then(|(la, lo)| {
                    crate::geo::offline_province_for_coord(la, lo).map(|p| p.name.to_string())
                })
            });
        self.location_name = location_name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self
    }

    /// 从一条识别记录展开出全局索引行并附带 GPS 地理信息。
    pub fn from_recognition_with_geo(
        folder: &str,
        rel_path: &str,
        rec: &Recognition,
        date_taken: Option<&str>,
        lat: Option<f64>,
        lon: Option<f64>,
        province: Option<&str>,
        location_name: Option<&str>,
    ) -> Vec<SpeciesRow> {
        Self::from_recognition(folder, rel_path, rec, date_taken)
            .into_iter()
            .map(|r| {
                r.with_geo(
                    lat,
                    lon,
                    province.map(str::to_string),
                    location_name.map(str::to_string),
                )
            })
            .collect()
    }

    /// 从一条识别记录展开出全局索引行：每个「有物种结论」的主体一行
    /// （subject_index 展开）。旧数据（subjects 空）以顶层 taxon 退化为单主体；
    /// 无任何结论（Unrecognized / 全部主体失败）返回空 Vec。
    pub fn from_recognition(
        folder: &str,
        rel_path: &str,
        rec: &Recognition,
        date_taken: Option<&str>,
    ) -> Vec<SpeciesRow> {
        let mk = |subject_index: i32, name: &str, confidence: Option<f32>| SpeciesRow {
            folder: folder.to_string(),
            rel_path: rel_path.to_string(),
            subject_index,
            species_name: name.to_string(),
            confidence: confidence.map(|c| c as f64),
            status: rec.status.as_str().to_string(),
            date_taken: date_taken.map(|s| s.to_string()),
            updated_at: rec.recognized_at.clone(),
            subject_sharpness: rec.subject_sharpness.map(|v| v as f64),
            head_sharpness: rec.head_sharpness.map(|v| v as f64),
            aesthetic_score: rec.aesthetic_score.map(|v| v as f64),
            quality_score: rec.quality_score.map(|v| v as f64),
            is_in_flight: rec.is_in_flight,
            gps_lat: None,
            gps_lon: None,
            province: None,
            location_name: None,
        };
        if rec.subjects.is_empty() {
            // 旧数据 / 单主体：顶层 taxon 兜底
            match rec.taxon.as_ref().map(|t| t.display_name()) {
                Some(name) if !name.is_empty() => vec![mk(0, &name, rec.confidence)],
                _ => Vec::new(),
            }
        } else {
            rec.subjects
                .iter()
                .enumerate()
                .filter_map(|(i, s)| {
                    let t = s.taxon.as_ref()?;
                    let name = t.display_name();
                    if name.is_empty() {
                        return None;
                    }
                    Some(mk(i as i32, &name, s.confidence))
                })
                .collect()
        }
    }
}

/// 单鸟种聚合统计（species_stats 返回）。
#[derive(Debug, Clone, PartialEq)]
pub struct SpeciesStat {
    pub species_name: String,
    pub photo_count: i64,
    pub first_date: Option<String>,
    pub last_date: Option<String>,
}

/// 融合照片与历史导入观鸟记录的统一物种统计（名录与足迹统计用）。
#[derive(Debug, Clone, PartialEq)]
pub struct UnifiedSpeciesStat {
    pub species_name: String,
    pub photo_count: i64,
    pub imported_count: i64,
    pub imported_individuals: i64,
    pub first_date: Option<String>,
    pub last_date: Option<String>,
}

impl UnifiedSpeciesStat {
    pub fn to_species_stat(&self) -> SpeciesStat {
        SpeciesStat {
            species_name: self.species_name.clone(),
            photo_count: self.photo_count,
            first_date: self.first_date.clone(),
            last_date: self.last_date.clone(),
        }
    }

    pub fn total_records(&self) -> i64 {
        self.photo_count + self.imported_count
    }
}

/// 从历史观鸟清单（eBird / 中国观鸟记录中心）逆向导入的持久化观测记录。
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedSighting {
    pub id: i64,
    /// `'ebird'` 或 `'birdreport'`
    pub source: String,
    /// 确定性幂等去重键
    pub dedup_key: String,
    /// 归一化后的中文名（无法映射时回退学名或原名）
    pub species_cn: String,
    pub latin_name: String,
    pub en_name: String,
    /// `YYYY-MM-DD`
    pub obs_date: String,
    pub count: u32,
    pub province: String,
    pub location_name: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub submission_id: String,
    pub note: String,
    pub imported_at: String,
}

/// 历史观鸟记录落库统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImportPersistStats {
    pub inserted: usize,
    pub skipped_duplicate: usize,
    pub skipped_photo_overlap: usize,
}

/// 已导入历史观鸟记录的汇总计数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImportedSummary {
    pub total_records: usize,
    pub ebird_records: usize,
    pub birdreport_records: usize,
    pub unique_species: usize,
}

/// 全局照片索引的轻量化目击摘要（供 Lifer 个人新种判定使用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalPhotoSightingBrief {
    pub folder: String,
    pub rel_path: String,
    pub species_name: String,
    pub date_ymd: Option<String>,
}

/// 历史导入观鸟记录的轻量化目击摘要（供 Lifer 个人新种判定使用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalImportedSightingBrief {
    pub species_cn: String,
    pub latin_name: String,
    pub obs_date_ymd: Option<String>,
}

/// 带 GPS 坐标的跨文件夹照片物种索引记录（供足迹地图消费）。
#[derive(Debug, Clone, PartialEq)]
pub struct GeoPhotoRecord {
    pub folder: String,
    pub rel_path: String,
    pub species_name: String,
    pub date_taken: Option<String>,
    pub gps_lat: f64,
    pub gps_lon: f64,
    pub province: Option<String>,
    pub location_name: Option<String>,
}

/// 全局鸟种索引库：单连接 + 互斥（对齐 FolderDb 线程模型，全同步）。
#[derive(Clone)]
pub struct GlobalDb {
    conn: Arc<Mutex<rusqlite::Connection>>,
}

/// 中国观鸟记录中心同步入库的原始观测记录（一行 = 一条物种记录，含所属大报告键）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BirdReportStoredRecord {
    pub record_uid: String,
    pub report_key: String,
    pub activity_id: Option<i64>,
    pub serial_id: String,
    pub taxon_id: Option<i64>,
    pub raw_taxon_name: String,
    pub species_cn: String,
    pub latin_name: String,
    pub en_name: String,
    pub start_time: String,
    pub end_time: String,
    pub obs_date: String,
    pub province: String,
    pub city: String,
    pub district: String,
    pub point_name: String,
    pub taxon_count: u32,
    pub outside_type: i32,
    pub synced_at: String,
}

/// 观鸟记录中心「大记录」（按 report_key / activity_id 聚合）的列表摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BirdReportReportSummary {
    pub report_key: String,
    pub activity_id: Option<i64>,
    pub start_time: String,
    pub end_time: String,
    pub obs_date: String,
    pub province: String,
    pub city: String,
    pub district: String,
    pub point_name: String,
    pub species_count: usize,
    pub record_count: usize,
    pub total_individuals: u32,
    /// 直接绑定到整份大记录的照片数（不含仅绑到细记录的照片）
    pub direct_photo_count: usize,
    /// 绑定到各物种细记录的去重照片数
    pub species_photo_count: usize,
    /// 该报告下（大记录 ∪ 细记录）总去重照片数
    pub total_bound_photos: usize,
}

/// 观鸟记录中心照片绑定记录（对应 `birdreport_photo_links`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BirdReportPhotoLink {
    pub id: i64,
    /// `'report'`（整份大记录）或 `'record'`（指定物种细记录）
    pub target_kind: String,
    pub report_key: String,
    /// `target_kind == "report"` 时为空串；`"record"` 时为对应 `record_uid`
    pub record_uid: String,
    pub folder: String,
    pub rel_path: String,
    /// `'auto'` 或 `'manual'`
    pub bind_source: String,
    pub match_reason: String,
    /// `'active'` 或 `'rejected'`（人工解绑墓碑）
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

/// 单张本地照片视角下的观鸟记录绑定详情（用于右栏信息面板与绑图弹窗）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoBirdReportBinding {
    pub target_kind: String,
    pub report_key: String,
    pub record_uid: String,
    pub activity_id: Option<i64>,
    pub species_cn: Option<String>,
    pub latin_name: Option<String>,
    pub start_time: String,
    pub end_time: String,
    pub obs_date: String,
    pub province: String,
    pub city: String,
    pub point_name: String,
    pub bind_source: String,
    pub match_reason: String,
}

/// 差量同步统计结果。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BirdReportSyncDiff {
    pub total_records: usize,
    pub inserted: usize,
    pub updated: usize,
    pub removed: usize,
    pub merged_to_atlas: usize,
}

/// 本地照片库根目录扫描出的轻量化 EXIF 索引行（覆盖未做 AI 识别的原始照片）。
#[derive(Debug, Clone, PartialEq)]
pub struct PhotoIndexEntry {
    pub folder: String,
    pub rel_path: String,
    pub date_taken: Option<String>,
    pub date_ymd: Option<String>,
    pub gps_lat: Option<f64>,
    pub gps_lon: Option<f64>,
    pub file_size: u64,
    pub mtime_secs: i64,
    pub indexed_at: String,
}

/// 全局已识别照片聚合候选摘要（供自动匹配与选图复用）。
#[derive(Debug, Clone, PartialEq)]
pub struct SpeciesIndexPhotoCandidate {
    pub folder: String,
    pub rel_path: String,
    pub species_names: Vec<String>,
    pub date_taken: Option<String>,
    pub gps_lat: Option<f64>,
    pub gps_lon: Option<f64>,
}

/// 单张照片的主体级物种改派快照行（对应 `photo_reassign` 表）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoReassignEntry {
    pub folder: String,
    pub rel_path: String,
    pub subject_index: i32,
    pub orig_species_key: String,
    pub target_species_key: String,
    pub target_display: String,
    pub updated_at: String,
}

/// 单张照片在 `GlobalDb` 中的关联数据完整快照（供删除回收站墓碑备份与撤销恢复使用）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GlobalPhotoSnapshot {
    pub species_rows: Vec<SpeciesRow>,
    pub photo_reassigns: Vec<PhotoReassignEntry>,
    pub birdreport_links: Vec<BirdReportPhotoLink>,
    pub birdreport_index: Option<PhotoIndexEntry>,
}

impl GlobalPhotoSnapshot {
    pub fn is_empty(&self) -> bool {
        self.species_rows.is_empty()
            && self.photo_reassigns.is_empty()
            && self.birdreport_links.is_empty()
            && self.birdreport_index.is_none()
    }
}

const GLOBAL_SQLITE_BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

#[inline]
fn immediate_tx(conn: &rusqlite::Connection) -> rusqlite::Result<rusqlite::Transaction<'_>> {
    rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
}

fn species_matches_query(obs_name: &str, obs_key: &str, query_raw: &str, query_key: &str) -> bool {
    obs_name == query_raw || (!query_key.is_empty() && obs_key == query_key)
}

impl GlobalDb {
    /// 在指定可写数据目录打开/创建 `global.db`（调用方传入可写目录，如 `config_dir()`）。
    /// 目录不存在则自动创建；表结构自动迁移到最新版本。
    pub fn open(data_dir: &Path) -> Result<Self, GlobalDbError> {
        std::fs::create_dir_all(data_dir)?;
        let db_path = data_dir.join("global.db");
        let mut conn = rusqlite::Connection::open(&db_path)?;
        conn.busy_timeout(GLOBAL_SQLITE_BUSY_TIMEOUT)?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
        global_migrations().to_latest(&mut conn)?;
        ensure_species_index_quality_columns(&mut conn)?;
        ensure_global_geo_and_sightings_schema(&mut conn)?;
        ensure_birdreport_schema(&mut conn)?;
        crate::species_decisions::ensure_species_decisions_schema(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// 供同 crate 的观鸟核验与统计模块借用底层 SQLite 连接锁。
    pub(crate) fn conn_lock(&self) -> parking_lot::MutexGuard<'_, rusqlite::Connection> {
        self.conn.lock()
    }

    /// 以本次扫描结果替换某文件夹的索引行（扫描完成时调用）。
    /// 多主体语义：同 rel_path 可有多个 subject_index 行。
    /// - 本次扫到的照片（rel_path 在 rows 里）：只保留新主体集合中的行，
    ///   旧主体行清掉（重新识别后主体集合可能变化）。
    /// - 本次没扫到的照片（单层扫描时子目录照片不在 rows 里但文件真实存在）：
    ///   磁盘上存在就整行保留，否则删除（文件被外部删除后重扫）。
    /// 事务包裹；幂等——重复调用结果一致。
    pub fn replace_folder(&self, folder: &str, rows: &[SpeciesRow]) -> Result<(), GlobalDbError> {
        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;
        let new_rels: HashSet<&str> = rows.iter().map(|r| r.rel_path.as_str()).collect();
        let new_keys: HashSet<(String, i32)> = rows
            .iter()
            .map(|r| (r.rel_path.clone(), r.subject_index))
            .collect();
        let existing: Vec<(String, i32)> = {
            let mut stmt =
                tx.prepare("SELECT rel_path, subject_index FROM species_index WHERE folder = ?1")?;
            let iter = stmt.query_map(rusqlite::params![folder], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i32>(1)?))
            })?;
            iter.filter_map(|r| r.ok()).collect()
        };
        for (rel, subj) in existing {
            let keep = if new_rels.contains(rel.as_str()) {
                // 本次扫到了这张照片：主体集合以新 rows 为准
                new_keys.contains(&(rel.clone(), subj))
            } else {
                // 本次没扫到（子目录照片等）：磁盘上存在就保留
                Path::new(folder).join(&rel).exists()
            };
            if !keep {
                tx.execute(
                    "DELETE FROM species_index WHERE folder = ?1 AND rel_path = ?2 AND subject_index = ?3",
                    rusqlite::params![folder, rel, subj],
                )?;
            }
        }
        Self::insert_rows(&tx, rows)?;
        tx.commit()?;
        Ok(())
    }

    /// UPSERT 若干行（单张识别完成 / 人工修正时调用；同键已存在则覆盖）。
    pub fn upsert_rows(&self, rows: &[SpeciesRow]) -> Result<(), GlobalDbError> {
        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;
        Self::insert_rows(&tx, rows)?;
        tx.commit()?;
        Ok(())
    }

    /// 原子替换单张照片的全部主体索引行（重认 / 框选追加后调用）。
    ///
    /// 单事务内先清空 `(folder, rel_path)` 的所有旧主体行，再插入新行（非空时）：
    /// 避免重新识别主体数变少时残留高序号 `subject_index` 僵尸行，也覆盖重认为 0 主体的清空语义。
    pub fn replace_photo_rows(
        &self,
        folder: &str,
        rel_path: &str,
        rows: &[SpeciesRow],
    ) -> Result<(), GlobalDbError> {
        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;
        tx.execute(
            "DELETE FROM species_index WHERE folder = ?1 AND rel_path = ?2",
            rusqlite::params![folder, rel_path],
        )?;
        if !rows.is_empty() {
            Self::insert_rows(&tx, rows)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn insert_rows(
        tx: &rusqlite::Transaction<'_>,
        rows: &[SpeciesRow],
    ) -> Result<(), GlobalDbError> {
        let mut stmt = tx.prepare_cached(
            "INSERT OR REPLACE INTO species_index
             (folder, rel_path, subject_index, species_name, confidence, status, date_taken, updated_at,
              subject_sharpness, head_sharpness, aesthetic_score, quality_score, is_in_flight,
              gps_lat, gps_lon, province, location_name)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        )?;
        for row in rows {
            let bif_int = row.is_in_flight.map(|b| if b { 1i64 } else { 0i64 });
            stmt.execute(rusqlite::params![
                row.folder,
                row.rel_path,
                row.subject_index,
                row.species_name,
                row.confidence,
                row.status,
                row.date_taken,
                row.updated_at,
                row.subject_sharpness,
                row.head_sharpness,
                row.aesthetic_score,
                row.quality_score,
                bif_int,
                row.gps_lat,
                row.gps_lon,
                row.province,
                row.location_name,
            ])?;
        }
        Ok(())
    }

    /// 删除某文件夹的指定行（文件删除/移出时调用；键 = 复合主键 (folder, rel_path)），并级联清理 `photo_reassign`。
    /// rel_paths 为空时 no-op。
    pub fn delete_rows(&self, folder: &str, rel_paths: &[String]) -> Result<(), GlobalDbError> {
        if rel_paths.is_empty() {
            return Ok(());
        }
        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;
        {
            let mut stmt =
                tx.prepare_cached("DELETE FROM species_index WHERE folder = ?1 AND rel_path = ?2")?;
            let mut del_re = tx
                .prepare_cached("DELETE FROM photo_reassign WHERE folder = ?1 AND rel_path = ?2")?;
            for rel in rel_paths {
                let norm = rel.replace('\\', "/");
                stmt.execute(rusqlite::params![folder, norm])?;
                del_re.execute(rusqlite::params![folder, norm])?;
                if norm != *rel {
                    stmt.execute(rusqlite::params![folder, rel])?;
                    del_re.execute(rusqlite::params![folder, rel])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// 删除某文件夹全部行（整目录移除/重扫时调用），级联清理 `photo_reassign`。
    pub fn delete_folder_rows(&self, folder: &str) -> Result<(), GlobalDbError> {
        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;
        tx.execute(
            "DELETE FROM species_index WHERE folder = ?1",
            rusqlite::params![folder],
        )?;
        tx.execute(
            "DELETE FROM photo_reassign WHERE folder = ?1",
            rusqlite::params![folder],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 巡检清理失效目录/照片记录，并将旧版含子目录的 `rel_path` 归一化为直接父目录键（去重）。
    ///
    /// 离线盘保护：若目录位于常见外接挂载根（`/run/media/`、`/media/`、`/mnt/`、`/Volumes/`）
    /// 或 Windows 上盘符根当前不可达，视为外接硬盘/存储卡临时未插上，**跳过不删**。
    /// 返回 `(清理的文件夹数, 清理或去重的记录行数)`。
    pub fn prune_missing_entries(&self) -> Result<(usize, usize), GlobalDbError> {
        // 阶段 1：持锁快照当前所有 (folder, rel_path) 键（覆盖 species_index 与 photo_reassign），释放锁后再做磁盘 stat
        let pairs: Vec<(String, String)> = {
            let conn = self.conn.lock();
            let mut stmt = conn.prepare_cached(
                "SELECT folder, rel_path FROM species_index
                 UNION
                 SELECT folder, rel_path FROM photo_reassign",
            )?;
            let iter = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            iter.filter_map(|r| r.ok()).collect()
        };
        if pairs.is_empty() {
            return Ok((0, 0));
        }

        let mut folder_cache: std::collections::HashMap<String, bool> =
            std::collections::HashMap::new();
        let mut missing_folders: HashSet<String> = HashSet::new();
        let mut missing_photos: Vec<(String, String)> = Vec::new();
        let mut nested_to_normalize: Vec<(String, String, String, String)> = Vec::new();

        for (folder, rel) in pairs {
            let folder_path = Path::new(&folder);
            let folder_exists = *folder_cache
                .entry(folder.clone())
                .or_insert_with(|| folder_path.is_dir());
            if !folder_exists {
                if !is_likely_offline_mount(folder_path) {
                    missing_folders.insert(folder);
                }
                continue;
            }
            if !folder_path.join(&rel).exists() {
                missing_photos.push((folder, rel));
                continue;
            }
            // 若旧版递归扫描曾写入带 `/` 的 rel_path，归一化到直接父目录并去重
            if rel.contains('/') || rel.contains('\\') {
                let (canon_folder, canon_rel) = canonical_photo_key(folder_path, &rel);
                if canon_folder != folder || canon_rel != rel {
                    nested_to_normalize.push((folder, rel, canon_folder, canon_rel));
                }
            }
        }

        if missing_folders.is_empty() && missing_photos.is_empty() && nested_to_normalize.is_empty()
        {
            return Ok((0, 0));
        }

        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;
        let mut removed_rows = 0usize;

        for folder in &missing_folders {
            removed_rows += tx.execute(
                "DELETE FROM species_index WHERE folder = ?1",
                rusqlite::params![folder],
            )?;
            let _ = tx.execute(
                "DELETE FROM photo_reassign WHERE folder = ?1",
                rusqlite::params![folder],
            )?;
        }
        for (folder, rel) in &missing_photos {
            if missing_folders.contains(folder) {
                continue;
            }
            removed_rows += tx.execute(
                "DELETE FROM species_index WHERE folder = ?1 AND rel_path = ?2",
                rusqlite::params![folder, rel],
            )?;
            let _ = tx.execute(
                "DELETE FROM photo_reassign WHERE folder = ?1 AND rel_path = ?2",
                rusqlite::params![folder, rel],
            )?;
        }
        for (old_folder, old_rel, new_folder, new_rel) in &nested_to_normalize {
            tx.execute(
                "INSERT OR IGNORE INTO species_index
                     (folder, rel_path, subject_index, species_name, confidence, status, date_taken, updated_at,
                      subject_sharpness, head_sharpness, aesthetic_score, quality_score, is_in_flight,
                      gps_lat, gps_lon, province, location_name)
                 SELECT ?1, ?2, subject_index, species_name, confidence, status, date_taken, updated_at,
                        subject_sharpness, head_sharpness, aesthetic_score, quality_score, is_in_flight,
                        gps_lat, gps_lon, province, location_name
                 FROM species_index
                 WHERE folder = ?3 AND rel_path = ?4",
                rusqlite::params![new_folder, new_rel, old_folder, old_rel],
            )?;
            removed_rows += tx.execute(
                "DELETE FROM species_index WHERE folder = ?1 AND rel_path = ?2",
                rusqlite::params![old_folder, old_rel],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO photo_reassign
                     (folder, rel_path, subject_index, orig_species_key, target_species_key, target_display, updated_at)
                 SELECT ?1, ?2, subject_index, orig_species_key, target_species_key, target_display, updated_at
                 FROM photo_reassign
                 WHERE folder = ?3 AND rel_path = ?4",
                rusqlite::params![new_folder, new_rel, old_folder, old_rel],
            )?;
            let _ = tx.execute(
                "DELETE FROM photo_reassign WHERE folder = ?1 AND rel_path = ?2",
                rusqlite::params![old_folder, old_rel],
            )?;
        }

        tx.commit()?;
        Ok((missing_folders.len(), removed_rows))
    }

    /// 全库聚合统计（统一套用三层核验：过滤 `rejected`/`excluded`、应用 `photo_reassign`/`record_override` 改派）。
    /// 排序 = 张数降序，同张数按鸟名升序（稳定确定性）。
    pub fn species_stats(&self) -> Result<Vec<SpeciesStat>, GlobalDbError> {
        let conn = self.conn.lock();
        let obs = crate::species_decisions::load_verified_observations(&conn)?;
        let mut by_name: HashMap<String, (i64, Option<String>, Option<String>)> = HashMap::new();
        for p in obs.photos {
            let entry = by_name.entry(p.species_name).or_insert((0, None, None));
            entry.0 += 1;
            if let Some(d) = p.date_taken {
                entry.1 = match entry.1.take() {
                    Some(cur) if cur <= d => Some(cur),
                    _ => Some(d.clone()),
                };
                entry.2 = match entry.2.take() {
                    Some(cur) if cur >= d => Some(cur),
                    _ => Some(d),
                };
            }
        }
        let mut out: Vec<SpeciesStat> = by_name
            .into_iter()
            .map(
                |(species_name, (photo_count, first_date, last_date))| SpeciesStat {
                    species_name,
                    photo_count,
                    first_date,
                    last_date,
                },
            )
            .collect();
        out.sort_by(|a, b| {
            b.photo_count
                .cmp(&a.photo_count)
                .then_with(|| a.species_name.cmp(&b.species_name))
        });
        Ok(out)
    }

    /// 某鸟种全部照片定位（folder, rel_path），统一套用三层核验后按文件夹+路径排序保证确定性。
    pub fn photos_of_species(
        &self,
        species_name: &str,
    ) -> Result<Vec<(String, String)>, GlobalDbError> {
        let conn = self.conn.lock();
        let obs = crate::species_decisions::load_verified_observations(&conn)?;
        let q_key = crate::species_decisions::canonical_species_key(species_name, None);
        let mut seen: HashSet<(String, String)> = HashSet::new();
        let mut out: Vec<(String, String)> = Vec::new();
        for p in obs.photos {
            if species_matches_query(&p.species_name, &p.species_key, species_name, &q_key) {
                let pair = (p.folder, p.rel_path);
                if seen.insert(pair.clone()) {
                    out.push(pair);
                }
            }
        }
        out.sort();
        Ok(out)
    }

    /// 全库覆盖的文件夹数（统计视图汇总条「覆盖文件夹数」，套用三层核验）。
    pub fn distinct_folder_count(&self) -> Result<i64, GlobalDbError> {
        let conn = self.conn.lock();
        let obs = crate::species_decisions::load_verified_observations(&conn)?;
        let folders: HashSet<&str> = obs.photos.iter().map(|p| p.folder.as_str()).collect();
        Ok(folders.len() as i64)
    }

    /// 某鸟种的 12 个月目击频次（下标 `0..12` 对应 1 月至 12 月，按独立照片去重，套用三层核验）。
    pub fn species_monthly_counts(&self, species: &str) -> Result<[usize; 12], GlobalDbError> {
        let conn = self.conn.lock();
        let obs = crate::species_decisions::load_verified_observations(&conn)?;
        let q_key = crate::species_decisions::canonical_species_key(species, None);
        let mut per_photo: HashMap<(String, String), Option<String>> = HashMap::new();
        for p in obs.photos {
            if species_matches_query(&p.species_name, &p.species_key, species, &q_key) {
                let entry = per_photo.entry((p.folder, p.rel_path)).or_insert(None);
                if let Some(d) = p.date_taken
                    && entry.as_ref().is_none_or(|cur| cur < &d)
                {
                    *entry = Some(d);
                }
            }
        }
        let mut counts = [0usize; 12];
        for raw_opt in per_photo.into_values() {
            if let Some(raw) = raw_opt
                && let Some(month_idx) = parse_date_month(&raw)
            {
                counts[month_idx] += 1;
            }
        }
        Ok(counts)
    }

    /// 某鸟种全部独立照片的完整路径与规范化拍摄日期（`YYYY-MM-DD` / `YYYY-MM`，非法或缺失为 `None`，套用三层核验）。
    pub fn photos_of_species_with_date(
        &self,
        species: &str,
    ) -> Result<Vec<(String, Option<String>)>, GlobalDbError> {
        let conn = self.conn.lock();
        let obs = crate::species_decisions::load_verified_observations(&conn)?;
        let q_key = crate::species_decisions::canonical_species_key(species, None);
        let mut per_photo: std::collections::BTreeMap<(String, String), Option<String>> =
            std::collections::BTreeMap::new();
        for p in obs.photos {
            if species_matches_query(&p.species_name, &p.species_key, species, &q_key) {
                let entry = per_photo.entry((p.folder, p.rel_path)).or_insert(None);
                if let Some(d) = p.date_taken
                    && entry.as_ref().is_none_or(|cur| cur < &d)
                {
                    *entry = Some(d);
                }
            }
        }
        let mut out = Vec::with_capacity(per_photo.len());
        for ((folder, rel_path), raw_date) in per_photo {
            let full_path = Path::new(&folder)
                .join(&rel_path)
                .to_string_lossy()
                .into_owned();
            let normalized = raw_date.as_deref().and_then(normalize_date_ymd);
            out.push((full_path, normalized));
        }
        Ok(out)
    }

    /// 返回照片索引中所有已存在的有效 `(species_name, YYYY-MM-DD)` 集合（套用三层核验），用于历史清单导入去重。
    pub fn existing_photo_species_dates(&self) -> Result<HashSet<(String, String)>, GlobalDbError> {
        let conn = self.conn.lock();
        let obs = crate::species_decisions::load_verified_observations(&conn)?;
        let mut out = HashSet::new();
        for p in obs.photos {
            if let Some(raw_date) = p.date_taken
                && let Some(ymd) = normalize_date_ymd(&raw_date)
            {
                out.insert((p.species_name, ymd));
            }
        }
        Ok(out)
    }

    /// 返回 `imported_sightings` 中已存在的 `dedup_key` 集合（干跑预览去重用）。
    pub fn existing_import_dedup_keys(&self) -> Result<HashSet<String>, GlobalDbError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached("SELECT dedup_key FROM imported_sightings")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = HashSet::new();
        for row in rows {
            out.insert(row?);
        }
        Ok(out)
    }

    /// 批量持久化逆向导入的历史观鸟记录（单事务，支持幂等 `dedup_key` 去重及按同日同种与照片记录去重）。
    pub fn insert_imported_sightings(
        &self,
        rows: &[ImportedSighting],
        deduplicate_against_photos: bool,
    ) -> Result<ImportPersistStats, GlobalDbError> {
        if rows.is_empty() {
            return Ok(ImportPersistStats::default());
        }
        let photo_keys = if deduplicate_against_photos {
            self.existing_photo_species_dates()?
        } else {
            HashSet::new()
        };
        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;
        let mut stats = ImportPersistStats::default();
        {
            let mut stmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO imported_sightings
                 (source, dedup_key, species_cn, latin_name, en_name, obs_date, count,
                  province, location_name, lat, lon, submission_id, note, imported_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            )?;
            let mut batch_seen: HashSet<&str> = HashSet::new();
            for r in rows {
                if !batch_seen.insert(r.dedup_key.as_str()) {
                    stats.skipped_duplicate += 1;
                    continue;
                }
                if deduplicate_against_photos
                    && let Some(ymd) = normalize_date_ymd(&r.obs_date)
                    && (photo_keys.contains(&(r.species_cn.clone(), ymd.clone()))
                        || (!r.latin_name.is_empty()
                            && photo_keys.contains(&(r.latin_name.clone(), ymd))))
                {
                    stats.skipped_photo_overlap += 1;
                    continue;
                }
                let changed = stmt.execute(rusqlite::params![
                    r.source,
                    r.dedup_key,
                    r.species_cn,
                    r.latin_name,
                    r.en_name,
                    r.obs_date,
                    r.count.max(1) as i64,
                    r.province,
                    r.location_name,
                    r.lat,
                    r.lon,
                    r.submission_id,
                    r.note,
                    r.imported_at,
                ])?;
                if changed > 0 {
                    stats.inserted += 1;
                } else {
                    stats.skipped_duplicate += 1;
                }
            }
        }
        tx.commit()?;
        Ok(stats)
    }

    /// 读取全部已导入的历史观鸟记录（按观测日期倒序）。
    pub fn all_imported_sightings(&self) -> Result<Vec<ImportedSighting>, GlobalDbError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT id, source, dedup_key, species_cn, latin_name, en_name, obs_date, count,
                    province, location_name, lat, lon, submission_id, note, imported_at
             FROM imported_sightings
             ORDER BY obs_date DESC, id DESC",
        )?;
        let rows = stmt.query_map([], map_imported_sighting)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// 查询某物种的历史导入观鸟记录（名录档案右栏展示用）。
    pub fn imported_sightings_for_species(
        &self,
        species: &str,
    ) -> Result<Vec<ImportedSighting>, GlobalDbError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT id, source, dedup_key, species_cn, latin_name, en_name, obs_date, count,
                    province, location_name, lat, lon, submission_id, note, imported_at
             FROM imported_sightings
             WHERE species_cn = ?1 OR latin_name = ?1
             ORDER BY obs_date DESC, id DESC",
        )?;
        let rows = stmt.query_map(rusqlite::params![species], map_imported_sighting)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// 查询历史导入记录的来源计数摘要。
    pub fn imported_summary(&self) -> Result<ImportedSummary, GlobalDbError> {
        let conn = self.conn.lock();
        let (total, ebird, birdreport, unique_species): (i64, i64, i64, i64) = conn.query_row(
            "SELECT
                COUNT(*),
                COALESCE(SUM(CASE WHEN source IN ('ebird', 'ebird_sync') THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN source IN ('birdreport', 'birdreport_sync') THEN 1 ELSE 0 END), 0),
                COUNT(DISTINCT species_cn)
             FROM imported_sightings",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        Ok(ImportedSummary {
            total_records: total.max(0) as usize,
            ebird_records: ebird.max(0) as usize,
            birdreport_records: birdreport.max(0) as usize,
            unique_species: unique_species.max(0) as usize,
        })
    }

    /// 按来源清空历史导入记录（`None` 清空全部导入记录；绝不触碰照片 `species_index`）。
    pub fn clear_imported_sightings(&self, source: Option<&str>) -> Result<usize, GlobalDbError> {
        let conn = self.conn.lock();
        let deleted = match source {
            Some(src) => conn.execute(
                "DELETE FROM imported_sightings WHERE source = ?1",
                rusqlite::params![src],
            )?,
            None => conn.execute("DELETE FROM imported_sightings", [])?,
        };
        Ok(deleted)
    }

    /// 融合照片索引与历史导入观鸟记录的统一物种统计（统一套用三层核验决策）。
    pub fn unified_species_stats(&self) -> Result<Vec<UnifiedSpeciesStat>, GlobalDbError> {
        let conn = self.conn.lock();
        let obs = crate::species_decisions::load_verified_observations(&conn)?;
        let mut merged: HashMap<String, UnifiedSpeciesStat> = HashMap::new();
        for p in obs.photos {
            let entry =
                merged
                    .entry(p.species_name.clone())
                    .or_insert_with(|| UnifiedSpeciesStat {
                        species_name: p.species_name,
                        photo_count: 0,
                        imported_count: 0,
                        imported_individuals: 0,
                        first_date: None,
                        last_date: None,
                    });
            entry.photo_count += 1;
            entry.first_date = min_date_opt(entry.first_date.take(), p.date_taken.clone());
            entry.last_date = max_date_opt(entry.last_date.take(), p.date_taken);
        }
        for imp in obs.imported {
            let entry =
                merged
                    .entry(imp.species_cn.clone())
                    .or_insert_with(|| UnifiedSpeciesStat {
                        species_name: imp.species_cn,
                        photo_count: 0,
                        imported_count: 0,
                        imported_individuals: 0,
                        first_date: None,
                        last_date: None,
                    });
            entry.imported_count += 1;
            entry.imported_individuals += imp.count;
            let obs_d = (!imp.obs_date.is_empty()).then_some(imp.obs_date);
            entry.first_date = min_date_opt(entry.first_date.take(), obs_d.clone());
            entry.last_date = max_date_opt(entry.last_date.take(), obs_d);
        }
        let mut out: Vec<UnifiedSpeciesStat> = merged.into_values().collect();
        out.sort_by(|a, b| {
            b.total_records()
                .cmp(&a.total_records())
                .then_with(|| b.photo_count.cmp(&a.photo_count))
                .then_with(|| a.species_name.cmp(&b.species_name))
        });
        Ok(out)
    }

    /// 某鸟种融合照片与历史导入记录后的 12 个月目击频次（同日已有照片时不重复叠加导入记录，统一套用三层核验）。
    pub fn species_monthly_counts_unified(
        &self,
        species: &str,
    ) -> Result<[usize; 12], GlobalDbError> {
        let conn = self.conn.lock();
        let obs = crate::species_decisions::load_verified_observations(&conn)?;
        let q_key = crate::species_decisions::canonical_species_key(species, None);
        let mut counts = [0usize; 12];
        let mut photo_dates: HashSet<String> = HashSet::new();
        let mut per_photo: HashMap<(String, String), Option<String>> = HashMap::new();
        for p in obs.photos {
            if species_matches_query(&p.species_name, &p.species_key, species, &q_key) {
                let entry = per_photo.entry((p.folder, p.rel_path)).or_insert(None);
                if let Some(d) = p.date_taken
                    && entry.as_ref().is_none_or(|cur| cur < &d)
                {
                    *entry = Some(d);
                }
            }
        }
        for raw_opt in per_photo.into_values() {
            if let Some(raw) = raw_opt {
                if let Some(m) = parse_date_month(&raw) {
                    counts[m] += 1;
                }
                if let Some(ymd) = normalize_date_ymd(&raw) {
                    photo_dates.insert(ymd);
                }
            }
        }
        for imp in obs.imported {
            if imp.species_cn == species
                || imp.latin_name == species
                || (!q_key.is_empty() && imp.species_key == q_key)
            {
                if let Some(ymd) = normalize_date_ymd(&imp.obs_date)
                    && photo_dates.contains(&ymd)
                {
                    continue;
                }
                if let Some(m) = parse_date_month(&imp.obs_date) {
                    counts[m] += 1;
                }
            }
        }
        Ok(counts)
    }

    /// 读取全库照片有效物种观测的轻量目击摘要（套用三层核验，驱动 Lifer 生涯新种快照）。
    pub fn all_photo_sighting_briefs(
        &self,
    ) -> Result<Vec<GlobalPhotoSightingBrief>, GlobalDbError> {
        let conn = self.conn.lock();
        let obs = crate::species_decisions::load_verified_observations(&conn)?;
        let mut out = Vec::with_capacity(obs.photos.len());
        for p in obs.photos {
            let date_ymd = p.date_taken.as_deref().and_then(normalize_date_ymd);
            out.push(GlobalPhotoSightingBrief {
                folder: p.folder,
                rel_path: p.rel_path,
                species_name: p.species_name,
                date_ymd,
            });
        }
        Ok(out)
    }

    /// 读取全库历史导入观鸟记录的有效轻量目击摘要（套用三层核验，参与 Lifer 判定）。
    pub fn all_imported_sighting_briefs(
        &self,
    ) -> Result<Vec<GlobalImportedSightingBrief>, GlobalDbError> {
        let conn = self.conn.lock();
        let obs = crate::species_decisions::load_verified_observations(&conn)?;
        let mut out = Vec::with_capacity(obs.imported.len());
        for imp in obs.imported {
            let obs_date_ymd = normalize_date_ymd(&imp.obs_date);
            out.push(GlobalImportedSightingBrief {
                species_cn: imp.species_cn,
                latin_name: imp.latin_name,
                obs_date_ymd,
            });
        }
        Ok(out)
    }

    /// 读取全库所有含有效 GPS 坐标的照片有效物种观测记录（套用三层核验，供足迹地图视图展示跨文件夹观测点）。
    pub fn all_geo_photo_records(&self) -> Result<Vec<GeoPhotoRecord>, GlobalDbError> {
        let conn = self.conn.lock();
        let obs = crate::species_decisions::load_verified_observations(&conn)?;
        let mut out = Vec::new();
        for p in obs.photos {
            if let (Some(lat), Some(lon)) = (p.gps_lat, p.gps_lon)
                && lat.is_finite()
                && lon.is_finite()
                && (-90.0..=90.0).contains(&lat)
                && (-180.0..=180.0).contains(&lon)
            {
                out.push(GeoPhotoRecord {
                    folder: p.folder,
                    rel_path: p.rel_path,
                    species_name: p.species_name,
                    date_taken: p.date_taken,
                    gps_lat: lat,
                    gps_lon: lon,
                    province: p.province,
                    location_name: p.location_name,
                });
            }
        }
        Ok(out)
    }

    /// 批量同步更新已有全局索引照片（`species_index` 与 `birdreport_photo_index`）的 GPS 坐标与地点名。
    ///
    /// 自动通过 [`canonical_photo_key`] 将 `(base_dir, rel_path)` 规范化为直接父目录键；
    /// 当 `coord` 为 `Some((lat, lon))` 时自动离线推导省级归属（若未显式提供），为 `None` 时清空该照片全局缓存坐标。
    pub fn update_photo_geo_batch(
        &self,
        base_dir: &Path,
        updates: &[(String, Option<(f64, f64)>, Option<String>)],
    ) -> Result<usize, GlobalDbError> {
        if updates.is_empty() {
            return Ok(0);
        }
        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;
        let mut affected = 0usize;
        {
            let mut upd_species = tx.prepare_cached(
                "UPDATE species_index
                 SET gps_lat = ?1, gps_lon = ?2, province = ?3, location_name = ?4
                 WHERE folder = ?5 AND rel_path = ?6",
            )?;
            let mut upd_br_idx = tx.prepare_cached(
                "UPDATE birdreport_photo_index
                 SET gps_lat = ?1, gps_lon = ?2
                 WHERE folder = ?3 AND rel_path = ?4",
            )?;
            for (rel, coord, loc_name) in updates {
                let (canon_folder, canon_rel) = canonical_photo_key(base_dir, rel);
                let valid = coord.filter(|&(la, lo)| {
                    la.is_finite()
                        && lo.is_finite()
                        && (-90.0..=90.0).contains(&la)
                        && (-180.0..=180.0).contains(&lo)
                });
                let lat = valid.map(|(la, _)| la);
                let lon = valid.map(|(_, lo)| lo);
                let province = valid.and_then(|(la, lo)| {
                    crate::geo::offline_province_for_coord(la, lo).map(|p| p.name.to_string())
                });
                let clean_loc = loc_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let n1 = upd_species.execute(rusqlite::params![
                    lat,
                    lon,
                    province,
                    clean_loc,
                    canon_folder,
                    canon_rel,
                ])?;
                let n2 = upd_br_idx.execute(rusqlite::params![lat, lon, canon_folder, canon_rel])?;
                if n1 > 0 || n2 > 0 {
                    affected += 1;
                }
            }
        }
        tx.commit()?;
        Ok(affected)
    }

    // ========================================================================
    // 中国观鸟记录中心（birdreport_records / birdreport_photo_links / birdreport_photo_index）
    // ========================================================================

    /// 按确定性 `record_uid` 差量同步观鸟记录中心全量记录，完整保留既有照片绑定；
    /// 当 `merge_to_imported_sightings` 为 true 时，同步刷新 `imported_sightings` 中的 `birdreport_sync` 来源行。
    pub fn sync_birdreport_records(
        &self,
        records: &[BirdReportStoredRecord],
        merge_to_imported_sightings: bool,
    ) -> Result<BirdReportSyncDiff, GlobalDbError> {
        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;

        let existing_uids: HashSet<String> = {
            let mut stmt = tx.prepare("SELECT record_uid FROM birdreport_records")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            rows.filter_map(|r| r.ok()).collect()
        };

        let mut incoming_uids = HashSet::with_capacity(records.len());
        let mut diff = BirdReportSyncDiff {
            total_records: records.len(),
            ..Default::default()
        };

        {
            let mut upsert = tx.prepare_cached(
                "INSERT OR REPLACE INTO birdreport_records
                 (record_uid, report_key, activity_id, serial_id, taxon_id, raw_taxon_name,
                  species_cn, latin_name, en_name, start_time, end_time, obs_date,
                  province, city, district, point_name, taxon_count, outside_type, synced_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            )?;
            for r in records {
                if !incoming_uids.insert(r.record_uid.clone()) {
                    continue;
                }
                if existing_uids.contains(&r.record_uid) {
                    diff.updated += 1;
                } else {
                    diff.inserted += 1;
                }
                upsert.execute(rusqlite::params![
                    r.record_uid,
                    r.report_key,
                    r.activity_id,
                    r.serial_id,
                    r.taxon_id,
                    r.raw_taxon_name,
                    r.species_cn,
                    r.latin_name,
                    r.en_name,
                    r.start_time,
                    r.end_time,
                    r.obs_date,
                    r.province,
                    r.city,
                    r.district,
                    r.point_name,
                    r.taxon_count.max(1) as i64,
                    r.outside_type,
                    r.synced_at,
                ])?;
            }
        }

        for old_uid in &existing_uids {
            if !incoming_uids.contains(old_uid) {
                diff.removed += tx.execute(
                    "DELETE FROM birdreport_records WHERE record_uid = ?1",
                    rusqlite::params![old_uid],
                )?;
            }
        }

        // 总是先清理旧的 birdreport_sync 行，避免关闭合并开关时残留旧快照
        tx.execute(
            "DELETE FROM imported_sightings WHERE source = 'birdreport_sync'",
            [],
        )?;

        if merge_to_imported_sightings && !records.is_empty() {
            let mut existing_manual_keys: HashSet<(String, String, String)> = HashSet::new();
            {
                let mut stmt = tx.prepare(
                    "SELECT species_cn, obs_date, location_name FROM imported_sightings",
                )?;
                let rows = stmt.query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })?;
                for row in rows {
                    let (sp, dt, loc) = row?;
                    existing_manual_keys.insert((
                        sp.trim().to_lowercase(),
                        dt.trim().to_string(),
                        loc.trim().to_lowercase(),
                    ));
                }
            }

            let mut ins = tx.prepare_cached(
                "INSERT OR IGNORE INTO imported_sightings
                 (source, dedup_key, species_cn, latin_name, en_name, obs_date, count,
                  province, location_name, lat, lon, submission_id, note, imported_at)
                 VALUES ('birdreport_sync', ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            )?;

            for r in records {
                if r.obs_date.trim().is_empty() || r.species_cn.trim().is_empty() {
                    continue;
                }
                let loc = if !r.point_name.trim().is_empty() {
                    r.point_name.trim().to_string()
                } else {
                    [r.city.trim(), r.district.trim()]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                let dedup_tuple = (
                    r.species_cn.trim().to_lowercase(),
                    r.obs_date.trim().to_string(),
                    loc.to_lowercase(),
                );
                if existing_manual_keys.contains(&dedup_tuple) {
                    continue;
                }
                let prov_norm = crate::geo::province_by_name_or_code(&r.province)
                    .map(|p| (p.name.to_string(), Some(p.centroid.0), Some(p.centroid.1)))
                    .unwrap_or_else(|| (r.province.trim().to_string(), None, None));
                let sub_id = r
                    .activity_id
                    .map(|id| id.to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| r.serial_id.clone());
                let changed = ins.execute(rusqlite::params![
                    format!("birdreport_sync|{}", r.record_uid),
                    r.species_cn,
                    r.latin_name,
                    r.en_name,
                    r.obs_date,
                    r.taxon_count.max(1) as i64,
                    prov_norm.0,
                    loc,
                    prov_norm.1,
                    prov_norm.2,
                    sub_id,
                    if r.outside_type > 0 { "外来种" } else { "" },
                    r.synced_at,
                ])?;
                if changed > 0 {
                    diff.merged_to_atlas += 1;
                }
            }
        }

        tx.commit()?;
        Ok(diff)
    }

    /// 列出全部观鸟报告摘要（按开始时间 / 观测日期倒序）。
    pub fn list_birdreport_reports(&self) -> Result<Vec<BirdReportReportSummary>, GlobalDbError> {
        let conn = self.conn.lock();

        // 预先统计每份报告的活跃照片绑定（区分大记录直绑 vs 细记录绑定，并算总去重数）
        let mut direct_photos: HashMap<String, HashSet<(String, String)>> = HashMap::new();
        let mut species_photos: HashMap<String, HashSet<(String, String)>> = HashMap::new();
        let mut all_photos: HashMap<String, HashSet<(String, String)>> = HashMap::new();
        {
            let mut lstmt = conn.prepare_cached(
                "SELECT target_kind, report_key, folder, rel_path
                 FROM birdreport_photo_links
                 WHERE status = 'active'",
            )?;
            let lrows = lstmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?;
            for row in lrows {
                let (kind, rkey, folder, rel) = row?;
                let photo = (folder, rel);
                all_photos
                    .entry(rkey.clone())
                    .or_default()
                    .insert(photo.clone());
                if kind == "report" {
                    direct_photos.entry(rkey).or_default().insert(photo);
                } else {
                    species_photos.entry(rkey).or_default().insert(photo);
                }
            }
        }

        let mut stmt = conn.prepare_cached(
            "SELECT report_key,
                    MAX(activity_id)               AS activity_id,
                    MIN(NULLIF(start_time, ''))    AS start_time,
                    MAX(NULLIF(end_time, ''))      AS end_time,
                    MAX(obs_date)                  AS obs_date,
                    MAX(province)                  AS province,
                    MAX(city)                      AS city,
                    MAX(district)                  AS district,
                    MAX(point_name)                AS point_name,
                    COUNT(DISTINCT species_cn)     AS species_count,
                    COUNT(*)                       AS record_count,
                    COALESCE(SUM(taxon_count), 0)  AS total_individuals
             FROM birdreport_records
             GROUP BY report_key
             ORDER BY COALESCE(MIN(NULLIF(start_time, '')), MAX(obs_date)) DESC, report_key DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            let report_key: String = row.get(0)?;
            Ok(BirdReportReportSummary {
                report_key,
                activity_id: row.get(1)?,
                start_time: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                end_time: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                obs_date: row.get(4)?,
                province: row.get(5)?,
                city: row.get(6)?,
                district: row.get(7)?,
                point_name: row.get(8)?,
                species_count: row.get::<_, i64>(9)?.max(0) as usize,
                record_count: row.get::<_, i64>(10)?.max(0) as usize,
                total_individuals: row.get::<_, i64>(11)?.max(0) as u32,
                direct_photo_count: 0,
                species_photo_count: 0,
                total_bound_photos: 0,
            })
        })?;

        let mut out = Vec::new();
        for row in rows {
            let mut item = row?;
            item.direct_photo_count = direct_photos.get(&item.report_key).map_or(0, HashSet::len);
            item.species_photo_count = species_photos.get(&item.report_key).map_or(0, HashSet::len);
            item.total_bound_photos = all_photos.get(&item.report_key).map_or(0, HashSet::len);
            out.push(item);
        }
        Ok(out)
    }

    /// 查询某份报告（`report_key`）下的全部鸟种细记录明细。
    pub fn records_of_birdreport(
        &self,
        report_key: &str,
    ) -> Result<Vec<BirdReportStoredRecord>, GlobalDbError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT record_uid, report_key, activity_id, serial_id, taxon_id, raw_taxon_name,
                    species_cn, latin_name, en_name, start_time, end_time, obs_date,
                    province, city, district, point_name, taxon_count, outside_type, synced_at
             FROM birdreport_records
             WHERE report_key = ?1
             ORDER BY start_time ASC, species_cn ASC, record_uid ASC",
        )?;
        let rows = stmt.query_map(rusqlite::params![report_key], map_birdreport_record)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// 列出全部同步记录（用于全量智能匹配或导出）。
    pub fn all_birdreport_records(&self) -> Result<Vec<BirdReportStoredRecord>, GlobalDbError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT record_uid, report_key, activity_id, serial_id, taxon_id, raw_taxon_name,
                    species_cn, latin_name, en_name, start_time, end_time, obs_date,
                    province, city, district, point_name, taxon_count, outside_type, synced_at
             FROM birdreport_records
             ORDER BY obs_date DESC, start_time DESC",
        )?;
        let rows = stmt.query_map([], map_birdreport_record)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// 统计当前本地已缓存的观鸟记录中心记录总数与报告数。
    pub fn birdreport_record_counts(&self) -> Result<(usize, usize), GlobalDbError> {
        let conn = self.conn.lock();
        let (reports, records): (i64, i64) = conn.query_row(
            "SELECT COUNT(DISTINCT report_key), COUNT(*) FROM birdreport_records",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok((reports.max(0) as usize, records.max(0) as usize))
    }

    /// 查询某份报告下全部活跃绑定记录（含大记录直绑与细记录绑定）。
    pub fn links_for_report(
        &self,
        report_key: &str,
    ) -> Result<Vec<BirdReportPhotoLink>, GlobalDbError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT id, target_kind, report_key, record_uid, folder, rel_path,
                    bind_source, match_reason, status, created_at, updated_at
             FROM birdreport_photo_links
             WHERE report_key = ?1 AND status = 'active'
             ORDER BY target_kind ASC, updated_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(rusqlite::params![report_key], map_birdreport_link)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// 查询某份报告下被人工解绑标为 `rejected` 墓碑的键集合：`(target_kind, record_uid, folder, rel_path)`。
    pub fn rejected_link_keys_for_report(
        &self,
        report_key: &str,
    ) -> Result<HashSet<(String, String, String, String)>, GlobalDbError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT target_kind, record_uid, folder, rel_path
             FROM birdreport_photo_links
             WHERE report_key = ?1 AND status = 'rejected'",
        )?;
        let rows = stmt.query_map(rusqlite::params![report_key], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        let mut out = HashSet::new();
        for row in rows {
            out.insert(row?);
        }
        Ok(out)
    }

    /// 统计单个文件夹内每张照片关联的活跃观鸟记录数：`rel_path -> (大记录直绑数, 细记录数)`。
    pub fn bound_counts_in_folder(
        &self,
        folder: &str,
    ) -> Result<HashMap<String, (usize, usize)>, GlobalDbError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT rel_path,
                    SUM(CASE WHEN target_kind = 'report' THEN 1 ELSE 0 END),
                    SUM(CASE WHEN target_kind = 'record' THEN 1 ELSE 0 END)
             FROM birdreport_photo_links
             WHERE folder = ?1 AND status = 'active'
             GROUP BY rel_path",
        )?;
        let rows = stmt.query_map(rusqlite::params![folder], |row| {
            let rel: String = row.get(0)?;
            let rep: i64 = row.get(1)?;
            let rec: i64 = row.get(2)?;
            Ok((rel, (rep.max(0) as usize, rec.max(0) as usize)))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (rel, counts) = row?;
            out.insert(rel, counts);
        }
        Ok(out)
    }

    /// 查询单张照片关联的全部活跃观鸟记录绑定（含大记录与多条细记录）。
    pub fn links_for_photo(
        &self,
        folder: &str,
        rel_path: &str,
    ) -> Result<Vec<PhotoBirdReportBinding>, GlobalDbError> {
        let conn = self.conn.lock();
        let norm_rel = rel_path.replace('\\', "/");
        let mut stmt = conn.prepare_cached(
            "SELECT l.target_kind, l.report_key, l.record_uid,
                    COALESCE(r.activity_id, rep.activity_id),
                    r.species_cn, r.latin_name,
                    COALESCE(NULLIF(r.start_time, ''), rep.start_time, ''),
                    COALESCE(NULLIF(r.end_time, ''), rep.end_time, ''),
                    COALESCE(NULLIF(r.obs_date, ''), rep.obs_date, ''),
                    COALESCE(NULLIF(r.province, ''), rep.province, ''),
                    COALESCE(NULLIF(r.city, ''), rep.city, ''),
                    COALESCE(NULLIF(r.point_name, ''), rep.point_name, ''),
                    l.bind_source, l.match_reason
             FROM birdreport_photo_links l
             LEFT JOIN birdreport_records r
                    ON l.target_kind = 'record' AND r.record_uid = l.record_uid
             LEFT JOIN (
                 SELECT report_key,
                        MAX(activity_id)            AS activity_id,
                        MIN(NULLIF(start_time, '')) AS start_time,
                        MAX(NULLIF(end_time, ''))   AS end_time,
                        MAX(obs_date)               AS obs_date,
                        MAX(province)               AS province,
                        MAX(city)                   AS city,
                        MAX(point_name)             AS point_name
                 FROM birdreport_records
                 GROUP BY report_key
             ) rep ON rep.report_key = l.report_key
             WHERE l.folder = ?1 AND l.rel_path = ?2 AND l.status = 'active'
             ORDER BY COALESCE(NULLIF(r.obs_date, ''), rep.obs_date, '') DESC,
                      l.target_kind DESC, l.id DESC",
        )?;
        let rows = stmt.query_map(rusqlite::params![folder, norm_rel], |row| {
            Ok(PhotoBirdReportBinding {
                target_kind: row.get(0)?,
                report_key: row.get(1)?,
                record_uid: row.get(2)?,
                activity_id: row.get(3)?,
                species_cn: row.get(4)?,
                latin_name: row.get(5)?,
                start_time: row.get::<_, Option<String>>(6)?.unwrap_or_default(),
                end_time: row.get::<_, Option<String>>(7)?.unwrap_or_default(),
                obs_date: row.get::<_, Option<String>>(8)?.unwrap_or_default(),
                province: row.get::<_, Option<String>>(9)?.unwrap_or_default(),
                city: row.get::<_, Option<String>>(10)?.unwrap_or_default(),
                point_name: row.get::<_, Option<String>>(11)?.unwrap_or_default(),
                bind_source: row.get(12)?,
                match_reason: row.get(13)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// 新增或复活一条照片绑定：
    /// - `bind_source == "manual"` 时，即使曾存在 `'rejected'` 墓碑也直接复活为 `'active'`；
    /// - `bind_source == "auto"` 时，若已存在 `'rejected'` 墓碑则跳过，防止误配复燃。
    /// 返回是否实际写入/激活了绑定。
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_birdreport_link(
        &self,
        target_kind: &str,
        report_key: &str,
        record_uid: &str,
        folder: &str,
        rel_path: &str,
        bind_source: &str,
        match_reason: &str,
        now_rfc3339: &str,
    ) -> Result<bool, GlobalDbError> {
        let norm_rel = rel_path.replace('\\', "/");
        let rec_uid = if target_kind == "report" {
            ""
        } else {
            record_uid
        };
        let conn = self.conn.lock();
        let existing_status: Option<String> = conn
            .query_row(
                "SELECT status FROM birdreport_photo_links
                 WHERE target_kind = ?1 AND report_key = ?2 AND record_uid = ?3
                   AND folder = ?4 AND rel_path = ?5",
                rusqlite::params![target_kind, report_key, rec_uid, folder, norm_rel],
                |row| row.get(0),
            )
            .ok();

        if bind_source == "auto" && existing_status.as_deref() == Some("rejected") {
            return Ok(false);
        }

        conn.execute(
            "INSERT INTO birdreport_photo_links
             (target_kind, report_key, record_uid, folder, rel_path, bind_source, match_reason, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'active', ?8, ?8)
             ON CONFLICT(target_kind, report_key, record_uid, folder, rel_path)
             DO UPDATE SET
                 bind_source  = excluded.bind_source,
                 match_reason = CASE
                     WHEN excluded.match_reason != '' THEN excluded.match_reason
                     ELSE birdreport_photo_links.match_reason
                 END,
                 status     = 'active',
                 updated_at = excluded.updated_at",
            rusqlite::params![
                target_kind,
                report_key,
                rec_uid,
                folder,
                norm_rel,
                bind_source,
                match_reason,
                now_rfc3339,
            ],
        )?;
        Ok(true)
    }

    /// 解绑照片关联：若原绑定为 `'auto'`（或调用方显式要求留墓碑），标记 `status = 'rejected'`
    /// 防止后续自动匹配重新绑回；手动绑定且不留墓碑时直接删除行。
    pub fn unbind_birdreport_link(
        &self,
        target_kind: &str,
        report_key: &str,
        record_uid: &str,
        folder: &str,
        rel_path: &str,
        now_rfc3339: &str,
    ) -> Result<bool, GlobalDbError> {
        let norm_rel = rel_path.replace('\\', "/");
        let rec_uid = if target_kind == "report" {
            ""
        } else {
            record_uid
        };
        let conn = self.conn.lock();
        let bind_source: Option<String> = conn
            .query_row(
                "SELECT bind_source FROM birdreport_photo_links
                 WHERE target_kind = ?1 AND report_key = ?2 AND record_uid = ?3
                   AND folder = ?4 AND rel_path = ?5 AND status = 'active'",
                rusqlite::params![target_kind, report_key, rec_uid, folder, norm_rel],
                |row| row.get(0),
            )
            .ok();
        let Some(src) = bind_source else {
            return Ok(false);
        };
        if src == "auto" {
            conn.execute(
                "UPDATE birdreport_photo_links
                 SET status = 'rejected', updated_at = ?6
                 WHERE target_kind = ?1 AND report_key = ?2 AND record_uid = ?3
                   AND folder = ?4 AND rel_path = ?5",
                rusqlite::params![
                    target_kind,
                    report_key,
                    rec_uid,
                    folder,
                    norm_rel,
                    now_rfc3339
                ],
            )?;
        } else {
            conn.execute(
                "DELETE FROM birdreport_photo_links
                 WHERE target_kind = ?1 AND report_key = ?2 AND record_uid = ?3
                   AND folder = ?4 AND rel_path = ?5",
                rusqlite::params![target_kind, report_key, rec_uid, folder, norm_rel],
            )?;
        }
        Ok(true)
    }

    /// 照片重命名或跨目录移动后同步更新 `birdreport_photo_links`、`birdreport_photo_index` 与 `photo_reassign` 的路径键。
    pub fn sync_birdreport_links_rename(
        &self,
        old_folder: &str,
        old_rel: &str,
        new_folder: &str,
        new_rel: &str,
    ) -> Result<usize, GlobalDbError> {
        let old_r = old_rel.replace('\\', "/");
        let new_r = new_rel.replace('\\', "/");
        if old_folder == new_folder && old_r == new_r {
            return Ok(0);
        }
        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;
        let moved = tx.execute(
            "UPDATE OR IGNORE birdreport_photo_links
             SET folder = ?3, rel_path = ?4
             WHERE folder = ?1 AND rel_path = ?2",
            rusqlite::params![old_folder, old_r, new_folder, new_r],
        )?;
        // 若目标路径已存在冲突绑定，清理旧路径残留行
        tx.execute(
            "DELETE FROM birdreport_photo_links WHERE folder = ?1 AND rel_path = ?2",
            rusqlite::params![old_folder, old_r],
        )?;
        tx.execute(
            "UPDATE OR REPLACE birdreport_photo_index
             SET folder = ?3, rel_path = ?4
             WHERE folder = ?1 AND rel_path = ?2",
            rusqlite::params![old_folder, old_r, new_folder, new_r],
        )?;
        tx.execute(
            "UPDATE OR REPLACE photo_reassign
             SET folder = ?3, rel_path = ?4
             WHERE folder = ?1 AND rel_path = ?2",
            rusqlite::params![old_folder, old_r, new_folder, new_r],
        )?;
        tx.commit()?;
        Ok(moved)
    }

    /// 照片重命名或跨目录移动后，单事务同步迁移 `GlobalDb` 全部关联表（`species_index`、`photo_reassign`、`birdreport_photo_links`、`birdreport_photo_index`）。
    pub fn sync_photo_rename(
        &self,
        old_folder: &str,
        old_rel: &str,
        new_folder: &str,
        new_rel: &str,
    ) -> Result<usize, GlobalDbError> {
        let old_r = old_rel.replace('\\', "/");
        let new_r = new_rel.replace('\\', "/");
        if old_folder == new_folder && old_r == new_r {
            return Ok(0);
        }
        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;
        let mut moved = 0usize;
        moved += tx.execute(
            "UPDATE OR REPLACE species_index
             SET folder = ?3, rel_path = ?4
             WHERE folder = ?1 AND rel_path = ?2",
            rusqlite::params![old_folder, old_r, new_folder, new_r],
        )?;
        moved += tx.execute(
            "UPDATE OR REPLACE photo_reassign
             SET folder = ?3, rel_path = ?4
             WHERE folder = ?1 AND rel_path = ?2",
            rusqlite::params![old_folder, old_r, new_folder, new_r],
        )?;
        moved += tx.execute(
            "UPDATE OR IGNORE birdreport_photo_links
             SET folder = ?3, rel_path = ?4
             WHERE folder = ?1 AND rel_path = ?2",
            rusqlite::params![old_folder, old_r, new_folder, new_r],
        )?;
        tx.execute(
            "DELETE FROM birdreport_photo_links WHERE folder = ?1 AND rel_path = ?2",
            rusqlite::params![old_folder, old_r],
        )?;
        tx.execute(
            "UPDATE OR REPLACE birdreport_photo_index
             SET folder = ?3, rel_path = ?4
             WHERE folder = ?1 AND rel_path = ?2",
            rusqlite::params![old_folder, old_r, new_folder, new_r],
        )?;
        tx.commit()?;
        Ok(moved)
    }

    /// 照片复制后，在 `GlobalDb` 中将源照片的 `species_index`、`photo_reassign` 与 `birdreport_photo_index` 复制一份给目标副本。
    pub fn sync_photo_copy(
        &self,
        src_folder: &str,
        src_rel: &str,
        dst_folder: &str,
        dst_rel: &str,
    ) -> Result<usize, GlobalDbError> {
        let src_r = src_rel.replace('\\', "/");
        let dst_r = dst_rel.replace('\\', "/");
        if src_folder == dst_folder && src_r == dst_r {
            return Ok(0);
        }
        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;
        let mut copied = 0usize;
        copied += tx.execute(
            "INSERT OR REPLACE INTO species_index
                 (folder, rel_path, subject_index, species_name, confidence, status, date_taken, updated_at,
                  subject_sharpness, head_sharpness, aesthetic_score, quality_score, is_in_flight,
                  gps_lat, gps_lon, province, location_name)
             SELECT ?3, ?4, subject_index, species_name, confidence, status, date_taken, updated_at,
                    subject_sharpness, head_sharpness, aesthetic_score, quality_score, is_in_flight,
                    gps_lat, gps_lon, province, location_name
             FROM species_index
             WHERE folder = ?1 AND rel_path = ?2",
            rusqlite::params![src_folder, src_r, dst_folder, dst_r],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO photo_reassign
                 (folder, rel_path, subject_index, orig_species_key, target_species_key, target_display, updated_at)
             SELECT ?3, ?4, subject_index, orig_species_key, target_species_key, target_display, updated_at
             FROM photo_reassign
             WHERE folder = ?1 AND rel_path = ?2",
            rusqlite::params![src_folder, src_r, dst_folder, dst_r],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO birdreport_photo_index
                 (folder, rel_path, date_taken, date_ymd, gps_lat, gps_lon, file_size, mtime_secs, indexed_at)
             SELECT ?3, ?4, date_taken, date_ymd, gps_lat, gps_lon, file_size, mtime_secs, indexed_at
             FROM birdreport_photo_index
             WHERE folder = ?1 AND rel_path = ?2",
            rusqlite::params![src_folder, src_r, dst_folder, dst_r],
        )?;
        tx.commit()?;
        Ok(copied)
    }

    /// 照片移入回收站/删除后，单事务清理 `GlobalDb` 全部关联表（`species_index`、`photo_reassign`、`birdreport_photo_links`、`birdreport_photo_index`）。
    pub fn sync_photo_delete(&self, entries: &[(String, String)]) -> Result<usize, GlobalDbError> {
        if entries.is_empty() {
            return Ok(0);
        }
        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;
        let mut deleted = 0usize;
        {
            let mut del_sp =
                tx.prepare_cached("DELETE FROM species_index WHERE folder = ?1 AND rel_path = ?2")?;
            let mut del_re = tx
                .prepare_cached("DELETE FROM photo_reassign WHERE folder = ?1 AND rel_path = ?2")?;
            let mut del_link = tx.prepare_cached(
                "DELETE FROM birdreport_photo_links WHERE folder = ?1 AND rel_path = ?2",
            )?;
            let mut del_idx = tx.prepare_cached(
                "DELETE FROM birdreport_photo_index WHERE folder = ?1 AND rel_path = ?2",
            )?;
            for (folder, rel) in entries {
                let norm = rel.replace('\\', "/");
                deleted += del_sp.execute(rusqlite::params![folder, norm])?;
                let _ = del_re.execute(rusqlite::params![folder, norm])?;
                let _ = del_link.execute(rusqlite::params![folder, norm])?;
                let _ = del_idx.execute(rusqlite::params![folder, norm])?;
            }
        }
        tx.commit()?;
        Ok(deleted)
    }

    /// 导出单张照片 `(folder, rel_path)` 在 `GlobalDb` 中的完整关联快照（供回收站删除前墓碑备份）。
    pub fn export_photo_snapshot(
        &self,
        folder: &str,
        rel_path: &str,
    ) -> Result<GlobalPhotoSnapshot, GlobalDbError> {
        let norm = rel_path.replace('\\', "/");
        let conn = self.conn.lock();
        let mut species_rows = Vec::new();
        {
            let mut stmt = conn.prepare_cached(
                "SELECT folder, rel_path, subject_index, species_name, confidence, status, date_taken, updated_at,
                        subject_sharpness, head_sharpness, aesthetic_score, quality_score, is_in_flight,
                        gps_lat, gps_lon, province, location_name
                 FROM species_index
                 WHERE folder = ?1 AND rel_path = ?2
                 ORDER BY subject_index ASC",
            )?;
            let rows = stmt.query_map(rusqlite::params![folder, norm], |row| {
                Ok(SpeciesRow {
                    folder: row.get(0)?,
                    rel_path: row.get(1)?,
                    subject_index: row.get(2)?,
                    species_name: row.get(3)?,
                    confidence: row.get(4)?,
                    status: row.get(5)?,
                    date_taken: row.get(6)?,
                    updated_at: row.get(7)?,
                    subject_sharpness: row.get(8)?,
                    head_sharpness: row.get(9)?,
                    aesthetic_score: row.get(10)?,
                    quality_score: row.get(11)?,
                    is_in_flight: row.get::<_, Option<i64>>(12)?.map(|v| v != 0),
                    gps_lat: row.get(13)?,
                    gps_lon: row.get(14)?,
                    province: row.get(15)?,
                    location_name: row.get(16)?,
                })
            })?;
            for r in rows {
                species_rows.push(r?);
            }
        }

        let mut photo_reassigns = Vec::new();
        {
            let mut stmt = conn.prepare_cached(
                "SELECT folder, rel_path, subject_index, orig_species_key, target_species_key, target_display, updated_at
                 FROM photo_reassign
                 WHERE folder = ?1 AND rel_path = ?2
                 ORDER BY subject_index ASC",
            )?;
            let rows = stmt.query_map(rusqlite::params![folder, norm], |row| {
                Ok(PhotoReassignEntry {
                    folder: row.get(0)?,
                    rel_path: row.get(1)?,
                    subject_index: row.get(2)?,
                    orig_species_key: row.get(3)?,
                    target_species_key: row.get(4)?,
                    target_display: row.get(5)?,
                    updated_at: row.get(6)?,
                })
            })?;
            for r in rows {
                photo_reassigns.push(r?);
            }
        }

        let mut birdreport_links = Vec::new();
        {
            let mut stmt = conn.prepare_cached(
                "SELECT id, target_kind, report_key, record_uid, folder, rel_path,
                        bind_source, match_reason, status, created_at, updated_at
                 FROM birdreport_photo_links
                 WHERE folder = ?1 AND rel_path = ?2
                 ORDER BY id ASC",
            )?;
            let rows = stmt.query_map(rusqlite::params![folder, norm], |row| {
                Ok(BirdReportPhotoLink {
                    id: row.get(0)?,
                    target_kind: row.get(1)?,
                    report_key: row.get(2)?,
                    record_uid: row.get(3)?,
                    folder: row.get(4)?,
                    rel_path: row.get(5)?,
                    bind_source: row.get(6)?,
                    match_reason: row.get(7)?,
                    status: row.get(8)?,
                    created_at: row.get(9)?,
                    updated_at: row.get(10)?,
                })
            })?;
            for r in rows {
                birdreport_links.push(r?);
            }
        }

        let birdreport_index = match conn.query_row(
            "SELECT folder, rel_path, date_taken, date_ymd, gps_lat, gps_lon, file_size, mtime_secs, indexed_at
             FROM birdreport_photo_index
             WHERE folder = ?1 AND rel_path = ?2",
            rusqlite::params![folder, norm],
            |row| {
                Ok(PhotoIndexEntry {
                    folder: row.get(0)?,
                    rel_path: row.get(1)?,
                    date_taken: row.get(2)?,
                    date_ymd: row.get(3)?,
                    gps_lat: row.get(4)?,
                    gps_lon: row.get(5)?,
                    file_size: row.get::<_, i64>(6)?.max(0) as u64,
                    mtime_secs: row.get(7)?,
                    indexed_at: row.get(8)?,
                })
            },
        ) {
            Ok(idx) => Some(idx),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(e) => return Err(e.into()),
        };

        Ok(GlobalPhotoSnapshot {
            species_rows,
            photo_reassigns,
            birdreport_links,
            birdreport_index,
        })
    }

    /// 将 `GlobalPhotoSnapshot` 恢复写回 `(folder, rel_path)`（单事务 `BEGIN IMMEDIATE`）。
    pub fn restore_photo_snapshot(
        &self,
        folder: &str,
        rel_path: &str,
        snap: &GlobalPhotoSnapshot,
    ) -> Result<(), GlobalDbError> {
        if snap.is_empty() {
            return Ok(());
        }
        let norm = rel_path.replace('\\', "/");
        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;

        if !snap.species_rows.is_empty() {
            let rewritten: Vec<SpeciesRow> = snap
                .species_rows
                .iter()
                .map(|r| {
                    let mut c = r.clone();
                    c.folder = folder.to_owned();
                    c.rel_path = norm.clone();
                    c
                })
                .collect();
            Self::insert_rows(&tx, &rewritten)?;
        }

        if !snap.photo_reassigns.is_empty() {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO photo_reassign
                 (folder, rel_path, subject_index, orig_species_key, target_species_key, target_display, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for re in &snap.photo_reassigns {
                stmt.execute(rusqlite::params![
                    folder,
                    norm,
                    re.subject_index,
                    re.orig_species_key,
                    re.target_species_key,
                    re.target_display,
                    re.updated_at,
                ])?;
            }
        }

        if !snap.birdreport_links.is_empty() {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO birdreport_photo_links
                 (target_kind, report_key, record_uid, folder, rel_path, bind_source, match_reason, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for lk in &snap.birdreport_links {
                stmt.execute(rusqlite::params![
                    lk.target_kind,
                    lk.report_key,
                    lk.record_uid,
                    folder,
                    norm,
                    lk.bind_source,
                    lk.match_reason,
                    lk.status,
                    lk.created_at,
                    lk.updated_at,
                ])?;
            }
        }

        if let Some(idx) = snap.birdreport_index.as_ref() {
            tx.execute(
                "INSERT OR REPLACE INTO birdreport_photo_index
                 (folder, rel_path, date_taken, date_ymd, gps_lat, gps_lon, file_size, mtime_secs, indexed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                rusqlite::params![
                    folder,
                    norm,
                    idx.date_taken,
                    idx.date_ymd,
                    idx.gps_lat,
                    idx.gps_lon,
                    idx.file_size as i64,
                    idx.mtime_secs,
                    idx.indexed_at,
                ],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    /// 照片删除后清理 `birdreport_photo_links` 与 `birdreport_photo_index` 中对应路径行。
    pub fn sync_birdreport_links_delete(
        &self,
        entries: &[(String, String)],
    ) -> Result<usize, GlobalDbError> {
        if entries.is_empty() {
            return Ok(0);
        }
        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;
        let mut deleted = 0usize;
        {
            let mut del_link = tx.prepare_cached(
                "DELETE FROM birdreport_photo_links WHERE folder = ?1 AND rel_path = ?2",
            )?;
            let mut del_idx = tx.prepare_cached(
                "DELETE FROM birdreport_photo_index WHERE folder = ?1 AND rel_path = ?2",
            )?;
            for (folder, rel) in entries {
                let norm_rel = rel.replace('\\', "/");
                deleted += del_link.execute(rusqlite::params![folder, norm_rel])?;
                let _ = del_idx.execute(rusqlite::params![folder, norm_rel])?;
            }
        }
        tx.commit()?;
        Ok(deleted)
    }

    /// 批量写入/更新本地照片库 EXIF 扫描索引。
    pub fn upsert_birdreport_photo_index_batch(
        &self,
        entries: &[PhotoIndexEntry],
    ) -> Result<usize, GlobalDbError> {
        if entries.is_empty() {
            return Ok(0);
        }
        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;
        let mut count = 0usize;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO birdreport_photo_index
                 (folder, rel_path, date_taken, date_ymd, gps_lat, gps_lon, file_size, mtime_secs, indexed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?;
            for e in entries {
                let norm_rel = e.rel_path.replace('\\', "/");
                count += stmt.execute(rusqlite::params![
                    e.folder,
                    norm_rel,
                    e.date_taken,
                    e.date_ymd,
                    e.gps_lat,
                    e.gps_lon,
                    e.file_size as i64,
                    e.mtime_secs,
                    e.indexed_at,
                ])?;
            }
        }
        tx.commit()?;
        Ok(count)
    }

    /// 加载现有 `birdreport_photo_index` 文件指纹映射 `(folder, rel_path) -> (file_size, mtime_secs)`，用于增量跳过未变文件。
    pub fn load_photo_index_meta_map(
        &self,
    ) -> Result<HashMap<(String, String), (u64, i64)>, GlobalDbError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT folder, rel_path, file_size, mtime_secs FROM birdreport_photo_index",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?.max(0) as u64,
                row.get::<_, i64>(3)?,
            ))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (folder, rel, sz, mt) = row?;
            out.insert((folder, rel), (sz, mt));
        }
        Ok(out)
    }

    /// 查询本地照片库 EXIF 索引总数。
    pub fn birdreport_photo_index_count(&self) -> Result<usize, GlobalDbError> {
        let conn = self.conn.lock();
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM birdreport_photo_index", [], |row| {
            row.get(0)
        })?;
        Ok(n.max(0) as usize)
    }

    /// 按日期范围（可选 `min_ymd`..=`max_ymd`）查询照片库 EXIF 索引，全空时返回全量索引。
    pub fn query_photo_index_by_date_range(
        &self,
        min_ymd: Option<&str>,
        max_ymd: Option<&str>,
    ) -> Result<Vec<PhotoIndexEntry>, GlobalDbError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT folder, rel_path, date_taken, date_ymd, gps_lat, gps_lon, file_size, mtime_secs, indexed_at
             FROM birdreport_photo_index
             WHERE (?1 IS NULL OR date_ymd >= ?1)
               AND (?2 IS NULL OR date_ymd <= ?2)
             ORDER BY date_taken DESC, folder ASC, rel_path ASC",
        )?;
        let rows = stmt.query_map(rusqlite::params![min_ymd, max_ymd], |row| {
            Ok(PhotoIndexEntry {
                folder: row.get(0)?,
                rel_path: row.get(1)?,
                date_taken: row.get(2)?,
                date_ymd: row.get(3)?,
                gps_lat: row.get(4)?,
                gps_lon: row.get(5)?,
                file_size: row.get::<_, i64>(6)?.max(0) as u64,
                mtime_secs: row.get(7)?,
                indexed_at: row.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// 清理指定扫描根目录下已在磁盘消失的照片索引行（若根目录当前不可达且属离线外接盘则跳过）。
    pub fn prune_photo_index_under_root(
        &self,
        root: &Path,
        alive_keys: &HashSet<(String, String)>,
    ) -> Result<usize, GlobalDbError> {
        if !root.is_dir() {
            return Ok(0);
        }
        let normalize_folder_cmp = |raw: &str| -> String {
            let mut s = raw.replace('\\', "/");
            if let Some(rest) = s
                .strip_prefix("//?/UNC/")
                .or_else(|| s.strip_prefix("//?/unc/"))
            {
                s = format!("//{rest}");
            } else if let Some(rest) = s.strip_prefix("//?/") {
                s = rest.to_string();
            }
            let trimmed = s.trim_end_matches('/');
            let out = if trimmed.is_empty() && s.starts_with('/') {
                "/".to_string()
            } else if trimmed.len() == 2
                && trimmed.as_bytes()[0].is_ascii_alphabetic()
                && trimmed.as_bytes()[1] == b':'
                && s.ends_with('/')
            {
                format!("{trimmed}/")
            } else {
                trimmed.to_string()
            };
            #[cfg(windows)]
            {
                out.to_lowercase()
            }
            #[cfg(not(windows))]
            {
                out
            }
        };
        let root_norm = normalize_folder_cmp(&root.to_string_lossy());
        let existing: Vec<(String, String)> = {
            let conn = self.conn.lock();
            let mut stmt =
                conn.prepare_cached("SELECT folder, rel_path FROM birdreport_photo_index")?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            rows.filter_map(|r| r.ok()).collect()
        };

        let stale: Vec<(String, String)> = existing
            .into_iter()
            .filter(|(folder, rel)| {
                let f_norm = normalize_folder_cmp(folder);
                let under_root = f_norm == root_norm
                    || if root_norm.ends_with('/') {
                        f_norm.starts_with(&root_norm)
                    } else {
                        f_norm
                            .strip_prefix(&root_norm)
                            .is_some_and(|rest| rest.starts_with('/'))
                    };
                under_root && !alive_keys.contains(&(folder.clone(), rel.clone()))
            })
            .collect();

        if stale.is_empty() {
            return Ok(0);
        }
        let conn = self.conn.lock();
        let tx = immediate_tx(&conn)?;
        let mut deleted = 0usize;
        {
            let mut del = tx.prepare_cached(
                "DELETE FROM birdreport_photo_index WHERE folder = ?1 AND rel_path = ?2",
            )?;
            for (f, r) in &stale {
                deleted += del.execute(rusqlite::params![f, r])?;
            }
        }
        tx.commit()?;
        Ok(deleted)
    }

    /// 从有效观测层（经三层核验过滤/改派后）按 `(folder, rel_path)` 聚合已识别物种与拍摄时间，供自动匹配使用。
    pub fn species_index_photo_candidates(
        &self,
    ) -> Result<Vec<SpeciesIndexPhotoCandidate>, GlobalDbError> {
        let conn = self.conn.lock();
        let obs = crate::species_decisions::load_verified_observations(&conn)?;
        let mut grouped: HashMap<(String, String), SpeciesIndexPhotoCandidate> = HashMap::new();
        for p in obs.photos {
            let entry = grouped
                .entry((p.folder.clone(), p.rel_path.clone()))
                .or_insert_with(|| SpeciesIndexPhotoCandidate {
                    folder: p.folder,
                    rel_path: p.rel_path,
                    species_names: Vec::new(),
                    date_taken: p.date_taken.clone(),
                    gps_lat: p.gps_lat,
                    gps_lon: p.gps_lon,
                });
            if !p.species_name.trim().is_empty()
                && !entry.species_names.iter().any(|s| s == &p.species_name)
            {
                entry.species_names.push(p.species_name);
            }
            if entry.date_taken.is_none() {
                entry.date_taken = p.date_taken;
            }
            if entry.gps_lat.is_none() {
                entry.gps_lat = p.gps_lat;
                entry.gps_lon = p.gps_lon;
            }
        }
        Ok(grouped.into_values().collect())
    }
}

fn map_birdreport_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<BirdReportStoredRecord> {
    Ok(BirdReportStoredRecord {
        record_uid: row.get(0)?,
        report_key: row.get(1)?,
        activity_id: row.get(2)?,
        serial_id: row.get(3)?,
        taxon_id: row.get(4)?,
        raw_taxon_name: row.get(5)?,
        species_cn: row.get(6)?,
        latin_name: row.get(7)?,
        en_name: row.get(8)?,
        start_time: row.get(9)?,
        end_time: row.get(10)?,
        obs_date: row.get(11)?,
        province: row.get(12)?,
        city: row.get(13)?,
        district: row.get(14)?,
        point_name: row.get(15)?,
        taxon_count: row.get::<_, i64>(16)?.max(1) as u32,
        outside_type: row.get(17)?,
        synced_at: row.get(18)?,
    })
}

fn map_birdreport_link(row: &rusqlite::Row<'_>) -> rusqlite::Result<BirdReportPhotoLink> {
    Ok(BirdReportPhotoLink {
        id: row.get(0)?,
        target_kind: row.get(1)?,
        report_key: row.get(2)?,
        record_uid: row.get(3)?,
        folder: row.get(4)?,
        rel_path: row.get(5)?,
        bind_source: row.get(6)?,
        match_reason: row.get(7)?,
        status: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn map_imported_sighting(row: &rusqlite::Row<'_>) -> rusqlite::Result<ImportedSighting> {
    Ok(ImportedSighting {
        id: row.get(0)?,
        source: row.get(1)?,
        dedup_key: row.get(2)?,
        species_cn: row.get(3)?,
        latin_name: row.get(4)?,
        en_name: row.get(5)?,
        obs_date: row.get(6)?,
        count: row.get::<_, i64>(7)?.max(1) as u32,
        province: row.get(8)?,
        location_name: row.get(9)?,
        lat: row.get(10)?,
        lon: row.get(11)?,
        submission_id: row.get(12)?,
        note: row.get(13)?,
        imported_at: row.get(14)?,
    })
}

fn min_date_opt(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(x), Some(y)) => {
            let nx = normalize_date_ymd(&x).unwrap_or_else(|| x.clone());
            let ny = normalize_date_ymd(&y).unwrap_or_else(|| y.clone());
            if ny < nx { Some(y) } else { Some(x) }
        }
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

fn max_date_opt(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(x), Some(y)) => {
            let nx = normalize_date_ymd(&x).unwrap_or_else(|| x.clone());
            let ny = normalize_date_ymd(&y).unwrap_or_else(|| y.clone());
            if ny > nx { Some(y) } else { Some(x) }
        }
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

/// 幂等升级 `global.db`：补齐 `species_index` GPS/地理位置列，并建立 `imported_sightings` 历史清单表。
fn ensure_global_geo_and_sightings_schema(
    conn: &mut rusqlite::Connection,
) -> Result<(), GlobalDbError> {
    let exists: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'species_index'",
        [],
        |row| row.get(0),
    )?;
    if exists > 0 {
        let existing: HashSet<String> = conn
            .prepare("PRAGMA table_info(species_index)")?
            .query_map([], |row| row.get::<_, String>(1))?
            .filter_map(|r| r.ok())
            .collect();
        for (col, sql_type) in [
            ("gps_lat", "REAL"),
            ("gps_lon", "REAL"),
            ("province", "TEXT"),
            ("location_name", "TEXT"),
        ] {
            if !existing.contains(col) {
                conn.execute_batch(&format!(
                    "ALTER TABLE species_index ADD COLUMN {col} {sql_type};"
                ))?;
            }
        }
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS imported_sightings (
             id             INTEGER PRIMARY KEY AUTOINCREMENT,
             source         TEXT NOT NULL,
             dedup_key      TEXT NOT NULL UNIQUE,
             species_cn     TEXT NOT NULL,
             latin_name     TEXT NOT NULL DEFAULT '',
             en_name        TEXT NOT NULL DEFAULT '',
             obs_date       TEXT NOT NULL,
             count          INTEGER NOT NULL DEFAULT 1,
             province       TEXT NOT NULL DEFAULT '',
             location_name  TEXT NOT NULL DEFAULT '',
             lat            REAL,
             lon            REAL,
             submission_id  TEXT NOT NULL DEFAULT '',
             note           TEXT NOT NULL DEFAULT '',
             imported_at    TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_imported_sightings_species
             ON imported_sightings(species_cn);
         CREATE INDEX IF NOT EXISTS idx_imported_sightings_date
             ON imported_sightings(obs_date);
         CREATE INDEX IF NOT EXISTS idx_imported_sightings_source
             ON imported_sightings(source);",
    )?;
    Ok(())
}

/// 幂等创建中国观鸟记录中心同步表、双向照片绑定表与本地照片库 EXIF 索引表。
fn ensure_birdreport_schema(conn: &mut rusqlite::Connection) -> Result<(), GlobalDbError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS birdreport_records (
             record_uid     TEXT PRIMARY KEY,
             report_key     TEXT NOT NULL,
             activity_id    INTEGER,
             serial_id      TEXT NOT NULL DEFAULT '',
             taxon_id       INTEGER,
             raw_taxon_name TEXT NOT NULL,
             species_cn     TEXT NOT NULL,
             latin_name     TEXT NOT NULL DEFAULT '',
             en_name        TEXT NOT NULL DEFAULT '',
             start_time     TEXT NOT NULL DEFAULT '',
             end_time       TEXT NOT NULL DEFAULT '',
             obs_date       TEXT NOT NULL DEFAULT '',
             province       TEXT NOT NULL DEFAULT '',
             city           TEXT NOT NULL DEFAULT '',
             district       TEXT NOT NULL DEFAULT '',
             point_name     TEXT NOT NULL DEFAULT '',
             taxon_count    INTEGER NOT NULL DEFAULT 1,
             outside_type   INTEGER NOT NULL DEFAULT 0,
             synced_at      TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_br_records_report ON birdreport_records(report_key);
         CREATE INDEX IF NOT EXISTS idx_br_records_date ON birdreport_records(obs_date);
         CREATE INDEX IF NOT EXISTS idx_br_records_species ON birdreport_records(species_cn);
         CREATE INDEX IF NOT EXISTS idx_br_records_activity ON birdreport_records(activity_id);

         CREATE TABLE IF NOT EXISTS birdreport_photo_links (
             id            INTEGER PRIMARY KEY AUTOINCREMENT,
             target_kind   TEXT NOT NULL,
             report_key    TEXT NOT NULL,
             record_uid    TEXT NOT NULL DEFAULT '',
             folder        TEXT NOT NULL,
             rel_path      TEXT NOT NULL,
             bind_source   TEXT NOT NULL DEFAULT 'manual',
             match_reason  TEXT NOT NULL DEFAULT '',
             status        TEXT NOT NULL DEFAULT 'active',
             created_at    TEXT NOT NULL,
             updated_at    TEXT NOT NULL,
             UNIQUE(target_kind, report_key, record_uid, folder, rel_path)
         );
         CREATE INDEX IF NOT EXISTS idx_br_links_report ON birdreport_photo_links(report_key, status);
         CREATE INDEX IF NOT EXISTS idx_br_links_record ON birdreport_photo_links(record_uid, status);
         CREATE INDEX IF NOT EXISTS idx_br_links_photo ON birdreport_photo_links(folder, rel_path, status);

         CREATE TABLE IF NOT EXISTS birdreport_photo_index (
             folder      TEXT NOT NULL,
             rel_path    TEXT NOT NULL,
             date_taken  TEXT,
             date_ymd    TEXT,
             gps_lat     REAL,
             gps_lon     REAL,
             file_size   INTEGER NOT NULL DEFAULT 0,
             mtime_secs  INTEGER NOT NULL DEFAULT 0,
             indexed_at  TEXT NOT NULL,
             PRIMARY KEY (folder, rel_path)
         );
         CREATE INDEX IF NOT EXISTS idx_br_photo_idx_ymd ON birdreport_photo_index(date_ymd);
         CREATE INDEX IF NOT EXISTS idx_br_photo_idx_taken ON birdreport_photo_index(date_taken);",
    )?;
    Ok(())
}

/// 幂等升级 `species_index` 表：检查 `PRAGMA table_info(species_index)`，仅补齐缺失的画质与飞版列。
fn ensure_species_index_quality_columns(
    conn: &mut rusqlite::Connection,
) -> Result<(), GlobalDbError> {
    let exists: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'species_index'",
        [],
        |row| row.get(0),
    )?;
    if exists == 0 {
        return Ok(());
    }
    let existing: HashSet<String> = conn
        .prepare("PRAGMA table_info(species_index)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(|r| r.ok())
        .collect();
    for (col, sql_type) in [
        ("subject_sharpness", "REAL"),
        ("head_sharpness", "REAL"),
        ("aesthetic_score", "REAL"),
        ("quality_score", "REAL"),
        ("is_in_flight", "INTEGER"),
    ] {
        if !existing.contains(col) {
            conn.execute_batch(&format!(
                "ALTER TABLE species_index ADD COLUMN {col} {sql_type};"
            ))?;
        }
    }
    Ok(())
}

/// 判断是否为常见日期分隔符（ISO `-`、EXIF `:` 或 `/`）。
fn is_date_sep(b: u8) -> bool {
    matches!(b, b'-' | b':' | b'/')
}

/// 从 `date_taken` 文本提取 0-based 月份下标（`0..12`）；格式异常或月份越界返回 `None`。
fn parse_date_month(raw: &str) -> Option<usize> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 7 || !is_date_sep(bytes[4]) {
        return None;
    }
    let year: u32 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    if !(1000..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    if let Some(&next) = bytes.get(7)
        && !is_date_sep(next)
        && !matches!(next, b' ' | b'T' | b't' | b'Z')
    {
        return None;
    }
    Some((month - 1) as usize)
}

/// 将 `date_taken` 规范化为 `YYYY-MM-DD`（若仅含年月则回退 `YYYY-MM`）；非法返回 `None`。
pub(crate) fn normalize_date_ymd(raw: &str) -> Option<String> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    let month_idx = parse_date_month(s)?;
    let year: u32 = s.get(0..4)?.parse().ok()?;
    let month = month_idx as u32 + 1;

    if bytes.len() >= 10 && is_date_sep(bytes[7]) {
        if let Some(day_str) = s.get(8..10)
            && let Ok(day) = day_str.parse::<u32>()
            && (1..=31).contains(&day)
            && bytes
                .get(10)
                .is_none_or(|&b| matches!(b, b' ' | b'T' | b't' | b'Z' | b'+' | b'-'))
        {
            return Some(format!("{year:04}-{month:02}-{day:02}"));
        }
        return None;
    }
    if bytes.len() == 7 {
        return Some(format!("{year:04}-{month:02}"));
    }
    None
}

/// 判断一个当前不存在的目录路径是否位于可能离线的外接挂载点上（防止拔出移动硬盘/SD 卡时误删全局统计）。
fn is_likely_offline_mount(path: &Path) -> bool {
    let norm = path.to_string_lossy().replace('\\', "/");
    if norm.starts_with("/run/media/")
        || norm.starts_with("/media/")
        || norm.starts_with("/mnt/")
        || norm.starts_with("/Volumes/")
    {
        return true;
    }
    // Windows 盘符路径（如 `E:/...`）：若盘符根 `E:/` 当前不存在，说明对应磁盘离线
    if norm.len() >= 3
        && norm.as_bytes()[0].is_ascii_alphabetic()
        && norm.as_bytes()[1] == b':'
        && norm.as_bytes()[2] == b'/'
    {
        let drive_root = format!("{}/", &norm[..2]);
        return !Path::new(&drive_root).exists();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_domain::{BBox, CnLevel, RecognitionStatus, SubjectRecognition, TaxonMatch};
    use tempfile::TempDir;

    fn row(
        folder: &str,
        rel: &str,
        bird: &str,
        conf: Option<f64>,
        status: &str,
        date: Option<&str>,
    ) -> SpeciesRow {
        SpeciesRow {
            folder: folder.to_string(),
            rel_path: rel.to_string(),
            subject_index: 0,
            species_name: bird.to_string(),
            confidence: conf,
            status: status.to_string(),
            date_taken: date.map(|s| s.to_string()),
            updated_at: "2026-08-11T10:00:00Z".to_string(),
            subject_sharpness: None,
            head_sharpness: None,
            aesthetic_score: None,
            quality_score: None,
            is_in_flight: None,
            gps_lat: None,
            gps_lon: None,
            province: None,
            location_name: None,
        }
    }

    #[test]
    fn test_global_db_open_migrate_reopen() {
        let tmp = TempDir::new().unwrap();
        // 目录不存在时自动创建
        let data_dir = tmp.path().join("data");
        let db = GlobalDb::open(&data_dir).unwrap();
        assert!(data_dir.join("global.db").exists());
        // 迁移幂等：重开不报错、数据保留
        db.replace_folder(
            "E:/A",
            &[row(
                "E:/A",
                "1.jpg",
                "白鹭",
                Some(90.0),
                "confirmed",
                Some("2026-08-01"),
            )],
        )
        .unwrap();
        drop(db);
        let db2 = GlobalDb::open(&data_dir).unwrap();
        assert_eq!(db2.photos_of_species("白鹭").unwrap().len(), 1);
    }

    #[test]
    fn test_global_db_replace_folder_idempotent() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();
        let rows = vec![
            row(
                "E:/A",
                "1.jpg",
                "白鹭",
                Some(90.0),
                "confirmed",
                Some("2026-08-01T10:00:00"),
            ),
            row(
                "E:/A",
                "2.jpg",
                "白鹭",
                Some(80.0),
                "confirmed",
                Some("2026-08-02T10:00:00"),
            ),
            row(
                "E:/A",
                "3.jpg",
                "翠鸟",
                Some(95.0),
                "confirmed",
                Some("2026-08-03T10:00:00"),
            ),
        ];
        db.replace_folder("E:/A", &rows).unwrap();
        // 幂等：重复替换结果一致（先删后插，无累积）
        db.replace_folder("E:/A", &rows).unwrap();
        let stats = db.species_stats().unwrap();
        assert_eq!(stats.len(), 2);
        // 张数降序：白鹭 2 张在前
        assert_eq!(stats[0].species_name, "白鹭");
        assert_eq!(stats[0].photo_count, 2);
        assert_eq!(stats[1].species_name, "翠鸟");
        assert_eq!(stats[1].photo_count, 1);
        // 空 rows 替换 = 清空该文件夹（文件被外部删除后重扫场景）
        db.replace_folder("E:/A", &[]).unwrap();
        assert!(db.species_stats().unwrap().is_empty());
    }

    #[test]
    fn test_global_db_replace_folder_keeps_existing_unscanned_rows() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();
        let folder = tmp.path().to_string_lossy().to_string();
        // 子目录文件真实存在：模拟「包含子目录」扫描入库后切回单层扫描
        let sub = tmp.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("bird.jpg"), b"x").unwrap();

        db.replace_folder(
            &folder,
            &[row(
                &folder,
                "sub/bird.jpg",
                "白鹭",
                None,
                "confirmed",
                None,
            )],
        )
        .unwrap();
        // 单层扫描：rows 为空但文件仍在磁盘 → 索引行保留
        db.replace_folder(&folder, &[]).unwrap();
        assert_eq!(db.photos_of_species("白鹭").unwrap().len(), 1);

        // 文件被外部删除后重扫：行才被清掉
        std::fs::remove_file(sub.join("bird.jpg")).unwrap();
        db.replace_folder(&folder, &[]).unwrap();
        assert!(db.photos_of_species("白鹭").unwrap().is_empty());
    }

    #[test]
    fn test_global_db_upsert_rows() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();
        db.upsert_rows(&[row(
            "E:/A",
            "1.jpg",
            "白鹭",
            Some(90.0),
            "confirmed",
            Some("2026-08-01"),
        )])
        .unwrap();
        // 同键再 upsert：覆盖更新（改鸟名/置信度），不新增行
        db.upsert_rows(&[row(
            "E:/A",
            "1.jpg",
            "苍鹭",
            Some(99.0),
            "confirmed",
            Some("2026-08-01"),
        )])
        .unwrap();
        let stats = db.species_stats().unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].species_name, "苍鹭");
        assert_eq!(stats[0].photo_count, 1);
        // 新增键：行数增长
        db.upsert_rows(&[row(
            "E:/A",
            "2.jpg",
            "苍鹭",
            Some(80.0),
            "needs_review",
            Some("2026-08-02"),
        )])
        .unwrap();
        assert_eq!(db.photos_of_species("苍鹭").unwrap().len(), 2);
    }

    #[test]
    fn test_global_db_delete_rows_and_folder() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();
        let rows = vec![
            row("E:/A", "1.jpg", "白鹭", None, "confirmed", None),
            row("E:/A", "2.jpg", "白鹭", None, "confirmed", None),
            row("E:/B", "3.jpg", "白鹭", None, "confirmed", None),
        ];
        db.replace_folder("E:/A", &rows[..2]).unwrap();
        db.replace_folder("E:/B", &rows[2..]).unwrap();
        // 删除单行：仅 A/2.jpg 消失，A/1.jpg 与 B/3.jpg 保留
        db.delete_rows("E:/A", &["2.jpg".to_string()]).unwrap();
        let photos = db.photos_of_species("白鹭").unwrap();
        assert_eq!(photos.len(), 2);
        assert!(photos.contains(&("E:/A".to_string(), "1.jpg".to_string())));
        assert!(photos.contains(&("E:/B".to_string(), "3.jpg".to_string())));
        // 空 rel 列表 no-op
        db.delete_rows("E:/A", &[]).unwrap();
        assert_eq!(db.photos_of_species("白鹭").unwrap().len(), 2);
        // 整文件夹删除
        db.delete_folder_rows("E:/A").unwrap();
        let photos = db.photos_of_species("白鹭").unwrap();
        assert_eq!(photos, vec![("E:/B".to_string(), "3.jpg".to_string())]);
    }

    #[test]
    fn test_global_db_stats_first_last_date() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();
        db.replace_folder(
            "E:/A",
            &[
                row(
                    "E:/A",
                    "1.jpg",
                    "白鹭",
                    None,
                    "confirmed",
                    Some("2026-08-01"),
                ),
                row(
                    "E:/A",
                    "2.jpg",
                    "白鹭",
                    None,
                    "confirmed",
                    Some("2026-08-03"),
                ),
                row(
                    "E:/A",
                    "3.jpg",
                    "翠鸟",
                    None,
                    "confirmed",
                    Some("2026-08-02"),
                ),
            ],
        )
        .unwrap();
        let stats = db.species_stats().unwrap();
        assert_eq!(stats.len(), 2);
        let bailu = stats.iter().find(|s| s.species_name == "白鹭").unwrap();
        assert_eq!(bailu.photo_count, 2);
        // 首末见日期（TEXT MIN/MAX）
        assert_eq!(bailu.first_date.as_deref(), Some("2026-08-01"));
        assert_eq!(bailu.last_date.as_deref(), Some("2026-08-03"));
    }

    #[test]
    fn test_global_db_stats_sort_by_count_desc() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();
        db.replace_folder(
            "E:/A",
            &[
                row("E:/A", "1.jpg", "麻雀", None, "confirmed", None),
                row("E:/A", "2.jpg", "麻雀", None, "confirmed", None),
                row("E:/A", "3.jpg", "麻雀", None, "confirmed", None),
                row("E:/A", "4.jpg", "白鹭", None, "confirmed", None),
            ],
        )
        .unwrap();
        let stats = db.species_stats().unwrap();
        // 张数降序：麻雀 3 张在前
        assert_eq!(stats[0].species_name, "麻雀");
        assert_eq!(stats[0].photo_count, 3);
        assert_eq!(stats[1].species_name, "白鹭");
        assert_eq!(stats[1].photo_count, 1);
    }

    #[test]
    fn test_global_db_photos_of_species() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();
        let rows = vec![
            row("E:/A", "1.jpg", "白鹭", None, "confirmed", None),
            row("E:/A", "2.jpg", "翠鸟", None, "confirmed", None),
            row("E:/B", "3.jpg", "白鹭", None, "confirmed", None),
            row("E:/B", "4.jpg", "白鹭", None, "confirmed", None),
        ];
        db.replace_folder("E:/A", &rows[..2]).unwrap();
        db.replace_folder("E:/B", &rows[2..]).unwrap();
        let photos = db.photos_of_species("白鹭").unwrap();
        assert_eq!(
            photos,
            vec![
                ("E:/A".to_string(), "1.jpg".to_string()),
                ("E:/B".to_string(), "3.jpg".to_string()),
                ("E:/B".to_string(), "4.jpg".to_string()),
            ]
        );
        // 不存在的鸟种返回空
        assert!(db.photos_of_species("不存在").unwrap().is_empty());
    }

    #[test]
    fn test_global_db_distinct_folder_count() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();
        assert_eq!(db.distinct_folder_count().unwrap(), 0);
        db.replace_folder(
            "E:/A",
            &[
                row("E:/A", "1.jpg", "白鹭", None, "confirmed", None),
                row("E:/A", "2.jpg", "翠鸟", None, "confirmed", None),
            ],
        )
        .unwrap();
        db.replace_folder(
            "E:/B",
            &[row("E:/B", "3.jpg", "白鹭", None, "confirmed", None)],
        )
        .unwrap();
        assert_eq!(db.distinct_folder_count().unwrap(), 2);
        db.delete_folder_rows("E:/A").unwrap();
        assert_eq!(db.distinct_folder_count().unwrap(), 1);
    }

    // ── 多主体：from_recognition 展开 / replace_folder 主体集合收敛 ──

    fn taxon(cn: &str, latin: &str) -> TaxonMatch {
        TaxonMatch {
            taxon_id: None,
            cn_name: cn.to_string(),
            latin_name: latin.to_string(),
            cn_level: CnLevel::Species,
            ranks: vec![],
        }
    }

    fn subject(index: u32, cn: &str, latin: &str, conf: Option<f32>) -> SubjectRecognition {
        SubjectRecognition {
            index,
            bbox: BBox::new(0.1, 0.1, 0.5, 0.5),
            taxon: Some(taxon(cn, latin)),
            class_index: Some(0),
            confidence: conf,
            candidates: vec![],
            failure: photo_domain::RecognitionFailureStage::None,
            source: photo_domain::SubjectSource::Auto,
            verified: false,
            backend: None,
        }
    }

    /// 多主体识别记录（顶层 = 主主体 subjects[0]）。
    fn rec(subjects: Vec<SubjectRecognition>) -> Recognition {
        let primary = subjects.first();
        Recognition {
            status: RecognitionStatus::Confirmed,
            taxon: primary.and_then(|s| s.taxon.clone()),
            class_index: primary.and_then(|s| s.class_index),
            confidence: primary.and_then(|s| s.confidence),
            bbox: primary.map(|s| s.bbox),
            candidates: vec![],
            failure_stage: photo_domain::RecognitionFailureStage::None,
            recognized_at: "2026-09-22T10:00:00Z".to_string(),
            subjects,
            ..Default::default()
        }
    }

    #[test]
    fn test_global_db_from_recognition_expands_multi_subject() {
        let rows = SpeciesRow::from_recognition(
            "E:/A",
            "1.jpg",
            &rec(vec![
                subject(0, "长耳鸮", "Asio otus", Some(71.0)),
                subject(1, "粉褶蕈属", "Entoloma", Some(60.0)),
            ]),
            Some("2026-08-01"),
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].subject_index, 0);
        assert_eq!(rows[0].species_name, "长耳鸮");
        assert_eq!(rows[0].confidence, Some(71.0));
        assert_eq!(rows[0].status, "confirmed");
        assert_eq!(rows[0].date_taken.as_deref(), Some("2026-08-01"));
        assert_eq!(rows[1].subject_index, 1);
        assert_eq!(rows[1].species_name, "粉褶蕈属");
        assert_eq!(rows[1].confidence, Some(60.0));
    }

    #[test]
    fn test_global_db_from_recognition_legacy_single() {
        // 旧数据：subjects 空，以顶层 taxon 退化为单主体
        let rec = Recognition {
            status: RecognitionStatus::Confirmed,
            taxon: Some(taxon("白鹭", "Egretta garzetta")),
            class_index: Some(1),
            confidence: Some(90.0),
            bbox: Some(BBox::new(0.1, 0.1, 0.5, 0.5)),
            candidates: vec![],
            failure_stage: photo_domain::RecognitionFailureStage::None,
            recognized_at: "2026-09-22T10:00:00Z".to_string(),
            subjects: vec![],
            ..Default::default()
        };
        let rows = SpeciesRow::from_recognition("E:/A", "legacy.jpg", &rec, None);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].subject_index, 0);
        assert_eq!(rows[0].species_name, "白鹭");
        assert_eq!(rows[0].confidence, Some(90.0));
    }

    #[test]
    fn test_global_db_from_recognition_unrecognized_empty() {
        let rec = Recognition {
            status: RecognitionStatus::Unrecognized,
            taxon: None,
            class_index: None,
            confidence: None,
            bbox: None,
            candidates: vec![],
            failure_stage: photo_domain::RecognitionFailureStage::Detection,
            recognized_at: "2026-09-22T10:00:00Z".to_string(),
            subjects: vec![],
            ..Default::default()
        };
        assert!(SpeciesRow::from_recognition("E:/A", "none.jpg", &rec, None).is_empty());
    }

    #[test]
    fn test_global_db_replace_folder_multi_subject_converges() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();
        // 一张照片两个主体 → 两行
        let mut r1 = row(
            "E:/A",
            "1.jpg",
            "长耳鸮",
            Some(71.0),
            "confirmed",
            Some("2026-08-01"),
        );
        r1.subject_index = 0;
        let mut r2 = row(
            "E:/A",
            "1.jpg",
            "粉褶蕈属",
            Some(60.0),
            "confirmed",
            Some("2026-08-01"),
        );
        r2.subject_index = 1;
        db.replace_folder("E:/A", &[r1, r2]).unwrap();
        let stats = db.species_stats().unwrap();
        assert_eq!(stats.len(), 2);
        // 重新识别后只剩一个主体：旧主体行被清掉，不残留
        db.replace_folder(
            "E:/A",
            &[row(
                "E:/A",
                "1.jpg",
                "长耳鸮",
                Some(80.0),
                "confirmed",
                Some("2026-08-01"),
            )],
        )
        .unwrap();
        let stats = db.species_stats().unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].species_name, "长耳鸮");
        assert_eq!(stats[0].photo_count, 1);
    }

    /// 模拟 engine_ops 扫描完成后的全局索引同步链路：
    /// folder_db 识别行 → from_recognition 展开（多主体）→ replace_folder → 统计可读。
    #[test]
    fn test_global_db_sync_from_folder_db_scan_path() {
        use crate::folder_db::FolderDb;
        let tmp = TempDir::new().unwrap();
        let photo_dir = tmp.path().join("photos");
        std::fs::create_dir_all(&photo_dir).unwrap();
        // 真实文件（replace_folder 的磁盘存在性判定需要）
        std::fs::write(photo_dir.join("multi.jpg"), b"x").unwrap();
        std::fs::write(photo_dir.join("single.jpg"), b"x").unwrap();

        let fdb = FolderDb::open_in_dir(&photo_dir).unwrap();
        // 多主体照片
        fdb.upsert_recognition(
            "multi.jpg",
            &rec(vec![
                subject(0, "长耳鸮", "Asio otus", Some(71.0)),
                subject(1, "粉褶蕈属", "Entoloma", Some(60.0)),
            ]),
        )
        .unwrap();
        // 单主体照片（subjects 有 1 个元素）
        fdb.upsert_recognition(
            "single.jpg",
            &rec(vec![subject(0, "白鹭", "Egretta garzetta", Some(90.0))]),
        )
        .unwrap();

        // engine_ops::do_background_scan 的全局同步段：
        // for (rel, rec) in &recs { rows.extend(from_recognition(...)) }; replace_folder
        let folder_str = photo_dir.to_string_lossy().to_string();
        let gdb = GlobalDb::open(tmp.path()).unwrap();
        let recs = fdb.all_recognitions().unwrap();
        let rows: Vec<SpeciesRow> = recs
            .iter()
            .flat_map(|(rel, rec)| SpeciesRow::from_recognition(&folder_str, rel, rec, None))
            .collect();
        gdb.replace_folder(&folder_str, &rows).unwrap();

        let stats = gdb.species_stats().unwrap();
        assert_eq!(stats.len(), 3);
        // 多主体展开：长耳鸮 1 条、粉褶蕈属 1 条、白鹭 1 条
        let names: Vec<&str> = stats.iter().map(|s| s.species_name.as_str()).collect();
        assert!(names.contains(&"长耳鸮"));
        assert!(names.contains(&"粉褶蕈属"));
        assert!(names.contains(&"白鹭"));
        // 多主体照片的照片列表：multi.jpg 出现 1 次（DISTINCT 按 rel_path 去重）
        let photos = gdb.photos_of_species("长耳鸮").unwrap();
        assert_eq!(photos, vec![(folder_str.clone(), "multi.jpg".to_string())]);

        // ── 场景 2：single.jpg 重识别为 Unrecognized → 旧索引行必须被清掉 ──
        // （engine_ops 对无结论的行走 delete_rows；replace_folder 的磁盘存在判定会留着旧行）
        fdb.upsert_recognition(
            "single.jpg",
            &Recognition {
                status: RecognitionStatus::Unrecognized,
                taxon: None,
                class_index: None,
                confidence: None,
                bbox: None,
                candidates: vec![],
                failure_stage: photo_domain::RecognitionFailureStage::Detection,
                recognized_at: "2026-09-22T11:00:00Z".to_string(),
                subjects: vec![],
                ..Default::default()
            },
        )
        .unwrap();
        let recs = fdb.all_recognitions().unwrap();
        let mut rows = Vec::new();
        let mut stale = Vec::new();
        for (rel, rec) in &recs {
            let new_rows = SpeciesRow::from_recognition(&folder_str, rel, rec, None);
            if new_rows.is_empty() {
                stale.push(rel.clone());
            }
            rows.extend(new_rows);
        }
        gdb.replace_folder(&folder_str, &rows).unwrap();
        gdb.delete_rows(&folder_str, &stale).unwrap();
        let stats = gdb.species_stats().unwrap();
        assert_eq!(stats.len(), 2); // 白鹭 已消失
        let names: Vec<&str> = stats.iter().map(|s| s.species_name.as_str()).collect();
        assert!(!names.contains(&"白鹭"));
        assert!(gdb.photos_of_species("白鹭").unwrap().is_empty());
    }

    #[test]
    fn test_global_db_photos_of_species_dedup_multi_subject() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();
        // 同一物种两个主体（罕见但 DISTINCT 要兜住）→ 照片列表只回 1 条
        let mut r1 = row(
            "E:/A",
            "1.jpg",
            "白鹭",
            Some(90.0),
            "confirmed",
            Some("2026-08-01"),
        );
        r1.subject_index = 0;
        let mut r2 = row(
            "E:/A",
            "1.jpg",
            "白鹭",
            Some(85.0),
            "confirmed",
            Some("2026-08-01"),
        );
        r2.subject_index = 1;
        db.replace_folder("E:/A", &[r1, r2]).unwrap();
        let photos = db.photos_of_species("白鹭").unwrap();
        assert_eq!(photos, vec![("E:/A".to_string(), "1.jpg".to_string())]);
        // 统计按主体记录计：同物种两主体 = 2 条
        let stats = db.species_stats().unwrap();
        assert_eq!(stats[0].photo_count, 2);
    }

    #[test]
    fn test_global_db_replace_photo_rows_cleans_shrinking_subjects_and_zero() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();

        let mk_subj = |rel: &str, idx: i32, name: &str| {
            let mut r = row(
                "E:/A",
                rel,
                name,
                Some(80.0),
                "confirmed",
                Some("2026-08-01"),
            );
            r.subject_index = idx;
            r
        };

        // 1.jpg 初始 3 个主体，2.jpg 1 个主体（验证隔离性）
        db.replace_photo_rows(
            "E:/A",
            "1.jpg",
            &[
                mk_subj("1.jpg", 0, "白鹭"),
                mk_subj("1.jpg", 1, "翠鸟"),
                mk_subj("1.jpg", 2, "长耳鸮"),
            ],
        )
        .unwrap();
        db.replace_photo_rows("E:/A", "2.jpg", &[mk_subj("2.jpg", 0, "麻雀")])
            .unwrap();

        let subject_indices = |rel: &str| -> Vec<(i32, String)> {
            let conn = db.conn.lock();
            let mut stmt = conn
                .prepare(
                    "SELECT subject_index, species_name FROM species_index
                     WHERE folder = 'E:/A' AND rel_path = ?1
                     ORDER BY subject_index ASC",
                )
                .unwrap();
            stmt.query_map(rusqlite::params![rel], |r| {
                Ok((r.get::<_, i32>(0)?, r.get::<_, String>(1)?))
            })
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
        };
        assert_eq!(subject_indices("1.jpg").len(), 3);

        // 重认为 1 个主体：subject_index 1/2 必须彻底消失，无僵尸行
        db.replace_photo_rows("E:/A", "1.jpg", &[mk_subj("1.jpg", 0, "苍鹭")])
            .unwrap();
        assert_eq!(subject_indices("1.jpg"), vec![(0, "苍鹭".to_string())]);
        assert!(db.photos_of_species("白鹭").unwrap().is_empty());
        assert!(db.photos_of_species("翠鸟").unwrap().is_empty());
        assert!(db.photos_of_species("长耳鸮").unwrap().is_empty());
        assert_eq!(
            db.photos_of_species("苍鹭").unwrap(),
            vec![("E:/A".to_string(), "1.jpg".to_string())]
        );
        // 其他照片不受影响
        assert_eq!(subject_indices("2.jpg"), vec![(0, "麻雀".to_string())]);

        // 重认为 0 个主体：整张图所有行全部消失，2.jpg 仍保留
        db.replace_photo_rows("E:/A", "1.jpg", &[]).unwrap();
        assert!(subject_indices("1.jpg").is_empty());
        assert!(db.photos_of_species("苍鹭").unwrap().is_empty());
        assert_eq!(subject_indices("2.jpg"), vec![(0, "麻雀".to_string())]);
    }

    #[test]
    fn test_global_db_species_monthly_counts_formats_and_edge_cases() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();

        let mut dup_subj = row(
            "E:/A",
            "jan_multi.jpg",
            "普通翠鸟",
            Some(92.0),
            "confirmed",
            Some("2026-01-09"),
        );
        dup_subj.subject_index = 1;

        db.replace_folder(
            "E:/A",
            &[
                row(
                    "E:/A",
                    "jan_multi.jpg",
                    "普通翠鸟",
                    Some(95.0),
                    "confirmed",
                    Some("2026-01-09"),
                ),
                dup_subj,
                row(
                    "E:/A",
                    "jan_slash.jpg",
                    "普通翠鸟",
                    Some(90.0),
                    "confirmed",
                    Some("2026/01/15"),
                ),
                row(
                    "E:/A",
                    "mar_ym.jpg",
                    "普通翠鸟",
                    Some(88.0),
                    "confirmed",
                    Some("2026-03"),
                ),
                row(
                    "E:/A",
                    "apr_exif.jpg",
                    "普通翠鸟",
                    Some(91.0),
                    "confirmed",
                    Some("2025:04:01 08:00:00"),
                ),
                row(
                    "E:/A",
                    "dec_iso.jpg",
                    "普通翠鸟",
                    Some(89.0),
                    "confirmed",
                    Some("2026-12-31T23:59:59"),
                ),
                // 异常 / 残缺 / 空日期：安全忽略，不报错
                row(
                    "E:/A",
                    "none.jpg",
                    "普通翠鸟",
                    Some(80.0),
                    "confirmed",
                    None,
                ),
                row(
                    "E:/A",
                    "empty.jpg",
                    "普通翠鸟",
                    Some(80.0),
                    "confirmed",
                    Some(""),
                ),
                row(
                    "E:/A",
                    "spaces.jpg",
                    "普通翠鸟",
                    Some(80.0),
                    "confirmed",
                    Some("   "),
                ),
                row(
                    "E:/A",
                    "bad_month_hi.jpg",
                    "普通翠鸟",
                    Some(80.0),
                    "confirmed",
                    Some("2026-13-01"),
                ),
                row(
                    "E:/A",
                    "bad_month_lo.jpg",
                    "普通翠鸟",
                    Some(80.0),
                    "confirmed",
                    Some("2026-00-01"),
                ),
                row(
                    "E:/A",
                    "partial_year.jpg",
                    "普通翠鸟",
                    Some(80.0),
                    "confirmed",
                    Some("2026"),
                ),
                row(
                    "E:/A",
                    "garbage.jpg",
                    "普通翠鸟",
                    Some(80.0),
                    "confirmed",
                    Some("not-a-date"),
                ),
                // 其他物种不混入
                row(
                    "E:/A",
                    "other.jpg",
                    "白鹭",
                    Some(90.0),
                    "confirmed",
                    Some("2026-05-05"),
                ),
            ],
        )
        .unwrap();

        let counts = db.species_monthly_counts("普通翠鸟").unwrap();
        assert_eq!(counts, [2, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(db.species_monthly_counts("不存在物种").unwrap(), [0; 12]);
    }

    #[test]
    fn test_global_db_photos_of_species_with_date() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();

        let mut dup_subj = row(
            "/photos/trip1",
            "a.jpg",
            "黑脸琵鹭",
            Some(91.0),
            "confirmed",
            Some("2025:11:04 06:30:00"),
        );
        dup_subj.subject_index = 1;

        db.replace_folder(
            "/photos/trip1",
            &[
                row(
                    "/photos/trip1",
                    "a.jpg",
                    "黑脸琵鹭",
                    Some(96.0),
                    "confirmed",
                    Some("2025:11:04 06:30:00"),
                ),
                dup_subj,
                row(
                    "/photos/trip1",
                    "b.jpg",
                    "黑脸琵鹭",
                    Some(88.0),
                    "confirmed",
                    Some("2026-11-18T09:12:00"),
                ),
                row(
                    "/photos/trip1",
                    "c.jpg",
                    "黑脸琵鹭",
                    Some(85.0),
                    "confirmed",
                    Some("invalid"),
                ),
                row(
                    "/photos/trip1",
                    "d.jpg",
                    "黑脸琵鹭",
                    Some(85.0),
                    "confirmed",
                    None,
                ),
                row(
                    "/photos/trip1",
                    "e.jpg",
                    "黑脸琵鹭",
                    Some(85.0),
                    "confirmed",
                    Some("2026-07"),
                ),
            ],
        )
        .unwrap();

        let items = db.photos_of_species_with_date("黑脸琵鹭").unwrap();
        let p = |rel: &str| {
            Path::new("/photos/trip1")
                .join(rel)
                .to_string_lossy()
                .into_owned()
        };
        assert_eq!(
            items,
            vec![
                (p("a.jpg"), Some("2025-11-04".to_string())),
                (p("b.jpg"), Some("2026-11-18".to_string())),
                (p("c.jpg"), None),
                (p("d.jpg"), None),
                (p("e.jpg"), Some("2026-07".to_string())),
            ]
        );
        assert!(
            db.photos_of_species_with_date("不存在物种")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn test_canonical_photo_key_normalizes_nested_subdirectories() {
        let base = Path::new("/photos/2026");
        assert_eq!(
            canonical_photo_key(base, "a.jpg"),
            ("/photos/2026".to_string(), "a.jpg".to_string())
        );
        assert_eq!(
            canonical_photo_key(base, "05/day1/b.jpg"),
            (
                base.join("05").join("day1").to_string_lossy().to_string(),
                "b.jpg".to_string()
            )
        );
    }

    #[test]
    fn test_prune_missing_entries_cleans_dead_and_dedups_nested_while_protecting_offline() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();

        let root = tmp.path().join("photos");
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let alive = sub.join("alive.jpg");
        std::fs::write(&alive, b"jpg").unwrap();

        let dead_folder = tmp.path().join("deleted_trip");
        let offline_folder = "/run/media/huang/SDCARD/DCIM";

        db.upsert_rows(&[
            // 旧版递归写入的嵌套键 + 子目录直接键（重复统计）
            row(
                &root.to_string_lossy(),
                "sub/alive.jpg",
                "白鹭",
                Some(92.0),
                "confirmed",
                Some("2026-05-01"),
            ),
            row(
                &sub.to_string_lossy(),
                "alive.jpg",
                "白鹭",
                Some(92.0),
                "confirmed",
                Some("2026-05-01"),
            ),
            // 存活目录下已删除的照片
            row(
                &sub.to_string_lossy(),
                "gone.jpg",
                "翠鸟",
                Some(88.0),
                "confirmed",
                None,
            ),
            // 已删除的本地目录
            row(
                &dead_folder.to_string_lossy(),
                "x.jpg",
                "苍鹭",
                Some(90.0),
                "confirmed",
                None,
            ),
            // 离线可移动挂载点（必须保留）
            row(
                offline_folder,
                "card.jpg",
                "黑脸琵鹭",
                Some(95.0),
                "confirmed",
                None,
            ),
        ])
        .unwrap();

        let (pruned_folders, pruned_rows) = db.prune_missing_entries().unwrap();
        assert_eq!(pruned_folders, 1);
        assert!(pruned_rows >= 3);

        let stats = db.species_stats().unwrap();
        let map: std::collections::HashMap<String, i64> = stats
            .into_iter()
            .map(|s| (s.species_name, s.photo_count))
            .collect();
        assert_eq!(map.get("白鹭"), Some(&1), "嵌套重复键应合并为 1 条");
        assert_eq!(map.get("翠鸟"), None, "已删单张照片应被清理");
        assert_eq!(map.get("苍鹭"), None, "已删本地目录应被清理");
        assert_eq!(map.get("黑脸琵鹭"), Some(&1), "离线移动盘记录必须保留");
    }

    #[test]
    fn test_global_db_quality_columns_idempotent_migration() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("global.db");
        // 先建一个不含画质列的旧版 global.db
        {
            let mut conn = rusqlite::Connection::open(&db_path).unwrap();
            global_migrations().to_latest(&mut conn).unwrap();
            conn.execute(
                "INSERT INTO species_index
                 (folder, rel_path, subject_index, species_name, confidence, status, date_taken, updated_at)
                 VALUES ('E:/A', 'legacy.jpg', 0, '白鹭', 90.0, 'confirmed', '2026-08-01', '2026-08-01T00:00:00Z')",
                [],
            )
            .unwrap();
        }
        // 打开自动补列并保留旧数据，可写入含画质/飞版的新行
        let db = GlobalDb::open(tmp.path()).unwrap();
        assert_eq!(db.photos_of_species("白鹭").unwrap().len(), 1);
        let mut r = rec(vec![subject(0, "金雕", "Aquila chrysaetos", Some(96.0))]);
        r.quality_score = Some(89.5);
        r.subject_sharpness = Some(91.0);
        r.is_in_flight = Some(true);
        let rows = SpeciesRow::from_recognition("E:/A", "eagle.jpg", &r, Some("2026-09-01"));
        assert_eq!(rows[0].quality_score, Some(89.5));
        assert_eq!(rows[0].is_in_flight, Some(true));
        db.upsert_rows(&rows).unwrap();
        drop(db);
        // 二次打开幂等无错
        let db2 = GlobalDb::open(tmp.path()).unwrap();
        assert_eq!(db2.photos_of_species("金雕").unwrap().len(), 1);
    }

    #[test]
    fn test_global_db_geo_columns_and_imported_sightings_dedup() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();

        // 1. 照片记录携带 GPS，自动离线归属省份
        let r = rec(vec![subject(0, "普通翠鸟", "Alcedo atthis", Some(94.0))]);
        let rows = SpeciesRow::from_recognition_with_geo(
            "E:/Nanjing",
            "kf.jpg",
            &r,
            Some("2026:05:10 08:30:00"),
            Some(32.0604),
            Some(118.7901),
            None,
            Some("紫金山"),
        );
        assert_eq!(rows[0].province.as_deref(), Some("江苏省"));
        db.upsert_rows(&rows).unwrap();
        let geo_photos = db.all_geo_photo_records().unwrap();
        assert_eq!(geo_photos.len(), 1);
        assert_eq!(geo_photos[0].province.as_deref(), Some("江苏省"));
        assert_eq!(geo_photos[0].location_name.as_deref(), Some("紫金山"));

        // 2. 导入历史观鸟记录：含 1 条与照片同日同种的重叠记录 + 2 条新记录 + 1 条批内重复
        let mk_imp =
            |key: &str, src: &str, cn: &str, lat_name: &str, date: &str| ImportedSighting {
                id: 0,
                source: src.into(),
                dedup_key: key.into(),
                species_cn: cn.into(),
                latin_name: lat_name.into(),
                en_name: String::new(),
                obs_date: date.into(),
                count: 2,
                province: "江苏省".into(),
                location_name: "玄武湖".into(),
                lat: Some(32.07),
                lon: Some(118.80),
                submission_id: "S1".into(),
                note: String::new(),
                imported_at: "2026-12-01T00:00:00Z".into(),
            };
        let batch = vec![
            mk_imp(
                "k-overlap",
                "ebird",
                "普通翠鸟",
                "Alcedo atthis",
                "2026-05-10",
            ),
            mk_imp(
                "k-kf-old",
                "ebird",
                "普通翠鸟",
                "Alcedo atthis",
                "2024-11-02",
            ),
            mk_imp(
                "k-new-sp",
                "birdreport",
                "白头鹤",
                "Grus monacha",
                "2025-01-15",
            ),
            mk_imp(
                "k-new-sp",
                "birdreport",
                "白头鹤",
                "Grus monacha",
                "2025-01-15",
            ),
        ];
        let st1 = db.insert_imported_sightings(&batch, true).unwrap();
        assert_eq!(st1.inserted, 2);
        assert_eq!(st1.skipped_photo_overlap, 1);
        assert_eq!(st1.skipped_duplicate, 1);

        // 幂等重复导入：全部跳过
        let st2 = db.insert_imported_sightings(&batch, true).unwrap();
        assert_eq!(st2.inserted, 0);
        assert_eq!(st2.skipped_photo_overlap, 1);
        assert_eq!(st2.skipped_duplicate, 3);

        // 统一物种统计融合照片物种与纯清单物种
        let unified = db.unified_species_stats().unwrap();
        assert_eq!(unified.len(), 2);
        let kf = unified
            .iter()
            .find(|u| u.species_name == "普通翠鸟")
            .unwrap();
        assert_eq!(kf.photo_count, 1);
        assert_eq!(kf.imported_count, 1);
        assert_eq!(kf.first_date.as_deref(), Some("2024-11-02"));
        assert_eq!(kf.last_date.as_deref(), Some("2026:05:10 08:30:00"));
        let crane = unified.iter().find(|u| u.species_name == "白头鹤").unwrap();
        assert_eq!(crane.photo_count, 0);
        assert_eq!(crane.imported_count, 1);

        // 12 月融合节律：普通翠鸟 5 月（照片）+ 11 月（导入）
        let months = db.species_monthly_counts_unified("普通翠鸟").unwrap();
        assert_eq!(months[4], 1);
        assert_eq!(months[10], 1);

        // 摘要与按来源清理
        let summary = db.imported_summary().unwrap();
        assert_eq!(summary.total_records, 2);
        assert_eq!(summary.ebird_records, 1);
        assert_eq!(summary.birdreport_records, 1);
        assert_eq!(db.clear_imported_sightings(Some("ebird")).unwrap(), 1);
        assert_eq!(db.imported_summary().unwrap().total_records, 1);
        // 清理导入记录绝不伤及照片索引
        assert_eq!(db.photos_of_species("普通翠鸟").unwrap().len(), 1);
    }

    #[test]
    fn test_verified_observations_unify_stats_lifer_geo_candidates_and_cascade_photo_reassign() {
        let tmp = TempDir::new().unwrap();
        let folder = tmp.path().join("TripA");
        std::fs::create_dir_all(&folder).unwrap();
        let f_str = folder.to_string_lossy().to_string();
        for name in ["p1.jpg", "p2.jpg", "p3.jpg"] {
            std::fs::write(folder.join(name), b"img").unwrap();
        }

        let db = GlobalDb::open(tmp.path()).unwrap();
        let mk_row = |rel: &str, sp: &str, date: &str, lat: f64, lon: f64, loc: &str| SpeciesRow {
            folder: f_str.clone(),
            rel_path: rel.into(),
            subject_index: 0,
            species_name: sp.into(),
            confidence: Some(88.0),
            status: "confirmed".into(),
            date_taken: Some(date.into()),
            updated_at: "2026-12-01T00:00:00Z".into(),
            subject_sharpness: None,
            head_sharpness: None,
            aesthetic_score: None,
            quality_score: None,
            is_in_flight: None,
            gps_lat: Some(lat),
            gps_lon: Some(lon),
            province: Some("江苏省".into()),
            location_name: Some(loc.into()),
        };

        db.upsert_rows(&[
            mk_row("p1.jpg", "麻雀", "2026-05-01", 32.05, 118.78, "玄武湖"),
            mk_row("p2.jpg", "白鹭", "2026-05-02", 32.06, 118.79, "紫金山"),
            mk_row("p3.jpg", "苍鹭", "2026-05-03", 32.07, 118.80, "琵琶湖"),
        ])
        .unwrap();

        // Layer 1: 排除「麻雀」误识
        db.reject_species("麻雀", None, "2026-12-20T00:00:00Z")
            .unwrap();
        // Layer 2: 将「白鹭」照片改派为「中白鹭」
        db.reassign_species_photos(
            "白鹭",
            "中白鹭",
            Some("Ardea intermedia"),
            "2026-12-20T00:01:00Z",
        )
        .unwrap();
        // Layer 3: 排除「苍鹭」在 2026-05-03 琵琶湖 的记录
        db.override_record_exclude("苍鹭", "2026-05-03", "琵琶湖", "2026-12-20T00:02:00Z")
            .unwrap();

        // 所有查询入口口径必须完全一致：仅剩改派后的「中白鹭」（p2.jpg）
        let stats = db.species_stats().unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].species_name, "中白鹭");

        let unified = db.unified_species_stats().unwrap();
        assert_eq!(unified.len(), 1);
        assert_eq!(unified[0].species_name, "中白鹭");

        let briefs = db.all_photo_sighting_briefs().unwrap();
        assert_eq!(briefs.len(), 1);
        assert_eq!(briefs[0].species_name, "中白鹭");
        assert_eq!(briefs[0].rel_path, "p2.jpg");

        let geo = db.all_geo_photo_records().unwrap();
        assert_eq!(geo.len(), 1);
        assert_eq!(geo[0].species_name, "中白鹭");

        let cands = db.species_index_photo_candidates().unwrap();
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].rel_path, "p2.jpg");
        assert_eq!(cands[0].species_names, vec!["中白鹭".to_string()]);

        // Lifer 生涯快照也不应被已排除的麻雀/苍鹭污染（新拍到麻雀仍应判为生涯新种 Lifer，而中白鹭在后续目录不再判为新种）
        let prot = crate::protection::ProtectionIndex::global();
        let new_dir = tmp.path().join("TripB");
        let lifer =
            crate::lifer::LifeListSnapshot::from_global_db(&db, prot, Some(&new_dir), &[]).unwrap();
        let mut probe_sparrow = photo_domain::CaptureMeta::default();
        probe_sparrow.primary_path = new_dir.join("sp.jpg").to_string_lossy().to_string();
        probe_sparrow.taxon_name = Some("麻雀".into());
        probe_sparrow.date_taken = Some("2026-06-01".into());
        assert!(
            lifer.evaluate_capture(&probe_sparrow).is_lifer,
            "已排除的误识麻雀不应污染历史库，将来真拍到麻雀必须仍识别为 Lifer"
        );
        let mut probe_egret = photo_domain::CaptureMeta::default();
        probe_egret.primary_path = new_dir.join("eg.jpg").to_string_lossy().to_string();
        probe_egret.taxon_name = Some("中白鹭".into());
        probe_egret.date_taken = Some("2026-06-01".into());
        assert!(
            !lifer.evaluate_capture(&probe_egret).is_lifer,
            "改派确认后的 2026-05-02 中白鹭已在生涯库中，2026-06-01 再拍不应重复判为 Lifer"
        );

        // 重命名 p2.jpg -> p2_renamed.jpg 级联迁移 species_index + photo_reassign
        std::fs::rename(folder.join("p2.jpg"), folder.join("p2_renamed.jpg")).unwrap();
        db.sync_photo_rename(&f_str, "p2.jpg", &f_str, "p2_renamed.jpg")
            .unwrap();
        assert_eq!(
            db.photos_of_species("中白鹭").unwrap(),
            vec![(f_str.clone(), "p2_renamed.jpg".to_string())]
        );

        // 删除后级联清理 photo_reassign，确保重新插入同名新文件不会被僵尸 photo_reassign 篡改
        db.delete_rows(&f_str, &["p2_renamed.jpg".to_string()])
            .unwrap();
        db.upsert_rows(&[mk_row(
            "p2_renamed.jpg",
            "白鹭",
            "2026-05-04",
            32.06,
            118.79,
            "紫金山",
        )])
        .unwrap();
        let after_reinsert = db.species_stats().unwrap();
        assert_eq!(after_reinsert.len(), 1);
        assert_eq!(after_reinsert[0].species_name, "白鹭");
    }

    #[test]
    fn test_update_photo_geo_batch_updates_species_and_photo_index() {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();
        let base_dir = tmp.path().join("Photos");
        let sub_dir = base_dir.join("Day1");
        std::fs::create_dir_all(&sub_dir).unwrap();
        let sub_str = sub_dir.to_string_lossy().to_string();

        db.upsert_rows(&[SpeciesRow {
            folder: sub_str.clone(),
            rel_path: "no_gps.jpg".into(),
            subject_index: 0,
            species_name: "红嘴蓝鹊".into(),
            confidence: Some(96.0),
            status: "confirmed".into(),
            date_taken: Some("2026-05-01 09:00:00".into()),
            updated_at: "2026-05-01T01:00:00Z".into(),
            subject_sharpness: None,
            head_sharpness: None,
            aesthetic_score: None,
            quality_score: None,
            is_in_flight: None,
            gps_lat: None,
            gps_lon: None,
            province: None,
            location_name: None,
        }])
        .unwrap();
        assert!(db.all_geo_photo_records().unwrap().is_empty());

        let updated = db
            .update_photo_geo_batch(
                &base_dir,
                &[(
                    "Day1/no_gps.jpg".into(),
                    Some((32.0604, 118.7901)),
                    Some("南京紫金山".into()),
                )],
            )
            .unwrap();
        assert_eq!(updated, 1);

        let geo_rows = db.all_geo_photo_records().unwrap();
        assert_eq!(geo_rows.len(), 1);
        assert!((geo_rows[0].gps_lat - 32.0604).abs() < 1e-6);
        assert_eq!(geo_rows[0].province.as_deref(), Some("江苏省"));
        assert_eq!(geo_rows[0].location_name.as_deref(), Some("南京紫金山"));
    }
}
