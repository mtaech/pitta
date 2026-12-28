package cn.cyber_nest.pica.core.voice

import android.content.Context
import java.io.File

/**
 * 汉字 → 拼音（无声调）工具，用于把语音识别结果按**读音**匹配鸟种。
 *
 * 中文语音识别最典型的错误就是把鸟名听成同音字：
 * 「大山雀 què」→「大山却 què」、「白头鹎 bēi」→「白头杯 bēi」。
 * 按汉字做包含匹配必然落空，按拼音匹配就能对上。
 *
 * 拼音表放在 assets/pinyin_hanzi.txt，格式 `汉字<TAB>读音1,读音2`，
 * 数据来源 mozillazg/pinyin-data (MIT)，只保留常用汉字区。
 * 多音字保留多个读音，组合出的候选串有上限（见 [MAX_CANDIDATES]）。
 */
object PinyinUtil {

    private const val ASSET = "pinyin_hanzi.txt"

    /** 表中查不到的字用竖线占位，避免匹配跨过未知字 */
    private const val GAP = "|"

    @Volatile
    private var table: Map<Char, List<String>>? = null

    fun isReady(): Boolean = table != null

    /** 在 Application 启动时调用一次即可（幂等，约 2.6 万行） */
    fun init(context: Context) {
        if (table != null) return
        val loaded = runCatching {
            context.assets.open(ASSET).bufferedReader().use { reader -> parse(reader.readLines()) }
        }.getOrNull()
        if (!loaded.isNullOrEmpty()) table = loaded
    }

    /** 单元测试 / 无 Context 场景 */
    fun initFromFile(file: File) {
        if (table != null || !file.isFile) return
        val loaded = runCatching { parse(file.readLines()) }.getOrNull()
        if (!loaded.isNullOrEmpty()) table = loaded
    }

    private fun parse(lines: List<String>): Map<Char, List<String>> {
        val map = HashMap<Char, List<String>>(32768)
        for (line in lines) {
            val tab = line.indexOf('\t')
            if (tab <= 0 || tab >= line.length - 1) continue
            map[line[0]] = line.substring(tab + 1).split(',').filter { it.isNotEmpty() }
        }
        return map
    }

    private fun readings(ch: Char): List<String>? = table?.get(ch)

    /** 每个字取首读音拼起来的整句拼音 */
    fun fullPinyin(text: String): String {
        val t = table ?: return ""
        val sb = StringBuilder(text.length * 3)
        for (ch in text) {
            val r = t[ch]
            sb.append(if (r.isNullOrEmpty()) GAP else r[0])
        }
        return sb.toString()
    }

    /**
     * 生成 [text] 里所有「连续 1..maxLen 个字」的拼音串（多音字有限展开）。
     *
     * 关键点是**只在音节边界上对齐**：如果直接拿整句拼音做子串匹配，
     * 「鹗 e」这种单音节鸟名会被任何含字母 e 的句子误命中（真实踩过）。
     */
    fun syllableWindows(text: String, maxLen: Int = 8, maxPerWindow: Int = 16): Set<String> {
        val t = table ?: return emptySet()
        val result = HashSet<String>()
        for (start in text.indices) {
            var variants = listOf("")
            val upper = minOf(start + maxLen, text.length)
            for (end in start until upper) {
                val readings = t[text[end]] ?: listOf(GAP)
                val expanded = ArrayList<String>(variants.size * readings.size)
                for (prefix in variants) {
                    for (r in readings) expanded.add(prefix + r)
                }
                variants = if (expanded.size <= maxPerWindow) expanded else expanded.take(maxPerWindow)
                result.addAll(variants)
            }
        }
        return result
    }

    /**
     * 按「字的个数」分组的拼音窗口：结果下标 i 对应连续 i+1 个字的组合。
     * 近音匹配要用同样字数的窗口去比，否则编辑距离没有意义。
     */
    fun syllableWindowsByLength(text: String, maxChars: Int = 8, maxPerWindow: Int = 16): List<Set<String>> {
        val t = table ?: return emptyList()
        val result = ArrayList<MutableSet<String>>()
        for (start in text.indices) {
            var variants = listOf("")
            val upper = minOf(start + maxChars, text.length)
            for (end in start until upper) {
                val readings = t[text[end]] ?: listOf(GAP)
                val expanded = ArrayList<String>(variants.size * readings.size)
                for (prefix in variants) {
                    for (r in readings) expanded.add(prefix + r)
                }
                variants = if (expanded.size <= maxPerWindow) expanded else expanded.take(maxPerWindow)
                val index = end - start
                while (result.size <= index) result.add(HashSet())
                result[index].addAll(variants)
            }
        }
        return result
    }

    /** 带上限的编辑距离（超过 limit 提前返回 limit+1） */
    fun editDistance(a: String, b: String, limit: Int): Int {
        if (a == b) return 0
        if (kotlin.math.abs(a.length - b.length) > limit) return limit + 1
        var prev = IntArray(b.length + 1) { it }
        val current = IntArray(b.length + 1)
        for (i in 1..a.length) {
            current[0] = i
            var rowMin = current[0]
            for (j in 1..b.length) {
                val cost = if (a[i - 1] == b[j - 1]) 0 else 1
                current[j] = minOf(prev[j] + 1, current[j - 1] + 1, prev[j - 1] + cost)
                if (current[j] < rowMin) rowMin = current[j]
            }
            if (rowMin > limit) return limit + 1
            System.arraycopy(current, 0, prev, 0, current.size)
        }
        return prev[b.length]
    }

    /**
     * 在 [text] 中找出读音等于 [pinyin] 的字串区间（同音字也认）。
     * 用于把原话里的「大山却」替换/剔除掉，避免它跑进备注。
     */
    fun findBySound(text: String, pinyin: String, expectedChars: Int): IntRange? {
        if (table == null || pinyin.isBlank() || text.isEmpty()) return null
        val target = pinyin.lowercase()
        val lengths = listOf(expectedChars, expectedChars + 1, expectedChars - 1)
            .filter { it in 1..text.length }
        for (len in lengths) {
            for (start in 0..text.length - len) {
                if (fullPinyin(text.substring(start, start + len)) == target) {
                    return start until (start + len)
                }
            }
        }
        return null
    }
}
