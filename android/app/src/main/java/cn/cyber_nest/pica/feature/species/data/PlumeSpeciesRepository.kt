package cn.cyber_nest.pica.feature.species.data

import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesChecklistName
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesDetail
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesEntry
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.StateFlow

/**
 * 图鉴目录与 plume_wire 后端的同步状态（列表页状态角标 / 手动刷新用）。
 *
 * 缓存策略由实现决定，但语义固定：
 * - [isSyncing] 为 true 时 [errorMessage] 必为 null；同步失败不清空既有缓存。
 * - [mappedSpeciesCount] 是**本地名录**里能对到后端条目的种数（不是后端条目数）。
 */
data class CatalogSyncState(
    val isSyncing: Boolean = false,
    val syncedAt: Long? = null,
    val backendSpeciesCount: Int = 0,
    val mappedSpeciesCount: Int = 0,
    val errorMessage: String? = null,
)

/**
 * 单种详情（物种档案 + 配图 + 录音 + 近 30 天鸟讯 + 各名录名称）的加载状态。
 *
 * [entry] 来自目录同步的缓存（可能先到）；[detail] 是 `GET /api/species/{id}` 的结果。
 * 两者都可能为 null：离线 / 后端没有这个种 / 还没同步过。UI 必须按「没有就不渲染」处理。
 */
data class SpeciesProfileState(
    val isLoading: Boolean = false,
    val entry: PlumeSpeciesEntry? = null,
    val detail: PlumeSpeciesDetail? = null,
    val checklists: List<PlumeSpeciesChecklistName> = emptyList(),
    val errorMessage: String? = null,
) {
    val hasContent: Boolean get() = entry != null || detail != null
}

/**
 * 图鉴的后端数据仓储。
 *
 * 职责边界：
 * 1. 把 `GET /api/species` 的全量目录落到本地缓存，并按学名／别名建立
 *    「本地 bird_species.id → 后端物种」的映射；
 * 2. 按需拉 `GET /api/species/{id}`（物种档案、配图、录音、近期鸟讯）并缓存；
 * 3. 按需拉 `GET /api/species/{id}/checklists`（多权威名录名称对照）；
 * 4. **只做网络与缓存**：中文标签、展示文案、许可署名的排版在 UI 层。
 *
 * 所有 suspend 方法都不抛异常，失败走 Result；离线是常态，不是异常路径。
 */
interface PlumeSpeciesRepository {

    /** 本地 bird_species.id → 后端条目（只含映射成功的种）。 */
    fun observeLocalIndex(): Flow<Map<Int, PlumeSpeciesEntry>>

    fun observeSyncState(): StateFlow<CatalogSyncState>

    /**
     * 同步后端目录（分页拉全量）。[force] = false 时若缓存仍新鲜则直接返回现有状态。
     * 同步失败时保留旧缓存，只更新 [CatalogSyncState.errorMessage]。
     */
    suspend fun syncCatalog(force: Boolean = false): Result<CatalogSyncState>

    /** 加载单种详情；[force] = false 时优先用缓存。失败不抛异常。 */
    suspend fun loadDetail(localSpeciesId: Int, force: Boolean = false): Result<PlumeSpeciesDetail>

    /** 加载单种在各名录下的名称对照；离线或未映射时返回空/失败，由调用方静默跳过。 */
    suspend fun loadChecklists(localSpeciesId: Int): Result<List<PlumeSpeciesChecklistName>> =
        Result.success(emptyList())

    /** 缓存里的后端条目（同步尚未完成时为 null）。 */
    fun cachedEntry(localSpeciesId: Int): PlumeSpeciesEntry?
}
