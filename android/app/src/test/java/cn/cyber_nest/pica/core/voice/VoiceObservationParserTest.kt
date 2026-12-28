package cn.cyber_nest.pica.core.voice

import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.io.File

class VoiceObservationParserTest {

    private val sampleSpecies = listOf(
        BirdSpeciesEntity(
            id = 1,
            chineseName = "喜鹊",
            pinyin = "xique",
            pinyinAbbr = "xq",
            scientificName = "Pica serica",
            englishName = "Oriental Magpie",
            orderName = "雀形目",
            familyName = "鸦科",
            genusName = "喜鹊属",
            protectionLevel = "常见",
            iucnStatus = "LC",
            habit = "杂食性",
            description = "黑白相间"
        ),
        BirdSpeciesEntity(
            id = 2,
            chineseName = "灰喜鹊",
            pinyin = "huixique",
            pinyinAbbr = "hxq",
            scientificName = "Cyanopica cyanus",
            englishName = "Azure-winged Magpie",
            orderName = "雀形目",
            familyName = "鸦科",
            genusName = "灰喜鹊属",
            protectionLevel = "常见",
            iucnStatus = "LC",
            habit = "群居",
            description = "灰顶蓝羽"
        ),
        BirdSpeciesEntity(
            id = 3,
            chineseName = "大山雀",
            pinyin = "dashanque",
            pinyinAbbr = "dsq",
            scientificName = "Parus cinereus",
            englishName = "Cinereous Tit",
            orderName = "雀形目",
            familyName = "山雀科",
            genusName = "山雀属",
            protectionLevel = "常见",
            iucnStatus = "LC",
            habit = "树冠跳跃",
            description = "黑色领带"
        )
    )

    @Test
    fun testParseSimpleObservation() {
        val result = VoiceObservationParser.parse("两只大山雀在树冠鸣叫", sampleSpecies)
        assertNotNull(result.matchedSpecies)
        assertEquals("大山雀", result.matchedSpecies?.chineseName)
        assertEquals(2, result.count)
        assertEquals("在树冠鸣叫", result.notes)
    }

    @Test
    fun testLongestMatchPriority() {
        // "灰喜鹊" 应该优先于 "喜鹊"
        val result = VoiceObservationParser.parse("看到3只灰喜鹊飞过", sampleSpecies)
        assertNotNull(result.matchedSpecies)
        assertEquals("灰喜鹊", result.matchedSpecies?.chineseName)
        assertEquals(3, result.count)
        assertEquals("飞过", result.notes)
    }

    @Test
    fun testChineseSpecialQuantifiers() {
        val pairResult = VoiceObservationParser.parse("一对喜鹊在筑巢", sampleSpecies)
        assertEquals(2, pairResult.count)
        assertEquals("喜鹊", pairResult.matchedSpecies?.chineseName)
        assertEquals("在筑巢", pairResult.notes)

        val flockResult = VoiceObservationParser.parse("发现一群大山雀", sampleSpecies)
        assertEquals(10, flockResult.count)
        assertEquals("大山雀", flockResult.matchedSpecies?.chineseName)
    }

    @Test
    fun testArabicNumberExtraction() {
        val result = VoiceObservationParser.parse("记录到5只喜鹊", sampleSpecies)
        assertEquals(5, result.count)
        assertEquals("喜鹊", result.matchedSpecies?.chineseName)
    }

    @Test
    fun testEmptyOrUnknownSpecies() {
        val result = VoiceObservationParser.parse("今天天气真好", sampleSpecies)
        assertEquals(null, result.matchedSpecies)
        assertEquals(1, result.count)
        assertEquals("今天天气真好", result.notes)
    }

    // ------------------------------------------------------------------
    // 同音字匹配：语音识别把鸟名听成同音字时，也必须能对上鸟种
    // ------------------------------------------------------------------

    @Before
    fun setUpPinyinTable() {
        val file = assetFile("pinyin_hanzi.txt")
        assertNotNull("缺少拼音表 assets/pinyin_hanzi.txt", file)
        PinyinUtil.initFromFile(file!!)
        assertTrue("拼音表加载失败", PinyinUtil.isReady())
    }

    @Test
    fun testHomophoneMatching() {
        // 「大山雀 què」被识别成「大山却 què」
        val tit = VoiceObservationParser.parse("两只大山却在树冠鸣叫", sampleSpecies)
        assertEquals("大山雀", tit.matchedSpecies?.chineseName)
        assertEquals(2, tit.count)
        assertEquals("在树冠鸣叫", tit.notes)
    }

    @Test
    fun testHomophoneMatchingAgainstRealBirdList() {
        val all = loadAllSpecies()
        assertTrue("鸟类名录应加载到 1500 种以上，实际 " + all.size, all.size >= 1500)

        val cases = listOf(
            "两只大山却在树冠鸣叫" to "大山雀",
            "一对白头杯在芦苇丛觅食" to "白头鹎",
            "看到一只白机灵在水边" to "白鹡鸰",
            // 近音：鸰(líng) 听成 林(lín)，靠编辑距离 1 兜住
            "看到一只白吉林在水边" to "白鹡鸰",
            "三只麻雀" to "麻雀",
            // 多音字：藏 cáng/zàng，识别成同音字「葬」也要能对上
            "一只西葬毛腿沙鸡" to "西藏毛腿沙鸡"
        )
        for ((text, expected) in cases) {
            val result = VoiceObservationParser.parse(text, all)
            assertEquals("「" + text + "」应匹配 " + expected, expected, result.matchedSpecies?.chineseName)
        }

        // 不含鸟名的句子不应该被误匹配
        for (sentence in listOf(
            "今天天气真好适合出门",
            "我们下午去公园里散散步吧",
            "这里风有点大注意保暖",
        )) {
            val none = VoiceObservationParser.parse(sentence, all)
            assertEquals("「" + sentence + "」不应匹配到鸟种", null, none.matchedSpecies)
        }
    }

    private fun assetFile(name: String): File? =
        listOf(File("src/main/assets/" + name), File("app/src/main/assets/" + name))
            .firstOrNull { it.isFile }

    /** 单元测试里没有 AssetManager，直接从 assets 文件用正则抽出需要的字段 */
    private fun loadAllSpecies(): List<BirdSpeciesEntity> {
        val file = assetFile("zheng4_birds.json") ?: return emptyList()
        val regex = Regex(
            "\"chineseName\"\\s*:\\s*\"([^\"]+)\"\\s*,\\s*\"pinyin\"\\s*:\\s*\"([^\"]+)\"\\s*,\\s*\"pinyinAbbr\"\\s*:\\s*\"([^\"]+)\""
        )
        return regex.findAll(file.readText()).mapIndexed { index, match ->
            BirdSpeciesEntity(
                id = index,
                chineseName = match.groupValues[1],
                pinyin = match.groupValues[2],
                pinyinAbbr = match.groupValues[3],
                scientificName = "",
                englishName = "",
                orderName = "",
                familyName = "",
                genusName = "",
                protectionLevel = "常见",
                iucnStatus = "LC",
                habit = "",
                description = "",
            )
        }.toList()
    }
}
