package cn.cyber_nest.pica.feature.species.ui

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
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.player.BirdSongEntry
import cn.cyber_nest.pica.core.player.BirdSongPlayer
import cn.cyber_nest.pica.core.plume.PlumeApiClient
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesSound
import cn.cyber_nest.pica.ui.component.PicaFormSectionHeader
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaType
import org.koin.compose.koinInject
import java.util.Locale

private val SOUND_EXTENSIONS = setOf("mp3", "m4a", "wav", "ogg", "flac")

/**
 * 后端录音列表（xeno-canto 同源代理），带逐条强制署名与回链。
 */
@Composable
internal fun SpeciesSoundSection(
    species: BirdSpeciesEntity,
    sounds: List<PlumeSpeciesSound>,
    modifier: Modifier = Modifier
) {
    val playable = remember(sounds) { sounds.filter { it.url.isNotBlank() } }
    if (playable.isEmpty()) return

    val birdSongPlayer: BirdSongPlayer = koinInject()
    val apiClient: PlumeApiClient = koinInject()
    val playerState by birdSongPlayer.state.collectAsStateWithLifecycle()
    val uriHandler = LocalUriHandler.current
    val scheme = MaterialTheme.colorScheme
    val entry = remember(species) {
        BirdSongEntry(
            speciesId = species.id,
            chineseName = species.chineseName,
            scientificName = species.scientificName,
            englishName = species.englishName,
            protectionLevel = species.protectionLevel
        )
    }
    val resolvedUrls = remember(playable, apiClient) {
        playable.map { apiClient.resolveUrl(it.url) }
    }

    Column(modifier = modifier.fillMaxWidth()) {
        PicaFormSectionHeader(title = "鸣声录音", trailing = "${playable.size} 段")
        Spacer(Modifier.height(PicaSpace.sm))
        Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)) {
            playable.forEachIndexed { index, sound ->
                val resolvedUrl = resolvedUrls[index]
                val isCurrent = playerState.previewUrl == resolvedUrl
                val isPlaying = isCurrent && playerState.isPlaying
                val isPreparing = isCurrent && playerState.buffering && !playerState.isPlaying
                val cacheName = remember(sound, index) { previewCacheName(sound, index) }
                val recordist = sound.recordist?.trim()?.takeIf { it.isNotEmpty() }
                val license = sound.license?.trim()?.takeIf { it.isNotEmpty() }
                val pageUrl = sound.pageUrl?.trim()?.takeIf { it.isNotEmpty() }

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
                            if (isCurrent && (isPlaying || isPreparing)) {
                                birdSongPlayer.toggle()
                            } else {
                                birdSongPlayer.previewUrl(entry, resolvedUrl, cacheName)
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
                        Spacer(Modifier.width(PicaSpace.sm))
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = soundHeadline(sound),
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.Medium,
                                color = if (isPlaying) scheme.onPrimaryContainer else scheme.onSurface
                            )
                            Spacer(Modifier.height(PicaSpace.xxs))
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Text(
                                    text = "${recordist ?: "未署名录音者"} / ${license ?: "许可未标注"}",
                                    style = PicaType.Meta,
                                    color = if (isPlaying) {
                                        scheme.onPrimaryContainer.copy(alpha = 0.85f)
                                    } else {
                                        scheme.outline
                                    },
                                    modifier = Modifier.weight(1f)
                                )
                                if (pageUrl != null) {
                                    Spacer(Modifier.width(PicaSpace.sm))
                                    Text(
                                        text = "xeno-canto ↗",
                                        style = PicaType.Meta,
                                        fontWeight = FontWeight.SemiBold,
                                        color = scheme.primary,
                                        maxLines = 1,
                                        modifier = Modifier.clickable {
                                            runCatching { uriHandler.openUri(pageUrl) }
                                        }
                                    )
                                }
                            }
                        }
                        if (isPreparing) {
                            Spacer(Modifier.width(PicaSpace.sm))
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

private fun soundHeadline(sound: PlumeSpeciesSound): String {
    val soundClass = PlumeLabels.soundClass(sound.soundClass) ?: "录音"
    val meta = buildList {
        sound.quality?.trim()?.takeIf { it.isNotEmpty() }?.let { add("质量 $it") }
        sound.length?.trim()?.takeIf { it.isNotEmpty() }?.let(::add)
    }
    return if (meta.isEmpty()) soundClass else "$soundClass  ${meta.joinToString("  ")}"
}

private fun previewCacheName(sound: PlumeSpeciesSound, index: Int): String {
    val xcId = sound.xcId?.trim()
        ?.takeIf { it.isNotEmpty() }
        ?.filter { it.isLetterOrDigit() }
        ?.takeIf { it.isNotEmpty() }
        ?: (sound.url.hashCode().toUInt().toString(16) + "x" + index)
    val extension = sound.url.substringAfterLast('.', "")
        .lowercase(Locale.US)
        .takeIf { it in SOUND_EXTENSIONS }
        ?: "mp3"
    return "xc_$xcId.$extension"
}
