package cn.cyber_nest.pica.core.voice

import java.io.File
import java.security.MessageDigest
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.OkHttpClient
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.SocketPolicy
import okio.Buffer
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * 下载器的 JVM 单测：网络行为用 MockWebServer 模拟，不碰任何 Android API。
 * 覆盖的是最容易写错、也最贵的三件事：断点续传、服务端不支持 Range 时的重下、下载后的校验。
 */
class AsrModelDownloaderTest {

    @get:Rule
    val tmp = TemporaryFolder()

    private lateinit var server: MockWebServer

    /** 256KB 假模型，长度与内容都是确定的 */
    private val payload = ByteArray(256 * 1024) { (it % 251).toByte() }

    private fun md5(bytes: ByteArray): String =
        MessageDigest.getInstance("MD5").digest(bytes).joinToString("") { "%02x".format(it) }

    private fun downloader(
        expectedBytes: Long = payload.size.toLong(),
        expectedMd5: String = md5(payload),
    ) = AsrModelDownloader(
        client = OkHttpClient(),
        url = server.url("/models/sensevoice-small/model.int8.onnx").toString(),
        expectedBytes = expectedBytes,
        expectedMd5 = expectedMd5,
    )

    private fun target(): File = File(tmp.root, "sensevoice/model.int8.onnx")

    private fun part(): File = File(target().absolutePath + ".part")

    @Before
    fun setUp() {
        server = MockWebServer()
        server.start()
    }

    @After
    fun tearDown() {
        server.shutdown()
    }

    @Test
    fun cancellationFromProgressStopsCallbacksAndNeverInstalls() = runBlocking {
        server.enqueue(MockResponse().setBody(Buffer().write(payload)))
        val callbacks = AtomicInteger()
        var propagated = false
        lateinit var worker: Job
        worker = launch(start = kotlinx.coroutines.CoroutineStart.LAZY) {
            try {
                downloader().download(target(), onProgress = { _, _ ->
                    callbacks.incrementAndGet()
                    worker.cancel()
                })
            } catch (e: CancellationException) {
                propagated = true
                throw e
            }
        }
        worker.start()
        worker.join()
        assertTrue(propagated)
        assertEquals(1, callbacks.get())
        assertFalse(target().exists())
    }

    @Test
    fun freshDownloadWritesFinalFileAndRemovesPart() = runBlocking {
        server.enqueue(MockResponse().setBody(Buffer().write(payload)))

        val result = downloader().download(target())

        assertTrue(result is DownloadResult.Success)
        assertEquals(payload.size.toLong(), target().length())
        assertTrue(target().readBytes().contentEquals(payload))
        assertFalse(part().exists())
        assertEquals(null, server.takeRequest().getHeader("Range"))
    }

    @Test
    fun resumeSendsRangeAndAppendsToPart() = runBlocking {
        val half = payload.size / 2
        part().parentFile?.mkdirs()
        part().writeBytes(payload.copyOfRange(0, half))
        server.enqueue(
            MockResponse().setResponseCode(206).setBody(Buffer().write(payload.copyOfRange(half, payload.size)))
        )

        val progress = mutableListOf<Long>()
        val result = downloader().download(target(), onProgress = { received, _ -> progress.add(received) })

        assertTrue(result is DownloadResult.Success)
        assertEquals("bytes=$half-", server.takeRequest().getHeader("Range"))
        assertTrue(target().readBytes().contentEquals(payload))
        assertTrue(progress.first() >= half.toLong())
    }

    @Test
    fun serverIgnoringRangeDoesNotDuplicateBytes() = runBlocking {
        val half = payload.size / 2
        part().parentFile?.mkdirs()
        part().writeBytes(payload.copyOfRange(0, half))
        // 服务端忽略 Range，返回 200 + 整个文件：必须从头写，不能追加
        server.enqueue(MockResponse().setResponseCode(200).setBody(Buffer().write(payload)))

        val result = downloader().download(target())

        assertTrue(result is DownloadResult.Success)
        assertEquals(payload.size.toLong(), target().length())
        assertTrue(target().readBytes().contentEquals(payload))
    }

    @Test
    fun truncatedResponseKeepsPartForResume() = runBlocking {
        val partial = payload.copyOfRange(0, 1000)
        server.enqueue(MockResponse().setResponseCode(200).setBody(Buffer().write(partial)))

        val result = downloader().download(target())

        assertTrue(result is DownloadResult.Interrupted)
        assertFalse(target().exists())
        assertEquals(1000L, part().length())
    }

    @Test
    fun httpErrorIsReportedAsInterrupted() = runBlocking {
        server.enqueue(MockResponse().setResponseCode(503))

        val result = downloader().download(target())

        assertTrue(result is DownloadResult.Interrupted)
        assertTrue((result as DownloadResult.Interrupted).message.contains("503"))
    }

    @Test
    fun md5MismatchDeletesPartAndReportsCorrupted() = runBlocking {
        server.enqueue(MockResponse().setBody(Buffer().write(payload)))

        val result = downloader(expectedMd5 = "00000000000000000000000000000000").download(target())

        assertTrue(result is DownloadResult.Corrupted)
        assertFalse(target().exists())
        assertFalse(part().exists())
    }

    @Test
    fun reportsVerifyingBeforeRenaming() = runBlocking {
        server.enqueue(MockResponse().setBody(Buffer().write(payload)))

        var verifying = false
        val result = downloader().download(
            target = target(),
            onProgress = { _, _ -> },
            onVerifying = { verifying = true },
        )

        assertTrue(result is DownloadResult.Success)
        assertTrue(verifying)
    }

