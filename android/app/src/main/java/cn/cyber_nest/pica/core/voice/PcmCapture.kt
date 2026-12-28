package cn.cyber_nest.pica.core.voice

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import kotlin.math.log10
import kotlin.math.sqrt

/**
 * 48kHz 单声道 PCM 采集（识别降采样到 16kHz、留档降采样到 24kHz）。
 *
 * 采集线程只做「读数据 → 入队 → 报音量」，解码交给消费端自己的线程，
 * 这样即使解码偶尔慢于实时，也只是延迟变大，不会丢音频。
 */
internal class PcmCapture(
    private val onLevel: (Float) -> Unit,
    private val onMaxDuration: () -> Unit,
) : VoiceMemoCapture {

    companion object {
        /** 采集采样率：Android 保证支持 48kHz，识别/留档再各自降采样 */
        const val CAPTURE_RATE = 48000

        /** 单次速记最长录音时长，超过自动结束 */
        const val MAX_SECONDS = 60

        private const val CHUNK_SAMPLES = CAPTURE_RATE / 10 // 100ms
    }

    private val queue = LinkedBlockingQueue<FloatArray>()

    private var record: AudioRecord? = null
    private var thread: Thread? = null

    @Volatile
    private var running = false

    @Volatile
    override var isCapturing: Boolean = false
        private set

    @SuppressLint("MissingPermission") // 调用前已确认 RECORD_AUDIO 已授权
    override fun start(): Boolean {
        val minBuffer = AudioRecord.getMinBufferSize(
            CAPTURE_RATE,
            AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT,
        )
        if (minBuffer <= 0) return false

        val recorder = buildRecorder(minBuffer) ?: return false
        record = recorder
        queue.clear()
        running = true
        return try {
            recorder.startRecording()
            isCapturing = true
            thread = Thread({ loop() }, "pica-voice-capture").apply {
                isDaemon = true
                start()
            }
            true
        } catch (e: Exception) {
            VoiceLogger.log(null, "AudioRecord.startRecording 失败: " + e.message)
            running = false
            isCapturing = false
            runCatching { recorder.release() }
            record = null
            false
        }
    }

    /** 取一块音频（约 100ms），没有就最多等 timeoutMs 毫秒 */
    override fun poll(timeoutMs: Long): FloatArray? = try {
        queue.poll(timeoutMs, TimeUnit.MILLISECONDS)
    } catch (_: InterruptedException) {
        null
    }

    override fun hasPending(): Boolean = !queue.isEmpty()

    /** 结束采集：队列里剩余的数据留给消费端收尾 */
    override fun stopCapture() {
        running = false
        // The producer may still enqueue its final read; only it marks the queue drained.
        stopAndRelease()
    }

    /** 放弃本次采集 */
    override fun abort() {
        running = false
        // The producer may still enqueue its final read; only it marks the queue drained.
        stopAndRelease()
        queue.clear()
    }

    @Synchronized
    private fun stopAndRelease() {
        runCatching { record?.stop() }
        // 若是在采集线程内部触发（超时自动结束），join 自己会死锁
        if (thread != null && Thread.currentThread() !== thread) {
            runCatching { thread?.join(600) }
        }
        runCatching { record?.release() }
        record = null
        thread = null
    }

    private fun loop() {
        val recorder = record ?: return
        val chunk = ShortArray(CHUNK_SAMPLES)
        var captured = 0
        while (running) {
            val read = try {
                recorder.read(chunk, 0, chunk.size)
            } catch (e: Exception) {
                VoiceLogger.log(null, "AudioRecord.read 异常: " + e.message)
                -1
            }
            if (read <= 0) {
                if (read < 0) break else continue
            }
            val samples = FloatArray(read)
            for (i in 0 until read) samples[i] = chunk[i] / 32768f
            queue.offer(samples)
            onLevel(levelOf(chunk, read))
            captured += read
            if (captured >= CAPTURE_RATE * MAX_SECONDS) {
                onMaxDuration()
                break
            }
        }
        isCapturing = false
    }

    private fun buildRecorder(minBuffer: Int): AudioRecord? {
        // VOICE_RECOGNITION 在多数机型上会关掉一部分音效处理，更适合识别；失败则退回 MIC
        for (source in intArrayOf(
            MediaRecorder.AudioSource.VOICE_RECOGNITION,
            MediaRecorder.AudioSource.MIC,
        )) {
            val recorder = try {
                AudioRecord.Builder()
                    .setAudioSource(source)
                    .setAudioFormat(
                        AudioFormat.Builder()
                            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                            .setSampleRate(CAPTURE_RATE)
                            .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
                            .build()
                    )
                    .setBufferSizeInBytes(minBuffer * 2)
                    .build()
            } catch (e: SecurityException) {
                VoiceLogger.log(null, "麦克风权限不可用: " + e.message)
                return null
            } catch (e: Exception) {
                VoiceLogger.log(null, "AudioRecord 创建失败(source=" + source + "): " + e.message)
                null
            }
            if (recorder != null && recorder.state == AudioRecord.STATE_INITIALIZED) return recorder
            recorder?.release()
        }
        return null
    }

    /** dBFS(-100..0) 映射到旧 SpeechRecognizer.onRmsChanged 大约 0..15 的量纲，保持 UI 动画手感 */
    private fun levelOf(chunk: ShortArray, length: Int): Float {
        if (length <= 0) return 0f
        var sum = 0.0
        for (i in 0 until length) {
            val normalized = chunk[i] / 32768.0
            sum += normalized * normalized
        }
        val rms = sqrt(sum / length)
        val dbfs = if (rms <= 1e-7) -100.0 else 20.0 * log10(rms)
        return ((dbfs + 45.0) / 3.0).toFloat().coerceIn(0f, 15f)
    }
}
