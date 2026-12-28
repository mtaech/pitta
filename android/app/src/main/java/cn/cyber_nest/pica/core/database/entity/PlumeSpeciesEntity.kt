package cn.cyber_nest.pica.core.database.entity

import androidx.room.Entity
import androidx.room.Index
import androidx.room.PrimaryKey

/**
 * plume_wire 后端鸟种目录的本地缓存（一行 = `GET /api/species` 的一个条目）。
 *
 * 目录同步是**全量替换**：后端目录基本稳定（1549 种），一次同步在单事务里整体重写，
 * 不做逐行增量。这样本地缓存永远和后端某一次快照对齐，不会出现一半新一半旧。
 *
 * [localSpeciesId] 是**客户端算出来的**映射（本地 bird_species.id → 后端种），后端不下发；
 * 映射规则见 PlumeSpeciesMatcher，冲突时保证一个后端种只落一个本地种。
 * 没有映射上的条目也要留着（`localSpeciesId = null`），下次同步不用重算全部。
 *
 * [profileJson] / [aliasesJson] 存 DTO 的 org.json 原文：目录里绝大多数种不带档案，
 * 为 1500 行各建一张子表不划算，列表展示时按需解码即可。
 */
@Entity(
    tableName = "plume_species_cache",
    indices = [
        Index(value = ["localSpeciesId"]),
        Index(value = ["scientificName"]),
        Index(value = ["zhName"])
    ]
)
data class PlumeSpeciesEntity(
    /** 后端种 id（`GET /api/species` 的 `id`），本地图鉴用它拉详情 */
    @PrimaryKey
    val backendId: Long,
    /** 映射到的本地 bird_species.id；没匹配上为 null */
    val localSpeciesId: Int? = null,
    val zhName: String? = null,
    val scientificName: String,
    val enName: String? = null,
    val familyZh: String? = null,
    val familySci: String? = null,
    val iucn: String? = null,
    val cnProtection: String? = null,
    val sightingCount: Int = 0,
    val recentCount: Int = 0,
    val imageUrl: String? = null,
    val imageThumbUrl: String? = null,
    /** CC 强制署名，跟着图片一起展示 */
    val imageAttribution: String? = null,
    /** 白名单 cc-by / cc-by-sa / cc0 */
    val imageLicense: String? = null,
    /** PlumeSpeciesProfile 的 JSON；null = 后端没有档案 */
    val profileJson: String? = null,
    /** List<PlumeSpeciesAlias> 的 JSON；null = 没有别名 */
    val aliasesJson: String? = null,
    /** 这一行所属那次目录同步的时间（毫秒）；目录 TTL 按 MAX(syncedAt) 判断 */
    val syncedAt: Long
)
