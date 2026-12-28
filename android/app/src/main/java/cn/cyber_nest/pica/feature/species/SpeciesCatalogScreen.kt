package cn.cyber_nest.pica.feature.species

import android.widget.Toast
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.PlaylistAdd
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Search
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import coil.compose.AsyncImage
import cn.cyber_nest.pica.core.birdcall.BirdCallLibrary
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.player.BirdSongEntry
import cn.cyber_nest.pica.core.player.BirdSongPlayer
import cn.cyber_nest.pica.core.player.BirdSongPlaylist
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesEntry
import cn.cyber_nest.pica.core.region.RegionLibrary
import cn.cyber_nest.pica.core.region.RegionNode
import cn.cyber_nest.pica.feature.species.ui.PlumeLabels
import cn.cyber_nest.pica.feature.species.ui.SpeciesCatalogSyncRow
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.component.PicaChip
import cn.cyber_nest.pica.ui.component.PicaEmptyState
import cn.cyber_nest.pica.ui.component.PicaFilterField
import cn.cyber_nest.pica.ui.component.PicaPageHeader
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.component.PicaProtectionBadge
import cn.cyber_nest.pica.ui.component.PicaSearchBar
import cn.cyber_nest.pica.ui.component.PicaSectionHeader
import cn.cyber_nest.pica.ui.component.PicaSegmentedTabs
import cn.cyber_nest.pica.ui.component.PicaSheetDragHandle
import cn.cyber_nest.pica.ui.component.picaDialogMaxHeight
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSheetShape
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.koin.androidx.compose.koinViewModel
import org.koin.compose.koinInject

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SpeciesCatalogScreen(
    speciesViewModel: SpeciesViewModel = koinViewModel(),
    onRecordSpecies: (BirdSpeciesEntity) -> Unit = {}
) {
    val searchQuery by speciesViewModel.searchQuery.collectAsStateWithLifecycle()
    val taxonomy by speciesViewModel.taxonomy.collectAsStateWithLifecycle()
    val families by speciesViewModel.families.collectAsStateWithLifecycle()
    val selectedOrder by speciesViewModel.selectedOrder.collectAsStateWithLifecycle()
    val selectedFamily by speciesViewModel.selectedFamily.collectAsStateWithLifecycle()
    val speciesList by speciesViewModel.speciesList.collectAsStateWithLifecycle()
    val visibleSpecies by speciesViewModel.visibleSpecies.collectAsStateWithLifecycle()
    val selectedSpecies by speciesViewModel.selectedSpecies.collectAsStateWithLifecycle()
    val plumeIndex by speciesViewModel.plumeIndex.collectAsStateWithLifecycle()
    val catalogSyncState by speciesViewModel.catalogSyncState.collectAsStateWithLifecycle()
    val speciesProfile by speciesViewModel.speciesProfile.collectAsStateWithLifecycle()
    val provinceNodes by speciesViewModel.provinceNodes.collectAsStateWithLifecycle()
    val cityNodes by speciesViewModel.cityNodes.collectAsStateWithLifecycle()
    val countyNodes by speciesViewModel.countyNodes.collectAsStateWithLifecycle()
    val selectedProvince by speciesViewModel.selectedProvince.collectAsStateWithLifecycle()
    val selectedCity by speciesViewModel.selectedCity.collectAsStateWithLifecycle()
    val selectedCounty by speciesViewModel.selectedCounty.collectAsStateWithLifecycle()
    val regionLabel by speciesViewModel.regionLabel.collectAsStateWithLifecycle()
    val protectionNodes by speciesViewModel.protectionNodes.collectAsStateWithLifecycle()
    val selectedProtection by speciesViewModel.selectedProtection.collectAsStateWithLifecycle()
    val months by speciesViewModel.months.collectAsStateWithLifecycle()
    val selectedMonth by speciesViewModel.selectedMonth.collectAsStateWithLifecycle()
    val seenFilter by speciesViewModel.seenFilter.collectAsStateWithLifecycle()
    val seenLocalSpeciesIds by speciesViewModel.seenLocalSpeciesIds.collectAsStateWithLifecycle()

    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val filterSheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val coroutineScope = rememberCoroutineScope()

    var showFilterSheet by remember { mutableStateOf(false) }
    var filterTab by remember { mutableIntStateOf(0) }

    val context = LocalContext.current
    val birdSongPlayer: BirdSongPlayer = koinInject()
    val playerState by birdSongPlayer.state.collectAsStateWithLifecycle()

    var libraryReady by remember { mutableStateOf(BirdCallLibrary.isLoaded()) }
    var showAddDialog by remember { mutableStateOf(false) }

    LaunchedEffect(Unit) {
        if (!BirdCallLibrary.isLoaded()) {
            withContext(Dispatchers.IO) { BirdCallLibrary.ensureLoaded(context) }
            libraryReady = true
        }
    }

    val candidates = remember(visibleSpecies, libraryReady) {
        visibleSpecies.map { species ->
            BirdSongEntry(
                speciesId = species.id,
                chineseName = species.chineseName,
                scientificName = species.scientificName,
                segments = BirdCallLibrary.callsOf(species.scientificName),
                englishName = species.englishName,
                protectionLevel = species.protectionLevel
            )
        }
    }
    val playableCount = candidates.count { it.segments.isNotEmpty() }
    val scheme = MaterialTheme.colorScheme

    Column(modifier = Modifier.fillMaxSize()) {
        // 极简页头 + 紧凑同步入口与播单按钮
        PicaPageHeader(
            title = "图鉴",
            trailing = {
                SpeciesCatalogSyncRow(
                    state = catalogSyncState,
                    cachedSpeciesCount = plumeIndex.size,
                    onSync = { speciesViewModel.syncCatalog(true) }
                )
                PicaButton(
                    text = if (playableCount > 0) "播单 $playableCount" else "无音频",
                    icon = Icons.AutoMirrored.Filled.PlaylistAdd,
                    enabled = playableCount > 0,
                    onClick = { showAddDialog = true },
                    variant = PicaButtonVariant.Outline,
                    height = 34.dp
                )
            }
        )

        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(horizontal = PicaSpace.Screen)
        ) {
            // 检索台
            PicaSearchBar(
                query = searchQuery,
                onQueryChange = { speciesViewModel.onSearchQueryChange(it) },
                placeholder = "搜索鸟名 拼音简拼 拉丁学名",
                trailingText = "${visibleSpecies.size} 种"
            )

            Spacer(modifier = Modifier.height(PicaSpace.sm))

            // 单行紧凑筛选条：目科 / 地区 / 月份 + 保护等级
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .horizontalScroll(rememberScrollState()),
                horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                PicaFilterField(
                    label = "目科",
                    value = selectedFamily ?: selectedOrder ?: "",
                    active = selectedOrder != null,
                    onClick = {
                        filterTab = 0
                        showFilterSheet = true
                    }
                )
                PicaFilterField(
                    label = "地区",
                    value = regionLabel.ifEmpty { "" }.substringAfterLast(" › "),
                    active = selectedProvince != null,
                    onClick = {
                        filterTab = 1
                        showFilterSheet = true
                    }
                )
                PicaFilterField(
                    label = "月份",
                    value = if (selectedMonth != null) monthLabel(selectedMonth) else "",
                    active = selectedMonth != null,
                    onClick = {
                        filterTab = 2
                        showFilterSheet = true
                    }
                )

                Box(
                    Modifier
                        .width(PicaStroke.Hairline)
                        .height(16.dp)
                        .background(scheme.outlineVariant)
                )

                SeenFilter.entries.forEach { option ->
                    PicaChip(
                        label = option.label,
                        selected = seenFilter == option,
                        onClick = { speciesViewModel.onSelectSeenFilter(option) },
                        height = 34.dp
                    )
                }

                Box(
                    Modifier
                        .width(PicaStroke.Hairline)
                        .height(16.dp)
                        .background(scheme.outlineVariant)
                )

                PicaChip(
                    label = "全部等级",
                    selected = selectedProtection == null,
                    onClick = { speciesViewModel.onSelectProtection(null) },
                    height = 34.dp
                )
                protectionNodes.forEach { node ->
                    PicaChip(
                        label = node.name,
                        selected = selectedProtection == node.name,
                        onClick = { speciesViewModel.onSelectProtection(node.name) },
                        height = 34.dp
                    )
                }
            }

            // 筛选面包屑（只在有筛选时出现）
            val hasActiveFilter = selectedOrder != null || selectedFamily != null ||
                selectedProvince != null || selectedProtection != null || selectedMonth != null ||
                seenFilter != SeenFilter.ALL
            if (hasActiveFilter) {
                Spacer(modifier = Modifier.height(PicaSpace.sm))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text(
                        text = buildList {
                            selectedOrder?.let(::add)
                            selectedFamily?.let(::add)
                            if (regionLabel.isNotEmpty()) add(regionLabel)
                            selectedMonth?.let { add(monthLabel(it)) }
                            if (seenFilter != SeenFilter.ALL) add(seenFilter.label)
                            selectedProtection?.let(::add)
                        }.joinToString(" › "),
                        style = PicaType.Meta,
                        fontWeight = FontWeight.Medium,
                        color = scheme.primary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f)
                    )
                    Spacer(modifier = Modifier.width(PicaSpace.sm))
                    Text(
                        text = "清除筛选",
                        style = PicaType.Meta,
                        fontWeight = FontWeight.SemiBold,
                        color = scheme.onSurfaceVariant,
                        modifier = Modifier
                            .clickable { speciesViewModel.clearFilters() }
                            .padding(horizontal = PicaSpace.xs, vertical = PicaSpace.xxs)
                    )
                }
            }

            Spacer(modifier = Modifier.height(PicaSpace.sm))

            if (visibleSpecies.isEmpty()) {
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(vertical = PicaSpace.xl),
                    contentAlignment = Alignment.TopCenter
                ) {
                    PicaEmptyState(
                        icon = Icons.Default.Search,
                        title = "没有匹配的鸟种",
                        body = "换个关键词或清空当前筛选条件"
                    ) {
                        if (hasActiveFilter || searchQuery.isNotEmpty()) {
                            PicaButton(
                                text = "清空条件",
                                onClick = { speciesViewModel.clearFilters() },
                                variant = PicaButtonVariant.Outline
                            )
                        }
                    }
                }
            } else {
                LazyColumn(
                    modifier = Modifier.fillMaxSize(),
                    contentPadding = PaddingValues(bottom = PicaSpace.ListTail),
                    verticalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)
                ) {
                    items(visibleSpecies, key = { it.id }) { species ->
                        val segments = remember(species.id, libraryReady) {
                            BirdCallLibrary.callsOf(species.scientificName)
                        }
                        SpeciesCard(
                            species = species,
                            isSeen = species.id in seenLocalSpeciesIds,
                            thumbnailEntry = plumeIndex[species.id],
                            onClick = { speciesViewModel.onSelectSpecies(species) },
                            addedToPlaylist = playerState.entries.any { it.speciesId == species.id },
                            onAddToPlaylist = {
                                if (segments.isEmpty()) {
                                    Toast.makeText(
                                        context,
                                        "「${species.chineseName}」暂无鸣声素材",
                                        Toast.LENGTH_SHORT
                                    ).show()
                                } else {
                                    val outcome = birdSongPlayer.add(
                                        listOf(
                                            BirdSongEntry(
                                                speciesId = species.id,
                                                chineseName = species.chineseName,
                                                scientificName = species.scientificName,
                                                segments = segments,
                                                englishName = species.englishName,
                                                protectionLevel = species.protectionLevel
                                            )
                                        )
                                    )
                                    val text = if (outcome.added.isNotEmpty()) {
                                        "已加入「${species.chineseName}」"
                                    } else {
                                        "「${species.chineseName}」已在播放列表里"
                                    }
                                    Toast.makeText(context, text, Toast.LENGTH_SHORT).show()
                                }
                            }
                        )
                    }
                }
            }
        }
    }

    if (showAddDialog) {
        val outcome = BirdSongPlaylist.planAdd(playerState.entries, candidates)
        Dialog(
            onDismissRequest = { showAddDialog = false },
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
                        text = "加入听鸟鸣播放列表",
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = scheme.onSurface
                    )
                    Spacer(Modifier.height(PicaSpace.sm))
                    Text(
                        text = "当前筛选 ${candidates.size} 种，其中 $playableCount 种有鸣声素材。",
                        style = MaterialTheme.typography.bodyMedium,
                        color = scheme.onSurfaceVariant
                    )
                    Spacer(Modifier.height(PicaSpace.xs + 2.dp))
                    Text(
                        text = "新增 ${outcome.added.size} 种  已在列表 ${outcome.skippedExisting} 种  无素材 ${outcome.skippedNoMaterial} 种",
                        style = PicaType.TabularBody,
                        color = scheme.onSurface
                    )
                    if (outcome.wifiOnly > 0) {
                        Spacer(Modifier.height(PicaSpace.xs))
                        Text(
                            text = "其中 ${outcome.wifiOnly} 种素材较大，需在 Wi-Fi 下播放。",
                            style = PicaType.Meta,
                            color = scheme.outline
                        )
                    }
                    Spacer(Modifier.height(PicaSpace.xs))
                    Text(
                        text = "加入后不会自动播放，点击底部播放条即可开始。",
                        style = PicaType.Meta,
                        color = scheme.outline
                    )
                    Spacer(Modifier.height(PicaSpace.lg))
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                    ) {
                        PicaButton(
                            text = "取消",
                            onClick = { showAddDialog = false },
                            variant = PicaButtonVariant.Outline,
                            modifier = Modifier.weight(1f)
                        )
                        PicaButton(
                            text = "加入 ${outcome.added.size} 种",
                            enabled = outcome.added.isNotEmpty(),
                            onClick = {
                                val result = birdSongPlayer.add(candidates)
                                Toast.makeText(
                                    context,
                                    "已加入 ${result.added.size} 种到听鸟鸣列表",
                                    Toast.LENGTH_SHORT
                                ).show()
                                showAddDialog = false
                            },
                            variant = PicaButtonVariant.Ink,
                            modifier = Modifier.weight(1.3f)
                        )
                    }
                }
            }
        }
    }

    if (showFilterSheet) {
        SpeciesFilterSheet(
            sheetState = filterSheetState,
            tab = filterTab,
            onTabChange = { filterTab = it },
            taxonomy = taxonomy,
            families = families,
            selectedOrder = selectedOrder,
            selectedFamily = selectedFamily,
            onSelectOrder = { speciesViewModel.onSelectOrder(it) },
            onSelectFamily = { speciesViewModel.onSelectFamily(it) },
            provinceNodes = provinceNodes,
            cityNodes = cityNodes,
            countyNodes = countyNodes,
            selectedProvince = selectedProvince,
            selectedCity = selectedCity,
            selectedCounty = selectedCounty,
            onSelectProvince = { speciesViewModel.onSelectProvince(it) },
            onSelectCity = { speciesViewModel.onSelectCity(it) },
            onSelectCounty = { speciesViewModel.onSelectCounty(it) },
            months = months,
            selectedMonth = selectedMonth,
            onSelectMonth = { speciesViewModel.onSelectMonth(it) },
            totalSpecies = speciesList.size,
            resultCount = visibleSpecies.size,
            onClear = { speciesViewModel.clearFilters() },
            onDismiss = {
                coroutineScope.launch {
                    filterSheetState.hide()
                    showFilterSheet = false
                }
            }
        )
    }

    if (selectedSpecies != null) {
        SpeciesDetailSheet(
            species = selectedSpecies!!,
            sheetState = sheetState,
            onDismiss = {
                coroutineScope.launch {
                    sheetState.hide()
                    speciesViewModel.onSelectSpecies(null)
                }
            },
            onRecordObservation = { sp ->
                coroutineScope.launch {
                    sheetState.hide()
                    speciesViewModel.onSelectSpecies(null)
                    onRecordSpecies(sp)
                }
            },
            profileState = speciesProfile,
            onRetryProfile = { speciesViewModel.retrySpeciesProfile() }
        )
    }
}

