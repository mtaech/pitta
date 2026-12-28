package cn.cyber_nest.pica.feature.lifelist.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.ArrowForwardIos
import androidx.compose.material.icons.filled.CloudSync
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.core.birdreport.PersonalSpeciesQuery
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.component.PicaChip
import cn.cyber_nest.pica.ui.component.PicaEmptyState
import cn.cyber_nest.pica.ui.component.PicaMonthHeat
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.component.PicaSegmentedTabs
import cn.cyber_nest.pica.ui.component.PicaSheetDragHandle
import cn.cyber_nest.pica.ui.component.PicaStat
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner2
import cn.cyber_nest.pica.ui.theme.PicaSheetShape
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaType

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun PersonalSpeciesStatsSheet(
    stats: PersonalSpeciesQuery.Stats?,
    isLoading: Boolean,
    onDismiss: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    var byMonth by remember { mutableStateOf(false) }
    var openedCounty by remember { mutableStateOf<PersonalSpeciesQuery.CountyStat?>(null) }
    var openedMonth by remember { mutableStateOf<PersonalSpeciesQuery.MonthStat?>(null) }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = scheme.surface,
        shape = PicaSheetShape,
        dragHandle = { PicaSheetDragHandle() }
    ) {
        when {
            openedCounty != null -> SpeciesDetailContent(
                title = openedCounty!!.label,
                species = openedCounty!!.species,
                speciesCount = openedCounty!!.speciesCount,
                recordCount = openedCounty!!.recordCount,
                onBack = { openedCounty = null }
            )
            openedMonth != null -> SpeciesDetailContent(
                title = "${openedMonth!!.yearMonth} 看过的鸟种",
                species = openedMonth!!.species,
                speciesCount = openedMonth!!.speciesCount,
                recordCount = openedMonth!!.recordCount,
                onBack = { openedMonth = null }
            )
            else -> StatsOverviewContent(
                stats = stats,
                isLoading = isLoading,
                byMonth = byMonth,
                onSelectMode = { monthMode ->
                    byMonth = monthMode
                    openedCounty = null
                    openedMonth = null
                },
                onOpenCounty = { openedCounty = it },
                onOpenMonth = { openedMonth = it }
            )
        }
    }
}

