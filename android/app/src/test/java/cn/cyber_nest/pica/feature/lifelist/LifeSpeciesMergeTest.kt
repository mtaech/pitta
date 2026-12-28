package cn.cyber_nest.pica.feature.lifelist

import cn.cyber_nest.pica.core.database.dao.ObservationWithSpecies
import cn.cyber_nest.pica.core.database.entity.BirdReportRecordEntity
import cn.cyber_nest.pica.core.database.entity.BirdReportSpeciesEntity
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.feature.lifelist.ui.mergedLifeSummaryOf
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * 生涯鸟种两源合并的纯函数行为：
 * 学名优先合并、中文名兜底、首见时间取两源最早、条数合计、本地独有种不丢。
 */
class LifeSpeciesMergeTest {

    private fun localSpecies(
        id: Int, zh: String, latin: String,
        protection: String = "三有", pinyin: String = "maque", abbr: String = "mq"
    ) = BirdSpeciesEntity(
        id = id, chineseName = zh, pinyin = pinyin, pinyinAbbr = abbr,
        scientificName = latin, englishName = "", orderName = "雀形目",
        familyName = "雀科", genusName = "", protectionLevel = protection,
        iucnStatus = "LC", habit = "", description = ""
    )

    private fun row(
        source: String, zh: String, latin: String?,
        firstSeen: String? = null, location: String? = null, count: Int = 1,
        birdCount: Int? = null
    ) = LifeSpeciesSourceRow(
        source = source, taxonName = zh, latinName = latin,
        firstSeenTime = firstSeen, firstSeenLocation = location,
        recordCount = count, birdCount = birdCount
    )

    private fun observation(
        id: Long, speciesId: Int, zh: String, latin: String,
        timestamp: Long, location: String? = null
    ) = ObservationWithSpecies(
        id = id, tripId = null, speciesId = speciesId,
        speciesChineseName = zh, speciesScientificName = latin,
        orderName = "雀形目", familyName = "雀科", protectionLevel = "三有",
        count = 1, timestamp = timestamp, latitude = 40.0, longitude = 116.0,
        altitude = null, locationName = location, photoUris = emptyList(),
        notes = null, isLifeFirst = false
    )

    @Test
    fun mergesSameSpeciesAcrossSourcesByLatin() {
        val rows = listOf(
            row("birdreport", "震旦鸦雀", "Paradoxornis heudei", "2024-11-02 08:10", "南汇东滩", 5),
            row("local", "震旦鸦雀", "Paradoxornis heudei", "2025-03-18 07:30", "奥林匹克森林公园", 2)
        )

        val merged = LifeSpeciesMerge.merge(rows, emptyList())

        assertEquals(1, merged.size)
        val only = merged.first()
        assertEquals("震旦鸦雀", only.taxonName)
        assertEquals("Paradoxornis heudei", only.latinName)
        // 首见取两源更早的那条，地点跟人走
        assertEquals("2024-11-02 08:10", only.firstSeenTime)
        assertEquals("南汇东滩", only.firstSeenLocation)
        // 条数是两源合计
        assertEquals(7, only.recordCount)
    }

    @Test
    fun keepsLocalOnlySpecies() {
        val rows = listOf(
            row("local", "红喉歌鸲", "Calliope calliope", "2025-04-01 06:40", "沙河", 1)
        )
        val local = listOf(localSpecies(1, "红喉歌鸲", "Calliope calliope", protection = "国家二级"))

        val merged = LifeSpeciesMerge.merge(rows, local)

        assertEquals(1, merged.size)
        val only = merged.first()
        assertEquals("红喉歌鸲", only.taxonName)
        assertEquals("国家二级", only.protectionLevel)
        assertEquals("2025-04-01 06:40", only.firstSeenTime)
        assertEquals("沙河", only.firstSeenLocation)
    }

    @Test
    fun mergesByChineseNameWhenLatinMissingOnOneSide() {
        val rows = listOf(
            // 记录中心没给学名；本地有学名——按中文名合并，学名取非空的那份
            row("birdreport", "东亚石䳭", null, "2023-10-05 09:00", "野鸭湖", 3),
            row("local", "东亚石䳭", "Saxicola stejnegeri", "2024-10-12 10:20", "沙河", 1)
        )

        val merged = LifeSpeciesMerge.merge(rows, emptyList())

        assertEquals(1, merged.size)
        assertEquals("Saxicola stejnegeri", merged.first().latinName)
        assertEquals("2023-10-05 09:00", merged.first().firstSeenTime)
        assertEquals(4, merged.first().recordCount)
    }

