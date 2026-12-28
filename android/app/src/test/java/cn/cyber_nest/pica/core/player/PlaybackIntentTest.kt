package cn.cyber_nest.pica.core.player

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class PlaybackIntentTest {
    @Test fun gapAndBufferingShowPauseWhilePlaybackIsRequested() {
        assertTrue(PlaybackIntent.requested(true, false, false, true))
        assertTrue(PlaybackIntent.requested(true, false, true, false))
    }
    @Test fun pausedGapRemainsPausedUntilExplicitResume() {
        assertFalse(PlaybackIntent.requested(true, true, true, true))
        assertTrue(PlaybackIntent.requested(true, false, false, true))
    }
    @Test fun clearedOrFinishedPlaybackShowsPlay() {
        assertFalse(PlaybackIntent.requested(false, false, true, false))
        assertFalse(PlaybackIntent.requested(true, false, false, false))
    }
}
