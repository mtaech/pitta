package cn.cyber_nest.pica.core.voice

import android.content.Context
import android.os.Bundle
import android.speech.tts.TextToSpeech
import android.speech.tts.UtteranceProgressListener
import android.util.Log
import cn.cyber_nest.pica.core.database.seed.BirdSeedData
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/**
 * DEBUG 构建专用的端侧识别自检入口，用来在没有人类说话的情况下验证整条链路：
 *
 *   1) 识别外部灌进来的 wav：
 *        adb shell am start -n cn.cyber_nest.pica/.MainActivity \
 *          -a cn.cyber_nest.pica.action.DEBUG_ASR --es wav /data/local/tmp/zh16k.wav
 *   2) 用系统 TTS 合成一句话再识别（全自动、不需要录音）：
 *        adb shell am start -n cn.cyber_nest.pica/.MainActivity \
 *          -a cn.cyber_nest.pica.action.DEBUG_ASR_TTS --es text "两只大山雀在树冠鸣叫"
 *
 * 结果写到 filesDir/asr_debug.txt，并用 adb logcat -s PicaVoiceAsr 输出。
 * 注意：需要模型已经下载/校验完成（先打开一次速记浮层，或 adb push 到 files/sensevoice/）。
 */
object VoiceAsrSelfTest {

    const val ACTION_RUN = "cn.cyber_nest.pica.action.DEBUG_ASR"
    const val ACTION_TTS_RUN = "cn.cyber_nest.pica.action.DEBUG_ASR_TTS"
    const val EXTRA_WAV = "wav"
    const val EXTRA_TEXT = "text"

    private const val TAG = "PicaVoiceAsr"
    private const val REPORT_FILE = "asr_debug.txt"

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    /** 必须在主线程调用（TextToSpeech 的回调依赖调用线程的 Looper） */
    fun run(context: Context, wavPath: String?, ttsText: String?) {
        val app = context.applicationContext
        if (!wavPath.isNullOrBlank()) {
            recognize(app, wavPath, null)
            return
        }
        if (ttsText.isNullOrBlank()) return

        val target = File(app.filesDir, "tts_selftest.wav")
        if (target.exists()) target.delete()
        var tts: TextToSpeech? = null
        tts = TextToSpeech(app) { status ->
            if (status != TextToSpeech.SUCCESS) {
                writeReport(app, "TTS 初始化失败: " + status)
                tts?.shutdown()
            } else {
                tts?.language = Locale.CHINA
                tts?.setOnUtteranceProgressListener(object : UtteranceProgressListener() {
                    override fun onStart(utteranceId: String?) = Unit

                    override fun onDone(utteranceId: String?) {
                        tts?.shutdown()
                        recognize(app, target.absolutePath, ttsText)
                    }

                    @Deprecated("Deprecated in Java")
                    @Suppress("OVERRIDE_DEPRECATION")
                    override fun onError(utteranceId: String?) {
                        tts?.shutdown()
                        writeReport(app, "TTS 合成失败: " + utteranceId)
                    }
                })
                val result = tts?.synthesizeToFile(ttsText, Bundle(), target, "pica_selftest")
                if (result != TextToSpeech.SUCCESS) {
                    tts?.shutdown()
                    writeReport(app, "TTS synthesizeToFile 返回 " + result)
                }
            }
        }
    }

    private fun recognize(context: Context, wavPath: String, ttsText: String?) {
        scope.launch {
            val report = StringBuilder()
            try {
                report.append("=== 端侧整段语音识别自检 ").append(now()).append(" ===\n")
                if (ttsText != null) report.append("TTS 文本: ").append(ttsText).append("\n")
                report.append("音频文件: ").append(wavPath).append("\n")
                val samples = WavFileReader.readMono16k(File(wavPath))
                report.append("样本: ").append(samples.size).append(" (")
                    .append(String.format(Locale.US, "%.2f", samples.size / 16000f)).append("s)\n")

                val loadStart = System.currentTimeMillis()
                VoiceAsrEngine.prepare(context).getOrThrow()
                val loadMs = System.currentTimeMillis() - loadStart

                val asrStart = System.currentTimeMillis()
                val text = VoiceAsrEngine.recognize(samples)
                val asrMs = System.currentTimeMillis() - asrStart

                report.append("模型加载: ").append(loadMs).append("ms\n")
                report.append("识别耗时: ").append(asrMs).append("ms（音频 ")
                    .append(samples.size / 16000f).append("s）\n")
                report.append("识别结果: ").append(text).append("\n")

                // 顺带验证「识别结果 → 鸟种匹配」链路（同音字/近音匹配在这里生效）
                PinyinUtil.init(context)
                val speciesList = BirdSeedData.loadZheng4BirdsFromAssets(context)
                val parsed = VoiceObservationParser.parse(text, speciesList)
                report.append("匹配鸟种: ").append(parsed.matchedSpecies?.chineseName ?: "(未匹配)").append("\n")
                report.append("数量: ").append(parsed.count).append("\n")
                report.append("备注: ").append(parsed.notes ?: "").append("\n")
                if (parsed.candidateSpecies.size > 1) {
                    report.append("其它候选: ")
                        .append(parsed.candidateSpecies.drop(1).joinToString("、") { it.chineseName })
                        .append("\n")
                }
                VoiceAsrEngine.release()

                // 顺带验证录音留档（源是 16kHz wav，所以这里会按 16kHz 写）能正常写出
                val saved = VoiceMemoStore.save(context, samples, VoiceAsrEngine.SAMPLE_RATE)
                if (saved != null) {
                    val file = File(saved)
                    report.append("录音留档: ").append(file.name)
                        .append("  ").append(file.length() / 1024).append("KB\n")
                        .append("留档路径: ").append(saved).append("\n")
                } else {
                    report.append("录音留档: 失败\n")
                }
            } catch (e: Throwable) {
                report.append("异常: ").append(Log.getStackTraceString(e)).append("\n")
            }
            writeReport(context, report.toString())
        }
    }

    private fun writeReport(context: Context, text: String) {
        runCatching { File(context.filesDir, REPORT_FILE).writeText(text) }
        Log.i(TAG, text)
    }

    private fun now(): String = SimpleDateFormat("yyyy-MM-dd HH:mm:ss", Locale.US).format(Date())
}
