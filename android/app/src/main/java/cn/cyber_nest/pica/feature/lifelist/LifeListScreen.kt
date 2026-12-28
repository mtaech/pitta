package cn.cyber_nest.pica.feature.lifelist

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.widget.Toast
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.BarChart
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.Description
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Stars
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import cn.cyber_nest.pica.core.export.EbirdShareHelper
import cn.cyber_nest.pica.feature.lifelist.ui.BirdReportLoginDialog
import cn.cyber_nest.pica.feature.lifelist.ui.BirdReportReportsSheet
import cn.cyber_nest.pica.feature.lifelist.ui.BirdingOverviewCard
import cn.cyber_nest.pica.feature.lifelist.ui.BirdingOverviewSheet
import cn.cyber_nest.pica.feature.lifelist.ui.LifeSpeciesSheet
import cn.cyber_nest.pica.feature.lifelist.ui.PersonalSpeciesStatsSheet
import cn.cyber_nest.pica.feature.lifelist.ui.mergedLifeSummaryOf
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.component.PicaChip
import cn.cyber_nest.pica.ui.component.PicaEmptyState
import cn.cyber_nest.pica.ui.component.PicaPageHeader
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.component.PicaProtectionBadge
import cn.cyber_nest.pica.ui.component.PicaSectionHeader
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner2
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaType
import org.koin.androidx.compose.koinViewModel

private sealed interface CareerQuickFilter {
    data object All : CareerQuickFilter
    data object Protected : CareerQuickFilter
    data class Year(val year: String) : CareerQuickFilter
}

private val KEY_PROTECTED_LEVELS = setOf("国家一级", "国家二级", "三有")

