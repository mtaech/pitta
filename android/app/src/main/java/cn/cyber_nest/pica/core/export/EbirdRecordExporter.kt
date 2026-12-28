package cn.cyber_nest.pica.core.export

import cn.cyber_nest.pica.core.database.entity.BirdReportRecordEntity
import cn.cyber_nest.pica.core.database.entity.PlumeSpeciesEntity
import java.io.ByteArrayOutputStream
import java.time.Duration
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import java.util.Locale
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

/**
 * 将中国观鸟记录中心（birdreport.cn）的本地缓存记录转换为
 * eBird 官方批量导入格式：**eBird Checklist Format**（对齐 `ebird_checklist_format_sample.xls`）。
 *
 * 矩阵结构（每文件最多 48 份清单，即 A/B 两列 + 最多 48 列清单 = 50 列上限）：
 * - Row 1:  "", "", Location Name...
 * - Row 2:  "Latitude", "", ...
 * - Row 3:  "Longitude", "", ...
 * - Row 4:  "Date", "", MM/DD/YYYY...
 * - Row 5:  "Start Time", "", HH:mm...
 * - Row 6:  "State", "", stateCode...
 * - Row 7:  "Country", "", countryCode...
 * - Row 8:  "Protocol", "", Stationary/Historical...
 * - Row 9:  "Num Observers", "", 1...
 * - Row 10: "Duration (min)", "", minutes...
 * - Row 11: "All Obs Reported (Y/N)", "", Y/N...
 * - Row 12: "Dist Traveled (Miles)", "", ...
 * - Row 13: "Area Covered (Acres)", "", ...
 * - Row 14: "Notes", "", ...
 * - Row 15+: Species Common Name (Col A), "", count per checklist (Col C+)
 */
object EbirdRecordExporter {

    const val MIME_CSV = "text/csv"
    const val MIME_ZIP = "application/zip"
    private const val MAX_CHECKLISTS_PER_FILE = 48

    private val BR_DT_MINUTE = DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm", Locale.US)
    private val BR_DT_SECOND = DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm:ss", Locale.US)
    private val EBIRD_DATE = DateTimeFormatter.ofPattern("MM/dd/yyyy", Locale.US)
    private val EBIRD_TIME = DateTimeFormatter.ofPattern("HH:mm", Locale.US)

    /** 物种名称索引：优先用 plume_wire 骨干名录（AviList/eBird 英文名与学名）兜底 */
    class SpeciesLookup(catalog: List<PlumeSpeciesEntity>) {
        private val byId = catalog.associateBy { it.backendId }
        private val byZh = catalog.mapNotNull { sp ->
            sp.zhName?.trim()?.takeIf { it.isNotEmpty() }?.let { it to sp }
        }.toMap()
        private val bySci = catalog.associateBy { it.scientificName.trim().lowercase(Locale.US) }

        fun find(record: BirdReportRecordEntity): PlumeSpeciesEntity? {
            record.plumeSpeciesId?.let { id -> byId[id]?.let { return it } }
            record.latinName?.trim()?.lowercase(Locale.US)?.let { sci -> bySci[sci]?.let { return it } }
            return byZh[record.taxonName.trim()]
        }
    }

    private data class NormalizedChecklist(
        val locationName: String,
        val ebirdDate: String,
        val startTime: String,
        val stateCode: String,
        val countryCode: String,
        val protocol: String,
        val observers: String,
        val durationMin: String,
        val allReported: String,
        val notes: String,
        val speciesCounts: LinkedHashMap<String, Int>
    )

    /**
     * 导出单份报告为官方 eBird Checklist Format CSV（3 列：A=行标签/英文名，B=空，C=本份清单）。
     */
    fun buildReportCsv(
        records: List<BirdReportRecordEntity>,
        speciesLookup: SpeciesLookup,
        allReported: Boolean = true
    ): String {
        if (records.isEmpty()) return ""
        val checklist = normalizeChecklist(records, speciesLookup, allReported)
        return renderChecklistMatrixCsv(listOf(checklist))
    }

