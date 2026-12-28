package cn.cyber_nest.pica.core.voice

import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity

data class ParsedVoiceObservation(
    val rawText: String,
    val matchedSpecies: BirdSpeciesEntity?,
    val candidateSpecies: List<BirdSpeciesEntity>,
    val count: Int,
    val notes: String?
)

object VoiceObservationParser {

    private val PREFIX_REGEX = Regex("^(看到|看见|发现|发现了|记录到|记录|听见|听到|观测到|目击到|目击|有)\\s*")

    private val CHINESE_NUMBER_MAP = mapOf(
        "一" to 1, "二" to 2, "两" to 2, "俩" to 2, "三" to 3, "四" to 4,
        "五" to 5, "六" to 6, "七" to 7, "八" to 8, "九" to 9, "十" to 10,
        "十一" to 11, "十二" to 12, "十三" to 13, "十四" to 14, "十五" to 15,
        "十六" to 16, "十七" to 17, "十八" to 18, "十九" to 19, "二十" to 20,
        "三十" to 30, "四十" to 40, "五十" to 50
    )

    fun parse(rawText: String, allSpecies: List<BirdSpeciesEntity>): ParsedVoiceObservation {
        val trimmed = rawText.trim()
        if (trimmed.isEmpty()) {
            return ParsedVoiceObservation(
                rawText = rawText,
                matchedSpecies = null,
                candidateSpecies = emptyList(),
                count = 1,
                notes = null
            )
        }

        // 1. 提取数量
        val (count, countPhrase) = extractCount(trimmed)

        // 2. 匹配鸟种
        val (matchedSpecies, candidateSpecies, speciesPhrase) = matchSpecies(trimmed, allSpecies)

        // 3. 提取行为备注
        val notes = extractNotes(trimmed, matchedSpecies, countPhrase)

        return ParsedVoiceObservation(
            rawText = rawText,
            matchedSpecies = matchedSpecies,
            candidateSpecies = candidateSpecies,
            count = count,
            notes = notes
        )
    }

    private fun extractCount(text: String): Pair<Int, String?> {
        // 先检查特殊短语
        if (text.contains("一对")) {
            return Pair(2, "一对")
        }
        if (text.contains("两对")) {
            return Pair(4, "两对")
        }
        if (text.contains("一群") || text.contains("一大群")) {
            return Pair(10, if (text.contains("一大群")) "一大群" else "一群")
        }
        if (text.contains("一小群") || text.contains("几只")) {
            return Pair(3, if (text.contains("一小群")) "一小群" else "几只")
        }
        if (text.contains("十几只")) {
            return Pair(12, "十几只")
        }
        if (text.contains("几十只")) {
            return Pair(20, "几十只")
        }

        // 匹配阿拉伯数字: 3只, 10个, 2羽, 5
        val arabicRegex = Regex("(\\d+)\\s*(只|个|羽|头|群)?")
        val arabicMatch = arabicRegex.find(text)
        if (arabicMatch != null) {
            val num = arabicMatch.groupValues[1].toIntOrNull() ?: 1
            return Pair(num.coerceIn(1, 9999), arabicMatch.value)
        }

        // 匹配中文数字: 两只, 三只, 十五只
        val chineseRegex = Regex("([一二两俩三四五六七八九十]+)\\s*(只|个|羽|头|群)")
        val chineseMatch = chineseRegex.find(text)
        if (chineseMatch != null) {
            val numStr = chineseMatch.groupValues[1]
            val num = parseChineseNumber(numStr)
            return Pair(num.coerceIn(1, 9999), chineseMatch.value)
        }

        return Pair(1, null)
    }

    private fun parseChineseNumber(str: String): Int {
        CHINESE_NUMBER_MAP[str]?.let { return it }

        if (str.startsWith("十") && str.length == 2) {
            val unit = CHINESE_NUMBER_MAP[str.substring(1)] ?: 0
            return 10 + unit
        }
        if (str.endsWith("十") && str.length == 2) {
            val tens = CHINESE_NUMBER_MAP[str.substring(0, 1)] ?: 1
            return tens * 10
        }
        if (str.contains("十") && str.length == 3) {
            val tens = CHINESE_NUMBER_MAP[str.substring(0, 1)] ?: 1
            val units = CHINESE_NUMBER_MAP[str.substring(2)] ?: 0
            return tens * 10 + units
        }
        return 1
    }

