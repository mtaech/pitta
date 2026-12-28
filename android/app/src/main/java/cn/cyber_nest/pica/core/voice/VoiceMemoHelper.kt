package cn.cyber_nest.pica.core.voice

import android.content.Context
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

sealed interface SpeechUiState {
    object Idle : SpeechUiState
    object Listening : SpeechUiState
    object Processing : SpeechUiState
    data class Success(val text: String) : SpeechUiState
    data class Error(val message: String) : SpeechUiState
}

/**
 * 「极速语音速记」的录音 + 端侧**整段**识别控制器。
 *
 * SenseVoice 是非流式模型：按住说话时只收音（界面显示声波动画），松手后把整段音频
 * 降采样到 16kHz 交给 [VoiceAsrEngine] 识别，所以没有"边说边出字"，
 * [partialText] 只承载"正在加载模型 / 正在识别"这类状态文案。
 * 录音和识别都不依赖系统语音识别服务。
 */
class VoiceMemoHelper private constructor(
    private val context: Context?,
    private val dependencies: VoiceMemoDependencies,
    private val scope: CoroutineScope,
) {
    constructor(context: Context) : this(
        context,
        AndroidVoiceMemoDependencies(context),
        CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate),
    )

    internal constructor(dependencies: VoiceMemoDependencies, scope: CoroutineScope) :
        this(null, dependencies, scope)

    private companion object {
        /** 低于这个时长直接提示重录，避免把环境噪声送去识别 */
        const val MIN_SECONDS = 0.3f

        /** 收音线程的轮询间隔 */
        const val DECODE_POLL_MS = 120L
    }

    private var startupJob: Job? = null
    private var destroyed = false

    private val _uiState = MutableStateFlow<SpeechUiState>(SpeechUiState.Idle)
    val uiState: StateFlow<SpeechUiState> = _uiState.asStateFlow()

    private val _partialText = MutableStateFlow("")
    val partialText: StateFlow<String> = _partialText.asStateFlow()

    private val _rmsDb = MutableStateFlow(0f)
    val rmsDb: StateFlow<Float> = _rmsDb.asStateFlow()

    private var capture: VoiceMemoCapture? = null

    @Volatile
    private var decodeThread: Thread? = null

    /** 每次录音一个代次，用于丢弃「已经取消的那次」的异步回调 */
    @Volatile
    private var generation = 0

    /** 最近一次成功识别的原始音频（48kHz 单声道），用于留档 */
    @Volatile
    private var lastRecording: FloatArray? = null

    /** 把上一条录音按低保真 WAV 落盘并返回路径；没有录音或失败返回 null */
    fun saveLastRecording(): String? {
        val samples = lastRecording ?: return null
        lastRecording = null
        return dependencies.saveRecording(samples)
    }

    /** 打开速记浮层时调用：模型已经下载好就提前加载，避免首次按下麦克风卡顿 */
    fun preload() {
        if (destroyed || dependencies.isEngineReady() || !dependencies.isModelReady()) return
        scope.launch { dependencies.preload() }
    }

    // Lifecycle entry points and coroutine continuations run on the main dispatcher.
    fun startListening() {
        if (destroyed || startupJob != null || capture != null ||
            _uiState.value is SpeechUiState.Listening || _uiState.value is SpeechUiState.Processing
        ) return
        if (!dependencies.isModelReady()) {
            _partialText.value = ""
            _uiState.value = SpeechUiState.Error(
                "语音模型尚未就绪（约 " + AsrModel.SIZE_TEXT + "），请先下载或等待校验完成"
            )
            return
        }
        val currentGeneration = ++generation
        lastRecording = null
        _rmsDb.value = 0f
        _uiState.value = SpeechUiState.Processing
        _partialText.value = if (dependencies.isEngineReady()) "" else "正在加载离线语音模型…"
        dependencies.log("startListening（端侧整段识别）")

        // Assign before starting: Main.immediate may complete a warm start inline.
        startupJob = scope.launch(start = CoroutineStart.LAZY) {
            try {
                val result = if (dependencies.isEngineReady()) Result.success(Unit)
                    else dependencies.prepareEngine()
                coroutineContext.ensureActive()
                if (!isCurrent(currentGeneration)) return@launch
                result.exceptionOrNull()?.let { throw it }

                val recorder = dependencies.createCapture(
                    onLevel = { level ->
                        scope.launch {
                            if (isCurrent(currentGeneration) && _uiState.value is SpeechUiState.Listening) {
                                _rmsDb.value = level
                            }
                        }
                    },
                    onMaxDuration = {
                        scope.launch { if (isCurrent(currentGeneration)) stopListening() }
                    },
                )
                // No suspension between the validity check and opening the microphone.
                coroutineContext.ensureActive()
                if (!isCurrent(currentGeneration)) return@launch
                capture = recorder
                if (!recorder.start()) {
                    recorder.abort()
                    capture = null
                    _partialText.value = ""
                    _uiState.value = SpeechUiState.Error("麦克风初始化失败，可能被其他应用占用，请稍后重试")
                    return@launch
                }
                _partialText.value = ""
                _uiState.value = SpeechUiState.Listening
                decodeThread = Thread(
                    { decodeLoop(recorder, currentGeneration) },
                    "pica-asr-decode",
                ).apply {
                    isDaemon = true
                    start()
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Throwable) {
                if (isCurrent(currentGeneration)) {
                    capture?.abort()
                    capture = null
                    _partialText.value = ""
                    _uiState.value = SpeechUiState.Error(e.message ?: "离线语音模型加载失败")
                }
            } finally {
                if (currentGeneration == generation) startupJob = null
            }
        }
        startupJob?.start()
    }

    fun stopListening() {
        if (destroyed) return
        if (startupJob != null && capture == null) {
            cancel()
            return
        }
        if (_uiState.value !is SpeechUiState.Listening) return
        val recorder = capture ?: return
        _rmsDb.value = 0f
        _uiState.value = SpeechUiState.Processing
        // Retain capture until decoding completes, so cancel/destroy can still abort it.
        scope.launch { withContext(Dispatchers.IO) { recorder.stopCapture() } }
    }

    fun onBackground() {
        if (_uiState.value is SpeechUiState.Listening || _uiState.value is SpeechUiState.Processing) cancel()
    }

    fun cancel() {
        generation += 1
        startupJob?.cancel()
        startupJob = null
        capture?.abort()
        capture = null
        decodeThread?.interrupt()
        decodeThread = null
        lastRecording = null
        _rmsDb.value = 0f
        _partialText.value = ""
        _uiState.value = SpeechUiState.Idle
    }

    /** Close this session; the process-global engine is not owned by a dialog. */
    fun destroy() {
        if (destroyed) return
        destroyed = true
        cancel()
        scope.cancel()
        dependencies.close()
    }

    private fun isCurrent(gen: Int): Boolean = gen == generation

    // ---------------------------------------------------------------------
    // 识别线程：独占持有引擎，避免与取消操作竞争 native 指针
    // ---------------------------------------------------------------------

    private fun decodeLoop(recorder: VoiceMemoCapture, gen: Int) {
        val collected = ArrayList<FloatArray>()
        var sampleCount = 0
        try {
            while (isCurrent(gen)) {
                val chunk = recorder.poll(DECODE_POLL_MS)
                if (chunk == null) {
                    if (!recorder.isCapturing && !recorder.hasPending()) break
                    continue
                }
                collected.add(chunk)
                sampleCount += chunk.size
            }
            if (!isCurrent(gen)) return

            // 整段拼起来：48kHz 原始音频留着做留档，16kHz 那份送去识别
            val recording = FloatArray(sampleCount)
            var offset = 0
            for (chunk in collected) {
                System.arraycopy(chunk, 0, recording, offset, chunk.size)
                offset += chunk.size
            }

            val seconds = sampleCount.toFloat() / PcmCapture.CAPTURE_RATE
            val secondsText = String.format("%.1f", seconds)
            if (seconds < MIN_SECONDS) {
                publishIfCurrent(
                    gen,
                    recorder,
                    SpeechUiState.Error("说话时间太短（" + secondsText + " 秒），请按住麦克风说完一句"),
                )
                return
            }

            scope.launch { if (isCurrent(gen)) _partialText.value = "正在识别…" }
            val started = System.currentTimeMillis()
            val pcm16k = AudioResampler.downsample(
                recording,
                PcmCapture.CAPTURE_RATE,
                VoiceAsrEngine.SAMPLE_RATE,
            )
            if (!isCurrent(gen)) return
            val text = dependencies.recognize(pcm16k)
            dependencies.log(
                "整段识别完成: " + secondsText + "s 音频 → '" + text + "'（耗时 " +
                    (System.currentTimeMillis() - started) + "ms）",
            )

            when {
                gen != generation -> Unit
                text.isBlank() -> publishIfCurrent(
                    gen,
                    recorder,
                    SpeechUiState.Error("没有识别到内容，请靠近麦克风再说一次"),
                )

                else -> publishIfCurrent(gen, recorder, SpeechUiState.Success(text), recording)
            }
        } catch (e: Throwable) {
            dependencies.log("整段识别异常: " + e.message)
            publishIfCurrent(gen, recorder, SpeechUiState.Error("语音识别失败：" + (e.message ?: "未知错误")))
        } finally {
            recorder.stopCapture()
        }
    }

    private fun publishIfCurrent(
        gen: Int,
        recorder: VoiceMemoCapture,
        state: SpeechUiState,
        recording: FloatArray? = null,
    ) {
        // Close the old microphone before a terminal state permits a new session.
        recorder.stopCapture()
        scope.launch {
            if (!isCurrent(gen)) return@launch
            capture = null
            decodeThread = null
            lastRecording = recording
            _rmsDb.value = 0f
            _partialText.value = ""
            _uiState.value = state
        }
    }
}

