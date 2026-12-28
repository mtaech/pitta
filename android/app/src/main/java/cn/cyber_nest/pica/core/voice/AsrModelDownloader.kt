package cn.cyber_nest.pica.core.voice

import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.security.MessageDigest
import java.util.concurrent.atomic.AtomicReference
import kotlin.coroutines.CoroutineContext
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import okhttp3.Call
import okhttp3.OkHttpClient
import okhttp3.Request

sealed interface DownloadResult {
    data object Success : DownloadResult

    /** 网络或文件操作中断：有效断点保留，可续传；HTTP 416 会先清除被拒绝的断点再重试。 */
    data class Interrupted(val message: String) : DownloadResult

    /** 内容不对（长度或 MD5 不符）：`.part` 已删除，必须从头下 */
    data class Corrupted(val message: String) : DownloadResult
}

/**
 * 语音模型下载器。只依赖 OkHttp 与 java.io，可以在 JVM 单测里用 MockWebServer 跑。
 *
 * 续传规则：
 *  - `.part` 已有 N 字节 → 带 `Range: bytes=N-`，期望 206 并把响应体追加到 `.part`；
 *  - 服务端忽略 Range 返回 200 → 丢掉 `.part` 从头写，**绝不追加**（否则文件会重复前 N 字节）；
 *  - 传输中断 → 保留 `.part`，报 [DownloadResult.Interrupted]。
 *
 * 校验规则：字节数必须等于 [expectedBytes]，MD5 必须等于 [expectedMd5]，
 * 否则删掉 `.part` 并报 [DownloadResult.Corrupted]。
 */
class AsrModelDownloader(
    private val client: OkHttpClient,
    private val url: String,
    private val expectedBytes: Long,
    private val expectedMd5: String,
) {

    suspend fun download(
        target: File,
        onProgress: (received: Long, total: Long) -> Unit = { _, _ -> },
        onVerifying: () -> Unit = {},
    ): DownloadResult = withContext(Dispatchers.IO) {
        // The handler remains registered through execute, body reads and installation.
        // Unlike a Job completion handler, it runs as soon as cancellation is requested.
        suspendCancellableCoroutine { continuation ->
            val activeCall = AtomicReference<Call?>()
            continuation.invokeOnCancellation { activeCall.get()?.cancel() }
            try {
                val result = downloadBlocking(target, onProgress, onVerifying, continuation.context) { call ->
                    activeCall.set(call)
                    if (!continuation.isActive) call.cancel()
                }
                continuation.resume(result)
            } catch (e: Throwable) {
                continuation.resumeWithException(e)
            } finally {
                activeCall.getAndSet(null)?.cancel()
            }
        }
    }

    private fun downloadBlocking(
        target: File,
        onProgress: (Long, Long) -> Unit,
        onVerifying: () -> Unit,
        context: CoroutineContext,
        registerCall: (Call) -> Unit,
    ): DownloadResult {
        try {
            context.ensureActive()
            target.parentFile?.let { parent ->
                if (!parent.isDirectory && !parent.mkdirs()) throw IOException("无法创建模型目录")
            }
            val part = File(target.parentFile, target.name + ".part")
            var offset = if (part.isFile) part.length() else 0L
            if (offset > expectedBytes) {
                deletePart(part)
                offset = 0L
            }
            // A previous cancellation/crash may have happened after the last byte was saved.
            if (part.isFile && offset == expectedBytes) {
                return verifyAndInstall(part, target, onVerifying, context)
            }

            var recoveredRange = false
            while (true) {
                context.ensureActive()
                val request = Request.Builder().url(url)
                    .apply { if (offset > 0L) header("Range", "bytes=$offset-") }
                    .build()
                val call = client.newCall(request)
                registerCall(call)
                var retryWithoutRange = false
                call.execute().use { response ->
                    context.ensureActive()
                    when (response.code) {
                        206 -> Unit
                        200 -> offset = 0L // Truncate, never append an ignored Range response.
                        416 -> {
                            if (offset > 0L && !recoveredRange) {
                                deletePart(part)
                                offset = 0L
                                recoveredRange = true
                                retryWithoutRange = true
                                return@use
                            }
                            return DownloadResult.Interrupted("下载失败：HTTP 416（服务端拒绝下载请求）")
                        }
                        else -> return DownloadResult.Interrupted("下载失败：HTTP " + response.code)
                    }
                    val body = response.body
                        ?: return DownloadResult.Interrupted("下载失败：响应没有内容体")
                    var written = offset
                    context.ensureActive()
                    onProgress(written, expectedBytes)
                    context.ensureActive()
                    FileOutputStream(part, offset > 0L).use { output ->
                        body.byteStream().use { input ->
                            val buffer = ByteArray(1 shl 18)
                            while (true) {
                                context.ensureActive()
                                val read = input.read(buffer)
                                context.ensureActive()
                                if (read < 0) break
                                output.write(buffer, 0, read)
                                written += read
                                context.ensureActive()
                                onProgress(written, expectedBytes)
                                context.ensureActive()
                            }
                        }
                        output.flush()
                        output.fd.sync()
                    }
                    context.ensureActive()
                    if (written < expectedBytes) {
                        return DownloadResult.Interrupted("下载不完整（$written/$expectedBytes 字节），可继续续传")
                    }
                    if (written > expectedBytes) {
                        deletePart(part)
                        return DownloadResult.Corrupted("模型长度不符，已删除损坏文件")
                    }
                    return verifyAndInstall(part, target, onVerifying, context)
                }
                check(retryWithoutRange)
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: IOException) {
            // OkHttp reports cancellation as IOException; retain coroutine cancellation semantics.
            context.ensureActive()
            return DownloadResult.Interrupted("下载失败：" + (e.message ?: "文件或网络错误"))
        }
    }

    private fun deletePart(part: File) {
        if (part.exists() && !part.delete()) throw IOException("无法删除模型断点文件")
    }

    private fun verifyAndInstall(
        part: File,
        target: File,
        onVerifying: () -> Unit,
        context: CoroutineContext,
    ): DownloadResult {
        context.ensureActive()
        onVerifying()
        context.ensureActive()
        val actual = md5Of(part, context)
        context.ensureActive()
        if (part.length() != expectedBytes || !actual.equals(expectedMd5, ignoreCase = true)) {
            deletePart(part)
            return DownloadResult.Corrupted("模型校验失败（MD5 $actual），已删除损坏文件")
        }
        context.ensureActive()
        if (target.exists() && !target.delete()) throw IOException("无法覆盖已存在的模型文件")
        context.ensureActive()
        // Both files are in the same directory. Do not fall back to a non-atomic copy,
        // which can expose a half-installed model or discard a resumable part on failure.
        if (!part.renameTo(target)) throw IOException("无法安装模型文件，已保留校验通过的断点")
        return DownloadResult.Success
    }

    private fun md5Of(file: File, context: CoroutineContext): String {
        val digest = MessageDigest.getInstance("MD5")
        file.inputStream().use { input ->
            val buffer = ByteArray(1 shl 16)
            while (true) {
                context.ensureActive()
                val read = input.read(buffer)
                context.ensureActive()
                if (read <= 0) break
                digest.update(buffer, 0, read)
            }
        }
        return digest.digest().joinToString("") { "%02x".format(it) }
    }
}
