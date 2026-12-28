package cn.cyber_nest.pica.core.region

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.io.File

/**
 * 校验构建期生成的地区资产与内置名录的一致性，防止数据回归：
 *  - 每个 species_regions 里的区域码都必须真实存在于行政区划树
 *  - 每个鸟种 id 都必须在名录 id 范围内
 *  - 市/省两级的数据必须真的落在市/省码上（不允许区县码混入）
 */
class RegionDataAssetTest {

    private lateinit var regionsJson: String
    private lateinit var speciesJson: String
    private lateinit var monthsJson: String

    @Before
    fun setUp() {
        val regions = listOf(
            File("src/main/assets/regions.json"),
            File("app/src/main/assets/regions.json"),
        ).firstOrNull { it.isFile }
        val species = listOf(
            File("src/main/assets/species_regions.json"),
            File("app/src/main/assets/species_regions.json"),
        ).firstOrNull { it.isFile }
        val months = listOf(
            File("src/main/assets/species_months.json"),
            File("app/src/main/assets/species_months.json"),
        ).firstOrNull { it.isFile }
        assertNotNull("缺少 assets/regions.json", regions)
        assertNotNull("缺少 assets/species_regions.json", species)
        assertNotNull("缺少 assets/species_months.json", months)
        regionsJson = regions!!.readText()
        speciesJson = species!!.readText()
        monthsJson = months!!.readText()
    }

    private fun codeSets(): Triple<Set<String>, Set<String>, Set<String>> {
        val provinces = HashSet<String>()
        val cities = HashSet<String>()
        val districts = HashSet<String>()
        val root = JSONArray(regionsJson)
        for (i in 0 until root.length()) {
            val p = root.getJSONObject(i)
            provinces.add(p.getString("code"))
            val cityArr = p.optJSONArray("cities") ?: continue
            for (j in 0 until cityArr.length()) {
                val c = cityArr.getJSONObject(j)
                cities.add(c.getString("code"))
                val distArr = c.optJSONArray("districts") ?: continue
                for (k in 0 until distArr.length()) {
                    districts.add(distArr.getJSONObject(k).getString("code"))
                }
            }
        }
        return Triple(provinces, cities, districts)
    }

    @Test
    fun regionTreeHasExpectedScale() {
        val (provinces, cities, districts) = codeSets()
        assertEquals(34, provinces.size)
        assertTrue("城市数应超过 300", cities.size > 300)
        assertTrue("区县数应超过 2000", districts.size > 2000)
    }

    @Test
    fun everySpeciesRegionKeyExistsInTree() {
        val (provinces, cities, districts) = codeSets()
        val root = JSONObject(speciesJson)
        val buckets = listOf(
            "districts" to districts,
            "cities" to cities,
            "provinces" to provinces,
        )
        for ((bucket, validCodes) in buckets) {
            val map = root.optJSONObject(bucket) ?: continue
            val keys = map.keys().asSequence().toList()
            assertTrue("「$bucket」不应为空", keys.isNotEmpty())
            for (key in keys) {
                assertTrue(
                    "「$bucket」里的区域码 $key 不在行政区划树中",
                    key in validCodes,
                )
                val arr = map.getJSONArray(key)
                assertTrue("「$bucket」$key 不应是空数组", arr.length() > 0)
            }
        }
    }

    @Test
    fun speciesIdsAreWithinCatalogue() {
        val root = JSONObject(speciesJson)
        var maxId = 0
        for (bucket in listOf("districts", "cities", "provinces")) {
            val map = root.optJSONObject(bucket) ?: continue
            for (key in map.keys()) {
                val arr = map.getJSONArray(key)
                for (i in 0 until arr.length()) {
                    val id = arr.getInt(i)
                    assertTrue("鸟种 id $id 非法", id in 1..1508)
                    if (id > maxId) maxId = id
                }
            }
        }
        // 名录共 1508 种，但未被观测记录过的种（多为迷鸟/极罕见种）不出现在地区数据里
        assertTrue("名录 id 不应超过 1508，实际最大 " + maxId, maxId <= 1508)
    }