    /**
     * 全量导出：按报告归组，按 eBird 官方单文件 48 份清单上限自动分批生成 `.csv` 并打包为 `.zip`。
     */
    fun buildAllReportsZip(
        allRecords: List<BirdReportRecordEntity>,
        speciesLookup: SpeciesLookup,
        allReported: Boolean = true
    ): Pair<ByteArray, Int> {
        val grouped = allRecords.groupBy { rec ->
            rec.activityId?.let { "act_$it" }
                ?: "misc_${rec.startTime?.take(10).orEmpty()}_${rec.pointName.orEmpty()}"
        }.values.sortedByDescending { list ->
            list.mapNotNull { it.startTime }.minOrNull().orEmpty()
        }

        val checklists = grouped.mapNotNull { grp ->
            if (grp.isEmpty()) null else normalizeChecklist(grp, speciesLookup, allReported)
        }

        val out = ByteArrayOutputStream()
        var batchCount = 0
        ZipOutputStream(out).use { zip ->
            var start = 0
            while (start < checklists.size) {
                val end = minOf(start + MAX_CHECKLISTS_PER_FILE, checklists.size)
                val batch = checklists.subList(start, end)
                batchCount++
                val entryName = String.format(Locale.US, "ebird_checklist_batch_%02d_%d份.csv", batchCount, batch.size)
                zip.putNextEntry(ZipEntry(entryName))
                zip.write(renderChecklistMatrixCsv(batch).toByteArray(Charsets.UTF_8))
                zip.closeEntry()
                start = end
            }

            val readme = buildString {
                appendLine("Pica -> eBird Checklist Format 批量导入说明")
                appendLine("============================================")
                appendLine("1. 共转换 ${checklists.size} 份观鸟报告，按 eBird 官方单文件上限（48 份清单）打包为 $batchCount 个 .csv 批次文件。")
                appendLine("2. 格式严格对齐官方 eBird Checklist Format（前 14 行为清单元数据，第 15 行起为物种英文名与数量矩阵）。")
                appendLine("3. 打开 https://ebird.org/import/upload.form?theme=ebird 上传压缩包内的 .csv，格式选择「eBird Checklist Format」。")
                appendLine("4. 记录中心原始数据不含经纬度，上传后在 eBird 网页端为对应地点选择热点或点选位置即可。")
                appendLine("5. 提示：请勿用 Excel 打开后再保存 .csv，以免 Excel 自动改写 MM/DD/YYYY 日期格式。")
            }
            zip.putNextEntry(ZipEntry("导入说明.txt"))
            zip.write(readme.toByteArray(Charsets.UTF_8))
            zip.closeEntry()
        }
        return out.toByteArray() to checklists.size
    }

    private fun normalizeChecklist(
        records: List<BirdReportRecordEntity>,
        speciesLookup: SpeciesLookup,
        allReported: Boolean
    ): NormalizedChecklist {
        val parsedStarts = records.mapNotNull { parseDateTime(it.startTime) }
        val parsedEnds = records.mapNotNull { parseDateTime(it.endTime) }
        val checklistStart = parsedStarts.minOrNull()
        val checklistEnd = parsedEnds.maxOrNull()
        val durationMinutes = computeDurationMinutes(checklistStart, checklistEnd)

        val dateStr = checklistStart?.format(EBIRD_DATE)
            ?: extractFallbackDate(records.firstNotNullOfOrNull { it.startTime })
        val timeStr = checklistStart?.format(EBIRD_TIME) ?: ""
        val protocol = if (durationMinutes != null && durationMinutes > 0) "Stationary" else "Historical"
        val observers = if (protocol == "Stationary") "1" else ""
        val durationStr = durationMinutes?.toString() ?: ""

        val first = records.first()
        val locationName = buildLocationName(first)
        val (countryCode, stateCode) = resolveRegionCodes(first.provinceName)
        val notes = buildString {
            append("Imported from birdreport.cn")
            first.activityId?.let { append(" (activityId=").append(it).append(")") }
        }

        val speciesCounts = LinkedHashMap<String, Int>()
        for (rec in records) {
            val matched = speciesLookup.find(rec)
            val name = matched?.enName?.trim()?.takeIf { it.isNotEmpty() }
                ?: rec.englishName?.trim()?.takeIf { it.isNotEmpty() }
                ?: matched?.scientificName?.trim()?.takeIf { it.isNotEmpty() }
                ?: rec.latinName?.trim()?.takeIf { it.isNotEmpty() }
                ?: rec.taxonName.trim()
            if (name.isNotEmpty()) {
                speciesCounts[name] = (speciesCounts[name] ?: 0) + rec.taxonCount.coerceAtLeast(1)
            }
        }

        return NormalizedChecklist(
            locationName = locationName,
            ebirdDate = dateStr,
            startTime = timeStr,
            stateCode = stateCode,
            countryCode = countryCode,
            protocol = protocol,
            observers = observers,
            durationMin = durationStr,
            allReported = if (allReported) "Y" else "N",
            notes = notes,
            speciesCounts = speciesCounts
        )
    }

