package cn.cyber_nest.pica.core.plume

import cn.cyber_nest.pica.core.plume.model.*
import org.json.JSONArray
import org.json.JSONObject

/**
 * PlumeWire 公开接口 JSON → App DTO 的解析器。
 *
 * 契约源头：plume_wire 仓库 `docs/contracts.md` §2 与 `docs/openapi.yaml`（以那两份为准）。
 *
 * 两条通用原则：
 * 1. 缺失字段、显式 null、类型不符一律降级成空值，不抛异常——历史数据里可选块经常整块缺席；
 * 2. 契约里带**强制署名义务**的字段（`image_attribution`/`image_license`、
 *    `intro.license`/`url`/`attribution`、`sound.recordist`/`license`/`page_url`）
 *    原样保留，必须由展示层跟对应内容一起渲染，不许丢。
 */
object PlumeJsonParser {

    fun parseObservations(jsonStr: String): PlumeObservationsResponse {
        val root = JSONObject(jsonStr)
        val total = root.optInt("total", 0)
        val totalRecords = root.optInt("total_records", total)
        val limit = root.optInt("limit", 50)
        val offset = root.optInt("offset", 0)
        val dataUpdatedAt = root.optStringNullable("data_updated_at")

        val items = mutableListOf<PlumeSighting>()
        val itemsArray = root.optJSONArray("items") ?: JSONArray()
        for (i in 0 until itemsArray.length()) {
            val obj = itemsArray.getJSONObject(i)
            items.add(parseSighting(obj))
        }

        return PlumeObservationsResponse(
            total = total,
            totalRecords = totalRecords,
            limit = limit,
            offset = offset,
            dataUpdatedAt = dataUpdatedAt,
            items = items
        )
    }

    /**
     * 一行 = 一个「鸟种 × 地点 × 地区」组。
     *
     * `obs_valid` / `obs_reviewed` 是 eBird 的**组级核验状态**（不是真实性证明）；库里该列可空，
     * 契约规定 NULL 按 false 计，所以缺失时给 false。
     * `days` 是与请求 `days` 等长的每日记录条数组（索引 0 = 窗口最旧一天），缺失时给空列表。
     */
    private fun parseSighting(obj: JSONObject): PlumeSighting {
        val id = obj.optLong("id", 0L)
        val subId = obj.optStringNullable("sub_id")
        val source = obj.optString("source", "ebird")

        val species = if (obj.has("species") && !obj.isNull("species")) {
            val spObj = obj.getJSONObject("species")
            PlumeSpecies(
                id = spObj.optLong("id", 0L),
                zhName = spObj.optStringNullable("zh_name"),
                scientificName = spObj.optString("scientificName", spObj.optString("scientific_name", "")),
                enName = spObj.optStringNullable("en_name")
            )
        } else null

        val rawSpeciesName = obj.optStringNullable("raw_species_name")

        val loc = if (obj.has("loc") && !obj.isNull("loc")) {
            val locObj = obj.getJSONObject("loc")
            PlumeLoc(
                id = locObj.optStringNullable("id"),
                name = locObj.optString("name", "个人地点"),
                isHotspot = locObj.optBoolean("is_hotspot", false)
            )
        } else null

        val lat = obj.optDoubleNullable("lat")
        val lng = obj.optDoubleNullable("lng")
        val coordPrecision = obj.optString("coord_precision", "city")

        val region = if (obj.has("region") && !obj.isNull("region")) {
            val regObj = obj.getJSONObject("region")
            PlumeRegion(
                provinceCode = regObj.optStringNullable("province_code"),
                provinceName = regObj.optStringNullable("province_name"),
                cityCode = regObj.optStringNullable("city_code"),
                cityName = regObj.optStringNullable("city_name")
            )
        } else null

        val obsDt = obj.optString("obs_dt", "")
        val firstObsDt = obj.optString("first_obs_dt", obsDt)
        val sightingCount = obj.optInt("sighting_count", 1)
        val howMany = if (obj.has("how_many") && !obj.isNull("how_many")) obj.optInt("how_many") else null
        val isNotable = obj.optBoolean("is_notable", false)

        return PlumeSighting(
            id = id,
            subId = subId,
            source = source,
            species = species,
            rawSpeciesName = rawSpeciesName,
            loc = loc,
            lat = lat,
            lng = lng,
            coordPrecision = coordPrecision,
            region = region,
            obsDt = obsDt,
            firstObsDt = firstObsDt,
            sightingCount = sightingCount,
            howMany = howMany,
            isNotable = isNotable,
            days = obj.optIntList("days"),
            obsValid = obj.optBoolean("obs_valid", false),
            obsReviewed = obj.optBoolean("obs_reviewed", false)
        )
    }