@Composable
fun LifeListScreen(
    lifeListViewModel: LifeListViewModel = koinViewModel(),
    onOpenSettings: () -> Unit = {}
) {
    val observations by lifeListViewModel.allObservations.collectAsStateWithLifecycle()
    val exportContent by lifeListViewModel.exportContent.collectAsStateWithLifecycle()

    val birdReportAuthState by lifeListViewModel.birdReportAuthState.collectAsStateWithLifecycle()
    val birdReportRecordCount by lifeListViewModel.birdReportRecordCount.collectAsStateWithLifecycle()
    val effectiveSpeciesThisYear by lifeListViewModel.effectiveSpeciesThisYear.collectAsStateWithLifecycle()
    val catalogTotalCount by lifeListViewModel.catalogTotalCount.collectAsStateWithLifecycle()
    val birdReportReports by lifeListViewModel.birdReportReports.collectAsStateWithLifecycle()
    val openedReportId by lifeListViewModel.openedReportId.collectAsStateWithLifecycle()
    val openedReportRecords by lifeListViewModel.openedReportRecords.collectAsStateWithLifecycle()
    val showReportsSheet by lifeListViewModel.showReportsSheet.collectAsStateWithLifecycle()
    val showOverviewSheet by lifeListViewModel.showOverviewSheet.collectAsStateWithLifecycle()
    val showSpeciesStatsSheet by lifeListViewModel.showSpeciesStatsSheet.collectAsStateWithLifecycle()
    val speciesStats by lifeListViewModel.speciesStats.collectAsStateWithLifecycle()
    val speciesStatsLoading by lifeListViewModel.speciesStatsLoading.collectAsStateWithLifecycle()
    val lifeSpeciesRows by lifeListViewModel.lifeSpeciesRows.collectAsStateWithLifecycle()
    val lifeSpeciesFilter by lifeListViewModel.lifeSpeciesFilter.collectAsStateWithLifecycle()
    val lifeSpeciesYears by lifeListViewModel.lifeSpeciesYears.collectAsStateWithLifecycle()
    val lifeSpeciesProtections by lifeListViewModel.lifeSpeciesProtections.collectAsStateWithLifecycle()
    val lifeSpeciesTotal by lifeListViewModel.lifeSpeciesTotal.collectAsStateWithLifecycle()
    val openedSpeciesName by lifeListViewModel.openedSpeciesName.collectAsStateWithLifecycle()
    val openedSpeciesSightings by lifeListViewModel.openedSpeciesSightings.collectAsStateWithLifecycle()
    val showLifeSpeciesSheet by lifeListViewModel.showLifeSpeciesSheet.collectAsStateWithLifecycle()
    val isSyncing by lifeListViewModel.isSyncing.collectAsStateWithLifecycle()
    val showLoginDialog by lifeListViewModel.showLoginDialog.collectAsStateWithLifecycle()
    val isLoggingIn by lifeListViewModel.isLoggingIn.collectAsStateWithLifecycle()
    val loginError by lifeListViewModel.loginError.collectAsStateWithLifecycle()
    val captchaData by lifeListViewModel.captchaData.collectAsStateWithLifecycle()
    val isCaptchaLoading by lifeListViewModel.isCaptchaLoading.collectAsStateWithLifecycle()
    val toastMessage by lifeListViewModel.toastMessage.collectAsStateWithLifecycle()

    val context = LocalContext.current
    val scheme = MaterialTheme.colorScheme

    LaunchedEffect(toastMessage) {
        toastMessage?.let {
            Toast.makeText(context, it, Toast.LENGTH_SHORT).show()
            lifeListViewModel.clearToast()
        }
    }

    val mergedLifeListEntries by lifeListViewModel.mergedLifeListEntries.collectAsStateWithLifecycle()
    val mergedLifeSummary = remember(mergedLifeListEntries, catalogTotalCount) {
        mergedLifeSummaryOf(
            entries = mergedLifeListEntries,
            catalogTotalCount = catalogTotalCount
        )
    }

    var sortByFrequency by remember { mutableStateOf(false) }
    var quickFilter by remember { mutableStateOf<CareerQuickFilter>(CareerQuickFilter.All) }

    val availableYears = remember(mergedLifeListEntries) {
        mergedLifeListEntries
            .mapNotNull { it.firstSeenTime?.takeIf { t -> t.length >= 4 }?.substring(0, 4) }
            .distinct()
            .sortedDescending()
    }

    val displayedEntries = remember(mergedLifeListEntries, quickFilter, sortByFrequency) {
        val filtered = when (val f = quickFilter) {
            CareerQuickFilter.All -> mergedLifeListEntries
            CareerQuickFilter.Protected -> mergedLifeListEntries.filter {
                LifeSpeciesFiltering.normalizeProtection(it.protectionLevel) in KEY_PROTECTED_LEVELS
            }
            is CareerQuickFilter.Year -> mergedLifeListEntries.filter {
                it.firstSeenTime?.startsWith(f.year) == true
            }
        }
        if (sortByFrequency) {
            filtered.sortedWith(
                compareByDescending<MergedLifeListEntry> { it.sightingCount }
                    .thenByDescending { it.firstSeenTime ?: "" }
                    .thenBy { it.taxonName }
            )
        } else {
            filtered
        }
    }

    val groupByYear = !sortByFrequency && quickFilter !is CareerQuickFilter.Year
    val groupedByYear = remember(displayedEntries, groupByYear) {
        if (!groupByYear) {
            emptyList()
        } else {
            displayedEntries
                .groupBy { it.firstSeenTime?.takeIf { t -> t.length >= 4 }?.substring(0, 4) ?: "未记日期" }
                .entries
                .toList()
        }
    }

    val listState = rememberLazyListState()
    val showCompactHeaderStats by remember {
        derivedStateOf { listState.firstVisibleItemIndex > 0 }
    }

    Column(modifier = Modifier.fillMaxSize()) {
        PicaPageHeader(
            title = "我的",
            subtitle = if (showCompactHeaderStats && mergedLifeSummary.speciesCount > 0) {
                "${mergedLifeSummary.speciesCount} 种  ${mergedLifeSummary.sightingCount} 次记录"
            } else {
                null
            },
            trailing = {
                IconButton(
                    onClick = onOpenSettings,
                    modifier = Modifier.size(40.dp)
                ) {
                    Icon(
                        imageVector = Icons.Default.Settings,
                        contentDescription = "设置",
                        tint = scheme.onSurface,
                        modifier = Modifier.size(20.dp)
                    )
                }
            }
        )

        LazyColumn(
            state = listState,
            modifier = Modifier.fillMaxSize(),
            contentPadding = PaddingValues(
                start = PicaSpace.Screen,
                end = PicaSpace.Screen,
                top = PicaSpace.xs,
                bottom = PicaSpace.ListTail
            ),
            verticalArrangement = Arrangement.spacedBy(PicaSpace.sm)
        ) {
            item(key = "overview_hero") {
                BirdingOverviewCard(
                    summary = mergedLifeSummary,
                    authState = birdReportAuthState,
                    speciesThisYear = effectiveSpeciesThisYear,
                    isSyncing = isSyncing,
                    onClick = { lifeListViewModel.setOverviewSheetVisible(true) }
                )
            }

            item(key = "archive_shortcuts") {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                ) {
                    CareerArchiveTile(
                        icon = Icons.Default.Search,
                        label = "生涯检索",
                        countText = "${mergedLifeListEntries.size} 种",
                        onClick = { lifeListViewModel.setLifeSpeciesSheetVisible(true) },
                        modifier = Modifier.weight(1f)
                    )
                    CareerArchiveTile(
                        icon = Icons.Default.Description,
                        label = "观鸟报告",
                        countText = "${birdReportReports.size} 份",
                        onClick = { lifeListViewModel.setReportsSheetVisible(true) },
                        modifier = Modifier.weight(1f)
                    )
                    CareerArchiveTile(
                        icon = Icons.Default.BarChart,
                        label = "地区月份",
                        countText = if (birdReportRecordCount > 0) "$birdReportRecordCount 条" else "统计",
                        onClick = { lifeListViewModel.setSpeciesStatsSheetVisible(true) },
                        modifier = Modifier.weight(1f)
                    )
                }
            }

            item(key = "list_header") {
                Spacer(Modifier.height(PicaSpace.xs))
                PicaSectionHeader(
                    title = "生涯鸟种",
                    trailing = if (quickFilter == CareerQuickFilter.All) {
                        "已点亮 ${mergedLifeListEntries.size} 种"
                    } else {
                        "${displayedEntries.size} / ${mergedLifeListEntries.size} 种"
                    },
                    accent = scheme.primary
                )
            }

            if (mergedLifeListEntries.isNotEmpty()) {
                item(key = "quick_filters") {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        PicaChip(
                            label = if (sortByFrequency) "遇见最多" else "最新加新",
                            selected = sortByFrequency,
                            onClick = { sortByFrequency = !sortByFrequency },
                            height = 30.dp
                        )
                        Box(
                            Modifier
                                .width(PicaStroke.Hairline)
                                .height(16.dp)
                                .background(scheme.outlineVariant)
                        )
                        PicaChip(
                            label = "全部",
                            selected = quickFilter is CareerQuickFilter.All,
                            onClick = { quickFilter = CareerQuickFilter.All },
                            height = 30.dp
                        )
                        if (mergedLifeSummary.protectedCount > 0) {
                            PicaChip(
                                label = "重点保护",
                                count = mergedLifeSummary.protectedCount,
                                selected = quickFilter is CareerQuickFilter.Protected,
                                onClick = {
                                    quickFilter = if (quickFilter is CareerQuickFilter.Protected) {
                                        CareerQuickFilter.All
                                    } else {
                                        CareerQuickFilter.Protected
                                    }
                                },
                                height = 30.dp
                            )
                        }
                        availableYears.forEach { year ->
                            val selected = (quickFilter as? CareerQuickFilter.Year)?.year == year
                            PicaChip(
                                label = year,
                                selected = selected,
                                onClick = {
                                    quickFilter = if (selected) CareerQuickFilter.All else CareerQuickFilter.Year(year)
                                },
                                height = 30.dp
                            )
                        }
                    }
                }
            }

            if (mergedLifeListEntries.isEmpty()) {
                item(key = "empty_all") {
                    EmptyLifeListView()
                }
            } else if (displayedEntries.isEmpty()) {
                item(key = "empty_filter") {
                    PicaEmptyState(
                        icon = Icons.Default.Search,
                        title = "当前筛选下暂无鸟种",
                        body = "可以切换回全部生涯鸟种，或调整保护级别条件",
                        modifier = Modifier.padding(top = PicaSpace.md)
                    ) {
                        PicaButton(
                            text = "恢复全部",
                            onClick = { quickFilter = CareerQuickFilter.All },
                            variant = PicaButtonVariant.Outline
                        )
                    }
                }
            } else if (groupByYear) {
                groupedByYear.forEach { (year, entries) ->
                    item(key = "year_$year") {
                        YearDividerHeader(year = year, count = entries.size)
                    }
                    items(entries, key = { "species_${it.taxonName}" }) { entry ->
                        LifeListCard(
                            entry = entry,
                            onClick = { lifeListViewModel.openLifeSpeciesDetail(entry.taxonName) }
                        )
                    }
                }
            } else {
                items(displayedEntries, key = { "species_${it.taxonName}" }) { entry ->
                    LifeListCard(
                        entry = entry,
                        onClick = { lifeListViewModel.openLifeSpeciesDetail(entry.taxonName) }
                    )
                }
            }
        }
    }

    if (exportContent != null) {
        Dialog(
            onDismissRequest = { lifeListViewModel.clearExport() },
            properties = DialogProperties(usePlatformDefaultWidth = false)
        ) {
            Surface(
                shape = PicaShapeCorner4,
                color = scheme.surface,
                border = BorderStroke(PicaStroke.Hairline, scheme.outlineVariant),
                tonalElevation = 0.dp,
                shadowElevation = 0.dp,
                modifier = Modifier
                    .fillMaxWidth(0.9f)
                    .widthIn(max = 420.dp)
            ) {
                Column(modifier = Modifier.padding(PicaSpace.lg)) {
                    Text(
                        text = "数据导出完成 (CSV)",
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = scheme.onSurface
                    )
                    Spacer(modifier = Modifier.height(PicaSpace.xs + 2.dp))
                    Text(
                        text = "共 ${observations.size} 条记录，可复制并保存为 .csv 文件",
                        style = PicaType.Meta,
                        color = scheme.onSurfaceVariant
                    )
                    Spacer(modifier = Modifier.height(PicaSpace.md))
                    PicaPanel(
                        containerColor = scheme.surfaceContainerLow,
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(170.dp)
                    ) {
                        Text(
                            text = exportContent!!.take(800) + if (exportContent!!.length > 800) "\n..." else "",
                            style = PicaType.TabularMeta,
                            color = scheme.onSurfaceVariant,
                            modifier = Modifier.padding(PicaSpace.md)
                        )
                    }
                    Spacer(modifier = Modifier.height(PicaSpace.lg))
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                    ) {
                        PicaButton(
                            text = "关闭",
                            onClick = { lifeListViewModel.clearExport() },
                            variant = PicaButtonVariant.Outline,
                            modifier = Modifier.weight(1f)
                        )
                        PicaButton(
                            text = "复制全部",
                            icon = Icons.Default.ContentCopy,
                            onClick = {
                                val clipboard = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                                val clip = ClipData.newPlainText("Pica_Export", exportContent)
                                clipboard.setPrimaryClip(clip)
                                Toast.makeText(context, "已复制导出数据到剪贴板", Toast.LENGTH_SHORT).show()
                                lifeListViewModel.clearExport()
                            },
                            variant = PicaButtonVariant.Ink,
                            modifier = Modifier.weight(1.3f)
                        )
                    }
                }
            }
        }
    }

    if (showLifeSpeciesSheet) {
        LifeSpeciesSheet(
            rows = lifeSpeciesRows,
            filter = lifeSpeciesFilter,
            years = lifeSpeciesYears,
            protections = lifeSpeciesProtections,
            totalCount = lifeSpeciesTotal,
            openedSpeciesName = openedSpeciesName,
            openedSightings = openedSpeciesSightings,
            onQueryChange = { lifeListViewModel.setLifeSpeciesQuery(it) },
            onSelectYear = { lifeListViewModel.setLifeSpeciesYear(it) },
            onSelectProtection = { lifeListViewModel.setLifeSpeciesProtection(it) },
            onClearFilters = { lifeListViewModel.clearLifeSpeciesFilters() },
            onOpenSpecies = { lifeListViewModel.openLifeSpecies(it) },
            onDismiss = { lifeListViewModel.setLifeSpeciesSheetVisible(false) }
        )
    }

    if (showOverviewSheet) {
        BirdingOverviewSheet(
            summary = mergedLifeSummary,
            authState = birdReportAuthState,
            localRecordCount = birdReportRecordCount,
            speciesThisYear = effectiveSpeciesThisYear,
            isSyncing = isSyncing,
            onDismiss = { lifeListViewModel.setOverviewSheetVisible(false) },
            onOpenReports = { lifeListViewModel.openReportsFromOverview() },
            onOpenSpeciesStats = { lifeListViewModel.openSpeciesStatsFromOverview() },
            onOpenLifeSpecies = { lifeListViewModel.openLifeSpeciesFromOverview() },
            onOpenLogin = { lifeListViewModel.openLoginDialog() },
            onSync = { lifeListViewModel.syncBirdReport() },
            onLogout = { lifeListViewModel.logoutBirdReport() },
            onExportCsv = { lifeListViewModel.exportToCsv() }
        )
    }

    if (showReportsSheet) {
        BirdReportReportsSheet(
            reports = birdReportReports,
            openedReportId = openedReportId,
            openedRecords = openedReportRecords,
            onOpenReport = { lifeListViewModel.openReport(it) },
            onExportSingleReportCsv = { records ->
                lifeListViewModel.exportSingleReportToEbirdCsv(records) { fileName, bytes ->
                    EbirdShareHelper.shareExportFile(
                        context = context,
                        fileName = fileName,
                        bytes = bytes,
                        isZip = false,
                        chooserTitle = "发送 eBird CSV"
                    )
                }
            },
            onExportAllReportsZip = {
                lifeListViewModel.exportAllReportsToEbirdZip { fileName, bytes, count ->
                    Toast.makeText(context, "已打包 $count 份报告，请选择微信或其他应用发送", Toast.LENGTH_SHORT).show()
                    EbirdShareHelper.shareExportFile(
                        context = context,
                        fileName = fileName,
                        bytes = bytes,
                        isZip = true,
                        chooserTitle = "发送 eBird 全量报告压缩包"
                    )
                }
            },
            onDismiss = { lifeListViewModel.setReportsSheetVisible(false) }
        )
    }

    if (showSpeciesStatsSheet) {
        PersonalSpeciesStatsSheet(
            stats = speciesStats,
            isLoading = speciesStatsLoading,
            onDismiss = { lifeListViewModel.setSpeciesStatsSheetVisible(false) }
        )
    }

    if (showLoginDialog) {
        BirdReportLoginDialog(
            initialAccount = birdReportAuthState.savedAccount ?: birdReportAuthState.account,
            initialRememberAccount = birdReportAuthState.rememberAccount,
            isLoading = isLoggingIn,
            isCaptchaLoading = isCaptchaLoading,
            captchaData = captchaData,
            errorMessage = loginError,
            onDismissRequest = { lifeListViewModel.dismissLoginDialog() },
            onFetchCaptcha = { lifeListViewModel.fetchCaptcha() },
            onLogin = { acc, pwd, code, authTok, remember ->
                lifeListViewModel.login(acc, pwd, code, authTok, remember)
            }
        )
    }
}

