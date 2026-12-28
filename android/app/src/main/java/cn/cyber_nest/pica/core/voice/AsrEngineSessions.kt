package cn.cyber_nest.pica.core.voice

import java.util.concurrent.atomic.AtomicBoolean

internal class AsrEngineSessions(private val scheduleCleanup: () -> Unit) {
    private val monitor = Any()
    private var owners = 0

    fun acquire(): () -> Unit {
        synchronized(monitor) { owners++ }
        val closed = AtomicBoolean(false)
        return {
            if (closed.compareAndSet(false, true)) {
                synchronized(monitor) { owners-- }
                scheduleCleanup()
            }
        }
    }

    fun releaseIfIdle(release: () -> Unit) = synchronized(monitor) {
        if (owners == 0) release()
    }
}
