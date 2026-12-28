package cn.cyber_nest.pica.core.birdreport

import cn.cyber_nest.pica.core.database.dao.ObservationWithSpecies
import cn.cyber_nest.pica.core.database.entity.BirdReportRecordEntity
import cn.cyber_nest.pica.core.region.DistrictBounds
import cn.cyber_nest.pica.core.region.RegionLibrary
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

/**
 * 个人鸟种数据查询：把记录中心原始记录与本地野外观测记录按 (区县 × 种)、(年月 × 种) 聚合。
 *
 * 口径逐条复刻 bird_report_import 的 county_species.py / month_species.py：
 *  - **物种唯一键以拉丁名为准**（源数据同一物种挂着两套编号，按编号数种会虚高），
 *    拉丁名缺失时退回中文名（源脚本 `lat.strip() or name.strip() or code` 同款）；
 *  - **区县 = 省/市/县名三元组**，全空归入「未知」一行（源脚本 fillna("未知") 同款）；
 *  - **归月取 startTime 前 7 位**，直接切字符串不解析日期；跨月报告一律按起始时间归月；
 *    没有观测时间的记录进不了月度表（源数据里无时间报告同样没有鸟种明细），单独计数；
 *  - 区县汇总按记录条数倒序（县级鸟种数汇总口径），年月按时间正序（鸟种月度汇总口径）。
 *
 * 与源脚本的两处有意差异（仅个人数据需要，不动上面的核心口径）：
 *  - 种的展示名取该维度里最早一条记录的中文名（源脚本取较小编号那条的元信息，个人数据没有编号可取）；
 *  - 额外带 birdCount（只数合计）：源脚本明确没做「个体数量」，这里只作展示补充，不参与种数。
 */
object PersonalSpeciesQuery {

    /** 一个物种在某个维度下的聚合行 */
    data class SpeciesRow(
        val displayName: String,
        val latinName: String?,
        val recordCount: Int,
        val birdCount: Int,
        val firstSeenTime: String?,
    )

    /** 区县级汇总：一行 = 我在一个区县看过的鸟 */
    data class CountyStat(
        val province: String?,
        val city: String?,
        val district: String?,
        /** 展示用：省 市 县（层级重名自动去重）；全空 = 未知 */
        val label: String,
        val speciesCount: Int,
        val recordCount: Int,
        val species: List<SpeciesRow>,
    )

    /** 年月级汇总：一行 = 我某个月（yyyy-MM）看过的鸟 */
    data class MonthStat(
        val yearMonth: String,
        val speciesCount: Int,
        val recordCount: Int,
        val species: List<SpeciesRow>,
    )

    data class Stats(
        val counties: List<CountyStat>,
        val months: List<MonthStat>,
        /** 没有观测时间、进不了月度表的记录条数 */
        val recordsWithoutTime: Int,
    )

    private const val UNKNOWN = "未知"
    private val TIME_FORMAT = DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm")

    /** 聚合中间态：物种键 → 累加器，同时累计记录条数 */
    private class Bucket(
        var province: String? = null,
        var city: String? = null,
        var district: String? = null,
    ) {
        val species = LinkedHashMap<String, MutableSpecies>()
        var records = 0
    }

    private class MutableSpecies {
        var displayName = ""
        var latinName: String? = null
        var recordCount = 0
        var birdCount = 0
        var firstSeenTime: String? = null
    }

    /** 物种唯一键：拉丁名优先（忽略大小写），空则退回中文名 */
    private fun speciesKeyOf(record: BirdReportRecordEntity): String {
        val latin = record.latinName?.trim()?.lowercase().orEmpty()
        return latin.ifEmpty { record.taxonName.trim() }
    }

    private fun defaultOfflineRegionLookup(latitude: Double, longitude: Double): List<String> {
        if (!DistrictBounds.isLoaded() || !RegionLibrary.isLoaded()) return emptyList()
        val code = DistrictBounds.locate(latitude, longitude) ?: return emptyList()
        return RegionLibrary.namesOf(code)
    }

    private fun localToRecord(
        obs: ObservationWithSpecies,
        zoneId: ZoneId,
        regionResolver: (Double, Double) -> List<String>,
    ): BirdReportRecordEntity {
        val regionNames = if (
            obs.latitude.isFinite() && obs.longitude.isFinite() &&
            (obs.latitude != 0.0 || obs.longitude != 0.0)
        ) {
            regionResolver(obs.latitude, obs.longitude)
        } else {
            emptyList()
        }

        val province: String?
        val city: String?
        val district: String?
        when {
            regionNames.size >= 3 -> {
                province = regionNames[0]
                city = regionNames[1]
                district = regionNames[2]
            }
            regionNames.size == 2 -> {
                province = regionNames[0]
                city = null
                district = regionNames[1]
            }
            regionNames.size == 1 -> {
                province = regionNames[0]
                city = null
                district = null
            }
            else -> {
                province = obs.locationName?.trim()?.takeIf { it.isNotEmpty() }
                city = null
                district = null
            }
        }

        val startTime = if (obs.timestamp > 0L) {
            TIME_FORMAT.format(Instant.ofEpochMilli(obs.timestamp).atZone(zoneId))
        } else {
            null
        }

        return BirdReportRecordEntity(
            taxonName = obs.speciesChineseName.trim(),
            latinName = obs.speciesScientificName.trim().takeIf { it.isNotEmpty() },
            startTime = startTime,
            provinceName = province,
            cityName = city,
            districtName = district,
            pointName = obs.locationName?.trim()?.takeIf { it.isNotEmpty() },
            taxonCount = obs.count.coerceAtLeast(1),
        )
    }

