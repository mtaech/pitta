package cn.cyber_nest.pica.feature.species

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import cn.cyber_nest.pica.feature.species.data.PlumeSpeciesRepository
import cn.cyber_nest.pica.feature.species.data.SpeciesProfileState
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

/**
 * 独立的「单种后端档案」加载器，给**不是从图鉴页打开**的鸟种详情用（当前是记录页）。
 *
 * 为什么不复用 [SpeciesViewModel]：图鉴页的详情弹层读的是它当前选中种的 profile；
 * 记录页若借用同一份状态，会把图鉴页选中的种覆盖成记录页正在看的种（切回图鉴就串档）。
 * 这里单独持有一份状态，互不干扰；底层走同一个 [PlumeSpeciesRepository]，
 * 详情有 24 小时 Room 缓存，反复打开不会反复打网络。
 */
class SpeciesProfileViewModel(
    private val repository: PlumeSpeciesRepository
) : ViewModel() {

    private val _state = MutableStateFlow(SpeciesProfileState())
    val state: StateFlow<SpeciesProfileState> = _state.asStateFlow()

    private var job: Job? = null
    private var currentId: Int? = null

    /** 打开某个种的详情时调用；同一个种已加载过就不重复请求（除非 [force]）。 */
    fun load(localSpeciesId: Int, force: Boolean = false) {
        if (!force && currentId == localSpeciesId && _state.value.hasContent) return
        currentId = localSpeciesId
        job?.cancel()
        job = viewModelScope.launch {
            // 先亮出目录同步缓存里的条目（配图/档案可能已经有），再补详情与多名录名称
            _state.value = SpeciesProfileState(
                isLoading = true,
                entry = repository.cachedEntry(localSpeciesId),
            )
            launch {
                val checklists = repository.loadChecklists(localSpeciesId).getOrDefault(emptyList())
                if (checklists.isNotEmpty()) {
                    _state.value = _state.value.copy(checklists = checklists)
                }
            }
            repository.loadDetail(localSpeciesId, force)
                .onSuccess { detail ->
                    _state.value = _state.value.copy(
                        isLoading = false,
                        entry = detail.entry,
                        detail = detail,
                        errorMessage = null,
                    )
                }
                .onFailure { error ->
                    _state.value = _state.value.copy(
                        isLoading = false,
                        errorMessage = error.message ?: "档案加载失败",
                    )
                }
        }
    }

    fun retry() {
        currentId?.let { load(it, force = true) }
    }

    /** 关掉弹层时清状态：下次打开别的种不会先闪一眼上一个种的档案 */
    fun clear() {
        job?.cancel()
        currentId = null
        _state.value = SpeciesProfileState()
    }
}
