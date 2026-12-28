package cn.cyber_nest.pica.core.player

internal object PlaybackIntent {
    fun requested(active: Boolean, userPaused: Boolean, playWhenReady: Boolean, transitionPending: Boolean): Boolean =
        active && !userPaused && (playWhenReady || transitionPending)
}