@Composable
private fun StatsOverviewContent(
    stats: PersonalSpeciesQuery.Stats?,
    isLoading: Boolean,
    byMonth: Boolean,
    onSelectMode: (Boolean) -> Unit,
    onOpenCounty: (PersonalSpeciesQuery.CountyStat) -> Unit,
    onOpenMonth: (PersonalSpeciesQuery.MonthStat) -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = PicaSpace.lg)
            .navigationBarsPadding()
            .padding(bottom = PicaSpace.lg)
    ) {
        Text(
            text = "鸟种数据",
            style = MaterialTheme.typography.titleLarge,
            fontWeight = FontWeight.SemiBold,
            color = scheme.onSurface
        )
        Spacer(Modifier.height(PicaSpace.md))

        PicaSegmentedTabs(
            items = listOf("按区县", "按月份"),
            selectedIndex = if (byMonth) 1 else 0,
            onSelect = { onSelectMode(it == 1) }
        )

        Spacer(Modifier.height(PicaSpace.md))

        when {
            isLoading && stats == null -> {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(vertical = PicaSpace.xxl),
                    horizontalArrangement = Arrangement.Center
                ) {
                    CircularProgressIndicator(modifier = Modifier.size(22.dp), strokeWidth = 2.dp)
                }
            }
            stats == null || (stats.counties.isEmpty() && stats.months.isEmpty()) -> {
                PicaEmptyState(
                    icon = Icons.Default.CloudSync,
                    title = "本地还没有原始记录",
                    body = "在观鸟总览里登录记录中心并同步一次即可查看统计",
                    modifier = Modifier.fillMaxWidth()
                )
            }
            else -> {
                val totalRecords = stats.counties.sumOf { it.recordCount }
                PicaPanel(
                    modifier = Modifier.fillMaxWidth(),
                    containerColor = scheme.surfaceContainerLow,
                    contentPadding = PaddingValues(PicaSpace.md)
                ) {
                    Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.xs)) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(PicaSpace.md)
                        ) {
                            PicaStat(
                                value = "${stats.counties.size}",
                                label = "涉足区县",
                                accent = scheme.primary,
                                modifier = Modifier.weight(1f)
                            )
                            PicaStat(
                                value = "${stats.months.size}",
                                label = "活跃月份",
                                modifier = Modifier.weight(1f)
                            )
                            PicaStat(
                                value = "$totalRecords",
                                label = "原始记录",
                                modifier = Modifier.weight(1f)
                            )
                        }
                        if (stats.recordsWithoutTime > 0) {
                            Text(
                                text = "另有 ${stats.recordsWithoutTime} 条无时间记录未计入月表",
                                style = PicaType.TabularMeta,
                                color = scheme.outline
                            )
                        }
                    }
                }

                Spacer(Modifier.height(PicaSpace.sm))

                if (byMonth && stats.months.isNotEmpty()) {
                    MonthHeatOverviewPanel(
                        months = stats.months,
                        onOpenMonth = onOpenMonth
                    )
                    Spacer(Modifier.height(PicaSpace.sm))
                }

                val maxSpeciesCount = if (byMonth) {
                    stats.months.maxOfOrNull { it.speciesCount } ?: 1
                } else {
                    stats.counties.maxOfOrNull { it.speciesCount } ?: 1
                }.coerceAtLeast(1)

                LazyColumn(
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(max = 440.dp),
                    contentPadding = PaddingValues(bottom = PicaSpace.sm),
                    verticalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)
                ) {
                    if (byMonth) {
                        items(stats.months, key = { it.yearMonth }) { month ->
                            BucketRow(
                                rank = null,
                                title = month.yearMonth,
                                speciesCount = month.speciesCount,
                                recordCount = month.recordCount,
                                ratio = month.speciesCount.toFloat() / maxSpeciesCount,
                                onClick = { onOpenMonth(month) }
                            )
                        }
                    } else {
                        itemsIndexed(stats.counties, key = { index, c -> "${index}_${c.label}" }) { index, county ->
                            BucketRow(
                                rank = index + 1,
                                title = county.label,
                                speciesCount = county.speciesCount,
                                recordCount = county.recordCount,
                                ratio = county.speciesCount.toFloat() / maxSpeciesCount,
                                onClick = { onOpenCounty(county) }
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun MonthHeatOverviewPanel(
    months: List<PersonalSpeciesQuery.MonthStat>,
    onOpenMonth: (PersonalSpeciesQuery.MonthStat) -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    val years = remember(months) {
        months.mapNotNull { it.yearMonth.takeIf { ym -> ym.length >= 4 }?.substring(0, 4) }
            .distinct()
            .sortedDescending()
    }
    var selectedYear by remember(years) { mutableStateOf(years.firstOrNull() ?: "") }
    val monthMap = remember(months, selectedYear) {
        months.filter { it.yearMonth.startsWith("$selectedYear-") }
            .associateBy { it.yearMonth.substringAfter("-") }
    }
    val heatPairs = remember(monthMap) {
        (1..12).map { m ->
            val key = m.toString().padStart(2, '0')
            key to (monthMap[key]?.recordCount ?: 0)
        }
    }

    if (years.isEmpty()) return

    PicaPanel(
        modifier = Modifier.fillMaxWidth(),
        containerColor = scheme.surfaceContainerLow,
        contentPadding = PaddingValues(PicaSpace.md)
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.sm)) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text(
                    text = "年度月度热度",
                    style = PicaType.Meta,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.onSurfaceVariant
                )
                Spacer(Modifier.width(PicaSpace.sm))
                Row(
                    modifier = Modifier
                        .weight(1f)
                        .horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs)
                ) {
                    years.forEach { yr ->
                        PicaChip(
                            label = yr,
                            selected = yr == selectedYear,
                            onClick = { selectedYear = yr },
                            height = 28.dp
                        )
                    }
                }
            }
            PicaMonthHeat(
                months = heatPairs,
                onSelect = { pickedMonth ->
                    val target = pickedMonth?.let { monthMap[it] }
                    if (target != null) {
                        onOpenMonth(target)
                    }
                },
                modifier = Modifier.fillMaxWidth()
            )
        }
    }
}

