package cn.cyber_nest.pica.core.voice

import android.content.Context
import cn.cyber_nest.pica.BuildConfig
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.security.MessageDigest
import java.util.Locale
import kotlinx.coroutines.CancellationException

/**
 * 端侧语音识别模型的常量。
 *
 * 模型不再打进 APK：这份是 k2-fsa 官方 sherpa-onnx 导出
 * （`sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17` 的 model.int8.onnx），
 * 自带 sherpa 需要的 `metadata_props`（lfr_window_size / neg_mean / inv_stddev 等），
 * 所以 App 侧不需要任何"打补丁"逻辑，下载完校验字节数与 MD5 即可直接加载。
 */
object AsrModel {
    val URL: String get() = BuildConfig.ASR_MODEL_URL
    const val BYTES = 239_233_841L
    const val MD5 = "0e8e550411d3589be9f0af06f1c8fec3"

    /** SenseVoice 是 16kHz 单声道、整段（非流式）识别 */
    const val SAMPLE_RATE = 16000

    /** filesDir（以及 Android/data/<包名>/files）下的目录名 */
    const val DIR = "sensevoice"
    const val MODEL = "model.int8.onnx"
    const val TOKENS = "tokens.txt"

    /** 下载完成 / 校验通过后写入的标记，避免每次进浮层重算 228 MiB 的 MD5 */
    const val CHECKSUM = "model.md5"

    /** APK 里自带的词表目录（316KB，25055 行，与上面模型同源） */
    const val ASSET_DIR = "sensevoice"

    /** 旧版把流式 paraformer 解到 filesDir/asr 的目录，升级后回收 */
    const val LEGACY_DIR = "asr"

    /** 给用户看的体积文案 */
    const val SIZE_TEXT = "228 MiB"
}

/**
 * 模型的落盘位置与生命周期。
 *
 * 目录优先级：filesDir/sensevoice（正式）→
 * Android/data/<包名>/files/sensevoice（adb push 调试退路，会被拷进正式目录）。
 */
object AsrModelStore {

    fun dir(context: Context): File = File(context.filesDir, AsrModel.DIR)

    fun ensureDir(context: Context): File {
        val dir = dir(context)
        if (!dir.isDirectory && !dir.mkdirs()) error("无法创建语音模型目录：${dir.absolutePath}")
        return dir
    }

    fun modelFile(context: Context): File = File(dir(context), AsrModel.MODEL)

    fun tokensFile(context: Context): File = File(dir(context), AsrModel.TOKENS)

    fun checksumFile(context: Context): File = File(dir(context), AsrModel.CHECKSUM)

    fun partFile(context: Context): File = File(dir(context), AsrModel.MODEL + ".part")

    fun externalDir(context: Context): File? =
        context.getExternalFilesDir(null)?.let { File(it, AsrModel.DIR) }

    /** 日常判断：字节数对得上就算"装着"（一次 File.length()，不读 228MiB） */
    fun isUsable(context: Context): Boolean {
        val model = modelFile(context)
        return model.isFile && model.length() == AsrModel.BYTES
    }

    /** 是否已经通过过一次全量 MD5 校验 */
    fun isVerified(context: Context): Boolean {
        val file = checksumFile(context)
        if (!file.isFile) return false
        return runCatching { file.readText().trim().equals(AsrModel.MD5, ignoreCase = true) }
            .getOrDefault(false)
    }

    fun markVerified(context: Context) {
        checksumFile(context).writeText(AsrModel.MD5)
    }

    /** 把 APK 里的词表铺到 filesDir（sherpa 只接受文件路径，读不了 assets 流） */
    fun ensureTokens(context: Context, checkActive: () -> Unit = {}): Boolean {
        val target = tokensFile(context)
        if (target.isFile && target.length() > 0) return true
        return try {
            ensureDir(context)
            context.assets.open("${AsrModel.ASSET_DIR}/${AsrModel.TOKENS}").use { input ->
                val tmp = File(target.absolutePath + ".part")
                tmp.outputStream().use { output -> copy(input, output, checkActive) }
                checkActive()
                if (!tmp.renameTo(target)) throw IOException("无法安装语音词表")
            }
            true
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            VoiceLogger.log(context, "语音词表落地失败: " + e.message)
            false
        }
    }

    /**
     * adb push 调试退路：正式目录里没有模型时，从 Android/data/<包名>/files/sensevoice/ 拷一份。
     * 拷进来的文件同样要过 MD5，不匹配会被 [AsrModelManager] 当成损坏删掉。
     */
    fun adoptExternalIfNeeded(context: Context, checkActive: () -> Unit = {}) {
        if (isUsable(context)) return
        val external = externalDir(context) ?: return
        val source = File(external, AsrModel.MODEL)
        if (source.length() != AsrModel.BYTES) return
        run {
            ensureDir(context)
            val target = modelFile(context)
            val tmp = File(target.absolutePath + ".part")
            source.inputStream().use { input ->
                tmp.outputStream().use { output -> copy(input, output, checkActive) }
            }
            checkActive()
            val checksum = checksumFile(context)
            if (checksum.exists() && !checksum.delete()) throw IOException("无法清除旧模型校验标记")
            checkActive()
            if (!tmp.renameTo(target)) throw IOException("无法安装外部模型，已保留断点")
            VoiceLogger.log(context, "已从外部目录装载语音模型: " + source.absolutePath)
        }
    }

    fun deleteModel(context: Context) {
        for (file in listOf(checksumFile(context), modelFile(context), partFile(context))) {
            if (file.exists() && !file.delete()) throw java.io.IOException("无法删除模型文件：${file.absolutePath}")
        }
    }

    /** 回收旧版解到 filesDir/asr 的流式模型（约 237MB，新版本永远读不到它） */
    fun pruneLegacy(context: Context) {
        val legacy = File(context.filesDir, AsrModel.LEGACY_DIR)
        if (!legacy.exists()) return
        runCatching {
            if (legacy.deleteRecursively()) {
                VoiceLogger.log(context, "已回收旧版流式语音模型目录: " + legacy.absolutePath)
            }
        }
    }

    private fun copy(input: InputStream, output: OutputStream, checkActive: () -> Unit) {
        val buffer = ByteArray(1 shl 16)
        while (true) {
            checkActive()
            val read = input.read(buffer)
            checkActive()
            if (read < 0) break
            output.write(buffer, 0, read)
        }
    }

    fun md5(file: File, checkActive: () -> Unit = {}): String {
        val digest = MessageDigest.getInstance("MD5")
        file.inputStream().use { input ->
            val buffer = ByteArray(1 shl 16)
            while (true) {
                checkActive()
                val read = input.read(buffer)
                checkActive()
                if (read <= 0) break
                digest.update(buffer, 0, read)
            }
        }
        return digest.digest().joinToString("") { "%02x".format(it) }
    }

    fun humanBytes(bytes: Long): String = when {
        bytes >= 1L shl 30 -> String.format(Locale.US, "%.2f GiB", bytes.toDouble() / (1L shl 30))
        bytes >= 1L shl 20 -> String.format(Locale.US, "%.1f MiB", bytes.toDouble() / (1L shl 20))
        bytes >= 1L shl 10 -> String.format(Locale.US, "%.0f KiB", bytes.toDouble() / (1L shl 10))
        else -> "$bytes B"
    }
}
