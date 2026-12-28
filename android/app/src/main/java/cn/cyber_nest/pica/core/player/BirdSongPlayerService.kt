package cn.cyber_nest.pica.core.player

import androidx.media3.session.MediaSession
import androidx.media3.session.MediaSessionService
import org.koin.core.component.KoinComponent
import org.koin.core.component.inject

/**
 * 后台播放的前台服务。
 *
 * 播放器本身是全 App 单例（[BirdSongPlayer]），这里只把它的 MediaSession 交给 Media3，
 * 通知栏、锁屏控制、耳机键、音频焦点都由 Media3 自己带。
 */
@androidx.annotation.OptIn(markerClass = [androidx.media3.common.util.UnstableApi::class])
class BirdSongPlayerService : MediaSessionService(), KoinComponent {

    private val player: BirdSongPlayer by inject()

    override fun onCreate() {
        super.onCreate()
        // 默认那套的通知通道名是框架给的"播放"、小图标是框架的音符，
        // 见 BirdSongNotificationProvider 的注释
        setMediaNotificationProvider(BirdSongNotificationProvider(this))
    }

    override fun onGetSession(controllerInfo: MediaSession.ControllerInfo): MediaSession? =
        player.mediaSessionOrNull()

    override fun onDestroy() {
        player.onServiceStopped()
        super.onDestroy()
    }
}
