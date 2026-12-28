package cn.cyber_nest.pica.feature.species.data

import cn.cyber_nest.pica.core.plume.model.PlumeAvonetTraits
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesAlias
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesDetail
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesEntry
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesImage
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesIntro
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesProfile
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesRecent
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesSound
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** 图鉴缓存 JSON 编解码往返测试：详情整包、别名、档案（含 traits/intro）都要无损。 */
class PlumeSpeciesJsonTest {

    private val fullEntry = PlumeSpeciesEntry(
        id = 786,
        zhName = "大山雀",
        scientificName = "Parus cinereus",
        enName = "Cinereous Tit",
        familyZh = "山雀科",
        familySci = "Paridae",
        iucn = "NE",
        cnProtection = "国家二级",
        sightingCount = 96,
        recentCount = 96,
        aliases = listOf(
            PlumeSpeciesAlias("avibase", "zh_name", "苍背山雀"),
            PlumeSpeciesAlias("zheng4", "latin", "Parus minor"),
        ),
        imageUrl = "https://oss.example.com/full.jpg",
        imageThumbUrl = "https://oss.example.com/thumb.jpg",
        imageAttribution = "(c) 某人, some rights reserved (CC BY)",
        imageLicense = "cc-by",
        profile = PlumeSpeciesProfile(
            traits = PlumeAvonetTraits(
                massG = 14.4,
                wingMm = 63.1,
                tailMm = 57.9,
                tarsusMm = 16.7,
                beakLengthMm = 10.6,
                habitat = "Woodland",
                habitatDensity = 2,
                migration = 1,
                trophicLevel = "Omnivore",
                trophicNiche = "Invertivore",
                primaryLifestyle = "Insessorial",
                rangeSizeKm2 = 1234.5,
                inferred = true,
                inheritedFrom = "Parus major",
            ),
            intro = PlumeSpeciesIntro(
                text = "苍背山雀是山雀属下的一种鸟类。",
                title = "苍背山雀",
                url = "https://zh.wikipedia.org/w/index.php?oldid=73310780",
                license = "CC BY-SA 4.0",
                attribution = "中文维基百科",
            ),
        ),
    )

    private val fullDetail = PlumeSpeciesDetail(
        entry = fullEntry,
        recentDays = List(30) { it % 4 },
        recent = listOf(
            PlumeSpeciesRecent(
                obsDt = "2026-10-18 16:48",
                locName = "中山大学南校园",
                isHotspot = true,
                provinceName = "广东省",
                cityName = "广州市",
                howMany = 2,
                isNotable = false,
            ),
            // how_many 可空（android.md §4）
            PlumeSpeciesRecent(obsDt = "2026-10-17 08:00", locName = "个人地点"),
        ),
        recentCities = 45,
        recentProvinces = 29,
        recentLocations = 84,
        images = listOf(
            PlumeSpeciesImage(
                url = "https://oss.example.com/1/full.jpg",
                thumbUrl = "https://oss.example.com/1/thumb.jpg",
                license = "cc-by-sa",
                attribution = "(c) 某人, some rights reserved (CC BY-SA)",
            )
        ),
        sounds = listOf(
            PlumeSpeciesSound(
                // 落缓存前已由 Repository 补成绝对地址
                url = "https://plume.example.com/api/sounds/1088253/audio",
                xcId = "1088253",
                recordist = "Ray Tsu 诸仁",
                license = "CC BY-NC-SA 4.0",
                licenseUrl = "https://creativecommons.org/licenses/by-nc-sa/4.0/",
                pageUrl = "https://xeno-canto.org/1088253",
                bytes = 4729254L,
                soundType = "song",
                soundClass = "song",
                quality = "A",
                length = "0:16",
                country = "China",
                location = "Bai Hua Gang, Songjiang, Shanghai",
                recordedAt = "2026-03-13",
            )
        ),
    )

    @Test
    fun detailRoundTripKeepsEveryField() {
        val decoded = PlumeSpeciesJson.decodeDetail(PlumeSpeciesJson.encodeDetail(fullDetail))
        assertEquals(fullDetail, decoded)
    }

    @Test
    fun aliasesRoundTrip() {
        val json = PlumeSpeciesJson.encodeAliases(fullEntry.aliases)
        assertEquals(fullEntry.aliases, PlumeSpeciesJson.decodeAliases(json))
    }

    @Test
    fun emptyAliasesAreStoredAsNullAndDecodeToEmptyList() {
        assertNull(PlumeSpeciesJson.encodeAliases(emptyList()))
        assertTrue(PlumeSpeciesJson.decodeAliases(null).isEmpty())
    }

    @Test
    fun profileRoundTripKeepsTraitsAndIntro() {
        val profile = fullEntry.profile!!
        val decoded = PlumeSpeciesJson.decodeProfile(PlumeSpeciesJson.encodeProfile(profile))
        assertEquals(profile, decoded)
    }

    @Test
    fun missingProfileDecodesToNull() {
        assertNull(PlumeSpeciesJson.encodeProfile(null))
        assertNull(PlumeSpeciesJson.decodeProfile(null))
    }

    @Test
    fun detailWithoutProfileOrListsStillDecodes() {
        val minimal = PlumeSpeciesDetail(
            entry = PlumeSpeciesEntry(id = 1, zhName = null, scientificName = "Dendrocygna javanica"),
        )
        assertEquals(minimal, PlumeSpeciesJson.decodeDetail(PlumeSpeciesJson.encodeDetail(minimal)))
    }

    @Test
    fun brokenJsonDecodesToNullInsteadOfThrowing() {
        assertNull(PlumeSpeciesJson.decodeDetail("not a json"))
        assertNull(PlumeSpeciesJson.decodeDetail(""))
        assertNull(PlumeSpeciesJson.decodeDetail("""{"foo":"bar"}"""))
        assertTrue(PlumeSpeciesJson.decodeAliases("not a json").isEmpty())
        assertNull(PlumeSpeciesJson.decodeProfile("not a json"))
    }
}
