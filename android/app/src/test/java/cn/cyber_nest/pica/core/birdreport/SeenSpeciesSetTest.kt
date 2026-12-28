package cn.cyber_nest.pica.core.birdreport

import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.plume.model.PlumeLoc
import cn.cyber_nest.pica.core.plume.model.PlumeRegion
import cn.cyber_nest.pica.core.plume.model.PlumeSighting
import cn.cyber_nest.pica.core.plume.model.PlumeSpecies
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SeenSpeciesSetTest {

    private fun mockSighting(
        id: Long,
        speciesId: Long?,
        zhName: String?,
        scientificName: String,
        rawSpeciesName: String? = null
    ): PlumeSighting {
        return PlumeSighting(
            id = id,
            subId = "S$id",
            source = "ebird",
            species = speciesId?.let {
                PlumeSpecies(
                    id = it,
                    zhName = zhName,
                    scientificName = scientificName,
                    enName = "Test Bird"
                )
            },
            rawSpeciesName = rawSpeciesName,
            loc = PlumeLoc("L1", "Test Point", false),
            lat = 30.0,
            lng = 120.0,
            coordPrecision = "exact",
            region = PlumeRegion("330000", "浙江省", "330100", "杭州市"),
            obsDt = "2026-10-16 10:00",
            howMany = 1,
            isNotable = false
        )
    }

    @Test
    fun testPlumeSpeciesIdMatching() {
        val seenSet = SeenSpeciesSet(
            chineseNames = emptySet(),
            latinNames = emptySet(),
            plumeSpeciesIds = setOf(42L)
        )

        val seenBird = mockSighting(1, 42L, "勺嘴鹬", "Calidris pygmaea")
        val liferBird = mockSighting(2, 43L, "青头潜鸭", "Aythya baeri")

        assertTrue(seenSet.isSeen(seenBird))
        assertFalse(seenSet.isLifer(seenBird))

        assertFalse(seenSet.isSeen(liferBird))
        assertTrue(seenSet.isLifer(liferBird))
    }

    @Test
    fun testChineseNameMatching() {
        val seenSet = SeenSpeciesSet(
            chineseNames = setOf("白头鹎", "麻雀"),
            latinNames = emptySet(),
            plumeSpeciesIds = emptySet()
        )

        val seenBird = mockSighting(1, 100L, "白头鹎", "Pycnonotus sinensis")
        val liferBird = mockSighting(2, 101L, "红尾水鸲", "Phoenicurus fuliginosus")

        assertTrue(seenSet.isSeen(seenBird))
        assertTrue(seenSet.isLifer(liferBird))
    }

    @Test
    fun testLatinNameFallbackMatching() {
        val seenSet = SeenSpeciesSet(
            chineseNames = emptySet(),
            latinNames = setOf("turdus merula"),
            plumeSpeciesIds = emptySet()
        )

        // 哪怕中文名可能因版本不同有异（如俗称），学名一致也能判定为已见
        val seenBird = mockSighting(1, 100L, "欧乌鸫", "Turdus merula")
        val liferBird = mockSighting(2, 101L, "白颈鸫", "Turdus albocinctus")

        assertTrue(seenSet.isSeen(seenBird))
        assertTrue(seenSet.isLifer(liferBird))
    }

    @Test
    fun testRawSpeciesNameUnmappedBird() {
        val seenSet = SeenSpeciesSet(
            chineseNames = setOf("绿头鸭"),
            latinNames = emptySet(),
            plumeSpeciesIds = emptySet()
        )

        // 未映射到物种库的逃逸/外来鸟讯
        val unmappedBird = mockSighting(1, null, null, "", rawSpeciesName = "绿头鸭")
        val liferUnmapped = mockSighting(2, null, null, "", rawSpeciesName = "未知野鸭")

        assertTrue(seenSet.isSeen(unmappedBird))
        assertTrue(seenSet.isLifer(liferUnmapped))
    }

    @Test
    fun testLocalSpeciesEntityMatching() {
        val seenSet = SeenSpeciesSet(
            chineseNames = setOf("白头鹎"),
            latinNames = setOf("parus cinereus"),
            plumeSpeciesIds = setOf(786L)
        )
        val byZh = BirdSpeciesEntity(
            id = 1, chineseName = "白头鹎", pinyin = "", pinyinAbbr = "",
            scientificName = "Pycnonotus sinensis", englishName = "", orderName = "",
            familyName = "", genusName = "", protectionLevel = "", iucnStatus = "",
            habit = "", description = ""
        )
        val byLatin = byZh.copy(id = 2, chineseName = "大山雀", scientificName = "Parus cinereus")
        val byPlumeId = byZh.copy(id = 3, chineseName = "别称鸟", scientificName = "Otherus name")
        val unseen = byZh.copy(id = 4, chineseName = "黑鹳", scientificName = "Ciconia nigra")

        assertTrue(seenSet.isSeen(byZh))
        assertTrue(seenSet.isSeen(byLatin))
        assertTrue(seenSet.isSeen(byPlumeId, plumeSpeciesId = 786L))
        assertFalse(seenSet.isSeen(unseen, plumeSpeciesId = 999L))
    }
}
