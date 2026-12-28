package cn.cyber_nest.pica.core.database.dao

import androidx.room.Dao
import androidx.room.Insert
import androidx.room.Query
import androidx.room.Transaction
import cn.cyber_nest.pica.core.database.entity.BirdReportRecordEntity
import kotlinx.coroutines.flow.Flow

/**
 * 观鸟记录中心原始记录的本地副本。
 *
 * 同步语义与名录表一致：**整表替换**（[replaceAll] 在同一事务里删旧插新），
 * 所以「记录中心删掉的清单」在本地也会跟着消失，不会越攒越多。
 */
@Dao
interface BirdReportRecordDao {

    @Insert
    suspend fun insertAll(records: List<BirdReportRecordEntity>)

    @Query("DELETE FROM bird_report_records")
    suspend fun deleteAll()

    /** 整表替换：同步成功后调用，失败时压根不落库 */
    @Transaction
    suspend fun replaceAll(records: List<BirdReportRecordEntity>) {
        deleteAll()
        if (records.isNotEmpty()) insertAll(records)
    }

    @Query("SELECT COUNT(*) FROM bird_report_records")
    suspend fun count(): Int

    /** 全量原始记录：给 [cn.cyber_nest.pica.core.birdreport.PersonalSpeciesQuery] 做区县/月份聚合 */
    @Query("SELECT * FROM bird_report_records")
    suspend fun getAll(): List<BirdReportRecordEntity>

    @Query("SELECT COUNT(*) FROM bird_report_records")
    fun observeCount(): Flow<Int>

    /** 最近若干条记录，按观测时间倒序（离线查看用） */
    @Query("SELECT * FROM bird_report_records ORDER BY startTime DESC, id DESC LIMIT :limit")
    fun observeRecent(limit: Int = 200): Flow<List<BirdReportRecordEntity>>

    /** 某个种的全部记录（按时间倒序） */
    @Query("SELECT * FROM bird_report_records WHERE taxonName = :taxonName ORDER BY startTime DESC")
    suspend fun byTaxonName(taxonName: String): List<BirdReportRecordEntity>

    /** 某个种的全部记录（Flow 版，生涯鸟种详情用） */
    @Query("SELECT * FROM bird_report_records WHERE taxonName = :taxonName ORDER BY startTime DESC")
    fun observeRecordsOfSpecies(taxonName: String): Flow<List<BirdReportRecordEntity>>

    /** 按年份统计记录条数：year 取 startTime 前 4 位 */
    @Query(
        """
        SELECT substr(startTime, 1, 4) AS year, COUNT(*) AS count
        FROM bird_report_records
        WHERE startTime IS NOT NULL AND length(startTime) >= 4
        GROUP BY year
        ORDER BY year DESC
        """
    )
    suspend fun countByYear(): List<YearCount>

    /**
     * 某一年的去重鸟种数。
     *
     * [yearPrefix] 是年份字符串（如 "2026"），按 `startTime` 前 4 位匹配；
     * 只算有观测时间的记录——没时间的记录没法归年，不能瞎塞进某一年。
     */
    @Query(
        """
        SELECT COUNT(DISTINCT taxonName) FROM bird_report_records
        WHERE startTime IS NOT NULL AND substr(startTime, 1, 4) = :yearPrefix
        """
    )
    fun observeSpeciesCountInYear(yearPrefix: String): Flow<Int>

    /** 某一年的全部原始记录，用于与本地观测记录跨源去重计算当年种数 */
    @Query(
        """
        SELECT * FROM bird_report_records
        WHERE startTime IS NOT NULL AND substr(startTime, 1, 4) = :yearPrefix
        """
    )
    fun observeRecordsInYear(yearPrefix: String): Flow<List<BirdReportRecordEntity>>

    /** 所有记录涉及的去重种名（用于和本地记录中心名录交叉校验） */
    @Query("SELECT DISTINCT taxonName FROM bird_report_records ORDER BY taxonName")
    suspend fun distinctTaxonNames(): List<String>

    /** 按种聚合的只数合计（名录表只存条数，"共 N 只"从这里来） */
    @Query("SELECT taxonName AS taxonName, SUM(taxonCount) AS totalBirds FROM bird_report_records GROUP BY taxonName")
    fun observeSpeciesBirdTotals(): Flow<List<SpeciesBirdTotal>>

    // ── 观鸟报告（一份清单 = 一个 activityId） ──

    /**
     * 报告列表：按 activityId 聚合，一份报告一行。
     *
     * 时间取该报告内最早的观测时间（同一份清单的记录时间通常一致），地点取出现最多的鸟点；
     * 鸟种数按去重种名算，记录数就是明细条数。
     */
    @Query(
        """
        SELECT activityId AS activityId,
               MIN(startTime) AS startedAt,
               MAX(endTime) AS endedAt,
               COUNT(*) AS recordCount,
               COUNT(DISTINCT taxonName) AS speciesCount,
               MIN(pointName) AS pointName,
               MIN(cityName) AS cityName,
               MIN(provinceName) AS provinceName
        FROM bird_report_records
        WHERE activityId IS NOT NULL
        GROUP BY activityId
        ORDER BY startedAt DESC
        """
    )
    fun observeReports(): Flow<List<BirdReportSummaryRow>>

    /** 某份报告的全部记录（明细），按种名排序便于浏览 */
    @Query(
        """
        SELECT * FROM bird_report_records
        WHERE activityId = :activityId
        ORDER BY taxonName ASC, startTime ASC
        """
    )
    fun observeRecordsOfReport(activityId: Long): Flow<List<BirdReportRecordEntity>>
}

/** [BirdReportRecordDao.observeReports] 的行结果：一份观鸟报告的摘要 */
data class BirdReportSummaryRow(
    val activityId: Long,
    val startedAt: String?,
    val endedAt: String?,
    val recordCount: Int,
    val speciesCount: Int,
    val pointName: String?,
    val cityName: String?,
    val provinceName: String?
)

/** [BirdReportRecordDao.countByYear] 的行结果 */
data class YearCount(
    val year: String,
    val count: Int
)

/** [BirdReportRecordDao.observeSpeciesBirdTotals] 的行结果：一个种的只数合计 */
data class SpeciesBirdTotal(
    val taxonName: String,
    val totalBirds: Int
)