    fun parseMeta(jsonStr: String): PlumeMetaResponse {
        val root = JSONObject(jsonStr)
        val dataUpdatedAt = root.optStringNullable("data_updated_at")
        val counts = root.optJSONObject("counts")
        val sightingsCount = counts?.optLong("sightings", 0L) ?: 0L
        val hotspotsCount = counts?.optLong("hotspots", 0L) ?: 0L
        val speciesCount = counts?.optLong("species", 0L) ?: 0L
        val unmappedCount = counts?.optLong("unmapped", 0L) ?: 0L
        val stale = root.optBoolean("stale", false)

        return PlumeMetaResponse(
            dataUpdatedAt = dataUpdatedAt,
            sightingsCount = sightingsCount,
            hotspotsCount = hotspotsCount,
            speciesCount = speciesCount,
            unmappedCount = unmappedCount,
            stale = stale
        )
    }

    /**
     * `GET /api/species` 一页。列表条目只带**单图四字段**与 `recent_count`，不背多图数组与每日柱尺。
     */
    fun parseSpeciesCatalog(jsonStr: String): PlumeSpeciesCatalogResponse {
        val root = JSONObject(jsonStr)
        val total = root.optInt("total", 0)
        // 契约默认 limit=20（上限 100）；服务端正常都会回显 limit，这里只做兜底。
        val limit = root.optInt("limit", 20)
        val offset = root.optInt("offset", 0)
        val itemsArray = root.optJSONArray("items") ?: JSONArray()
        val items = mutableListOf<PlumeSpeciesEntry>()

        for (i in 0 until itemsArray.length()) {
            items.add(parseSpeciesEntry(itemsArray.getJSONObject(i)))
        }

        return PlumeSpeciesCatalogResponse(
            total = total,
            limit = limit,
            offset = offset,
            items = items
        )
    }

    /**
     * 物种条目的公共字段：列表的一行与详情响应的根对象形状相同（详情是它的超集）。
     *
     * 空值规则（契约 §2）：
     * - `image_url` / `image_thumb_url` / `image_attribution` / `image_license` 正常路径同生同死；
     *   人工停用配图时两个 URL 变 null 而 attribution/license 照旧返回——展示层按 [PlumeSpeciesEntry.hasImage]
     *   判断，没有 URL 就整块不渲染，**哪怕 attribution 还在也不单独显示**。
     * - `profile` 可整块为 null（AVONET 与维基两个源都缺），不要拿占位文本填版面。
     */
    private fun parseSpeciesEntry(obj: JSONObject): PlumeSpeciesEntry {
        val aliases = mutableListOf<PlumeSpeciesAlias>()
        val aliasesArray = obj.optJSONArray("aliases")
        if (aliasesArray != null) {
            for (j in 0 until aliasesArray.length()) {
                val aObj = aliasesArray.optJSONObject(j) ?: continue
                aliases.add(
                    PlumeSpeciesAlias(
                        source = aObj.optString("source", ""),
                        keyType = aObj.optString("key_type", ""),
                        keyValue = aObj.optString("key_value", "")
                    )
                )
            }
        }

        return PlumeSpeciesEntry(
            id = obj.optLong("id", 0L),
            zhName = obj.optStringNullable("zh_name"),
            scientificName = obj.optString("scientific_name", ""),
            enName = obj.optStringNullable("en_name"),
            familyZh = obj.optStringNullable("family_zh"),
            familySci = obj.optStringNullable("family_sci"),
            iucn = obj.optStringNullable("iucn"),
            cnProtection = obj.optStringNullable("cn_protection"),
            sightingCount = obj.optInt("sighting_count", 0),
            recentCount = obj.optInt("recent_count", 0),
            aliases = aliases,
            imageUrl = obj.optStringNullable("image_url"),
            imageThumbUrl = obj.optStringNullable("image_thumb_url"),
            imageAttribution = obj.optStringNullable("image_attribution"),
            imageLicense = obj.optStringNullable("image_license"),
            profile = parseSpeciesProfile(obj.optJSONObject("profile"))
        )
    }

