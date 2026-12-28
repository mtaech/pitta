package cn.cyber_nest.pica.feature.lifelist.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.ArrowForwardIos
import androidx.compose.material.icons.filled.Search
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.feature.lifelist.LifeSpeciesFilter
import cn.cyber_nest.pica.feature.lifelist.LifeSpeciesRow
import cn.cyber_nest.pica.feature.lifelist.LifeSpeciesSighting
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.component.PicaChip
import cn.cyber_nest.pica.ui.component.PicaEmptyState
import cn.cyber_nest.pica.ui.component.PicaMetaRow
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.component.PicaProtectionBadge
import cn.cyber_nest.pica.ui.component.PicaSearchBar
import cn.cyber_nest.pica.ui.component.PicaSheetDragHandle
import cn.cyber_nest.pica.ui.component.PicaStat
import cn.cyber_nest.pica.ui.theme.PicaSheetShape
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaType

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun LifeSpeciesSheet(
    rows: List<LifeSpeciesRow>,
    filter: LifeSpeciesFilter,
    years: List<String>,
    protections: List<String>,
    totalCount: Int,
    openedSpeciesName: String?,
    openedSightings: List<LifeSpeciesSighting>,
    onQueryChange: (String) -> Unit,
    onSelectYear: (String?) -> Unit,
    onSelectProtection: (String?) -> Unit,
    onClearFilters: () -> Unit,
    onOpenSpecies: (String?) -> Unit,
    onDismiss: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = scheme.surface,
        shape = PicaSheetShape,
        dragHandle = { PicaSheetDragHandle() }
    ) {
        if (openedSpeciesName != null) {
            val row = rows.firstOrNull { it.taxonName == openedSpeciesName }
            SpeciesDetailContent(
                speciesName = openedSpeciesName,
                row = row,
                sightings = openedSightings,
                onBack = { onOpenSpecies(null) }
            )
        } else {
            SpeciesListContent(
                rows = rows,
                filter = filter,
                years = years,
                protections = protections,
                totalCount = totalCount,
                onQueryChange = onQueryChange,
                onSelectYear = onSelectYear,
                onSelectProtection = onSelectProtection,
                onClearFilters = onClearFilters,
                onOpenSpecies = onOpenSpecies
            )
        }
    }
}

@Composable
private fun SpeciesListContent(
    rows: List<LifeSpeciesRow>,
    filter: LifeSpeciesFilter,
    years: List<String>,
    protections: List<String>,
    totalCount: Int,
    onQueryChange: (String) -> Unit,
    onSelectYear: (String?) -> Unit,
    onSelectProtection: (String?) -> Unit,
    onClearFilters: () -> Unit,
    onOpenSpecies: (String?) -> Unit
) {
    val scheme = MaterialTheme.colorScheme

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = PicaSpace.lg)
            .navigationBarsPadding()
            .padding(bottom = PicaSpace.md)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween
        ) {
            Text(
                text = "生涯鸟种",
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.SemiBold,
                color = scheme.onSurface
            )
            Text(
                text = "${rows.size} / $totalCount 种",
                style = PicaType.TabularMeta,
                fontWeight = FontWeight.SemiBold,
                color = scheme.primary
            )
        }
        Spacer(Modifier.height(PicaSpace.sm))

        PicaSearchBar(
            query = filter.query,
            onQueryChange = onQueryChange,
            placeholder = "搜索中文名 拼音简拼 学名",
            height = 40.dp
        )

        Spacer(Modifier.height(PicaSpace.sm))

        if (years.isNotEmpty()) {
            FilterChipRow(
                title = "年份",
                options = years,
                selected = filter.year,
                onSelect = onSelectYear
            )
            Spacer(Modifier.height(PicaSpace.xs + 2.dp))
        }

        if (protections.isNotEmpty()) {
            FilterChipRow(
                title = "保护",
                options = protections,
                selected = filter.protection,
                onSelect = onSelectProtection
            )
            Spacer(Modifier.height(PicaSpace.xs + 2.dp))
        }

        if (filter.isActive) {
            PicaChip(
                label = "清空筛选",
                selected = false,
                onClick = onClearFilters,
                height = 30.dp
            )
            Spacer(Modifier.height(PicaSpace.xs))
        }

        Spacer(Modifier.height(PicaSpace.xs))

        if (rows.isEmpty()) {
            PicaEmptyState(
                icon = Icons.Default.Search,
                title = if (filter.isActive || filter.query.isNotEmpty()) "没有匹配的鸟种" else "本地还没有生涯鸟种",
                body = if (filter.isActive || filter.query.isNotEmpty()) {
                    "换个搜索词，或清空筛选条件"
                } else {
                    "先在观鸟总览里登录记录中心并同步一次"
                },
                modifier = Modifier.fillMaxWidth()
            )
            return@Column
        }

        LazyColumn(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(max = 460.dp)
        ) {
            items(rows, key = { it.taxonName }) { row ->
                SpeciesRowItem(row = row, onClick = { onOpenSpecies(row.taxonName) })
                HorizontalDivider(
                    thickness = PicaStroke.Hairline,
                    color = scheme.outlineVariant.copy(alpha = 0.6f)
                )
            }
        }
    }
}

