package cn.cyber_nest.pica.feature.species.data

import cn.cyber_nest.pica.core.database.dao.BirdSpeciesDao
import cn.cyber_nest.pica.core.database.dao.PlumeSpeciesDao
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.database.entity.PlumeSpeciesDetailEntity
import cn.cyber_nest.pica.core.database.entity.PlumeSpeciesEntity
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesCatalogResponse
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesDetail
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesEntry
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesSound
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.IOException

/**
 * [PlumeSpeciesRepositoryImpl] 的 JVM 单测。
 *
 * Room 本身不在 JVM 上跑，这里用内存假 DAO + 假网络接口：
 * - 目录分页：limit=100、offset 按实际返回条数推进、全量落缓存；
 * - TTL：目录 7 天 / 详情 24 小时内不重复请求；
 * - 失败：同步失败保留旧缓存，详情失败走 Result 不抛异常；
 * - 映射：localSpeciesId 落库、cachedEntry 可用、observeLocalIndex 只出映射上的种。
 */
class PlumeSpeciesRepositoryImplTest {

    private companion object {
        const val FIXED_NOW = 1_700_000_000_000L
        const val DAY_MS = 24L * 60 * 60 * 1000
    }

    // ── 假网络：按请求顺序吐预置分页，可指定某页失败 ──

    private class FakeRemote : PlumeSpeciesRemote {
        var pages: List<PlumeSpeciesCatalogResponse> = emptyList()
        var failPageIndex: Int? = null
        var detailResult: Result<PlumeSpeciesDetail> = Result.failure(IOException("未配置详情响应"))
        val catalogRequests = mutableListOf<Pair<Int, Int>>() // (limit, offset)
        var detailRequestCount = 0

        override suspend fun catalogPage(limit: Int, offset: Int): Result<PlumeSpeciesCatalogResponse> {
            val index = catalogRequests.size
            catalogRequests.add(limit to offset)
            if (index == failPageIndex) return Result.failure(IOException("网络断了"))
            val page = pages.getOrNull(index) ?: return Result.success(
                PlumeSpeciesCatalogResponse(total = 0, limit = limit, offset = offset, items = emptyList())
            )
            return Result.success(page)
        }

        override suspend fun speciesDetail(backendId: Long): Result<PlumeSpeciesDetail> {
            detailRequestCount += 1
            return detailResult
        }

        override fun resolveUrl(path: String): String = "https://api.test/" + path.trimStart('/')
    }

    // ── 假 Room DAO：内存 List / Map 模拟两张缓存表 ──

    private class FakePlumeSpeciesDao : PlumeSpeciesDao {
        val catalog = MutableStateFlow<List<PlumeSpeciesEntity>>(emptyList())
        val details = MutableStateFlow<Map<Long, PlumeSpeciesDetailEntity>>(emptyMap())

        override suspend fun countCatalog(): Int = catalog.value.size

        override suspend fun countMapped(): Int = catalog.value.count { it.localSpeciesId != null }

        override suspend fun latestSyncedAt(): Long? = catalog.value.maxOfOrNull { it.syncedAt }

        override suspend fun getMappedCatalog(): List<PlumeSpeciesEntity> =
            catalog.value.filter { it.localSpeciesId != null }

        override fun observeMappedCatalog(): Flow<List<PlumeSpeciesEntity>> =
            catalog.map { rows -> rows.filter { it.localSpeciesId != null } }

        override suspend fun findByLocalSpeciesId(localSpeciesId: Int): PlumeSpeciesEntity? =
            catalog.value.firstOrNull { it.localSpeciesId == localSpeciesId }

        override suspend fun findByBackendId(backendId: Long): PlumeSpeciesEntity? =
            catalog.value.firstOrNull { it.backendId == backendId }

        override suspend fun upsertCatalog(entries: List<PlumeSpeciesEntity>) {
            val merged = catalog.value.associateBy { it.backendId }.toMutableMap()
            for (entry in entries) merged[entry.backendId] = entry
            catalog.value = merged.values.toList()
        }

        override suspend fun deleteCatalog() {
            catalog.value = emptyList()
        }

        override suspend fun getAllCatalog(): List<PlumeSpeciesEntity> = catalog.value

        override suspend fun findBackendIdByZhName(zhName: String): Long? =
            catalog.value.firstOrNull { it.zhName == zhName }?.backendId

