package cn.cyber_nest.pica.feature.species.data

import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesAlias
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesEntry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * 本地种 ↔ 后端条目的映射规则单测（纯函数，不碰 Room / 网络）。
 *
 * 覆盖：学名精确（大小写不敏感）、latin 别名、zh_name 别名（郑四优先）、
 * 交叉优先级、一后端种只落一个本地种、无匹配、重复学名取最小后端 id。
 */
class PlumeSpeciesMatcherTest {

    private fun local(id: Int, sci: String, zh: String) =
        PlumeSpeciesMatcher.LocalSpeciesRef(id = id, scientificName = sci, chineseName = zh)

    private fun entry(
        id: Long,
        scientificName: String,
        zhName: String? = null,
        aliases: List<PlumeSpeciesAlias> = emptyList(),
    ) = PlumeSpeciesEntry(
        id = id,
        zhName = zhName,
        scientificName = scientificName,
        aliases = aliases,
    )

    private fun alias(source: String, keyType: String, value: String) =
        PlumeSpeciesAlias(source = source, keyType = keyType, keyValue = value)

    @Test
    fun matchesByScientificNameIgnoringCase() {
        val index = PlumeSpeciesMatcher.buildIndex(
            localSpecies = listOf(local(1, "parus cinereus", "大山雀")),
            entries = listOf(entry(786, "Parus cinereus", "大山雀")),
        )
        assertEquals(786L, index.getValue(1).id)
    }

    @Test
    fun scientificNameWinsOverChineseAlias() {
        val index = PlumeSpeciesMatcher.buildIndex(
            localSpecies = listOf(local(1, "Parus cinereus", "大山雀")),
            entries = listOf(
                entry(
                    id = 300,
                    scientificName = "Parus minor",
                    aliases = listOf(alias("zheng4", "zh_name", "大山雀")),
                ),
                entry(786, "Parus cinereus", "大山雀"),
            ),
        )
        // 学名精确匹配（①）压过中文名别名（③），即使后者的后端 id 更小
        assertEquals(786L, index.getValue(1).id)
    }

    @Test
    fun matchesByLatinAlias() {
        // 本地名录用郑四的 Parus minor，后端骨干名是 Parus cinereus，靠 aliases 的 latin 兜上
        val index = PlumeSpeciesMatcher.buildIndex(
            localSpecies = listOf(local(1, "Parus minor", "大山雀")),
            entries = listOf(
                entry(
                    id = 786,
                    scientificName = "Parus cinereus",
                    aliases = listOf(
                        alias("ebird", "species_code", "cintit13"),
                        alias("zheng4", "latin", "Parus minor"),
                    ),
                )
            ),
        )
        assertEquals(786L, index.getValue(1).id)
    }

    @Test
    fun matchesByChineseAliasAndPrefersZheng4Source() {
        val index = PlumeSpeciesMatcher.buildIndex(
            localSpecies = listOf(local(1, "Emberiza siemsseni", "蓝鹀")),
            entries = listOf(
                entry(
                    id = 900,
                    scientificName = "Emberiza siemsseni",
                    aliases = listOf(alias("avibase", "zh_name", "蓝鹀")),
                ),
                entry(
                    id = 500,
                    scientificName = "Emberiza siemsseni",
                    aliases = listOf(alias("zheng4", "zh_name", "蓝鹀")),
                ),
            ),
        )
        // 两条候选的学名都不等于本地学名，靠 zh_name 别名；郑四来源优先于 avibase，与后端 id 大小无关
        assertEquals(500L, index.getValue(1).id)
    }

    @Test
    fun oneBackendEntryMapsToOnlyOneLocalSpecies() {
        val target = entry(
            id = 42,
            scientificName = "Calidris pygmaea",
            aliases = listOf(alias("avibase", "zh_name", "勺嘴鹬")),
        )
        val rejected = mutableListOf<String>()
        val index = PlumeSpeciesMatcher.buildIndex(
            localSpecies = listOf(
                local(1, "Calidris pygmaea", "阔嘴鹬"),   // 学名精确（①）胜
                local(2, "Calidris ruficollis", "勺嘴鹬"), // 中文名别名（③）败
            ),
            entries = listOf(target),
        ) { rejected.add(it) }
        assertEquals(setOf(1), index.keys)
        assertEquals(1, rejected.size)
    }

    @Test
    fun oneLocalSpeciesMapsToOnlyOneBackendEntry() {
        // 本地种同时被两条后端条目命中：学名精确条目的后端 id 更大，但仍应胜出
        val index = PlumeSpeciesMatcher.buildIndex(
            localSpecies = listOf(local(1, "Parus cinereus", "大山雀")),
            entries = listOf(
                entry(
                    id = 100,
                    scientificName = "Parus major",
                    aliases = listOf(alias("avibase", "zh_name", "大山雀")),
                ),
                entry(786, "Parus cinereus", "大山雀"),
            ),
        )
        assertEquals(1, index.size)
        assertEquals(786L, index.getValue(1).id)
    }

    @Test
    fun duplicateScientificNamesPickSmallestBackendId() {
        val index = PlumeSpeciesMatcher.buildIndex(
            localSpecies = listOf(local(1, "Parus cinereus", "大山雀")),
            entries = listOf(
                entry(80, "Parus cinereus", "大山雀"),
                entry(20, "Parus cinereus", "苍背山雀"),
            ),
        )
        assertEquals(20L, index.getValue(1).id)
    }

    @Test
    fun noMatchReturnsEmptyIndex() {
        val index = PlumeSpeciesMatcher.buildIndex(
            localSpecies = listOf(local(1, "Nope nope", "不存在的鸟")),
            entries = listOf(entry(1, "Parus cinereus", "大山雀")),
        )
        assertTrue(index.isEmpty())
    }

    @Test
    fun emptyInputsReturnEmptyIndex() {
        assertTrue(PlumeSpeciesMatcher.buildIndex(emptyList(), listOf(entry(1, "Parus cinereus"))).isEmpty())
        assertTrue(PlumeSpeciesMatcher.buildIndex(listOf(local(1, "Parus cinereus", "大山雀")), emptyList()).isEmpty())
    }
}
