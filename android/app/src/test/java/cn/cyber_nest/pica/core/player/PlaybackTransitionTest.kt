package cn.cyber_nest.pica.core.player

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class PlaybackTransitionTest {
    @Test fun clearingDuringIntroGapDoesNotStartOldBirdCall() = runTest {
        val transition = PlaybackTransition(backgroundScope)
        var starts = 0
        transition.schedule(300) { starts++ }
        runCurrent()
        advanceTimeBy(100)
        transition.cancel()
        advanceTimeBy(300)
        runCurrent()
        assertEquals(0, starts)
        assertFalse(transition.isPending)
    }

    @Test fun switchingTracksReplacesPreviousGap() = runTest {
        val transition = PlaybackTransition(backgroundScope)
        val played = mutableListOf<String>()
        transition.schedule(800) { played += "old" }
        runCurrent()
        advanceTimeBy(100)
        transition.schedule(300) { played += "new" }
        runCurrent()
        advanceTimeBy(1000)
        runCurrent()
        assertEquals(listOf("new"), played)
    }
}