    /**
     * 物种档案（ADR 0013）：traits 来自 AVONET（CC BY 4.0），intro 来自中文维基（CC BY-SA 4.0）。
     * 两个源各自可能为 null；两个都没有时整个 profile 返回 null，而不是返回空壳对象。
     */
    private fun parseSpeciesProfile(profileObj: JSONObject?): PlumeSpeciesProfile? {
        if (profileObj == null) return null
        val traits = profileObj.optJSONObject("traits")?.let { parseTraits(it) }
        val intro = profileObj.optJSONObject("intro")?.let { parseIntro(it) }
        if (traits == null && intro == null) return null
        return PlumeSpeciesProfile(traits = traits, intro = intro)
    }

    /**
     * AVONET 性状。数值都是**种均值、全球口径**，不等于中国种群；`habitat`/`trophic_*`/     * `primary_lifestyle` 是 AVONET 原始英文代码，中文标签由 UI 层映射。
     * `inferred=true` 或 `inherited_from` 非空时展示层要标注「推断/沿用自近缘种」。
     */
    private fun parseTraits(obj: JSONObject): PlumeAvonetTraits {
        return PlumeAvonetTraits(
            massG = obj.optDoubleNullable("mass_g"),
            wingMm = obj.optDoubleNullable("wing_mm"),
            tailMm = obj.optDoubleNullable("tail_mm"),
            tarsusMm = obj.optDoubleNullable("tarsus_mm"),
            beakLengthMm = obj.optDoubleNullable("beak_length_mm"),
            habitat = obj.optStringNullable("habitat"),
            habitatDensity = obj.optIntNullable("habitat_density"),
            migration = obj.optIntNullable("migration"),
            trophicLevel = obj.optStringNullable("trophic_level"),
            trophicNiche = obj.optStringNullable("trophic_niche"),
            primaryLifestyle = obj.optStringNullable("primary_lifestyle"),
            rangeSizeKm2 = obj.optDoubleNullable("range_size_km2"),
            inferred = obj.optBoolean("inferred", false),
            inheritedFrom = obj.optStringNullable("inherited_from")
        )
    }

    /**
     * 维基条目首段（CC BY-SA 4.0）。`license`/`url`/`attribution` 是**强制署名项**，
     * 必须跟正文一起显示（并链到 url 那个 oldid 固定链接）。
     * `text` 是必填字段；缺正文的 intro 视为「没有简介」，返回 null。
     */
    private fun parseIntro(obj: JSONObject): PlumeSpeciesIntro? {
        val text = obj.optString("text", "").trim()
        if (text.isEmpty()) return null
        return PlumeSpeciesIntro(
            text = text,
            title = obj.optStringNullable("title"),
            url = obj.optStringNullable("url"),
            license = obj.optStringNullable("license"),
            attribution = obj.optStringNullable("attribution")
        )
    }

    /**
     * `GET /api/species/{id}` 详情：SpeciesEntry 的超集。
     *
     * - `recent_days`：契约保证长度恒为 30（索引 0 = 窗口最旧一天，最后一项 = 今天，
     *   求和 = recent_count）。这里仍做归一：短了在**前面**补 0、长了只留最近 30 天，
     *   保证 UI 永远能按 30 格画柱尺。
     * - `recent`：窗口内最新最多 6 条，地点名已按 ADR 0005 降级（不会漏精确地点）。
     * - `images`：1–5 张；人工停用或没有合规图时为空数组。
     * - `sounds`：全部录音；`url` 是**相对路径**（`/api/sounds/<xc_id>/audio`），
     *   播放前用 [PlumeApiClient.resolveUrl] 补全。每条 recordist/license/XC 编号都是强制署名。
     */
    fun parseSpeciesDetail(jsonStr: String): PlumeSpeciesDetail {
        val root = JSONObject(jsonStr)
        return PlumeSpeciesDetail(
            entry = parseSpeciesEntry(root),
            recentDays = normalizeRecentDays(root.optJSONArray("recent_days")),
            recent = parseRecentList(root.optJSONArray("recent")),
            recentCities = root.optInt("recent_cities", 0),
            recentProvinces = root.optInt("recent_provinces", 0),
            recentLocations = root.optInt("recent_locations", 0),
            images = parseImageList(root.optJSONArray("images")),
            sounds = parseSoundList(root.optJSONArray("sounds"))
        )
    }

