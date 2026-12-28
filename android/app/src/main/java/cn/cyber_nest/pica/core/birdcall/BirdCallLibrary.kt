package cn.cyber_nest.pica.core.birdcall

import android.content.Context
import cn.cyber_nest.pica.BuildConfig
import org.json.JSONObject
import java.util.Locale

/**
 * 鸟鸣录音库。
 *
 * 音频放在外部对象存储公共读路径下，结构是：
 * `bird_records/<属_种>/<编号>.mp3|wav`（用拉丁学名做目录名，空格换下划线）。
 * 域名通过构建配置 `MEDIA_OSS_BASE_URL` 注入，**App 里不需要任何 AccessKey**。
 *
 * 清单是构建期一次性生成的 `assets/bird_calls_index.json`（92KB，1403 种鸟、2630 条录音），
 * 运行时按学名取文件名再拼直链；音频按需流式播放并缓存（见 [BirdCallCache]）。
 */
object BirdCallLibrary {

    internal var baseUrlOverride: String? = null
    private const val ASSET = "bird_calls_index.json"

    private fun resolvedBaseUrl(): String =
        (baseUrlOverride ?: BuildConfig.MEDIA_OSS_BASE_URL).trim().trimEnd('/')

    data class BirdCall(
        val speciesKey: String,
        val fileName: String,
        val bytes: Long,
    ) {
        val url: String
            get() {
                val base = resolvedBaseUrl()
                return if (base.isEmpty()) "" else "$base/bird_records/$speciesKey/$fileName"
            }
        val isMp3: Boolean get() = fileName.endsWith(".mp3", ignoreCase = true)
        val formatLabel: String get() = if (isMp3) "MP3" else "WAV"
        val sizeLabel: String
            get() = if (bytes >= 1024L * 1024L) {
                String.format(Locale.US, "%.1f MB", bytes / 1024f / 1024f)
            } else {
                (bytes / 1024).toString() + " KB"
            }
    }

    @Volatile
    private var index: Map<String, List<BirdCall>>? = null

    /** 学名 → OSS 目录名：空格换下划线 */
    fun speciesKeyOf(scientificName: String): String =
        scientificName.trim().replace(Regex("\\s+"), "_")

    /** 首次用到时从 assets 加载清单（92KB，约 10ms） */
    fun ensureLoaded(context: Context) {
        if (index != null) return
        synchronized(this) {
            if (index != null) return
            val json = runCatching {
                context.assets.open(ASSET).bufferedReader().use { it.readText() }
            }.getOrNull() ?: return
            loadFromJson(json)
        }
    }

    /** 便于单元测试直接喂 JSON */
    fun loadFromJson(json: String) {
        val map = HashMap<String, List<BirdCall>>(2048)
        val root = JSONObject(json)
        for (key in root.keys()) {
            val array = root.optJSONArray(key) ?: continue
            val calls = ArrayList<BirdCall>(array.length())
            for (i in 0 until array.length()) {
                val entry = array.optJSONArray(i) ?: continue
                val name = entry.optString(0)
                if (name.isBlank()) continue
                calls.add(BirdCall(speciesKey = key, fileName = name, bytes = entry.optLong(1)))
            }
            if (calls.isNotEmpty()) {
                // mp3 优先（体积小、移动网络友好），同格式按体积升序
                map[key] = calls.sortedWith(
                    compareBy({ if (it.isMp3) 0 else 1 }, { it.bytes })
                )
            }
        }
        index = map
    }

    fun isLoaded(): Boolean = index != null

    fun speciesCount(): Int = index?.size ?: 0

    /** 某个鸟种的全部录音；没有素材返回空列表 */
    fun callsOf(scientificName: String): List<BirdCall> {
        val key = speciesKeyOf(scientificName)
        return index?.get(key) ?: emptyList()
    }
}
