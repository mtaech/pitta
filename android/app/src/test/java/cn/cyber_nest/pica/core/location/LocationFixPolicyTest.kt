package cn.cyber_nest.pica.core.location

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class LocationFixPolicyTest {
    private fun fix(time: Long, accuracy: Float) = PicaLocation(30.0, 114.0, accuracy = accuracy, fixElapsedRealtimeMillis = time)

    @Test fun oldAccurateCacheCannotOverrideRecentCoarseFix() {
        val fresh = fix(999_000L, 500f)
        assertEquals(fresh, LocationFixPolicy.choose(fresh, fix(1L, 5f), 1_000_000L))
    }

    @Test fun recentAccurateCacheCanStabilizePoorNewFix() {
        val cached = fix(990_000L, 10f)
        assertEquals(cached, LocationFixPolicy.choose(fix(999_000L, 500f), cached, 1_000_000L))
    }

    @Test fun unavailableFreshFixDoesNotReuseExpiredCache() {
        assertNull(LocationFixPolicy.choose(null, fix(1L, 5f), 1_000_000L))
        assertNull(LocationFixPolicy.choose(fix(1L, 5f), null, 1_000_000L))
    }

    @Test fun unknownFutureAndExpiredTimestampsAreRejected() {
        assertFalse(LocationFixPolicy.isFresh(null, 1000L))
        assertFalse(LocationFixPolicy.isFresh(1001L, 1000L))
        assertFalse(LocationFixPolicy.isFresh(0L, LocationFixPolicy.MAX_AGE_MS + 1))
        assertTrue(LocationFixPolicy.isFresh(0L, LocationFixPolicy.MAX_AGE_MS))
    }
}