    /**
     * `GET /api/species/{id}/checklists`：返回该物种在各鸟类名录（AviList / 郑四 / eBird 等）下的名称。
     * 服务端返回顶层 JSON 数组；兼容包在 `{"items": [...]}` 中的形状，缺失字段按空降级。
     */
    fun parseSpeciesChecklists(jsonStr: String): List<PlumeSpeciesChecklistName> {
        val trimmed = jsonStr.trim()
        if (trimmed.isEmpty()) return emptyList()
        val array = when {
            trimmed.startsWith("[") -> JSONArray(trimmed)
            trimmed.startsWith("{") -> JSONObject(trimmed).optJSONArray("items") ?: JSONArray()
            else -> return emptyList()
        }
        val result = ArrayList<PlumeSpeciesChecklistName>(array.length())
        for (i in 0 until array.length()) {
            val obj = array.optJSONObject(i) ?: continue
            val checklist = obj.optStringNullable("checklist").orEmpty()
            val sciName = obj.optStringNullable("sci_name").orEmpty()
            val zhName = obj.optStringNullable("zh_name")
            if (checklist.isEmpty() && sciName.isEmpty() && zhName.isNullOrEmpty()) continue
            result.add(
                PlumeSpeciesChecklistName(
                    checklist = checklist,
                    version = obj.optStringNullable("version").orEmpty(),
                    sciName = sciName,
                    zhName = zhName,
                    enName = obj.optStringNullable("en_name"),
                    code = obj.optStringNullable("code"),
                )
            )
        }
        return result
    }

    /** 近 30 天每日计数归一：长度恒为 [RECENT_DAYS]。 */
    private fun normalizeRecentDays(array: JSONArray?): List<Int> {
        val parsed = if (array == null) {
            emptyList()
        } else {
            (0 until array.length()).map { array.optInt(it, 0).coerceAtLeast(0) }
        }
        return when {
            parsed.size == RECENT_DAYS -> parsed
            parsed.size > RECENT_DAYS -> parsed.takeLast(RECENT_DAYS)
            else -> List(RECENT_DAYS - parsed.size) { 0 } + parsed
        }
    }

    private fun parseRecentList(array: JSONArray?): List<PlumeSpeciesRecent> {
        if (array == null) return emptyList()
        val result = mutableListOf<PlumeSpeciesRecent>()
        for (i in 0 until array.length()) {
            val obj = array.optJSONObject(i) ?: continue
            result.add(
                PlumeSpeciesRecent(
                    obsDt = obj.optString("obs_dt", ""),
                    locName = obj.optString("loc_name", "个人地点"),
                    isHotspot = obj.optBoolean("is_hotspot", false),
                    provinceName = obj.optStringNullable("province_name"),
                    cityName = obj.optStringNullable("city_name"),
                    howMany = obj.optIntNullable("how_many"),
                    isNotable = obj.optBoolean("is_notable", false)
                )
            )
        }
        return result
    }

    /** 配图：没有 url 的条目直接跳过（其余三字段是署名，不能单独成图）。 */
    private fun parseImageList(array: JSONArray?): List<PlumeSpeciesImage> {
        if (array == null) return emptyList()
        val result = mutableListOf<PlumeSpeciesImage>()
        for (i in 0 until array.length()) {
            val obj = array.optJSONObject(i) ?: continue
            val url = obj.optStringNullable("url") ?: continue
            result.add(
                PlumeSpeciesImage(
                    url = url,
                    thumbUrl = obj.optStringNullable("thumb_url"),
                    license = obj.optStringNullable("license"),
                    attribution = obj.optStringNullable("attribution")
                )
            )
        }
        return result
    }