/** Test seam for VoiceMemoHelper's session lifecycle; production uses AudioRecord and the shared engine. */
internal interface VoiceMemoCapture {
    val isCapturing: Boolean
    fun start(): Boolean
    fun poll(timeoutMs: Long): FloatArray?
    fun hasPending(): Boolean
    fun stopCapture()
    fun abort()
}

internal interface VoiceMemoDependencies {
    fun isModelReady(): Boolean
    fun isEngineReady(): Boolean
    suspend fun prepareEngine(): Result<Unit>
    suspend fun preload()
    fun createCapture(onLevel: (Float) -> Unit, onMaxDuration: () -> Unit): VoiceMemoCapture
    fun recognize(samples: FloatArray): String
    fun log(message: String)
    fun saveRecording(samples: FloatArray): String? = null
    fun close() {}
}

private class AndroidVoiceMemoDependencies(private val context: Context) : VoiceMemoDependencies {
    private val closeEngineSession = VoiceAsrEngine.acquireSession()
    override fun close() = closeEngineSession()
    override fun saveRecording(samples: FloatArray) = VoiceMemoStore.save(context, samples, PcmCapture.CAPTURE_RATE)
    override fun isModelReady() = AsrModelManager.isReady()
    override fun isEngineReady() = VoiceAsrEngine.isReady()
    override suspend fun prepareEngine() = withContext(Dispatchers.IO) {
        coroutineContext.ensureActive()
        val closeWorkSession = VoiceAsrEngine.acquireSession()
        try {
            coroutineContext.ensureActive()
            VoiceAsrEngine.prepare(context)
        } finally {
            closeWorkSession()
        }
    }
    override suspend fun preload() {
        withContext(Dispatchers.IO) {
            coroutineContext.ensureActive()
            val closeWorkSession = VoiceAsrEngine.acquireSession()
            try {
                PinyinUtil.init(context)
                coroutineContext.ensureActive()
                VoiceAsrEngine.prepare(context)
            } finally {
                closeWorkSession()
            }
        }
    }
    override fun createCapture(onLevel: (Float) -> Unit, onMaxDuration: () -> Unit) =
        PcmCapture(onLevel, onMaxDuration)
    override fun recognize(samples: FloatArray) = VoiceAsrEngine.recognize(samples)
    override fun log(message: String) = VoiceLogger.log(context, message)
}
