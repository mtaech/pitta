package cn.cyber_nest.pica.core.birdreport

import cn.cyber_nest.pica.core.database.dao.ObservationWithSpecies
import cn.cyber_nest.pica.core.database.entity.BirdReportRecordEntity
import org.junit.Assert.assertEquals
import org.junit.Test
import java.time.ZoneOffset
import java.time.ZonedDateTime

/**
 * 个人鸟种数据聚合的口径测试，用例对齐 bird_report_import README 里的语义与抽查样例：
 *  - 物种唯一键 = 拉丁名（珠颈斑鸠两套编号并成一个种）；拉丁名缺失退回中文名；
 *  - 全空地点归「未知」；直辖市省市同名只显示一次；
 *  - 归月 = startTime 前 7 位；无时间记录不进月度表；
 *  - 区县按记录条数倒序，年月按时间正序。
 */
class PersonalSpeciesQueryTest {

    private fun record(
        taxonName: String,
        latinName: String? = null,
        startTime: String? = null,
        province: String? = null,
        city: String? = null,
        district: String? = null,
        count: Int = 1,
    ) = BirdReportRecordEntity(
        taxonName = taxonName,
        latinName = latinName,
        startTime = startTime,
        provinceName = province,
        cityName = city,
        districtName = district,
        taxonCount = count,
    )

    @Test
    fun mergesSameLatinWithDifferentTaxonNames() {
        // README：珠颈斑鸠同时是 452 和 4148，拉丁名都是 Spilopelia chinensis，按拉丁名只算一个种
        val stats = PersonalSpeciesQuery.aggregate(
            listOf(
                record("珠颈斑鸠", "Spilopelia chinensis", "2024-10-05 08:00", "上海市", "上海市", "浦东新区"),
                record("珠颈斑鸠（新编）", "Spilopelia chinensis", "2024-10-06 09:00", "上海市", "上海市", "浦东新区", count = 2),
            )
        )

        val county = stats.counties.single()
        assertEquals("上海市 浦东新区", county.label)
        assertEquals("种数按拉丁名去重", 1, county.speciesCount)
        assertEquals(2, county.recordCount)
        assertEquals(3, county.species.single().birdCount)
        // 展示名取最早一条的中文名
        assertEquals("珠颈斑鸠", county.species.single().displayName)
    }

    @Test
    fun mergesRecordsWithAndWithoutLatinName() {
        // 个人数据的常见情况：同一物种早年记录没写拉丁名、近年写了。
        // 源脚本按行取键（lat or name）会把它们拆成两个种；这里靠「同一条记录的中文名
        // 与拉丁名互为别名」并查集归并，拉丁名优先的口径不变。
        val stats = PersonalSpeciesQuery.aggregate(
            listOf(
                record("麻雀", null, "2024-03-01 07:00", "北京市", "北京市", "海淀区"),
                record("麻雀", "Passer montanus", "2024-03-02 07:30", "北京市", "北京市", "海淀区"),
            )
        )

        assertEquals("缺拉丁名的记录与有拉丁名的记录归成一个种", 1, stats.counties.single().speciesCount)
    }

    @Test
    fun blankLocationGoesToUnknownCounty() {
        val stats = PersonalSpeciesQuery.aggregate(
            listOf(record("麻雀", "Passer montanus", "2024-03-01 07:00"))
        )

        val unknown = stats.counties.single()
        assertEquals("未知", unknown.label)
        assertEquals(null, unknown.province)
        assertEquals(1, unknown.speciesCount)
    }

    @Test
    fun municipalityDuplicateLevelsAreCollapsed() {
        val stats = PersonalSpeciesQuery.aggregate(
            listOf(record("白头鹎", "Pycnonotus sinensis", "2024-05-01 06:00", "北京市", "北京市", "东城区"))
        )

        assertEquals("北京市 东城区", stats.counties.single().label)
    }

    @Test
    fun monthUsesStartTimePrefixOnly() {
        val stats = PersonalSpeciesQuery.aggregate(
            listOf(
                record("麻雀", "Passer montanus", "2024-05-12 09:15", "上海市", "上海市", "浦东新区"),
                // 跨月报告按起始时间归月（README：一律按观测时间_起始归月）
                record("家燕", "Hirundo rustica", "2024-04-30 22:00", "上海市", "上海市", "浦东新区"),
            )
        )

        assertEquals(listOf("2024-04", "2024-05"), stats.months.map { it.yearMonth })
        assertEquals(1, stats.months[0].speciesCount)
        assertEquals(1, stats.months[1].speciesCount)
    }

    @Test
    fun recordsWithoutTimeStayOutOfMonthTable() {
        val stats = PersonalSpeciesQuery.aggregate(
            listOf(
                record("麻雀", "Passer montanus", "2024-05-12 09:15", "上海市", "上海市", "浦东新区"),
                record("喜鹊", "Pica pica", null, "上海市", "上海市", "浦东新区"),
                record("乌鸫", "Turdus mandarinus", "", "上海市", "上海市", "浦东新区"),
            )
        )

        assertEquals(1, stats.months.size)
        assertEquals("有时间的记录才归月", 1, stats.months.single().recordCount)
        assertEquals("无时间记录单独计数", 2, stats.recordsWithoutTime)
        // 区县表不受时间缺失影响
        assertEquals(3, stats.counties.single().recordCount)
    }

