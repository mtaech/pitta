package cn.cyber_nest.pica.feature.species.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.feature.species.data.CatalogSyncState
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner2
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType

/**
 * 图鉴页头右侧的紧凑同步微入口：无后端数据时不显示，有同步状态时安静呈现在页头右侧。
 */
@Composable
internal fun SpeciesCatalogSyncRow(
    state: CatalogSyncState,
    cachedSpeciesCount: Int,
    onSync: () -> Unit,
    modifier: Modifier = Modifier
) {
    val hasBackendData = state.syncedAt != null ||
        state.backendSpeciesCount > 0 ||
        state.mappedSpeciesCount > 0 ||
        cachedSpeciesCount > 0
    val visible = state.isSyncing || hasBackendData
    if (!visible) return

    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    val syncing = state.isSyncing
    val failed = !syncing && state.errorMessage != null
    val syncedCount = state.mappedSpeciesCount.takeIf { it > 0 } ?: cachedSpeciesCount
    val label = when {
        syncing -> "同步中"
        failed -> "重试同步"
        syncedCount > 0 -> "已同步 $syncedCount"
        else -> "已同步"
    }

    Row(
        modifier = modifier
            .clip(PicaShapeCorner4)
            .clickable(enabled = !syncing) { onSync() }
            .padding(horizontal = PicaSpace.sm, vertical = PicaSpace.xs),
        verticalAlignment = Alignment.CenterVertically
    ) {
        if (syncing) {
            CircularProgressIndicator(
                strokeWidth = 1.5.dp,
                color = scheme.primary,
                modifier = Modifier.size(12.dp)
            )
        } else {
            Box(
                Modifier
                    .size(6.dp)
                    .clip(PicaShapeCorner2)
                    .background(if (failed) semantic.danger else semantic.positive)
            )
        }
        Spacer(Modifier.width(PicaSpace.xs + 2.dp))
        Text(
            text = label,
            style = PicaType.TabularMeta,
            color = if (failed) semantic.danger else scheme.outline,
            maxLines = 1
        )
    }
}
