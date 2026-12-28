package cn.cyber_nest.pica.feature.species.data

import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesEntry

/**
 * 把后端鸟种目录对齐到本地 bird_species 名录（纯函数，不碰数据库／网络，单测直接打）。
 *
 * 为什么要映射：目录页和详情弹层都以本地名录为主键（bird_species.id），
 * 后端条目只有它自己的 id；映射建好之后，列表才能按本地种取缩略图、详情才能按本地种拉档案。
 *
 * 匹配优先级（高 → 低）：
 * 1. 学名（scientific_name）大小写不敏感完全相等；
 * 2. 后端 aliases 里 `key_type=latin` 且值等于本地学名；
 * 3. 后端 aliases 里 `key_type=zh_name` 且值等于本地中文名；多个来源同时命中时
 *    优先 `source=zheng4`（郑四名录是大陆主用名），其余来源平级，按后端 id 兜底。
 *
 * 冲突规则：一个本地种只取一个后端种、一个后端种只落一个本地种。
 * 所有「本地种 × 后端种」候选按（匹配优先级 → 来源优先级 → 后端 id → 本地 id）排序后贪心分配，
 * 先到先得；被挤掉的候选通过 [onRejected] 回调交给调用方记日志，不在纯函数里碰 android.util.Log。
 */
object PlumeSpeciesMatcher {

    /** 匹配需要的本地名录字段（只取映射用得到的，避免把整个 BirdSpeciesEntity 拖进来） */
    data class LocalSpeciesRef(
        val id: Int,
        val scientificName: String,
        val chineseName: String,
    )

    /** 匹配等级：数字越小越可信 */
    private const val RANK_SCIENTIFIC_NAME = 0
    private const val RANK_LATIN_ALIAS = 1
    private const val RANK_ZH_ALIAS = 2

    /** zh_name 别名的来源优先级：郑四第一，其余同档 */
    private const val SOURCE_PRIORITY_ZHENG4 = 0
    private const val SOURCE_PRIORITY_OTHER = 1

    private data class Candidate(
        val localId: Int,
        val entry: PlumeSpeciesEntry,
        val rank: Int,
        val sourcePriority: Int,
    )

    /**
     * @return 本地 bird_species.id → 后端条目；没有匹配上的本地种/后端条目都不出现在结果里。
     * @param onRejected 冲突淘汰回调（中文描述，生产实现接到 Log.w，单测可忽略）
     */
    fun buildIndex(
        localSpecies: List<LocalSpeciesRef>,
        entries: List<PlumeSpeciesEntry>,
        onRejected: (String) -> Unit = {},
    ): Map<Int, PlumeSpeciesEntry> {
        if (localSpecies.isEmpty() || entries.isEmpty()) return emptyMap()

        val candidates = ArrayList<Candidate>()
        for (local in localSpecies) {
            val localSci = local.scientificName.trim()
            val localZh = local.chineseName.trim()
            if (localSci.isEmpty() && localZh.isEmpty()) continue
            for (entry in entries) {
                val match = bestMatch(localSci, localZh, entry) ?: continue
                candidates.add(Candidate(local.id, entry, match.first, match.second))
            }
        }
        if (candidates.isEmpty()) return emptyMap()

        candidates.sortWith(
            compareBy<Candidate>(
                { it.rank },
                { it.sourcePriority },
                { it.entry.id },
                { it.localId },
            )
        )

        val index = LinkedHashMap<Int, PlumeSpeciesEntry>()
        val usedBackendIds = HashSet<Long>()
        for (candidate in candidates) {
            if (index.containsKey(candidate.localId)) {
                onRejected(
                    "本地种 ${candidate.localId} 已映射到更可信的后端条目，" +
                        "丢弃候选 ${candidate.entry.id}（${candidate.entry.scientificName}）"
                )
                continue
            }
            if (!usedBackendIds.add(candidate.entry.id)) {
                onRejected(
                    "后端种 ${candidate.entry.id}（${candidate.entry.scientificName}）" +
                        "已被其他本地种占用，丢弃候选本地种 ${candidate.localId}"
                )
                continue
            }
            index[candidate.localId] = candidate.entry
        }
        return index
    }

    /** 返回 (匹配等级, 来源优先级)；一个后端条目对同一个本地种只取最可信的那条别名。 */
    private fun bestMatch(
        localSci: String,
        localZh: String,
        entry: PlumeSpeciesEntry,
    ): Pair<Int, Int>? {
        if (localSci.isNotEmpty() && entry.scientificName.trim().equals(localSci, ignoreCase = true)) {
            return RANK_SCIENTIFIC_NAME to SOURCE_PRIORITY_ZHENG4
        }
        if (localSci.isNotEmpty()) {
            val latinHit = entry.aliases.filter {
                it.keyType.equals("latin", ignoreCase = true) &&
                    it.keyValue.trim().equals(localSci, ignoreCase = true)
            }
            if (latinHit.isNotEmpty()) {
                return RANK_LATIN_ALIAS to latinHit.minOf { sourcePriority(it.source) }
            }
        }
        if (localZh.isNotEmpty()) {
            val zhHit = entry.aliases.filter {
                it.keyType.equals("zh_name", ignoreCase = true) && it.keyValue.trim() == localZh
            }
            if (zhHit.isNotEmpty()) {
                return RANK_ZH_ALIAS to zhHit.minOf { sourcePriority(it.source) }
            }
        }
        return null
    }

    private fun sourcePriority(source: String): Int =
        if (source.equals("zheng4", ignoreCase = true)) SOURCE_PRIORITY_ZHENG4 else SOURCE_PRIORITY_OTHER
}
