package cn.cyber_nest.pica.feature.species

import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.io.File

/**
 * 图鉴分类筛选的回归测试。
 *
 * 之前「目」筛选全是空的：目名被当成搜索词走了 LIKE 查询。这里用真实的 1508 种名录锁住行为。
 */
class SpeciesTaxonomyTest {

    private lateinit var all: List<BirdSpeciesEntity>

    @Before
    fun setUp() {
        val file = listOf(
            File("src/main/assets/zheng4_birds.json"),
            File("app/src/main/assets/zheng4_birds.json"),
        ).firstOrNull { it.isFile }
        assertNotNull("缺少 assets/zheng4_birds.json", file)
        val regex = Regex(
            "\"chineseName\"\\s*:\\s*\"([^\"]+)\"\\s*,\\s*\"pinyin\"\\s*:\\s*\"([^\"]+)\"\\s*,\\s*\"pinyinAbbr\"\\s*:\\s*\"([^\"]+)\"[\\s\\S]*?\"scientificName\"\\s*:\\s*\"([^\"]+)\"[\\s\\S]*?\"orderName\"\\s*:\\s*\"([^\"]+)\"[\\s\\S]*?\"familyName\"\\s*:\\s*\"([^\"]+)\"[\\s\\S]*?\"protectionLevel\"\\s*:\\s*\"([^\"]+)\""
        )
        all = regex.findAll(file!!.readText()).mapIndexed { index, m ->
            BirdSpeciesEntity(
                id = index,
                chineseName = m.groupValues[1],
                pinyin = m.groupValues[2],
                pinyinAbbr = m.groupValues[3],
                scientificName = m.groupValues[4],
                englishName = "",
                orderName = m.groupValues[5],
                familyName = m.groupValues[6],
                genusName = "",
                protectionLevel = m.groupValues[7],
                iucnStatus = "LC",
                habit = "",
                description = "",
            )
        }.toList()
        assertTrue("名录应解析出 1500 种以上，实际 " + all.size, all.size >= 1500)
    }

    @Test
    fun testTaxonomyTree() {
        val tree = SpeciesTaxonomy.build(all)
        assertTrue("目数量应大于 10，实际 " + tree.size, tree.size > 10)
        assertEquals("各目种数之和应等于总数", all.size, tree.sumOf { it.count })
        for (node in tree) {
            assertEquals(
                "「" + node.name + "」的科种数之和应等于该目种数",
                node.count,
                node.children.sumOf { it.count },
            )
        }
        assertTrue("雀形目应该在树里", tree.any { it.name == "雀形目" })
    }

    @Test
    fun testFilterByOrderIsNotEmpty() {
        // 回归：以前按目筛选得到 0 条
        val passerines = SpeciesTaxonomy.filter(all, "雀形目", null, "")
        assertTrue("按「雀形目」筛选不应为空", passerines.isNotEmpty())
        assertTrue("结果应都属于雀形目", passerines.all { it.orderName == "雀形目" })

        val tree = SpeciesTaxonomy.build(all)
        val expected = tree.first { it.name == "雀形目" }.count
        assertEquals("数量应与树节点一致", expected, passerines.size)
    }

    @Test
    fun testFilterByOrderAndFamily() {
        val order = "雀形目"
        val familyNode = SpeciesTaxonomy.build(all).first { it.name == order }.children.first()
        val filtered = SpeciesTaxonomy.filter(all, order, familyNode.name, "")
        assertEquals("数量应与科节点一致", familyNode.count, filtered.size)
        assertTrue(filtered.all { it.familyName == familyNode.name })
    }

    @Test
    fun testSearchWithinFilterScope() {
        val allPasserines = SpeciesTaxonomy.filter(all, "雀形目", null, "")
        val query = "btb"
        val scoped = SpeciesTaxonomy.filter(all, "雀形目", null, query)
        assertTrue("简拼 btb 应能搜到白头鹎", scoped.any { it.chineseName == "白头鹎" })
        assertTrue("范围内搜索结果应少于全目", scoped.size < allPasserines.size)
        // 非雀形目的鸟种不应出现在雀形目范围里
        assertTrue(scoped.all { it.orderName == "雀形目" })
    }

    @Test
    fun testFilterByRegion() {
        // 区域过滤：只保留传入 id 集合内的鸟种（名录 id 从 0 开始连续）
        val regionIds = setOf(0, 1, 2, 3)
        val filtered = SpeciesTaxonomy.filter(all, null, null, "", regionIds)
        assertEquals("区域过滤应按 id 精确收敛", regionIds.size, filtered.size)
        assertTrue("结果都应属于所选区域", filtered.all { it.id in regionIds })

        // 区域 + 目 叠加
        val order = filtered.first().orderName
        val scoped = SpeciesTaxonomy.filter(all, order, null, "", regionIds)
        assertTrue(scoped.isNotEmpty())
        assertTrue(scoped.all { it.id in regionIds && it.orderName == order })

        // null 区域 = 不过滤
        assertEquals(all.size, SpeciesTaxonomy.filter(all, null, null, "").size)
    }