@Composable
private fun BucketRow(
    rank: Int?,
    title: String,
    speciesCount: Int,
    recordCount: Int,
    ratio: Float,
    onClick: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    PicaPanel(
        onClick = onClick,
        modifier = Modifier.fillMaxWidth(),
        contentPadding = PaddingValues(horizontal = PicaSpace.md, vertical = PicaSpace.sm + 2.dp)
    ) {
        Column(modifier = Modifier.fillMaxWidth()) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically
            ) {
                if (rank != null) {
                    Text(
                        text = "#$rank",
                        style = PicaType.TabularMeta,
                        color = scheme.outline,
                        modifier = Modifier.width(34.dp)
                    )
                }
                Text(
                    text = title,
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.Medium,
                    color = scheme.onSurface,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f)
                )
                Spacer(Modifier.width(PicaSpace.sm))
                Text(
                    text = "$speciesCount 种",
                    style = PicaType.TabularMeta,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.primary
                )
                Spacer(Modifier.width(PicaSpace.sm))
                Text(
                    text = "$recordCount 条",
                    style = PicaType.TabularMeta,
                    color = scheme.outline
                )
                Spacer(Modifier.width(PicaSpace.xs))
                Icon(
                    imageVector = Icons.AutoMirrored.Filled.ArrowForwardIos,
                    contentDescription = null,
                    tint = scheme.outline,
                    modifier = Modifier.size(12.dp)
                )
            }
            Spacer(Modifier.height(PicaSpace.xs + 2.dp))
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(3.dp)
                    .clip(PicaShapeCorner2)
                    .background(scheme.surfaceContainer)
            ) {
                Box(
                    modifier = Modifier
                        .fillMaxWidth(ratio.coerceIn(0.03f, 1f))
                        .fillMaxHeight()
                        .clip(PicaShapeCorner2)
                        .background(scheme.primary.copy(alpha = 0.72f))
                )
            }
        }
    }
}

@Composable
private fun SpeciesDetailContent(
    title: String,
    species: List<PersonalSpeciesQuery.SpeciesRow>,
    speciesCount: Int,
    recordCount: Int,
    onBack: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = PicaSpace.lg)
            .navigationBarsPadding()
            .padding(bottom = PicaSpace.lg)
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            IconButton(onClick = onBack, modifier = Modifier.size(34.dp)) {
                Icon(
                    imageVector = Icons.AutoMirrored.Filled.ArrowBack,
                    contentDescription = "返回汇总列表",
                    tint = scheme.onSurface,
                    modifier = Modifier.size(20.dp)
                )
            }
            Spacer(Modifier.width(PicaSpace.xs))
            Text(
                text = title,
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
                color = scheme.onSurface,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f)
            )
        }

        Spacer(Modifier.height(PicaSpace.xs))
        Row(verticalAlignment = Alignment.CenterVertically) {
            PicaBadge(
                text = "$speciesCount 种",
                color = scheme.primary,
                style = PicaBadgeStyle.Soft
            )
            Spacer(Modifier.width(PicaSpace.xs + 2.dp))
            PicaBadge(
                text = "$recordCount 条记录",
                color = scheme.outline,
                style = PicaBadgeStyle.Outline
            )
        }

        Spacer(Modifier.height(PicaSpace.md))
        HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
        Spacer(Modifier.height(PicaSpace.xs))

        LazyColumn(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(max = 500.dp)
        ) {
            items(species) { row ->
                SpeciesRowItem(row = row)
                HorizontalDivider(
                    thickness = PicaStroke.Hairline,
                    color = scheme.outlineVariant.copy(alpha = 0.5f)
                )
            }
        }
    }
}

@Composable
private fun SpeciesRowItem(row: PersonalSpeciesQuery.SpeciesRow) {
    val scheme = MaterialTheme.colorScheme
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = PicaSpace.sm),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = row.displayName,
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.Medium,
                color = scheme.onSurface,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
            val latin = row.latinName?.trim()?.takeIf { it.isNotEmpty() }
            val firstDate = row.firstSeenTime?.takeIf { it.length >= 10 }?.substring(0, 10)
            if (latin != null || firstDate != null) {
                Text(
                    text = buildAnnotatedString {
                        if (latin != null) {
                            withStyle(SpanStyle(fontStyle = FontStyle.Italic)) {
                                append(latin)
                            }
                        }
                        if (latin != null && firstDate != null) {
                            append("  ")
                        }
                        if (firstDate != null) {
                            append("首见 $firstDate")
                        }
                    },
                    style = PicaType.Meta,
                    color = scheme.outline,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }
        Spacer(Modifier.width(PicaSpace.sm))
        Column(horizontalAlignment = Alignment.End) {
            Text(
                text = "${row.recordCount} 条",
                style = PicaType.TabularMeta,
                fontWeight = FontWeight.SemiBold,
                color = scheme.primary
            )
            Text(
                text = "共 ${row.birdCount} 只",
                style = PicaType.TabularMeta,
                color = scheme.outline
            )
        }
    }
}
