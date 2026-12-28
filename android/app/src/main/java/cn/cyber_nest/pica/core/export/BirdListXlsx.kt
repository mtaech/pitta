package cn.cyber_nest.pica.core.export

import cn.cyber_nest.pica.core.database.dao.ObservationWithSpecies
import java.io.ByteArrayOutputStream
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

/** 鸟单的一行：中文名 + 数量，同一鸟种已合并计数 */
data class BirdListRow(
    val chineseName: String,
    val count: Int,
)

/**
 * 鸟单的 Excel 导出。
 *
 * xlsx 是一个装着固定几个 XML 的 zip，这里手写最小结构，不引入 POI。
 *
 * 字符串一律走 sharedStrings（`t="s"` + 索引），**不要**用 inlineStr：
 * Excel / WPS 导出的文件都是前者，而微信内置的预览引擎只认前者 ——
 * 用 inlineStr 时数字照常显示、所有文字单元格却是空的（真机验证过）。
 *
 * 结构：[Content_Types].xml + _rels/.rels + docProps/{core,app}.xml +
 * xl/workbook.xml + xl/_rels/workbook.xml.rels + xl/styles.xml +
 * xl/sharedStrings.xml + xl/worksheets/sheet1.xml。
 */
object BirdListXlsx {

    const val MIME = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"

    private const val XML_DECL = """<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"""

    private const val CONTENT_TYPES = XML_DECL + """
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
<Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/>
<Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
<Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>
</Types>"""

    private const val ROOT_RELS = XML_DECL + """
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/>
</Relationships>"""

    private const val WORKBOOK_RELS = XML_DECL + """
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>
</Relationships>"""

    /** fonts 0 = 正文，1 = 表头加粗；不含任何需要 theme1.xml 的引用 */
    private const val STYLES = XML_DECL + """
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<fonts count="2">
<font><sz val="11"/><color rgb="FF000000"/><name val="Calibri"/><charset val="134"/></font>
<font><b/><sz val="11"/><color rgb="FF000000"/><name val="Calibri"/><charset val="134"/></font>
</fonts>
<fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>
<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>
<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
<cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/></cellXfs>
<cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles>
</styleSheet>"""

    private const val CORE_PROPS = XML_DECL + """
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<dc:creator>Pica</dc:creator><cp:lastModifiedBy>Pica</cp:lastModifiedBy>
</cp:coreProperties>"""

    private const val APP_PROPS = XML_DECL + """
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes">
<Application>Pica</Application>
</Properties>"""

    private const val WORKBOOK_TEMPLATE = XML_DECL + """
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<sheets><sheet name="{SHEET}" sheetId="1" r:id="rId1"/></sheets>
</workbook>"""

    /** 把一批目击压成鸟单：同一中文名合并成一行、数量累加，保持首次出现的顺序 */
    fun rowsOf(observations: List<ObservationWithSpecies>): List<BirdListRow> {
        val totals = LinkedHashMap<String, Int>()
        for (obs in observations) {
            totals[obs.speciesChineseName] = (totals[obs.speciesChineseName] ?: 0) + obs.count
        }
        return totals.map { BirdListRow(it.key, it.value) }
    }

    /** 纯文本鸟单：每行「中文名 <Tab> 数量」，粘进表格就是两列 */
    fun toText(rows: List<BirdListRow>): String = buildString {
        append("中文名\t数量\n")
        for (row in rows) {
            append(row.chineseName).append('\t').append(row.count).append('\n')
        }
    }

