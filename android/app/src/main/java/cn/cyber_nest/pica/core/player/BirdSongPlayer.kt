package cn.cyber_nest.pica.core.player

import android.app.PendingIntent
import android.content.ComponentName
import android.content.Context
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.ForwardingPlayer
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.core.content.ContextCompat
import androidx.media3.datasource.DefaultHttpDataSource
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.session.MediaController
import androidx.media3.session.MediaSession
import androidx.media3.session.SessionToken
import cn.cyber_nest.pica.core.birdcall.BirdCallCache
import cn.cyber_nest.pica.core.birdcall.BirdCallLibrary
import cn.cyber_nest.pica.core.birdcall.BirdNameVoice
import cn.cyber_nest.pica.core.plume.NameClip
import cn.cyber_nest.pica.core.plume.PlumeAuth
import cn.cyber_nest.pica.core.plume.PlumeNameVoice
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlin.random.Random

/** 当前这一段是什么 */
enum class BirdSongPhase { IDLE, INTRO, CALL }

data class BirdSongUiState(
    val entries: List<BirdSongEntry> = emptyList(),
    val current: BirdSongEntry? = null,
    /** 1-based 游标；列表为空时是 0 */
    val cursor: Int = 0,
    val phase: BirdSongPhase = BirdSongPhase.IDLE,
    val isPlaying: Boolean = false,
    val playbackRequested: Boolean = false,
    val buffering: Boolean = false,
    val progress: Float = 0f,
    val shuffle: Boolean = false,
    /** 详情页临时单曲正在播的那一段 URL */
    val previewUrl: String? = null,
    val message: String? = null,
)

/**
 * 听鸟鸣的播放器。
 *
 * 一条"鸟种"分两段播：先放 [BirdNameVoice] 里的中文名（郑四 TTS），
 * 留 300ms 静音，再放一段叫声，再留 800ms 进下一条。
 *
 * 媒体项一次只装一段（名字或叫声），队列由这里的状态机自己走 ——
 * 这样"跳过报名""随机挑段""缺名字音频直接播叫声"都好表达，
 * 也让 MediaSession 的通知里始终写着当前鸟种名。
 *
 * 全 App 单例（Koin single），生命周期跟随进程：退出即清空（见共识清单）。
 */
