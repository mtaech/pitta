package cn.cyber_nest.pica.feature.lifelist

import cn.cyber_nest.pica.core.database.dao.ObservationWithSpecies
import cn.cyber_nest.pica.core.database.entity.BirdReportRecordEntity
import cn.cyber_nest.pica.core.database.entity.BirdReportSpeciesEntity
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

/**
 * 生涯鸟种的**单源摘要行**：一个来源里"我看过这个种"的聚合（source 区分来源）。
 *
 * 时间统一成 'yyyy-MM-dd HH:mm' 文本——与记录中心下发格式一致，字典序即时间序；
 * 本地毫秒时间戳由 [LifeSpeciesMerge.localRows] 按设备时区格式化（记录中心的时间本来就是
 * 观测地当地时间，两源口径对齐）。
 *
 * [birdCount] 是该源里这个种的只数合计：本地由记录行 count 累加；记录中心名录只存
 * 记录条数、不存只数，所以恒为 null——"共 N 只"由 [LifeSpeciesMerge.mergeEntries]
 * 用 bird_report_records 的 SUM(taxonCount) 补上。
 */
data class LifeSpeciesSourceRow(
    val source: String, // 'local' | 'birdreport'
    val taxonName: String,
    val latinName: String?,
    val firstSeenTime: String?,
    val firstSeenLocation: String?,
    val recordCount: Int,
    val birdCount: Int? = null
)

/**
 * 「我的」页生涯鸟种卡片的合并条目：两源合并后的展示数据（[LifeListCard] 直接消费）。
 */
data class MergedLifeListEntry(
    val taxonName: String,
    val latinName: String?,
    /** 本地名录的保护级别；两边名录都没对上时为 null（徽章自动隐藏） */
    val protectionLevel: String?,
    /** 本地名录的科名；记录中心独有种可能没有 */
    val familyName: String?,
    val firstSeenTime: String?,
    val firstSeenLocation: String?,
    /** 两源记录条数合计 */
    val sightingCount: Int,
    /** 只数合计；两源都没有只数时为 null */
    val totalBirds: Int?,
    /** 这个种被哪些来源记过（'local' / 'birdreport'），驱动来源标记 */
    val sources: Set<String>,
    val localSpeciesId: Int? = null,
    val orderName: String? = null,
    val liferNumber: Int? = null
)

/**
 * 单种观察明细行（跨本地观测与观鸟记录中心两源合并，按时间倒序）。
 */
data class LifeSpeciesSighting(
    val id: String,
    val time: String?,
    val location: String?,
    val count: Int,
    val source: String
)

/**
 * 生涯鸟种两源合并（纯函数，方便单测）：
 * 本地观测记录 + 中国观鸟记录中心名录 → 一份跨源生涯清单。
 *
 * 背景：原设想用 Room @DatabaseView（my_records UNION ALL 视图）在 SQL 层统一两源，
 * 但该项目的工具链（Room 2.7/2.8 + KSP2）注册视图时 KSP 解析注解值存在缺陷
 * （@Database(views=[...]) 路径下 sql 被读坏，未注册的视图正常），故改为
 * 在 Kotlin 层做等价合并；工具链修复后可再评估下推回 SQL。
 *
 * 合并钥匙与旧实现（本地名录 ↔ 记录中心名录互相匹配）的优先级一致：
 * 1. 学名（大小写不敏感）优先——跨名录最稳的标识；
 * 2. 中文名兜底——郑四与记录中心对拆分种学名不一致时，中文名通常仍然对得上。
 *
 * 合并后语义：
 * - 首见时间/地点取两源里**最早**的一条记录；
 * - 条数是两源**合计**（同一次观鸟在两边各记一笔时会是 2，这是"合计条数"不是"合计次数"）；
 * - 中文名优先展示记录中心侧的名字。
 *
 * 修复的旧缺陷：此前生涯清单只从记录中心名录表构建，没登录/没同步过记录中心的用户
 * 生涯列表永远是空的；现在本地记录独占的种也会出现在清单里。
 */
object LifeSpeciesMerge {

    private val TIME_FORMAT = DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm")

