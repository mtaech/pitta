package cn.cyber_nest.pica.core.location

internal object LocationFixPolicy {
    const val MAX_AGE_MS = 2 * 60 * 1000L

    fun isFresh(fixElapsedRealtimeMillis: Long?, nowElapsedMillis: Long): Boolean {
        if (fixElapsedRealtimeMillis == null || fixElapsedRealtimeMillis < 0L) return false
        val age = nowElapsedMillis - fixElapsedRealtimeMillis
        return age in 0..MAX_AGE_MS
    }

    fun choose(fresh: PicaLocation?, cached: PicaLocation?, nowElapsedMillis: Long): PicaLocation? {
        val recentFresh = fresh?.takeIf { isFresh(it.fixElapsedRealtimeMillis, nowElapsedMillis) }
        val recentCached = cached?.takeIf { isFresh(it.fixElapsedRealtimeMillis, nowElapsedMillis) }
        if (recentFresh == null) return recentCached
        if (recentCached == null) return recentFresh
        return if (recentCached.accuracy > 0f &&
            recentFresh.accuracy > recentCached.accuracy * 3f && recentFresh.accuracy > 150f
        ) recentCached else recentFresh
    }
}
