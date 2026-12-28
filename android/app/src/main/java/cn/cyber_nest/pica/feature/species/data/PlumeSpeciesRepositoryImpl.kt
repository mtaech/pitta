package cn.cyber_nest.pica.feature.species.data

import android.util.Log
import cn.cyber_nest.pica.core.database.dao.BirdSpeciesDao
import cn.cyber_nest.pica.core.database.dao.PlumeSpeciesDao
import cn.cyber_nest.pica.core.database.entity.PlumeSpeciesDetailEntity
import cn.cyber_nest.pica.core.database.entity.PlumeSpeciesEntity
import cn.cyber_nest.pica.core.plume.PlumeApiClient
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesChecklistName
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesDetail
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesEntry
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import java.io.IOException

private const val TAG = "PlumeSpeciesRepository"

/**
 * 目录 TTL：7 天。
 * 后端目录（种、分类、别名、档案、配图）基本是静态数据，只有 sighting_count / recent_count
 * 会随采集变化；图鉴不是鸟讯页，不值得每次冷启动都拉 16 页。7 天刷新一次足够。
 */
private const val CATALOG_TTL_MS = 7L * 24 * 60 * 60 * 1000

/**
 * 详情 TTL：24 小时。
 * 近 30 天鸟讯与录音是详情里唯一会变的部分；一天一次既保证「今天的鸟讯」大致新鲜，
 * 又让离线用户永远能看上次缓存下来的档案。
 */
private const val DETAIL_TTL_MS = 24L * 60 * 60 * 1000

/** 目录分页大小：后端 /api/species 的 limit 上限就是 100（1549 种 ≈ 16 页）。 */
private const val CATALOG_PAGE_LIMIT = 100

/** 分页护栏：即使 total 异常增大也不无限翻页。 */
private const val MAX_CATALOG_PAGES = 64

/**
 * 图鉴后端数据的默认实现。
 *
 * 缓存分层：
 * - **目录**（Room `plume_species_cache`）：同步后整体落库 1549 行，其中 localSpeciesId 是映射结果；
 *   列表页只读这一层，离线可用。
 * - **详情**（Room `plume_species_detail_cache`）：点开某个种才拉，整包 JSON 存 24 小时。
 *
 * 失败语义：网络错误全部转成 [Result.failure]，不抛给 ViewModel；同步失败**不动旧缓存**，
 * 只把 [CatalogSyncState.errorMessage] 写好——图鉴列表照常能看。
 */
