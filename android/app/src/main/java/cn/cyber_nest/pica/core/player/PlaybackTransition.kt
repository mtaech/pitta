package cn.cyber_nest.pica.core.player

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

internal class PlaybackTransition(private val scope: CoroutineScope) {
    private var job: Job? = null
    private var generation = 0L
    val isPending: Boolean get() = job?.isActive == true

    fun schedule(millis: Long, step: () -> Unit) {
        cancel()
        val scheduledGeneration = generation
        job = scope.launch {
            delay(millis)
            if (scheduledGeneration != generation) return@launch
            job = null
            step()
        }
    }

    fun cancel() {
        generation++
        job?.cancel()
        job = null
    }
}