@Composable
private fun SpeciesCard(
    species: BirdSpeciesEntity,
    onClick: () -> Unit,
    isSeen: Boolean = false,
    addedToPlaylist: Boolean = false,
    onAddToPlaylist: (() -> Unit)? = null,
    thumbnailEntry: PlumeSpeciesEntry? = null
) {
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    val thumbnail = thumbnailEntry?.let { entry ->
        (entry.imageThumbUrl ?: entry.imageUrl)?.takeIf { it.isNotBlank() }
    }
    val thumbnailCredit = if (thumbnail == null) {
        null
    } else {
        PlumeLabels.imageCredit(thumbnailEntry?.imageAttribution, thumbnailEntry?.imageLicense)
    }

    PicaPanel(
        onClick = onClick,
        modifier = Modifier.fillMaxWidth(),
        contentPadding = PaddingValues(horizontal = PicaSpace.md, vertical = PicaSpace.md)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically
        ) {
            if (thumbnail != null) {
                SpeciesThumbnail(url = thumbnail)
                Spacer(Modifier.width(PicaSpace.md))
            }
            Column(modifier = Modifier.weight(1f)) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.weight(1f)
                    ) {
                        Text(
                            text = species.chineseName,
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = FontWeight.SemiBold,
                            color = scheme.onSurface,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false)
                        )
                        Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                        Text(
                            text = species.pinyinAbbr,
                            style = PicaType.Meta,
                            color = scheme.outline,
                            maxLines = 1
                        )
                    }
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        if (isSeen) {
                            PicaBadge(
                                text = "已见",
                                color = semantic.positive,
                                style = PicaBadgeStyle.Soft
                            )
                            Spacer(modifier = Modifier.width(PicaSpace.xs))
                        }
                        if (species.protectionLevel != "常见" && species.protectionLevel.isNotBlank()) {
                            PicaProtectionBadge(level = species.protectionLevel)
                            Spacer(modifier = Modifier.width(PicaSpace.xs))
                        }
                        if (onAddToPlaylist != null) {
                            IconButton(
                                onClick = onAddToPlaylist,
                                modifier = Modifier.size(30.dp)
                            ) {
                                Icon(
                                    imageVector = if (addedToPlaylist) Icons.Default.Check else Icons.Default.Add,
                                    contentDescription = if (addedToPlaylist) "已在播放列表" else "加入听鸟鸣",
                                    tint = if (addedToPlaylist) scheme.tertiary else scheme.primary,
                                    modifier = Modifier.size(18.dp)
                                )
                            }
                        }
                    }
                }

                Spacer(modifier = Modifier.height(PicaSpace.xxs))

                Text(
                    text = "${species.scientificName}  ${species.englishName}",
                    style = PicaType.Meta,
                    fontStyle = FontStyle.Italic,
                    color = scheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )

                Spacer(modifier = Modifier.height(PicaSpace.xs))

                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        text = "${species.orderName} › ${species.familyName}",
                        style = PicaType.Meta,
                        color = scheme.primary,
                        fontWeight = FontWeight.Medium,
                        maxLines = 1
                    )
                    if (species.habit.isNotBlank()) {
                        Spacer(modifier = Modifier.width(PicaSpace.sm))
                        Text(
                            text = species.habit.take(20),
                            style = PicaType.Meta,
                            color = scheme.outline,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    }
                }

                if (thumbnailCredit != null) {
                    Spacer(modifier = Modifier.height(PicaSpace.xs))
                    Text(
                        // 署名是 CC 许可义务，宁可多占一行也不截断
                        text = "配图 $thumbnailCredit",
                        style = PicaType.Meta,
                        color = scheme.outline
                    )
                }
            }
        }
    }
}

