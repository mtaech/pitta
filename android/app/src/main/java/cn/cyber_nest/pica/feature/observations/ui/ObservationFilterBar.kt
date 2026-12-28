package cn.cyber_nest.pica.feature.observations.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.outlined.Place
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.core.plume.model.ObservationFilterState
import cn.cyber_nest.pica.ui.component.PicaSearchBar
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType

@Composable
fun ObservationFilterBar(
    filterState: ObservationFilterState,
    onOpenRegionPicker: () -> Unit,
    onSelectDays: (Int) -> Unit,
    onToggleNotable: () -> Unit,
    onToggleReviewed: () -> Unit,
    onToggleOnlyLifers: () -> Unit,
    onUpdateSpeciesQuery: (String) -> Unit,
    onResetFilters: () -> Unit,
    modifier: Modifier = Modifier
) {
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    var showDaysDropdown by remember { mutableStateOf(false) }
    var isSearching by remember { mutableStateOf(filterState.speciesQuery.isNotEmpty()) }

    Column(
        modifier = modifier
            .fillMaxWidth()
            .background(scheme.background)
            .padding(bottom = PicaSpace.sm)
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = PicaSpace.Screen),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
        ) {
            val isRegionActive = filterState.provinceCode.isNotEmpty()
            FilterChipSurface(
                active = isRegionActive,
                activeColor = scheme.primary,
                activeBg = scheme.primaryContainer,
                activeFg = scheme.onPrimaryContainer,
                onClick = onOpenRegionPicker
            ) {
                Icon(
                    imageVector = Icons.Outlined.Place,
                    contentDescription = null,
                    modifier = Modifier.size(14.dp),
                    tint = if (isRegionActive) scheme.primary else scheme.onSurfaceVariant
                )
                Spacer(Modifier.width(PicaSpace.xs))
                Text(
                    text = filterState.regionLabel,
                    style = PicaType.Meta,
                    fontWeight = if (isRegionActive) FontWeight.SemiBold else FontWeight.Normal,
                    color = if (isRegionActive) scheme.onPrimaryContainer else scheme.onSurface
                )
                Icon(
                    imageVector = Icons.Default.ArrowDropDown,
                    contentDescription = null,
                    modifier = Modifier.size(16.dp),
                    tint = if (isRegionActive) scheme.primary else scheme.onSurfaceVariant
                )
            }

            Box {
                val isDaysActive = filterState.days != 30
                FilterChipSurface(
                    active = isDaysActive,
                    activeColor = scheme.primary,
                    activeBg = scheme.primaryContainer,
                    activeFg = scheme.onPrimaryContainer,
                    onClick = { showDaysDropdown = true }
                ) {
                    Icon(
                        imageVector = Icons.Outlined.Schedule,
                        contentDescription = null,
                        modifier = Modifier.size(14.dp),
                        tint = if (isDaysActive) scheme.primary else scheme.onSurfaceVariant
                    )
                    Spacer(Modifier.width(PicaSpace.xs))
                    Text(
                        text = "最近 ${filterState.days} 天",
                        style = PicaType.TabularMeta,
                        fontWeight = if (isDaysActive) FontWeight.SemiBold else FontWeight.Normal,
                        color = if (isDaysActive) scheme.onPrimaryContainer else scheme.onSurface
                    )
                    Icon(
                        imageVector = Icons.Default.ArrowDropDown,
                        contentDescription = null,
                        modifier = Modifier.size(16.dp),
                        tint = if (isDaysActive) scheme.primary else scheme.onSurfaceVariant
                    )
                }

                DropdownMenu(
                    expanded = showDaysDropdown,
                    onDismissRequest = { showDaysDropdown = false }
                ) {
                    listOf(1, 3, 7, 14, 30).forEach { days ->
                        DropdownMenuItem(
                            text = {
                                Text(
                                    text = "最近 $days 天",
                                    style = MaterialTheme.typography.bodyMedium,
                                    fontWeight = if (filterState.days == days) FontWeight.SemiBold else FontWeight.Normal,
                                    color = if (filterState.days == days) scheme.primary else scheme.onSurface
                                )
                            },
                            onClick = {
                                onSelectDays(days)
                                showDaysDropdown = false
                            }
                        )
                    }
                }
            }

            FilterChipSurface(
                active = filterState.notable,
                activeColor = semantic.danger,
                activeBg = semantic.dangerContainer,
                activeFg = semantic.danger,
                onClick = onToggleNotable
            ) {
                Text(
                    text = "只看稀有",
                    style = PicaType.Meta,
                    fontWeight = if (filterState.notable) FontWeight.SemiBold else FontWeight.Normal,
                    color = if (filterState.notable) semantic.danger else scheme.onSurface
                )
            }

            FilterChipSurface(
                active = filterState.reviewed,
                activeColor = scheme.primary,
                activeBg = scheme.primaryContainer,
                activeFg = scheme.onPrimaryContainer,
                onClick = onToggleReviewed
            ) {
                Text(
                    text = "已审核",
                    style = PicaType.Meta,
                    fontWeight = if (filterState.reviewed) FontWeight.SemiBold else FontWeight.Normal,
                    color = if (filterState.reviewed) scheme.onPrimaryContainer else scheme.onSurface
                )
            }

            FilterChipSurface(
                active = filterState.onlyLifers,
                activeColor = semantic.warning,
                activeBg = semantic.warningContainer,
                activeFg = semantic.warning,
                onClick = onToggleOnlyLifers
            ) {
                Text(
                    text = "加新",
                    style = PicaType.Meta,
                    fontWeight = if (filterState.onlyLifers) FontWeight.SemiBold else FontWeight.Normal,
                    color = if (filterState.onlyLifers) semantic.warning else scheme.onSurface
                )
            }

            FilterChipSurface(
                active = isSearching || filterState.speciesQuery.isNotEmpty(),
                activeColor = scheme.primary,
                activeBg = scheme.primaryContainer,
                activeFg = scheme.onPrimaryContainer,
                onClick = { isSearching = !isSearching }
            ) {
                Icon(
                    imageVector = Icons.Default.Search,
                    contentDescription = "搜鸟种",
                    modifier = Modifier.size(14.dp),
                    tint = if (isSearching || filterState.speciesQuery.isNotEmpty()) scheme.primary else scheme.onSurfaceVariant
                )
                Spacer(Modifier.width(PicaSpace.xs))
                Text(
                    text = filterState.speciesQuery.ifEmpty { "搜鸟种" },
                    style = PicaType.Meta,
                    color = if (isSearching || filterState.speciesQuery.isNotEmpty()) scheme.onPrimaryContainer else scheme.onSurface
                )
            }

            if (filterState.hasActiveFilters) {
                Text(
                    text = "清空",
                    style = PicaType.Meta,
                    fontWeight = FontWeight.Medium,
                    color = scheme.primary,
                    modifier = Modifier
                        .clickable { onResetFilters() }
                        .padding(horizontal = PicaSpace.xs + 2.dp, vertical = PicaSpace.xs)
                )
            }
        }

        AnimatedVisibility(visible = isSearching) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = PicaSpace.Screen, vertical = PicaSpace.sm)
            ) {
                PicaSearchBar(
                    query = filterState.speciesQuery,
                    onQueryChange = onUpdateSpeciesQuery,
                    placeholder = "输入中文名、学名或别名搜索",
                    height = 40.dp
                )
            }
        }
    }
}

@Composable
private fun FilterChipSurface(
    active: Boolean,
    activeColor: Color,
    activeBg: Color,
    activeFg: Color,
    onClick: () -> Unit,
    content: @Composable () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    Surface(
        onClick = onClick,
        shape = PicaShapeCorner4,
        color = if (active) activeBg else scheme.surface,
        contentColor = if (active) activeFg else scheme.onSurface,
        border = BorderStroke(
            if (active) PicaStroke.Focus else PicaStroke.Hairline,
            if (active) activeColor else scheme.outlineVariant
        ),
        tonalElevation = 0.dp,
        shadowElevation = 0.dp,
        modifier = Modifier.height(32.dp)
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 10.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            content()
        }
    }
}