@androidx.annotation.OptIn(markerClass = [androidx.media3.common.util.UnstableApi::class])
class BirdSongPlayer(
    private val context: Context,
    /** 站点鸟名播报（服务端 TTS）；报名链路见 [startIntro]，拿不到时回退郑四静态桶 */
    private val nameVoice: PlumeNameVoice,
) {

    private companion object {
        const val INTRO_GAP_MS = 300L
        const val CALL_GAP_MS = 800L
        const val MAX_CONSECUTIVE_FAILURES = 3
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val transition = PlaybackTransition(scope)
    private val random = Random(System.currentTimeMillis())

    private val entries = mutableListOf<BirdSongEntry>()
    /** speciesId 的播放顺序：顺序模式 = 加入顺序，随机模式 = 本轮洗牌顺序 */
    private val order = mutableListOf<Int>()
    private val history = ArrayDeque<Int>()

    private var currentId: Int? = null
    private var phase = BirdSongPhase.IDLE
    private var shuffle = false

    private var exo: ExoPlayer? = null
    private var mediaSession: MediaSession? = null
    /** 与自家 MediaSessionService 的连接；见 [ensureServiceConnection] */
    private var controllerFuture: Any? = null
    private var mediaController: MediaController? = null

    private var onItemFinished: (() -> Unit)? = null
    private var pendingStep: (() -> Unit)? = null
    private var userPaused = false
    private var consecutiveFailures = 0
    private var previewUrl: String? = null
    private var previewEntry: BirdSongEntry? = null

    private val _state = MutableStateFlow(BirdSongUiState())
    val state: StateFlow<BirdSongUiState> = _state.asStateFlow()

    private val playerListener = object : Player.Listener {
        override fun onPlaybackStateChanged(playbackState: Int) {
            when (playbackState) {
                Player.STATE_ENDED -> {
                    val finished = onItemFinished
                    onItemFinished = null
                    finished?.invoke()
                }

                Player.STATE_READY -> {
                    consecutiveFailures = 0
                    publish()
                }

                else -> publish()
            }
        }

        override fun onIsPlayingChanged(isPlaying: Boolean) = publish()

        override fun onPlayerError(error: PlaybackException) = handleFailure()
    }

    init {
        // 进度条与播放态：只在有媒体项时更新
        scope.launch {
            while (true) {
                delay(400)
                val player = exo ?: continue
                if (phase == BirdSongPhase.IDLE) continue
                val duration = player.duration
                val progress = if (duration > 0) {
                    (player.currentPosition.toFloat() / duration).coerceIn(0f, 1f)
                } else {
                    0f
                }
                _state.value = _state.value.copy(
                    progress = progress,
                    isPlaying = player.isPlaying,
                    playbackRequested = playbackRequested(),
                    buffering = player.playbackState == Player.STATE_BUFFERING
                )
            }
        }
    }

    // ───────────────────────── 播放列表 ─────────────────────────

    fun add(newEntries: List<BirdSongEntry>): AddOutcome {
        val outcome = BirdSongPlaylist.planAdd(entries, newEntries)
        if (outcome.added.isEmpty()) return outcome
        entries.addAll(outcome.added)
        rebuildOrder()
        publish()
        // 名字音频预取（串行后台）：等用户真开播时多半已经在本地缓存里了
        outcome.added.forEach { nameVoice.prefetch(it.speciesId) }
        return outcome
    }

    fun remove(speciesId: Int) {
        val index = entries.indexOfFirst { it.speciesId == speciesId }
        if (index < 0) return
        if (currentId == speciesId) {
            stopCurrentItem()
            currentId = null
        }
        entries.removeAt(index)
        order.remove(speciesId)
        history.remove(speciesId)
        publish()
    }

    fun clear() {
        stopCurrentItem()
        entries.clear()
        order.clear()
        history.clear()
        currentId = null
        publish()
    }

    fun setShuffle(on: Boolean) {
        if (shuffle == on) return
        shuffle = on
        rebuildOrder()
        publish()
    }

    fun toggleShuffle() = setShuffle(!shuffle)

    /** 列表按 speciesId 去重，所以"从这条开始播"直接按 id 定位 */
    fun playFrom(speciesId: Int) {
        if (entries.none { it.speciesId == speciesId }) return
        currentId = speciesId
        if (shuffle) history.addLast(speciesId)
        startCurrent()
    }

    fun next() {
        val id = nextId() ?: return
        currentId = id
        if (shuffle) history.addLast(id)
        startCurrent()
    }

    fun previous() {
        val id = previousId() ?: return
        currentId = id
        startCurrent()
    }

    fun toggle() {
        if (entries.isEmpty()) return
        val player = exo
        if (player == null || phase == BirdSongPhase.IDLE) {
            val id = currentId ?: order.firstOrNull() ?: entries.first().speciesId
            currentId = id
            startCurrent()
            return
        }
        if (!userPaused && (player.playWhenReady || transition.isPending || pendingStep != null)) {
            pausePlayback()
        } else {
            resumePlayback()
        }
    }

    /** 报名阶段直接切叫声 */
    fun skipIntro() {
        if (phase != BirdSongPhase.INTRO) return
        val entry = currentEntry() ?: return
        pendingStep = null
        userPaused = false
        startSegment(entry)
    }

    /** 详情页单段试听：临时单曲，播完停住，不写进播放列表、也不自动恢复列表 */
    fun preview(entry: BirdSongEntry, call: BirdCallLibrary.BirdCall) {
        ensurePlayer()
        onItemFinished = null
        pendingStep = null
        previewEntry = entry
        previewUrl = call.url
        playItem(
            url = call.url,
            cacheName = call.speciesKey + "__" + call.fileName,
            entry = entry,
            phase = BirdSongPhase.CALL,
        ) { finishPreview() }
        publish()
    }

    /**
     * 按 URL 试听（plume_wire 的 xeno-canto 同源代理录音，见 speciesDetail.sounds）。
     *
     * 与 [preview] 相同的「临时单曲」语义：播完停住，不写进播放列表、也不恢复列表播放；
     * 切到另一条时直接顶掉当前段。[url] 必须是已补全的绝对地址
     * （相对路径先过 PlumeApiClient.resolveUrl）；[cacheName] 只当缓存文件名用，
     * 路径分隔符等非法字符会被消毒，避免写到缓存目录之外。
     */
    fun previewUrl(entry: BirdSongEntry, url: String, cacheName: String) {
        ensurePlayer()
        onItemFinished = null
        pendingStep = null
        previewEntry = entry
        previewUrl = url
        playItem(
            url = url,
            cacheName = safeCacheName(cacheName),
            entry = entry,
            phase = BirdSongPhase.CALL,
        ) { finishPreview() }
        publish()
    }

    fun consumeMessage() {
        _state.value = _state.value.copy(message = null)
    }

    /** 供 MediaSessionService 取会话 */
    fun mediaSessionOrNull(): MediaSession? {
        ensurePlayer()
        return mediaSession
    }

    /** 服务被系统回收时回调，下次播放重新建连接 */
    fun onServiceStopped() {
        controllerFuture = null
        mediaController = null
    }

    // ───────────────────────── 内部 ─────────────────────────

    private fun currentEntry(): BirdSongEntry? =
        currentId?.let { id -> entries.firstOrNull { it.speciesId == id } }

    /** 缓存文件名消毒：只留字母数字与 ._-，避免路径穿越；过长时截断。 */
    private fun safeCacheName(raw: String): String {
        val cleaned = raw.replace(Regex("[^A-Za-z0-9._-]"), "_").trim('.', '_')
        val name = cleaned.ifEmpty { "preview" }
        return if (name.length <= 96) name else name.take(96)
    }

    private fun nextId(): Int? {
        if (entries.isEmpty()) return null
        if (order.isEmpty()) rebuildOrder()
        val current = currentId
        val index = if (current == null) -1 else order.indexOf(current)
        val nextIndex = index + 1
        if (nextIndex in order.indices) return order[nextIndex]
        // 一轮播完：随机重洗一轮，顺序回到开头 —— 都是列表循环
        if (shuffle) {
            order.clear()
            order.addAll(
                BirdSongPlaylist.shuffledOrder(entries.size, random).map { entries[it].speciesId }
            )
            history.clear()
        }
        return order.firstOrNull()
    }

    private fun previousId(): Int? {
        if (entries.isEmpty()) return null
        if (shuffle && history.size > 1) {
            history.removeLast()
            return history.last()
        }
        if (order.isEmpty()) rebuildOrder()
        val current = currentId ?: return order.firstOrNull()
        val index = order.indexOf(current)
        if (index < 0) return order.firstOrNull()
        return order[if (index > 0) index - 1 else order.lastIndex]
    }

    private fun rebuildOrder() {
        val ids = entries.map { it.speciesId }
        if (!shuffle) {
            order.clear()
            order.addAll(ids)
            return
        }
        val playing = currentId?.takeIf { it in ids }
        val played = if (playing == null) emptyList() else order.takeWhile { it != playing } + playing
        val playedSet = played.toSet()
        val rest = ids.filter { it !in playedSet }
        val shuffled = BirdSongPlaylist.shuffledOrder(rest.size, random).map { rest[it] }
        order.clear()
        order.addAll(played)
        order.addAll(shuffled)
    }

    private fun startCurrent() {
        val entry = currentEntry() ?: return
        previewEntry = null
        previewUrl = null
        startIntro(entry)
    }

    /**
     * 报名一段中文名。名字音频的来源按优先级：
     * 1. 站点 TTS（[PlumeNameVoice]）：本地已缓存直接播；否则现场向服务端要（冷缓存首次
     *    合成要等几秒）；
     * 2. 拿不到（种没映射到后端、服务端没配/不可用）回退 [BirdNameVoice] 的郑四静态桶，
     *    那个 URL 是按学名猜的，404 由 [handleFailure] 兜底成直接叫声。
     */
    private fun startIntro(entry: BirdSongEntry) {
        val onFinished = { afterGap(INTRO_GAP_MS) { startSegment(entry) } }
        scope.launch {
            val stillCurrent = { currentEntry()?.speciesId == entry.speciesId && previewEntry == null }

            val cached = runCatching { nameVoice.cachedClip(entry.speciesId) }.getOrNull()
            if (cached != null) {
                if (!stillCurrent()) return@launch
                playItem(cached.url, cached.cacheName, entry, BirdSongPhase.INTRO, onFinished)
                return@launch
            }

            // 现场问服务端要并落缓存；不成就回退郑四静态桶
            val resolved = runCatching { nameVoice.resolve(entry.speciesId) }.getOrNull()
            if (!stillCurrent()) return@launch
            val clip = resolved
                ?: NameClip(BirdNameVoice.urlOf(entry.scientificName), BirdNameVoice.cacheNameOf(entry.scientificName))
            playItem(clip.url, clip.cacheName, entry, BirdSongPhase.INTRO, onFinished)
        }
    }

    private fun startSegment(entry: BirdSongEntry) {
        val segment = BirdSongPlaylist.pickSegment(entry, metered = isMetered(), random = random)
        if (segment == null) {
            emitMessage("「" + entry.chineseName + "」素材较大，连接 Wi-Fi 后可听")
            advanceAuto()
            return
        }
        previewEntry = null
        previewUrl = null
        playItem(
            url = segment.url,
            cacheName = segment.speciesKey + "__" + segment.fileName,
            entry = entry,
            phase = BirdSongPhase.CALL,
        ) { afterGap(CALL_GAP_MS) { advanceAuto() } }
    }

    private fun advanceAuto() {
        if (previewEntry != null) return
        next()
    }

    private fun afterGap(millis: Long, step: () -> Unit) {
        transition.schedule(millis) {
            if (userPaused) pendingStep = step else step()
        }
    }

    private fun playItem(
        url: String,
        cacheName: String,
        entry: BirdSongEntry,
        phase: BirdSongPhase,
        onFinished: () -> Unit,
    ) {
        transition.cancel()
        pendingStep = null
        val player = ensurePlayer()
        this.phase = phase
        this.onItemFinished = onFinished
        this.userPaused = false
        ensureServiceConnection()
        player.setMediaItem(buildMediaItem(cachedOrUrl(url, cacheName), entry, phase))
        player.prepare()
        player.play()
        publish()
        // file:// 是本地缓存命中，没有"下载"一说
        if (!url.startsWith("file://")) {
            scope.launch(Dispatchers.IO) { BirdCallCache.cache(context, url, cacheName) }
        }
    }

    private fun finishPreview() {
        previewEntry = null
        previewUrl = null
        phase = BirdSongPhase.IDLE
        publish()
    }

    private fun stopCurrentItem() {
        transition.cancel()
        onItemFinished = null
        pendingStep = null
        userPaused = false
        previewEntry = null
        previewUrl = null
        runCatching { exo?.stop() }
        phase = BirdSongPhase.IDLE
    }

    private fun pausePlayback() {
        userPaused = true
        exo?.pause()
        publish()
    }

    private fun resumePlayback() {
        userPaused = false
        val step = pendingStep
        pendingStep = null
        if (step != null) step() else if (!transition.isPending) exo?.play()
        publish()
    }

    private fun handleFailure() {
        val entry = currentEntry()
        // 详情页临时单曲失败：收尾回到"待播放"，不动播放列表
        if (previewEntry != null) {
            emitMessage("这段录音播放失败，检查网络后重试")
            finishPreview()
            return
        }
        // 没有名字音频（404）不是错误：直接播叫声
        if (phase == BirdSongPhase.INTRO && entry != null) {
            startSegment(entry)
            return
        }
        consecutiveFailures++
        if (consecutiveFailures >= MAX_CONSECUTIVE_FAILURES) {
            consecutiveFailures = 0
            emitMessage("连续 " + MAX_CONSECUTIVE_FAILURES + " 条播放失败，已暂停（检查网络）")
            val id = nextId()
            currentId = id
            stopCurrentItem()
            publish()
            return
        }
        emitMessage("这条播放失败，已跳过")
        advanceAuto()
    }

    private fun emitMessage(text: String) {
        _state.value = _state.value.copy(message = text)
    }

    private fun playbackRequested(): Boolean = PlaybackIntent.requested(
        active = phase != BirdSongPhase.IDLE,
        userPaused = userPaused,
        playWhenReady = exo?.playWhenReady == true,
        transitionPending = transition.isPending || pendingStep != null,
    )

    private fun publish() {
        val entry = previewEntry ?: currentEntry()
        val listed = currentEntry()
        val cursor = when {
            entries.isEmpty() -> 0
            listed == null -> 1
            else -> order.indexOf(listed.speciesId) + 1
        }
        _state.value = _state.value.copy(
            entries = entries.toList(),
            current = entry,
            cursor = if (cursor <= 0) 1 else cursor,
            phase = phase,
            isPlaying = exo?.isPlaying == true,
            playbackRequested = playbackRequested(),
            buffering = exo?.playbackState == Player.STATE_BUFFERING,
            shuffle = shuffle,
            previewUrl = previewUrl,
        )
    }

    private fun buildMediaItem(source: String, entry: BirdSongEntry, phase: BirdSongPhase): MediaItem =
        MediaItem.Builder()
            .setUri(source)
            .setMediaId(entry.speciesId.toString() + ":" + phase.name)
            .setMediaMetadata(
                MediaMetadata.Builder()
                    .setTitle(entry.chineseName)
                    // 第二行给英文名：通知栏是瞄一眼的场景，拉丁名认不出来的人比认得出的人多。
                    // 拉丁名没有丢，画在封面上了（见 BirdSongArtwork）。
                    .setArtist(entry.englishName.ifBlank { entry.scientificName })
                    .setArtworkData(
                        BirdSongArtwork.bytes(entry),
                        MediaMetadata.PICTURE_TYPE_FRONT_COVER,
                    )
                    .setIsPlayable(true)
                    .build()
            )
            .build()

    /**
     * 交给 MediaSession 的那一份"播放器"。
     *
     * ExoPlayer 一次只装一段素材（名字或叫声），所以它自己永远报不出
     * `COMMAND_SEEK_TO_NEXT` —— 通知栏于是只剩一个"重播"和"暂停"，而我们明明有整条播放列表。
     * 这里把上一条/下一条**补进命令表**，并把实际动作接回列表状态机，
     * 锁屏、通知栏、耳机键的上一首/下一首就和 App 内的 mini player 行为一致了。
     */
    private inner class SessionBoundPlayer(player: Player) : ForwardingPlayer(player) {

        private val seekCommands = Player.Commands.Builder()
            .addAll(
                Player.COMMAND_SEEK_TO_NEXT,
                Player.COMMAND_SEEK_TO_NEXT_MEDIA_ITEM,
                Player.COMMAND_SEEK_TO_PREVIOUS,
                Player.COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM,
            )
            .build()

        override fun getAvailableCommands(): Player.Commands =
            super.getAvailableCommands().buildUpon().addAll(seekCommands).build()

        override fun hasNextMediaItem(): Boolean = entries.isNotEmpty()

        override fun hasPreviousMediaItem(): Boolean = entries.isNotEmpty()

        override fun pause() = pausePlayback()

        override fun play() = resumePlayback()

        override fun seekToNext() = next()

        override fun seekToNextMediaItem() = next()

        override fun seekToPrevious() = previous()

        override fun seekToPreviousMediaItem() = previous()
    }

    private fun cachedOrUrl(url: String, cacheName: String): String {
        val source = BirdCallCache.playableSource(context, url, cacheName)
        return if (source.startsWith("/")) "file://" + source else source
    }

    private fun ensurePlayer(): ExoPlayer {
        exo?.let { return it }
        // 音频直链有两类：OSS 公共桶，与需要鉴权的 /api/sounds 同源代理。后者在服务端
        // 配了 PLUME_API_TOKEN 时要带 token（统一走 PlumeAuth），默认数据源不带任何头，
        // 会 401 —— 所以这里显式换掉 HTTP 数据源工厂。
        val httpFactory = DefaultHttpDataSource.Factory()
            .setDefaultRequestProperties(PlumeAuth.httpHeaders())
        val player = ExoPlayer.Builder(context)
            .setMediaSourceFactory(DefaultMediaSourceFactory(httpFactory))
            .build()
            .apply {
                setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(C.USAGE_MEDIA)
                        .setContentType(C.AUDIO_CONTENT_TYPE_SPEECH)
                        .build(),
                    true
                )
                setHandleAudioBecomingNoisy(true)
                addListener(playerListener)
            }
        exo = player
        val builder = MediaSession.Builder(context, SessionBoundPlayer(player))
        val launch = context.packageManager.getLaunchIntentForPackage(context.packageName)
        if (launch != null) {
            builder.setSessionActivity(
                PendingIntent.getActivity(
                    context,
                    0,
                    launch,
                    PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
                )
            )
        }
        mediaSession = builder.build()
        return player
    }

    /**
     * 连一个 MediaController 到自家服务。
     *
     * MediaSessionService 只有在 onGetSession 被调用过之后才知道有 session，
     * 也才会在开播时把自己提到前台。不连的话根本没人告诉它，
     * 前台服务契约没人履行 —— 系统 5 秒后按 ForegroundServiceDidNotStartInTime
     * 直接把进程杀掉（真机上实测过）。
     */
    private fun ensureServiceConnection() {
        if (controllerFuture != null) return
        val token = SessionToken(context, ComponentName(context, BirdSongPlayerService::class.java))
        val future = MediaController.Builder(context, token).buildAsync()
        controllerFuture = future
        future.addListener(
            { mediaController = runCatching { future.get() }.getOrNull() },
            ContextCompat.getMainExecutor(context)
        )
    }

    /** 计费网络（蜂窝）下不拉大体积素材 */
    private fun isMetered(): Boolean {
        val manager = context.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
            ?: return false
        val capabilities = manager.activeNetwork?.let { manager.getNetworkCapabilities(it) } ?: return false
        return !capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
    }
}