@Composable
private fun SpeciesThumbnail(url: String) {
    val scheme = MaterialTheme.colorScheme
    var failed by remember(url) { mutableStateOf(false) }
    if (failed) return
    AsyncImage(
        model = url,
        contentDescription = "鸟种配图",
        contentScale = ContentScale.Crop,
        onError = { failed = true },
        modifier = Modifier
            .width(72.dp)
            .height(48.dp)
            .clip(PicaShapeCorner4)
            .background(scheme.surfaceContainer)
            .border(PicaStroke.Hairline, scheme.outlineVariant, PicaShapeCorner4)
    )
}

private data class FilterOption(
    val key: String?,
    val label: String,
    val count: Int,
    val selected: Boolean
)

private fun monthLabel(month: String?): String =
    month?.toIntOrNull()?.let { "$it 月" } ?: "全年"

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun SpeciesFilterSheet(
    sheetState: SheetState,
    tab: Int,
    onTabChange: (Int) -> Unit,
    taxonomy: List<SpeciesTaxonNode>,
    families: List<SpeciesTaxonNode>,
    selectedOrder: String?,
    selectedFamily: String?,
    onSelectOrder: (String?) -> Unit,
    onSelectFamily: (String?) -> Unit,
    provinceNodes: List<RegionNode>,
    cityNodes: List<RegionNode>,
    countyNodes: List<RegionNode>,
    selectedProvince: String?,
    selectedCity: String?,
    selectedCounty: String?,
    onSelectProvince: (String?) -> Unit,
    onSelectCity: (String?) -> Unit,
    onSelectCounty: (String?) -> Unit,
    months: List<String>,
    selectedMonth: String?,
    onSelectMonth: (String?) -> Unit,
    totalSpecies: Int,
    resultCount: Int,
    onClear: () -> Unit,
    onDismiss: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        shape = PicaSheetShape,
        containerColor = scheme.surface,
        dragHandle = { PicaSheetDragHandle() }
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .navigationBarsPadding()
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = PicaSpace.lg),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Text(
                    text = "分类与地区筛选",
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.onSurface
                )
                Text(
                    text = "$resultCount / $totalSpecies 种",
                    style = PicaType.TabularMeta,
                    color = scheme.primary
                )
            }

            PicaSegmentedTabs(
                items = listOf("分类", "地区", "月份"),
                selectedIndex = tab,
                onSelect = onTabChange,
                modifier = Modifier.padding(
                    start = PicaSpace.lg,
                    end = PicaSpace.lg,
                    top = PicaSpace.md,
                    bottom = PicaSpace.md
                )
            )

            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(max = picaDialogMaxHeight(0.56f))
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = PicaSpace.lg)
            ) {
                if (tab == 0) {
                    FilterGroup(
                        title = "目",
                        code = "共 ${taxonomy.size} 目",
                        options = buildList {
                            add(FilterOption(null, "全部目", totalSpecies, selectedOrder == null))
                            taxonomy.forEach { node ->
                                add(FilterOption(node.name, node.name, node.count, selectedOrder == node.name))
                            }
                        },
                        onSelect = onSelectOrder,
                        collapsible = true
                    )
                    if (selectedOrder != null) {
                        Spacer(Modifier.height(PicaSpace.xl))
                        FilterGroup(
                            title = "科",
                            code = "共 ${families.size} 科",
                            options = buildList {
                                add(
                                    FilterOption(
                                        null,
                                        "全部科",
                                        families.sumOf { it.count },
                                        selectedFamily == null
                                    )
                                )
                                families.forEach { node ->
                                    add(FilterOption(node.name, node.name, node.count, selectedFamily == node.name))
                                }
                            },
                            onSelect = onSelectFamily
                        )
                    }
                } else if (tab == 1) {
                    FilterGroup(
                        title = "省级行政区",
                        code = "共 ${provinceNodes.size} 个",
                        options = buildList {
                            add(FilterOption(null, "全国", totalSpecies, selectedProvince == null))
                            provinceNodes.forEach { node ->
                                add(
                                    FilterOption(
                                        node.code,
                                        node.name,
                                        RegionLibrary.speciesCountOf(node.code),
                                        selectedProvince == node.code
                                    )
                                )
                            }
                        },
                        onSelect = onSelectProvince,
                        collapsible = true
                    )
                    if (selectedProvince != null && cityNodes.isNotEmpty()) {
                        Spacer(Modifier.height(PicaSpace.xl))
                        FilterGroup(
                            title = "市",
                            code = "共 ${cityNodes.size} 个",
                            options = buildList {
                                add(
                                    FilterOption(
                                        null,
                                        "全部市",
                                        RegionLibrary.speciesCountOf(selectedProvince),
                                        selectedCity == null
                                    )
                                )
                                cityNodes.forEach { node ->
                                    add(
                                        FilterOption(
                                            node.code,
                                            node.name,
                                            RegionLibrary.speciesCountOf(node.code),
                                            selectedCity == node.code
                                        )
                                    )
                                }
                            },
                            onSelect = onSelectCity,
                            collapsible = true
                        )
                    }
                    if (selectedCity != null && countyNodes.isNotEmpty()) {
                        Spacer(Modifier.height(PicaSpace.xl))
                        FilterGroup(
                            title = "区县",
                            code = "共 ${countyNodes.size} 个",
                            options = buildList {
                                add(
                                    FilterOption(
                                        null,
                                        "全部区县",
                                        RegionLibrary.speciesCountOf(selectedCity),
                                        selectedCounty == null
                                    )
                                )
                                countyNodes.forEach { node ->
                                    add(
                                        FilterOption(
                                            node.code,
                                            node.name,
                                            RegionLibrary.speciesCountOf(node.code),
                                            selectedCounty == node.code
                                        )
                                    )
                                }
                            },
                            onSelect = onSelectCounty
                        )
                    }
                } else {
                    FilterGroup(
                        title = "月份",
                        code = "共 ${months.size} 个月",
                        options = buildList {
                            add(FilterOption(null, "全年", totalSpecies, selectedMonth == null))
                            months.forEach { month ->
                                add(
                                    FilterOption(
                                        month,
                                        monthLabel(month),
                                        RegionLibrary.monthSpeciesCount(month),
                                        selectedMonth == month
                                    )
                                )
                            }
                        },
                        onSelect = onSelectMonth
                    )
                }
            }

            Spacer(Modifier.height(PicaSpace.lg))
            HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
            Spacer(Modifier.height(PicaSpace.md))

            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = PicaSpace.lg),
                horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
            ) {
                PicaButton(
                    text = "清空全部",
                    onClick = onClear,
                    variant = PicaButtonVariant.Outline,
                    height = 42.dp,
                    modifier = Modifier.weight(1f)
                )
                PicaButton(
                    text = "查看 $resultCount 种",
                    onClick = onDismiss,
                    variant = PicaButtonVariant.Ink,
                    height = 42.dp,
                    modifier = Modifier.weight(1.6f)
                )
            }
            Spacer(Modifier.height(PicaSpace.lg))
        }
    }
}

@Composable
private fun FilterGroup(
    title: String,
    code: String,
    options: List<FilterOption>,
    onSelect: (String?) -> Unit,
    collapsible: Boolean = false
) {
    val picked = options.firstOrNull { it.selected && it.key != null }
    val visible = if (collapsible && picked != null) listOf(picked) else options

    PicaSectionHeader(title = title, trailing = code)
    Spacer(Modifier.height(PicaSpace.sm))
    FlowRow(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp),
        verticalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)
    ) {
        visible.forEach { option ->
            PicaChip(
                label = option.label,
                count = option.count,
                selected = option.selected,
                onClick = { onSelect(option.key) },
                height = 32.dp
            )
        }
        if (collapsible && picked != null) {
            PicaChip(
                label = "换一个",
                count = null,
                selected = false,
                onClick = { onSelect(null) },
                height = 32.dp
            )
        }
    }
}
