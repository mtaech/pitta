package cn.cyber_nest.pica.core.voice

import org.junit.Assert.assertEquals
import org.junit.Test

class AsrEngineSessionsTest {
    @Test fun oldCleanupCannotReleaseNewSession() {
        var cleanups = 0
        var releases = 0
        val sessions = AsrEngineSessions { cleanups++ }
        val closeOld = sessions.acquire()
        closeOld()
        val closeNew = sessions.acquire()
        sessions.releaseIfIdle { releases++ }
        assertEquals(0, releases)
        closeNew()
        sessions.releaseIfIdle { releases++ }
        assertEquals(1, releases)
        assertEquals(2, cleanups)
    }

    @Test fun closingLeaseTwiceDoesNotCorruptOwnerCount() {
        var cleanups = 0
        var releases = 0
        val sessions = AsrEngineSessions { cleanups++ }
        val close = sessions.acquire()
        close()
        close()
        sessions.releaseIfIdle { releases++ }
        assertEquals(1, releases)
        assertEquals(1, cleanups)
    }

    @Test fun canceledDialogCannotReleaseEngineUntilItsNativeWorkActuallyFinishes() {
        var releases = 0
        val sessions = AsrEngineSessions {}
        val closeDialog = sessions.acquire()
        val closeNativeWork = sessions.acquire()
        closeDialog()
        sessions.releaseIfIdle { releases++ }
        assertEquals(0, releases)
        closeNativeWork()
        sessions.releaseIfIdle { releases++ }
        assertEquals(1, releases)
    }

    @Test fun engineStaysAliveUntilEverySessionCloses() {
        var releases = 0
        val sessions = AsrEngineSessions {}
        val first = sessions.acquire()
        val second = sessions.acquire()
        first()
        sessions.releaseIfIdle { releases++ }
        assertEquals(0, releases)
        second()
        sessions.releaseIfIdle { releases++ }
        assertEquals(1, releases)
    }
}