    /** 本地观测记录 → 单源摘要行（按种聚合，首见时间/地点取最早一条） */
    fun localRows(observations: List<ObservationWithSpecies>): List<LifeSpeciesSourceRow> {
        val earliest = HashMap<Int, ObservationWithSpecies>()
        val counts = HashMap<Int, Int>()
        val birdTotals = HashMap<Int, Int>()
        for (obs in observations) {
            val existing = earliest[obs.speciesId]
            if (existing == null || obs.timestamp < existing.timestamp) earliest[obs.speciesId] = obs
            counts[obs.speciesId] = (counts[obs.speciesId] ?: 0) + 1
            birdTotals[obs.speciesId] = (birdTotals[obs.speciesId] ?: 0) + obs.count
        }
        return earliest.values.map { first ->
            LifeSpeciesSourceRow(
                source = "local",
                taxonName = first.speciesChineseName,
                latinName = first.speciesScientificName.takeIf { it.isNotBlank() },
                firstSeenTime = TIME_FORMAT.format(
                    Instant.ofEpochMilli(first.timestamp).atZone(ZoneId.systemDefault())
                ),
                firstSeenLocation = first.locationName?.takeIf { it.isNotBlank() },
                recordCount = counts[first.speciesId] ?: 1,
                birdCount = birdTotals[first.speciesId]
            )
        }
    }

    /** 记录中心名录（同步时已按种聚合好）→ 单源摘要行，字段原样搬运（只数未知） */
    fun birdReportRows(species: List<BirdReportSpeciesEntity>): List<LifeSpeciesSourceRow> =
        species.map { entry ->
            LifeSpeciesSourceRow(
                source = "birdreport",
                taxonName = entry.taxonName,
                latinName = entry.latinName,
                firstSeenTime = entry.firstSeenTime?.takeIf { it.isNotBlank() },
                firstSeenLocation = entry.firstSeenLocation?.takeIf { it.isNotBlank() },
                recordCount = entry.recordCount
            )
        }

    /**
     * 两源摘要行 + 本地名录（补拼音/保护级别） → 生涯清单行（生涯鸟种弹层用）。
     */
    fun merge(rows: List<LifeSpeciesSourceRow>, localSpecies: List<BirdSpeciesEntity>): List<LifeSpeciesRow> =
        groupedBySpecies(rows).map { (taxonName, rowsOfSpecies) ->
            val summary = summarize(rowsOfSpecies)
            val local = findLocal(localSpecies, taxonName, summary.latinName)
            LifeSpeciesRow(
                taxonName = taxonName,
                latinName = summary.latinName,
                firstSeenTime = summary.firstSeenTime,
                firstSeenLocation = summary.firstSeenLocation,
                recordCount = summary.recordCount,
                protectionLevel = local?.protectionLevel,
                pinyin = local?.pinyin ?: "",
                pinyinAbbr = local?.pinyinAbbr ?: "",
                localSpeciesId = local?.id,
                familyName = local?.familyName,
                orderName = local?.orderName
            )
        }

    /**
     * 两源摘要行 + 本地名录 + 记录中心只数合计（bird_report_records 按 SUM(taxonCount) 聚合）
     * → 「我的」页生涯鸟种卡片条目。未排序，调用方按首见时间倒序排。
     */
    fun mergeEntries(
        rows: List<LifeSpeciesSourceRow>,
        localSpecies: List<BirdSpeciesEntity>,
        birdReportBirdTotals: Map<String, Int> = emptyMap()
    ): List<MergedLifeListEntry> =
        groupedBySpecies(rows).map { (taxonName, rowsOfSpecies) ->
            val summary = summarize(rowsOfSpecies)
            val local = findLocal(localSpecies, taxonName, summary.latinName)
            val localBirds = rowsOfSpecies.mapNotNull { it.birdCount }.sum()
            val brBirds = birdReportBirdTotals[taxonName.trim()] ?: 0
            MergedLifeListEntry(
                taxonName = taxonName,
                latinName = summary.latinName,
                protectionLevel = local?.protectionLevel,
                familyName = local?.familyName,
                firstSeenTime = summary.firstSeenTime,
                firstSeenLocation = summary.firstSeenLocation,
                sightingCount = summary.recordCount,
                totalBirds = if (localBirds + brBirds > 0) localBirds + brBirds else null,
                sources = rowsOfSpecies.map { it.source }.toSet(),
                localSpeciesId = local?.id,
                orderName = local?.orderName
            )
        }