    fun aggregate(
        records: List<BirdReportRecordEntity>,
        localObservations: List<ObservationWithSpecies> = emptyList(),
        zoneId: ZoneId = ZoneId.systemDefault(),
        regionResolver: (Double, Double) -> List<String> = ::defaultOfflineRegionLookup,
    ): Stats {
        val combined = if (localObservations.isEmpty()) {
            records
        } else {
            ArrayList<BirdReportRecordEntity>(records.size + localObservations.size).apply {
                addAll(records)
                for (obs in localObservations) {
                    add(localToRecord(obs, zoneId, regionResolver))
                }
            }
        }

        // 并查集：把「同一物种的中文名键」和「拉丁名键」归并。
        // 源脚本按行取键（lat or name），站点级导出里一个种的拉丁名齐全所以没问题；
        // 个人数据同一物种常常有的记录带拉丁名、有的缺失，直接按行取键会拆成两个种，
        // 这里用「同一条记录的中文名与拉丁名互为别名」做合并，拉丁名优先的口径不变。
        val parent = HashMap<String, String>()

        fun find(key: String): String {
            var root = key
            while (true) {
                val next = parent.getOrPut(root) { root }
                if (next == root) break
                root = next
            }
            // 路径压缩
            var cur = key
            while (parent.getValue(cur) != cur) {
                val next = parent.getValue(cur)
                parent[cur] = root
                cur = next
            }
            return root
        }

        fun union(a: String, b: String) {
            val ra = find(a)
            val rb = find(b)
            if (ra != rb) parent[ra] = rb
        }

        for (record in combined) {
            val latin = record.latinName?.trim()?.lowercase().orEmpty()
            val name = record.taxonName.trim()
            if (latin.isNotEmpty() && name.isNotEmpty() && latin != name) {
                find(latin)
                find(name)
                union(latin, name)
            } else {
                find(latin.ifEmpty { name })
            }
        }

        val byCounty = LinkedHashMap<String, Bucket>()
        val byMonth = LinkedHashMap<String, Bucket>()
        var withoutTime = 0

        for (record in combined) {
            val key = find(speciesKeyOf(record))
            val province = record.provinceName?.trim()?.takeIf { it.isNotEmpty() }
            val city = record.cityName?.trim()?.takeIf { it.isNotEmpty() }
            val district = record.districtName?.trim()?.takeIf { it.isNotEmpty() }
            val label = listOfNotNull(province, city, district)
                .distinct() // 直辖市省市同名（北京市 北京市）只显示一次
                .joinToString(" ")
                .ifEmpty { UNKNOWN }

            byCounty.getOrPut(label) { Bucket(province, city, district) }.let { bucket ->
                if (bucket.province == null && province != null) bucket.province = province
                if (bucket.city == null && city != null) bucket.city = city
                if (bucket.district == null && district != null) bucket.district = district
                bucket.records++
                accumulate(bucket.species, key, record)
            }

            val start = record.startTime?.trim().orEmpty()
            if (start.length >= 7) {
                // 归月只切字符串：startTime 形如 "2024-05-12 09:15"，前 7 位即 "2024-05"
                val ym = start.take(7)
                byMonth.getOrPut(ym) { Bucket() }.let { bucket ->
                    bucket.records++
                    accumulate(bucket.species, key, record)
                }
            } else {
                withoutTime++
            }
        }

        val counties = byCounty.entries
            .map { (label, bucket) ->
                CountyStat(
                    province = bucket.province,
                    city = bucket.city,
                    district = bucket.district,
                    label = label,
                    speciesCount = bucket.species.size,
                    recordCount = bucket.records,
                    species = sortedSpecies(bucket),
                )
            }
            // 县级鸟种数汇总口径：记录条数倒序，同条数按名称排保证顺序稳定
            .sortedWith(compareByDescending<CountyStat> { it.recordCount }.thenBy { it.label })

        val months = byMonth.entries
            .map { (ym, bucket) ->
                MonthStat(
                    yearMonth = ym,
                    speciesCount = bucket.species.size,
                    recordCount = bucket.records,
                    species = sortedSpecies(bucket),
                )
            }
            // 月度汇总口径：按年月正序
            .sortedBy { it.yearMonth }

        return Stats(counties = counties, months = months, recordsWithoutTime = withoutTime)
    }

    private fun accumulate(
        species: LinkedHashMap<String, MutableSpecies>,
        key: String,
        record: BirdReportRecordEntity,
    ) {
        val name = record.taxonName.trim()
        val latin = record.latinName?.trim()?.takeIf { it.isNotEmpty() }
        val start = record.startTime?.trim().orEmpty()
        // 建行时先用首条记录定名，之后只有出现更早的观测时间才跟着换：
        // 无时间的记录不参与「更早」比较，多条无时间记录也不会互相覆盖
        val row = species.getOrPut(key) {
            MutableSpecies().also {
                it.displayName = name
                it.latinName = latin
            }
        }
        if (row.latinName == null) row.latinName = latin
        row.recordCount++
        row.birdCount += record.taxonCount.coerceAtLeast(1)
        if (start.isNotEmpty() && (row.firstSeenTime == null || start < row.firstSeenTime!!)) {
            row.firstSeenTime = start
            if (name.isNotEmpty()) row.displayName = name
        }
    }

    /** 种列表：记录条数倒序，同条数按首见时间正序（没时间的排最后） */
    private fun sortedSpecies(bucket: Bucket): List<SpeciesRow> =
        bucket.species.values
            .map { SpeciesRow(it.displayName, it.latinName, it.recordCount, it.birdCount, it.firstSeenTime) }
            .sortedWith(compareByDescending<SpeciesRow> { it.recordCount }.thenBy { it.firstSeenTime ?: "9999" })
}