        override suspend fun findBackendIdByScientificName(latin: String): Long? =
            catalog.value.firstOrNull { it.scientificName.equals(latin, ignoreCase = true) }?.backendId

        override suspend fun findDetail(backendId: Long): PlumeSpeciesDetailEntity? = details.value[backendId]

        override suspend fun upsertDetail(detail: PlumeSpeciesDetailEntity) {
            details.value = details.value + (detail.backendId to detail)
        }

        override suspend fun deleteAllDetails() {
            details.value = emptyMap()
        }
    }

    private class FakeBirdSpeciesDao(private val species: List<BirdSpeciesEntity>) : BirdSpeciesDao {
        override fun getAllSpecies(): Flow<List<BirdSpeciesEntity>> = MutableStateFlow(species)

        override suspend fun getSpeciesById(id: Int): BirdSpeciesEntity? = species.firstOrNull { it.id == id }

        override fun searchSpecies(query: String): Flow<List<BirdSpeciesEntity>> = MutableStateFlow(species)

        override fun getAllOrders(): Flow<List<String>> = MutableStateFlow(emptyList())

        override fun getFamiliesByOrder(orderName: String): Flow<List<String>> = MutableStateFlow(emptyList())

        override fun getSpeciesByFamily(familyName: String): Flow<List<BirdSpeciesEntity>> =
            MutableStateFlow(emptyList())

        override suspend fun getSpeciesCount(): Int = species.size

        override suspend fun insertAll(species: List<BirdSpeciesEntity>) = Unit

        override suspend fun insert(species: BirdSpeciesEntity) = Unit
    }

    private inner class Fixture(localSpecies: List<BirdSpeciesEntity> = emptyList()) {
        val plumeDao = FakePlumeSpeciesDao()
        val remote = FakeRemote()
        var nowValue: Long = FIXED_NOW
        val repository = PlumeSpeciesRepositoryImpl(
            localSpeciesDao = FakeBirdSpeciesDao(localSpecies),
            plumeSpeciesDao = plumeDao,
            remote = remote,
            now = { nowValue },
            log = { _, _ -> },
            ioDispatcher = Dispatchers.Unconfined,
        )
    }

    // ── 构造数据的小工具 ──

    private fun bird(id: Int, chineseName: String, scientificName: String) = BirdSpeciesEntity(
        id = id,
        chineseName = chineseName,
        pinyin = "",
        pinyinAbbr = "",
        scientificName = scientificName,
        englishName = "",
        orderName = "",
        familyName = "",
        genusName = "",
        protectionLevel = "",
        iucnStatus = "",
        habit = "",
        description = "",
        photoUrl = null,
    )

    private fun entry(
        id: Long,
        scientificName: String,
        zhName: String? = null,
        recentCount: Int = 0,
    ) = PlumeSpeciesEntry(
        id = id,
        zhName = zhName,
        scientificName = scientificName,
        recentCount = recentCount,
    )

    private fun filler(ids: LongRange): List<PlumeSpeciesEntry> = ids.map { entry(it, "Filler species " + it) }

    private fun page(total: Int, offset: Int, items: List<PlumeSpeciesEntry>) = PlumeSpeciesCatalogResponse(
        total = total,
        limit = 100,
        offset = offset,
        items = items,
    )

    private fun detail(
        id: Long,
        scientificName: String,
        zhName: String? = null,
        sounds: List<PlumeSpeciesSound> = emptyList(),
        recentCount: Int = 0,
    ) = PlumeSpeciesDetail(
        entry = entry(id, scientificName, zhName, recentCount = recentCount),
        sounds = sounds,
    )

    // ── 目录同步 ──