@Composable
private fun FilterChipRow(
    title: String,
    options: List<String>,
    selected: String?,
    onSelect: (String?) -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Text(
            text = title,
            style = PicaType.Meta,
            color = scheme.outline,
            modifier = Modifier.width(44.dp)
        )
        Row(
            modifier = Modifier
                .weight(1f)
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            PicaChip(
                label = "全部",
                selected = selected == null,
                onClick = { onSelect(null) },
                height = 30.dp
            )
            options.forEach { option ->
                PicaChip(
                    label = option,
                    selected = selected == option,
                    onClick = { onSelect(option) },
                    height = 30.dp
                )
            }
        }
    }
}

@Composable
private fun SpeciesRowItem(
    row: LifeSpeciesRow,
    onClick: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(onClick = onClick)
            .padding(vertical = PicaSpace.sm),
        verticalAlignment = Alignment.CenterVertically
    ) {
        if (row.liferNumber != null) {
            Text(
                text = "#${row.liferNumber}",
                style = PicaType.TabularMeta,
                color = scheme.outline,
                modifier = Modifier.width(42.dp)
            )
        }
        Column(modifier = Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    text = row.taxonName,
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.Medium,
                    color = scheme.onSurface,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false)
                )
                val level = row.protectionLevel ?: ""
                if (level != "常见" && level.isNotBlank()) {
                    Spacer(Modifier.width(PicaSpace.xs + 2.dp))
                    PicaProtectionBadge(level = level)
                }
            }
            val latin = row.latinName?.trim()?.takeIf { it.isNotEmpty() }
            val family = row.familyName?.trim()?.takeIf { it.isNotEmpty() }
            if (latin != null || family != null) {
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
                    color = scheme.outline,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }
        Spacer(Modifier.width(PicaSpace.sm))
        Column(horizontalAlignment = Alignment.End) {
            row.firstSeenYear?.let { year ->
                Text(
                    text = "$year 加新",
                    style = PicaType.TabularMeta,
                    color = scheme.primary
                )
            }
            Text(
                text = "${row.recordCount} 次",
                style = PicaType.TabularMeta,
                color = scheme.outline
            )
        }
        Spacer(Modifier.width(PicaSpace.xs + 2.dp))
        Icon(
            imageVector = Icons.AutoMirrored.Filled.ArrowForwardIos,
            contentDescription = null,
            tint = scheme.outline,
            modifier = Modifier.size(12.dp)
        )
    }
}

