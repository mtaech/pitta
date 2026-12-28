package cn.cyber_nest.pica.core.voice

import android.content.Context
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import com.k2fsa.sherpa.onnx.FeatureConfig
import com.k2fsa.sherpa.onnx.OfflineModelConfig
import com.k2fsa.sherpa.onnx.OfflineRecognizer
import com.k2fsa.sherpa.onnx.OfflineRecognizerConfig
import com.k2fsa.sherpa.onnx.OfflineSenseVoiceModelConfig

/**
 * 端侧**非流式**语音识别引擎（sherpa-onnx OfflineRecognizer + SenseVoice-small）。
 *
 * 为什么不用流式：sherpa 的流式模型（paraformer / zipformer）准确率明显低于 SenseVoice，
 * 真机上鸟名经常被听成同音字（"大山雀"→"大山却"、"白头鹎"→"白头背"）。
 * 代价是"松手后才出字"，但速记本来就是说完一句再出结果。
 *
 * 模型不再打进 APK（[AsrModelManager] 下载到 filesDir/sensevoice/），
 * 316KB 的词表跟着 App 打包、首次使用时释放到同一个目录。
 */
object VoiceAsrEngine {

    const val SAMPLE_RATE = AsrModel.SAMPLE_RATE

    private val cleanupScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val sessions = AsrEngineSessions { cleanupScope.launch { releaseIfIdle() } }

    internal fun acquireSession(): () -> Unit = sessions.acquire()

    @Synchronized
    private fun releaseIfIdle() {
        sessions.releaseIfIdle { release() }
    }

    @Volatile
    private var recognizer: OfflineRecognizer? = null

    fun isReady(): Boolean = recognizer != null

    /** 加载模型；在后台线程调用。内部串行化，避免与 [recognize]/[release] 抢 native 指针 */
    @Synchronized
    fun prepare(context: Context): Result<Unit> {
        recognizer?.let { return Result.success(Unit) }
        return try {
            val dir = AsrModelStore.ensureDir(context)
            check(AsrModelStore.ensureTokens(context)) {
                "语音词表缺失：${AsrModelStore.tokensFile(context).absolutePath}"
            }
            val model = AsrModelStore.modelFile(context)
            check(model.isFile) { "语音模型未安装，请先在速记浮层下载（约 ${AsrModel.SIZE_TEXT}）" }

            val started = System.currentTimeMillis()
            val instance = OfflineRecognizer(
                config = OfflineRecognizerConfig(
                    featConfig = FeatureConfig(sampleRate = SAMPLE_RATE, featureDim = 80),
                    modelConfig = OfflineModelConfig(
                        senseVoice = OfflineSenseVoiceModelConfig(
                            model = model.absolutePath,
                            language = "zh",
                            useInverseTextNormalization = true,
                        ),
                        tokens = AsrModelStore.tokensFile(context).absolutePath,
                        numThreads = 2,
                        provider = "cpu",
                        debug = false,
                    ),
                )
            )
            recognizer = instance
            VoiceLogger.log(
                context,
                "离线识别引擎就绪（SenseVoice），耗时 " + (System.currentTimeMillis() - started) +
                    "ms，模型目录 " + dir.absolutePath,
            )
            Result.success(Unit)
        } catch (e: Throwable) {
            VoiceLogger.log(context, "离线识别引擎加载失败: " + e.message)
            Result.failure(e)
        }
    }

    /**
     * 整段识别一段 16kHz 单声道音频。
     * 与 [prepare]/[release] 互斥（@Synchronized），避免 native 指针被并发释放。
     */
    @Synchronized
    fun recognize(samples: FloatArray): String {
        val instance = recognizer ?: error("语音模型尚未加载完成")
        val stream = instance.createStream()
        return try {
            stream.acceptWaveform(samples, SAMPLE_RATE)
            instance.decode(stream)
            instance.getResult(stream).text
        } finally {
            runCatching { stream.release() }
        }
    }

    @Synchronized
    fun release() {
        recognizer?.release()
        recognizer = null
        VoiceLogger.log(null, "离线识别引擎已释放")
    }
}