    @Test
    fun testProtectionBreakdownOrder() {
        val breakdown = SpeciesTaxonomy.protectionBreakdown(all)
        assertEquals("各级种数之和应等于总数", all.size, breakdown.sumOf { it.count })
        assertTrue(
            "名录里应有 国家一级 / 国家二级 / 三有，实际 " + breakdown.map { it.name },
            breakdown.map { it.name }.containsAll(listOf("国家一级", "国家二级", "三有"))
        )
        // 展示顺序：一级 → 二级 → 三有
        assertEquals("国家一级", breakdown.first().name)
        val rank = breakdown.map { it.name }
        assertTrue(rank.indexOf("国家一级") < rank.indexOf("国家二级"))
        assertTrue(rank.indexOf("国家二级") < rank.indexOf("三有"))
    }

    @Test
    fun testFilterByProtectionLevel() {
        val firstClass = SpeciesTaxonomy.filter(all, null, null, "", null, "国家一级")
        assertTrue("按国家一级筛选不应为空", firstClass.isNotEmpty())
        assertTrue("结果都应是国家一级", firstClass.all { it.protectionLevel == "国家一级" })

        val breakdown = SpeciesTaxonomy.protectionBreakdown(all)
        assertEquals(
            "数量应与分布一致",
            breakdown.first { it.name == "国家一级" }.count,
            firstClass.size
        )

        // 保护等级 + 目 叠加
        val order = firstClass.first().orderName
        val scoped = SpeciesTaxonomy.filter(all, order, null, "", null, "国家一级")
        assertTrue(scoped.isNotEmpty())
        assertTrue(scoped.all { it.protectionLevel == "国家一级" && it.orderName == order })
        assertTrue("叠加筛选应更少", scoped.size <= firstClass.size)

        // null = 不过滤
        assertEquals(all.size, SpeciesTaxonomy.filter(all, null, null, "", null, null).size)
    }

    @Test
    fun testFilterByMonth() {
        // 月份过滤：只保留该日历月有记录的种（与地区筛选同形，可叠加）
        val monthIds = setOf(0, 1, 2, 3, 4, 5, 6, 7)
        val may = SpeciesTaxonomy.filter(all, null, null, "", null, null, monthIds)
        assertEquals(monthIds.size, may.size)
        assertTrue(may.all { it.id in monthIds })

        // 月份 + 地区 叠加
        val regionIds = monthIds.intersect(setOf(2, 3, 4, 5, 6, 7, 8, 9))
        val scoped = SpeciesTaxonomy.filter(all, null, null, "", regionIds, null, monthIds)
        assertEquals(regionIds.size, scoped.size)
        assertTrue(scoped.all { it.id in regionIds })

        // null 月份 = 不过滤
        assertEquals(all.size, SpeciesTaxonomy.filter(all, null, null, "", null, null, null).size)
    }

    @Test
    fun testSearchFields() {
        assertTrue(SpeciesTaxonomy.filter(all, null, null, "白头鹎").any { it.chineseName == "白头鹎" })
        assertTrue(SpeciesTaxonomy.filter(all, null, null, "baitoubei").any { it.chineseName == "白头鹎" })
        assertTrue(SpeciesTaxonomy.filter(all, null, null, "Pycnonotus").any { it.chineseName == "白头鹎" })
        assertEquals("空查询应返回全部", all.size, SpeciesTaxonomy.filter(all, null, null, "").size)
    }

    @Test
    fun testFilterBySeenStatusCombinableWithRegionAndMonth() {
        val regionIds = setOf(0, 1, 2, 3, 4)
        val monthIds = setOf(1, 2, 3, 4, 5)
        val seenIds = setOf(1, 3, 99)

        // 区域 ∩ 月份 = {1, 2, 3, 4}
        val allInScope = SpeciesTaxonomy.filter(
            all = all,
            order = null,
            family = null,
            query = "",
            regionSpecies = regionIds,
            monthSpecies = monthIds,
            seenFilter = SeenFilter.ALL,
            seenSpeciesIds = seenIds,
        )
        assertEquals(setOf(1, 2, 3, 4), allInScope.map { it.id }.toSet())

        // 已见 = {1, 3}
        val seenInScope = SpeciesTaxonomy.filter(
            all = all,
            order = null,
            family = null,
            query = "",
            regionSpecies = regionIds,
            monthSpecies = monthIds,
            seenFilter = SeenFilter.SEEN,
            seenSpeciesIds = seenIds,
        )
        assertEquals(setOf(1, 3), seenInScope.map { it.id }.toSet())

        // 未见（目标新种）= {2, 4}
        val unseenInScope = SpeciesTaxonomy.filter(
            all = all,
            order = null,
            family = null,
            query = "",
            regionSpecies = regionIds,
            monthSpecies = monthIds,
            seenFilter = SeenFilter.UNSEEN,
            seenSpeciesIds = seenIds,
        )
        assertEquals(setOf(2, 4), unseenInScope.map { it.id }.toSet())
    }
}
