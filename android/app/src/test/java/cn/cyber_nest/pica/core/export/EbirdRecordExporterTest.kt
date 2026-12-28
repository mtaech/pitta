package cn.cyber_nest.pica.core.export

import cn.cyber_nest.pica.core.database.entity.BirdReportRecordEntity
import cn.cyber_nest.pica.core.database.entity.PlumeSpeciesEntity
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayInputStream
import java.util.zip.ZipInputStream

class EbirdRecordExporterTest {

    private val lookup = EbirdRecordExporter.SpeciesLookup(
        listOf(
            PlumeSpeciesEntity(
                backendId = 101L,
                zhName = "白头鹎",
                scientificName = "Pycnonotus sinensis",
                enName = "Light-vented Bulbul",
                syncedAt = 0L
            )
        )
    )

    @Test
    fun `buildReportCsv outputs official eBird Checklist Format matrix`() {
        val records = listOf(
            BirdReportRecordEntity(
                id = 1,
                activityId = 9001,
                taxonName = "白头鹎",
                latinName = "Pycnonotus sinensis",
                englishName = null,
                startTime = "2026-05-12 07:30",
                endTime = "2026-05-12 09:00",
                provinceName = "江苏省",
                cityName = "南京市",
                districtName = "玄武区",
                pointName = "紫金山",
                taxonCount = 3,
                plumeSpeciesId = 101L
            ),
            BirdReportRecordEntity(
                id = 2,
                activityId = 9001,
                taxonName = "白头鹎",
                latinName = "Pycnonotus sinensis",
                startTime = "2026-05-12 08:15",
                endTime = "2026-05-12 09:00",
                provinceName = "江苏省",
                cityName = "南京市",
                pointName = "紫金山",
                taxonCount = 2,
                plumeSpeciesId = 101L
            )
        )

        val csv = EbirdRecordExporter.buildReportCsv(records, lookup)
        val lines = csv.trimEnd().lines()
        assertEquals(15, lines.size) // 14 meta rows + 1 merged species row

        val row1 = parseCsvLine(lines[0])
        assertEquals(3, row1.size)
        assertEquals("", row1[0])
        assertTrue(row1[2].contains("紫金山"))

        val row4 = parseCsvLine(lines[3])
        assertEquals("Date", row4[0])
        assertEquals("05/12/2026", row4[2])

        val row5 = parseCsvLine(lines[4])
        assertEquals("Start Time", row5[0])
        assertEquals("07:30", row5[2])

        val row6 = parseCsvLine(lines[5])
        assertEquals("State", row6[0])
        assertEquals("32", row6[2])

        val row7 = parseCsvLine(lines[6])
        assertEquals("Country", row7[0])
        assertEquals("CN", row7[2])

        val row10 = parseCsvLine(lines[9])
        assertEquals("Duration (min)", row10[0])
        assertEquals("90", row10[2])

        val row15 = parseCsvLine(lines[14])
        assertEquals("Light-vented Bulbul", row15[0])
        assertEquals("5", row15[2])
    }

    @Test
    fun `buildAllReportsZip batches checklists up to 48 per csv plus readme`() {
        val records = listOf(
            BirdReportRecordEntity(
                id = 1,
                activityId = 1001,
                taxonName = "白头鹎",
                latinName = "Pycnonotus sinensis",
                startTime = "2026-05-12 07:30",
                provinceName = "江苏省",
                pointName = "紫金山",
                taxonCount = 2
            ),
            BirdReportRecordEntity(
                id = 2,
                activityId = 1002,
                taxonName = "喜鹊",
                latinName = "Pica serica",
                englishName = "Oriental Magpie",
                startTime = "2026-05-13 08:00",
                provinceName = "香港特别行政区",
                pointName = "米埔",
                taxonCount = 4
            )
        )

        val (zipBytes, count) = EbirdRecordExporter.buildAllReportsZip(records, lookup)
        assertEquals(2, count)

        val entries = mutableListOf<String>()
        ZipInputStream(ByteArrayInputStream(zipBytes)).use { zis ->
            var entry = zis.nextEntry
            while (entry != null) {
                entries.add(entry.name)
                entry = zis.nextEntry
            }
        }
        assertEquals(2, entries.size) // 1 batch csv + 导入说明.txt
        assertTrue(entries.any { it.startsWith("ebird_checklist_batch_01_") && it.endsWith(".csv") })
        assertTrue(entries.contains("导入说明.txt"))
    }

    private fun parseCsvLine(line: String): List<String> {
        val out = mutableListOf<String>()
        val cur = StringBuilder()
        var inQuotes = false
        var i = 0
        while (i < line.length) {
            val c = line[i]
            when {
                c == '"' && inQuotes && i + 1 < line.length && line[i + 1] == '"' -> {
                    cur.append('"')
                    i++
                }
                c == '"' -> inQuotes = !inQuotes
                c == ',' && !inQuotes -> {
                    out.add(cur.toString())
                    cur.clear()
                }
                else -> cur.append(c)
            }
            i++
        }
        out.add(cur.toString())
        return out
    }
}