    @Test
    fun syncCatalogFetchesAllPagesAndMapsLocalSpecies() = runTest {
        val fixture = Fixture(
            listOf(
                bird(1, "大山雀", "Parus cinereus"),
                bird(2, "栗树鸭", "Dendrocygna javanica"),
            )
        )
        fixture.remote.pages = listOf(
            page(250, 0, listOf(entry(1, "Parus cinereus", "大山雀")) + filler(1000L until 1099L)),
            page(250, 100, listOf(entry(2, "Dendrocygna javanica", "栗树鸭")) + filler(1100L until 1199L)),
            page(250, 200, filler(1200L until 1250L)),
        )

        val result = fixture.repository.syncCatalog(force = true)

        assertTrue(result.isSuccess)
        val state = result.getOrThrow()
        assertEquals(250, state.backendSpeciesCount)
        assertEquals(2, state.mappedSpeciesCount)
        assertEquals(FIXED_NOW, state.syncedAt)
        assertFalse(state.isSyncing)
        assertNull(state.errorMessage)

        // limit 固定 100；offset 依次推进 0 / 100 / 200
        assertEquals(listOf(100 to 0, 100 to 100, 100 to 200), fixture.remote.catalogRequests)
        assertEquals(250, fixture.plumeDao.catalog.value.size)
        assertEquals(1, fixture.plumeDao.catalog.value.first { it.backendId == 1L }.localSpeciesId)
        assertEquals(2, fixture.plumeDao.catalog.value.first { it.backendId == 2L }.localSpeciesId)
        assertEquals(2L, fixture.repository.cachedEntry(2)?.id)
    }

    @Test
    fun syncCatalogAdvancesOffsetByActualReturnedCount() = runTest {
        val fixture = Fixture()
        // 模拟 offset 漂移：第一页只回了 80 条（不是请求的 100 条）
        fixture.remote.pages = listOf(
            page(150, 0, filler(1L..80L)),
            page(150, 80, filler(81L..150L)),
        )

        val result = fixture.repository.syncCatalog(force = true)

        assertTrue(result.isSuccess)
        assertEquals(listOf(100 to 0, 100 to 80), fixture.remote.catalogRequests)
        assertEquals(150, fixture.plumeDao.catalog.value.size)
    }

    @Test
    fun syncCatalogUsesFreshCacheWithoutNetwork() = runTest {
        val fixture = Fixture()
        fixture.plumeDao.catalog.value = listOf(
            entry(42, "Parus cinereus", "大山雀").toCacheEntity(1, FIXED_NOW - 1000)
        )

        val result = fixture.repository.syncCatalog(force = false)

        assertTrue(result.isSuccess)
        assertTrue("缓存新鲜时不应发请求", fixture.remote.catalogRequests.isEmpty())
        assertEquals(1, result.getOrThrow().backendSpeciesCount)
        assertEquals(1, result.getOrThrow().mappedSpeciesCount)
        assertEquals(42L, fixture.repository.cachedEntry(1)?.id)
    }

    @Test
    fun syncCatalogRefetchesExpiredCache() = runTest {
        val fixture = Fixture()
        fixture.plumeDao.catalog.value = listOf(
            entry(7, "Parus cinereus", "大山雀").toCacheEntity(1, FIXED_NOW - 8 * DAY_MS)
        )
        fixture.remote.pages = listOf(page(1, 0, listOf(entry(8, "Parus major", "大山雀"))))

        val result = fixture.repository.syncCatalog(force = false)

        assertTrue(result.isSuccess)
        assertEquals(1, fixture.remote.catalogRequests.size)
        assertEquals(listOf(8L), fixture.plumeDao.catalog.value.map { it.backendId })
    }

    @Test
    fun syncCatalogFailureKeepsOldCacheAndReportsError() = runTest {
        val fixture = Fixture()
        val oldCache = listOf(
            entry(7, "Parus cinereus", "大山雀").toCacheEntity(1, FIXED_NOW - 8 * DAY_MS)
        )
        fixture.plumeDao.catalog.value = oldCache
        fixture.remote.pages = listOf(page(200, 0, filler(300L..399L)))
        fixture.remote.failPageIndex = 1

        val result = fixture.repository.syncCatalog(force = true)

        assertTrue(result.isFailure)
        // 旧缓存原样保留，没有被半途写入的页污染
        assertEquals(oldCache, fixture.plumeDao.catalog.value)
        val state = fixture.repository.observeSyncState().value
        assertFalse(state.isSyncing)
        assertNotNull(state.errorMessage)
        assertEquals(1, state.backendSpeciesCount)
        assertEquals(1, state.mappedSpeciesCount)
    }

    @Test
    fun syncCatalogWithEmptyBackendDoesNotWipeCache() = runTest {
        val fixture = Fixture()
        val oldCache = listOf(entry(7, "Parus cinereus", "大山雀").toCacheEntity(1, FIXED_NOW - 8 * DAY_MS))
        fixture.plumeDao.catalog.value = oldCache
        fixture.remote.pages = listOf(page(0, 0, emptyList()))

        val result = fixture.repository.syncCatalog(force = true)

        assertTrue(result.isFailure)
        assertEquals(oldCache, fixture.plumeDao.catalog.value)
        assertNotNull(fixture.repository.observeSyncState().value.errorMessage)
    }

