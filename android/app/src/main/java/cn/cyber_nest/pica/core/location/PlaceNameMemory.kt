package cn.cyber_nest.pica.core.location

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject

/**
 * 「我自己起过的地名」记忆。
 *
 * 离线行政区划边界只能给到区县（"武汉市 · 洪山区"），街道和具体点位名得靠用户输入；
 * 而观鸟点位重复率极高（同一个公园天天去），所以把他输入的名字在该点位附近记住，
 * 下次定位到附近就直接带出来 —— 这是不接地图 / 逆地理服务时最划算的一层。
 *
 * 存储是 SharedPreferences 里的一个 JSON 数组，按最近使用排序，上限 [MAX_ENTRIES] 条。
 */
class PlaceNameMemory(context: Context) {

    private val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    /** 半径 [radiusMeters] 内最近的一条记忆；命中后提到最前，常用的点位不会被挤掉 */
    @Synchronized
    fun find(latitude: Double, longitude: Double, radiusMeters: Double = DEFAULT_RADIUS_M): String? {
        val entries = load()
        val hit = nearest(entries, latitude, longitude, radiusMeters) ?: return null
        val index = entries.indexOfFirst { it === hit }
        if (index > 0) {
            entries.removeAt(index)
            entries.add(0, hit)
            save(entries)
        }
        return hit.name
    }

    /** 记住一个点位的地名；半径内已有的旧条目会被替换（一个人不会同时站在两个公园里） */
    @Synchronized
    fun remember(latitude: Double, longitude: Double, name: String) {
        val trimmed = name.trim()
        if (trimmed.isEmpty()) return
        val entries = load()
        entries.removeAll { distanceMeters(it.lat, it.lon, latitude, longitude) <= DEFAULT_RADIUS_M }
        entries.add(0, Entry(latitude, longitude, trimmed))
        while (entries.size > MAX_ENTRIES) entries.removeAt(entries.size - 1)
        save(entries)
    }

    private fun load(): MutableList<Entry> {
        val raw = prefs.getString(KEY_ENTRIES, null) ?: return mutableListOf()
        return runCatching {
            val array = JSONArray(raw)
            val entries = ArrayList<Entry>(array.length())
            for (i in 0 until array.length()) {
                val obj = array.optJSONObject(i) ?: continue
                val name = obj.optString(NAME, "")
                if (name.isBlank()) continue
                entries.add(Entry(obj.optDouble(LAT), obj.optDouble(LON), name))
            }
            entries
        }.getOrElse { mutableListOf() }
    }

    private fun save(entries: List<Entry>) {
        val array = JSONArray()
        for (entry in entries) {
            array.put(
                JSONObject()
                    .put(LAT, entry.lat)
                    .put(LON, entry.lon)
                    .put(NAME, entry.name)
            )
        }
        prefs.edit().putString(KEY_ENTRIES, array.toString()).apply()
    }

    internal data class Entry(val lat: Double, val lon: Double, val name: String)

    companion object {
        private const val PREFS_NAME = "pica_place_names"
        private const val KEY_ENTRIES = "entries"
        private const val LAT = "lat"
        private const val LON = "lon"
        private const val NAME = "name"

        /** 记忆生效半径：约等于"同一个公园"，再大就会把隔壁点位也认成同一个地方 */
        const val DEFAULT_RADIUS_M = 250.0
        private const val MAX_ENTRIES = 200

        /** 纯函数版本，便于单测：半径内取最近一条 */
        internal fun nearest(
            entries: List<Entry>,
            latitude: Double,
            longitude: Double,
            radiusMeters: Double,
        ): Entry? = entries
            .filter { distanceMeters(it.lat, it.lon, latitude, longitude) <= radiusMeters }
            .minByOrNull { distanceMeters(it.lat, it.lon, latitude, longitude) }
    }
}
