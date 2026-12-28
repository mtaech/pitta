package cn.cyber_nest.pica.feature.species.data

import cn.cyber_nest.pica.core.plume.model.PlumeAvonetTraits
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesAlias
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesDetail
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesEntry
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesImage
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesIntro
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesProfile
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesRecent
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesSound
import org.json.JSONArray
import org.json.JSONObject

/**
 * 图鉴本地缓存用的 org.json 编解码（不引 kotlinx.serialization，App 已有的就是 org.json）。
 *
 * 三处用到：
 * 1. 目录缓存行的 [cn.cyber_nest.pica.core.database.entity.PlumeSpeciesEntity.profileJson] /
 *    [cn.cyber_nest.pica.core.database.entity.PlumeSpeciesEntity.aliasesJson]；
 * 2. 详情缓存的整包 JSON；
 * 3. 单测里做往返校验。
 *
 * 编码格式沿用后端接口的 snake_case 字段名（`zh_name`、`image_url`…），
 * 这样缓存 JSON 与接口响应长得一样，排查问题时可以直接对照 contracts.md。
 * **解码一律容错**：字段缺失／类型不对返回 null 由调用方决定降级，不抛异常。
 */
object PlumeSpeciesJson {

    // ── 目录缓存里的两个嵌套字段 ──

    /** 别名列表 → JSON；空列表存 null（省掉 1500 行里的 `[]`） */
    fun encodeAliases(aliases: List<PlumeSpeciesAlias>): String? {
        if (aliases.isEmpty()) return null
        return aliasesToJsonArray(aliases).toString()
    }

    fun decodeAliases(json: String?): List<PlumeSpeciesAlias> {
        if (json.isNullOrBlank()) return emptyList()
        return try {
            val array = JSONArray(json)
            buildList {
                for (i in 0 until array.length()) {
                    val obj = array.optJSONObject(i) ?: continue
                    add(aliasFromJsonObject(obj) ?: continue)
                }
            }
        } catch (_: Exception) {
            emptyList()
        }
    }

    /** 物种档案 → JSON；null 存 null（后端没档案） */
    fun encodeProfile(profile: PlumeSpeciesProfile?): String? {
        if (profile == null) return null
        return try {
            profileToJsonObject(profile).toString()
        } catch (_: Exception) {
            null
        }
    }

    fun decodeProfile(json: String?): PlumeSpeciesProfile? {
        if (json.isNullOrBlank()) return null
        return try {
            profileFromJsonObject(JSONObject(json))
        } catch (_: Exception) {
            null
        }
    }

    // ── 详情缓存整包 ──

    fun encodeDetail(detail: PlumeSpeciesDetail): String = JSONObject().apply {
        put("entry", entryToJsonObject(detail.entry))
        put("recent_days", JSONArray(detail.recentDays))
        put("recent", JSONArray().apply { detail.recent.forEach { put(recentToJsonObject(it)) } })
        put("recent_cities", detail.recentCities)
        put("recent_provinces", detail.recentProvinces)
        put("recent_locations", detail.recentLocations)
        put("images", JSONArray().apply { detail.images.forEach { put(imageToJsonObject(it)) } })
        put("sounds", JSONArray().apply { detail.sounds.forEach { put(soundToJsonObject(it)) } })
    }.toString()

    /** 解析失败（含老版本格式）返回 null，调用方当作「没缓存」重新拉。 */
    fun decodeDetail(json: String): PlumeSpeciesDetail? {
        if (json.isBlank()) return null
        return try {
            val root = JSONObject(json)
            val entryObj = root.optJSONObject("entry") ?: return null
            val entry = entryFromJsonObject(entryObj) ?: return null
            PlumeSpeciesDetail(
                entry = entry,
                recentDays = root.optJSONArray("recent_days")?.let { array ->
                    buildList { for (i in 0 until array.length()) add(array.optInt(i, 0)) }
                } ?: emptyList(),
                recent = root.optJSONArray("recent")?.let(::recentListFromJsonArray) ?: emptyList(),
                recentCities = root.optInt("recent_cities", 0),
                recentProvinces = root.optInt("recent_provinces", 0),
                recentLocations = root.optInt("recent_locations", 0),
                images = root.optJSONArray("images")?.let(::imageListFromJsonArray) ?: emptyList(),
                sounds = root.optJSONArray("sounds")?.let(::soundListFromJsonArray) ?: emptyList(),
            )
        } catch (_: Exception) {
            null
        }
    }

