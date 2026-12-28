package cn.cyber_nest.pica.core.export

import cn.cyber_nest.pica.core.database.dao.ObservationWithSpecies
import java.io.ByteArrayInputStream
import java.util.zip.ZipInputStream
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class BirdListXlsxTest {

    private fun observation(id: Long, chineseName: String, count: Int) = ObservationWithSpecies(
        id = id,
        tripId = null,
        speciesId = id.toInt(),
        speciesChineseName = chineseName,
        speciesScientificName = "Scientific name",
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
        notes = null,
        isLifeFirst = false
    )

    private fun parts(bytes: ByteArray): Map<String, String> {
        val out = LinkedHashMap<String, String>()
        ZipInputStream(ByteArrayInputStream(bytes)).use { zip ->
            while (true) {
                val entry = zip.nextEntry ?: break
                out[entry.name] = zip.readBytes().toString(Charsets.UTF_8)
            }
        }
        return out
    }

    private fun workbook(rows: List<BirdListRow>) = parts(BirdListXlsx.toBytes(rows))

    @Test fun rowsMergeTheSameSpeciesAndAddUpCounts() {
        val rows = BirdListXlsx.rowsOf(listOf(observation(1, "麻雀", 10), observation(2, "白头鹎", 2), observation(3, "麻雀", 2)))
        assertEquals(listOf(BirdListRow("麻雀", 12), BirdListRow("白头鹎", 2)), rows)
    }

    @Test fun textListIsTwoTabSeparatedColumns() {
        val text = BirdListXlsx.toText(listOf(BirdListRow("麻雀", 12)))
        assertEquals("中文名\t数量\n麻雀\t12\n", text)
    }

    @Test fun workbookContainsEveryPartExcelAndWeChatNeed() {
        val parts = workbook(listOf(BirdListRow("麻雀", 12)))
        listOf(
            "[Content_Types].xml",
            "_rels/.rels",
            "docProps/core.xml",
            "docProps/app.xml",
            "xl/workbook.xml",
            "xl/_rels/workbook.xml.rels",
            "xl/styles.xml",
            "xl/sharedStrings.xml",
            "xl/worksheets/sheet1.xml"
        ).forEach { assertNotNull("缺少 $it", parts[it]) }
    }

    @Test fun stringsGoThroughSharedStringsInsteadOfInlineStrings() {
        val parts = workbook(listOf(BirdListRow("麻雀", 12)))
        val sheet = parts.getValue("xl/worksheets/sheet1.xml")
        assertFalse("inlineStr 在微信预览里显示为空", sheet.contains("inlineStr"))
        assertTrue(sheet.contains("t=\"s\""))
        val sst = parts.getValue("xl/sharedStrings.xml")
        assertTrue(sst.contains("中文名"))
        assertTrue(sst.contains("数量"))
        assertTrue(sst.contains("麻雀"))
    }

    @Test fun everyStringCellIndexPointsIntoTheSharedTable() {
        val parts = workbook(listOf(BirdListRow("麻雀", 12), BirdListRow("白头鹎", 3)))
        val sheet = parts.getValue("xl/worksheets/sheet1.xml")
        val sst = parts.getValue("xl/sharedStrings.xml")
        val uniqueCount = Regex("uniqueCount=\"(\\d+)\"").find(sst)!!.groupValues[1].toInt()
        val indexes = Regex("<c r=\"A\\d+\"(?: s=\"\\d+\")? t=\"s\"><v>(\\d+)</v>")
            .findAll(sheet)
            .map { it.groupValues[1].toInt() }
            .toList()
        assertEquals("表头 + 两行鸟种", 3, indexes.size)
        indexes.forEach { assertTrue("索引 $it 越界", it in 0 until uniqueCount) }
    }

    @Test fun countCellsStayNumericSoTheyNeverDependOnFonts() {
        val sheet = workbook(listOf(BirdListRow("麻雀", 12))).getValue("xl/worksheets/sheet1.xml")
        assertTrue(sheet.contains("<c r=\"B2\"><v>12</v></c>"))
    }

    @Test fun contentTypesAndRelationshipsAllResolve() {
        val parts = workbook(listOf(BirdListRow("麻雀", 12)))
        Regex("PartName=\"([^\"]+)\"").findAll(parts.getValue("[Content_Types].xml")).forEach {
            assertNotNull("内容类型指向了不存在的部件 " + it.groupValues[1], parts[it.groupValues[1].removePrefix("/")])
        }
        val wbRels = parts.getValue("xl/_rels/workbook.xml.rels")
        Regex("Target=\"([^\"]+)\"").findAll(wbRels).forEach {
            assertNotNull("workbook 关系指向了不存在的部件 " + it.groupValues[1], parts["xl/" + it.groupValues[1]])
        }
    }

    @Test fun sheetNameAndDimensionAreWritten() {
        val parts = workbook(listOf(BirdListRow("麻雀", 12), BirdListRow("白头鹎", 3)))
        assertTrue(parts.getValue("xl/workbook.xml").contains("name=\"鸟单\""))
        assertTrue(parts.getValue("xl/worksheets/sheet1.xml").contains("ref=\"A1:B3\""))
    }

    @Test fun specialCharactersAreEscapedSoTheFileStaysValid() {
        val sst = workbook(listOf(BirdListRow("A&B <x> \"q\" 'z'", 1)))
            .getValue("xl/sharedStrings.xml")
        assertTrue(sst.contains("A&amp;B &lt;x&gt; &quot;q&quot; &apos;z&apos;"))
    }

    @Test fun sharedFileNameDropsIllegalCharacters() {
        assertEquals("卧龙山.xlsx", BirdListXlsx.fileNameOf("卧龙山"))
        assertEquals("a_b_c.xlsx", BirdListXlsx.fileNameOf("a/b:c"))
        assertEquals("鸟单.xlsx", BirdListXlsx.fileNameOf("   "))
    }
}
