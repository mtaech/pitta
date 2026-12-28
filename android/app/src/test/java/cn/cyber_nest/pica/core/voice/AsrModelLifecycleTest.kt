package cn.cyber_nest.pica.core.voice

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.Collections
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/** JVM seam for the same lifecycle gate used by refresh, verification, download and deletion. */
class AsrModelLifecycleTest {
    @Test
    fun initialStateIsCheckingAndRefreshReservesFileWork(): Unit = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        val lifecycle = AsrModelLifecycle(scope)
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        try {
            assertEquals(AsrModelState.Checking, lifecycle.state.value)
            assertTrue(lifecycle.start {
                entered.countDown()
                check(release.await(5, TimeUnit.SECONDS))
                AsrModelState.Ready
            })
            assertTrue(entered.await(5, TimeUnit.SECONDS))
            assertFalse(lifecycle.start { error("Duplicate initial download") })
            assertEquals(AsrModelState.Checking, lifecycle.state.value)
            release.countDown()
            withTimeout(5_000) { lifecycle.state.first { it == AsrModelState.Ready } }
        } finally {
            release.countDown()
            scope.cancel()
        }
    }

    @Test
    fun cancellationDoesNotReleaseReservationUntilBlockingFileWorkStops(): Unit = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        val lifecycle = AsrModelLifecycle(scope)
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        try {
            assertTrue(lifecycle.start { publish ->
                publish(AsrModelState.Downloading(0, 100))
                entered.countDown()
                check(release.await(5, TimeUnit.SECONDS))
                AsrModelState.Ready
            })
            assertTrue(entered.await(5, TimeUnit.SECONDS))
            lifecycle.cancel()
            assertEquals(AsrModelState.Checking, lifecycle.state.value)
            assertFalse(lifecycle.start { error("Concurrent file operation") })
            release.countDown()
            withTimeout(5_000) { lifecycle.state.first { it == AsrModelState.Missing } }
            assertTrue(lifecycle.start { AsrModelState.Ready })
            withTimeout(5_000) { lifecycle.state.first { it == AsrModelState.Ready } }
        } finally {
            release.countDown()
            scope.cancel()
        }
    }

    @Test
    fun replacementDeleteWaitsForOldFileWorkAndSuppressesStaleState(): Unit = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        val lifecycle = AsrModelLifecycle(scope)
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val order = Collections.synchronizedList(mutableListOf<String>())
        try {
            lifecycle.start { publish ->
                order.add("download")
                entered.countDown()
                check(release.await(5, TimeUnit.SECONDS))
                order.add("stopped")
                publish(AsrModelState.Ready)
                AsrModelState.Ready
            }
            assertTrue(entered.await(5, TimeUnit.SECONDS))
            assertTrue(lifecycle.start(replace = true) {
                order.add("delete")
                AsrModelState.Missing
            })
            assertEquals(listOf("download"), order.toList())
            assertFalse(lifecycle.start { error("Download started during deletion") })
            release.countDown()
            withTimeout(5_000) { lifecycle.state.first { it == AsrModelState.Missing } }
            assertEquals(listOf("download", "stopped", "delete"), order.toList())
        } finally {
            release.countDown()
            scope.cancel()
        }
    }

    @Test
    fun replacingACancelledWaiterStillWaitsForOriginalFileWork(): Unit = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        val lifecycle = AsrModelLifecycle(scope)
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val order = Collections.synchronizedList(mutableListOf<String>())
        try {
            lifecycle.start {
                entered.countDown()
                check(release.await(5, TimeUnit.SECONDS))
                order.add("stopped")
                AsrModelState.Ready
            }
            assertTrue(entered.await(5, TimeUnit.SECONDS))
            lifecycle.start(replace = true) {
                error("Superseded deletion must not run")
            }
            lifecycle.start(replace = true) {
                order.add("delete")
                AsrModelState.Missing
            }
            assertTrue(order.isEmpty())
            release.countDown()
            withTimeout(5_000) { lifecycle.state.first { it == AsrModelState.Missing } }
            assertEquals(listOf("stopped", "delete"), order.toList())
        } finally {
            release.countDown()
            scope.cancel()
        }
    }

    @Test
    fun cancellingQueuedDeleteDoesNotReleaseItsPredecessorsReservation(): Unit = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        val lifecycle = AsrModelLifecycle(scope)
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        try {
            lifecycle.start {
                entered.countDown()
                check(release.await(5, TimeUnit.SECONDS))
                AsrModelState.Ready
            }
            assertTrue(entered.await(5, TimeUnit.SECONDS))
            lifecycle.start(replace = true) { error("Cancelled delete must not run") }
            lifecycle.cancel()
            assertEquals(AsrModelState.Checking, lifecycle.state.value)
            assertFalse(lifecycle.start { error("Old file operation has not stopped") })
            release.countDown()
            withTimeout(5_000) { lifecycle.state.first { it == AsrModelState.Missing } }
            assertTrue(lifecycle.start { AsrModelState.Ready })
            withTimeout(5_000) { lifecycle.state.first { it == AsrModelState.Ready } }
        } finally {
            release.countDown()
            scope.cancel()
        }
    }

    @Test
    fun fileFailureIsNotPublishedAsReady(): Unit = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        val lifecycle = AsrModelLifecycle(scope)
        try {
            lifecycle.start { throw java.io.IOException("install failed") }
            val failed = withTimeout(5_000) { lifecycle.state.first { it is AsrModelState.Failed } }
            assertTrue((failed as AsrModelState.Failed).message.contains("install failed"))
        } finally {
            scope.cancel()
        }
    }
}
