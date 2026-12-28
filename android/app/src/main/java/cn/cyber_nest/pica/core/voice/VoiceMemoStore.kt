package cn.cyber_nest.pica.core.voice

import android.content.Context
import java.io.File
import java.io.OutputStream
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/**
 * 语音速记录音的留档。
 *
 * 留档：24kHz 单声道 16bit WAV（约 48KB/s），比识别用的 16kHz 采集更完整，
 * 落盘到 `filesDir/voice_memos/`，文件名带时间戳。
 * 只在这里存文件路径，路径绑定在观测记录上；记录删除时一并删除。
 */
object VoiceMemoStore {

    private const val DIR = "voice_memos"

    /**
     * 留档采样率 24kHz（采集是 48kHz，真实带宽提升；16kHz 采集是生不出 24k 内容的），
     * 24kHz 单声道 16bit ≈ 48KB/s。
     */
    private const val ARCHIVE_SAMPLE_RATE = 24000

    /** 录音总量上限，超出按时间删最旧的 */
    private const val MAX_TOTAL_BYTES = 300L * 1024 * 1024

    /** 录音个数上限（双保险） */
    private const val MAX_FILES = 2000

    fun save(context: Context, samples: FloatArray, sourceRate: Int): String? {
        if (samples.isEmpty()) return null
        return try {
            val dir = File(context.filesDir, DIR)
            if (!dir.isDirectory && !dir.mkdirs()) return null

            val name = "voice_" +
                SimpleDateFormat("yyyyMMdd_HHmmss_SSS", Locale.US).format(Date()) +
                ".wav"
            val file = File(dir, name)
            // 源采样率本来就低（例如自检读的 16k wav）时不假装升采样
        val targetRate = minOf(ARCHIVE_SAMPLE_RATE, sourceRate)
        val pcm = AudioResampler.downsample(samples, sourceRate, targetRate)
            val bytes = ByteArray(pcm.size * 2)
            var index = 0
            for (sample in pcm) {
                val value = (sample * 32767f).toInt().coerceIn(-32768, 32767)
                bytes[index++] = (value and 0xFF).toByte()
                bytes[index++] = ((value shr 8) and 0xFF).toByte()
            }
            file.outputStream().use { out ->
                writeWavHeader(out, bytes.size, targetRate)
                out.write(bytes)
            }
            VoiceLogger.log(
                context,
                "语音速记录音已保存: " + file.name + " (" + targetRate / 1000 + "kHz, " +
                    file.length() / 1024 + "KB)"
            )
            prune(context)
            file.absolutePath
        } catch (e: Exception) {
            VoiceLogger.log(context, "语音速记录音保存失败: " + e.message)
            null
        }
    }

    fun delete(path: String?) {
        if (path.isNullOrBlank()) return
        runCatching { File(path).takeIf { it.isFile }?.delete() }
    }

    /** 按「总量上限 + 个数上限」清理最旧的录音 */
    private fun prune(context: Context) {
        val files = File(context.filesDir, DIR)
            .listFiles { f -> f.isFile && f.name.endsWith(".wav") } ?: return
        val ordered = files.sortedBy { it.lastModified() }
        var total = ordered.sumOf { it.length() }
        var count = ordered.size
        for (file in ordered) {
            if (count <= MAX_FILES && total <= MAX_TOTAL_BYTES) break
            val size = file.length()
            if (file.delete()) {
                total -= size
                count -= 1
            }
        }
    }

    private fun writeWavHeader(out: OutputStream, dataLength: Int, sampleRate: Int) {
        val header = ByteArray(44)
        fun putString(offset: Int, value: String) {
            for (i in value.indices) header[offset + i] = value[i].code.toByte()
        }

        fun putInt(offset: Int, value: Int) {
            header[offset] = (value and 0xFF).toByte()
            header[offset + 1] = ((value shr 8) and 0xFF).toByte()
            header[offset + 2] = ((value shr 16) and 0xFF).toByte()
            header[offset + 3] = ((value shr 24) and 0xFF).toByte()
        }

        fun putShort(offset: Int, value: Int) {
            header[offset] = (value and 0xFF).toByte()
            header[offset + 1] = ((value shr 8) and 0xFF).toByte()
        }

        putString(0, "RIFF")
        putInt(4, 36 + dataLength)
        putString(8, "WAVE")
        putString(12, "fmt ")
        putInt(16, 16)
        putShort(20, 1)          // PCM
        putShort(22, 1)          // 单声道
        putInt(24, sampleRate)
        putInt(28, sampleRate * 2)
        putShort(32, 2)          // block align
        putShort(34, 16)         // bits per sample
        putString(36, "data")
        putInt(40, dataLength)
        out.write(header)
    }
}
