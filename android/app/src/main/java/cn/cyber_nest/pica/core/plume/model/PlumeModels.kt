package cn.cyber_nest.pica.core.plume.model

import java.time.LocalDate
import java.time.temporal.ChronoUnit

/**
 * 鸟讯模型（对应 PlumeWire 后端 SightingDto 聚合组）。
 *
 * PlumeWire 后端按「鸟种 × 地点 × 地区」聚合：同一个种在同一个地点的一串记录合成一行，
 * [firstObsDt] 与 [obsDt] 构成组内时间区间，[sightingCount] 为组内记录条数，
 * [howMany] 为组内只数合计（上游未提供时为 null）。
 * 个人地点（非热点且非 exact 坐标档位）按城市并为一行，名称统一脱敏为「个人地点」。
 */
data class PlumeSighting(
    val id: Long,
    val subId: String?,
    val source: String,
    val species: PlumeSpecies?,
    val rawSpeciesName: String?,
    val loc: PlumeLoc?,
    val lat: Double?,
    val lng: Double?,
    val coordPrecision: String, // exact | city | province | hidden
    val region: PlumeRegion?,
    val obsDt: String,          // 组内最新时间，YYYY-MM-DD HH:mm 或 YYYY-MM-DD
    val firstObsDt: String = obsDt, // 组内最早时间，单条组与 obsDt 相同
    val sightingCount: Int = 1, // 组内记录条数
    val howMany: Int?,          // 组内只数合计
    val isNotable: Boolean,
    /**
     * 每日柱尺：与请求 days 等长的整数组，索引 0 = 窗口最旧一天、最后一项 = 今天（服务器本地日期），
     * 每项是该组当天的记录条数，求和 = [sightingCount]。缺失时为空列表（不画柱尺即可）。
     */
    val days: List<Int> = emptyList(),
    /**
     * eBird 组级核验：组内**所有**记录都被判有效才为 true（库里 NULL 按 false 计）。
     * 契约明确它**不是真实性证明**，只是核验状态。
     */
    val obsValid: Boolean = false,
    /** eBird 组级核验：组内**至少一条**经过人工审核。与 [obsValid] 组合读法见 contracts.md §2。 */
    val obsReviewed: Boolean = false,
) {
    /** 与 Web 端同一套回退顺序：大陆主名 → 英文名 → 学名 → 数据源原名 */
    val displayName: String
        get() = species?.zhName
            ?: species?.enName
            ?: species?.scientificName
            ?: rawSpeciesName
            ?: "未识别鸟种"

    /**
     * eBird 核验徽章；null = 不出徽章（过了自动过滤但还没人工复核，最常见的情况）。
     *
     * 判定与 Web 端 `verificationBadge()` 一字不差：
     * reviewed && valid → 已审核；reviewed && !valid → 未通过；!reviewed && !valid → 待审核；
     * !reviewed && valid → null。合并了记录后这里是**组级**结论，不是每条记录的状态。
     */
    val verification: SightingVerification?
        get() = when {
            obsReviewed && obsValid -> SightingVerification.REVIEWED_OK
            obsReviewed -> SightingVerification.REVIEWED_REJECTED
            obsValid -> null
            else -> SightingVerification.PENDING
        }

    val displayLocation: String
        get() = loc?.name?.ifEmpty { "个人地点" } ?: "个人地点"

    val displayRegion: String
        get() = listOfNotNull(region?.provinceName, region?.cityName)
            .filter { it.isNotBlank() }
            .distinct()
            .joinToString(" ")
            .ifEmpty { "全国" }

    /**
     * 数量展示。
     *
     * **多条记录的组不展示只数。** [howMany] 是后端 `SUM(sighting.how_many)`（组内各条上报相加），
     * 同一只鸟被分单 checklist 报两次、或留鸟连续几天各报 1 只，都会把它抬高——写出来
     * 只会让人误读成「这里有这么多只个体」，换成「合计 N 只次」也没人按那个口径读。
     * 所以多记录组只说「N 条」；只有单条记录（不存在累加，[howMany] 就是那次上报的只数）才写「N 只」。
     */
    val displayCount: String
        get() = when {
            sightingCount > 1 -> "$sightingCount 条"
            howMany != null -> "$howMany 只"
            else -> "—"
        }

    /** 详细时间区间展示（档案底盘使用） */
    val displayTimeSpanDetail: String
        get() = if (firstObsDt.isNotBlank() && firstObsDt != obsDt) {
            "$firstObsDt ~ $obsDt"
        } else {
            obsDt.ifBlank { firstObsDt }
        }

    /** 时效鲜度等级：0 今天（翠绿），1 三日内（松柏灰/青蓝），2 更早（灰阶） */
    val freshness: FreshnessLevel by lazy {
        try {
            val datePart = obsDt.split(" ").firstOrNull()?.ifBlank { null }
                ?: firstObsDt.split(" ").firstOrNull()
            if (datePart != null) {
                val obsDate = LocalDate.parse(datePart)
                val daysDiff = ChronoUnit.DAYS.between(obsDate, LocalDate.now())
                when {
                    daysDiff <= 0 -> FreshnessLevel.TODAY
                    daysDiff <= 3 -> FreshnessLevel.WITHIN_THREE_DAYS
                    else -> FreshnessLevel.EARLIER
                }
            } else {
                FreshnessLevel.EARLIER
            }
        } catch (_: Exception) {
            FreshnessLevel.EARLIER
        }
    }

    /**
     * 友好时间展示：
     * 组内只有一条或起止时间相同时显示单点时间（同年 MM-dd HH:mm 或 MM-dd）；
     * 组内跨天显示日期区间（09-19 ~ 09-27）；
     * 组内同天跨时间显示（09-22 16:29 ~ 17:14）。
     */
    val displayTime: String
        get() = formatTimeSpan(firstObsDt, obsDt)

    companion object {
        private data class ParsedMoment(
            val displayDate: String,
            val time: String?,
            val rawDate: LocalDate?
        )

        private fun parseMoment(dt: String): ParsedMoment {
            val trimmed = dt.trim()
            val parts = trimmed.split(" ")
            val datePart = parts.getOrNull(0) ?: trimmed
            val timePart = if (parts.size >= 2) parts[1] else null
            val localDate = try {
                LocalDate.parse(datePart)
            } catch (_: Exception) {
                null
            }
            val currentYear = LocalDate.now().year
            val displayDate = if (localDate != null) {
                if (localDate.year == currentYear) {
                    "${localDate.monthValue.toString().padStart(2, '0')}-${localDate.dayOfMonth.toString().padStart(2, '0')}"
                } else {
                    datePart
                }
            } else {
                datePart
            }
            return ParsedMoment(displayDate = displayDate, time = timePart, rawDate = localDate)
        }

        fun formatTimeSpan(first: String, last: String): String {
            if (first.isBlank() && last.isBlank()) return ""
            if (first.isBlank()) return singleMoment(parseMoment(last))
            if (last.isBlank() || first == last) return singleMoment(parseMoment(first))

            val a = parseMoment(first)
            val b = parseMoment(last)

            if (a.rawDate != null && b.rawDate != null && a.rawDate == b.rawDate) {
                return if (!a.time.isNullOrBlank() && !b.time.isNullOrBlank() && a.time != b.time) {
                    "${a.displayDate} ${a.time} ~ ${b.time}"
                } else if (!b.time.isNullOrBlank()) {
                    "${b.displayDate} ${b.time}"
                } else {
                    b.displayDate
                }
            }
            return "${a.displayDate} ~ ${b.displayDate}"
        }

        private fun singleMoment(m: ParsedMoment): String {
            return if (!m.time.isNullOrBlank()) "${m.displayDate} ${m.time}" else m.displayDate
        }
    }
}

