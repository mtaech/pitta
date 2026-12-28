package cn.cyber_nest.pica.core.region

import org.json.JSONArray
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.io.File

/**
 * 离线区县边界索引的纯逻辑单测：资产格式解析 + 点落区县 + 层级优先。
 *
 * 资产真实格式见 tools/generate_district_bounds.mjs 头部注释。
 */
class DistrictBoundsTest {

    private val bounds = """
        PICABOUNDS	1	0.004
        900000	province	100,20,110,30	100 20 110 20 110 30 100 30 100 20
        900001	district	102,22,104,24	102 22 104 22 104 24 102 24 102 22
        900100	city	106,26,108,28	106 26 108 26 108 28 106 28 106 26
    """.trimIndent()

    @Before
    fun setUp() {
        DistrictBounds.loadFromText(bounds)
    }

    @Test
    fun 落区县优先于省() {
        assertEquals("900001", DistrictBounds.locate(23.0, 103.0))
    }

    @Test
    fun 区县之外落到省() {
        assertEquals("900000", DistrictBounds.locate(29.0, 109.0))
    }

    @Test
    fun 没有区县的市用自己的市界兜底() {
        assertEquals("900100", DistrictBounds.locate(27.0, 107.0))
    }

    @Test
    fun 边界之外返回空() {
        assertNull(DistrictBounds.locate(40.0, 120.0))
    }

    @Test
    fun 资产头不对时视为空数据() {
        DistrictBounds.loadFromText("NOT_A_BOUNDS_FILE\n900000\tprovince\t100,20,110,30\t100 20 110 20 110 30 100 30 100 20\n")
        assertNull(DistrictBounds.locate(25.0, 105.0))
    }

    @Test
    fun 未加载时不抛异常() {
        DistrictBounds.loadFromText("PICABOUNDS\t1\t0.004\n")
        assertNull(DistrictBounds.locate(25.0, 105.0))
    }

    /**
     * 真实资产的一致性校验（生成脚本 tools/generate_district_bounds.mjs）：
     * 地标必须落到正确的行政区划码，且覆盖率不能让名录里大量区县没有边界。
     */
    @Test
    fun 真实资产的地标与覆盖率() {
        val asset = listOf(
            File("src/main/assets/district_bounds.txt"),
            File("app/src/main/assets/district_bounds.txt"),
        ).firstOrNull { it.isFile }
        assertNotNull("缺少 assets/district_bounds.txt，请先跑 tools/generate_district_bounds.mjs", asset)

        val text = asset!!.readText()
        DistrictBounds.loadFromText(text)

        // 地标抽查（首都是直辖市、洪山区是普通市辖区、东莞是没有区县的市、旺角是港澳）
        assertEquals("110101", DistrictBounds.locate(39.9087, 116.3975))
        assertEquals("420111", DistrictBounds.locate(30.53, 114.36))
        assertEquals("441900", DistrictBounds.locate(23.02, 113.75))
        assertEquals("810109", DistrictBounds.locate(22.3193, 114.1577))
        assertNull("境外坐标不应命中", DistrictBounds.locate(48.8584, 2.2945))

        // 覆盖率：名录里的区县绝大多数都要有边界（开发区/兵团等非常规代码没有官方边界文件）
        val regions = listOf(
            File("src/main/assets/regions.json"),
            File("app/src/main/assets/regions.json"),
        ).first { it.isFile }.readText()
        var catalogueDistricts = 0
        val root = JSONArray(regions)
        for (i in 0 until root.length()) {
            val cities = root.getJSONObject(i).optJSONArray("cities") ?: continue
            for (j in 0 until cities.length()) {
                catalogueDistricts += cities.getJSONObject(j).optJSONArray("districts")?.length() ?: 0
            }
        }
        val assetDistricts = text.lineSequence().drop(1).count { line ->
            line.isNotEmpty() && line.split('\t').getOrNull(1) == "district"
        }
        assertTrue(
            "边界资产只覆盖 $assetDistricts/$catalogueDistricts 个区县，覆盖率过低",
            assetDistricts >= catalogueDistricts * 9 / 10,
        )
    }
}
