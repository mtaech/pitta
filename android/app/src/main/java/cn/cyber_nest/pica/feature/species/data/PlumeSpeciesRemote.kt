package cn.cyber_nest.pica.feature.species.data

import cn.cyber_nest.pica.core.plume.PlumeApiClient
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesCatalogResponse
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesChecklistName
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesDetail

/**
 * 图鉴仓储依赖的网络能力。
 *
 * 抽成接口是为了 JVM 单测能注入假实现，不必起 MockWebServer、也不依赖解析器当天是否改完；
 * 生产实现 [PlumeApiRemote] 只做转发，不含任何 HTTP / JSON 逻辑（那些都在 core/plume）。
 */
internal interface PlumeSpeciesRemote {

    suspend fun catalogPage(limit: Int, offset: Int): Result<PlumeSpeciesCatalogResponse>

    suspend fun speciesDetail(backendId: Long): Result<PlumeSpeciesDetail>

    suspend fun speciesChecklists(backendId: Long): Result<List<PlumeSpeciesChecklistName>> =
        Result.success(emptyList())

    /** 把接口里的相对路径（如 `/api/sounds/1088253/audio`）补成可播放的绝对地址。 */
    fun resolveUrl(path: String): String
}

internal class PlumeApiRemote(private val apiClient: PlumeApiClient) : PlumeSpeciesRemote {

    override suspend fun catalogPage(limit: Int, offset: Int): Result<PlumeSpeciesCatalogResponse> =
        apiClient.getSpecies(limit = limit, offset = offset)

    override suspend fun speciesDetail(backendId: Long): Result<PlumeSpeciesDetail> =
        apiClient.getSpeciesDetail(backendId)

    override suspend fun speciesChecklists(backendId: Long): Result<List<PlumeSpeciesChecklistName>> =
        apiClient.getSpeciesChecklists(backendId)

    override fun resolveUrl(path: String): String = apiClient.resolveUrl(path)
}
