package cn.cyber_nest.pica.core.voice

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withContext
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit

@OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
class VoiceMemoHelperLifecycleTest {
    @Test
    fun releasingWhileColdStartLoadsNeverOpensMicrophone() = runTest {
        val dependencies = FakeDependencies()
        val helper = VoiceMemoHelper(dependencies, backgroundScope)

        helper.startListening()
        runCurrent()
        assertEquals(SpeechUiState.Processing, helper.uiState.value)
        helper.stopListening()
        dependencies.prepared.complete(Result.success(Unit))
        runCurrent()

        assertEquals(0, dependencies.microphoneStarts)
        assertEquals(SpeechUiState.Idle, helper.uiState.value)
        assertEquals("", helper.partialText.value)
        helper.destroy()
    }

    @Test
    fun cancelledColdStartCannotTakeOverTheNextSession() = runTest {
        val dependencies = FakeDependencies()
        val helper = VoiceMemoHelper(dependencies, backgroundScope)
        helper.startListening()
        runCurrent()
        helper.cancel()
        helper.startListening()
        runCurrent()
        assertEquals(2, dependencies.prepareCalls)
        dependencies.prepared.complete(Result.success(Unit))
        runCurrent()

        assertEquals(1, dependencies.microphoneStarts)
        assertEquals(SpeechUiState.Listening, helper.uiState.value)
        helper.destroy()
        runCurrent()
        assertTrue(dependencies.recorder.aborted)
    }

    @Test
    fun repeatedStartsDuringModelLoadingPrepareOnlyOnce() = runTest {
        val dependencies = FakeDependencies()
        val helper = VoiceMemoHelper(dependencies, backgroundScope)
        helper.startListening()
        helper.startListening()
        runCurrent()
        helper.startListening()
        runCurrent()

        assertEquals(1, dependencies.prepareCalls)
        helper.cancel()
        dependencies.prepared.complete(Result.success(Unit))
        runCurrent()
        assertEquals(0, dependencies.microphoneStarts)
        helper.destroy()
    }

    @Test
    fun destroyDuringColdStartPreventsMicAndLateError() = runTest {
        val dependencies = FakeDependencies()
        val helper = VoiceMemoHelper(dependencies, backgroundScope)
        helper.startListening()
        runCurrent()
        helper.destroy()
        helper.destroy()
        dependencies.prepared.complete(Result.failure(IllegalStateException("late load failure")))
        helper.startListening()
        helper.preload()
        runCurrent()

        assertEquals(0, dependencies.microphoneStarts)
        assertEquals(1, dependencies.prepareCalls)
        assertEquals(SpeechUiState.Idle, helper.uiState.value)
        assertEquals("", helper.partialText.value)
    }

    @Test
    fun cancelDropsLateModelFailureInsteadOfPublishingError() = runTest {
        val dependencies = FakeDependencies()
        val helper = VoiceMemoHelper(dependencies, backgroundScope)
        helper.startListening()
        runCurrent()
        helper.cancel()
        dependencies.prepared.complete(Result.failure(IllegalStateException("late load failure")))
        runCurrent()

        assertEquals(SpeechUiState.Idle, helper.uiState.value)
        assertEquals(0, dependencies.microphoneStarts)
        helper.destroy()
    }

    @Test
    fun startsDuringListeningAndProcessingDoNotOpenAnotherMicrophone() = runTest {
        val dependencies = FakeDependencies(engineReady = true)
        val helper = VoiceMemoHelper(dependencies, backgroundScope)
        helper.startListening()
        runCurrent()
        assertEquals(SpeechUiState.Listening, helper.uiState.value)
        helper.startListening()
        helper.stopListening()
        assertEquals(SpeechUiState.Processing, helper.uiState.value)
        // Do not run the stop coroutine yet: decoding is still in progress.
        helper.startListening()
        assertEquals(1, dependencies.microphoneStarts)
        helper.cancel()
        runCurrent()

        assertTrue(dependencies.recorder.aborted)
        assertEquals(SpeechUiState.Idle, helper.uiState.value)
        helper.destroy()
    }

