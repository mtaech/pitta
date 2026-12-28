package cn.cyber_nest.pica.feature.species.data

import cn.cyber_nest.pica.core.database.entity.PlumeSpeciesEntity
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesEntry

/**
 * 目录缓存行（Room 实体）↔ 后端条目 DTO 的转换。
 *
 * 拆成文件是为了让「存储形状」和「网络 DTO」各自演化：以后给列表加字段只改这里和实体，
 * 不用动 Repository 的同步/映射逻辑。
 */

/** DTO → 缓存行；[localSpeciesId] 是映射结果（没匹配上为 null）。 */
internal fun PlumeSpeciesEntry.toCacheEntity(localSpeciesId: Int?, syncedAt: Long): PlumeSpeciesEntity =
    PlumeSpeciesEntity(
        backendId = id,
        localSpeciesId = localSpeciesId,
        zhName = zhName,
        scientificName = scientificName,
        enName = enName,
        familyZh = familyZh,
        familySci = familySci,
        iucn = iucn,
        cnProtection = cnProtection,
        sightingCount = sightingCount,
        recentCount = recentCount,
        imageUrl = imageUrl,
        imageThumbUrl = imageThumbUrl,
        imageAttribution = imageAttribution,
        imageLicense = imageLicense,
        profileJson = PlumeSpeciesJson.encodeProfile(profile),
        aliasesJson = PlumeSpeciesJson.encodeAliases(aliases),
        syncedAt = syncedAt,
    )

/** 缓存行 → DTO；JSON 字段坏了就当这一行没有档案/别名，列表照常展示名字。 */
internal fun PlumeSpeciesEntity.toEntry(): PlumeSpeciesEntry? {
    if (scientificName.isBlank()) return null
    return PlumeSpeciesEntry(
        id = backendId,
        zhName = zhName,
        scientificName = scientificName,
        enName = enName,
        familyZh = familyZh,
        familySci = familySci,
        iucn = iucn,
        cnProtection = cnProtection,
        sightingCount = sightingCount,
        recentCount = recentCount,
        aliases = PlumeSpeciesJson.decodeAliases(aliasesJson),
        imageUrl = imageUrl,
        imageThumbUrl = imageThumbUrl,
        imageAttribution = imageAttribution,
        imageLicense = imageLicense,
        profile = PlumeSpeciesJson.decodeProfile(profileJson),
    )
}

/**
 * 详情响应里的 entry 回填到目录缓存行。
 *
 * 详情是列表条目的超集，计数/档案/配图都比目录缓存新；但 [syncedAt] **保持原值**——
 * 那是「目录同步时间」，目录 TTL 靠它判断，不能因为用户多看了几个详情就把目录续命。
 * 详情刷新失败不影响主流程，所以调用方用 runCatching 包着写。
 */
internal fun PlumeSpeciesEntity.mergeDetailEntry(detailEntry: PlumeSpeciesEntry): PlumeSpeciesEntity = copy(
    zhName = detailEntry.zhName ?: zhName,
    scientificName = detailEntry.scientificName.ifBlank { scientificName },
    enName = detailEntry.enName ?: enName,
    familyZh = detailEntry.familyZh ?: familyZh,
    familySci = detailEntry.familySci ?: familySci,
    iucn = detailEntry.iucn ?: iucn,
    cnProtection = detailEntry.cnProtection ?: cnProtection,
    sightingCount = detailEntry.sightingCount,
    recentCount = detailEntry.recentCount,
    imageUrl = detailEntry.imageUrl ?: imageUrl,
    imageThumbUrl = detailEntry.imageThumbUrl ?: imageThumbUrl,
    imageAttribution = detailEntry.imageAttribution ?: imageAttribution,
    imageLicense = detailEntry.imageLicense ?: imageLicense,
    profileJson = PlumeSpeciesJson.encodeProfile(detailEntry.profile) ?: profileJson,
    aliasesJson = PlumeSpeciesJson.encodeAliases(detailEntry.aliases) ?: aliasesJson,
)
