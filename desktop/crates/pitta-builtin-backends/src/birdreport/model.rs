//! 观鸟记录中心插件数据模型：会话态、远端记录归一化及共享核心类型重导出。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

pub use crate::birding_sync_core::model::*;

use super::api::RemoteRecord;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Session {
    pub account: String,
    pub username: String,
    pub member_id: i64,
    pub token: String,
    pub remember_account: bool,
    pub last_sync_at: Option<String>,
    pub official_species_count: u32,
    pub official_report_count: u32,
    pub official_record_count: u32,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            account: String::new(),
            username: String::new(),
            member_id: 0,
            token: String::new(),
            remember_account: true,
            last_sync_at: None,
            official_species_count: 0,
            official_report_count: 0,
            official_record_count: 0,
        }
    }
}

impl Session {
    pub fn is_logged_in(&self) -> bool {
        !self.token.trim().is_empty()
    }
}

/// 将远端原始记录规范化为带确定性 `report_key` 与 `record_uid` 的本地记录。
pub fn normalize_remote_records(remote: &[RemoteRecord], synced_at: &str) -> Vec<StoredRecord> {
    let mut out = Vec::with_capacity(remote.len());
    let mut dup_counter: HashMap<String, usize> = HashMap::new();

    for r in remote {
        let raw_cn = r.taxon_name.trim();
        if raw_cn.is_empty() {
            continue;
        }
        let latin = r.latin_name.trim().to_string();
        let en_name = r.english_name.trim().to_string();
        let start_time = r.start_time.trim().to_string();
        let end_time = r.end_time.trim().to_string();
        let obs_date = extract_ymd(&start_time)
            .or_else(|| extract_ymd(&end_time))
            .unwrap_or_default();
        let province = r.province_name.trim().to_string();
        let city = r.city_name.trim().to_string();
        let district = r.district_name.trim().to_string();
        let point_name = r.point_name.trim().to_string();
        let serial_id = r.serial_id.trim().to_string();

        let report_key = if let Some(act_id) = r.activity_id.filter(|&v| v > 0) {
            format!("act:{act_id}")
        } else if !serial_id.is_empty() {
            format!("ser:{serial_id}")
        } else {
            format!(
                "rep:{}",
                sha256_short(
                    &format!("{obs_date}|{start_time}|{province}|{city}|{point_name}"),
                    16
                )
            )
        };

        let base_sig = format!(
            "{report_key}|{serial_id}|{}|{raw_cn}|{start_time}|{point_name}",
            r.taxon_id.unwrap_or(0)
        );
        let ord = dup_counter
            .entry(base_sig.clone())
            .and_modify(|c| *c += 1)
            .or_insert(0);
        let record_uid = format!("rec:{}", sha256_short(&format!("{base_sig}|{ord}"), 24));

        out.push(StoredRecord {
            record_uid,
            report_key,
            activity_id: r.activity_id.filter(|&v| v > 0),
            serial_id,
            taxon_id: r.taxon_id.filter(|&v| v > 0),
            raw_taxon_name: raw_cn.to_string(),
            species_cn: raw_cn.to_string(),
            latin_name: latin,
            en_name,
            start_time,
            end_time,
            obs_date,
            province,
            city,
            district,
            point_name,
            taxon_count: r.taxon_count.max(1),
            outside_type: r.outside_type,
            synced_at: synced_at.to_string(),
            ..StoredRecord::default()
        });
    }
    out
}
