package cn.cyber_nest.pica.core.plume

import android.content.Context
import cn.cyber_nest.pica.core.birdcall.BirdCallCache
import cn.cyber_nest.pica.core.database.dao.PlumeSpeciesDao
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** 一段可播的名字音频：[url] 可以是 http(s) 直链，也可以是本地缓存路径 */
data class NameClip(val url: String, val cacheName: String)

/**
 * 站点鸟名播报（`POST /api/species/{id}/tts`）的客户端侧供给。
 *
 * 念的是后端骨干名录的大陆主名（郑四静态音频念的是它自己那份名录，两者偶有出入）。
 * 服务端合成一次就缓存进 OSS，这里再落一层本地缓存：
 * 播放列表报名时先用已缓存的段，没有就现场问服务端（冷缓存要等几秒），再不行才轮到
 * [cn.cyber_nest.pica.core.birdcall.BirdNameVoice] 的静态桶兜底——本地种没映射到后端时
 * 直接走兜底，行为与没有这个类时一致。
 *
 * 预取走单线程串行：一次加入几十个种也不至于把合成请求（上游有计费与并发上限）砸到服务端。
 */
class PlumeNameVoice(
    private val context: Context,
    private val plumeSpeciesDao: PlumeSpeciesDao,
    private val apiClient: PlumeApiClient,
) {

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO.limitedParallelism(1))

    private fun cacheNameOf(backendId: Long): String = "tts_be_" + backendId + ".mp3"

    private suspend fun backendIdOf(localSpeciesId: Int): Long? =
        plumeSpeciesDao.findByLocalSpeciesId(localSpeciesId)?.backendId

    /** 已缓存的服务端名字音频；本地种没映射到后端或还没缓存过时为 null */
    suspend fun cachedClip(localSpeciesId: Int): NameClip? = withContext(Dispatchers.IO) {
        val backendId = backendIdOf(localSpeciesId) ?: return@withContext null
        val name = cacheNameOf(backendId)
        val file = BirdCallCache.fileFor(context, name)
        if (file.isFile) NameClip("file://" + file.absolutePath, name) else null
    }

    /**
     * 现场要一段名字音频：本地没有就问服务端并落到缓存。
     * 任何一步不成（没映射、服务端 4xx/5xx、下载失败）都返回 null，调用方自行回退。
     */
    suspend fun resolve(localSpeciesId: Int): NameClip? = withContext(Dispatchers.IO) {
        val backendId = backendIdOf(localSpeciesId) ?: return@withContext null
        val name = cacheNameOf(backendId)
        val file = BirdCallCache.fileFor(context, name)
        if (file.isFile) return@withContext NameClip("file://" + file.absolutePath, name)

        val url = apiClient.synthesizeName(backendId).getOrNull() ?: return@withContext null
        BirdCallCache.cache(context, url, name)
        if (!BirdCallCache.isCached(context, name)) return@withContext null
        NameClip("file://" + BirdCallCache.fileFor(context, name).absolutePath, name)
    }

    /** 后台预取；结果没人接，失败静默（报名时的 resolve 会再走一遍） */
    fun prefetch(localSpeciesId: Int) {
        scope.launch { runCatching { resolve(localSpeciesId) } }
    }
}
