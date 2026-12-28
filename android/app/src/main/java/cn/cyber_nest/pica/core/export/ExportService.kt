package cn.cyber_nest.pica.core.export

import cn.cyber_nest.pica.core.database.dao.ObservationWithSpecies
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

class ExportService {

    private val dateFormat = SimpleDateFormat("yyyy-MM-dd HH:mm:ss", Locale.getDefault())

    /**
     * 导出为通用 CSV 格式
     */
    fun exportToCsv(observations: List<ObservationWithSpecies>): String {
        val sb = StringBuilder()
        sb.append("ID,中文鸟名,学名,目,科,保护级别,数量,观测时间,纬度,经度,海拔,地点,首见加新,备注\n")
        for (obs in observations) {
            val dateStr = dateFormat.format(Date(obs.timestamp))
            val safeNotes = (obs.notes ?: "").replace(",", "，").replace("\n", " ")
            val safeLocation = (obs.locationName ?: "").replace(",", "，")
            sb.append("${obs.id},")
                .append("${obs.speciesChineseName},")
                .append("${obs.speciesScientificName},")
                .append("${obs.orderName},")
                .append("${obs.familyName},")
                .append("${obs.protectionLevel},")
                .append("${obs.count},")
                .append("$dateStr,")
                .append("${obs.latitude},")
                .append("${obs.longitude},")
                .append("${obs.altitude ?: ""},")
                .append("$safeLocation,")
                .append(if (obs.isLifeFirst) "是" else "否")
                .append(",$safeNotes\n")
        }
        return sb.toString()
    }

    /**
     * 行程鸟单：同一鸟种的多条目击合并成一行、数量累加。
     *
     * 鸟单要的是「这次看到了哪些鸟、各多少只」，同名多行会被当成重复鸟种；
     * 复制文本与导出 xlsx 共用这份数据。
     */
    fun birdListRows(observations: List<ObservationWithSpecies>): List<BirdListRow> =
        BirdListXlsx.rowsOf(observations)

    /**
     * 导出为观鸟记录中心的鸟种清单格式：每行「中文名 <Tab> 数量」。
     */
    fun exportToBirdReportTsv(observations: List<ObservationWithSpecies>): String =
        BirdListXlsx.toText(birdListRows(observations))
}
