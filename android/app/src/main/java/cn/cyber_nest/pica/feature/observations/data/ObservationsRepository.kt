package cn.cyber_nest.pica.feature.observations.data

import cn.cyber_nest.pica.core.plume.PlumeApiClient
import cn.cyber_nest.pica.core.plume.model.*

class ObservationsRepository(
    private val apiClient: PlumeApiClient = PlumeApiClient()
) {
    suspend fun getMeta(): Result<PlumeMetaResponse> {
        return apiClient.getMeta()
    }

    suspend fun getObservations(
        filter: ObservationFilterState,
        limit: Int = 50,
        offset: Int = 0
    ): Result<PlumeObservationsResponse> {
        return apiClient.getObservations(
            province = filter.provinceCode.ifBlank { null },
            city = filter.cityCode.ifBlank { null },
            locId = filter.locId.ifBlank { null },
            species = filter.speciesQuery.ifBlank { null },
            family = filter.family.ifBlank { null },
            days = filter.days,
            notable = filter.notable,
            reviewed = filter.reviewed,
            hotspotOnly = filter.hotspotOnly,
            limit = limit,
            offset = offset
        )
    }

    suspend fun getSpecies(
        q: String? = null,
        family: String? = null,
        limit: Int = 100,
        offset: Int = 0
    ): Result<PlumeSpeciesCatalogResponse> {
        return apiClient.getSpecies(q = q, family = family, limit = limit, offset = offset)
    }

    suspend fun getHotspots(
        province: String? = null,
        city: String? = null,
        q: String? = null,
        limit: Int = 50
    ): Result<PlumeHotspotsResponse> {
        return apiClient.getHotspots(province = province, city = city, q = q, limit = limit)
    }

    suspend fun getRegions(): Result<PlumeRegionsResponse> {
        return apiClient.getRegions()
    }
}
