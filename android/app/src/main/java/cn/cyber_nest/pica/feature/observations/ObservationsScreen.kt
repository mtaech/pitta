package cn.cyber_nest.pica.feature.observations

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.FormatListBulleted
import androidx.compose.material.icons.filled.DynamicFeed
import androidx.compose.material.icons.filled.Map
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.plume.model.PlumeSighting
import cn.cyber_nest.pica.feature.observations.ui.ObservationCard
import cn.cyber_nest.pica.feature.observations.ui.ObservationDetailSheet
import cn.cyber_nest.pica.feature.observations.ui.ObservationFilterBar
import cn.cyber_nest.pica.feature.observations.ui.ObservationsMapSection
import cn.cyber_nest.pica.feature.observations.ui.RegionPickerSheet
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.component.PicaEmptyState
import cn.cyber_nest.pica.ui.component.PicaPageHeader
import cn.cyber_nest.pica.ui.component.PicaSkeletonCard
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType
import org.koin.androidx.compose.koinViewModel

@Composable
fun ObservationsScreen(
    allSpecies: List<BirdSpeciesEntity>,
    onOpenSpeciesDetail: (BirdSpeciesEntity) -> Unit,
    onRecordObservation: (speciesId: Int, speciesName: String, locationName: String?) -> Unit,
    viewModel: ObservationsViewModel = koinViewModel(),
    modifier: Modifier = Modifier
) {
    val uiState by viewModel.uiState.collectAsStateWithLifecycle()
    val filterState by viewModel.filterState.collectAsStateWithLifecycle()
    val seenSpeciesSet by viewModel.seenSpeciesSet.collectAsStateWithLifecycle()
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    val uriHandler = LocalUriHandler.current

    var showRegionPicker by remember { mutableStateOf(false) }
    var selectedSighting by remember { mutableStateOf<PlumeSighting?>(null) }
    var isMapMode by remember { mutableStateOf(false) }

    val listState = rememberLazyListState()

    val shouldLoadMore by remember {
        derivedStateOf {
            val totalItems = listState.layoutInfo.totalItemsCount
            val lastVisibleItem = listState.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: 0
            totalItems > 0 && lastVisibleItem >= totalItems - 4
        }
    }

    LaunchedEffect(shouldLoadMore) {
        if (shouldLoadMore && uiState.hasMore && !uiState.isLoadingMore && !uiState.isLoading) {
            viewModel.loadMore()
        }
    }

    Column(
        modifier = modifier
            .fillMaxSize()
            .background(scheme.background)
    ) {
        val headerMeta = buildString {
            if (uiState.total > 0) {
                append("${uiState.total} 组")
                if (uiState.totalRecords > uiState.total) {
                    append("  ${uiState.totalRecords} 条")
                }
            }
            uiState.dataUpdatedAt?.let { dt ->
                val timePart = dt.substringAfter("T").substringBefore("+").take(5)
                if (timePart.isNotBlank()) {
                    if (isNotEmpty()) append("  ")
                    append("更新于 $timePart")
                }
            }
        }

        PicaPageHeader(
            title = "鸟讯",
            subtitle = headerMeta.ifBlank { null },
            trailing = {
                if (uiState.isStale) {
                    PicaBadge(
                        text = "延迟",
                        color = semantic.warning,
                        style = PicaBadgeStyle.Soft
                    )
                }
                IconButton(
                    onClick = { isMapMode = !isMapMode },
                    modifier = Modifier.size(36.dp)
                ) {
                    Icon(
                        imageVector = if (isMapMode) {
                            Icons.AutoMirrored.Filled.FormatListBulleted
                        } else {
                            Icons.Default.Map
                        },
                        contentDescription = if (isMapMode) "切换列表视图" else "切换地图视图",
                        tint = if (isMapMode) scheme.primary else scheme.onSurfaceVariant,
                        modifier = Modifier.size(20.dp)
                    )
                }
                IconButton(
                    onClick = { viewModel.refresh() },
                    modifier = Modifier.size(36.dp)
                ) {
                    Icon(
                        imageVector = Icons.Default.Refresh,
                        contentDescription = "刷新鸟讯",
                        tint = scheme.onSurfaceVariant,
                        modifier = Modifier.size(20.dp)
                    )
                }
            }
        )

        ObservationFilterBar(
            filterState = filterState,
            onOpenRegionPicker = { showRegionPicker = true },
            onSelectDays = { viewModel.setDays(it) },
            onToggleNotable = { viewModel.toggleNotable() },
            onToggleReviewed = { viewModel.toggleReviewed() },
            onToggleOnlyLifers = { viewModel.toggleOnlyLifers() },
            onUpdateSpeciesQuery = { viewModel.setSpeciesQuery(it) },
            onResetFilters = { viewModel.resetFilters() }
        )

        HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)

        AnimatedVisibility(visible = uiState.errorMessage != null) {
            uiState.errorMessage?.let { error ->
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(scheme.errorContainer)
                        .padding(horizontal = PicaSpace.Screen, vertical = PicaSpace.sm),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Text(
                        text = error,
                        style = PicaType.Meta,
                        color = scheme.onErrorContainer,
                        modifier = Modifier.weight(1f)
                    )
                    IconButton(
                        onClick = { viewModel.refresh() },
                        modifier = Modifier.size(28.dp)
                    ) {
                        Icon(
                            imageVector = Icons.Default.Refresh,
                            contentDescription = "重试",
                            tint = scheme.onErrorContainer,
                            modifier = Modifier.size(16.dp)
                        )
                    }
                }
            }
        }

        if (isMapMode) {
            ObservationsMapSection(
                sightings = uiState.items,
                onSelectSighting = { selectedSighting = it },
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth()
            )
        } else PullToRefreshBox(
            isRefreshing = uiState.isRefreshing,
            onRefresh = { viewModel.refresh() },
            modifier = Modifier
                .weight(1f)
                .fillMaxWidth()
        ) {
            if (uiState.isLoading && uiState.items.isEmpty()) {
                LazyColumn(
                    contentPadding = PaddingValues(horizontal = PicaSpace.Screen, vertical = PicaSpace.md),
                    verticalArrangement = Arrangement.spacedBy(PicaSpace.sm),
                    modifier = Modifier.fillMaxSize()
                ) {
                    items(6) {
                        PicaSkeletonCard()
                    }
                }
            } else if (uiState.items.isEmpty()) {
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(PicaSpace.xxl),
                    contentAlignment = Alignment.Center
                ) {
                    PicaEmptyState(
                        icon = Icons.Default.DynamicFeed,
                        title = "暂无符合条件的鸟讯",
                        body = "可以扩大时间范围、切换为全国，或清空鸟种关键词再试"
                    ) {
                        if (filterState.hasActiveFilters) {
                            PicaButton(
                                text = "重置筛选条件",
                                variant = PicaButtonVariant.Outline,
                                onClick = { viewModel.resetFilters() }
                            )
                        } else {
                            PicaButton(
                                text = "刷新",
                                variant = PicaButtonVariant.Quiet,
                                onClick = { viewModel.refresh() }
                            )
                        }
                    }
                }
            } else {
                LazyColumn(
                    state = listState,
                    contentPadding = PaddingValues(
                        start = PicaSpace.Screen,
                        end = PicaSpace.Screen,
                        top = PicaSpace.sm + 2.dp,
                        bottom = PicaSpace.xl
                    ),
                    verticalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp),
                    modifier = Modifier.fillMaxSize()
                ) {
                    itemsIndexed(
                        items = uiState.items,
                        key = { _, item -> item.id }
                    ) { _, sighting ->
                        val isLifer = remember(sighting, seenSpeciesSet) {
                            seenSpeciesSet.isLifer(sighting)
                        }
                        ObservationCard(
                            sighting = sighting,
                            onClick = { selectedSighting = sighting },
                            isLifer = isLifer
                        )
                    }

                    if (uiState.isLoadingMore) {
                        item {
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(vertical = PicaSpace.md),
                                contentAlignment = Alignment.Center
                            ) {
                                CircularProgressIndicator(
                                    color = scheme.primary,
                                    modifier = Modifier.size(22.dp),
                                    strokeWidth = 2.dp
                                )
                            }
                        }
                    } else if (!uiState.hasMore && uiState.items.isNotEmpty()) {
                        item {
                            Column(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(vertical = PicaSpace.lg),
                                horizontalAlignment = Alignment.CenterHorizontally,
                                verticalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)
                            ) {
                                val footerText = if (uiState.totalRecords > uiState.total) {
                                    "已载入全部 ${uiState.total} 组鸟讯（共 ${uiState.totalRecords} 条记录）"
                                } else {
                                    "已载入全部 ${uiState.total} 组鸟讯"
                                }
                                Text(
                                    text = footerText,
                                    style = PicaType.TabularMeta,
                                    color = scheme.outline
                                )
                                Text(
                                    text = "数据来自 eBird.org ↗",
                                    style = PicaType.Meta,
                                    color = scheme.primary,
                                    textDecoration = TextDecoration.Underline,
                                    modifier = Modifier.clickable {
                                        runCatching { uriHandler.openUri("https://ebird.org") }
                                    }
                                )
                            }
                        }
                    }
                }
            }
        }
    }

    if (showRegionPicker) {
        RegionPickerSheet(
            currentProvinceCode = filterState.provinceCode,
            currentCityCode = filterState.cityCode,
            onSelectRegion = { pCode, pName, cCode, cName ->
                viewModel.setRegion(pCode, pName, cCode, cName)
            },
            onDismiss = { showRegionPicker = false }
        )
    }

    selectedSighting?.let { sighting ->
        val matchedLocal = remember(sighting, allSpecies) {
            allSpecies.find { local ->
                (sighting.species?.zhName != null && local.chineseName == sighting.species.zhName) ||
                    (sighting.species?.scientificName != null &&
                        local.scientificName.equals(sighting.species.scientificName, ignoreCase = true)) ||
                    local.chineseName == sighting.displayName
            }
        }

        ObservationDetailSheet(
            sighting = sighting,
            matchedLocalSpecies = matchedLocal,
            onViewSpecies = { localSp ->
                selectedSighting = null
                onOpenSpeciesDetail(localSp)
            },
            onRecordSighting = { s, localSp ->
                selectedSighting = null
                onRecordObservation(localSp.id, s.displayName, s.loc?.name)
            },
            onDismiss = { selectedSighting = null }
        )
    }
}
