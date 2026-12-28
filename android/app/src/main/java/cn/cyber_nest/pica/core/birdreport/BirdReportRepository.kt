package cn.cyber_nest.pica.core.birdreport

import android.util.Log
import cn.cyber_nest.pica.core.database.dao.BirdReportRecordDao
import cn.cyber_nest.pica.core.database.dao.BirdReportSummaryRow
import cn.cyber_nest.pica.core.database.dao.BirdReportSpeciesDao
import cn.cyber_nest.pica.core.database.dao.BirdSpeciesDao
import cn.cyber_nest.pica.core.database.dao.ObservationRecordDao
import cn.cyber_nest.pica.core.database.dao.PlumeSpeciesDao
import cn.cyber_nest.pica.core.database.entity.BirdReportRecordEntity
import cn.cyber_nest.pica.core.database.entity.BirdReportSpeciesEntity
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.export.EbirdRecordExporter
import cn.cyber_nest.pica.core.plume.PlumeApiClient
import cn.cyber_nest.pica.core.plume.model.PlumeSighting
import cn.cyber_nest.pica.feature.species.data.PlumeSpeciesJson
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.withContext
import java.io.IOException

/**
 * 个人已见鸟种综合集合（本地野外观察 ∪ 观鸟记录中心同步名录）
 */
data class SeenSpeciesSet(
    val chineseNames: Set<String> = emptySet(),
    val latinNames: Set<String> = emptySet(),
    val plumeSpeciesIds: Set<Long> = emptySet()
) {
    /**
     * 判断某条鸟讯中的物种是否已被用户观察过
     */
    fun isSeen(sighting: PlumeSighting): Boolean {
        // 1. 优先通过 plumeSpeciesId 精确对比
        val plumeId = sighting.species?.id
        if (plumeId != null && plumeId > 0 && plumeSpeciesIds.contains(plumeId)) {
            return true
        }
        // 2. 中文名称精确比对
        val zh = sighting.species?.zhName ?: sighting.displayName
        if (zh.isNotBlank() && chineseNames.contains(zh.trim())) {
            return true
        }
        // 3. 拉丁学名兜底比对
        val latin = sighting.species?.scientificName
        if (!latin.isNullOrBlank() && latinNames.contains(latin.trim().lowercase())) {
            return true
        }
        return false
    }

    /**
     * 判断本地图鉴中的物种是否已被用户观察过（本地记录 ∪ 记录中心名录）
     */
    fun isSeen(species: BirdSpeciesEntity, plumeSpeciesId: Long? = null): Boolean {
        if (plumeSpeciesId != null && plumeSpeciesId > 0 && plumeSpeciesIds.contains(plumeSpeciesId)) {
            return true
        }
        val zh = species.chineseName.trim()
        if (zh.isNotEmpty() && chineseNames.contains(zh)) {
            return true
        }
        val latin = species.scientificName.trim().lowercase()
        if (latin.isNotEmpty() && latinNames.contains(latin)) {
            return true
        }
        return false
    }

    /**
     * 是否是个人新鸟种（加新）
     */
    fun isLifer(sighting: PlumeSighting): Boolean = !isSeen(sighting)
}

