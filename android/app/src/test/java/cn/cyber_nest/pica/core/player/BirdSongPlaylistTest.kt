package cn.cyber_nest.pica.core.player

import cn.cyber_nest.pica.core.birdcall.BirdCallLibrary
import cn.cyber_nest.pica.core.birdcall.BirdNameVoice
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.random.Random

class BirdSongPlaylistTest {

    private fun call(name: String, bytes: Long, key: String = "Test_species") =
        BirdCallLibrary.BirdCall(speciesKey = key, fileName = name, bytes = bytes)

    private fun entry(id: Int, name: String = "鸟" + id, segments: List<BirdCallLibrary.BirdCall>) =
        BirdSongEntry(
            speciesId = id,
            chineseName = name,
            scientificName = "Scientific_name_" + id,
            segments = segments,
        )

    @Test
    fun testNameVoiceUrl() {
        assertEquals(
            "https://media.example.com/tts/%E9%83%91%E5%9B%9B/Abroscopus_albogularis.mp3",
            BirdNameVoice.urlOf("Abroscopus albogularis", "https://media.example.com")
        )
        assertEquals("tts__Abroscopus_albogularis.mp3", BirdNameVoice.cacheNameOf("Abroscopus albogularis"))
    }

    @Test
    fun testPickSegmentPrefersSmallMp3() {
        val entry = entry(
            1,
            segments = listOf(
                call("1087100.wav", 11_714_720),
                call("1138482.mp3", 545_420),
            ),
        )
        repeat(20) {
            val picked = BirdSongPlaylist.pickSegment(entry, metered = false, random = Random(it))
            assertEquals("1138482.mp3", picked?.fileName)
        }
    }

    @Test
    fun testPickSegmentFallsBackToSmallWav() {
        val entry = entry(1, segments = listOf(call("big.wav", 9_000_000), call("small.wav", 900_000)))
        val picked = BirdSongPlaylist.pickSegment(entry, metered = true, random = Random(3))
        assertEquals("small.wav", picked?.fileName)
    }

    @Test
    fun testPickSegmentSkipsOversizeOnMeteredNetwork() {
        val entry = entry(1, segments = listOf(call("huge.wav", 117_500_000)))
        assertTrue("这是需要 Wi-Fi 的条目", entry.needsWifiOnly)
        assertNull("计费网络下不挑大文件", BirdSongPlaylist.pickSegment(entry, metered = true, random = Random(1)))
        assertEquals(
            "huge.wav",
            BirdSongPlaylist.pickSegment(entry, metered = false, random = Random(1))?.fileName
        )
    }

    @Test
    fun testShuffledOrderIsAPermutationWithoutRepeats() {
        val random = Random(42)
        repeat(10) {
            val order = BirdSongPlaylist.shuffledOrder(50, random)
            assertEquals(50, order.size)
            assertEquals("轮内不重复", 50, order.toSet().size)
            assertEquals("元素齐全", (0 until 50).toSet(), order.toSet())
        }
        val shuffled = BirdSongPlaylist.shuffledOrder(50, Random(1))
        assertFalse("洗过之后不该还是原顺序", shuffled == BirdSongPlaylist.sequentialOrder(50))
    }

    @Test
    fun testPlanAddCountsDuplicatesAndEmptyOnes() {
        val existing = listOf(entry(1, segments = listOf(call("a.mp3", 1000))))
        val candidates = listOf(
            entry(1, segments = listOf(call("a.mp3", 1000))),   // 已在列表
            entry(2, segments = listOf(call("b.mp3", 2000))),   // 新增
            entry(3, segments = emptyList()),                    // 无素材
            entry(4, segments = listOf(call("big.wav", 60_000_000))), // 新增但需要 Wi-Fi
        )
        val outcome = BirdSongPlaylist.planAdd(existing, candidates)
        assertEquals(listOf(2, 4), outcome.added.map { it.speciesId })
        assertEquals(1, outcome.skippedExisting)
        assertEquals(1, outcome.skippedNoMaterial)
        assertEquals(1, outcome.wifiOnly)
    }

    @Test
    fun testPlanAddTwiceAddedIsIdempotent() {
        val candidates = listOf(entry(7, segments = listOf(call("c.mp3", 3000))))
        val first = BirdSongPlaylist.planAdd(emptyList(), candidates)
        val second = BirdSongPlaylist.planAdd(first.added, candidates)
        assertTrue(second.added.isEmpty())
        assertEquals(1, second.skippedExisting)
    }
}