    // ── 条目（目录行 / 详情公共字段） ──

    fun entryToJsonObject(entry: PlumeSpeciesEntry): JSONObject = JSONObject().apply {
        put("id", entry.id)
        putNullable("zh_name", entry.zhName)
        put("scientific_name", entry.scientificName)
        putNullable("en_name", entry.enName)
        putNullable("family_zh", entry.familyZh)
        putNullable("family_sci", entry.familySci)
        putNullable("iucn", entry.iucn)
        putNullable("cn_protection", entry.cnProtection)
        put("sighting_count", entry.sightingCount)
        put("recent_count", entry.recentCount)
        put("aliases", aliasesToJsonArray(entry.aliases))
        putNullable("image_url", entry.imageUrl)
        putNullable("image_thumb_url", entry.imageThumbUrl)
        putNullable("image_attribution", entry.imageAttribution)
        putNullable("image_license", entry.imageLicense)
        entry.profile?.let { put("profile", profileToJsonObject(it)) }
    }

    fun entryFromJsonObject(obj: JSONObject): PlumeSpeciesEntry? {
        val id = obj.optLong("id", 0L)
        if (id <= 0L) return null
        val scientificName = obj.optStringOrNull("scientific_name") ?: return null
        return PlumeSpeciesEntry(
            id = id,
            zhName = obj.optStringOrNull("zh_name"),
            scientificName = scientificName,
            enName = obj.optStringOrNull("en_name"),
            familyZh = obj.optStringOrNull("family_zh"),
            familySci = obj.optStringOrNull("family_sci"),
            iucn = obj.optStringOrNull("iucn"),
            cnProtection = obj.optStringOrNull("cn_protection"),
            sightingCount = obj.optInt("sighting_count", 0),
            recentCount = obj.optInt("recent_count", 0),
            aliases = obj.optJSONArray("aliases")?.let(::aliasListFromJsonArray) ?: emptyList(),
            imageUrl = obj.optStringOrNull("image_url"),
            imageThumbUrl = obj.optStringOrNull("image_thumb_url"),
            imageAttribution = obj.optStringOrNull("image_attribution"),
            imageLicense = obj.optStringOrNull("image_license"),
            profile = obj.optJSONObject("profile")?.let(::profileFromJsonObject),
        )
    }

    // ── 别名 / 档案 / 性状 / 简介 ──

    private fun aliasesToJsonArray(aliases: List<PlumeSpeciesAlias>): JSONArray = JSONArray().apply {
        for (alias in aliases) {
            put(JSONObject().apply {
                put("source", alias.source)
                put("key_type", alias.keyType)
                put("key_value", alias.keyValue)
            })
        }
    }

    private fun aliasFromJsonObject(obj: JSONObject): PlumeSpeciesAlias? {
        val keyValue = obj.optStringOrNull("key_value") ?: return null
        return PlumeSpeciesAlias(
            source = obj.optString("source", ""),
            keyType = obj.optString("key_type", ""),
            keyValue = keyValue,
        )
    }

    private fun aliasListFromJsonArray(array: JSONArray): List<PlumeSpeciesAlias> = buildList {
        for (i in 0 until array.length()) {
            val obj = array.optJSONObject(i) ?: continue
            add(aliasFromJsonObject(obj) ?: continue)
        }
    }

    private fun profileToJsonObject(profile: PlumeSpeciesProfile): JSONObject = JSONObject().apply {
        profile.traits?.let { put("traits", traitsToJsonObject(it)) }
        profile.intro?.let { put("intro", introToJsonObject(it)) }
    }

