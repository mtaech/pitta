package cn.cyber_nest.pica.core.player

import cn.cyber_nest.pica.core.birdcall.BirdCallLibrary
import kotlin.random.Random

/** 单段素材的体积上限；超过就算"需要 Wi-Fi"（原始 WAV 最大 113MB） */
const val WIFI_ONLY_BYTES = 5L * 1024 * 1024

/**
 * 播放列表里的一条 —— 一种鸟。
 *
 * [segments] 直接带上该鸟种的候选录音（BirdCallLibrary 已按 mp3 优先、体积升序排好）。
 */
data class BirdSongEntry(
    val speciesId: Int,
    val chineseName: String,
    val scientificName: String,
    val segments: List<BirdCallLibrary.BirdCall> = emptyList(),
    /** 通知栏第二条：英文名比拉丁名好认，拉丁名画在封面上 */
    val englishName: String = "",
    /** 通知栏封面的取色依据；数据源异常时留空，退化成主题主色 */
    val protectionLevel: String = "",
) {
    /** 最小一段的体积；没有任何素材时为 -1 */
    val smallestBytes: Long get() = segments.minOfOrNull { it.bytes } ?: -1L

    /** 挑不出 ≤5MB 的段 → 计费网络下听不了，列表里要标「需要 Wi-Fi」 */
    val needsWifiOnly: Boolean get() = segments.isEmpty() || smallestBytes > WIFI_ONLY_BYTES
}

/** 一次加入的结果，用来给确认框/提示计数 */
data class AddOutcome(
    val added: List<BirdSongEntry> = emptyList(),
    val skippedExisting: Int = 0,
    val skippedNoMaterial: Int = 0,
) {
    /** 新增里有多少种只能在 Wi-Fi 下听 */
    val wifiOnly: Int get() = added.count { it.needsWifiOnly }
}

/** 听鸟鸣的播放列表纯逻辑（不碰 Android，方便单测） */
object BirdSongPlaylist {

    /**
     * 挑这一段：≤5MB 的 mp3 优先，其次 ≤5MB 的任意格式；
     * 只剩大体积素材时，计费网络下返回 null（调用方跳过这条并提示需要 Wi-Fi）。
     */
    fun pickSegment(
        entry: BirdSongEntry,
        metered: Boolean,
        random: Random,
    ): BirdCallLibrary.BirdCall? {
        if (entry.segments.isEmpty()) return null
        val small = entry.segments.filter { it.bytes <= WIFI_ONLY_BYTES }
        val pool = when {
            small.isNotEmpty() -> small
            metered -> return null
            else -> entry.segments
        }
        val mp3 = pool.filter { it.isMp3 }
        val choice = mp3.ifEmpty { pool }
        return choice[random.nextInt(choice.size)]
    }

    /** 顺序播放的游标序列 */
    fun sequentialOrder(size: Int): List<Int> = List(size) { it }

    /** 一轮随机播放的顺序：洗牌，轮内不重复 */
    fun shuffledOrder(size: Int, random: Random): List<Int> {
        val order = MutableList(size) { it }
        for (i in size - 1 downTo 1) {
            val j = random.nextInt(i + 1)
            val tmp = order[i]
            order[i] = order[j]
            order[j] = tmp
        }
        return order
    }

    /** 把候选鸟种并入现有列表：已存在的跳过，没有任何素材的跳过 */
    fun planAdd(existing: List<BirdSongEntry>, candidates: List<BirdSongEntry>): AddOutcome {
        val known = existing.mapTo(HashSet()) { it.speciesId }
        val added = ArrayList<BirdSongEntry>(candidates.size)
        var duplicate = 0
        var noMaterial = 0
        for (candidate in candidates) {
            if (candidate.segments.isEmpty()) {
                noMaterial++
                continue
            }
            if (!known.add(candidate.speciesId)) {
                duplicate++
                continue
            }
            added.add(candidate)
        }
        return AddOutcome(added = added, skippedExisting = duplicate, skippedNoMaterial = noMaterial)
    }
}
