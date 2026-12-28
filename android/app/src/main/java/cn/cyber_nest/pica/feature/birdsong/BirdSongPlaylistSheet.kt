package cn.cyber_nest.pica.feature.birdsong

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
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
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.DeleteOutline
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Shuffle
import androidx.compose.material.icons.filled.SkipNext
import androidx.compose.material.icons.filled.SkipPrevious
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.core.player.BirdSongUiState
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.component.PicaSheetDragHandle
import cn.cyber_nest.pica.ui.component.picaDialogMaxHeight
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSheetShape
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType

/**
 * 听鸟鸣播放列表底盘。
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun BirdSongPlaylistSheet(
    state: BirdSongUiState,
    onDismiss: () -> Unit,
    onPlayFrom: (Int) -> Unit,
    onRemove: (Int) -> Unit,
    onClear: () -> Unit,
    onToggleShuffle: () -> Unit,
    onToggle: () -> Unit,
    onNext: () -> Unit,
    onPrevious: () -> Unit
) {
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    val listState = rememberLazyListState()
    val currentId = state.current?.speciesId

    LaunchedEffect(currentId, state.entries.size) {
        val index = state.entries.indexOfFirst { it.speciesId == currentId }
        if (index >= 0) listState.animateScrollToItem(index)
    }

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
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text(
                    text = "听鸟鸣列表",
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.onSurface,
                    modifier = Modifier.weight(1f)
                )
                PicaBadge(
                    text = if (state.shuffle) "随机" else "顺序",
                    color = scheme.primary,
                    style = PicaBadgeStyle.Soft
                )
                Spacer(Modifier.width(PicaSpace.sm))
                Text(
                    text = "共 ${state.entries.size} 种",
                    style = PicaType.TabularMeta,
                    color = scheme.onSurfaceVariant
                )
            }

            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = PicaSpace.lg, vertical = PicaSpace.md),
                horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
            ) {
                PicaButton(
                    text = if (state.shuffle) "随机播放" else "顺序播放",
                    onClick = onToggleShuffle,
                    variant = PicaButtonVariant.Outline,
                    icon = Icons.Default.Shuffle,
                    height = 36.dp,
                    modifier = Modifier.weight(1f)
                )
                PicaButton(
                    text = "清空列表",
                    onClick = onClear,
                    variant = PicaButtonVariant.Danger,
                    icon = Icons.Default.DeleteOutline,
                    height = 36.dp,
                    modifier = Modifier.weight(1f)
                )
            }

            HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)

            LazyColumn(
                state = listState,
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(max = picaDialogMaxHeight(0.46f)),
                contentPadding = PaddingValues(horizontal = PicaSpace.lg, vertical = PicaSpace.xs)
            ) {
                itemsIndexed(state.entries, key = { _, entry -> entry.speciesId }) { index, entry ->
                    val isCurrent = entry.speciesId == currentId
                    val rowMeta = buildString {
                        append(entry.scientificName)
                        append("  ")
                        append("${entry.segments.size} 段")
                        if (entry.needsWifiOnly) append("  需 Wi-Fi")
                    }
                    Surface(
                        shape = PicaShapeCorner4,
                        color = if (isCurrent) scheme.primaryContainer else Color.Transparent,
                        border = if (isCurrent) {
                            BorderStroke(PicaStroke.Hairline, scheme.primary.copy(alpha = 0.5f))
                        } else {
                            null
                        },
                        tonalElevation = 0.dp,
                        shadowElevation = 0.dp,
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(vertical = 2.dp)
                            .clickable { onPlayFrom(entry.speciesId) }
                    ) {
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = PicaSpace.sm, vertical = PicaSpace.sm),
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Text(
                                text = (index + 1).toString().padStart(3, '0'),
                                style = PicaType.TabularMeta,
                                color = if (isCurrent) scheme.primary else scheme.outline,
                                modifier = Modifier.width(32.dp)
                            )
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = entry.chineseName,
                                    style = MaterialTheme.typography.titleSmall,
                                    fontWeight = if (isCurrent) FontWeight.SemiBold else FontWeight.Medium,
                                    color = if (isCurrent) scheme.onPrimaryContainer else scheme.onSurface,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis
                                )
                                Text(
                                    text = rowMeta,
                                    style = PicaType.Meta,
                                    fontStyle = FontStyle.Italic,
                                    color = if (isCurrent) {
                                        scheme.onPrimaryContainer.copy(alpha = 0.85f)
                                    } else {
                                        scheme.onSurfaceVariant
                                    },
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis
                                )
                            }
                            if (entry.needsWifiOnly) {
                                PicaBadge(
                                    text = "Wi-Fi",
                                    color = semantic.warning,
                                    style = PicaBadgeStyle.Soft
                                )
                                Spacer(Modifier.width(PicaSpace.xs))
                            }
                            IconButton(
                                onClick = { onRemove(entry.speciesId) },
                                modifier = Modifier.size(32.dp)
                            ) {
                                Icon(
                                    imageVector = Icons.Default.Close,
                                    contentDescription = "从播放列表移除",
                                    tint = if (isCurrent) scheme.onPrimaryContainer else scheme.outline,
                                    modifier = Modifier.size(16.dp)
                                )
                            }
                        }
                    }
                    if (!isCurrent) {
                        HorizontalDivider(
                            thickness = PicaStroke.Hairline,
                            color = scheme.outlineVariant.copy(alpha = 0.6f)
                        )
                    }
                }
            }

            HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
            Spacer(Modifier.height(PicaSpace.md))

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.Center,
                verticalAlignment = Alignment.CenterVertically
            ) {
                IconButton(onClick = onPrevious, modifier = Modifier.size(44.dp)) {
                    Icon(
                        imageVector = Icons.Default.SkipPrevious,
                        contentDescription = "上一条",
                        tint = scheme.onSurface,
                        modifier = Modifier.size(24.dp)
                    )
                }
                Spacer(Modifier.width(PicaSpace.lg))
                Surface(
                    onClick = onToggle,
                    shape = PicaShapeCorner4,
                    color = scheme.primary,
                    tonalElevation = 0.dp,
                    shadowElevation = 0.dp,
                    modifier = Modifier.size(48.dp)
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Icon(
                            imageVector = if (state.playbackRequested) Icons.Default.Pause else Icons.Default.PlayArrow,
                            contentDescription = if (state.playbackRequested) "暂停" else "播放",
                            tint = scheme.onPrimary,
                            modifier = Modifier.size(26.dp)
                        )
                    }
                }
                Spacer(Modifier.width(PicaSpace.lg))
                IconButton(onClick = onNext, modifier = Modifier.size(44.dp)) {
                    Icon(
                        imageVector = Icons.Default.SkipNext,
                        contentDescription = "下一条",
                        tint = scheme.onSurface,
                        modifier = Modifier.size(24.dp)
                    )
                }
            }
            Spacer(Modifier.height(PicaSpace.lg))
        }
    }
}
