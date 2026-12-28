package cn.cyber_nest.pica.feature.lifelist

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * 生涯鸟种页的筛选与搜索（纯逻辑）。
 */
class LifeSpeciesFilteringTest {

    private fun row(
        name: String,
        latin: String = "",
        firstSeen: String? = null,
        protection: String? = null,
        pinyin: String = "",
        abbr: String = "",
        count: Int = 1
    ) = LifeSpeciesRow(
        taxonName = name,
        latinName = latin.ifBlank { null },
        firstSeenTime = firstSeen,
        firstSeenLocation = null,
        recordCount = count,
        protectionLevel = protection,
        pinyin = pinyin,
        pinyinAbbr = abbr,
    )

    private val rows = listOf(
        row("白鹭", "Egretta garzetta", "2023-05-01 08:00", "三有", pinyin = "bailu", abbr = "bl"),
        row("苍鹭", "Ardea cinerea", "2024-06-10 07:00", "国家二级", pinyin = "canglu", abbr = "cl"),
        row("树麻雀", "Passer montanus", "2025-09-02 06:30", "三有", pinyin = "shumaque", abbr = "smq"),
        row("无日期鸟", "Testus nullus", null, null),
    )

    @Test
    fun noFilter_returnsAll_sortedByFirstSeenDesc() {
        val result = LifeSpeciesFiltering.apply(rows, LifeSpeciesFilter())
        assertEquals(4, result.size)
        // 有时间的倒序在前，没时间的排最后
        assertEquals(listOf("树麻雀", "苍鹭", "白鹭", "无日期鸟"), result.map { it.taxonName })
    }

    @Test
    fun yearFilter_keepsOnlyThatYear() {
        val result = LifeSpeciesFiltering.apply(rows, LifeSpeciesFilter(year = "2024"))
        assertEquals(listOf("苍鹭"), result.map { it.taxonName })
    }

    @Test
    fun protectionFilter_normalizesLevels() {
        val result = LifeSpeciesFiltering.apply(rows, LifeSpeciesFilter(protection = "三有"))
        assertEquals(listOf("树麻雀", "白鹭"), result.map { it.taxonName })
    }

    @Test
    fun search_matchesNameLatinPinyinAndAbbr() {
        assertEquals(listOf("苍鹭"), LifeSpeciesFiltering.apply(rows, LifeSpeciesFilter(query = "苍")).map { it.taxonName })
        assertEquals(listOf("苍鹭"), LifeSpeciesFiltering.apply(rows, LifeSpeciesFilter(query = "ardea")).map { it.taxonName })
        assertEquals(listOf("白鹭"), LifeSpeciesFiltering.apply(rows, LifeSpeciesFilter(query = "bailu")).map { it.taxonName })
        assertEquals(listOf("白鹭"), LifeSpeciesFiltering.apply(rows, LifeSpeciesFilter(query = "bl")).map { it.taxonName })
    }

    @Test
    fun searchAndFilter_combine() {
        val result = LifeSpeciesFiltering.apply(
            rows,
            LifeSpeciesFilter(query = "鹭", year = "2023", protection = "三有")
        )
        assertEquals(listOf("白鹭"), result.map { it.taxonName })
    }

    @Test
    fun availableYears_descendingAndDistinct() {
        assertEquals(listOf("2025", "2024", "2023"), LifeSpeciesFiltering.availableYears(rows))
    }

    @Test
    fun firstSeenYearAndDate() {
        assertEquals("2024", rows[1].firstSeenYear)
        assertEquals("2024-06-10", rows[1].firstSeenDate)
        assertNull(rows[3].firstSeenYear)
    }
}
