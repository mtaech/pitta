package cn.cyber_nest.pica.core.player

import android.content.Context
import androidx.media3.session.DefaultMediaNotificationProvider
import cn.cyber_nest.pica.R

/**
 * 听鸟鸣的通知栏提供者。
 *
 * Media3 默认那套的问题是：
 *   1. 通道名是框架给的"播放"（`DEFAULT_CHANNEL_NAME_RESOURCE_ID`），在系统设置里认不出来是谁；
 *   2. 小图标是框架的**音符**，和这个 App 一点关系都没有 —— 我们要的是那只鸟。
 *
 * 封面（artwork）不在这里配：它跟着媒体项走，见 [BirdSongArtwork] 与 `BirdSongPlayer`。
 */
@androidx.annotation.OptIn(markerClass = [androidx.media3.common.util.UnstableApi::class])
class BirdSongNotificationProvider(context: Context) : DefaultMediaNotificationProvider(
    context,
    { DEFAULT_NOTIFICATION_ID },
    CHANNEL_ID,
    R.string.notification_channel_birdsong,
) {

    init {
        setSmallIcon(R.drawable.ic_stat_birdsong)
    }

    companion object {
        /** 独立通道：通知栏里的一堆媒体会话按通道分组，混用会把别的播放器也搅进来 */
        const val CHANNEL_ID = "pica_birdsong_playback"
    }
}