    /** 录音：没有 url 的条目直接跳过；bytes 可能很大，用 Long。 */
    private fun parseSoundList(array: JSONArray?): List<PlumeSpeciesSound> {
        if (array == null) return emptyList()
        val result = mutableListOf<PlumeSpeciesSound>()
        for (i in 0 until array.length()) {
            val obj = array.optJSONObject(i) ?: continue
            val url = obj.optStringNullable("url") ?: continue
            result.add(
                PlumeSpeciesSound(
                    url = url,
                    xcId = obj.optStringNullable("xc_id"),
                    recordist = obj.optStringNullable("recordist"),
                    license = obj.optStringNullable("license"),
                    licenseUrl = obj.optStringNullable("license_url"),
                    pageUrl = obj.optStringNullable("page_url"),
                    bytes = obj.optLong("bytes", 0L),
                    soundType = obj.optStringNullable("sound_type"),
                    soundClass = obj.optStringNullable("sound_class"),
                    quality = obj.optStringNullable("quality"),
                    length = obj.optStringNullable("length"),
                    country = obj.optStringNullable("country"),
                    location = obj.optStringNullable("location"),
                    recordedAt = obj.optStringNullable("recorded_at")
                )
            )
        }
        return result
    }

    fun parseHotspots(jsonStr: String): PlumeHotspotsResponse {
        val root = JSONObject(jsonStr)
        val itemsArray = root.optJSONArray("items") ?: JSONArray()
        val items = mutableListOf<PlumeHotspot>()

        for (i in 0 until itemsArray.length()) {
            val obj = itemsArray.getJSONObject(i)
            items.add(
                PlumeHotspot(
                    locId = obj.optString("loc_id", ""),
                    name = obj.optString("name", ""),
                    cityCode = obj.optStringNullable("city_code"),
                    cityName = obj.optStringNullable("city_name"),
                    provinceCode = obj.optString("province_code", ""),
                    numSpeciesAllTime = obj.optInt("num_species_all_time", 0),
                    latestObsDt = obj.optString("latest_obs_dt", "")
                )
            )
        }
        return PlumeHotspotsResponse(items = items)
    }

    fun parseRegions(jsonStr: String): PlumeRegionsResponse {
        val root = JSONObject(jsonStr)
        val provArray = root.optJSONArray("provinces") ?: JSONArray()
        val provinces = mutableListOf<PlumeProvince>()

        for (i in 0 until provArray.length()) {
            val pObj = provArray.getJSONObject(i)
            val pCode = pObj.optString("code", "")
            val pName = pObj.optString("name", "")
            val citiesArray = pObj.optJSONArray("cities") ?: JSONArray()
            val cities = mutableListOf<PlumeCity>()

            for (j in 0 until citiesArray.length()) {
                val cObj = citiesArray.getJSONObject(j)
                cities.add(
                    PlumeCity(
                        code = cObj.optString("code", ""),
                        name = cObj.optString("name", "")
                    )
                )
            }

            provinces.add(
                PlumeProvince(
                    code = pCode,
                    name = pName,
                    cities = cities
                )
            )
        }
        return PlumeRegionsResponse(provinces = provinces)
    }

    /** 契约里 `recent_days` 长度固定 30。 */
    private const val RECENT_DAYS = 30

    private fun JSONObject.optStringNullable(key: String): String? {
        if (!has(key) || isNull(key)) return null
        // 用 opt 而不是 getString：数值/布尔被错写成非字符串时不抛异常，按文本降级
        val v = opt(key)?.toString()?.trim() ?: return null
        return if (v.isEmpty()) null else v
    }

    private fun JSONObject.optDoubleNullable(key: String): Double? {
        if (!has(key) || isNull(key)) return null
        val v = optDouble(key)
        return if (v.isNaN() || v.isInfinite()) null else v
    }

    private fun JSONObject.optIntNullable(key: String): Int? {
        if (!has(key) || isNull(key)) return null
        return optInt(key)
    }

    /** 整型数组（如鸟讯的每日条数 days）；缺失/非数组时给空列表。 */
    private fun JSONObject.optIntList(key: String): List<Int> {
        val array = optJSONArray(key) ?: return emptyList()
        return (0 until array.length()).map { array.optInt(it, 0).coerceAtLeast(0) }
    }
}
