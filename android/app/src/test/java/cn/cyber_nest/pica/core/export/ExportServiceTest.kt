package cn.cyber_nest.pica.core.export

import cn.cyber_nest.pica.core.database.dao.ObservationWithSpecies
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class ExportServiceTest {

    private val exportService = ExportService()

    private fun observation(
        id: Long,
        speciesId: Int,
        chineseName: String,
        scientificName: String,
        count: Int,
        isLifeFirst: Boolean = false,
        notes: String? = null
    ) = ObservationWithSpecies(
        id = id,
        tripId = null,
        speciesId = speciesId,
        speciesChineseName = chineseName,
        speciesScientificName = scientificName,
        orderName = "雀形目",
        familyName = "鹎科",
        protectionLevel = "三有",
        count = count,
        timestamp = 1727246400000L,
        latitude = 39.9042,
        longitude = 116.4074,
        altitude = 45.0,
        locationName = "奥森公园",
        photoUris = emptyList(),
        notes = notes,
        isLifeFirst = isLifeFirst
    )

    @Test
    fun testExportToCsv() {
        val observations = listOf(
            observation(
                id = 1,
                speciesId = 1,
                chineseName = "喜鹊",
                scientificName = "Pica serica",
                count = 2,
                isLifeFirst = true,
                notes = "在树梢鸣叫"
            )
        )

        val csv = exportService.exportToCsv(observations)
        assertTrue(csv.contains("喜鹊"))
        assertTrue(csv.contains("Pica serica"))
        assertTrue(csv.contains("奥森公园"))
        assertTrue(csv.contains("是")) // isLifeFirst
    }

    @Test
    fun testExportToBirdReportTsv() {
        val observations = listOf(
            observation(1, 3, "白头鹎", "Pycnonotus sinensis", 3),
            observation(2, 4, "麻雀", "Passer montanus", 2),
            observation(3, 3, "白头鹎", "Pycnonotus sinensis", 5)
        )

        val tsv = exportService.exportToBirdReportTsv(observations)

        // 表头 + 制表符分隔；同名鸟种合并成一行、数量累加
        assertEquals("中文名\t数量\n白头鹎\t8\n麻雀\t2\n", tsv)
    }

    @Test
    fun testExportToBirdReportTsvEmpty() {
        assertEquals("中文名\t数量\n", exportService.exportToBirdReportTsv(emptyList()))
    }
}
