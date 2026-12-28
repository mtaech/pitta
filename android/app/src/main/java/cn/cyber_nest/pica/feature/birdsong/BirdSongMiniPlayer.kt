package cn.cyber_nest.pica.feature.birdsong

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.FastForward
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.SkipNext
import androidx.compose.material.icons.filled.SkipPrevious
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.core.player.BirdSongPhase
import cn.cyber_nest.pica.core.player.BirdSongUiState
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner2
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType
import java.util.Locale

/**
 * 听鸟鸣迷你播放条：顶部 2dp 全宽进度条 + 56dp 控制行，去左缘竖条、去中点。
 */
@Composable
fun BirdSongMiniPlayer(
    state: BirdSongUiState,
    onOpen: () -> Unit,
    onToggle: () -> Unit,
    onNext: () -> Unit,
    onPrevious: () -> Unit,
    onSkipIntro: () -> Unit,
    modifier: Modifier = Modifier
) {
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    val entry = state.current ?: state.entries.firstOrNull() ?: return
    val phaseColor = when (state.phase) {
        BirdSongPhase.INTRO -> semantic.warning
        BirdSongPhase.CALL -> scheme.primary
        BirdSongPhase.IDLE -> scheme.outline
    }

    Surface(
        color = scheme.surface,
        tonalElevation = 0.dp,
        shadowElevation = 0.dp,
        modifier = modifier.fillMaxWidth()
    ) {
        Column {
            Box(
                Modifier
                    .fillMaxWidth()
                    .height(PicaStroke.Hairline)
                    .background(scheme.outlineVariant)
            )
            // 顶部 2dp 全宽进度条
            Box(
                Modifier
                    .fillMaxWidth()
                    .height(2.dp)
                    .background(scheme.surfaceContainer)
            ) {
                Box(
                    Modifier
                        .fillMaxWidth(state.progress.coerceIn(0f, 1f))
                        .fillMaxHeight()
                        .background(phaseColor)
                )
            }
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(56.dp)
                    .padding(horizontal = PicaSpace.md),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Surface(
                    shape = PicaShapeCorner2,
                    color = scheme.surfaceContainer,
                    border = BorderStroke(PicaStroke.Hairline, scheme.outlineVariant),
                    tonalElevation = 0.dp,
                    shadowElevation = 0.dp
                ) {
                    Text(
                        text = String.format(Locale.US, "%02d/%d", state.cursor, state.entries.size),
                        style = PicaType.TabularMeta,
                        color = scheme.onSurfaceVariant,
                        maxLines = 1,
                        modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp)
                    )
                }
                Spacer(Modifier.width(PicaSpace.sm))
                Column(
                    modifier = Modifier
                        .weight(1f)
                        .clickable { onOpen() }
                        .padding(vertical = 4.dp)
                ) {
                    Text(
                        text = entry.chineseName,
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.SemiBold,
                        color = scheme.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                    Text(
                        text = if (state.phase == BirdSongPhase.INTRO) {
                            "报名中  ${entry.scientificName}"
                        } else {
                            entry.scientificName
                        },
                        style = PicaType.Meta,
                        fontStyle = if (state.phase == BirdSongPhase.INTRO) FontStyle.Normal else FontStyle.Italic,
                        color = if (state.phase == BirdSongPhase.INTRO) semantic.warning else scheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }

                if (state.phase == BirdSongPhase.INTRO) {
                    IconButton(onClick = onSkipIntro, modifier = Modifier.size(36.dp)) {
                        Icon(
                            imageVector = Icons.Default.FastForward,
                            contentDescription = "跳过报名",
                            tint = semantic.warning,
                            modifier = Modifier.size(18.dp)
                        )
                    }
                }
                IconButton(onClick = onPrevious, modifier = Modifier.size(36.dp)) {
                    Icon(
                        imageVector = Icons.Default.SkipPrevious,
                        contentDescription = "上一条",
                        tint = scheme.onSurface,
                        modifier = Modifier.size(20.dp)
                    )
                }
                Surface(
                    onClick = onToggle,
                    shape = PicaShapeCorner4,
                    color = scheme.primaryContainer,
                    border = BorderStroke(PicaStroke.Hairline, scheme.primary.copy(alpha = 0.4f)),
                    tonalElevation = 0.dp,
                    shadowElevation = 0.dp,
                    modifier = Modifier.size(36.dp)
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Icon(
                            imageVector = if (state.playbackRequested) Icons.Default.Pause else Icons.Default.PlayArrow,
                            contentDescription = if (state.playbackRequested) "暂停" else "播放",
                            tint = scheme.primary,
                            modifier = Modifier.size(20.dp)
                        )
                    }
                }
                IconButton(onClick = onNext, modifier = Modifier.size(36.dp)) {
                    Icon(
                        imageVector = Icons.Default.SkipNext,
                        contentDescription = "下一条",
                        tint = scheme.onSurface,
                        modifier = Modifier.size(20.dp)
                    )
                }
            }
        }
    }
}