    @Test
    fun countiesSortByRecordCountMonthsByTime() {
        val stats = PersonalSpeciesQuery.aggregate(
            listOf(
                record("a", "la", "2023-01-01 08:00", "上海市", "上海市", "浦东新区"),
                record("b", "lb", "2023-02-01 08:00", "上海市", "上海市", "浦东新区"),
                record("c", "lc", "2023-03-01 08:00", "上海市", "上海市", "浦东新区"),
                record("d", "ld", "2023-04-01 08:00", "北京市", "北京市", "海淀区"),
                record("e", "le", "2024-01-01 08:00", "北京市", "北京市", "海淀区"),
            )
        )

        // 县级鸟种数汇总口径：记录条数倒序
        assertEquals(listOf("上海市 浦东新区", "北京市 海淀区"), stats.counties.map { it.label })
        // 月度汇总口径：年月正序（跨年也一样）
        assertEquals(listOf("2023-01", "2023-02", "2023-03", "2023-04", "2024-01"), stats.months.map { it.yearMonth })
    }

    @Test
    fun speciesRowsSortByRecordCountThenFirstSeen() {
        val stats = PersonalSpeciesQuery.aggregate(
            listOf(
                record("乌鸫", "Turdus mandarinus", "2024-01-05 08:00", "上海市", "上海市", "浦东新区"),
                record("麻雀", "Passer montanus", "2024-01-01 08:00", "上海市", "上海市", "浦东新区"),
                record("白头鹎", "Pycnonotus sinensis", "2024-01-02 08:00", "上海市", "上海市", "浦东新区"),
                record("喜鹊", "Pica pica", "2024-01-03 08:00", "上海市", "上海市", "浦东新区"),
            )
        )

        // 条数都是 1 时按首见时间正序
        assertEquals(
            listOf("麻雀", "白头鹎", "喜鹊", "乌鸫"),
            stats.counties.single().species.map { it.displayName }
        )
    }

    @Test
    fun emptyInputYieldsEmptyStats() {
        val stats = PersonalSpeciesQuery.aggregate(emptyList())
        assertEquals(0, stats.counties.size)
        assertEquals(0, stats.months.size)
        assertEquals(0, stats.recordsWithoutTime)
    }

    @Test
    fun includesLocalObservationsInMonthsAndRegionsWithOfflineLookupAndLocationNameFallback() {
        val utc = ZoneOffset.UTC
        val tsMay = ZonedDateTime.of(2026, 5, 10, 7, 30, 0, 0, utc).toInstant().toEpochMilli()
        val tsJun = ZonedDateTime.of(2026, 6, 3, 8, 15, 0, 0, utc).toInstant().toEpochMilli()

        val localObs = listOf(
            // 带坐标且离线区划命中的本地记录：应并入「北京市 东城区」并与记录中心去重
            ObservationWithSpecies(
                id = 1L, tripId = null, speciesId = 1,
                speciesChineseName = "白头鹎", speciesScientificName = "Pycnonotus sinensis",
                orderName = "雀形目", familyName = "鹎科", protectionLevel = "三有",
                count = 2, timestamp = tsMay, latitude = 39.92, longitude = 116.41,
                altitude = null, locationName = "天坛公园", photoUris = emptyList(),
                notes = null, isLifeFirst = false
            ),
            // 仅带手填地名（无坐标）的本地记录：应回退用 locationName 归类，且进入 2026-06 月份表
            ObservationWithSpecies(
                id = 2L, tripId = null, speciesId = 2,
                speciesChineseName = "红喉歌鸲", speciesScientificName = "Calliope calliope",
                orderName = "雀形目", familyName = "鹟科", protectionLevel = "国家二级",
                count = 1, timestamp = tsJun, latitude = 0.0, longitude = 0.0,
                altitude = null, locationName = "奥林匹克森林公园", photoUris = emptyList(),
                notes = null, isLifeFirst = true
            )
        )
        val brRecords = listOf(
            record("白头鹎", "Pycnonotus sinensis", "2026-05-01 06:00", "北京市", "北京市", "东城区", count = 3),
            record("麻雀", "Passer montanus", "2026-05-02 06:30", "北京市", "北京市", "东城区", count = 5),
        )

        val stats = PersonalSpeciesQuery.aggregate(
            records = brRecords,
            localObservations = localObs,
            zoneId = utc,
            regionResolver = { lat, lng ->
                if (lat > 39.0 && lng > 116.0) listOf("北京市", "东城区") else emptyList()
            }
        )

        // 区县：「北京市 东城区」合并记录中心 2 条 + 本地 1 条 = 3 条记录，白头鹎去重后仍为 2 种
        assertEquals(listOf("北京市 东城区", "奥林匹克森林公园"), stats.counties.map { it.label })
        val dongcheng = stats.counties[0]
        assertEquals(3, dongcheng.recordCount)
        assertEquals(2, dongcheng.speciesCount)
        assertEquals(5, dongcheng.species.first { it.displayName == "白头鹎" }.birdCount)

        val park = stats.counties[1]
        assertEquals(1, park.recordCount)
        assertEquals(1, park.speciesCount)

        // 月份：2026-05（合并两源）和 2026-06（本地独有）均出现
        assertEquals(listOf("2026-05", "2026-06"), stats.months.map { it.yearMonth })
        assertEquals(2, stats.months[0].speciesCount)
        assertEquals(3, stats.months[0].recordCount)
        assertEquals(1, stats.months[1].speciesCount)
        assertEquals(1, stats.months[1].recordCount)
    }
}