    private fun renderChecklistMatrixCsv(checklists: List<NormalizedChecklist>): String {
        if (checklists.isEmpty()) return ""
        val ncols = 2 + checklists.size
        val sb = StringBuilder()

        fun writeMetaRow(label: String, getter: (NormalizedChecklist) -> String) {
            val row = Array(ncols) { "" }
            row[0] = label
            for (i in checklists.indices) {
                row[2 + i] = getter(checklists[i])
            }
            appendCsvRow(sb, row)
        }

        writeMetaRow("") { it.locationName }
        writeMetaRow("Latitude") { "" }
        writeMetaRow("Longitude") { "" }
        writeMetaRow("Date") { it.ebirdDate }
        writeMetaRow("Start Time") { it.startTime }
        writeMetaRow("State") { it.stateCode }
        writeMetaRow("Country") { it.countryCode }
        writeMetaRow("Protocol") { it.protocol }
        writeMetaRow("Num Observers") { it.observers }
        writeMetaRow("Duration (min)") { it.durationMin }
        writeMetaRow("All Obs Reported (Y/N)") { it.allReported }
        writeMetaRow("Dist Traveled (Miles)") { "" }
        writeMetaRow("Area Covered (Acres)") { "" }
        writeMetaRow("Notes") { it.notes }

        val speciesOrder = LinkedHashSet<String>()
        for (c in checklists) {
            speciesOrder.addAll(c.speciesCounts.keys)
        }

        for (spName in speciesOrder) {
            val row = Array(ncols) { "" }
            row[0] = spName
            for (i in checklists.indices) {
                val count = checklists[i].speciesCounts[spName]
                if (count != null && count > 0) {
                    row[2 + i] = count.toString()
                }
            }
            appendCsvRow(sb, row)
        }
        return sb.toString()
    }

    fun singleReportFileName(records: List<BirdReportRecordEntity>): String =
        singleReportBaseName(records) + ".csv"

    fun allReportsZipFileName(reportCount: Int): String {
        val today = java.time.LocalDate.now().toString()
        return sanitizeFileName("ebird_checklists_${today}_${reportCount}份") + ".zip"
    }

    private fun singleReportBaseName(records: List<BirdReportRecordEntity>): String {
        val first = records.firstOrNull()
        val date = records.mapNotNull { it.startTime?.take(10) }.minOrNull().orEmpty().ifBlank { "unknown" }
        val place = listOfNotNull(first?.pointName, first?.cityName)
            .firstOrNull { it.isNotBlank() }
            .orEmpty()
            .ifBlank { "未标注地点" }
        val spCount = records.map { it.taxonName }.distinct().size
        return sanitizeFileName("ebird_${date}_${place}_${spCount}种").take(64)
    }

    private fun sanitizeFileName(raw: String): String {
        val illegal = charArrayOf('/', '\\', ':', '*', '?', '"', '<', '>', '|', '\r', '\n', '\t')
        return raw.map { if (it in illegal) '_' else it }.joinToString("").trim().trim('.')
            .ifBlank { "ebird_export" }
    }