@Composable
private fun SpeciesDetailContent(
    speciesName: String,
    row: LifeSpeciesRow?,
    sightings: List<LifeSpeciesSighting>,
    onBack: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    val earliest = sightings.filter { !it.time.isNullOrBlank() }.minByOrNull { it.time!! }
    val firstSeenTime = earliest?.time ?: row?.firstSeenTime
    val firstSeenPlace = earliest?.location ?: row?.firstSeenLocation
    val totalSightings = row?.recordCount ?: sightings.size
    val totalBirds = sightings.sumOf { it.count }
    val firstYear = firstSeenTime?.takeIf { it.length >= 4 }?.substring(0, 4) ?: "—"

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
                    contentDescription = "返回鸟种列表",
                    tint = scheme.onSurface,
                    modifier = Modifier.size(20.dp)
                )
            }
            Spacer(Modifier.width(PicaSpace.xs))
            Column(modifier = Modifier.weight(1f)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        text = speciesName,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = scheme.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false)
                    )
                    if (row?.liferNumber != null) {
                        Spacer(Modifier.width(PicaSpace.xs + 2.dp))
                        PicaBadge(
                            text = "#${row.liferNumber}",
                            color = scheme.primary,
                            style = PicaBadgeStyle.Soft
                        )
                    }
                    val level = row?.protectionLevel ?: ""
                    if (level != "常见" && level.isNotBlank()) {
                        Spacer(Modifier.width(PicaSpace.xs + 2.dp))
                        PicaProtectionBadge(level = level)
                    }
                }
                val latin = row?.latinName?.trim()?.takeIf { it.isNotEmpty() }
                val taxonomy = listOfNotNull(
                    row?.orderName?.trim()?.takeIf { it.isNotEmpty() },
                    row?.familyName?.trim()?.takeIf { it.isNotEmpty() }
                ).joinToString(" › ").takeIf { it.isNotEmpty() }
                if (latin != null || taxonomy != null) {
                    Spacer(Modifier.height(PicaSpace.xxs))
                    Text(
                        text = buildAnnotatedString {
                            if (latin != null) {
                                withStyle(SpanStyle(fontStyle = FontStyle.Italic)) {
                                    append(latin)
                                }
                            }
                            if (latin != null && taxonomy != null) {
                                append("  ")
                            }
                            if (taxonomy != null) {
                                append(taxonomy)
                            }
                        },
                        style = PicaType.Meta,
                        color = scheme.outline,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis
                    )
                }
            }
        }

        Spacer(Modifier.height(PicaSpace.md))

        PicaPanel(
            modifier = Modifier.fillMaxWidth(),
            containerColor = scheme.surfaceContainerLow,
            contentPadding = PaddingValues(PicaSpace.md)
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.sm)) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.md)
                ) {
                    PicaStat(
                        value = "$totalSightings",
                        label = "观察次数",
                        accent = scheme.primary,
                        modifier = Modifier.weight(1f)
                    )
                    PicaStat(
                        value = if (totalBirds > 0) "$totalBirds" else "—",
                        label = "累计只数",
                        modifier = Modifier.weight(1f)
                    )
                    PicaStat(
                        value = firstYear,
                        label = "加新年份",
                        modifier = Modifier.weight(1f)
                    )
                }
                HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
                Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.xs)) {
                    PicaMetaRow(label = "首见时间", value = firstSeenTime ?: "未记录")
                    PicaMetaRow(label = "首次地点", value = firstSeenPlace ?: "未记录")
                }
            }
        }

        Spacer(Modifier.height(PicaSpace.md))
        HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
        Spacer(Modifier.height(PicaSpace.sm))

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text(
                text = "观察记录",
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                color = scheme.onSurface
            )
            Text(
                text = "${sightings.size} 条",
                style = PicaType.TabularMeta,
                color = scheme.primary
            )
        }
        Spacer(Modifier.height(PicaSpace.xs))

        if (sightings.isEmpty()) {
            Text(
                text = "本地没有该种原始记录（仅存在于生涯名录中）",
                style = PicaType.Meta,
                color = scheme.outline
            )
            return@Column
        }

        LazyColumn(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(max = 360.dp)
        ) {
            items(sightings, key = { it.id }) { sighting ->
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(vertical = PicaSpace.xs + 2.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text(
                        text = sighting.time?.take(16) ?: "—",
                        style = PicaType.TabularMeta,
                        color = scheme.onSurfaceVariant,
                        modifier = Modifier.width(120.dp)
                    )
                    Spacer(Modifier.width(PicaSpace.xs))
                    Text(
                        text = sighting.location ?: "未标注地点",
                        style = PicaType.Meta,
                        color = scheme.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f)
                    )
                    if (sighting.source == "local") {
                        Spacer(Modifier.width(PicaSpace.xs))
                        PicaBadge(
                            text = "本地",
                            color = scheme.outline,
                            style = PicaBadgeStyle.Outline
                        )
                    }
                    Spacer(Modifier.width(PicaSpace.xs + 2.dp))
                    Text(
                        text = "${sighting.count} 只",
                        style = PicaType.TabularMeta,
                        fontWeight = FontWeight.SemiBold,
                        color = scheme.primary
                    )
                }
                HorizontalDivider(
                    thickness = PicaStroke.Hairline,
                    color = scheme.outlineVariant.copy(alpha = 0.5f)
                )
            }
        }
    }
}