@Composable
private fun CareerArchiveTile(
    icon: ImageVector,
    label: String,
    countText: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val scheme = MaterialTheme.colorScheme
    PicaPanel(
        onClick = onClick,
        modifier = modifier.height(60.dp),
        containerColor = scheme.surface,
        contentPadding = PaddingValues(horizontal = PicaSpace.md, vertical = PicaSpace.sm)
    ) {
        Column(
            modifier = Modifier.fillMaxSize(),
            verticalArrangement = Arrangement.SpaceBetween
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Box(
                    modifier = Modifier
                        .size(24.dp)
                        .clip(PicaShapeCorner2)
                        .background(scheme.primaryContainer.copy(alpha = 0.6f)),
                    contentAlignment = Alignment.Center
                ) {
                    Icon(
                        imageVector = icon,
                        contentDescription = null,
                        tint = scheme.primary,
                        modifier = Modifier.size(14.dp)
                    )
                }
                Text(
                    text = countText,
                    style = PicaType.TabularMeta,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.primary,
                    maxLines = 1
                )
            }
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.Medium,
                color = scheme.onSurface,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}

@Composable
private fun YearDividerHeader(
    year: String,
    count: Int
) {
    val scheme = MaterialTheme.colorScheme
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(top = PicaSpace.xs),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Text(
            text = year,
            style = PicaType.TabularBody,
            fontWeight = FontWeight.SemiBold,
            color = scheme.primary
        )
        Spacer(Modifier.width(PicaSpace.sm))
        HorizontalDivider(
            modifier = Modifier.weight(1f),
            thickness = PicaStroke.Hairline,
            color = scheme.outlineVariant
        )
        Spacer(Modifier.width(PicaSpace.sm))
        Text(
            text = "$count 种",
            style = PicaType.TabularMeta,
            color = scheme.outline
        )
    }
}

