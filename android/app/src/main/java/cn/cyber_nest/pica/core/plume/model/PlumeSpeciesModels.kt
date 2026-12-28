package cn.cyber_nest.pica.core.plume.model

/**
 * 物种图鉴数据模型 —— 与 plume_wire 的公开契约对齐（docs/contracts.md §2、docs/openapi.yaml
 * 的 SpeciesEntry / SpeciesDetail / SpeciesProfile / SpeciesSound）。
 *
 * 这些 DTO 只表达接口形状，不做展示决策；中文标签映射、空值降级在各自的 UI 层做。
 * 许可强制项（image_* / intro.license|url|attribution / sound.recordist|license|page_url）
 * 必须跟着对应内容一起展示，不能只显示内容把署名丢掉。
 */

data class PlumeSpeciesAlias(
    val source: String,
    val keyType: String,
    val keyValue: String
)

/** `GET /api/species` 的一行；也是 `GET /api/species/{id}` 的公共字段。 */
data class PlumeSpeciesEntry(
    val id: Long,
    val zhName: String?,
    val scientificName: String,
    val enName: String? = null,
    val familyZh: String? = null,
    val familySci: String? = null,
    val iucn: String? = null,
    val cnProtection: String? = null,
    val sightingCount: Int = 0,
    val recentCount: Int = 0,
    val aliases: List<PlumeSpeciesAlias> = emptyList(),
    val imageUrl: String? = null,
    val imageThumbUrl: String? = null,
    val imageAttribution: String? = null,
    val imageLicense: String? = null,
    val profile: PlumeSpeciesProfile? = null,
) {
    /** 与 Web 端同一套回退顺序：大陆主名 → 英文名 → 学名。 */
    val displayName: String
        get() = zhName?.takeIf { it.isNotBlank() }
            ?: enName?.takeIf { it.isNotBlank() }
            ?: scientificName

    /**
     * 配图四字段同生同死：停用或上游无合规图时 URL 为 null。
     * attribution/license 可能仍留在响应里（人工停用态），此时按「没有图」处理。
     */
    val hasImage: Boolean
        get() = !imageUrl.isNullOrBlank()

    val hasSoundProfile: Boolean get() = profile != null
}

/** 物种档案（ADR 0013）：两个外部源各带各的许可，可能各自缺、也可能整块缺。 */
data class PlumeSpeciesProfile(
    val traits: PlumeAvonetTraits? = null,
    val intro: PlumeSpeciesIntro? = null,
) {
    val isEmpty: Boolean get() = traits == null && intro == null
}

/**
 * AVONET 性状：数值都是**种均值、全球口径**，不等于中国种群。
 * habitat / trophic_* / primary_lifestyle 是 AVONET 原始英文代码，中文标签客户端映射。
 * 展示时必须标「性状数据：AVONET（CC BY 4.0）」。
 */
data class PlumeAvonetTraits(
    val massG: Double? = null,
    val wingMm: Double? = null,
    val tailMm: Double? = null,
    val tarsusMm: Double? = null,
    val beakLengthMm: Double? = null,
    val habitat: String? = null,
    val habitatDensity: Int? = null,
    val migration: Int? = null,
    val trophicLevel: String? = null,
    val trophicNiche: String? = null,
    val primaryLifestyle: String? = null,
    val rangeSizeKm2: Double? = null,
    /** 上游标注「部分性状系参照近缘种推断」，为真时 UI 要给一行小字说明。 */
    val inferred: Boolean = false,
    /** 非空 = 该种性状借自这个 AVONET 学名（骨干刚拆分、AVONET 未收录）。 */
    val inheritedFrom: String? = null,
) {
    val hasAnyMetric: Boolean
        get() = listOf(massG, wingMm, tailMm, tarsusMm, beakLengthMm, rangeSizeKm2).any { it != null }
}

/**
 * 中文维基百科条目首段（CC BY-SA 4.0）。
 * license / url / attribution 是**强制署名项**，必须跟正文一起显示。
 */
data class PlumeSpeciesIntro(
    val text: String,
    val title: String? = null,
    val url: String? = null,
    val license: String? = null,
    val attribution: String? = null,
)

/** 一张配图。license / attribution 必须跟着图一起展示（CC 的强制义务）。 */
data class PlumeSpeciesImage(
    val url: String,
    val thumbUrl: String? = null,
    val license: String? = null,
    val attribution: String? = null,
)

/**
 * 一条 xeno-canto 录音（本站 OSS 同源代理）。
 * url 是相对路径（如 `/api/sounds/1088253/audio`），播放前用 PlumeApiClient.resolveUrl() 补全。
 * recordist / license / xc_id 是逐条 CC 许可的强制署名，必须跟着播放器一起展示。
 */
data class PlumeSpeciesSound(
    val url: String,
    val xcId: String? = null,
    val recordist: String? = null,
    val license: String? = null,
    val licenseUrl: String? = null,
    val pageUrl: String? = null,
    val bytes: Long = 0L,
    val soundType: String? = null,
    /** song / call / both / other */
    val soundClass: String? = null,
    val quality: String? = null,
    val length: String? = null,
    val country: String? = null,
    val location: String? = null,
    val recordedAt: String? = null,
)

/** 近 30 天窗口内最新的一条记录（地点名已按 ADR 0005 降级）。 */
data class PlumeSpeciesRecent(
    val obsDt: String,
    val locName: String,
    val isHotspot: Boolean = false,
    val provinceName: String? = null,
    val cityName: String? = null,
    val howMany: Int? = null,
    val isNotable: Boolean = false,
)

/** `GET /api/species/{id}`：SpeciesEntry 的超集 + 近 30 天字段 + 全部录音。 */
data class PlumeSpeciesDetail(
    val entry: PlumeSpeciesEntry,
    /** 长度固定 30，索引 0 = 窗口最旧一天，最后一项 = 今天；求和恒等于 entry.recentCount。 */
    val recentDays: List<Int> = emptyList(),
    val recent: List<PlumeSpeciesRecent> = emptyList(),
    val recentCities: Int = 0,
    val recentProvinces: Int = 0,
    val recentLocations: Int = 0,
    val images: List<PlumeSpeciesImage> = emptyList(),
    val sounds: List<PlumeSpeciesSound> = emptyList(),
)

data class PlumeSpeciesCatalogResponse(
    val total: Int,
    val limit: Int,
    val offset: Int,
    val items: List<PlumeSpeciesEntry>
)

/** `GET /api/species/{id}/checklists` 的单条多权威名录名称对照记录。 */
data class PlumeSpeciesChecklistName(
    val checklist: String,
    val version: String = "",
    val sciName: String = "",
    val zhName: String? = null,
    val enName: String? = null,
    val code: String? = null,
)