    // ── 单种详情 ──

    @Test
    fun loadDetailFailsFriendlyWhenSpeciesIsNotMapped() = runTest {
        val fixture = Fixture()

        val result = fixture.repository.loadDetail(1)

        assertTrue(result.isFailure)
        assertTrue(result.exceptionOrNull()!!.message!!.contains("后端名录里没有这个种"))
        assertEquals(0, fixture.remote.detailRequestCount)
    }

    @Test
    fun loadDetailReturnsFreshCacheWithoutNetwork() = runTest {
        val fixture = Fixture()
        fixture.plumeDao.catalog.value = listOf(
            entry(786, "Parus cinereus", "大山雀").toCacheEntity(1, FIXED_NOW - DAY_MS)
        )
        val cachedDetail = detail(786, "Parus cinereus", "大山雀")
        fixture.plumeDao.details.value = mapOf(
            786L to PlumeSpeciesDetailEntity(
                backendId = 786,
                detailJson = PlumeSpeciesJson.encodeDetail(cachedDetail),
                syncedAt = FIXED_NOW - 1000,
            )
        )

        val result = fixture.repository.loadDetail(1, force = false)

        assertTrue(result.isSuccess)
        assertEquals(cachedDetail, result.getOrThrow())
        assertEquals("24 小时内不应重新请求详情", 0, fixture.remote.detailRequestCount)
    }

    @Test
    fun loadDetailForceRefetchesEvenWhenCacheIsFresh() = runTest {
        val fixture = Fixture()
        fixture.plumeDao.catalog.value = listOf(
            entry(786, "Parus cinereus", "大山雀").toCacheEntity(1, FIXED_NOW - DAY_MS)
        )
        fixture.plumeDao.details.value = mapOf(
            786L to PlumeSpeciesDetailEntity(
                backendId = 786,
                detailJson = PlumeSpeciesJson.encodeDetail(detail(786, "Parus cinereus", "大山雀")),
                syncedAt = FIXED_NOW - 1000,
            )
        )
        fixture.remote.detailResult = Result.success(detail(786, "Parus cinereus", "大山雀"))

        val result = fixture.repository.loadDetail(1, force = true)

        assertTrue(result.isSuccess)
        assertEquals(1, fixture.remote.detailRequestCount)
    }

    @Test
    fun loadDetailResolvesSoundUrlsCachesJsonAndRefreshesCatalogRow() = runTest {
        val fixture = Fixture()
        fixture.plumeDao.catalog.value = listOf(
            entry(786, "Parus cinereus", "大山雀", recentCount = 0)
                .toCacheEntity(1, FIXED_NOW - 8 * DAY_MS)
        )
        val fetched = detail(
            id = 786,
            scientificName = "Parus cinereus",
            zhName = "大山雀",
            sounds = listOf(
                PlumeSpeciesSound(url = "/api/sounds/1088253/audio", xcId = "1088253")
            ),
            recentCount = 96,
        )
        fixture.remote.detailResult = Result.success(fetched)

        val result = fixture.repository.loadDetail(1, force = true)

        assertTrue(result.isSuccess)
        // 相对路径补成绝对地址（离线播放不用再拼 baseUrl）
        assertEquals(
            "https://api.test/api/sounds/1088253/audio",
            result.getOrThrow().sounds.single().url,
        )
        // 详情落缓存，且缓存里也是绝对地址
        val stored = fixture.plumeDao.details.value.getValue(786L)
        assertEquals(FIXED_NOW, stored.syncedAt)
        assertEquals(
            "https://api.test/api/sounds/1088253/audio",
            PlumeSpeciesJson.decodeDetail(stored.detailJson)!!.sounds.single().url,
        )
        // 详情里的新计数回填目录行，但目录同步时间不变（不能让看详情给目录 TTL 续命）
        val row = fixture.plumeDao.catalog.value.single()
        assertEquals(96, row.recentCount)
        assertEquals(FIXED_NOW - 8 * DAY_MS, row.syncedAt)
    }

