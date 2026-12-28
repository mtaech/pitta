package cn.cyber_nest.pica.core.voice

import android.content.Context
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient

sealed interface AsrModelState {
    /** 首次检查 / 等待旧文件操作结束，不能触发自动下载。 */
    data object Checking : AsrModelState

    /** 未安装（或下载被取消）：UI 显示下载引导卡片 */
    data object Missing : AsrModelState

    data class Downloading(val received: Long, val total: Long) : AsrModelState

    data object Verifying : AsrModelState

    data object Ready : AsrModelState

    data class Failed(val message: String) : AsrModelState
}

/**
 * 端侧语音模型的下载 / 校验 / 删除。
 *
 * 生命周期是**进程级**的：关掉速记浮层不会中断下载（下载完它就等着下次用），
 * 进程被杀掉也没关系——`.part` 还在，下次进浮层会自动续传。
 */
object AsrModelManager {

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    private val lifecycle = AsrModelLifecycle(scope)
    val state: StateFlow<AsrModelState> = lifecycle.state

    private val client: OkHttpClient by lazy {
        OkHttpClient.Builder()
            .connectTimeout(15, TimeUnit.SECONDS)
            .readTimeout(30, TimeUnit.SECONDS)
            // 228 MiB 不设总时长上限，靠读超时判断"卡住"
            .callTimeout(0, TimeUnit.MILLISECONDS)
            .retryOnConnectionFailure(true)
            .build()
    }

    fun isReady(): Boolean = state.value is AsrModelState.Ready

    fun isBusy(): Boolean = when (state.value) {
        is AsrModelState.Checking, is AsrModelState.Downloading, is AsrModelState.Verifying -> true
        else -> false
    }

    /** 只有 Wi-Fi / 以太网才算"不心疼流量"；移动网络要先问用户 */
    fun onUnmeteredNetwork(context: Context): Boolean {
        val manager = context.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
            ?: return false
        val network = manager.activeNetwork ?: return false
        val caps = manager.getNetworkCapabilities(network) ?: return false
        return caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ||
            caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)
    }

    /** 进入速记浮层时调用：回收旧目录、铺词表、判断模型是否可用 */
    fun refresh(context: Context) {
        val app = context.applicationContext
        lifecycle.start { publish ->
            val workContext = kotlin.coroutines.coroutineContext
            AsrModelStore.pruneLegacy(app)
            check(AsrModelStore.ensureTokens(app) { workContext.ensureActive() }) { "无法安装语音词表" }
            AsrModelStore.adoptExternalIfNeeded(app) { workContext.ensureActive() }
            inspect(app, publish)
        }
    }

    private suspend fun inspect(app: Context, publish: (AsrModelState) -> Unit): AsrModelState = when {
        !AsrModelStore.isUsable(app) -> AsrModelState.Missing
        AsrModelStore.isVerified(app) -> AsrModelState.Ready
        else -> verify(app, publish)
    }

    /** 全量 MD5 校验；只有"文件在、但没有校验标记"（例如 adb push 进来的）才需要跑一次 */
    private suspend fun verify(app: Context, publish: (AsrModelState) -> Unit): AsrModelState = withContext(Dispatchers.IO) {
        publish(AsrModelState.Verifying)
        val model = AsrModelStore.modelFile(app)
        val actual = AsrModelStore.md5(model) { coroutineContext.ensureActive() }
        coroutineContext.ensureActive()
        if (actual.equals(AsrModel.MD5, ignoreCase = true)) {
            AsrModelStore.markVerified(app)
            VoiceLogger.log(app, "语音模型校验通过（MD5 $actual）")
            AsrModelState.Ready
        } else {
            AsrModelStore.deleteModel(app)
            VoiceLogger.log(app, "语音模型校验失败（MD5 $actual），已删除")
            AsrModelState.Failed("模型文件校验失败，已删除损坏文件，请重新下载")
        }
    }

    fun startDownload(context: Context) {
        val app = context.applicationContext
        lifecycle.start { publish ->
            val workContext = kotlin.coroutines.coroutineContext
            AsrModelStore.ensureDir(app)
            check(AsrModelStore.ensureTokens(app) { workContext.ensureActive() }) { "无法安装语音词表" }
            AsrModelStore.adoptExternalIfNeeded(app) { workContext.ensureActive() }
            // Also gate explicit/early start calls: an installed model must not be downloaded again.
            if (AsrModelStore.isUsable(app)) return@start inspect(app, publish)
            val downloadUrl = AsrModel.URL.trim()
            if (downloadUrl.isEmpty()) {
                return@start AsrModelState.Failed("未配置语音模型下载地址（ASR_MODEL_URL / MEDIA_OSS_BASE_URL）")
            }
            publish(AsrModelState.Downloading(AsrModelStore.partFile(app).length(), AsrModel.BYTES))
            val result = AsrModelDownloader(client, downloadUrl, AsrModel.BYTES, AsrModel.MD5).download(
                target = AsrModelStore.modelFile(app),
                onProgress = { received, total -> publish(AsrModelState.Downloading(received, total)) },
                onVerifying = { publish(AsrModelState.Verifying) },
            )
            when (result) {
                DownloadResult.Success -> {
                    AsrModelStore.markVerified(app)
                    VoiceLogger.log(app, "语音模型下载完成: " + AsrModelStore.modelFile(app).absolutePath)
                    AsrModelState.Ready
                }
                is DownloadResult.Interrupted -> AsrModelState.Failed(result.message)
                is DownloadResult.Corrupted -> AsrModelState.Failed(result.message)
            }
        }
    }

    /** 用户取消：保留断点，直到旧文件操作退出才允许下一次操作。 */
    fun cancel() {
        lifecycle.cancel()
    }

    fun delete(context: Context) {
        val app = context.applicationContext
        lifecycle.start(replace = true) {
            AsrModelStore.deleteModel(app)
            VoiceLogger.log(app, "已删除端侧语音模型")
            AsrModelState.Missing
        }
    }

    /** 是否有未下完的断点（决定卡片上是"下载"还是"继续下载"） */
    fun hasPartialDownload(context: Context): Boolean =
        AsrModelStore.partFile(context).let { it.isFile && it.length() > 0L }
}