class PlumeSpeciesRepositoryImpl internal constructor(
    private val localSpeciesDao: BirdSpeciesDao,
    private val plumeSpeciesDao: PlumeSpeciesDao,
    private val remote: PlumeSpeciesRemote,
    private val now: () -> Long = System::currentTimeMillis,
    private val log: (String, Throwable?) -> Unit = { message, error ->
        if (error != null) Log.w(TAG, message, error) else Log.w(TAG, message)
    },
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
) : PlumeSpeciesRepository {

    /** 生产环境用：把 Koin 里的 PlumeApiClient 包装成内部网络接口。 */
    constructor(
        localSpeciesDao: BirdSpeciesDao,
        plumeSpeciesDao: PlumeSpeciesDao,
        apiClient: PlumeApiClient,
    ) : this(
        localSpeciesDao = localSpeciesDao,
        plumeSpeciesDao = plumeSpeciesDao,
        remote = PlumeApiRemote(apiClient),
    )

    /** 同一时刻只允许一轮目录同步，避免「下拉刷新点两次」拉两遍 16 页。 */
    private val syncMutex = Mutex()

    private val _syncState = MutableStateFlow(CatalogSyncState())

    /**
     * cachedEntry 的同步快照：ViewModel 在点击列表项的瞬间同步取用，等不了 Flow 采集。
     * 由同步结果与 [observeLocalIndex] 的采集共同刷新。
     */
    @Volatile
    private var cachedIndex: Map<Int, PlumeSpeciesEntry> = emptyMap()

    override fun observeLocalIndex(): Flow<Map<Int, PlumeSpeciesEntry>> =
        plumeSpeciesDao.observeMappedCatalog().map { rows ->
            val index = decodeIndex(rows)
            cachedIndex = index
            index
        }

    override fun observeSyncState(): StateFlow<CatalogSyncState> = _syncState.asStateFlow()

    override fun cachedEntry(localSpeciesId: Int): PlumeSpeciesEntry? = cachedIndex[localSpeciesId]

    override suspend fun syncCatalog(force: Boolean): Result<CatalogSyncState> =
        withContext(ioDispatcher) {
            syncMutex.withLock {
                _syncState.update { it.copy(isSyncing = true, errorMessage = null) }
                try {
                    val cachedCount = plumeSpeciesDao.countCatalog()
                    val latestSyncedAt = plumeSpeciesDao.latestSyncedAt()
                    val cacheFresh = latestSyncedAt != null &&
                        now() - latestSyncedAt < CATALOG_TTL_MS
                    if (!force && cachedCount > 0 && cacheFresh) {
                        return@withLock Result.success(restoreStateFromCache(cachedCount, latestSyncedAt))
                    }

                    val entries = fetchAllCatalogPages()
                    val locals = localSpeciesDao.getAllSpecies().first().map {
                        PlumeSpeciesMatcher.LocalSpeciesRef(
                            id = it.id,
                            scientificName = it.scientificName,
                            chineseName = it.chineseName,
                        )
                    }
                    val mapping = PlumeSpeciesMatcher.buildIndex(locals, entries) { message ->
                        log(message, null)
                    }
                    val localIdByBackendId = HashMap<Long, Int>(mapping.size)
                    for ((localId, entry) in mapping) {
                        localIdByBackendId[entry.id] = localId
                    }
                    val syncedAt = now()
                    val entities = entries.map { entry ->
                        entry.toCacheEntity(localIdByBackendId[entry.id], syncedAt)
                    }
                    // 单事务整表替换：中途失败会整体回滚，旧目录不会丢
                    plumeSpeciesDao.replaceCatalog(entities)
                    cachedIndex = mapping

                    val state = CatalogSyncState(
                        isSyncing = false,
                        syncedAt = syncedAt,
                        backendSpeciesCount = entities.size,
                        mappedSpeciesCount = mapping.size,
                        errorMessage = null,
                    )
                    _syncState.value = state
                    Result.success(state)
                } catch (e: Exception) {
                    log("目录同步失败，保留本地已有缓存", e)
                    // 失败不清缓存：把缓存现状写回状态，列表照常展示上次同步的结果
                    val cachedCount = runCatching { plumeSpeciesDao.countCatalog() }.getOrDefault(0)
                    val latestSyncedAt = runCatching { plumeSpeciesDao.latestSyncedAt() }.getOrNull()
                    val mappedCount = runCatching { plumeSpeciesDao.countMapped() }.getOrDefault(0)
                    _syncState.value = CatalogSyncState(
                        isSyncing = false,
                        syncedAt = latestSyncedAt,
                        backendSpeciesCount = cachedCount,
                        mappedSpeciesCount = mappedCount,
                        errorMessage = e.message?.takeIf { it.isNotBlank() } ?: "名录同步失败，请稍后重试",
                    )
                    Result.failure(e)
                }
            }
        }

    override suspend fun loadDetail(localSpeciesId: Int, force: Boolean): Result<PlumeSpeciesDetail> =
        withContext(ioDispatcher) {
            try {
                val cachedEntry = plumeSpeciesDao.findByLocalSpeciesId(localSpeciesId)
                    ?: return@withContext Result.failure(
                        IllegalStateException("后端名录里没有这个种")
                    )

                val cachedDetail = plumeSpeciesDao.findDetail(cachedEntry.backendId)
                val decodedCachedDetail = cachedDetail?.let { PlumeSpeciesJson.decodeDetail(it.detailJson) }
                if (!force && cachedDetail != null && decodedCachedDetail != null &&
                    now() - cachedDetail.syncedAt < DETAIL_TTL_MS
                ) {
                    return@withContext Result.success(decodedCachedDetail)
                }

                remote.speciesDetail(cachedEntry.backendId).fold(
                    onSuccess = { fetched ->
                        // 录音 url 是相对路径，落缓存前补全，离线播放时不用再拼 baseUrl
                        val resolved = fetched.copy(
                            sounds = fetched.sounds.map { sound ->
                                if (sound.url.isBlank()) sound
                                else sound.copy(url = remote.resolveUrl(sound.url))
                            }
                        )
                        val syncedAt = now()
                        plumeSpeciesDao.upsertDetail(
                            PlumeSpeciesDetailEntity(
                                backendId = cachedEntry.backendId,
                                detailJson = PlumeSpeciesJson.encodeDetail(resolved),
                                syncedAt = syncedAt,
                            )
                        )
                        // 详情是目录条目的超集：顺手把目录行里的新计数/配图/档案回填；
                        // 失败不影响详情展示（下次目录同步也会覆盖）
                        runCatching {
                            val freshRow = plumeSpeciesDao.findByBackendId(cachedEntry.backendId)
                                ?: cachedEntry
                            plumeSpeciesDao.upsertCatalog(
                                listOf(freshRow.mergeDetailEntry(resolved.entry))
                            )
                        }.onFailure { error ->
                            log("详情回填目录缓存失败（不影响展示）", error)
                        }
                        Result.success(resolved)
                    },
                    onFailure = { error ->
                        if (decodedCachedDetail != null) {
                            log("拉取单种详情失败，回退到本地缓存：localSpeciesId=" + localSpeciesId, error)
                            Result.success(decodedCachedDetail)
                        } else {
                            Result.failure(error)
                        }
                    }
                )
            } catch (e: Exception) {
                log("加载单种详情失败：localSpeciesId=" + localSpeciesId, e)
                Result.failure(e)
            }
        }

    override suspend fun loadChecklists(localSpeciesId: Int): Result<List<PlumeSpeciesChecklistName>> =
        withContext(ioDispatcher) {
            try {
                val cachedEntry = plumeSpeciesDao.findByLocalSpeciesId(localSpeciesId)
                    ?: return@withContext Result.success(emptyList())
                remote.speciesChecklists(cachedEntry.backendId)
            } catch (e: Exception) {
                log("加载多名录名称失败：localSpeciesId=" + localSpeciesId, e)
                Result.failure(e)
            }
        }

    /**
     * 按 limit=100 从 offset=0 翻到 total。
     *
     * offset 前进量用**实际返回条数**而不是固定 limit：后端采集每 30 分钟一轮，
     * 深翻时 offset 会漂移（同一页重复/漏几条），按实际条数推进不会整页错位；
     * 重复的后端种 id 用 LinkedHashMap 去重，漏掉的可接受（下次同步会补）。
     */
    private suspend fun fetchAllCatalogPages(): List<PlumeSpeciesEntry> {
        val byBackendId = LinkedHashMap<Long, PlumeSpeciesEntry>()
        var offset = 0
        var total = 0
        var pageIndex = 0
        while (pageIndex < MAX_CATALOG_PAGES) {
            val page = remote.catalogPage(limit = CATALOG_PAGE_LIMIT, offset = offset).getOrThrow()
            total = page.total.coerceAtLeast(0)
            for (item in page.items) {
                byBackendId[item.id] = item
            }
            pageIndex += 1
            if (page.items.isEmpty()) break
            offset += page.items.size
            if (offset >= total) break
        }
        if (byBackendId.isEmpty()) {
            // 空目录不覆盖旧缓存：宁可继续用上次的，也不要让图鉴突然没配图
            throw IOException("后端鸟种目录为空")
        }
        if (byBackendId.size < total) {
            log("目录分页结果少于 total（" + byBackendId.size + "/" + total + "），按已有条目落库", null)
        }
        return byBackendId.values.toList()
    }

    /** 缓存仍新鲜时直接用 Room 里的目录，不碰网络。 */
    private suspend fun restoreStateFromCache(
        cachedCount: Int,
        latestSyncedAt: Long?,
    ): CatalogSyncState {
        val index = decodeIndex(plumeSpeciesDao.getMappedCatalog())
        cachedIndex = index
        val state = CatalogSyncState(
            isSyncing = false,
            syncedAt = latestSyncedAt,
            backendSpeciesCount = cachedCount,
            mappedSpeciesCount = index.size,
            errorMessage = null,
        )
        _syncState.value = state
        return state
    }

    /** 缓存行 → 本地种 id 索引；个别行 JSON 坏了就跳过那一行，不影响其他种。 */
    private fun decodeIndex(rows: List<PlumeSpeciesEntity>): Map<Int, PlumeSpeciesEntry> {
        val index = LinkedHashMap<Int, PlumeSpeciesEntry>(rows.size)
        for (row in rows) {
            val localSpeciesId = row.localSpeciesId ?: continue
            val entry = row.toEntry() ?: continue
            index[localSpeciesId] = entry
        }
        return index
    }
}