@Composable
private fun LifeListCard(
    entry: MergedLifeListEntry,
    onClick: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme

    val firstDate = entry.firstSeenTime?.takeIf { it.length >= 10 }?.substring(0, 10)
    val firstPlace = entry.firstSeenLocation?.takeIf { it.isNotBlank() }
    val metaLine = listOfNotNull(firstDate, firstPlace)
        .joinToString("  ")
        .ifEmpty { "时间地点未记录" }
    val localOnly = "local" in entry.sources && "birdreport" !in entry.sources

    PicaPanel(
        onClick = onClick,
        modifier = Modifier.fillMaxWidth(),
        contentPadding = PaddingValues(horizontal = PicaSpace.md, vertical = PicaSpace.sm + 2.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Column(modifier = Modifier.weight(1f)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        text = entry.taxonName,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = scheme.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false)
                    )
                    val level = entry.protectionLevel ?: ""
                    if (level != "常见" && level.isNotBlank()) {
                        Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                        PicaProtectionBadge(level = level)
                    }
                }

                val latin = entry.latinName?.trim()?.takeIf { it.isNotEmpty() }
                val family = entry.familyName?.trim()?.takeIf { it.isNotEmpty() }
                if (latin != null || family != null) {
                    Spacer(modifier = Modifier.height(PicaSpace.xxs))
                    Text(
                        text = buildAnnotatedString {
                            if (latin != null) {
                                withStyle(SpanStyle(fontStyle = FontStyle.Italic)) {
                                    append(latin)
                                }
                            }
                            if (latin != null && family != null) {
                                append("  ")
                            }
                            if (family != null) {
                                append(family)
                            }
                        },
                        style = PicaType.Meta,
                        color = scheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }

                Spacer(modifier = Modifier.height(PicaSpace.xs))

                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        text = metaLine,
                        style = PicaType.TabularMeta,
                        color = scheme.outline,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false)
                    )
                    if (localOnly) {
                        Spacer(Modifier.width(PicaSpace.xs + 2.dp))
                        PicaBadge(
                            text = "本地",
                            color = scheme.outline,
                            style = PicaBadgeStyle.Outline
                        )
                    }
                }
            }

            Spacer(Modifier.width(PicaSpace.md))

            Column(horizontalAlignment = Alignment.End) {
                if (entry.liferNumber != null) {
                    Text(
                        text = "#${entry.liferNumber}",
                        style = PicaType.TabularMeta,
                        color = scheme.outline
                    )
                }
                Text(
                    text = "${entry.sightingCount} 次",
                    style = PicaType.TabularBody,
                    color = scheme.primary
                )
                if (entry.totalBirds != null) {
                    Text(
                        text = "共 ${entry.totalBirds} 只",
                        style = PicaType.TabularMeta,
                        color = scheme.outline
                    )
                }
            }
        }
    }
}

@Composable
private fun EmptyLifeListView() {
    PicaEmptyState(
        icon = Icons.Default.Stars,
        title = "生涯清单尚无鸟种",
        body = "记下第一笔目击或同步观鸟记录中心，点亮你的第一种鸟",
        modifier = Modifier.padding(top = PicaSpace.xl)
    )
}
