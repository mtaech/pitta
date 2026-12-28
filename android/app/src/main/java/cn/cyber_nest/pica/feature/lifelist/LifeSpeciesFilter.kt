package cn.cyber_nest.pica.feature.lifelist

import cn.cyber_nest.pica.core.database.entity.BirdReportSpeciesEntity

/**
 * 生涯鸟种页的一行：记录中心名录 + 本地名录补出来的拼音／保护级别。
 *
 * [scientificName] 取记录中心的拉丁名，[pinyin] 等来自本地郑四名录（按中文名或学名匹配），
 * 匹配不上就是空串——搜索时退化成只按中文名/学名搜。
 */
data class LifeSpeciesRow(
    val taxonName: String,
    val latinName: String?,
    val firstSeenTime: String?,
    val firstSeenLocation: String?,
    val recordCount: Int,
    val protectionLevel: String?,
    val pinyin: String = "",
    val pinyinAbbr: String = "",
    val localSpeciesId: Int? = null,
    val familyName: String? = null,
    val orderName: String? = null,
    val liferNumber: Int? = null,
) {
    /** 加新的年份（首见时间前 4 位）；没有时间就是 null */
    val firstSeenYear: String?
        get() = firstSeenTime?.takeIf { it.length >= 4 }?.substring(0, 4)

    /** "2024-05-03 06:20" → "2024-05-03" */
    val firstSeenDate: String?
        get() = firstSeenTime?.takeIf { it.length >= 10 }?.substring(0, 10)
}

/**
 * 生涯鸟种页的筛选条件。
 *
 * [year] 是加新年份（null = 全部），[protection] 是保护级别（null = 全部）。
 */
data class LifeSpeciesFilter(
    val query: String = "",
    val year: String? = null,
    val protection: String? = null,
) {
    val isActive: Boolean
        get() = year != null || protection != null
}

/** 生涯鸟种页的筛选与搜索（纯函数，方便单测）。 */
object LifeSpeciesFiltering {

    /** 保护级别的展示顺序；不认识的值排最后 */
    private val protectionOrder = listOf("国家一级", "国家二级", "三有", "常见")

    /**
     * 过滤 + 排序。
     *
     * 排序：先按加新时间倒序（刚加新的在前），没有时间的排最后，同时间按中文名。
     */
    fun apply(rows: List<LifeSpeciesRow>, filter: LifeSpeciesFilter): List<LifeSpeciesRow> {
        val query = filter.query.trim().lowercase()
        return rows
            .asSequence()
            .filter { row ->
                (filter.year == null || row.firstSeenYear == filter.year) &&
                    (filter.protection == null || normalizeProtection(row.protectionLevel) == filter.protection)
            }
            .filter { row ->
                query.isEmpty() ||
                    row.taxonName.lowercase().contains(query) ||
                    row.latinName?.lowercase()?.contains(query) == true ||
                    row.pinyin.contains(query) ||
                    row.pinyinAbbr.contains(query)
            }
            .sortedWith(
                compareByDescending<LifeSpeciesRow> { it.firstSeenTime ?: "" }
                    .thenBy { it.taxonName }
            )
            .toList()
    }

    /** 可选的加新年份（倒序，只取有首见时间的） */
    fun availableYears(rows: List<LifeSpeciesRow>): List<String> =
        rows.mapNotNull { it.firstSeenYear }.distinct().sortedDescending()

    /** 可选的保护级别（按固定顺序，只列数据里真出现过的） */
    fun availableProtections(rows: List<LifeSpeciesRow>): List<String> =
        rows.mapNotNull { normalizeProtection(it.protectionLevel) }
            .distinct()
            .sortedBy { level ->
                protectionOrder.indexOf(level).let { if (it < 0) protectionOrder.size else it }
            }

    /** 本地名录的保护级别写法不统一（"国家一级"/"一级"），统一到展示口径 */
    internal fun normalizeProtection(raw: String?): String? {
        val value = raw?.trim()?.takeIf { it.isNotEmpty() } ?: return null
        return when {
            value.contains("一级") -> "国家一级"
            value.contains("二级") -> "国家二级"
            value.contains("三有") -> "三有"
            value == "常见" || value.contains("常见") -> "常见"
            else -> value
        }
    }
}
