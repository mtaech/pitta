package cn.cyber_nest.pica.core.birdcall

import android.content.Context
import cn.cyber_nest.pica.core.plume.PlumeAuth
import okhttp3.OkHttpClient
import okhttp3.Request
import java.io.File

/**
 * 音频本地缓存：听过的东西存 `cacheDir/bird_calls/`，下次离线也能放，
 * 总量超过上限时按时间删最旧的（不缓存全部 12GB）。
 *
 * 鸟鸣录音和鸟种名字音频共用这个目录与预算，靠文件名前缀区分。
 */
object BirdCallCache {

    private const val DIR = "bird_calls"
    private const val MAX_BYTES = 200L * 1024 * 1024

    private val client: OkHttpClient by lazy { OkHttpClient.Builder().build() }

    fun fileFor(context: Context, cacheName: String): File =
        File(File(context.cacheDir, DIR), cacheName)

    fun fileFor(context: Context, call: BirdCallLibrary.BirdCall): File =
        fileFor(context, call.speciesKey + "__" + call.fileName)

    fun isCached(context: Context, cacheName: String): Boolean =
        fileFor(context, cacheName).isFile

    fun isCached(context: Context, call: BirdCallLibrary.BirdCall): Boolean =
        fileFor(context, call).isFile

    /** 播放时优先用本地文件，没有就流式播 URL */
    fun playableSource(context: Context, url: String, cacheName: String): String =
        fileFor(context, cacheName).takeIf { it.isFile }?.absolutePath ?: url

    fun playableSource(context: Context, call: BirdCallLibrary.BirdCall): String =
        playableSource(context, call.url, call.speciesKey + "__" + call.fileName)

    /** 后台把音频落到本地缓存；失败静默（不影响在线播放） */
    fun cache(context: Context, url: String, cacheName: String) {
        val target = fileFor(context, cacheName)
        if (target.isFile) return
        val dir = target.parentFile ?: return
        if (!dir.isDirectory && !dir.mkdirs()) return
        val tmp = File(target.absolutePath + ".part")
        try {
            client.newCall(PlumeAuth.attach(Request.Builder().url(url)).build()).execute().use { response ->
                if (!response.isSuccessful) return
                val body = response.body ?: return
                body.byteStream().use { input ->
                    tmp.outputStream().use { output -> input.copyTo(output, 1 shl 16) }
                }
            }
            if (!tmp.renameTo(target)) {
                tmp.copyTo(target, overwrite = true)
                tmp.delete()
            }
            prune(context)
        } catch (_: Exception) {
            tmp.delete()
        }
    }

    fun cache(context: Context, call: BirdCallLibrary.BirdCall) =
        cache(context, call.url, call.speciesKey + "__" + call.fileName)

    fun cachedBytes(context: Context): Long =
        dir(context)?.listFiles()?.sumOf { it.length() } ?: 0L

    /** 清空缓存，返回删除的文件数 */
    fun clear(context: Context): Int {
        val files = dir(context)?.listFiles() ?: return 0
        var count = 0
        files.forEach { if (it.delete()) count++ }
        return count
    }

    private fun dir(context: Context): File? =
        File(context.cacheDir, DIR).takeIf { it.isDirectory }

    private fun prune(context: Context) {
        val files = dir(context)?.listFiles()?.sortedBy { it.lastModified() } ?: return
        var total = files.sumOf { it.length() }
        for (file in files) {
            if (total <= MAX_BYTES) break
            val size = file.length()
            if (file.delete()) total -= size
        }
    }
}