    private fun profileFromJsonObject(obj: JSONObject): PlumeSpeciesProfile = PlumeSpeciesProfile(
        traits = obj.optJSONObject("traits")?.let(::traitsFromJsonObject),
        intro = obj.optJSONObject("intro")?.let(::introFromJsonObject),
    )

    private fun traitsToJsonObject(traits: PlumeAvonetTraits): JSONObject = JSONObject().apply {
        putNullable("mass_g", traits.massG)
        putNullable("wing_mm", traits.wingMm)
        putNullable("tail_mm", traits.tailMm)
        putNullable("tarsus_mm", traits.tarsusMm)
        putNullable("beak_length_mm", traits.beakLengthMm)
        putNullable("habitat", traits.habitat)
        putNullable("habitat_density", traits.habitatDensity)
        putNullable("migration", traits.migration)
        putNullable("trophic_level", traits.trophicLevel)
        putNullable("trophic_niche", traits.trophicNiche)
        putNullable("primary_lifestyle", traits.primaryLifestyle)
        putNullable("range_size_km2", traits.rangeSizeKm2)
        put("inferred", traits.inferred)
        putNullable("inherited_from", traits.inheritedFrom)
    }

    private fun traitsFromJsonObject(obj: JSONObject): PlumeAvonetTraits = PlumeAvonetTraits(
        massG = obj.optNullableDouble("mass_g"),
        wingMm = obj.optNullableDouble("wing_mm"),
        tailMm = obj.optNullableDouble("tail_mm"),
        tarsusMm = obj.optNullableDouble("tarsus_mm"),
        beakLengthMm = obj.optNullableDouble("beak_length_mm"),
        habitat = obj.optStringOrNull("habitat"),
        habitatDensity = obj.optNullableInt("habitat_density"),
        migration = obj.optNullableInt("migration"),
        trophicLevel = obj.optStringOrNull("trophic_level"),
        trophicNiche = obj.optStringOrNull("trophic_niche"),
        primaryLifestyle = obj.optStringOrNull("primary_lifestyle"),
        rangeSizeKm2 = obj.optNullableDouble("range_size_km2"),
        inferred = obj.optBoolean("inferred", false),
        inheritedFrom = obj.optStringOrNull("inherited_from"),
    )

    private fun introToJsonObject(intro: PlumeSpeciesIntro): JSONObject = JSONObject().apply {
        put("text", intro.text)
        putNullable("title", intro.title)
        putNullable("url", intro.url)
        putNullable("license", intro.license)
        putNullable("attribution", intro.attribution)
    }

    /** 正文为空的简介没有展示价值（署名义务也跟着没内容），按「没有简介」丢给调用方。 */
    private fun introFromJsonObject(obj: JSONObject): PlumeSpeciesIntro? {
        val text = obj.optStringOrNull("text") ?: return null
        return PlumeSpeciesIntro(
            text = text,
            title = obj.optStringOrNull("title"),
            url = obj.optStringOrNull("url"),
            license = obj.optStringOrNull("license"),
            attribution = obj.optStringOrNull("attribution"),
        )
    }

    // ── 详情专有部分 ──

    private fun recentToJsonObject(recent: PlumeSpeciesRecent): JSONObject = JSONObject().apply {
        put("obs_dt", recent.obsDt)
        put("loc_name", recent.locName)
        put("is_hotspot", recent.isHotspot)
        putNullable("province_name", recent.provinceName)
        putNullable("city_name", recent.cityName)
        putNullable("how_many", recent.howMany)
        put("is_notable", recent.isNotable)
    }

    private fun recentListFromJsonArray(array: JSONArray): List<PlumeSpeciesRecent> = buildList {
        for (i in 0 until array.length()) {
            val obj = array.optJSONObject(i) ?: continue
            add(
                PlumeSpeciesRecent(
                    obsDt = obj.optString("obs_dt", ""),
                    locName = obj.optString("loc_name", ""),
                    isHotspot = obj.optBoolean("is_hotspot", false),
                    provinceName = obj.optStringOrNull("province_name"),
                    cityName = obj.optStringOrNull("city_name"),
                    howMany = obj.optNullableInt("how_many"),
                    isNotable = obj.optBoolean("is_notable", false),
                )
            )
        }
    }

