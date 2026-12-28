package cn.cyber_nest.pica.core.database.entity

import androidx.room.Entity
import androidx.room.PrimaryKey

/**
 * 单种详情（`GET /api/species/{id}`）的本地缓存。
 *
 * 详情响应是目录条目的超集（档案 + 配图 + 录音 + 近 30 天鸟讯），字段多且嵌套，
 * 整包存 JSON 最省事；列表页只读 [PlumeSpeciesEntity]，不会为了展示一行去解这份 JSON。
 * 写入前 `sounds[].url` 已用 PlumeApiClient.resolveUrl() 补成绝对地址，离线播放不用再拼。
 */
@Entity(tableName = "plume_species_detail_cache")
data class PlumeSpeciesDetailEntity(
    /** 后端种 id，与 [PlumeSpeciesEntity.backendId] 对应 */
    @PrimaryKey
    val backendId: Long,
    /** PlumeSpeciesDetail 的完整 JSON */
    val detailJson: String,
    /** 拉取时间（毫秒）；详情 TTL 用 */
    val syncedAt: Long
)
