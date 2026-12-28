package cn.cyber_nest.pica.core.database.seed

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class BirdSeedDataTest {

    @Test
    fun testSeedDataIntegrity() {
        val birds = BirdSeedData.commonBirds
        assertTrue("Seed data should contain at least 20 species", birds.size >= 20)

        // 检查 ID 唯一性
        val ids = birds.map { it.id }
        assertEquals("All bird IDs must be unique", ids.distinct().size, ids.size)

        // 检查关键字段非空
        for (bird in birds) {
            assertTrue("Chinese name should not be blank", bird.chineseName.isNotBlank())
            assertTrue("Pinyin should not be blank", bird.pinyin.isNotBlank())
            assertTrue("Pinyin abbreviation should not be blank", bird.pinyinAbbr.isNotBlank())
            assertTrue("Scientific name should not be blank", bird.scientificName.isNotBlank())
            assertTrue("Order name should not be blank", bird.orderName.isNotBlank())
            assertTrue("Family name should not be blank", bird.familyName.isNotBlank())
        }

        // 检查代表性鸟种
        val magpie = birds.find { it.chineseName == "喜鹊" }
        assertNotNull(magpie)
        assertEquals("Pica serica", magpie?.scientificName)
        assertEquals("xq", magpie?.pinyinAbbr)

        val bulbul = birds.find { it.chineseName == "白头鹎" }
        assertNotNull(bulbul)
        assertEquals("btb", bulbul?.pinyinAbbr)
        assertEquals("Pycnonotus sinensis", bulbul?.scientificName)
    }
}