    @Test
    fun mergesByChineseNameWhenLatinDisagrees() {
        // 郑四与记录中心对拆分种学名不一致：中文名是第二把钥匙
        val rows = listOf(
            row("birdreport", "四川林鸮", "Strix davidi", "2024-05-04 21:00", "九寨沟", 1),
            row("local", "四川林鸮", "Strix nivicolum", "2024-06-01 22:00", "若尔盖", 1)
        )

        val merged = LifeSpeciesMerge.merge(rows, emptyList())

        assertEquals(1, merged.size)
        assertEquals("Strix davidi", merged.first().latinName) // 学名取先出现的（birdreport 优先）
    }

    @Test
    fun noFirstSeenWhenBothSidesHaveNoTime() {
        val rows = listOf(
            row("birdreport", "白鹭", "Ardea alba", null, null, 2),
            row("local", "白鹭", null, null, null, 1)
        )

        val merged = LifeSpeciesMerge.merge(rows, emptyList())

        assertEquals(1, merged.size)
        assertNull(merged.first().firstSeenTime)
        assertNull(merged.first().firstSeenLocation)
        assertEquals(3, merged.first().recordCount)
    }

    @Test
    fun enrichesPinyinAndProtectionFromLocalCatalog() {
        val rows = listOf(
            row("birdreport", "麻雀", "Passer montanus", "2020-01-01 08:00", "小区", 10)
        )
        val local = listOf(
            localSpecies(7, "麻雀", "Passer montanus", protection = "常见", pinyin = "ma que", abbr = "mq")
        )

        val merged = LifeSpeciesMerge.merge(rows, local)

        val only = merged.first()
        assertEquals("常见", only.protectionLevel)
        assertEquals("ma que", only.pinyin)
        assertEquals("mq", only.pinyinAbbr)
    }

    @Test
    fun localRowsAggregatePerSpeciesWithEarliestRecord() {
        val observations = listOf(
            observation(1, 3, "燕隼", "Falco subbuteo", 1_700_000_000_000, "百望山"),
            observation(2, 3, "燕隼", "Falco subbuteo", 1_600_000_000_000, "沙河"), // 更早
            observation(3, 4, "红隼", "Falco tinnunculus", 1_500_000_000_000, null)
        )

        val rows = LifeSpeciesMerge.localRows(observations)

        assertEquals(2, rows.size)
        val hobby = rows.first { it.taxonName == "燕隼" }
        assertEquals(2, hobby.recordCount)
        assertEquals(2, hobby.birdCount) // 每条 count=1，合计 2
        assertEquals("沙河", hobby.firstSeenLocation) // 首见地点取最早那条的
        // 1_600_000_000_000 = 2020-09-13（UTC），按设备时区格式化后年份日期不变时区差仅小时
        assertEquals(true, hobby.firstSeenTime!!.startsWith("2020-09-13"))
        val kestrel = rows.first { it.taxonName == "红隼" }
        assertNull(kestrel.firstSeenLocation)
        assertEquals(1, kestrel.recordCount)
    }

    @Test
    fun mergeEntriesCombinesCountsSourcesAndBirdTotals() {
        val rows = listOf(
            // 两源都记过：本地 2 条共 5 只；记录中心 3 条，只数在 totals 里（7 只）
            row("birdreport", "震旦鸦雀", "Paradoxornis heudei", "2024-11-02 08:10", "南汇东滩", 3),
            row("local", "震旦鸦雀", "Paradoxornis heudei", "2025-03-18 07:30", "奥林匹克森林公园", 2, birdCount = 5),
            // 只有记录中心记过：只数缺失（totals 没有该种）→ totalBirds 为 null
            row("birdreport", "白腿小隼", "Ictinia... leucopsis", "2023-01-05 09:00", "婺源", 1)
        )
        val local = listOf(
            localSpecies(1, "震旦鸦雀", "Paradoxornis heudei", protection = "国家二级"),
            localSpecies(2, "白腿小隼", "Ficedula leucopsis", protection = "国家二级")
        )
        val totals = mapOf("震旦鸦雀" to 7)

        val entries = LifeSpeciesMerge.mergeEntries(rows, local, totals)

        assertEquals(2, entries.size)
        val reed = entries.first { it.taxonName == "震旦鸦雀" }
        assertEquals(5, reed.sightingCount)                       // 3 + 2
        assertEquals(12, reed.totalBirds)                         // 本地 5 + 记录中心 7
        assertEquals(setOf("birdreport", "local"), reed.sources)
        assertEquals("雀科", reed.familyName)                     // 本地名录接上科名
        assertEquals("国家二级", reed.protectionLevel)
        assertEquals("2024-11-02 08:10", reed.firstSeenTime)
        assertEquals("南汇东滩", reed.firstSeenLocation)
        // 白腿小隼：学名乱写对不上本地名录，但中文名对上了 → 保护级别仍能补上
        val falconet = entries.first { it.taxonName == "白腿小隼" }
        assertEquals(setOf("birdreport"), falconet.sources)
        assertNull(falconet.totalBirds)                           // 只数两处都没有
        assertEquals("国家二级", falconet.protectionLevel)
    }

