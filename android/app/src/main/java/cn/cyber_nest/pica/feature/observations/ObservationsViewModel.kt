package cn.cyber_nest.pica.feature.observations

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import cn.cyber_nest.pica.core.birdreport.BirdReportRepository
import cn.cyber_nest.pica.core.birdreport.SeenSpeciesSet
import cn.cyber_nest.pica.feature.observations.data.ObservationsRepository
import cn.cyber_nest.pica.core.plume.model.ObservationFilterState
import cn.cyber_nest.pica.core.plume.model.PlumeSighting
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

data class ObservationsUiState(
    val isLoading: Boolean = false,
    val isRefreshing: Boolean = false,
    val isLoadingMore: Boolean = false,
    val items: List<PlumeSighting> = emptyList(),
    val total: Int = 0,             // 组数（按鸟种 × 地点 × 地区聚合）
    val totalRecords: Int = 0,      // 原始记录总条数
    val dataUpdatedAt: String? = null,
    val isStale: Boolean = false,
    val errorMessage: String? = null,
    val hasMore: Boolean = false,
)

class ObservationsViewModel(
    private val repository: ObservationsRepository,
    private val birdReportRepository: BirdReportRepository
) : ViewModel() {

    private val pageSize = 50

    val seenSpeciesSet: StateFlow<SeenSpeciesSet> = birdReportRepository.seenSpeciesSet
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), SeenSpeciesSet())

    private val _filterState = MutableStateFlow(ObservationFilterState())
    val filterState: StateFlow<ObservationFilterState> = _filterState.asStateFlow()

    private val _uiState = MutableStateFlow(ObservationsUiState(isLoading = true))
    val uiState: StateFlow<ObservationsUiState> = _uiState.asStateFlow()

    private var currentJob: Job? = null
    private var currentOffset = 0

    init {
        loadInitial()
    }

    private fun loadInitial() {
        viewModelScope.launch {
            // 先尝试拉取 meta 刷新状态
            repository.getMeta().onSuccess { meta ->
                _uiState.update {
                    it.copy(
                        dataUpdatedAt = meta.dataUpdatedAt,
                        isStale = meta.stale
                    )
                }
            }
            refreshData(isInitial = true)
        }
    }

    fun refresh() {
        if (_uiState.value.isRefreshing) return
        _uiState.update { it.copy(isRefreshing = true, errorMessage = null) }
        refreshData(isInitial = false)
    }

    private fun refreshData(isInitial: Boolean) {
        currentJob?.cancel()
        currentJob = viewModelScope.launch {
            if (isInitial) {
                _uiState.update { it.copy(isLoading = true, errorMessage = null) }
            }
            currentOffset = 0
            val filter = _filterState.value
            val isLiferMode = filter.onlyLifers
            val seen = seenSpeciesSet.value

            val collectedItems = mutableListOf<PlumeSighting>()
            var backendOffset = 0
            var backendTotal = 0
            var backendTotalRecords = 0
            var lastDataUpdatedAt: String? = null
            var backendHasMore = true
            var fetchError: Throwable? = null

            // 加新模式下自动多页预探测（最多连续拉取 4 页），尽量为用户凑满一页新鸟种
            val maxPagesToProbe = if (isLiferMode) 4 else 1
            var pagesProbed = 0

            while (pagesProbed < maxPagesToProbe && backendHasMore) {
                val result = repository.getObservations(
                    filter = filter,
                    limit = pageSize,
                    offset = backendOffset
                )

                if (result.isFailure) {
                    fetchError = result.exceptionOrNull()
                    break
                }

                val resp = result.getOrThrow()
                backendTotal = resp.total
                backendTotalRecords = resp.totalRecords
                lastDataUpdatedAt = resp.dataUpdatedAt
                pagesProbed++

                val newRawItems = resp.items
                if (newRawItems.isEmpty()) {
                    backendHasMore = false
                    break
                }

                backendOffset += newRawItems.size
                backendHasMore = backendOffset < backendTotal

                val itemsToKeep = if (isLiferMode) {
                    newRawItems.filter { seen.isLifer(it) }
                } else {
                    newRawItems
                }
                collectedItems.addAll(itemsToKeep)

                if (!isLiferMode || collectedItems.size >= 15) {
                    break
                }
            }

            if (fetchError != null && collectedItems.isEmpty()) {
                _uiState.update {
                    it.copy(
                        isLoading = false,
                        isRefreshing = false,
                        errorMessage = fetchError.localizedMessage ?: "加载鸟讯失败"
                    )
                }
            } else {
                currentOffset = backendOffset
                val distinctItems = collectedItems.distinctBy { it.id }
                val calculatedTotalRecords = if (isLiferMode) {
                    distinctItems.sumOf { it.sightingCount }
                } else {
                    backendTotalRecords
                }
                _uiState.update {
                    it.copy(
                        isLoading = false,
                        isRefreshing = false,
                        items = distinctItems,
                        total = if (isLiferMode) distinctItems.size else backendTotal,
                        totalRecords = calculatedTotalRecords,
                        dataUpdatedAt = lastDataUpdatedAt ?: it.dataUpdatedAt,
                        errorMessage = null,
                        hasMore = backendHasMore
                    )
                }
            }
        }
    }

    fun loadMore() {
        val state = _uiState.value
        if (state.isLoading || state.isRefreshing || state.isLoadingMore || !state.hasMore) return

        _uiState.update { it.copy(isLoadingMore = true) }
        viewModelScope.launch {
            val filter = _filterState.value
            val isLiferMode = filter.onlyLifers
            val seen = seenSpeciesSet.value

            val collectedItems = mutableListOf<PlumeSighting>()
            var backendOffset = currentOffset
            var backendTotal = state.total
            var backendTotalRecords = state.totalRecords
            var lastDataUpdatedAt: String? = null
            var backendHasMore = true
            var fetchError: Throwable? = null

            val maxPagesToProbe = if (isLiferMode) 4 else 1
            var pagesProbed = 0

            while (pagesProbed < maxPagesToProbe && backendHasMore) {
                val result = repository.getObservations(
                    filter = filter,
                    limit = pageSize,
                    offset = backendOffset
                )

                if (result.isFailure) {
                    fetchError = result.exceptionOrNull()
                    break
                }

                val resp = result.getOrThrow()
                backendTotal = resp.total
                backendTotalRecords = resp.totalRecords
                lastDataUpdatedAt = resp.dataUpdatedAt
                pagesProbed++

                val newRawItems = resp.items
                if (newRawItems.isEmpty()) {
                    backendHasMore = false
                    break
                }

                backendOffset += newRawItems.size
                backendHasMore = backendOffset < backendTotal

                val itemsToKeep = if (isLiferMode) {
                    newRawItems.filter { seen.isLifer(it) }
                } else {
                    newRawItems
                }
                collectedItems.addAll(itemsToKeep)

                if (!isLiferMode || collectedItems.size >= 15) {
                    break
                }
            }

            if (fetchError != null && collectedItems.isEmpty()) {
                _uiState.update {
                    it.copy(
                        isLoadingMore = false,
                        errorMessage = fetchError.localizedMessage ?: "加载更多失败"
                    )
                }
            } else {
                currentOffset = backendOffset
                val combined = (state.items + collectedItems).distinctBy { it.id }
                val calculatedTotalRecords = if (isLiferMode) {
                    combined.sumOf { it.sightingCount }
                } else {
                    backendTotalRecords
                }
                _uiState.update {
                    it.copy(
                        isLoadingMore = false,
                        items = combined,
                        total = if (isLiferMode) combined.size else backendTotal,
                        totalRecords = calculatedTotalRecords,
                        dataUpdatedAt = lastDataUpdatedAt ?: it.dataUpdatedAt,
                        hasMore = backendHasMore
                    )
                }
            }
        }
    }

    fun updateFilter(update: (ObservationFilterState) -> ObservationFilterState) {
        _filterState.update(update)
        refresh()
    }

    fun setRegion(provinceCode: String, provinceName: String, cityCode: String, cityName: String) {
        updateFilter {
            it.copy(
                provinceCode = provinceCode,
                provinceName = provinceName,
                cityCode = cityCode,
                cityName = cityName,
                locId = "",
                locName = ""
            )
        }
    }

    fun setHotspot(locId: String, locName: String) {
        updateFilter {
            it.copy(
                locId = locId,
                locName = locName
            )
        }
    }

    fun setDays(days: Int) {
        updateFilter { it.copy(days = days) }
    }

    fun toggleNotable() {
        updateFilter { it.copy(notable = !it.notable) }
    }

    fun toggleHotspotOnly() {
        updateFilter { it.copy(hotspotOnly = !it.hotspotOnly) }
    }

    fun toggleOnlyLifers() {
        updateFilter { it.copy(onlyLifers = !it.onlyLifers) }
    }

    /** 只看含 eBird 人工审核记录的组（服务端 reviewed=1）。 */
    fun toggleReviewed() {
        updateFilter { it.copy(reviewed = !it.reviewed) }
    }

    fun setSpeciesQuery(query: String) {
        updateFilter { it.copy(speciesQuery = query.trim()) }
    }

    fun resetFilters() {
        _filterState.value = ObservationFilterState()
        refresh()
    }

    fun clearErrorMessage() {
        _uiState.update { it.copy(errorMessage = null) }
    }
}
