package cn.cyber_nest.pica.core.birdcall

import cn.cyber_nest.pica.BuildConfig

/**
 * 鸟种中文名的语音素材（「郑四」TTS）。
 *
 * 放在对象存储的 `tts/郑四/` 下，文件名 = 学名（空格换下划线）+ `.mp3`，
 * 通过构建配置 `MEDIA_OSS_BASE_URL` 注入域名；未配置时返回空串并直接跳过。
 *
 * 现在是播放列表报名的**回退源**：站点 TTS（PlumeNameVoice，念后端骨干名录的大陆主名）
 * 优先，本地种没映射到后端、或服务端没配/不可用时才轮到这里。
 *
 * 桶未开启 ListObjects 时无法列目录，运行时按学名拼 URL，404 则跳过并直接播叫声。
 */
object BirdNameVoice {

    /** 本地缓存文件名前缀；和鸟鸣录音共用 bird_calls/ 目录 */
    const val CACHE_PREFIX = "tts__"

    fun urlOf(scientificName: String, baseOverride: String = BuildConfig.MEDIA_OSS_BASE_URL): String {
        val clean = baseOverride.trim().trimEnd('/')
        if (clean.isEmpty()) return ""
        return clean + "/tts/%E9%83%91%E5%9B%9B/" + BirdCallLibrary.speciesKeyOf(scientificName) + ".mp3"
    }

    fun cacheNameOf(scientificName: String): String =
        CACHE_PREFIX + BirdCallLibrary.speciesKeyOf(scientificName) + ".mp3"
}