    @Test
    fun speciesMonthsHoldTwelveMonthProfiles() {
        val profiles = JSONObject(monthsJson)
        assertTrue("月度剖面应覆盖 1400 种以上，实际 ${profiles.length()}", profiles.length() > 1400)
        var recordsTotal = 0L
        var summerVisitor = 0
        for (key in profiles.keys()) {
            val arr = profiles.getJSONArray(key)
            assertEquals("$key 应有 12 个月的值", 12, arr.length())
            for (i in 0 until arr.length()) {
                val v = arr.getInt(i)
                assertTrue("$key 月记录数非法: $v", v >= 0)
                recordsTotal += v
            }
            // 夏候鸟：夏季（6~8 月）比冬季（12~2 月）明显多
            val summer = (5..7).sumOf { arr.getInt(it) }
            val winter = arr.getInt(11) + arr.getInt(0) + arr.getInt(1)
            if (summer > winter * 3 && summer > 1000) summerVisitor++
        }
        // 源数据鸟种表 12,040,330 行，映射到名录时丢了极少数偶见种
        assertTrue("月度记录条数合计 $recordsTotal 应在 1200 万量级", recordsTotal in 12_000_000L..12_100_000L)
        assertTrue("应有一批明显的夏候鸟（家燕这类），实际 $summerVisitor 种", summerVisitor > 50)
    }

    @Test
    fun monthViewIsAggregatedFromProfiles() {
        RegionLibrary.loadFromJson(regionsJson, speciesJson, monthsJson)
        // 名录里 5 月应是最多种出现的月份（繁殖季 + 春迁）
        val bySpeciesCount = RegionLibrary.months().maxBy { RegionLibrary.monthSpeciesCount(it) }
        assertTrue("鸟种数最多的月份应落在 4/5/10 月，实际 $bySpeciesCount", bySpeciesCount in setOf("04", "05", "10"))
        // 热度（记录条数）的动态范围应该远大于鸟种数——这就是热力用记录条数的理由
        val heat = RegionLibrary.monthHeat()
        assertTrue("每月都该有记录", heat.all { it.second > 0 })
        val peak = heat.maxBy { it.second }
        val trough = heat.minBy { it.second }
        assertTrue("峰值应比谷底高一倍以上: ${peak.second} vs ${trough.second}", peak.second > trough.second * 2)
        // 抽查家燕（846）：夏候鸟，5 月远高于 12 月
        val swallow = RegionLibrary.speciesMonthRecords(846)
        assertEquals(12, swallow.size)
        assertTrue("家燕 5 月应远多于 12 月: ${swallow[4]} vs ${swallow[11]}", swallow[4] > swallow[11] * 5)
    }

    @Test
    fun regionLibraryLoadsRealAssets() {
        RegionLibrary.loadFromJson(regionsJson, speciesJson, monthsJson)
        assertTrue(RegionLibrary.isLoaded())
        // 抽查：北京海淀区、广东东莞、香港、台湾
        assertTrue("北京海淀区应有鸟种", RegionLibrary.speciesCountOf("110108") > 100)
        assertTrue("东莞(市本级)应有鸟种", RegionLibrary.speciesCountOf("441900") > 100)
        assertTrue("香港(市本级)应有鸟种", RegionLibrary.speciesCountOf("810000") > 100)
        assertTrue("台湾(省本级)应有鸟种", RegionLibrary.speciesCountOf("710000") > 100)
        // 市并集 ≥ 任一区县
        val beijingCity = RegionLibrary.speciesCountOf("110100")
        val haidian = RegionLibrary.speciesCountOf("110108")
        assertTrue("市并集应不小于区县: " + beijingCity + " vs " + haidian, beijingCity >= haidian)
        // 月份：12 个月都在，且 5 月（繁殖季）不应少于 12 月
        assertEquals(12, RegionLibrary.months().size)
        val may = RegionLibrary.monthSpeciesCount("05")
        val december = RegionLibrary.monthSpeciesCount("12")
        assertTrue("5 月鸟种 $may 应不少于 12 月 $december", may >= december)
    }
}