    private fun imageToJsonObject(image: PlumeSpeciesImage): JSONObject = JSONObject().apply {
        put("url", image.url)
        putNullable("thumb_url", image.thumbUrl)
        putNullable("license", image.license)
        putNullable("attribution", image.attribution)
    }

    private fun imageListFromJsonArray(array: JSONArray): List<PlumeSpeciesImage> = buildList {
        for (i in 0 until array.length()) {
            val obj = array.optJSONObject(i) ?: continue
            val url = obj.optStringOrNull("url") ?: continue
            add(
                PlumeSpeciesImage(
                    url = url,
                    thumbUrl = obj.optStringOrNull("thumb_url"),
                    license = obj.optStringOrNull("license"),
                    attribution = obj.optStringOrNull("attribution"),
                )
            )
        }
    }

    private fun soundToJsonObject(sound: PlumeSpeciesSound): JSONObject = JSONObject().apply {
        put("url", sound.url)
        putNullable("xc_id", sound.xcId)
        putNullable("recordist", sound.recordist)
        putNullable("license", sound.license)
        putNullable("license_url", sound.licenseUrl)
        putNullable("page_url", sound.pageUrl)
        put("bytes", sound.bytes)
        putNullable("sound_type", sound.soundType)
        putNullable("sound_class", sound.soundClass)
        putNullable("quality", sound.quality)
        putNullable("length", sound.length)
        putNullable("country", sound.country)
        putNullable("location", sound.location)
        putNullable("recorded_at", sound.recordedAt)
    }

    private fun soundListFromJsonArray(array: JSONArray): List<PlumeSpeciesSound> = buildList {
        for (i in 0 until array.length()) {
            val obj = array.optJSONObject(i) ?: continue
            val url = obj.optStringOrNull("url") ?: continue
            add(
                PlumeSpeciesSound(
                    url = url,
                    xcId = obj.optStringOrNull("xc_id"),
                    recordist = obj.optStringOrNull("recordist"),
                    license = obj.optStringOrNull("license"),
                    licenseUrl = obj.optStringOrNull("license_url"),
                    pageUrl = obj.optStringOrNull("page_url"),
                    bytes = obj.optLong("bytes", 0L),
                    soundType = obj.optStringOrNull("sound_type"),
                    soundClass = obj.optStringOrNull("sound_class"),
                    quality = obj.optStringOrNull("quality"),
                    length = obj.optStringOrNull("length"),
                    country = obj.optStringOrNull("country"),
                    location = obj.optStringOrNull("location"),
                    recordedAt = obj.optStringOrNull("recorded_at"),
                )
            )
        }
    }
}

// ── org.json 的空值处理小工具（org.json 的 put(key, null) 会删 key，这里统一跳过） ──

private fun JSONObject.putNullable(key: String, value: String?) {
    if (value != null) put(key, value)
}

private fun JSONObject.putNullable(key: String, value: Int?) {
    if (value != null) put(key, value)
}

private fun JSONObject.putNullable(key: String, value: Long?) {
    if (value != null) put(key, value)
}

private fun JSONObject.putNullable(key: String, value: Double?) {
    if (value != null) put(key, value)
}

private fun JSONObject.putNullable(key: String, value: Boolean?) {
    if (value != null) put(key, value)
}

private fun JSONObject.optStringOrNull(key: String): String? {
    if (!has(key) || isNull(key)) return null
    return optString(key).takeIf { it.isNotBlank() }
}

private fun JSONObject.optNullableInt(key: String): Int? {
    if (!has(key) || isNull(key)) return null
    return optInt(key)
}

private fun JSONObject.optNullableDouble(key: String): Double? {
    if (!has(key) || isNull(key)) return null
    return optDouble(key)
}
