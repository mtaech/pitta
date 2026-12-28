package cn.cyber_nest.pica.feature.species

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.GraphicEq
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import cn.cyber_nest.pica.core.birdcall.BirdCallCache
import cn.cyber_nest.pica.core.birdcall.BirdCallLibrary
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.player.BirdSongEntry
import cn.cyber_nest.pica.core.player.BirdSongPlayer
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaType
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.koin.compose.koinInject

/**
 * 鸟种详情页的「鸟鸣录音」区（本地 OSS 录音兜底）。
 */
@Composable
internal fun BirdCallSection(species: BirdSpeciesEntity) {
    val context = LocalContext.current
    val scheme = MaterialTheme.colorScheme
    val birdSongPlayer: BirdSongPlayer = koinInject()
    val playerState by birdSongPlayer.state.collectAsStateWithLifecycle()

    var calls by remember(species.id) { mutableStateOf<List<BirdCallLibrary.BirdCall>>(emptyList()) }
    var loading by remember(species.id) { mutableStateOf(true) }

    LaunchedEffect(species.id) {
        val loaded = withContext(Dispatchers.IO) {
            BirdCallLibrary.ensureLoaded(context)
            BirdCallLibrary.callsOf(species.scientificName)
        }
        calls = loaded
        loading = false
    }

    val entry = remember(species.id, calls) {
        BirdSongEntry(
            speciesId = species.id,
            chineseName = species.chineseName,
            scientificName = species.scientificName,
            segments = calls,
            englishName = species.englishName,
            protectionLevel = species.protectionLevel
        )
    }

    Row(verticalAlignment = Alignment.CenterVertically) {
        Icon(
            imageVector = Icons.Default.GraphicEq,
            contentDescription = null,
            tint = scheme.primary,
            modifier = Modifier.size(18.dp)
        )
        Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
        Text(
            text = if (calls.isEmpty()) "鸟鸣录音" else "鸟鸣录音 (${calls.size} 段)",
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            color = scheme.onSurface
        )
    }
    Spacer(modifier = Modifier.height(PicaSpace.sm))

    when {
        loading -> Text(
            text = "正在读取录音清单",
            style = PicaType.Meta,
            color = scheme.outline
        )

        calls.isEmpty() -> PicaPanel(
            modifier = Modifier.fillMaxWidth(),
            containerColor = scheme.surfaceContainerLow
        ) {
            Text(
                text = "暂无该鸟种的鸣声素材",
                style = PicaType.Meta,
                color = scheme.outline,
                modifier = Modifier.padding(horizontal = PicaSpace.md, vertical = PicaSpace.sm + 2.dp)
            )
        }

        else -> Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)) {
            calls.forEachIndexed { index, call ->
                val isCurrent = playerState.previewUrl == call.url
                val isPlaying = isCurrent && playerState.isPlaying
                val isPreparing = isCurrent && playerState.buffering && !playerState.isPlaying
                Surface(
                    shape = PicaShapeCorner4,
                    border = BorderStroke(
                        if (isPlaying) PicaStroke.Focus else PicaStroke.Hairline,
                        if (isPlaying) scheme.primary else scheme.outlineVariant
                    ),
                    color = if (isPlaying) scheme.primaryContainer else scheme.surfaceContainerLow,
                    tonalElevation = 0.dp,
                    shadowElevation = 0.dp,
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable {
                            if (isCurrent && (playerState.isPlaying || playerState.buffering)) {
                                birdSongPlayer.toggle()
                            } else {
                                birdSongPlayer.preview(entry, call)
                            }
                        }
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = PicaSpace.md, vertical = PicaSpace.sm + 2.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Icon(
                            imageVector = if (isPlaying) Icons.Default.Stop else Icons.Default.PlayArrow,
                            contentDescription = null,
                            tint = scheme.primary,
                            modifier = Modifier.size(18.dp)
                        )
                        Spacer(modifier = Modifier.width(PicaSpace.sm))
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = "录音 ${index + 1}",
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.Medium,
                                color = if (isPlaying) scheme.onPrimaryContainer else scheme.onSurface
                            )
                            Text(
                                text = "${call.formatLabel}  ${call.sizeLabel}" +
                                    if (BirdCallCache.isCached(context, call)) "  已缓存" else "",
                                style = PicaType.TabularMeta,
                                color = if (isPlaying) {
                                    scheme.onPrimaryContainer.copy(alpha = 0.85f)
                                } else {
                                    scheme.outline
                                }
                            )
                        }
                        if (isPreparing) {
                            CircularProgressIndicator(
                                strokeWidth = 2.dp,
                                modifier = Modifier.size(14.dp),
                                color = scheme.primary
                            )
                        }
                    }
                }
            }
        }
    }
}