    @Test
    fun birdReportRowsPassFieldsThrough() {
        val species = BirdReportSpeciesEntity(
            id = 1, taxonName = "震旦鸦雀", latinName = "Paradoxornis heudei",
            taxonId = 123, plumeSpeciesId = 55,
            firstSeenTime = "2024-11-02 08:10", firstSeenLocation = "南汇东滩",
            recordCount = 5
        )

        val rows = LifeSpeciesMerge.birdReportRows(listOf(species))

        val only = rows.single()
        assertEquals("birdreport", only.source)
        assertEquals("震旦鸦雀", only.taxonName)
        assertEquals("Paradoxornis heudei", only.latinName)
        assertEquals("2024-11-02 08:10", only.firstSeenTime)
        assertEquals("南汇东滩", only.firstSeenLocation)
        assertEquals(5, only.recordCount)
    }

    @Test
    fun assignLiferNumbersOrdersChronologicallyAndSkipsMissingTimes() {
        val entries = listOf(
            MergedLifeListEntry(
                taxonName = "树麻雀",
                latinName = "Passer montanus",
                protectionLevel = "常见",
                familyName = "雀科",
                firstSeenTime = "2025-05-01 08:00",
                firstSeenLocation = "公园",
                sightingCount = 2,
                totalBirds = 10,
                sources = setOf("local")
            ),
            MergedLifeListEntry(
                taxonName = "白鹭",
                latinName = "Egretta garzetta",
                protectionLevel = "三有",
                familyName = "鹭科",
                firstSeenTime = "2023-04-10 07:30",
                firstSeenLocation = "湿地",
                sightingCount = 1,
                totalBirds = 3,
                sources = setOf("birdreport")
            ),
            MergedLifeListEntry(
                taxonName = "无日期鸟",
                latinName = null,
                protectionLevel = null,
                familyName = null,
                firstSeenTime = null,
                firstSeenLocation = null,
                sightingCount = 1,
                totalBirds = null,
                sources = setOf("birdreport")
            )
        )

        val numbered = LifeSpeciesMerge.assignLiferNumbers(entries)

        assertEquals(2, numbered[0].liferNumber) // 树麻雀更晚
        assertEquals(1, numbered[1].liferNumber) // 白鹭最早
        assertNull(numbered[2].liferNumber)      // 无时间不编号
    }

    @Test
    fun mergeSightingsCombinesBirdReportAndLocalObservationsSortedDesc() {
        val brRecords = listOf(
            BirdReportRecordEntity(
                id = 10L,
                taxonName = "震旦鸦雀",
                latinName = "Paradoxornis heudei",
                startTime = "2024-11-02 08:10",
                pointName = "南汇东滩",
                cityName = "上海市",
                taxonCount = 4
            )
        )
        val localObs = listOf(
            observation(20L, 1, "震旦鸦雀", "Paradoxornis heudei", 1_750_000_000_000, "崇明东滩"),
            observation(21L, 2, "红隼", "Falco tinnunculus", 1_750_000_100_000, "野鸭湖")
        )

        val sightings = LifeSpeciesMerge.mergeSightings(
            birdReportRecords = brRecords,
            localObservations = localObs,
            taxonName = "震旦鸦雀",
            latinName = "Paradoxornis heudei"
        )

        assertEquals(2, sightings.size)
        // 1_750_000_000_000 = 2025 年，倒序排在 2024-11-02 之前
        assertEquals("local", sightings[0].source)
        assertEquals("崇明东滩", sightings[0].location)
        assertEquals("birdreport", sightings[1].source)
        assertEquals("南汇东滩 上海市", sightings[1].location)
        assertEquals(4, sightings[1].count)
    }

