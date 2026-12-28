package cn.cyber_nest.pica.feature.lifelist

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import cn.cyber_nest.pica.core.birdreport.BirdReportAuthState
import cn.cyber_nest.pica.core.birdreport.BirdReportRepository
import cn.cyber_nest.pica.core.birdreport.CaptchaData
import cn.cyber_nest.pica.core.birdreport.PersonalSpeciesQuery
import cn.cyber_nest.pica.core.database.dao.BirdReportSummaryRow
import cn.cyber_nest.pica.core.database.dao.ObservationWithSpecies
import cn.cyber_nest.pica.core.database.entity.BirdReportRecordEntity
import cn.cyber_nest.pica.core.export.ExportService
import cn.cyber_nest.pica.core.model.LifeListStats
import cn.cyber_nest.pica.core.repository.PicaRepository
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

class LifeListViewModel(
    private val repository: PicaRepository,
    private val exportService: ExportService,
    private val birdReportRepository: BirdReportRepository
) : ViewModel() {

    val lifeListStats: StateFlow<LifeListStats> = repository.getLifeListStats()
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), LifeListStats())

    val allObservations: StateFlow<List<ObservationWithSpecies>> = repository.getAllObservations()
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    val birdReportAuthState: StateFlow<BirdReportAuthState> = birdReportRepository.authState

    /** 本地保存的记录中心原始记录条数（同步一次就落盘，离线可读） */
    val birdReportRecordCount: StateFlow<Int> = birdReportRepository.recordCount
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), 0)

    /** 今年（自然年）在记录中心见过的去重鸟种数 */
    val birdReportSpeciesThisYear: StateFlow<Int> = birdReportRepository.observeSpeciesCountInYear()
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), 0)

    /** 今年（自然年）在记录中心的原始记录（与本地观测联合去重） */
    private val birdReportRecordsThisYear: StateFlow<List<BirdReportRecordEntity>> =
        birdReportRepository.observeRecordsInYear()
            .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    /** 本年综合已见鸟种数：本地观测与记录中心跨源去重并集 */
    val effectiveSpeciesThisYear: StateFlow<Int> = combine(
        allObservations,
        birdReportRecordsThisYear
    ) { localObs, brRecords ->
        LifeSpeciesMerge.countDistinctSpeciesInYear(
            localObservations = localObs,
            birdReportRecords = brRecords,
            year = java.time.LocalDate.now().year
        )
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), 0)

    /** 本地中国鸟类名录总种数（计算覆盖率） */
    val catalogTotalCount: StateFlow<Int> = repository.getAllSpecies()
        .map { it.size }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), 0)

    /** 观鸟报告列表（一份清单一行），离线可读 */
    val birdReportReports: StateFlow<List<BirdReportSummaryRow>> =
        birdReportRepository.observeReports()
            .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    /** 当前展开的报告 id（null = 没展开） */
    private val _openedReportId = MutableStateFlow<Long?>(null)
    val openedReportId: StateFlow<Long?> = _openedReportId.asStateFlow()

    /** 当前展开报告里的鸟种明细；未展开时为空 */
    val openedReportRecords: StateFlow<List<BirdReportRecordEntity>> = _openedReportId
        .flatMapLatest { id ->
            if (id == null) flowOf(emptyList())
            else birdReportRepository.observeRecordsOfReport(id)
        }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    fun openReport(activityId: Long?) {
        _openedReportId.value = activityId
    }

    /** 报告列表弹层开关 */
    private val _showReportsSheet = MutableStateFlow(false)
    val showReportsSheet: StateFlow<Boolean> = _showReportsSheet.asStateFlow()

    fun setReportsSheetVisible(visible: Boolean) {
        _showReportsSheet.value = visible
        if (!visible) _openedReportId.value = null
    }

    // ── 生涯鸟种（记录中心名录 + 本地名录补拼音/保护级别） ──

    private val _lifeSpeciesFilter = MutableStateFlow(LifeSpeciesFilter())
    val lifeSpeciesFilter: StateFlow<LifeSpeciesFilter> = _lifeSpeciesFilter.asStateFlow()

    /** 当前展开的鸟种（null = 列表态） */
    private val _openedSpeciesName = MutableStateFlow<String?>(null)
    val openedSpeciesName: StateFlow<String?> = _openedSpeciesName.asStateFlow()

    /** 展开的那个种的全部观察记录（首见时间/地点从这里取） */
    val openedSpeciesRecords: StateFlow<List<BirdReportRecordEntity>> = _openedSpeciesName
        .flatMapLatest { name ->
            if (name == null) flowOf(emptyList())
            else birdReportRepository.observeRecordsOfSpecies(name)
        }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    /**
     * 全部生涯鸟种行（未筛选）：本地观测记录 + 记录中心名录两源合并（[LifeSpeciesMerge]），
     * 本地名录按中文名/学名接通拼音与保护级别。
     * 与旧实现的差别：本地独有（未上报记录中心）的种也在清单里——
     * 旧版只从记录中心名录表构建，没同步过就是一张空清单。
     */
    private val allLifeSpecies: StateFlow<List<LifeSpeciesRow>> = combine(
        repository.getAllObservations(),
        birdReportRepository.syncedSpeciesList,
        repository.getAllSpecies()
    ) { localObservations, birdReportSpecies, localSpecies ->
        val rows = LifeSpeciesMerge.birdReportRows(birdReportSpecies) +
            LifeSpeciesMerge.localRows(localObservations)
        LifeSpeciesMerge.assignRowLiferNumbers(LifeSpeciesMerge.merge(rows, localSpecies))
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    /**
     * 展开单种的跨源合并观察明细（记录中心 + 本地观测）。
     */
    val openedSpeciesSightings: StateFlow<List<LifeSpeciesSighting>> = combine(
        _openedSpeciesName,
        allLifeSpecies,
        openedSpeciesRecords,
        allObservations
    ) { name, rows, brRecords, localObs ->
        if (name == null) {
            emptyList()
        } else {
            val latin = rows.firstOrNull { it.taxonName == name }?.latinName
            LifeSpeciesMerge.mergeSightings(
                birdReportRecords = brRecords,
                localObservations = localObs,
                taxonName = name,
                latinName = latin
            )
        }
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    /**
     * 「我的」页生涯鸟种卡片的合并条目（本地 + 记录中心，见 [LifeSpeciesMerge.mergeEntries]），
     * 按首见时间倒序，没时间的排最后。
     */
    val mergedLifeListEntries: StateFlow<List<MergedLifeListEntry>> = combine(
        repository.getAllObservations(),
        birdReportRepository.syncedSpeciesList,
        birdReportRepository.speciesBirdTotals,
        repository.getAllSpecies()
    ) { localObservations, birdReportSpecies, birdTotals, localSpecies ->
        val rows = LifeSpeciesMerge.birdReportRows(birdReportSpecies) +
            LifeSpeciesMerge.localRows(localObservations)
        val merged = LifeSpeciesMerge.mergeEntries(rows, localSpecies, birdTotals)
        LifeSpeciesMerge.assignLiferNumbers(merged)
            .sortedWith(compareByDescending<MergedLifeListEntry> { it.firstSeenTime ?: "" }.thenBy { it.taxonName })
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    /** 筛选后的生涯鸟种列表 */
    val lifeSpeciesRows: StateFlow<List<LifeSpeciesRow>> = combine(
        allLifeSpecies,
        _lifeSpeciesFilter
    ) { rows, filter -> LifeSpeciesFiltering.apply(rows, filter) }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    /** 加新年份下拉项 */
    val lifeSpeciesYears: StateFlow<List<String>> = allLifeSpecies
        .map { LifeSpeciesFiltering.availableYears(it) }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    /** 保护级别下拉项 */
    val lifeSpeciesProtections: StateFlow<List<String>> = allLifeSpecies
        .map { LifeSpeciesFiltering.availableProtections(it) }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    /** 生涯鸟种总数（未筛选），用于标题计数 */
    val lifeSpeciesTotal: StateFlow<Int> = allLifeSpecies
        .map { it.size }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), 0)

    fun setLifeSpeciesQuery(query: String) {
        _lifeSpeciesFilter.value = _lifeSpeciesFilter.value.copy(query = query)
    }

    fun setLifeSpeciesYear(year: String?) {
        _lifeSpeciesFilter.value = _lifeSpeciesFilter.value.copy(year = year)
    }

    fun setLifeSpeciesProtection(level: String?) {
        _lifeSpeciesFilter.value = _lifeSpeciesFilter.value.copy(protection = level)
    }

    fun clearLifeSpeciesFilters() {
        _lifeSpeciesFilter.value = LifeSpeciesFilter(query = _lifeSpeciesFilter.value.query)
    }

    fun openLifeSpecies(name: String?) {
        _openedSpeciesName.value = name
    }

    /** 直接打开指定鸟种的单种详情弹层（原子设置，防止 setLifeSpeciesSheetVisible 清空展开态） */
    fun openLifeSpeciesDetail(taxonName: String) {
        _openedSpeciesName.value = taxonName
        _showLifeSpeciesSheet.value = true
    }

    /** 生涯鸟种弹层开关 */
    private val _showLifeSpeciesSheet = MutableStateFlow(false)
    val showLifeSpeciesSheet: StateFlow<Boolean> = _showLifeSpeciesSheet.asStateFlow()

    /** 打开/关闭生涯鸟种弹层；关闭时清空筛选与展开的种，下次打开是干净状态。 */
    fun setLifeSpeciesSheetVisible(visible: Boolean) {
        _showLifeSpeciesSheet.value = visible
        _openedSpeciesName.value = null
        if (!visible) _lifeSpeciesFilter.value = LifeSpeciesFilter()
    }

    // 鸟种数据查询弹层（区县×种 / 年月×种，复刻 bird_report_import 的聚合口径）

    private val _showSpeciesStatsSheet = MutableStateFlow(false)
    val showSpeciesStatsSheet: StateFlow<Boolean> = _showSpeciesStatsSheet.asStateFlow()

    private val _speciesStats = MutableStateFlow<PersonalSpeciesQuery.Stats?>(null)
    val speciesStats: StateFlow<PersonalSpeciesQuery.Stats?> = _speciesStats.asStateFlow()

    private val _speciesStatsLoading = MutableStateFlow(false)
    val speciesStatsLoading: StateFlow<Boolean> = _speciesStatsLoading.asStateFlow()

    /**
     * 打开/关闭鸟种数据查询弹层。
     *
     * 每次打开都重算一遍：记录中心整表替换式同步后本地数据会变，缓存容易拿旧数；
     * 几千条记录在内存里聚合是毫秒级的事，不值得为它做失效管理。
     */
    fun setSpeciesStatsSheetVisible(visible: Boolean) {
        _showSpeciesStatsSheet.value = visible
        if (visible) loadSpeciesStats()
    }

    private fun loadSpeciesStats() {
        if (_speciesStatsLoading.value) return
        viewModelScope.launch {
            _speciesStatsLoading.value = true
            try {
                val records = birdReportRepository.allRecords()
                val localObs = repository.getAllObservations().first()
                _speciesStats.value = withContext(Dispatchers.Default) {
                    PersonalSpeciesQuery.aggregate(
                        records = records,
                        localObservations = localObs
                    )
                }
            } finally {
                _speciesStatsLoading.value = false
            }
        }
    }

    // 观鸟总览弹层（生涯成就 + 观鸟记录中心合并卡片的分类详情）

    private val _showOverviewSheet = MutableStateFlow(false)
    val showOverviewSheet: StateFlow<Boolean> = _showOverviewSheet.asStateFlow()

    fun setOverviewSheetVisible(visible: Boolean) {
        _showOverviewSheet.value = visible
    }

    /** 总览跳到具体分类弹层时先收起总览：两层 ModalBottomSheet 叠着，返回手势很别扭 */
    fun openReportsFromOverview() {
        _showOverviewSheet.value = false
        _showReportsSheet.value = true
    }

    fun openSpeciesStatsFromOverview() {
        _showOverviewSheet.value = false
        setSpeciesStatsSheetVisible(true)
    }

    fun openLifeSpeciesFromOverview() {
        _showOverviewSheet.value = false
        _showLifeSpeciesSheet.value = true
    }

    private val _isSyncing = MutableStateFlow(false)
    val isSyncing: StateFlow<Boolean> = _isSyncing.asStateFlow()

    private val _showLoginDialog = MutableStateFlow(false)
    val showLoginDialog: StateFlow<Boolean> = _showLoginDialog.asStateFlow()

    private val _isLoggingIn = MutableStateFlow(false)
    val isLoggingIn: StateFlow<Boolean> = _isLoggingIn.asStateFlow()

    private val _loginError = MutableStateFlow<String?>(null)
    val loginError: StateFlow<String?> = _loginError.asStateFlow()

    private val _captchaData = MutableStateFlow<CaptchaData?>(null)
    val captchaData: StateFlow<CaptchaData?> = _captchaData.asStateFlow()

    private val _isCaptchaLoading = MutableStateFlow(false)
    val isCaptchaLoading: StateFlow<Boolean> = _isCaptchaLoading.asStateFlow()

    private val _toastMessage = MutableStateFlow<String?>(null)
    val toastMessage: StateFlow<String?> = _toastMessage.asStateFlow()

    private val _exportContent = MutableStateFlow<String?>(null)
    val exportContent: StateFlow<String?> = _exportContent.asStateFlow()

    fun exportToCsv() {
        val list = allObservations.value
        _exportContent.value = exportService.exportToCsv(list)
    }

    fun clearExport() {
        _exportContent.value = null
    }

    fun clearToast() {
        _toastMessage.value = null
    }

    fun openLoginDialog() {
        _loginError.value = null
        _showLoginDialog.value = true
        fetchCaptcha()
    }

    fun dismissLoginDialog() {
        if (!_isLoggingIn.value) {
            _showLoginDialog.value = false
            _loginError.value = null
        }
    }

    fun fetchCaptcha() {
        viewModelScope.launch {
            _isCaptchaLoading.value = true
            val res = birdReportRepository.getCaptcha()
            res.fold(
                onSuccess = {
                    _captchaData.value = it
                    _isCaptchaLoading.value = false
                },
                onFailure = {
                    _isCaptchaLoading.value = false
                    _loginError.value = "获取验证码失败: ${it.localizedMessage}"
                }
            )
        }
    }

    fun login(
        account: String,
        password: String,
        vercode: String,
        authToken: String,
        rememberAccount: Boolean
    ) {
        viewModelScope.launch {
            _isLoggingIn.value = true
            _loginError.value = null
            val res = birdReportRepository.login(account, password, vercode, authToken, rememberAccount)
            res.fold(
                onSuccess = {
                    _isLoggingIn.value = false
                    _showLoginDialog.value = false
                    _toastMessage.value = "观鸟记录中心登录成功，已同步生涯鸟种！"
                },
                onFailure = {
                    _isLoggingIn.value = false
                    _loginError.value = it.localizedMessage ?: "登录失败，请检查账号密码及验证码"
                    // 验证码输入失败通常需要换新图重试
                    fetchCaptcha()
                }
            )
        }
    }

    fun syncBirdReport() {
        if (_isSyncing.value) return
        viewModelScope.launch {
            _isSyncing.value = true
            val res = birdReportRepository.syncRecords()
            _isSyncing.value = false
            res.fold(
                onSuccess = { count ->
                    _toastMessage.value = "同步完成！共同步 $count 种个人生涯鸟类"
                },
                onFailure = {
                    _toastMessage.value = "同步失败: ${it.localizedMessage}"
                    if (it is cn.cyber_nest.pica.core.birdreport.BirdReportAuthException) {
                        openLoginDialog()
                    }
                }
            )
        }
    }

    fun logoutBirdReport() {
        viewModelScope.launch {
            birdReportRepository.logout()
            _toastMessage.value = "已退出观鸟记录中心"
        }
    }

    /** 单份记录中心报告导出为 eBird CSV 并回调分享 */
    fun exportSingleReportToEbirdCsv(
        records: List<BirdReportRecordEntity>,
        onReady: (fileName: String, bytes: ByteArray) -> Unit
    ) {
        viewModelScope.launch {
            val res = birdReportRepository.exportReportToEbirdCsv(records)
            res.fold(
                onSuccess = { (fileName, bytes) ->
                    onReady(fileName, bytes)
                },
                onFailure = {
                    _toastMessage.value = "导出 eBird CSV 失败：${it.localizedMessage ?: "未知错误"}"
                }
            )
        }
    }

    /** 全量记录中心报告打包导出为 eBird ZIP 并回调分享 */
    fun exportAllReportsToEbirdZip(
        onReady: (fileName: String, bytes: ByteArray, reportCount: Int) -> Unit
    ) {
        viewModelScope.launch {
            val res = birdReportRepository.exportAllReportsToEbirdZip()
            res.fold(
                onSuccess = { (fileName, bytes, count) ->
                    onReady(fileName, bytes, count)
                },
                onFailure = {
                    _toastMessage.value = "全量导出失败：${it.localizedMessage ?: "未知错误"}"
                }
            )
        }
    }
}