    private fun matchSpecies(
        text: String,
        allSpecies: List<BirdSpeciesEntity>
    ): Triple<BirdSpeciesEntity?, List<BirdSpeciesEntity>, String?> {
        val cleanText = text.replace(Regex("[,.!?，。！？\\s]"), "")

        // 1. 中文名精确包含匹配 (如"灰喜鹊"优先于"喜鹊")
        val exactMatches = allSpecies
            .filter { cleanText.contains(it.chineseName) }
            .sortedByDescending { it.chineseName.length }

        // 2. 按读音匹配：把识别结果转成拼音再和鸟种拼音对齐。
        //    中文 ASR 最常见的错误就是把鸟名听成同音字
        //    （大山雀 què → 大山却 què、白头鹎 bēi → 白头杯 bēi），
        //    按汉字匹配会落空，按拼音就能对上。
        val windows = PinyinUtil.syllableWindows(cleanText)
        val byPinyin = if (windows.isEmpty()) {
            emptyList()
        } else {
            allSpecies
                .filter { species ->
                    species.pinyin.isNotBlank() && windows.contains(species.pinyin.lowercase())
                }
                .sortedByDescending { it.chineseName.length }
        }

        // 3. 精确命中与同音命中合并，仍然最长优先：
        //    "一只西葬毛腿沙鸡" 精确含"毛腿沙鸡"、同音含更长的"西藏毛腿沙鸡"，后者才对
        val merged = (exactMatches + byPinyin)
            .distinctBy { it.id }
            .sortedByDescending { it.chineseName.length }
        if (merged.isNotEmpty()) {
            return Triple(merged.first(), merged.take(5), merged.first().chineseName)
        }

        // 4. 近音匹配：n/l、-n/-ng 这类混淆（白鹡鸰 bǎi jí líng → 白吉林 bǎi jí lín）
        //    只在上面都没命中时才做，且要求鸟名拼音足够长，避免噪声
        val nearMatches = findNearPronunciation(cleanText, allSpecies)
        if (nearMatches.isNotEmpty()) {
            return Triple(nearMatches.first(), nearMatches.take(5), nearMatches.first().chineseName)
        }

        // 5. 用户直接输入拼音/简拼 (如 btb)
        val pinyinMatches = allSpecies.filter { species ->
            val abbr = species.pinyinAbbr.lowercase()
            cleanText.lowercase().contains(abbr) || cleanText.lowercase().contains(species.pinyin.lowercase())
        }.take(5)

        if (pinyinMatches.isNotEmpty()) {
            return Triple(pinyinMatches.first(), pinyinMatches, pinyinMatches.first().chineseName)
        }

        // 6. 部分重合/模糊匹配 (如果用户只说了"山雀"，匹配所有含"山雀"的常见鸟种)
        // 查找 cleanText 中可能包含的鸟名后缀/属名，或鸟名中包含 cleanText 片段
        val fuzzyMatches = allSpecies.filter { species ->
            val name = species.chineseName
            name.length >= 2 && cleanText.contains(name.takeLast(2))
        }.sortedByDescending { it.protectionLevel != "常见" }.take(5)

        if (fuzzyMatches.isNotEmpty()) {
            return Triple(fuzzyMatches.first(), fuzzyMatches, null)
        }

        return Triple(null, emptyList(), null)
    }

    /**
     * 近音匹配：把识别结果里「字数相同的连续字」转成拼音，和鸟种拼音比编辑距离。
     * 只允许差 1 个字母、且鸟名拼音至少 8 个字母（白鹡鸰 bai ji ling ↔ 白吉林 bai ji lin），
     * 短拼音的偶然命中概率太高，不做近音。
     */
    private fun findNearPronunciation(
        text: String,
        allSpecies: List<BirdSpeciesEntity>
    ): List<BirdSpeciesEntity> {
        val windowsByLength = PinyinUtil.syllableWindowsByLength(text)
        if (windowsByLength.isEmpty()) return emptyList()
        val scored = ArrayList<Pair<BirdSpeciesEntity, Int>>()
        for (species in allSpecies) {
            val pinyin = species.pinyin.lowercase()
            val syllables = species.chineseName.length
            // 名字越短、拼音越短，"差一个字母"的偶然命中概率越高：
            // 黑鹱 heihu ↔ 合出 hechu、戴胜 daisheng ↔ 带上 daishang。
            // 所以近音匹配只针对「3 个字以上、拼音 8 个字母以上」的鸟名，实测 20 句普通口语 0 误伤
            if (pinyin.length < 8 || syllables < 3 || syllables > windowsByLength.size) continue
            val windows = windowsByLength[syllables - 1]
            if (windows.isEmpty()) continue
            var best = Int.MAX_VALUE
            for (window in windows) {
                val distance = PinyinUtil.editDistance(window, pinyin, 1)
                if (distance < best) best = distance
                if (best == 0) break
            }
            if (best <= 1) scored.add(species to best)
        }
        return scored
            .sortedWith(compareBy({ it.second }, { -it.first.chineseName.length }))
            .map { it.first }
    }

    private fun extractNotes(
        originalText: String,
        matchedSpecies: BirdSpeciesEntity?,
        countPhrase: String?
    ): String? {
        var processed = originalText.trim()

        // 移除开头常见无意义引导词
        processed = PREFIX_REGEX.replace(processed, "")

        // 移除匹配到的鸟种名
        val speciesName = matchedSpecies?.chineseName
        if (!speciesName.isNullOrBlank()) {
            if (processed.contains(speciesName)) {
                processed = processed.replaceFirst(speciesName, "")
            } else {
                // 同音字场景（原话里写的是「大山却」），按读音定位后剔除
                val range = PinyinUtil.findBySound(processed, matchedSpecies.pinyin, speciesName.length)
                if (range != null) {
                    processed = processed.substring(0, range.first) + processed.substring(range.last + 1)
                }
            }
        }

        // 移除匹配到的数量词
        if (!countPhrase.isNullOrBlank()) {
            processed = processed.replaceFirst(countPhrase, "")
        }

        // 清理标点和冗余空白
        processed = processed.replace(Regex("^[，。！？,.!\\s]+|[，。！？,.!\\s]+$"), "").trim()

        return when {
            processed.isNotBlank() -> processed
            originalText.isNotBlank() -> "语音速记：$originalText"
            else -> null
        }
    }
}
