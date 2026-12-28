package cn.cyber_nest.pica.core.birdreport

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * 记录中心原始记录 → 本地缓存实体的字段规范化。
 * 重点：空串转 null、非法 id 归 null、只数至少 1，映射 id 由调用方传入。
 */
class BirdReportRecordMappingTest {

    @Test
    fun mapsFieldsAndTrims() {
        val record = BirdReportRecord(
            taxonId = 12L,
            taxonName = "  红喉歌鸲 ",
            latinName = " Calliope calliope ",
            englishName = "Siberian Rubythroat",
            startTime = "2026-09-20 06:30",
            endTime = "2026-09-20 08:00",
            pointName = " 奥林匹克森林公园 ",
            cityName = "北京市",
            provinceName = "北京市",
            districtName = "",
            activityId = 88L,
            serialId = "20260920abc",
            taxonCount = 3,
            outsideType = 0
        )

        val entity = record.toEntity(plumeSpeciesId = 777L, syncedAt = 1234L)

        assertEquals("红喉歌鸲", entity.taxonName)
        assertEquals("Calliope calliope", entity.latinName)
        assertEquals("奥林匹克森林公园", entity.pointName)
        assertNull("空串应转成 null", entity.districtName)
        assertEquals(3, entity.taxonCount)
        assertEquals(777L, entity.plumeSpeciesId)
        assertEquals(1234L, entity.syncedAt)
        assertEquals("20260920abc", entity.serialId)
    }

    @Test
    fun invalidIdsBecomeNull() {
        val record = BirdReportRecord(
            taxonId = -1L,
            taxonName = "麻雀",
            latinName = "Passer montanus",
            activityId = 0L,
            taxonCount = 0,
            outsideType = 1
        )

        val entity = record.toEntity()

        assertNull(entity.taxonId)
        assertNull(entity.activityId)
        assertEquals("只数最少按 1 记", 1, entity.taxonCount)
        assertEquals(1, entity.outsideType)
        assertNull(entity.plumeSpeciesId)
        assertNull(entity.serialId)
    }
}