/**
 * eBird 核验状态的展示口径（组级）。
 *
 * 契约反复强调这**不是真实性证明**：[label] 只说明 eBird 的审核动作走到哪一步，
 * [detail] 给副标题/长按解释用，别把「已审核」理解成「这个种确实在这里出现过」。
 */
enum class SightingVerification(val label: String, val detail: String) {
    /** 人工审核通过 */
    REVIEWED_OK("已审核", "eBird 人工审核通过"),

    /** 人工审核未通过（组内含被否决的记录） */
    REVIEWED_REJECTED("未通过", "eBird 审核未通过"),

    /** 被 eBird 标记、尚未人工审核 */
    PENDING("待审核", "eBird 待审核"),
}

enum class FreshnessLevel(val label: String) {
    TODAY("今天"),
    WITHIN_THREE_DAYS("3日内"),
    EARLIER("更早")
}

data class PlumeSpecies(
    val id: Long,
    val zhName: String?,
    val scientificName: String,
    val enName: String?,
)

data class PlumeLoc(
    val id: String?,       // 只有热点组有值；个人地点组跨多个 loc_id，为 null
    val name: String,      // 热点名，或「个人地点」
    val isHotspot: Boolean,
)

data class PlumeRegion(
    val provinceCode: String?,
    val provinceName: String?,
    val cityCode: String?,
    val cityName: String?,
)

data class PlumeObservationsResponse(
    val total: Int,                 // 组数（一行一组）
    val totalRecords: Int = total,  // 原始记录条数
    val limit: Int,
    val offset: Int,
    val dataUpdatedAt: String?,
    val items: List<PlumeSighting>,
)

data class PlumeMetaResponse(
    val dataUpdatedAt: String?,
    val sightingsCount: Long,
    val hotspotsCount: Long,
    val speciesCount: Long,
    val unmappedCount: Long,
    val stale: Boolean,
)

data class PlumeHotspot(
    val locId: String,
    val name: String,
    val cityCode: String?,
    val cityName: String?,
    val provinceCode: String,
    val numSpeciesAllTime: Int,
    val latestObsDt: String,
)

data class PlumeHotspotsResponse(
    val items: List<PlumeHotspot>
)

data class PlumeCity(
    val code: String,
    val name: String,
)

data class PlumeProvince(
    val code: String,
    val name: String,
    val cities: List<PlumeCity>,
)

data class PlumeRegionsResponse(
    val provinces: List<PlumeProvince>,
)

/**
 * 筛选器状态
 */
data class ObservationFilterState(
    val provinceCode: String = "",
    val provinceName: String = "",
    val cityCode: String = "",
    val cityName: String = "",
    val locId: String = "",
    val locName: String = "",
    val family: String = "",
    val days: Int = 30,
    val notable: Boolean = false,
    val hotspotOnly: Boolean = false,
    val onlyLifers: Boolean = false,
    val speciesQuery: String = "",
    /** 只看含 eBird 人工审核记录的组（服务端 reviewed=1）。 */
    val reviewed: Boolean = false,
) {
    val hasActiveFilters: Boolean
        get() = provinceCode.isNotBlank() ||
                cityCode.isNotBlank() ||
                locId.isNotBlank() ||
                family.isNotBlank() ||
                hotspotOnly ||
                days != 30 ||
                notable ||
                onlyLifers ||
                reviewed ||
                speciesQuery.isNotBlank()

    val regionLabel: String
        get() = when {
            locName.isNotBlank() -> locName
            cityName.isNotBlank() -> cityName
            provinceName.isNotBlank() -> provinceName
            else -> "全国"
        }
}
