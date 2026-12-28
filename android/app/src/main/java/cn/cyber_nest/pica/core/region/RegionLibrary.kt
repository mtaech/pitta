package cn.cyber_nest.pica.core.region

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject

/**
 * 行政区划树节点：省 → 市 → 区县 三级。
 */
data class RegionNode(
    val code: String,
    val name: String,
    val children: List<RegionNode> = emptyList(),
)

/**
 * 筛选数据源库：地区 → 鸟种、月份 → 鸟种（图鉴的筛选依据）。
 *
 * 数据来自构建期生成的 assets（见仓库 tools/generate_region_data.mjs）：
 *  - [REGIONS_ASSET]  全国行政区划树，统计局行政区划码，结构与 adcode.json 同构：
 *                     [{ code, name, cities: [{ code, name, districts: [{ code, name }] }] }]
 *  - [SPECIES_ASSET]  观鸟记录中心 1980~2024 年县级名录汇总：
 *                     districts = { 区县码: [名录ID...] }
 *                     cities    = { 市码:    [名录ID...] }（记录只能落到市本级：东莞/中山/香港等）
 *                     provinces = { 省码:    [名录ID...] }（记录只能落到省本级：台湾等）
 *  - [MONTHS_ASSET]   观鸟记录中心月度名录汇总，**按种存**：
 *                     { "846": [1~12 月记录条数...], ... }，键 = 名录 id，值 = 12 个月；
 *                     跨年相加，一个种一年四季什么节奏全在里面（候鸟的冬天近 0、夏天旺）；
 *                     月份筛选用的「月 → 种」在加载时从这份剖面汇总出来
 *
 * 加载时把「市 = 市本级 ∪ 所辖区县」「省 = 省本级 ∪ 所辖市」的并集一次性算好，
 * 之后 [speciesIdsOf] 按任意一级行政区划码直接查。纯逻辑部分可用 [loadFromJson] 单测。
 */
object RegionLibrary {

    private const val MONTH_COUNT = 12

    /** 某个日历月：能筛到的鸟种 id + 记录条数（热度图用它算强度，不是鸟种数） */
    class MonthStat internal constructor(
        val speciesIds: Set<Int>,
        val records: Int,
    )

    private const val REGIONS_ASSET = "regions.json"
    private const val SPECIES_ASSET = "species_regions.json"
    private const val MONTHS_ASSET = "species_months.json"

    private class RegionState(
        val provinces: List<RegionNode>,
        private val districtSpecies: Map<String, Set<Int>>,
        private val citySpecies: Map<String, Set<Int>>,
        private val provinceSpecies: Map<String, Set<Int>>,
        private val monthIndex: MonthIndex,
    ) {
        /** code → 该区域覆盖的全部鸟种 id（区县 = 自身；市 = 自身 ∪ 区县；省 = 自身 ∪ 市） */
        private val resolved: Map<String, Set<Int>> = buildMap {
            for (province in provinces) {
                val provinceSet = HashSet<Int>()
                provinceSet.addAll(provinceSpecies[province.code].orEmpty())
                for (city in province.children) {
                    val citySet = HashSet<Int>()
                    citySet.addAll(citySpecies[city.code].orEmpty())
                    for (district in city.children) {
                        citySet.addAll(districtSpecies[district.code].orEmpty())
                    }
                    put(city.code, citySet)
                    provinceSet.addAll(citySet)
                }
                put(province.code, provinceSet)
            }
            // 兜底：不在省树里的孤儿区县也保留其原始数据
            for ((code, set) in districtSpecies) {
                if (!containsKey(code)) put(code, set)
            }
        }

        fun speciesIdsOf(code: String): Set<Int>? = resolved[code]

        fun speciesCountOf(code: String): Int = resolved[code]?.size ?: 0

        fun monthSpeciesIds(month: String): Set<Int>? = monthIndex.byMonth[month]?.speciesIds

        fun monthCount(month: String): Int = monthIndex.byMonth[month]?.speciesIds?.size ?: 0

        fun monthRecords(month: String): Int = monthIndex.byMonth[month]?.records ?: 0

        fun monthKeys(): List<String> = monthIndex.byMonth.keys.sorted()

        /** 某个种的 1~12 月记录条数；没有月度数据的种返回 null */
        fun speciesMonthRecords(speciesId: Int): IntArray? = monthIndex.bySpecies[speciesId]

        fun citiesOf(provinceCode: String): List<RegionNode> =
            provinces.firstOrNull { it.code == provinceCode }?.children.orEmpty()

        fun countiesOf(cityCode: String): List<RegionNode> =
            provinces.asSequence()
                .flatMap { it.children.asSequence() }
                .firstOrNull { it.code == cityCode }?.children.orEmpty()

        fun nameOf(code: String): String? {
            provinces.firstOrNull { it.code == code }?.let { return it.name }
            for (province in provinces) {
                for (city in province.children) {
                    if (city.code == code) return city.name
                    city.children.firstOrNull { it.code == code }?.let { return it.name }
                }
            }
            return null
        }

        /**
         * 行政区划码 → [省, 市, 区县] 名称，缺失/无信息量的层级自动省略。
         * 用于把离线定位解析出的 adcode 变成一句能显示的地名，如
         * 420111 → ["湖北省", "武汉市", "洪山区"]；110101 → ["北京市", "东城区"]。
         */
        fun namesOf(code: String): List<String> {
            for (province in provinces) {
                if (province.code == code) return listOf(province.name)
                for (city in province.children) {
                    if (city.code == code) return joinNames(province.name, city.name)
                    for (district in city.children) {
                        if (district.code == code) return joinNames(province.name, city.name, district.name)
                    }
                }
            }
            return emptyList()
        }

        private fun joinNames(vararg names: String): List<String> {
            val out = ArrayList<String>(names.size)
            for (name in names) {
                if (name.isBlank() || name in PLACEHOLDER_LEVELS) continue
                if (out.lastOrNull() == name) continue // 直辖市省市同名（北京市 · 北京市）
                out.add(name)
            }
            return out
        }
    }