/** Tracks file work, not merely an active coroutine: cancellation is not completion. */
internal class AsrModelLifecycle(private val scope: CoroutineScope) {
    private val monitor = Any()
    private val files = Mutex()
    private var job: Job? = null
    private val pending = mutableSetOf<Job>()
    private var terminalState: AsrModelState? = null
    private val mutableState = MutableStateFlow<AsrModelState>(AsrModelState.Checking)
    val state: StateFlow<AsrModelState> = mutableState.asStateFlow()

    fun start(
        replace: Boolean = false,
        operation: suspend (publish: (AsrModelState) -> Unit) -> AsrModelState,
    ): Boolean = synchronized(monitor) {
        val previous = job
        if (!replace && pending.isNotEmpty()) return@synchronized false
        var result: AsrModelState? = null
        lateinit var next: Job
        next = scope.launch(start = CoroutineStart.LAZY) {
            try {
                // Replacements wait even when a preceding waiter was itself cancelled.
                files.withLock {
                    coroutineContext.ensureActive()
                    result = operation { value ->
                        synchronized(monitor) {
                            next.ensureActive()
                            if (job === next) mutableState.value = value
                        }
                    }
                    coroutineContext.ensureActive()
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                result = AsrModelState.Failed("模型操作失败：" + (e.message ?: "未知错误"))
            }
        }
        job = next
        pending.add(next)
        terminalState = null
        mutableState.value = AsrModelState.Checking
        next.invokeOnCompletion { cause ->
            synchronized(monitor) {
                pending.remove(next)
                if (job === next) {
                    terminalState = if (cause is CancellationException) {
                        AsrModelState.Missing
                    } else {
                        result ?: AsrModelState.Failed("模型操作未完成")
                    }
                }
                if (pending.isEmpty()) {
                    // A cancelled replacement waiter can finish before its predecessor.
                    // Keep Checking and the reservation until ALL old file work has stopped.
                    job = null
                    mutableState.value = terminalState ?: AsrModelState.Failed("模型操作未完成")
                    terminalState = null
                }
            }
        }
        if (replace) previous?.cancel()
        next.start()
        true
    }

    fun cancel() = synchronized(monitor) {
        job?.let {
            if (!it.isCompleted) {
                mutableState.value = AsrModelState.Checking
                it.cancel()
            }
        }
    }
}