    /**
     * 按首见时间升序（同时间按中文名）为有首见时间的条目分配 1-based 生涯序号；
     * 没有首见时间的条目保持 liferNumber = null，不破坏入参列表顺序。
     */
    fun assignLiferNumbers(entries: List<MergedLifeListEntry>): List<MergedLifeListEntry> {
        val numberByKey = entries
            .filter { !it.firstSeenTime.isNullOrBlank() }
            .sortedWith(compareBy<MergedLifeListEntry> { it.firstSeenTime }.thenBy { it.taxonName })
            .mapIndexed { index, entry -> entry.taxonName to (index + 1) }
            .toMap()
        return entries.map { entry ->
            val num = numberByKey[entry.taxonName]
            if (num != null) entry.copy(liferNumber = num) else entry
        }
    }

    /** 同口径为 [LifeSpeciesRow] 分配 1-based 生涯序号。 */
    fun assignRowLiferNumbers(rows: List<LifeSpeciesRow>): List<LifeSpeciesRow> {
        val numberByKey = rows
            .filter { !it.firstSeenTime.isNullOrBlank() }
            .sortedWith(compareBy<LifeSpeciesRow> { it.firstSeenTime }.thenBy { it.taxonName })
            .mapIndexed { index, row -> row.taxonName to (index + 1) }
            .toMap()
        return rows.map { row ->
            val num = numberByKey[row.taxonName]
            if (num != null) row.copy(liferNumber = num) else row
        }
    }

    /**
     * 将观鸟记录中心的原始记录与本地观测记录合并为统一单种观察明细，按时间倒序排列。
     */
    fun mergeSightings(
        birdReportRecords: List<BirdReportRecordEntity>,
        localObservations: List<ObservationWithSpecies>,
        taxonName: String,
        latinName: String?
    ): List<LifeSpeciesSighting> {
        val normalizedTaxon = taxonName.trim()
        val normalizedLatin = latinName?.trim()?.lowercase()?.takeIf { it.isNotEmpty() }

        val brSightings = birdReportRecords.map { record ->
            val place = listOfNotNull(record.pointName, record.cityName)
                .map { it.trim() }
                .filter { it.isNotEmpty() }
                .distinct()
                .joinToString(" ")
                .ifEmpty { null }
            LifeSpeciesSighting(
                id = "br_${record.id}",
                time = record.startTime?.trim()?.takeIf { it.isNotEmpty() },
                location = place,
                count = record.taxonCount.coerceAtLeast(1),
                source = "birdreport"
            )
        }

        val localSightings = localObservations
            .filter { obs ->
                obs.speciesChineseName.trim() == normalizedTaxon ||
                    (normalizedLatin != null && obs.speciesScientificName.trim().lowercase() == normalizedLatin)
            }
            .map { obs ->
                LifeSpeciesSighting(
                    id = "local_${obs.id}",
                    time = TIME_FORMAT.format(
                        Instant.ofEpochMilli(obs.timestamp).atZone(ZoneId.systemDefault())
                    ),
                    location = obs.locationName?.trim()?.takeIf { it.isNotEmpty() },
                    count = obs.count.coerceAtLeast(1),
                    source = "local"
                )
            }

        return (brSightings + localSightings)
            .sortedByDescending { it.time ?: "" }
    }