    @Volatile
    private var state: RegionState? = null

    fun isLoaded(): Boolean = state != null

    /** 首次使用时从 assets 读取解析（约 1.5MB，几十毫秒），幂等 */
    fun ensureLoaded(context: Context) {
        if (state != null) return
        synchronized(this) {
            if (state != null) return
            val regionsJson = runCatching {
                context.assets.open(REGIONS_ASSET).bufferedReader().use { it.readText() }
            }.getOrNull() ?: return
            val speciesJson = runCatching {
                context.assets.open(SPECIES_ASSET).bufferedReader().use { it.readText() }
            }.getOrNull() ?: return
            // 月份数据缺失时不拦加载：地区筛选照常用，只是月份筛选拿到空集
            val monthsJson = runCatching {
                context.assets.open(MONTHS_ASSET).bufferedReader().use { it.readText() }
            }.getOrNull()
            loadFromJson(regionsJson, speciesJson, monthsJson)
        }
    }

    /** 便于单元测试直接喂 JSON */
    fun loadFromJson(regionsJson: String, speciesRegionsJson: String, speciesMonthsJson: String? = null) {
        state = parse(regionsJson, speciesRegionsJson, speciesMonthsJson)
    }

    private fun parse(
        regionsJson: String,
        speciesRegionsJson: String,
        speciesMonthsJson: String? = null,
    ): RegionState {
        val root = JSONArray(regionsJson)
        val provinces = ArrayList<RegionNode>(root.length())
        for (i in 0 until root.length()) {
            val prov = root.getJSONObject(i)
            val cities = ArrayList<RegionNode>()
            prov.optJSONArray("cities")?.let { cityArr ->
                for (j in 0 until cityArr.length()) {
                    val city = cityArr.getJSONObject(j)
                    val districts = ArrayList<RegionNode>()
                    city.optJSONArray("districts")?.let { distArr ->
                        for (k in 0 until distArr.length()) {
                            val d = distArr.getJSONObject(k)
                            districts.add(RegionNode(d.getString("code"), d.getString("name")))
                        }
                    }
                    cities.add(RegionNode(city.getString("code"), city.getString("name"), districts))
                }
            }
            provinces.add(RegionNode(prov.getString("code"), prov.getString("name"), cities))
        }

        val sr = JSONObject(speciesRegionsJson)
        return RegionState(
            provinces,
            parseRegionMap(sr.optJSONObject("districts")),
            parseRegionMap(sr.optJSONObject("cities")),
            parseRegionMap(sr.optJSONObject("provinces")),
            speciesMonthsJson?.let { parseMonths(it) } ?: MonthIndex.EMPTY,
        )
    }