    @Test
    fun destroyAbortsCaptureAndIgnoresItsQueuedCallbacks() = runTest {
        val dependencies = FakeDependencies(engineReady = true)
        val helper = VoiceMemoHelper(dependencies, backgroundScope)
        helper.startListening()
        runCurrent()
        assertTrue(dependencies.recorder.isCapturing)
        dependencies.levelCallback(9f)
        dependencies.maxDurationCallback()
        helper.destroy()
        dependencies.levelCallback(11f)
        helper.startListening()
        runCurrent()

        assertTrue(dependencies.recorder.aborted)
        assertFalse(dependencies.recorder.isCapturing)
        assertEquals(1, dependencies.microphoneStarts)
        assertEquals(0f, helper.rmsDb.value)
        assertEquals(SpeechUiState.Idle, helper.uiState.value)
    }

    @Test
    fun backgroundKeepsCompletedRecordingUntilConfirmation(): Unit = kotlinx.coroutines.runBlocking {
        val dependencies = FakeDependencies(engineReady = true)
        val scope = kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.SupervisorJob() + kotlinx.coroutines.Dispatchers.Unconfined)
        val helper = VoiceMemoHelper(dependencies, scope)
        try {
            helper.startListening()
            dependencies.recorder.offer(FloatArray(24_000))
            helper.stopListening()
            kotlinx.coroutines.withTimeout(5_000) {
                helper.uiState.first { it is SpeechUiState.Success }
            }
            helper.onBackground()
            assertTrue(helper.uiState.value is SpeechUiState.Success)
            assertEquals("retained.wav", helper.saveLastRecording())
            assertEquals(24_000, dependencies.savedSamples)
        } finally {
            helper.destroy()
        }
    }

    private class FakeDependencies(private val engineReady: Boolean = false) : VoiceMemoDependencies {
        val prepared = CompletableDeferred<Result<Unit>>()
        var microphoneStarts = 0
        var prepareCalls = 0
        var savedSamples = 0
        override fun saveRecording(samples: FloatArray): String { savedSamples = samples.size; return "retained.wav" }
        lateinit var levelCallback: (Float) -> Unit
        lateinit var maxDurationCallback: () -> Unit
        val recorder = FakeCapture { microphoneStarts++ }
        override fun isModelReady() = true
        override fun isEngineReady() = engineReady
        override suspend fun prepareEngine(): Result<Unit> {
            prepareCalls++
            // Simulate native initialization: cancellation cannot interrupt the actual work.
            return withContext(NonCancellable) { prepared.await() }
        }
        override suspend fun preload() = Unit
        override fun createCapture(onLevel: (Float) -> Unit, onMaxDuration: () -> Unit): VoiceMemoCapture {
            levelCallback = onLevel
            maxDurationCallback = onMaxDuration
            return recorder
        }
        override fun recognize(samples: FloatArray) = "recognized"
        override fun log(message: String) = Unit
    }

    private class FakeCapture(private val onStart: () -> Unit) : VoiceMemoCapture {
        private val queue = LinkedBlockingQueue<FloatArray>()
        fun offer(samples: FloatArray) { queue.offer(samples) }
        @Volatile override var isCapturing = false
        @Volatile var aborted = false
        override fun start(): Boolean {
            onStart()
            isCapturing = true
            return true
        }
        override fun poll(timeoutMs: Long): FloatArray? = try {
            queue.poll(timeoutMs, TimeUnit.MILLISECONDS)
        } catch (_: InterruptedException) {
            null
        }
        override fun hasPending() = !queue.isEmpty()
        override fun stopCapture() { isCapturing = false }
        override fun abort() {
            aborted = true
            isCapturing = false
        }
    }
}
