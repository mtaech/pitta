package cn.cyber_nest.pica.feature.observations.ui

import androidx.compose.foundation.BorderStroke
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
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowForwardIos
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.outlined.Place
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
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
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.core.map.MapPinItem
import cn.cyber_nest.pica.core.map.TiandituLayerMode
import cn.cyber_nest.pica.core.map.TiandituMapView
import cn.cyber_nest.pica.core.plume.model.PlumeSighting
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType
import java.util.Locale

private data class SightingPinGroup(
    val pin: MapPinItem,
    val sightings: List<PlumeSighting>
)

/**
 * 鸟讯地图视图（天地图 + MapLibre）。
 *
 * 严格遵守 ADR 0005：仅落图 `coordPrecision == "exact"` 且坐标非空的记录，
 * 保护种（city/province 脱敏）统计后在顶部提示，不臆测坐标。
 */
@Composable
fun ObservationsMapSection(
    sightings: List<PlumeSighting>,
    onSelectSighting: (PlumeSighting) -> Unit,
    modifier: Modifier = Modifier
) {
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic

    val (groups, hiddenCount) = remember(sightings) {
        val exact = sightings.filter {
            it.coordPrecision == "exact" && it.lat != null && it.lng != null
        }
        val hidden = sightings.size - exact.size
        val grouped = exact.groupBy { s ->
            val locId = s.loc?.id?.takeIf { it.isNotBlank() }
            locId ?: String.format(Locale.US, "%.4f,%.4f", s.lat!!, s.lng!!)
        }.map { (key, list) ->
            val first = list.first()
            val hasNotable = list.any { it.isNotable }
            SightingPinGroup(
                pin = MapPinItem(
                    id = key,
                    lat = first.lat!!,
                    lng = first.lng!!,
                    title = first.displayLocation,
                    subtitle = first.displayRegion,
                    isNotable = hasNotable,
                    count = list.size
                ),
                sightings = list
            )
        }
        grouped to hidden
    }

    var selectedGroupId by remember(sightings) { mutableStateOf<String?>(null) }
    val selectedGroup = remember(groups, selectedGroupId) {
        groups.firstOrNull { it.pin.id == selectedGroupId }
    }

    Column(modifier = modifier.fillMaxSize()) {
        // 顶部精简状态条
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(scheme.surfaceContainerLow)
                .padding(horizontal = PicaSpace.Screen, vertical = PicaSpace.xs + 2.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween
        ) {
            val exactTotal = sightings.size - hiddenCount
            val summary = buildString {
                append("${groups.size} 个鸟点 · $exactTotal 组精确落点")
                if (hiddenCount > 0) {
                    append(" · $hiddenCount 组保护脱敏未落图")
                }
            }
            Text(
                text = summary,
                style = PicaType.Meta,
                color = scheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f)
            )
        }
        HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)

        Box(
            modifier = Modifier
                .weight(1f)
                .fillMaxWidth()
        ) {
            TiandituMapView(
                pins = remember(groups) { groups.map { it.pin } },
                selectedPinId = selectedGroupId,
                initialMode = TiandituLayerMode.SATELLITE,
                onPinClick = { pin -> selectedGroupId = pin.id },
                onMapEmptyClick = { selectedGroupId = null },
                modifier = Modifier.fillMaxSize()
            )

            // 底部选中鸟点悬浮卡片
            if (selectedGroup != null) {
                Surface(
                    shape = PicaShapeCorner4,
                    color = scheme.surface,
                    border = BorderStroke(PicaStroke.Hairline, scheme.outlineVariant),
                    modifier = Modifier
                        .align(Alignment.BottomCenter)
                        .fillMaxWidth()
                        .padding(horizontal = PicaSpace.md, vertical = PicaSpace.lg + 18.dp)
                ) {
                    Column(modifier = Modifier.padding(PicaSpace.md)) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Icon(
                                imageVector = Icons.Outlined.Place,
                                contentDescription = null,
                                tint = scheme.primary,
                                modifier = Modifier.size(16.dp)
                            )
                            Spacer(Modifier.width(PicaSpace.xs))
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = selectedGroup.pin.title,
                                    style = MaterialTheme.typography.titleSmall,
                                    fontWeight = FontWeight.SemiBold,
                                    color = scheme.onSurface,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis
                                )
                                if (selectedGroup.pin.subtitle.isNotBlank()) {
                                    Text(
                                        text = "${selectedGroup.pin.subtitle} · ${selectedGroup.sightings.size} 组鸟讯",
                                        style = PicaType.Meta,
                                        color = scheme.outline,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis
                                    )
                                }
                            }
                            IconButton(
                                onClick = { selectedGroupId = null },
                                modifier = Modifier.size(28.dp)
                            ) {
                                Icon(
                                    imageVector = Icons.Default.Close,
                                    contentDescription = "关闭卡片",
                                    tint = scheme.onSurfaceVariant,
                                    modifier = Modifier.size(16.dp)
                                )
                            }
                        }

                        Spacer(Modifier.height(PicaSpace.xs))
                        HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)

                        LazyColumn(
                            contentPadding = PaddingValues(top = PicaSpace.xs),
                            modifier = Modifier
                                .fillMaxWidth()
                                .heightIn(max = 180.dp)
                        ) {
                            items(selectedGroup.sightings, key = { it.id }) { s ->
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clickable { onSelectSighting(s) }
                                        .padding(vertical = PicaSpace.xs + 2.dp),
                                    verticalAlignment = Alignment.CenterVertically
                                ) {
                                    Text(
                                        text = s.displayName,
                                        style = MaterialTheme.typography.bodyMedium,
                                        fontWeight = FontWeight.Medium,
                                        color = scheme.onSurface,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                        modifier = Modifier.weight(1f)
                                    )
                                    if (s.isNotable) {
                                        Spacer(Modifier.width(PicaSpace.xs))
                                        PicaBadge(
                                            text = "稀有",
                                            color = semantic.danger,
                                            style = PicaBadgeStyle.Soft
                                        )
                                    }
                                    Spacer(Modifier.width(PicaSpace.sm))
                                    Text(
                                        text = s.displayTimeSpanDetail,
                                        style = PicaType.Meta,
                                        color = scheme.outline,
                                        maxLines = 1
                                    )
                                    Spacer(Modifier.width(PicaSpace.xs))
                                    Icon(
                                        imageVector = Icons.AutoMirrored.Filled.ArrowForwardIos,
                                        contentDescription = null,
                                        tint = scheme.outline,
                                        modifier = Modifier.size(12.dp)
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
