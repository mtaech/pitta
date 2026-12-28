package cn.cyber_nest.pica.feature.species

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import cn.cyber_nest.pica.core.birdreport.BirdReportRepository
import cn.cyber_nest.pica.core.birdreport.SeenSpeciesSet
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesEntry
import cn.cyber_nest.pica.core.region.RegionLibrary
import cn.cyber_nest.pica.core.region.RegionNode
import cn.cyber_nest.pica.core.repository.PicaRepository
import cn.cyber_nest.pica.feature.species.data.CatalogSyncState
import cn.cyber_nest.pica.feature.species.data.PlumeSpeciesRepository
import cn.cyber_nest.pica.feature.species.data.SpeciesProfileState
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch

@OptIn(ExperimentalCoroutinesApi::class)
class SpeciesViewModel(
    private val repository: PicaRepository,
    private val plumeSpeciesRepository: PlumeSpeciesRepository,
    private val birdReportRepository: BirdReportRepository,
) : ViewModel() {

    private val _searchQuery = MutableStateFlow("")
    val searchQuery: StateFlow<String> = _searchQuery.asStateFlow()

    private val _selectedOrder = MutableStateFlow<String?>(null)
    val selectedOrder: StateFlow<String?> = _selectedOrder.asStateFlow()

    private val _selectedFamily = MutableStateFlow<String?>(null)
    val selectedFamily: StateFlow<String?> = _selectedFamily.asStateFlow()

    /**
     * 全量鸟种。注意：速记/随手记弹窗也复用这个流，
     * 所以它**必须是全量**，不能被目录页的筛选影响。
     */
    val speciesList: StateFlow<List<BirdSpeciesEntity>> = repository.getAllSpecies()
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    // ── 地区筛选（省 → 市 → 区县 三级，与 目/科 正交，可叠加） ──

    private val _selectedProvince = MutableStateFlow<String?>(null)
    val selectedProvince: StateFlow<String?> = _selectedProvince.asStateFlow()

    private val _selectedCity = MutableStateFlow<String?>(null)
    val selectedCity: StateFlow<String?> = _selectedCity.asStateFlow()

    private val _selectedCounty = MutableStateFlow<String?>(null)
    val selectedCounty: StateFlow<String?> = _selectedCounty.asStateFlow()

    // ── 月份筛选（1~12 月，与 目/科、地区 正交，可叠加） ──

    /** 选中的日历月，"01".."12"；null = 全年 */
    private val _selectedMonth = MutableStateFlow<String?>(null)
    val selectedMonth: StateFlow<String?> = _selectedMonth.asStateFlow()

    // ── 保护等级筛选（国家一级 / 国家二级 / 三有，与 目/科、地区 正交） ──

    private val _selectedProtection = MutableStateFlow<String?>(null)
    val selectedProtection: StateFlow<String?> = _selectedProtection.asStateFlow()

    // ── 目标鸟种模式（全部 / 未见 / 已见，与地区/月份/分类正交可叠加） ──

    private val _seenFilter = MutableStateFlow(SeenFilter.ALL)
    val seenFilter: StateFlow<SeenFilter> = _seenFilter.asStateFlow()

    val seenSpeciesSet: StateFlow<SeenSpeciesSet> = birdReportRepository.seenSpeciesSet
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), SeenSpeciesSet())

    private val _regionReady = MutableStateFlow(false)
    val regionReady: StateFlow<Boolean> = _regionReady.asStateFlow()

    /**
     * 当前选中地区覆盖的鸟种 id 集合；未选任何地区时为 null（不过滤）。
     * 选了地区但数据缺失时返回空集（宁可显示 0 条，也不要误显示全部）。
     */
    val regionSpecies: StateFlow<Set<Int>?> = combine(
        _selectedProvince,
        _selectedCity,
        _selectedCounty,
    ) { province, city, county ->
        val code = county ?: city ?: province ?: return@combine null
        RegionLibrary.speciesIdsOf(code) ?: emptySet()
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), null)

    val provinceNodes: StateFlow<List<RegionNode>> = _regionReady
        .map { ready -> if (ready) RegionLibrary.provinces() else emptyList() }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    val cityNodes: StateFlow<List<RegionNode>> = combine(_regionReady, _selectedProvince) { ready, province ->
        if (ready && province != null) RegionLibrary.citiesOf(province) else emptyList()
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    val countyNodes: StateFlow<List<RegionNode>> = combine(_regionReady, _selectedCity) { ready, city ->
        if (ready && city != null) RegionLibrary.countiesOf(city) else emptyList()
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    /** 地区路径文案（面包屑用），如 "北京市 › 海淀区"；直辖市等省市同名时只显示一次 */
    val regionLabel: StateFlow<String> = combine(
        _selectedProvince,
        _selectedCity,
        _selectedCounty,
    ) { province, city, county ->
        val names = mutableListOf<String>()
        province?.let { RegionLibrary.nameOf(it)?.let(names::add) }
        city?.let { RegionLibrary.nameOf(it)?.let { n -> if (names.lastOrNull() != n) names.add(n) } }
        county?.let { RegionLibrary.nameOf(it)?.let { n -> if (names.lastOrNull() != n) names.add(n) } }
        names.joinToString(" › ")
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), "")

    /** 当前选中月份覆盖的鸟种 id 集合；未选月份时为 null（不过滤） */
    val monthSpecies: StateFlow<Set<Int>?> = _selectedMonth
        .map { month -> month?.let { RegionLibrary.monthSpeciesIds(it) ?: emptySet() } }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), null)

    /** 可选的月份（"01".."12"），供筛选台铺 chip */
    val months: StateFlow<List<String>> = _regionReady
        .map { ready -> if (ready) RegionLibrary.months() else emptyList() }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    /** 目 → 科 → 种 的两级分类树（顺序沿用名录的 id 顺序） */
    val taxonomy: StateFlow<List<SpeciesTaxonNode>> = speciesList
        .map { list -> SpeciesTaxonomy.build(list) }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    /** 当前选中目下的科列表 */
    val families: StateFlow<List<SpeciesTaxonNode>> = combine(taxonomy, _selectedOrder) { tree, order ->
        if (order == null) emptyList() else tree.firstOrNull { it.name == order }?.children ?: emptyList()
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    /** 名录里实际出现过的保护等级 + 各级种数，供筛选台铺 chip */
    val protectionNodes: StateFlow<List<SpeciesTaxonNode>> = speciesList
        .map { list -> SpeciesTaxonomy.protectionBreakdown(list) }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    /** 分类与目标鸟种筛选捆在一起，避免 combine 参数过多 */
    private data class CatalogFilters(
        val order: String?,
        val family: String?,
        val protection: String?,
        val seenFilter: SeenFilter,
    )

    private val catalogFilters: StateFlow<CatalogFilters> = combine(
        _selectedOrder,
        _selectedFamily,
        _selectedProtection,
        _seenFilter,
    ) { order, family, protection, seen -> CatalogFilters(order, family, protection, seen) }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), CatalogFilters(null, null, null, SeenFilter.ALL))

    // ── plume_wire 后端图鉴数据（目录映射 / 单种档案） ──

    /** 本地 bird_species.id → 后端条目（目录同步完成后才有内容；离线时为空） */
    val plumeIndex: StateFlow<Map<Int, PlumeSpeciesEntry>> = plumeSpeciesRepository
        .observeLocalIndex()
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyMap())

    /** 本地名录中已见过的鸟种 id 集合（本地观测 ∪ 记录中心名录） */
    val seenLocalSpeciesIds: StateFlow<Set<Int>> = combine(
        speciesList,
        seenSpeciesSet,
        plumeIndex,
    ) { list, seen, index ->
        if (seen.chineseNames.isEmpty() && seen.latinNames.isEmpty() && seen.plumeSpeciesIds.isEmpty()) {
            emptySet()
        } else {
            list.asSequence()
                .filter { sp -> seen.isSeen(sp, index[sp.id]?.id) }
                .map { it.id }
                .toHashSet()
        }
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptySet())

    /** 地区 + 月份筛选捆在一起 */
    private val regionAndMonth: StateFlow<Pair<Set<Int>?, Set<Int>?>> = combine(
        regionSpecies,
        monthSpecies,
    ) { region, month -> region to month }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), null to null)

    /** 目录页当前展示的列表：目/科/保护等级/已见状态/地区/月份 过滤后再按搜索词过滤 */
    val visibleSpecies: StateFlow<List<BirdSpeciesEntity>> = combine(
        speciesList,
        catalogFilters,
        _searchQuery,
        regionAndMonth,
        seenLocalSpeciesIds,
    ) { list, filters, query, (region, month), seenIds ->
        SpeciesTaxonomy.filter(
            all = list,
            order = filters.order,
            family = filters.family,
            query = query,
            regionSpecies = region,
            protectionLevel = filters.protection,
            monthSpecies = month,
            seenFilter = filters.seenFilter,
            seenSpeciesIds = seenIds,
        )
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    private val _selectedSpecies = MutableStateFlow<BirdSpeciesEntity?>(null)
    val selectedSpecies: StateFlow<BirdSpeciesEntity?> = _selectedSpecies.asStateFlow()

    val catalogSyncState: StateFlow<CatalogSyncState> = plumeSpeciesRepository.observeSyncState()

    private val _speciesProfile = MutableStateFlow(SpeciesProfileState())
    val speciesProfile: StateFlow<SpeciesProfileState> = _speciesProfile.asStateFlow()

    /** 详情加载任务：快速切换鸟种时取消上一个，避免慢网络把旧种的详情写回当前弹层 */
    private var profileJob: Job? = null

    /** 本地名录种子数据是否已落库（目录映射依赖它） */
    private val seedDataLoaded = CompletableDeferred<Unit>()

    init {
        viewModelScope.launch {
            try {
                repository.ensureSeedDataLoaded()
            } finally {
                // 种子加载失败也放行：最坏是后端目录映射不到本地种，不该把整个图鉴卡死
                seedDataLoaded.complete(Unit)
            }
            repository.ensureRegionDataLoaded()
            _regionReady.value = true
        }
        // 目录同步是后台增量动作：失败只影响「配图/档案」这些增强内容，不影响本地图鉴。
        // 必须等本地名录种子落库后再同步：syncCatalog 按学名/别名映射到本地 bird_species.id，
        // 名录还空着就同步，会把 1549 个后端种全部映射成 null 并缓存 7 天。
        viewModelScope.launch {
            seedDataLoaded.await()
            plumeSpeciesRepository.syncCatalog(force = false)
        }
    }

    fun onSearchQueryChange(query: String) {
        _searchQuery.value = query
    }

    /** 选中某个目：清掉科与搜索词，避免和上一次筛选叠加 */
    fun onSelectOrder(order: String?) {
        _selectedOrder.value = order
        _selectedFamily.value = null
        _searchQuery.value = ""
    }

    fun onSelectFamily(family: String?) {
        _selectedFamily.value = family
        _searchQuery.value = ""
    }

    /** 选中省：清掉市、区县与搜索词，避免与上一次地区筛选叠加 */
    fun onSelectProvince(code: String?) {
        _selectedProvince.value = code
        _selectedCity.value = null
        _selectedCounty.value = null
        _searchQuery.value = ""
    }

    /** 选中市：清掉区县与搜索词 */
    fun onSelectCity(code: String?) {
        _selectedCity.value = code
        _selectedCounty.value = null
        _searchQuery.value = ""
    }

    fun onSelectCounty(code: String?) {
        _selectedCounty.value = code
        _searchQuery.value = ""
    }

    /** 选中月份（"01".."12"）：只清搜索词 */
    fun onSelectMonth(month: String?) {
        _selectedMonth.value = month
        _searchQuery.value = ""
    }

    /** 选中保护等级：只清搜索词，目/科、地区 由它们自己的开关管 */
    fun onSelectProtection(level: String?) {
        _selectedProtection.value = level
        _searchQuery.value = ""
    }

    /** 切换目标鸟种筛选（全部 / 未见 / 已见），可与地区/月份/分类叠加 */
    fun onSelectSeenFilter(filter: SeenFilter) {
        _seenFilter.value = filter
    }

    fun clearFilters() {
        _selectedOrder.value = null
        _selectedFamily.value = null
        _selectedProvince.value = null
        _selectedCity.value = null
        _selectedCounty.value = null
        _selectedMonth.value = null
        _selectedProtection.value = null
        _seenFilter.value = SeenFilter.ALL
        _searchQuery.value = ""
    }

    fun onSelectSpecies(species: BirdSpeciesEntity?) {
        profileJob?.cancel()
        _selectedSpecies.value = species
        if (species == null) {
            _speciesProfile.value = SpeciesProfileState()
        } else {
            _speciesProfile.value = SpeciesProfileState(
                isLoading = true,
                entry = plumeSpeciesRepository.cachedEntry(species.id),
            )
            loadSpeciesProfile(species.id, force = false)
        }
    }

    /** 手动重试当前详情弹层的后端数据（离线恢复后点「重试」） */
    fun retrySpeciesProfile() {
        val species = _selectedSpecies.value ?: return
        loadSpeciesProfile(species.id, force = true)
    }

    /** 手动同步目录（列表页角标 / 长按刷新入口） */
    fun syncCatalog(force: Boolean = true) {
        viewModelScope.launch { plumeSpeciesRepository.syncCatalog(force) }
    }

    private fun loadSpeciesProfile(localSpeciesId: Int, force: Boolean) {
        profileJob?.cancel()
        profileJob = viewModelScope.launch {
            _speciesProfile.value = _speciesProfile.value.copy(
                isLoading = true,
                errorMessage = null,
            )
            // 并行拉取各名录名称，离线或空结果静默跳过且不阻塞详情展示
            launch {
                val checklists = plumeSpeciesRepository.loadChecklists(localSpeciesId)
                    .getOrDefault(emptyList())
                if (checklists.isNotEmpty()) {
                    _speciesProfile.value = _speciesProfile.value.copy(checklists = checklists)
                }
            }
            plumeSpeciesRepository.loadDetail(localSpeciesId, force)
                .onSuccess { detail ->
                    _speciesProfile.value = _speciesProfile.value.copy(
                        isLoading = false,
                        entry = detail.entry,
                        detail = detail,
                        errorMessage = null,
                    )
                }
                .onFailure { error ->
                    _speciesProfile.value = _speciesProfile.value.copy(
                        isLoading = false,
                        errorMessage = error.message ?: "档案加载失败",
                    )
                }
        }
    }

}