    /**
     * 计算指定自然年（如 2026）内跨本地观测与观鸟记录中心两源的去重鸟种并集数。
     * 按规范化中文名 / 学名（忽略大小写）做并查集归并，与 [merge] 口径一致。
     */
    fun countDistinctSpeciesInYear(
        localObservations: List<ObservationWithSpecies>,
        birdReportRecords: List<BirdReportRecordEntity>,
        year: Int,
        zoneId: ZoneId = ZoneId.systemDefault()
    ): Int {
        val parent = HashMap<String, String>()

        fun find(key: String): String {
            var root = key
            while (true) {
                val next = parent.getOrPut(root) { root }
                if (next == root) break
                root = next
            }
            var cur = key
            while (parent.getValue(cur) != cur) {
                val next = parent.getValue(cur)
                parent[cur] = root
                cur = next
            }
            return root
        }

        fun addSpecies(zhRaw: String?, latinRaw: String?) {
            val zh = zhRaw?.trim()?.takeIf { it.isNotEmpty() }?.let { "zh:$it" }
            val latin = latinRaw?.trim()?.lowercase()?.takeIf { it.isNotEmpty() }?.let { "la:$it" }
            when {
                zh != null && latin != null -> {
                    val rz = find(zh)
                    val rl = find(latin)
                    if (rz != rl) parent[rz] = rl
                }
                zh != null -> find(zh)
                latin != null -> find(latin)
            }
        }

        for (obs in localObservations) {
            if (obs.timestamp <= 0L) continue
            val obsYear = Instant.ofEpochMilli(obs.timestamp).atZone(zoneId).year
            if (obsYear == year) {
                addSpecies(obs.speciesChineseName, obs.speciesScientificName)
            }
        }

        val yearPrefix = year.toString()
        for (rec in birdReportRecords) {
            val start = rec.startTime?.trim().orEmpty()
            if (start.length >= 4 && start.startsWith(yearPrefix)) {
                addSpecies(rec.taxonName, rec.latinName)
            }
        }

        if (parent.isEmpty()) return 0
        val roots = HashSet<String>()
        for (key in parent.keys) {
            roots.add(find(key))
        }
        return roots.size
    }

    // ── 内部：两把钥匙的分组与组内摘要 ──

    /** 学名优先、中文名兜底分组成"一个种一组"；key 为展示名（记录中心名字优先） */
    private fun groupedBySpecies(
        rows: List<LifeSpeciesSourceRow>
    ): LinkedHashMap<String, MutableList<LifeSpeciesSourceRow>> {
        // 1. 学名优先合并（记录中心的行排在前面，它的名字作为展示名）
        val byLatin = LinkedHashMap<String, MutableList<LifeSpeciesSourceRow>>()
        val noLatin = ArrayList<LifeSpeciesSourceRow>()
        for (row in rows.sortedBy { it.source }) {
            val latin = row.latinName?.trim()?.lowercase()?.takeIf { it.isNotEmpty() }
            if (latin == null) {
                noLatin += row
            } else {
                byLatin.getOrPut(latin) { mutableListOf() } += row
            }
        }

        // 2. 同中文名的组（以及没有学名、只能按中文名合并的行）再合一轮
        val byName = LinkedHashMap<String, MutableList<LifeSpeciesSourceRow>>()
        for (group in byLatin.values) {
            byName.getOrPut(group.first().taxonName.trim()) { mutableListOf() } += group
        }
        for (row in noLatin) {
            byName.getOrPut(row.taxonName.trim()) { mutableListOf() } += row
        }
        return byName
    }

    private class GroupSummary(
        val latinName: String?,
        val firstSeenTime: String?,
        val firstSeenLocation: String?,
        val recordCount: Int
    )

    private fun summarize(rowsOfSpecies: List<LifeSpeciesSourceRow>): GroupSummary {
        var latinName: String? = null
        var firstSeenTime: String? = null
        var firstSeenLocation: String? = null
        var recordCount = 0
        for (row in rowsOfSpecies) {
            if (latinName == null && !row.latinName.isNullOrBlank()) latinName = row.latinName
            recordCount += row.recordCount
            val time = row.firstSeenTime?.takeIf { it.isNotBlank() }
            if (time != null && (firstSeenTime == null || time < firstSeenTime)) {
                firstSeenTime = time
                firstSeenLocation = row.firstSeenLocation
            }
        }
        return GroupSummary(latinName, firstSeenTime, firstSeenLocation, recordCount)
    }

    /** 本地名录匹配：先按中文名、再按学名 */
    private fun findLocal(
        localSpecies: List<BirdSpeciesEntity>,
        taxonName: String,
        latinName: String?
    ): BirdSpeciesEntity? {
        val byName = localSpecies.firstOrNull { it.chineseName == taxonName }
        if (byName != null) return byName
        val latin = latinName?.trim()?.lowercase() ?: return null
        return localSpecies.firstOrNull { it.scientificName.trim().lowercase() == latin }
    }
}
