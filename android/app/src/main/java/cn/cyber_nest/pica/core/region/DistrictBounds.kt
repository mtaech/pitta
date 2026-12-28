package cn.cyber_nest.pica.core.region

import android.content.Context
import android.util.Log
import java.io.BufferedReader
import java.io.StringReader

/**
 * 离线行政区划边界索引：WGS-84 坐标 → adcode。
 *
 * 数据来自 assets/district_bounds.txt（生成脚本见 tools/generate_district_bounds.mjs），
 * 不含任何地图 SDK、不发任何网络请求，断网也能把坐标落到省 / 市 / 区县，
 * 拿到的 adcode 可以直接喂给 [RegionLibrary]（同一套行政区划码）。
 *
 * 精度：边界用 Douglas-Peucker 抽稀到 0.004°（约 400m），所以离区县界线 400m 以内
 * 可能落到隔壁区县。对「这条目击记在哪」够用，别拿它当测绘。
 *
 * 体积 / 内存：资产 5.5MB 纯文本（deflate 进 APK 后约 2MB），解析后全国约 34 万个顶点常驻内存约 6MB，
 * 只在首次定位时解析一次（IO 线程，约 200~400ms），此后零开销。
 */
object DistrictBounds {

    private const val TAG = "DistrictBounds"
    // 别改成 .gz：AGP 打包时会自动解压并改名成 .txt，运行时按原名打开会直接失败
    private const val ASSET = "district_bounds.txt"
    private const val HEADER = "PICABOUNDS"

    const val LEVEL_PROVINCE = 1
    const val LEVEL_CITY = 2
    const val LEVEL_DISTRICT = 3

    private class Area(
        val code: String,
        val level: Int,
        val minLng: Double,
        val minLat: Double,
        val maxLng: Double,
        val maxLat: Double,
        val rings: List<DoubleArray>,
    ) {
        /**
         * 射线法。环按 GeoJSON 顺序是 [lng, lat] 交替的扁平数组，首尾点相同。
         *
         * 注意：这里不区分多边形外环与内环（飞地孔洞），GeoJSON 里的孔洞会被当成实体。
         * 行政区划边界里孔洞极少（飞地基本都以独立多边形给出），不值得为它维护拓扑。
         */
        fun contains(latitude: Double, longitude: Double): Boolean {
            for (ring in rings) {
                var inside = false
                var j = ring.size - 2
                var i = 0
                while (i < ring.size) {
                    val xi = ring[i]
                    val yi = ring[i + 1]
                    val xj = ring[j]
                    val yj = ring[j + 1]
                    if ((yi > latitude) != (yj > latitude) &&
                        longitude < (xj - xi) * (latitude - yi) / (yj - yi) + xi
                    ) {
                        inside = !inside
                    }
                    j = i
                    i += 2
                }
                if (inside) return true
            }
            return false
        }
    }

    @Volatile
    private var areas: List<Area>? = null

    fun isLoaded(): Boolean = areas != null

    /** 首次使用时从 assets 解析，幂等；请在 IO 线程调用 */
    fun ensureLoaded(context: Context) {
        if (areas != null) return
        synchronized(this) {
            if (areas != null) return
            val parsed = runCatching {
                context.assets.open(ASSET).bufferedReader().use { reader -> parse(reader) }
            }.onFailure { Log.w(TAG, "读取 $ASSET 失败", it) }.getOrNull()
            if (parsed == null) {
                Log.w(TAG, "行政区划边界资产不可用：$ASSET")
            }
            areas = parsed ?: emptyList()
        }
    }

    /** 便于单元测试直接喂文本（格式见生成脚本头部注释） */
    fun loadFromText(text: String) {
        areas = parse(BufferedReader(StringReader(text))) ?: emptyList()
    }

    /**
     * 坐标 → 行政区划码。优先返回最细一级（区县 > 市 > 省），
     * 资产未加载、坐标不在数据范围内（境外）或落空时返回 null。
     */
    fun locate(latitude: Double, longitude: Double): String? {
        val list = areas ?: return null
        var bestCode: String? = null
        var bestLevel = 0
        for (area in list) {
            if (area.level <= bestLevel) continue
            if (longitude < area.minLng || longitude > area.maxLng) continue
            if (latitude < area.minLat || latitude > area.maxLat) continue
            if (area.contains(latitude, longitude)) {
                bestCode = area.code
                bestLevel = area.level
            }
        }
        return bestCode
    }

    /** 返回 null 表示不是本资产格式（由调用方决定怎么记录） */
    private fun parse(reader: BufferedReader): List<Area>? {
        val list = ArrayList<Area>(3000)
        var headerSeen = false
        while (true) {
            val line = reader.readLine() ?: break
            if (line.isEmpty()) continue
            if (!headerSeen) {
                if (!line.startsWith(HEADER)) return null
                headerSeen = true
                continue
            }
            parseLine(line)?.let { list.add(it) }
        }
        return list
    }

    private fun parseLine(line: String): Area? {
        val cols = line.split('\t')
        if (cols.size < 4) return null
        val bbox = cols[2].split(',')
        if (bbox.size != 4) return null
        val rings = ArrayList<DoubleArray>(cols.size - 3)
        for (i in 3 until cols.size) {
            val nums = cols[i].split(' ')
            if (nums.size < 8 || nums.size % 2 != 0) continue
            val ring = DoubleArray(nums.size)
            for (j in nums.indices) {
                ring[j] = nums[j].toDoubleOrNull() ?: return null
            }
            rings.add(ring)
        }
        if (rings.isEmpty()) return null
        return Area(
            code = cols[0],
            level = when (cols[1]) {
                "district" -> LEVEL_DISTRICT
                "city" -> LEVEL_CITY
                else -> LEVEL_PROVINCE
            },
            minLng = bbox[0].toDoubleOrNull() ?: return null,
            minLat = bbox[1].toDoubleOrNull() ?: return null,
            maxLng = bbox[2].toDoubleOrNull() ?: return null,
            maxLat = bbox[3].toDoubleOrNull() ?: return null,
            rings = rings,
        )
    }
}