    @Test
    fun loadDetailExpiredCacheRefetches() = runTest {
        val fixture = Fixture()
        fixture.plumeDao.catalog.value = listOf(
            entry(786, "Parus cinereus", "大山雀").toCacheEntity(1, FIXED_NOW - 8 * DAY_MS)
        )
        fixture.plumeDao.details.value = mapOf(
            786L to PlumeSpeciesDetailEntity(
                backendId = 786,
                detailJson = PlumeSpeciesJson.encodeDetail(detail(786, "Parus cinereus", "大山雀")),
                syncedAt = FIXED_NOW - 2 * DAY_MS,
            )
        )
        fixture.remote.detailResult = Result.success(detail(786, "Parus cinereus", "大山雀"))

        val result = fixture.repository.loadDetail(1, force = false)

        assertTrue(result.isSuccess)
        assertEquals(1, fixture.remote.detailRequestCount)
    }

    @Test
    fun loadDetailNetworkFailureReturnsResultNotThrows() = runTest {
        val fixture = Fixture()
        fixture.plumeDao.catalog.value = listOf(
            entry(786, "Parus cinereus", "大山雀").toCacheEntity(1, FIXED_NOW - DAY_MS)
        )
        fixture.remote.detailResult = Result.failure(IOException("请求失败 (HTTP 500)"))

        val result = fixture.repository.loadDetail(1, force = true)

        assertTrue(result.isFailure)
        assertTrue(result.exceptionOrNull()!!.message!!.contains("HTTP 500"))
    }

    @Test
    fun loadDetailExpiredCacheFallsBackToStaleCacheWhenOffline() = runTest {
        val fixture = Fixture()
        fixture.plumeDao.catalog.value = listOf(
            entry(786, "Parus cinereus", "大山雀").toCacheEntity(1, FIXED_NOW - 8 * DAY_MS)
        )
        val staleDetail = detail(786, "Parus cinereus", "大山雀", recentCount = 12)
        fixture.plumeDao.details.value = mapOf(
            786L to PlumeSpeciesDetailEntity(
                backendId = 786,
                detailJson = PlumeSpeciesJson.encodeDetail(staleDetail),
                syncedAt = FIXED_NOW - 3 * DAY_MS,
            )
        )
        fixture.remote.detailResult = Result.failure(IOException("无网络连接"))

        val result = fixture.repository.loadDetail(1, force = false)

        assertTrue(result.isSuccess)
        assertEquals(staleDetail, result.getOrThrow())
        assertEquals(1, fixture.remote.detailRequestCount)
    }

    @Test
    fun loadDetailForceRefreshFallsBackToCachedDetailWhenOffline() = runTest {
        val fixture = Fixture()
        fixture.plumeDao.catalog.value = listOf(
            entry(786, "Parus cinereus", "大山雀").toCacheEntity(1, FIXED_NOW - DAY_MS)
        )
        val cachedDetail = detail(786, "Parus cinereus", "大山雀", recentCount = 5)
        fixture.plumeDao.details.value = mapOf(
            786L to PlumeSpeciesDetailEntity(
                backendId = 786,
                detailJson = PlumeSpeciesJson.encodeDetail(cachedDetail),
                syncedAt = FIXED_NOW - 1000,
            )
        )
        fixture.remote.detailResult = Result.failure(IOException("超时"))

        val result = fixture.repository.loadDetail(1, force = true)

        assertTrue(result.isSuccess)
        assertEquals(cachedDetail, result.getOrThrow())
        assertEquals(1, fixture.remote.detailRequestCount)
    }

    // ── 映射索引 ──

    @Test
    fun observeLocalIndexOnlyExposesMappedSpecies() = runTest {
        val fixture = Fixture()
        fixture.plumeDao.catalog.value = listOf(
            entry(1, "Parus cinereus", "大山雀").toCacheEntity(1, FIXED_NOW),
            entry(2, "Dendrocygna javanica", "栗树鸭").toCacheEntity(null, FIXED_NOW),
        )

        val index = fixture.repository.observeLocalIndex().first()

        assertEquals(setOf(1), index.keys)
        assertEquals(1L, index.getValue(1).id)
        assertEquals("大山雀", index.getValue(1).zhName)
        // 采集一次后 cachedEntry 同步可用
        assertEquals(1L, fixture.repository.cachedEntry(1)?.id)
        assertNull(fixture.repository.cachedEntry(2))
    }
}