    @Test
    fun cancellationUnblocksCallWaitingForResponseHeaders() = runBlocking {
        server.enqueue(MockResponse().setSocketPolicy(SocketPolicy.NO_RESPONSE))
        var propagated = false
        val worker = launch(Dispatchers.IO) {
            try {
                downloader().download(target())
            } catch (e: CancellationException) {
                propagated = true
                throw e
            }
        }
        assertTrue(server.takeRequest(5, TimeUnit.SECONDS) != null)
        worker.cancel()
        withTimeout(5_000) { worker.join() }
        assertTrue(propagated)
        assertFalse(target().exists())
    }

    @Test
    fun cancellationAfterFirstBodyChunkPreservesResumablePart() = runBlocking {
        server.enqueue(MockResponse().setBody(Buffer().write(payload)).throttleBody(1024, 1, TimeUnit.SECONDS))
        val callbacks = AtomicInteger()
        lateinit var worker: Job
        worker = launch(start = kotlinx.coroutines.CoroutineStart.LAZY) {
            downloader().download(target(), onProgress = { received, _ ->
                callbacks.incrementAndGet()
                if (received > 0) worker.cancel()
            })
        }
        worker.start()
        withTimeout(5_000) { worker.join() }
        assertEquals(2, callbacks.get())
        assertFalse(target().exists())
        assertTrue(part().length() in 1 until payload.size.toLong())
        val offset = part().length().toInt()
        server.enqueue(MockResponse().setResponseCode(206).setBody(Buffer().write(payload.copyOfRange(offset, payload.size))))
        assertTrue(downloader().download(target()) is DownloadResult.Success)
        server.takeRequest()
        assertEquals("bytes=" + offset + "-", server.takeRequest().getHeader("Range"))
        assertTrue(target().readBytes().contentEquals(payload))
    }

    @Test
    fun completePartIsVerifiedAndInstalledWithoutHttp() = runBlocking {
        part().parentFile?.mkdirs()
        part().writeBytes(payload)
        var verified = false
        val result = downloader().download(target(), onVerifying = { verified = true })
        assertTrue(result is DownloadResult.Success)
        assertTrue(verified)
        assertTrue(target().readBytes().contentEquals(payload))
        assertFalse(part().exists())
        assertEquals(0, server.requestCount)
    }

    @Test
    fun corruptCompletePartIsDeletedWithoutHttp() = runBlocking {
        part().parentFile?.mkdirs()
        part().writeBytes(ByteArray(payload.size))
        assertTrue(downloader().download(target()) is DownloadResult.Corrupted)
        assertFalse(target().exists())
        assertFalse(part().exists())
        assertEquals(0, server.requestCount)
    }

    @Test
    fun range416ActuallyDiscardsPartAndRetriesWithoutRange() = runBlocking {
        part().parentFile?.mkdirs()
        part().writeBytes(payload.copyOfRange(0, 1000))
        server.enqueue(MockResponse().setResponseCode(416))
        server.enqueue(MockResponse().setBody(Buffer().write(payload)))
        assertTrue(downloader().download(target()) is DownloadResult.Success)
        assertEquals("bytes=1000-", server.takeRequest().getHeader("Range"))
        assertEquals(null, server.takeRequest().getHeader("Range"))
        assertTrue(target().readBytes().contentEquals(payload))
        assertFalse(part().exists())
    }

    @Test
    fun repeated416DoesNotLoopOrPretendSuccess() = runBlocking {
        part().parentFile?.mkdirs()
        part().writeBytes(payload.copyOfRange(0, 1000))
        server.enqueue(MockResponse().setResponseCode(416))
        server.enqueue(MockResponse().setResponseCode(416))
        assertTrue(downloader().download(target()) is DownloadResult.Interrupted)
        assertEquals(2, server.requestCount)
        assertFalse(part().exists())
        assertFalse(target().exists())
    }

    @Test
    fun cancellationAtVerificationRetainsCompletePart() = runBlocking {
        part().parentFile?.mkdirs()
        part().writeBytes(payload)
        lateinit var worker: Job
        worker = launch(start = kotlinx.coroutines.CoroutineStart.LAZY) {
            downloader().download(target(), onVerifying = { worker.cancel() })
        }
        worker.start()
        worker.join()
        assertFalse(target().exists())
        assertTrue(part().readBytes().contentEquals(payload))
    }

    @Test
    fun installationFailureIsNotSuccessAndKeepsVerifiedPart() = runBlocking {
        target().mkdirs()
        File(target(), "cannot-delete-directory").writeText("occupied")
        part().writeBytes(payload)
        val result = downloader().download(target())
        assertTrue(result is DownloadResult.Interrupted)
        assertTrue(part().readBytes().contentEquals(payload))
        assertTrue(target().isDirectory)
        assertEquals(0, server.requestCount)
    }

    @Test
    fun oversizedResponseDeletesCorruptPartInsteadOfOfferingResume() = runBlocking {
        server.enqueue(MockResponse().setBody(Buffer().write(payload).writeByte(1)))
        assertTrue(downloader().download(target()) is DownloadResult.Corrupted)
        assertFalse(target().exists())
        assertFalse(part().exists())
    }

    @Test
    fun oversizedPartIsDiscardedInsteadOfResumed() = runBlocking {
        part().parentFile?.mkdirs()
        part().writeBytes(ByteArray(payload.size + 10) { 1 })
        server.enqueue(MockResponse().setBody(Buffer().write(payload)))

        val result = downloader().download(target())

        assertTrue(result is DownloadResult.Success)
        assertEquals(null, server.takeRequest().getHeader("Range"))
        assertTrue(target().readBytes().contentEquals(payload))
    }
}