    @Test
    fun mergedLifeSummaryComputesFamiliesProtectionBreakdownAndCoverage() {
        val entries = listOf(
            MergedLifeListEntry(
                taxonName = "黑鹳",
                latinName = "Ciconia nigra",
                protectionLevel = "国家一级",
                familyName = "鹳科",
                orderName = "鹳形目",
                firstSeenTime = "2026-01-12 09:00",
                firstSeenLocation = "拒马河",
                sightingCount = 2,
                totalBirds = 3,
                sources = setOf("birdreport")
            ),
            MergedLifeListEntry(
                taxonName = "白琵鹭",
                latinName = "Platalea leucorodia",
                protectionLevel = "国家二级",
                familyName = "鹮科",
                orderName = "鹈形目",
                firstSeenTime = "2025-11-03 10:00",
                firstSeenLocation = "东滩",
                sightingCount = 3,
                totalBirds = 8,
                sources = setOf("local")
            ),
            MergedLifeListEntry(
                taxonName = "白鹭",
                latinName = "Egretta garzetta",
                protectionLevel = "三有",
                familyName = "鹭科",
                orderName = "鹈形目",
                firstSeenTime = "2026-02-01 07:00",
                firstSeenLocation = "玄武湖",
                sightingCount = 5,
                totalBirds = 12,
                sources = setOf("local", "birdreport")
            )
        )

        val summary = mergedLifeSummaryOf(
            entries = entries,
            catalogTotalCount = 1500,
            currentYear = "2026"
        )

        assertEquals(3, summary.speciesCount)
        assertEquals(10, summary.sightingCount)
        assertEquals(3, summary.protectedCount)
        assertEquals(1, summary.firstClassCount)
        assertEquals(1, summary.secondClassCount)
        assertEquals(1, summary.threeHasCount)
        assertEquals(3, summary.familyCount)
        assertEquals(2, summary.orderCount)
        assertEquals(2, summary.thisYearNewCount)
        assertEquals("2025-11-03", summary.firstSeenDate)
        assertEquals(0.002f, summary.coverageFraction, 0.0001f)
    }

    @Test
    fun countDistinctSpeciesInYearComputesTrueUnionAcrossSources() {
        val utc = java.time.ZoneOffset.UTC
        val ts2026Mar = java.time.ZonedDateTime.of(2026, 3, 10, 8, 0, 0, 0, utc).toInstant().toEpochMilli()
        val ts2026Apr = java.time.ZonedDateTime.of(2026, 4, 15, 7, 30, 0, 0, utc).toInstant().toEpochMilli()
        val ts2025Dec = java.time.ZonedDateTime.of(2025, 12, 20, 9, 0, 0, 0, utc).toInstant().toEpochMilli()

        val localObs = listOf(
            // 2026 本地独有
            observation(1L, 10, "红喉歌鸲", "Calliope calliope", ts2026Mar, "沙河"),
            // 2026 与记录中心重复（仅大小写/空格差异）
            observation(2L, 11, "震旦鸦雀", "paradoxornis heudei", ts2026Apr, "奥森"),
            // 2025 往年记录，不应计入 2026
            observation(3L, 12, "白鹭", "Egretta garzetta", ts2025Dec, "野鸭湖")
        )
        val brRecords = listOf(
            // 2026 与本地重复（学名相同）
            BirdReportRecordEntity(
                taxonName = "震旦鸦雀",
                latinName = "Paradoxornis heudei",
                startTime = "2026-02-11 08:00"
            ),
            // 2026 记录中心独有
            BirdReportRecordEntity(
                taxonName = "黑鹳",
                latinName = "Ciconia nigra",
                startTime = "2026-01-12 09:00"
            ),
            // 2026 记录中心独有（无学名）
            BirdReportRecordEntity(
                taxonName = "白琵鹭",
                latinName = null,
                startTime = "2026-05-01 10:00"
            ),
            // 2025 往年记录
            BirdReportRecordEntity(
                taxonName = "树麻雀",
                latinName = "Passer montanus",
                startTime = "2025-11-01 07:00"
            )
        )

        // 本地 2 种 ∪ 记录中心 3 种，重复 1 种（震旦鸦雀）→ 真并集为 4（而非 maxOf(2,3)=3）
        val count2026 = LifeSpeciesMerge.countDistinctSpeciesInYear(
            localObservations = localObs,
            birdReportRecords = brRecords,
            year = 2026,
            zoneId = utc
        )
        assertEquals(4, count2026)

        val count2025 = LifeSpeciesMerge.countDistinctSpeciesInYear(
            localObservations = localObs,
            birdReportRecords = brRecords,
            year = 2025,
            zoneId = utc
        )
        assertEquals(2, count2025)
    }
}
