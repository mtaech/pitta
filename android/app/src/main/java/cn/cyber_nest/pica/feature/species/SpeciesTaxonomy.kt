package cn.cyber_nest.pica.feature.species

import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity

/** 分类树节点：目（children = 科），科（children 为空） */
data class SpeciesTaxonNode(
    val name: String,
    val count: Int,
    val children: List<SpeciesTaxonNode> = emptyList()
)

/** 图鉴 × 生涯目标鸟种筛选状态 */
enum class SeenFilter(val label: String) {
    ALL("全部"),
    UNSEEN("未见"),
    SEEN("已见"),
}

/**
 * 图鉴分类筛选的纯逻辑（不碰 Room / Android，方便单测）。
 *
 * 历史坑：之前「目」的筛选是把目名（如"雀形目"）当搜索词丢给
 * `searchSpecies()` 的 LIKE 查询，而那个查询只搜鸟名/拼音/学名，
 * 必然 0 条 —— 看起来就是"筛选没用、全是空的"。现在按字段过滤。
 */
object SpeciesTaxonomy {

    /** 保护等级的展示顺序；名录里出现其他级别时排在末尾 */
    private val protectionRank = listOf("国家一级", "国家二级", "三有")

    /** 目 → 科 → 种的两级树，顺序沿用传入列表的顺序（名录 id 顺序） */
    fun build(all: List<BirdSpeciesEntity>): List<SpeciesTaxonNode> =
        all.groupBy { it.orderName }.map { (order, inOrder) ->
            SpeciesTaxonNode(
                name = order,
                count = inOrder.size,
                children = inOrder.groupBy { it.familyName }.map { (family, inFamily) ->
                    SpeciesTaxonNode(name = family, count = inFamily.size)
                }
            )
        }

    fun filter(
        all: List<BirdSpeciesEntity>,
        order: String?,
        family: String?,
        query: String,
        regionSpecies: Set<Int>? = null,
        protectionLevel: String? = null,
        monthSpecies: Set<Int>? = null,
        seenFilter: SeenFilter = SeenFilter.ALL,
        seenSpeciesIds: Set<Int>? = null,
    ): List<BirdSpeciesEntity> = all.filter { species ->
        (order == null || species.orderName == order) &&
            (family == null || species.familyName == family) &&
            (regionSpecies == null || species.id in regionSpecies) &&
            (protectionLevel == null || species.protectionLevel == protectionLevel) &&
            (monthSpecies == null || species.id in monthSpecies) &&
            (seenFilter == SeenFilter.ALL || seenSpeciesIds == null ||
                (seenFilter == SeenFilter.SEEN && species.id in seenSpeciesIds) ||
                (seenFilter == SeenFilter.UNSEEN && species.id !in seenSpeciesIds)) &&
            matches(species, query)
    }

    /**
     * 保护等级分布（名录里实际出现过的级别 + 各级种数），供筛选台铺 chip。
     * 只认数据里真实存在的级别 —— 名录换版本、级别改名都不用改这里。
     */
    fun protectionBreakdown(all: List<BirdSpeciesEntity>): List<SpeciesTaxonNode> =
        all.groupBy { it.protectionLevel }
            .map { (level, species) -> SpeciesTaxonNode(name = level, count = species.size) }
            .sortedWith(
                compareBy(
                    { node -> protectionRank.indexOf(node.name).let { if (it < 0) protectionRank.size else it } },
                    { it.name }
                )
            )

    fun matches(species: BirdSpeciesEntity, query: String): Boolean {
        if (query.isBlank()) return true
        val q = query.trim().lowercase()
        return species.chineseName.contains(q) ||
            species.pinyin.lowercase().contains(q) ||
            species.pinyinAbbr.lowercase().contains(q) ||
            species.scientificName.lowercase().contains(q) ||
            species.englishName.lowercase().contains(q)
    }
}