class BirdReportRepository(
    private val client: BirdReportClient,
    private val preferences: BirdReportPreferences,
    private val birdReportSpeciesDao: BirdReportSpeciesDao,
    private val birdReportRecordDao: BirdReportRecordDao,
    private val birdSpeciesDao: BirdSpeciesDao,
    private val observationRecordDao: ObservationRecordDao,
    private val plumeSpeciesDao: PlumeSpeciesDao,
    private val plumeApiClient: PlumeApiClient
) {
    /**
     * 记录中心种名 → plume_wire 物种 id 的映射表。
     *
     * 中文名按主名与别名都建索引；拉丁名按骨干学名建索引。查不到就是 null，
     * 不影响「加新」判断——那边还有中文名/学名兜底。
     */
    private class PlumeSpeciesMap(
        private val byZhName: Map<String, Long>,
        private val byLatin: Map<String, Long>
    ) {
        fun resolve(zhName: String, latinName: String): Long? =
            byZhName[zhName.trim()]
                ?: byLatin[latinName.trim().lowercase()]
    }

    /**
     * 取物种映射表：先用图鉴目录缓存（全量，一次查询比翻 16 页网络快得多），
     * 缓存为空时才回退网络分页拉取。失败一律降级为空表（记录照常落盘，只是没有映射 id）。
     */
    private suspend fun loadPlumeSpeciesMap(): PlumeSpeciesMap {
        val byZhName = HashMap<String, Long>()
        val byLatin = HashMap<String, Long>()

        // 1) 本地目录缓存（全量，含未映射到本地种的条目——记录中心的种名可能不在郑四名录里）
        runCatching {
            for (row in plumeSpeciesDao.getAllCatalog()) {
                row.zhName?.trim()?.takeIf { it.isNotEmpty() }?.let { byZhName.putIfAbsent(it, row.backendId) }
                byLatin.putIfAbsent(row.scientificName.trim().lowercase(), row.backendId)
                for (alias in PlumeSpeciesJson.decodeAliases(row.aliasesJson)) {
                    if (alias.keyType == "zh_name" && alias.keyValue.isNotBlank()) {
                        byZhName.putIfAbsent(alias.keyValue.trim(), row.backendId)
                    }
                }
            }
        }.onFailure { error -> Log.w(TAG, "读取本地物种目录缓存失败，改用网络", error) }

        if (byZhName.isNotEmpty()) return PlumeSpeciesMap(byZhName, byLatin)

        // 2) 回退网络：分页拉全量（limit 上限 100）
        runCatching {
            var offset = 0
            repeat(64) {
                val page = plumeApiClient.getSpecies(limit = 100, offset = offset).getOrElse { return@runCatching }
                if (page.items.isEmpty()) return@runCatching
                for (item in page.items) {
                    item.zhName?.trim()?.takeIf { it.isNotEmpty() }?.let { byZhName.putIfAbsent(it, item.id) }
                    byLatin.putIfAbsent(item.scientificName.trim().lowercase(), item.id)
                    for (alias in item.aliases) {
                        if (alias.keyType == "zh_name" && alias.keyValue.isNotBlank()) {
                            byZhName.putIfAbsent(alias.keyValue.trim(), item.id)
                        }
                    }
                }
                offset += page.items.size
                if (offset >= page.total) return@runCatching
            }
        }.onFailure { error -> Log.w(TAG, "plume_wire 物种目录获取失败，降级为无映射", error) }

        return PlumeSpeciesMap(byZhName, byLatin)
    }
    companion object {
        private const val TAG = "BirdReportRepository"
    }

    val authState = preferences.authState
    val syncedSpeciesList: Flow<List<BirdReportSpeciesEntity>> = birdReportSpeciesDao.getAll()

    /** 记录中心各种只数合计（taxonName → SUM(taxonCount)），给生涯卡片的「共 N 只」补数 */
    val speciesBirdTotals: Flow<Map<String, Int>> = birdReportRecordDao.observeSpeciesBirdTotals()
        .map { rows -> rows.associate { it.taxonName to it.totalBirds } }

    /**
     * 响应式结合本地野外记录与观鸟记录中心名录，提供最新已见鸟种集合
     */
    val seenSpeciesSet: Flow<SeenSpeciesSet> = combine(
        observationRecordDao.getAllObservations(),
        birdReportSpeciesDao.getAll()
    ) { localObs, brSpecies ->
        val zhSet = HashSet<String>()
        val latinSet = HashSet<String>()
        val idSet = HashSet<Long>()

        for (obs in localObs) {
            if (obs.speciesChineseName.isNotBlank()) zhSet.add(obs.speciesChineseName.trim())
            if (obs.speciesScientificName.isNotBlank()) latinSet.add(obs.speciesScientificName.trim().lowercase())
        }

        for (br in brSpecies) {
            if (br.taxonName.isNotBlank()) zhSet.add(br.taxonName.trim())
            if (!br.latinName.isNullOrBlank()) latinSet.add(br.latinName.trim().lowercase())
            if (br.plumeSpeciesId != null && br.plumeSpeciesId > 0) idSet.add(br.plumeSpeciesId)
        }

        SeenSpeciesSet(chineseNames = zhSet, latinNames = latinSet, plumeSpeciesIds = idSet)
    }

    suspend fun getCaptcha(): Result<CaptchaData> = client.getCaptcha()

    suspend fun login(
        account: String,
        password: String,
        vercode: String,
        authToken: String,
        rememberAccount: Boolean
    ): Result<BirdReportUser> = withContext(Dispatchers.IO) {
        val loginResult = client.login(account, password, vercode, authToken)
        loginResult.onSuccess { user ->
            preferences.saveSession(user, rememberAccount)
            // 登录成功立即触发首次同步
            syncRecords()
        }
        loginResult
    }

    suspend fun logout(): Unit = withContext(Dispatchers.IO) {
        preferences.clearSession()
        birdReportSpeciesDao.deleteAll()
        birdReportRecordDao.deleteAll()
    }

    /** 本地保存的记录中心原始记录条数（离线可读；名录与记录都在本机） */
    val recordCount: Flow<Int> = birdReportRecordDao.observeCount()

    /** 最近若干条原始记录（按观测时间倒序），离线查看用 */
    fun recentRecords(limit: Int = 200): Flow<List<BirdReportRecordEntity>> =
        birdReportRecordDao.observeRecent(limit)

    /** 全量原始记录（一次性取走，供区县/月份聚合用；个人数据量级几千条，内存聚合毫无压力） */
    suspend fun allRecords(): List<BirdReportRecordEntity> = birdReportRecordDao.getAll()

    /**
     * 某一年的去重鸟种数（默认今年）。
     *
     * 按本地原始记录的 `startTime` 归年，所以**只统计记录中心的数据**；
     * App 内自己记录的野外观察不计入，两者的口径差异在页面上用副标题说明。
     */
    fun observeSpeciesCountInYear(year: Int = java.time.LocalDate.now().year): Flow<Int> =
        birdReportRecordDao.observeSpeciesCountInYear(year.toString())

    /** 某一年的全部记录中心原始记录（用于与本地观测做跨源并集去重） */
    fun observeRecordsInYear(year: Int = java.time.LocalDate.now().year): Flow<List<BirdReportRecordEntity>> =
        birdReportRecordDao.observeRecordsInYear(year.toString())

    /** 观鸟报告列表：一份清单（activityId）一行，按时间倒序 */
    fun observeReports(): Flow<List<BirdReportSummaryRow>> = birdReportRecordDao.observeReports()

    /** 某份报告的鸟种明细 */
    fun observeRecordsOfReport(activityId: Long): Flow<List<BirdReportRecordEntity>> =
        birdReportRecordDao.observeRecordsOfReport(activityId)

    /** 某个种的全部原始记录（按时间倒序）：用来展示首次见到的时间与地点 */
    fun observeRecordsOfSpecies(taxonName: String): Flow<List<BirdReportRecordEntity>> =
        birdReportRecordDao.observeRecordsOfSpecies(taxonName)

    /**
     * 同步中国观鸟记录中心的个人总鸟种记录（完全存入本地数据库，零上报）
     */
    suspend fun syncRecords(): Result<Int> = withContext(Dispatchers.IO) {
        val token = preferences.getToken()
            ?: return@withContext Result.failure(IllegalStateException("未登录中国观鸟记录中心"))
        val userId = preferences.getUserId() ?: 0L

        try {
            // 1. 获取中国观鸟记录中心官方统计口径（POST /member/system/user/statistics/total 带 version=CH4）
            var officialStats: BirdReportTotalStats? = null
            if (userId > 0) {
                client.fetchTotalStats(token, userId).onSuccess {
                    officialStats = it
                }
            }

            // 2. 获取全量原始观测记录
            val recordsResult = client.fetchAllRecords(token)
            if (recordsResult.isFailure) {
                val err = recordsResult.exceptionOrNull()
                if (err is BirdReportAuthException) {
                    preferences.clearSession()
                }
                return@withContext Result.failure(err ?: IOException("同步失败"))
            }
            val records = recordsResult.getOrNull() ?: emptyList()

            // 3. 物种映射：优先用图鉴同步下来的本地目录（plume_species_cache，全量 1500+ 种），
            //    缓存为空时才回退网络（分页拉全量）。旧写法只拉前 100 种，绝大多数记录映射不上。
            val plumeMap = loadPlumeSpeciesMap()

            // 4. 按鸟种聚合：取最早观测时间、最常出现鸟点、总次数
            val speciesMap = HashMap<String, DistinctSpeciesSummary>()
            for (rec in records) {
                val name = rec.taxonName.trim()
                if (name.isEmpty()) continue
                val existing = speciesMap[name]
                if (existing == null) {
                    speciesMap[name] = DistinctSpeciesSummary(
                        taxonName = name,
                        latinName = rec.latinName.trim(),
                        taxonId = rec.taxonId,
                        englishName = rec.englishName,
                        firstSeenTime = rec.startTime,
                        firstSeenLocation = rec.pointName ?: rec.cityName,
                        recordCount = 1
                    )
                } else {
                    val earlierTime = listOfNotNull(existing.firstSeenTime, rec.startTime).minOrNull()
                    speciesMap[name] = existing.copy(
                        recordCount = existing.recordCount + 1,
                        firstSeenTime = earlierTime
                    )
                }
            }

            // 5. 转换并批量写入本地 Room 数据库
            val entities = speciesMap.values.map { summary ->
                val plumeId = plumeMap.resolve(summary.taxonName, summary.latinName)
                BirdReportSpeciesEntity(
                    taxonName = summary.taxonName,
                    latinName = summary.latinName.ifBlank { null },
                    taxonId = summary.taxonId.takeIf { it > 0 },
                    plumeSpeciesId = plumeId,
                    firstSeenTime = summary.firstSeenTime,
                    firstSeenLocation = summary.firstSeenLocation,
                    recordCount = summary.recordCount,
                    syncedAt = System.currentTimeMillis()
                )
            }

            birdReportSpeciesDao.deleteAll()
            birdReportSpeciesDao.insertAll(entities)

            // 5b. 原始记录同样落盘（整表替换）：名录只有"看过哪些种"，这里保留
            //     "哪次、哪地、几只"，离线可查历史，将来做年度统计/回顾不用再联网。
            val syncedAt = System.currentTimeMillis()
            birdReportRecordDao.replaceAll(
                records.map { rec ->
                    rec.toEntity(
                        plumeSpeciesId = plumeMap.resolve(rec.taxonName.trim(), rec.latinName.trim()),
                        syncedAt = syncedAt
                    )
                }
            )

            // 6. 更新偏好统计（优先使用官方 CH4 口径：总鸟种数、报告数、记录数）
            val finalSpeciesCount = officialStats?.taxonNum ?: speciesMap.size
            val finalReportCount = officialStats?.reportNum ?: 0
            val finalRecordCount = officialStats?.recordNum ?: records.size

            preferences.updateSyncStats(
                syncTime = System.currentTimeMillis(),
                speciesCount = finalSpeciesCount,
                reportCount = finalReportCount,
                recordCount = finalRecordCount
            )

            Result.success(finalSpeciesCount)
        } catch (e: Exception) {
            Log.e(TAG, "syncRecords failed", e)
            Result.failure(e)
        }
    }

    /**
     * 单份观鸟报告导出为 eBird Record Format (Extended) 标准 19 列 CSV。
     * 返回 (文件名, UTF-8 字节流)。
     */
    suspend fun exportReportToEbirdCsv(
        records: List<BirdReportRecordEntity>
    ): Result<Pair<String, ByteArray>> = withContext(Dispatchers.IO) {
        runCatching {
            if (records.isEmpty()) error("该报告暂无可导出的鸟类记录")
            val catalog = plumeSpeciesDao.getAllCatalog()
            val lookup = EbirdRecordExporter.SpeciesLookup(catalog)
            val csv = EbirdRecordExporter.buildReportCsv(records, lookup)
            if (csv.isBlank()) error("生成 CSV 为空")
            val fileName = EbirdRecordExporter.singleReportFileName(records)
            fileName to csv.toByteArray(Charsets.UTF_8)
        }
    }

    /**
     * 全量观鸟报告打包导出为 ZIP（每份报告一个标准 eBird CSV + 导入说明.txt）。
     * 返回 (文件名, ZIP 字节流, 报告份数)。
     */
    suspend fun exportAllReportsToEbirdZip(): Result<Triple<String, ByteArray, Int>> =
        withContext(Dispatchers.IO) {
            runCatching {
                val allRecords = birdReportRecordDao.getAll()
                if (allRecords.isEmpty()) error("本地暂无已同步的观鸟记录中心报告")
                val catalog = plumeSpeciesDao.getAllCatalog()
                val lookup = EbirdRecordExporter.SpeciesLookup(catalog)
                val (zipBytes, reportCount) = EbirdRecordExporter.buildAllReportsZip(allRecords, lookup)
                if (reportCount == 0) error("没有可导出的报告")
                val fileName = EbirdRecordExporter.allReportsZipFileName(reportCount)
                Triple(fileName, zipBytes, reportCount)
            }
        }
}