    private fun parseRegionMap(obj: JSONObject?): Map<String, Set<Int>> {
        if (obj == null) return emptyMap()
        val map = HashMap<String, Set<Int>>(obj.length())
        for (key in obj.keys()) {
            val arr = obj.optJSONArray(key) ?: continue
            val set = HashSet<Int>(arr.length())
            for (i in 0 until arr.length()) set.add(arr.optInt(i))
            map[key] = set
        }
        return map
    }

    /** 从按种存的月度剖面汇总出「月 → 种 / 条数」 */
    private class MonthIndex(
        val bySpecies: Map<Int, IntArray>,
    ) {
        val byMonth: Map<String, MonthStat> = if (bySpecies.isEmpty()) emptyMap() else buildMap {
            val ids = Array(MONTH_COUNT) { HashSet<Int>() }
            val records = IntArray(MONTH_COUNT)
            for ((id, profile) in bySpecies) {
                for (m in 0 until MONTH_COUNT) {
                    val v = profile[m]
                    if (v <= 0) continue
                    records[m] += v
                    ids[m].add(id)
                }
            }
            for (m in 0 until MONTH_COUNT) {
                put("%02d".format(m + 1), MonthStat(ids[m], records[m]))
            }
        }

        companion object {
            val EMPTY = MonthIndex(emptyMap())
        }
    }

    /** 月份 JSON：{ "846": [12 个数] }；解析失败当作没有月度数据 */
    private fun parseMonths(json: String): MonthIndex {
        val bySpecies = runCatching {
            val root = JSONObject(json)
            buildMap<Int, IntArray> {
                for (key in root.keys()) {
                    val id = key.toIntOrNull() ?: continue
                    val arr = root.optJSONArray(key) ?: continue
                    val profile = IntArray(MONTH_COUNT)
                    for (m in 0 until minOf(arr.length(), MONTH_COUNT)) profile[m] = arr.optInt(m)
                    put(id, profile)
                }
            }
        }.getOrDefault(emptyMap())
        return MonthIndex(bySpecies)
    }

    fun provinces(): List<RegionNode> = state?.provinces.orEmpty()

    fun citiesOf(provinceCode: String): List<RegionNode> = state?.citiesOf(provinceCode).orEmpty()

    fun countiesOf(cityCode: String): List<RegionNode> = state?.countiesOf(cityCode).orEmpty()

    fun speciesIdsOf(code: String): Set<Int>? = state?.speciesIdsOf(code)

    fun speciesCountOf(code: String): Int = state?.speciesCountOf(code) ?: 0

    /** 月份 → 鸟种，键为 "01".."12"；数据缺失时返回空集 */
    fun monthSpeciesIds(month: String): Set<Int>? = state?.monthSpeciesIds(month)

    fun monthSpeciesCount(month: String): Int = state?.monthCount(month) ?: 0

    /** 该月的记录条数（热度图强度）；数据缺失时为 0 */
    fun monthRecordCount(month: String): Int = state?.monthRecords(month) ?: 0

    /** 数据里实际有的月份，已按 "01".."12" 排好序 */
    fun months(): List<String> = state?.monthKeys().orEmpty()

    /** 月份热度：每月的记录条数，缺月补 0，按月份排序 */
    fun monthHeat(): List<Pair<String, Int>> = months().map { it to monthRecordCount(it) }

    /** 某个种 1~12 月的记录条数（气候图用）；没有月度数据的种返回空列表 */
    fun speciesMonthRecords(speciesId: Int): List<Int> =
        state?.speciesMonthRecords(speciesId)?.toList().orEmpty()

    fun nameOf(code: String): String? = state?.nameOf(code)

    fun namesOf(code: String): List<String> = state?.namesOf(code).orEmpty()

    /** 这些层级名不承载地理信息（直辖市/港澳的伪市级、省直辖县级行政区），显示时跳过 */
    private val PLACEHOLDER_LEVELS = setOf(
        "省直辖县级行政区",
        "省直辖县级行政区划",
        "自治区直辖县级行政区划",
        "市辖区",
    )
}
