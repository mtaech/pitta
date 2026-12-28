package cn.cyber_nest.pica.core.region

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/**
 * 地区库的纯逻辑单测：行政区划树解析 + 市/省两级并集归并。
 */
class RegionLibraryTest {

    private val regionsJson = """
        [
          {
            "code": "110000", "name": "北京市",
            "cities": [
              {
                "code": "110100", "name": "北京市",
                "districts": [
                  { "code": "110101", "name": "东城区" },
                  { "code": "110102", "name": "西城区" }
                ]
              }
            ]
          },
          {
            "code": "440000", "name": "广东省",
            "cities": [
              {
                "code": "440100", "name": "广州市",
                "districts": [ { "code": "440103", "name": "荔湾区" } ]
              },
              {
                "code": "441900", "name": "东莞市",
                "districts": []
              }
            ]
          }
        ]
    """.trimIndent()

    private val speciesJson = """
        {
          "districts": {
            "110101": [1, 2, 3],
            "110102": [2, 4],
            "440103": [5]
          },
          "cities": {
            "441900": [6, 7]
          },
          "provinces": {
            "440000": [8]
          }
        }
    """.trimIndent()

    private val monthsJson = """
        {
          "1": [10, 0, 0, 0, 30, 0, 0, 0, 0, 0, 0, 0],
          "2": [0, 0, 0, 0, 20, 0, 0, 0, 0, 0, 0, 0],
          "3": [5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        }
    """.trimIndent()

    @Before
    fun setUp() {
        RegionLibrary.loadFromJson(regionsJson, speciesJson, monthsJson)
    }

    @Test
    fun parsesRegionTree() {
        assertEquals(2, RegionLibrary.provinces().size)
        assertEquals("北京市", RegionLibrary.provinces()[0].name)
        assertEquals("北京市", RegionLibrary.provinces()[0].children[0].name)
        assertEquals("东城区", RegionLibrary.provinces()[0].children[0].children[0].name)
        assertEquals(1, RegionLibrary.citiesOf("110000").size)
        assertEquals(2, RegionLibrary.countiesOf("110100").size)
        assertEquals(0, RegionLibrary.countiesOf("441900").size)
    }

    @Test
    fun districtReturnsOwnSpecies() {
        assertEquals(setOf(1, 2, 3), RegionLibrary.speciesIdsOf("110101"))
        assertEquals(setOf(2, 4), RegionLibrary.speciesIdsOf("110102"))
        assertEquals(3, RegionLibrary.speciesCountOf("110101"))
    }

    @Test
    fun cityUnionsItsDistricts() {
        // 北京市（市本级无直挂数据）= 东城区 ∪ 西城区
        assertEquals(setOf(1, 2, 3, 4), RegionLibrary.speciesIdsOf("110100"))
        assertEquals(4, RegionLibrary.speciesCountOf("110100"))
    }

    @Test
    fun provinceUnionsAllCitiesAndDirectRows() {
        // 广东省 = 直挂(8) ∪ 广州市(5) ∪ 东莞市(6,7)
        assertEquals(setOf(5, 6, 7, 8), RegionLibrary.speciesIdsOf("440000"))
        assertEquals(4, RegionLibrary.speciesCountOf("440000"))
    }

    @Test
    fun cityWithNoDistrictsKeepsCityLevelRows() {
        assertEquals(setOf(6, 7), RegionLibrary.speciesIdsOf("441900"))
    }

    @Test
    fun unknownCodeIsNull() {
        assertNull(RegionLibrary.speciesIdsOf("999999"))
        assertEquals(0, RegionLibrary.speciesCountOf("999999"))
    }

    @Test
    fun nameLookupWorksForAllLevels() {
        assertEquals("北京市", RegionLibrary.nameOf("110000"))
        assertEquals("北京市", RegionLibrary.nameOf("110100"))
        assertEquals("东城区", RegionLibrary.nameOf("110101"))
        assertEquals("东莞市", RegionLibrary.nameOf("441900"))
        assertNull(RegionLibrary.nameOf("999999"))
    }

    @Test
    fun cityNodeCountsMatchCounties() {
        val beijing = RegionLibrary.citiesOf("110000")
        assertEquals(1, beijing.size)
        assertEquals("110100", beijing[0].code)
    }

    @Test
    fun namesOfBuildsDisplayPath() {
        // 离线定位解析出的 adcode → 一句能显示的地名，省市同名时自动去重
        assertEquals(listOf("北京市", "东城区"), RegionLibrary.namesOf("110101"))
        assertEquals(listOf("广东省", "广州市", "荔湾区"), RegionLibrary.namesOf("440103"))
        assertEquals(listOf("广东省", "东莞市"), RegionLibrary.namesOf("441900"))
        assertEquals(listOf("北京市"), RegionLibrary.namesOf("110000"))
        assertTrue(RegionLibrary.namesOf("999999").isEmpty())
    }

    @Test
    fun monthsAreAggregatedFromSpeciesProfiles() {
        // 月份视图由 per-species 剖面汇总而来：1 月 = 种1(10) + 种3(5)
        assertEquals((1..12).map { "%02d".format(it) }, RegionLibrary.months())
        assertEquals(setOf(1, 3), RegionLibrary.monthSpeciesIds("01"))
        assertEquals(15, RegionLibrary.monthRecordCount("01"))
        assertEquals(setOf(1, 2), RegionLibrary.monthSpeciesIds("05"))
        assertEquals(50, RegionLibrary.monthRecordCount("05"))
        assertEquals(2, RegionLibrary.monthSpeciesCount("05"))
        // 没有任何记录的月份：种集为空，而不是 null（VM 会把两者都当“筛不到”处理）
        assertTrue(RegionLibrary.monthSpeciesIds("07").orEmpty().isEmpty())
        assertEquals(0, RegionLibrary.monthSpeciesCount("07"))
    }

    @Test
    fun monthHeatFollowsRecordCounts() {
        val heat = RegionLibrary.monthHeat()
        assertEquals(12, heat.size)
        assertEquals("01" to 15, heat[0])
        assertEquals("05" to 50, heat[4])
        assertEquals("12" to 0, heat[11])
    }

    @Test
    fun speciesProfileIsTwelveMonths() {
        // 候鸟的“几月有”全在这份剖面里：种1 只在一月和五月有记录
        assertEquals(listOf(10, 0, 0, 0, 30, 0, 0, 0, 0, 0, 0, 0), RegionLibrary.speciesMonthRecords(1))
        assertEquals(listOf(5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0), RegionLibrary.speciesMonthRecords(3))
        assertTrue("没有月度数据的种应返回空列表", RegionLibrary.speciesMonthRecords(999).isEmpty())
    }

    @Test
    fun monthsAbsentMeansNoMonthData() {
        // 旧数据（无 species_months.json）不应拦住地区筛选
        RegionLibrary.loadFromJson(regionsJson, speciesJson)
        assertTrue(RegionLibrary.months().isEmpty())
        assertTrue(RegionLibrary.monthHeat().isEmpty())
        assertEquals(setOf(1, 2, 3), RegionLibrary.speciesIdsOf("110101"))
    }

    @Test
    fun namesOfSkipsPlaceholderLevels() {
        // 港澳的伪市级叫「省直辖县级行政区」，不该出现在地名里
        RegionLibrary.loadFromJson(
            """[{"code":"810000","name":"香港","cities":[{"code":"8100","name":"省直辖县级行政区","districts":[{"code":"810101","name":"中西区"}]}]}]""",
            speciesJson,
        )
        assertEquals(listOf("香港", "中西区"), RegionLibrary.namesOf("810101"))
    }
}