    private fun buildLocationName(record: BirdReportRecordEntity): String {
        val parts = listOfNotNull(
            record.pointName?.trim()?.takeIf { it.isNotEmpty() },
            record.districtName?.trim()?.takeIf { it.isNotEmpty() },
            record.cityName?.trim()?.takeIf { it.isNotEmpty() }
        ).distinct()
        return parts.joinToString(", ").ifBlank {
            record.provinceName?.trim().orEmpty().ifBlank { "China" }
        }
    }

    private fun parseDateTime(raw: String?): LocalDateTime? {
        val text = raw?.trim()?.takeIf { it.isNotEmpty() } ?: return null
        return runCatching { LocalDateTime.parse(text, BR_DT_MINUTE) }.getOrNull()
            ?: runCatching { LocalDateTime.parse(text, BR_DT_SECOND) }.getOrNull()
    }

    private fun extractFallbackDate(raw: String?): String {
        val s = raw?.trim()?.take(10) ?: return ""
        val parts = s.split("-")
        return if (parts.size == 3 && parts[0].length == 4) {
            "${parts[1]}/${parts[2]}/${parts[0]}"
        } else {
            ""
        }
    }

    private fun computeDurationMinutes(start: LocalDateTime?, end: LocalDateTime?): Long? {
        if (start == null || end == null) return null
        val mins = Duration.between(start, end).toMinutes()
        return if (mins in 1..1440) mins else null
    }

    internal fun resolveRegionCodes(provinceName: String?): Pair<String, String> {
        val p = provinceName?.trim().orEmpty()
        if (p.isEmpty()) return "CN" to ""
        return when {
            p.startsWith("香港") -> "HK" to ""
            p.startsWith("澳门") -> "MO" to ""
            p.startsWith("台湾") -> "TW" to ""
            p.startsWith("北京") -> "CN" to "11"
            p.startsWith("天津") -> "CN" to "12"
            p.startsWith("河北") -> "CN" to "13"
            p.startsWith("山西") -> "CN" to "14"
            p.startsWith("内蒙古") -> "CN" to "15"
            p.startsWith("辽宁") -> "CN" to "21"
            p.startsWith("吉林") -> "CN" to "22"
            p.startsWith("黑龙江") -> "CN" to "23"
            p.startsWith("上海") -> "CN" to "31"
            p.startsWith("江苏") -> "CN" to "32"
            p.startsWith("浙江") -> "CN" to "33"
            p.startsWith("安徽") -> "CN" to "34"
            p.startsWith("福建") -> "CN" to "35"
            p.startsWith("江西") -> "CN" to "36"
            p.startsWith("山东") -> "CN" to "37"
            p.startsWith("河南") -> "CN" to "41"
            p.startsWith("湖北") -> "CN" to "42"
            p.startsWith("湖南") -> "CN" to "43"
            p.startsWith("广东") -> "CN" to "44"
            p.startsWith("广西") -> "CN" to "45"
            p.startsWith("海南") -> "CN" to "46"
            p.startsWith("重庆") -> "CN" to "50"
            p.startsWith("四川") -> "CN" to "51"
            p.startsWith("贵州") -> "CN" to "52"
            p.startsWith("云南") -> "CN" to "53"
            p.startsWith("西藏") -> "CN" to "54"
            p.startsWith("陕西") -> "CN" to "61"
            p.startsWith("甘肃") -> "CN" to "62"
            p.startsWith("青海") -> "CN" to "63"
            p.startsWith("宁夏") -> "CN" to "64"
            p.startsWith("新疆") -> "CN" to "65"
            else -> "CN" to ""
        }
    }

    private fun appendCsvRow(sb: StringBuilder, columns: Array<String>) {
        columns.forEachIndexed { index, raw ->
            if (index > 0) sb.append(',')
            val cleaned = raw.replace("\r", " ").replace("\n", " ")
            if (cleaned.contains(',') || cleaned.contains('"')) {
                sb.append('"').append(cleaned.replace("\"", "\"\"")).append('"')
            } else {
                sb.append(cleaned)
            }
        }
        sb.append("\r\n")
    }
}