    fun toBytes(rows: List<BirdListRow>, sheetName: String = "鸟单"): ByteArray {
        val shared = LinkedHashMap<String, Int>()
        fun intern(value: String): Int {
            shared[value]?.let { return it }
            val next = shared.size
            shared[value] = next
            return next
        }
        val headerName = intern("中文名")
        val headerCount = intern("数量")
        val nameIndexes = rows.map { intern(it.chineseName) }

        val out = ByteArrayOutputStream()
        ZipOutputStream(out).use { zip ->
            zip.putText("[Content_Types].xml", CONTENT_TYPES)
            zip.putText("_rels/.rels", ROOT_RELS)
            zip.putText("docProps/core.xml", CORE_PROPS)
            zip.putText("docProps/app.xml", APP_PROPS)
            zip.putText("xl/workbook.xml", workbookXml(sheetName))
            zip.putText("xl/_rels/workbook.xml.rels", WORKBOOK_RELS)
            zip.putText("xl/styles.xml", STYLES)
            zip.putText("xl/sharedStrings.xml", sharedStringsXml(shared, 2 + rows.size))
            zip.putText("xl/worksheets/sheet1.xml", sheetXml(rows, nameIndexes, headerName, headerCount))
        }
        return out.toByteArray()
    }

    /** 分享出去的文件名：去掉路径分隔符和 Excel 不认的字符 */
    fun fileNameOf(tripTitle: String): String {
        val illegal = charArrayOf('/', '\\', ':', '*', '?', '"', '<', '>', '|', '\r', '\n', '\t')
        val cleaned = tripTitle.map { if (it in illegal) '_' else it }.joinToString("").trim().trim('.')
        return (if (cleaned.isBlank()) "鸟单" else cleaned).take(60) + ".xlsx"
    }

    private fun workbookXml(sheetName: String): String =
        WORKBOOK_TEMPLATE.replace("{SHEET}", escape(sheetName.take(31)))

    private fun sharedStringsXml(shared: Map<String, Int>, cellCount: Int): String {
        val sb = StringBuilder(XML_DECL)
        sb.append("<sst xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" count=\"")
            .append(cellCount)
            .append("\" uniqueCount=\"")
            .append(shared.size)
            .append("\">")
        for (value in shared.keys) {
            sb.append("<si><t xml:space=\"preserve\">").append(escape(value)).append("</t></si>")
        }
        sb.append("</sst>")
        return sb.toString()
    }

    private fun sheetXml(
        rows: List<BirdListRow>,
        nameIndexes: List<Int>,
        headerName: Int,
        headerCount: Int,
    ): String {
        val sb = StringBuilder(XML_DECL)
        sb.append("<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">")
        sb.append("<dimension ref=\"A1:B").append(rows.size + 1).append("\"/>")
        sb.append("<sheetViews><sheetView workbookViewId=\"0\"/></sheetViews>")
        sb.append("<sheetFormatPr defaultRowHeight=\"15\"/>")
        sb.append("<cols><col min=\"1\" max=\"1\" width=\"24\" customWidth=\"1\"/>")
        sb.append("<col min=\"2\" max=\"2\" width=\"10\" customWidth=\"1\"/></cols>")
        sb.append("<sheetData>")
        sb.append("<row r=\"1\"><c r=\"A1\" s=\"1\" t=\"s\"><v>").append(headerName)
            .append("</v></c><c r=\"B1\" s=\"1\" t=\"s\"><v>").append(headerCount)
            .append("</v></c></row>")
        rows.forEachIndexed { index, row ->
            val line = index + 2
            sb.append("<row r=\"").append(line).append("\"><c r=\"A").append(line)
                .append("\" t=\"s\"><v>").append(nameIndexes[index])
                .append("</v></c><c r=\"B").append(line).append("\"><v>").append(row.count)
                .append("</v></c></row>")
        }
        sb.append("</sheetData></worksheet>")
        return sb.toString()
    }

    private fun ZipOutputStream.putText(path: String, content: String) {
        putNextEntry(ZipEntry(path))
        write(content.toByteArray(Charsets.UTF_8))
        closeEntry()
    }

    private fun escape(text: String): String = buildString(text.length) {
        for (c in text) {
            when (c) {
                '&' -> append("&amp;")
                '<' -> append("&lt;")
                '>' -> append("&gt;")
                '"' -> append("&quot;")
                '\'' -> append("&apos;")
                else -> append(c)
            }
        }
    }
}
