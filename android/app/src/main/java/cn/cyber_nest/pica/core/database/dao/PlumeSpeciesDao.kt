package cn.cyber_nest.pica.core.database.dao

import androidx.room.Dao
import androidx.room.Query
import androidx.room.Transaction
import androidx.room.Upsert
import cn.cyber_nest.pica.core.database.entity.PlumeSpeciesDetailEntity
import cn.cyber_nest.pica.core.database.entity.PlumeSpeciesEntity
import kotlinx.coroutines.flow.Flow

/**
 * plume_wire 图鉴缓存（目录 + 单种详情）的 DAO。
 *
 * 目录写入永远是「整表替换」：同步成功后一次事务内删旧插新，
 * 失败时压根不落库，所以列表不会在同步途中闪成空。
 */
@Dao
interface PlumeSpeciesDao {

    // ── 目录缓存 ──

    @Query("SELECT COUNT(*) FROM plume_species_cache")
    suspend fun countCatalog(): Int

    /** 已映射到本地种的条数 = 本地名录里能对到后端条目的种数 */
    @Query("SELECT COUNT(*) FROM plume_species_cache WHERE localSpeciesId IS NOT NULL")
    suspend fun countMapped(): Int

    /** 最近一次目录同步时间；空表时为 null */
    @Query("SELECT MAX(syncedAt) FROM plume_species_cache")
    suspend fun latestSyncedAt(): Long?

    @Query("SELECT * FROM plume_species_cache WHERE localSpeciesId IS NOT NULL ORDER BY localSpeciesId ASC")
    suspend fun getMappedCatalog(): List<PlumeSpeciesEntity>

    @Query("SELECT * FROM plume_species_cache WHERE localSpeciesId IS NOT NULL ORDER BY localSpeciesId ASC")
    fun observeMappedCatalog(): Flow<List<PlumeSpeciesEntity>>

    @Query("SELECT * FROM plume_species_cache WHERE localSpeciesId = :localSpeciesId LIMIT 1")
    suspend fun findByLocalSpeciesId(localSpeciesId: Int): PlumeSpeciesEntity?

    @Query("SELECT * FROM plume_species_cache WHERE backendId = :backendId LIMIT 1")
    suspend fun findByBackendId(backendId: Long): PlumeSpeciesEntity?

    @Upsert
    suspend fun upsertCatalog(entries: List<PlumeSpeciesEntity>)

    @Query("DELETE FROM plume_species_cache")
    suspend fun deleteCatalog()

    /**
     * 整表替换（同一个事务）：同步成功后调用。
     * 先删后插必须原子，否则目录 Flow 会先收到空列表；失败时事务回滚，旧缓存原样保留。
     */
    @Transaction
    suspend fun replaceCatalog(entries: List<PlumeSpeciesEntity>) {
        deleteCatalog()
        upsertCatalog(entries)
    }

    /** 目录全量（含未映射到本地种的条目），给记录中心同步建名称索引用 */
    @Query("SELECT * FROM plume_species_cache ORDER BY backendId ASC")
    suspend fun getAllCatalog(): List<PlumeSpeciesEntity>

    // ── 名录查找（给记录中心同步算 plumeSpeciesId 用） ──

    /**
     * 按中文名找后端种 id：主名或别名里的 `zh_name` 命中即算。
     *
     * 别名存在 `aliasesJson` 里（JSON 数组），这里用 LIKE 做粗筛，
     * 调用方拿到候选后仍需精确比对——名录只有 1500 来行，够快也够准。
     */
    @Query(
        """
        SELECT backendId FROM plume_species_cache
        WHERE zhName = :zhName OR aliasesJson LIKE '%' || :zhName || '%'
        ORDER BY CASE WHEN zhName = :zhName THEN 0 ELSE 1 END, backendId ASC
        LIMIT 1
        """
    )
    suspend fun findBackendIdByZhName(zhName: String): Long?

    /** 按拉丁学名找后端种 id（行里存的就是骨干名录学名，大小写不敏感比较由调用方归一） */
    @Query("SELECT backendId FROM plume_species_cache WHERE lower(scientificName) = lower(:latin) LIMIT 1")
    suspend fun findBackendIdByScientificName(latin: String): Long?

    // ── 详情缓存 ──

    @Query("SELECT * FROM plume_species_detail_cache WHERE backendId = :backendId LIMIT 1")
    suspend fun findDetail(backendId: Long): PlumeSpeciesDetailEntity?

    @Upsert
    suspend fun upsertDetail(detail: PlumeSpeciesDetailEntity)

    @Query("DELETE FROM plume_species_detail_cache")
    suspend fun deleteAllDetails()
}
