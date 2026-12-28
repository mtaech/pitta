package cn.cyber_nest.pica.core.birdtrace

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class BirdTraceClassifierTest {

    @Test
    fun `parseLabelsTsv parses fields and countries correctly`() {
        val labels = BirdTraceModelStore.parseLabelsTsv(
            listOf(
                "Passer montanus\tEurasian Tree Sparrow\t树麻雀\t1\t0\tCN,JP,KR",
                "Cardinalis cardinalis\tNorthern Cardinal\t北美红雀\t0\t0\tCA,MX,US",
                "Hybrid sp.\tHybrid\t杂交种\t1\t1\t"
            )
        )
        assertEquals(3, labels.size)
        assertEquals("树麻雀", labels[0].displayName)
        assertTrue(labels[0].inChina)
        assertEquals(setOf("CN", "JP", "KR"), labels[0].countries)
        assertTrue(!labels[1].inChina)
        assertTrue("US" in labels[1].countries)
        assertTrue(labels[2].hybrid)
        assertTrue(labels[2].countries.isEmpty())
    }

    @Test
    fun `parseCountriesTsv parses options correctly`() {
        val options = BirdTraceModelStore.parseCountriesTsv(
            listOf(
                "CN\t中国\tChina",
                "GLOBAL\t全球（不限地区）\tGlobal / Worldwide",
                "JP\t日本\tJapan"
            )
        )
        assertEquals(3, options.size)
        assertEquals("中国 (CN)", options[0].displayLabel)
        assertEquals("全球（不限地区）", options[1].displayLabel)
        assertEquals("日本 (JP)", options[2].displayLabel)
    }

    @Test
    fun `postprocessLogits masks hybrids and applies China or country soft prior`() {
        val labels = listOf(
            BirdTraceLabel(0, "Passer montanus", "Eurasian Tree Sparrow", "树麻雀", inChina = true, hybrid = false, countries = setOf("CN", "JP")),
            BirdTraceLabel(1, "Cardinalis cardinalis", "Northern Cardinal", "北美红雀", inChina = false, hybrid = false, countries = setOf("US", "CA")),
            BirdTraceLabel(2, "Hybrid sp.", "Hybrid", "杂交种", inChina = true, hybrid = true, countries = setOf("CN")),
            BirdTraceLabel(3, "Blindspot avis", "Blindspot Bird", "盲区鸟", inChina = false, hybrid = false, countries = emptySet())
        )
        // 北美红雀 raw logit 高出树麻雀 1.5，盲区鸟略低
        val logits = floatArrayOf(8.0f, 9.5f, 20.0f, 7.0f)

        // 中国模式：北美红雀被 -4.0 压过，树麻雀胜出；杂交种已过滤
        val cnTop = BirdTraceClassifier.postprocessLogits(logits, labels, countryCode = "CN", topK = 4)
        assertEquals(3, cnTop.size)
        assertEquals("树麻雀", cnTop[0].label.zhName)

        // 全球模式：不做软先验惩罚，北美红雀胜出
        val globalTop = BirdTraceClassifier.postprocessLogits(logits, labels, countryCode = "GLOBAL", topK = 4)
        assertEquals("北美红雀", globalTop[0].label.zhName)

        // 日本模式（JP）：树麻雀在 JP 不降权，北美红雀不在 JP 降权 -4.0，盲区鸟无分布数据恒不降权
        val jpTop = BirdTraceClassifier.postprocessLogits(logits, labels, countryCode = "JP", topK = 4)
        assertEquals("树麻雀", jpTop[0].label.zhName)
        assertEquals("盲区鸟", jpTop[1].label.zhName)
        assertEquals("北美红雀", jpTop[2].label.zhName)

        // 美国模式（US）：北美红雀在 US 不降权，树麻雀不在 US 被降权 -4.0
        val usTop = BirdTraceClassifier.postprocessLogits(logits, labels, countryCode = "US", topK = 4)
        assertEquals("北美红雀", usTop[0].label.zhName)
    }
}
