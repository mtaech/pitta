package cn.cyber_nest.pica.feature.species.ui

import java.util.Locale
import kotlin.math.abs
import kotlin.math.round

/**
 * plume_wire 档案字段 → 中文展示文案。
 *
 * AVONET 的类别字段接口给的是英文原值（取值与定义见 docs/avonet-codes.md），
 * 中文标签只在 UI 层映射；许可署名不在这里拼，各区块按接口值原样展示。
 *
 * 全部是纯函数：未知取值原样返回，不吞信息、也不猜。
 */
internal object PlumeLabels {

    fun habitat(code: String?): String? = code.trimmed()?.let {
        when (it) {
            "Forest" -> "林地"
            "Shrubland" -> "灌丛"
            "Woodland" -> "疏林"
            "Grassland" -> "草地"
            "Wetland" -> "湿地"
            "Marine" -> "海洋"
            "Rock" -> "岩石"
            "Human Modified" -> "人工环境"
            "Coastal" -> "海岸"
            "Riverine" -> "河岸"
            "Desert" -> "荒漠"
            else -> it
        }
    }

    fun habitatDensity(value: Int?): String? = when (value) {
        1 -> "密林/密灌丛"
        2 -> "半开放"
        3 -> "开阔"
        else -> null
    }

    fun migration(value: Int?): String? = when (value) {
        1 -> "留鸟"
        2 -> "部分迁徙"
        3 -> "候鸟"
        else -> null
    }

    fun primaryLifestyle(code: String?): String? = code.trimmed()?.let {
        when (it) {
            "Insessorial" -> "栖枝"
            "Terrestrial" -> "地栖"
            "Generalist" -> "无专一"
            "Aerial" -> "空中"
            "Aquatic" -> "水栖"
            else -> it
        }
    }

    fun trophicLevel(code: String?): String? = code.trimmed()?.let {
        when (it) {
            "Carnivore" -> "肉食"
            "Herbivore" -> "植食"
            "Omnivore" -> "杂食"
            "Scavenger" -> "食腐"
            else -> it
        }
    }

    fun trophicNiche(code: String?): String? = code.trimmed()?.let {
        when (it) {
            "Invertivore" -> "食无脊椎动物"
            "Omnivore" -> "杂食"
            "Frugivore" -> "食果"
            "Aquatic predator" -> "水域捕食"
            "Granivore" -> "食种子"
            "Nectarivore" -> "食蜜"
            "Vertivore" -> "食脊椎动物"
            "Herbivore terrestrial" -> "陆生植食"
            "Herbivore aquatic" -> "水生植食"
            "Scavenger" -> "食腐"
            else -> it
        }
    }

    /**
     * 食性与 Web 端同一套规则：细分（trophic_niche，60% 口径）更具体就以它为主，
     * 粗分（trophic_level，70% 口径）只在能提供额外信息时括注，
     * 避免两行并排出现「杂食 / 水域捕食」这种看着自相矛盾的组合。
     */
    fun diet(level: String?, niche: String?): String? {
        val coarse = trophicLevel(level)
        val fine = trophicNiche(niche)
        return when {
            coarse == null && fine == null -> null
            fine == null -> coarse
            coarse == null -> fine
            niche?.trim() == "Omnivore" && coarse != "杂食" -> "杂食（" + coarse + "为主）"
            level?.trim() == "Omnivore" && fine != "杂食" -> fine + "（杂食性）"
            else -> fine
        }
    }

    /** 数值：整数就写整数，否则保留 1 位小数（AVONET 给的是种均值，1 位足够）。 */
    fun number(value: Double?): String? {
        val v = value ?: return null
        if (!v.isFinite()) return null
        val rounded = round(v)
        return if (abs(v - rounded) < 0.05) {
            rounded.toLong().toString()
        } else {
            String.format(Locale.US, "%.1f", v)
        }
    }

    /** 分布区：km² 换成「万 km²」，与体型数值同样只留 1 位小数。 */
    fun rangeWanKm2(value: Double?): String? {
        val v = value ?: return null
        if (!v.isFinite() || v <= 0.0) return null
        return number(v / 10000.0)
    }

    /** song / call / both / other → 鸣唱 / 鸣叫 / 两者 / 其他 */
    fun soundClass(code: String?): String? = code.trimmed()?.let {
        when (it.lowercase(Locale.US)) {
            "song" -> "鸣唱"
            "call" -> "鸣叫"
            "both" -> "两者"
            "other" -> "其他"
            else -> it
        }
    }

    /** obs_dt 是 "2026-10-16 09:12"（无时区，北京时间）；行内只显示「月-日」。 */
    fun recentDate(raw: String?): String? {
        val text = raw.trimmed() ?: return null
        return if (text.length >= 10) text.substring(5, 10) else text
    }

    /** how_many 为空显示「—」而不是 0（android.md 第 4 节）。 */
    fun howMany(value: Int?): String = value?.toString() ?: "—"

    /**
     * 配图署名一行：[attribution] + [license]。
     *
     * iNaturalist 给的 attribution 本身已经带许可字样（如
     * `(c) Jagdish Singh Negi, some rights reserved (CC BY)`），再拼一次 `cc-by`
     * 就成了「(CC BY) · cc-by」这种同义重复。只有 attribution 里看不出许可时
     * （例如只有作者名）才补许可代码——两样都是许可要求的必填项，不能整体省掉。
     */
    fun imageCredit(attribution: String?, license: String?): String? {
        val credit = attribution?.trim()?.takeIf { it.isNotEmpty() }
        val code = license?.trim()?.takeIf { it.isNotEmpty() }
        return when {
            credit == null && code == null -> null
            credit == null -> code
            code == null -> credit
            containsLicenseMention(credit) -> credit
            else -> "$credit / $code"
        }
    }

    /** attribution 里是否已经出现过许可字样（CC BY / CC BY-SA / CC0 / Public Domain）。 */
    private fun containsLicenseMention(text: String): Boolean {
        val lower = text.lowercase(Locale.US)
        return lower.contains("cc by") ||
            lower.contains("cc-by") ||
            lower.contains("cc0") ||
            lower.contains("cc 0") ||
            lower.contains("public domain")
    }

    private fun String?.trimmed(): String? = this?.trim()?.takeIf { it.isNotEmpty() }
}
