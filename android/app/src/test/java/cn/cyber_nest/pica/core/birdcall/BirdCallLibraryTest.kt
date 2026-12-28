package cn.cyber_nest.pica.core.birdcall

import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.io.File

/**
 * 鸟鸣录音索引的完整性检查：清单来自 OSS 桶的一次性列举，
 * 这里保证它能正确解析、能按学名查到、并且覆盖绝大多数名录鸟种。
 */
class BirdCallLibraryTest {

    @Before
    fun setUp() {
        BirdCallLibrary.baseUrlOverride = "https://media.example.com"
        val file = assetFile("bird_calls_index.json")
        assertNotNull("缺少 assets/bird_calls_index.json", file)
        BirdCallLibrary.loadFromJson(file!!.readText())
    }

    @After
    fun tearDown() {
        BirdCallLibrary.baseUrlOverride = null
    }

    @Test
    fun testIndexParsed() {
        assertTrue("索引应加载成功", BirdCallLibrary.isLoaded())
        assertTrue("鸟种数应 >= 1400，实际 " + BirdCallLibrary.speciesCount(), BirdCallLibrary.speciesCount() >= 1400)
    }

    @Test
    fun testLookupByScientificName() {
        // 大山雀 Parus minor
        val calls = BirdCallLibrary.callsOf("Parus minor")
        assertTrue("大山雀应有录音", calls.isNotEmpty())
        assertTrue(
            "URL 应按 OSS 目录规则拼接，实际 " + calls.first().url,
            calls.first().url.startsWith(
                "https://media.example.com/bird_records/Parus_minor/"
            )
        )
        assertTrue("文件名不应为空", calls.first().fileName.isNotBlank())
    }

    @Test
    fun testMp3Preferred() {
        val calls = BirdCallLibrary.callsOf("Parus minor")
        val firstMp3 = calls.indexOfFirst { it.isMp3 }
        val firstWav = calls.indexOfFirst { !it.isMp3 }
        if (firstMp3 >= 0 && firstWav >= 0) {
            assertTrue("mp3 应排在 wav 前面", firstMp3 < firstWav)
        }
    }

    @Test
    fun testUnknownSpeciesReturnsEmpty() {
        assertEquals(0, BirdCallLibrary.callsOf("Nonexistent birdus").size)
        assertEquals(0, BirdCallLibrary.callsOf("").size)
    }

    @Test
    fun testCoverageAgainstBirdList() {
        val asset = assetFile("zheng4_birds.json")
        assertNotNull(asset)
        val regex = Regex("\"scientificName\"\\s*:\\s*\"([^\"]+)\"")
        val names = regex.findAll(asset!!.readText()).map { it.groupValues[1] }.toList()
        assertTrue("名录应有 1500 种以上，实际 " + names.size, names.size >= 1500)

        val covered = names.count { BirdCallLibrary.callsOf(it).isNotEmpty() }
        println("有鸣声素材的鸟种: " + covered + " / " + names.size)
        assertTrue("覆盖率应 >= 90%，实际 " + covered, covered >= names.size * 90 / 100)
    }

    private fun assetFile(name: String): File? =
        listOf(File("src/main/assets/" + name), File("app/src/main/assets/" + name))
            .firstOrNull { it.isFile }
}
