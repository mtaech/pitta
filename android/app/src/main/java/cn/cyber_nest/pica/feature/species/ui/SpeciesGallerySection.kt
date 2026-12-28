package cn.cyber_nest.pica.feature.species.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.unit.dp
import coil.compose.AsyncImage
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesDetail
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesEntry
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesImage
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaType

/**
 * 详情页配图区：3:2 主图 + 逐图强制署名 + 多图缩略切换。
 */
@Composable
internal fun SpeciesGallerySection(
    entry: PlumeSpeciesEntry?,
    detail: PlumeSpeciesDetail?,
    modifier: Modifier = Modifier
) {
    val images = remember(entry, detail) { collectGalleryImages(entry, detail) }
    if (images.isEmpty()) return

    var selectedIndex by remember(images) { mutableIntStateOf(0) }
    val failedUrls = remember(images) { mutableStateMapOf<String, Boolean>() }
    val visible = images.filter { failedUrls[it.url] != true }
    if (visible.isEmpty()) return

    val index = selectedIndex.coerceIn(0, visible.lastIndex)
    val current = visible[index]
    val scheme = MaterialTheme.colorScheme

    Column(modifier = modifier.fillMaxWidth()) {
        Spacer(Modifier.height(PicaSpace.md))
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .aspectRatio(1.5f)
                .clip(PicaShapeCorner4)
                .background(scheme.surfaceContainer)
        ) {
            AsyncImage(
                model = current.url,
                contentDescription = "鸟种配图",
                contentScale = ContentScale.Crop,
                onError = { failedUrls[current.url] = true },
                modifier = Modifier.fillMaxSize()
            )
        }
        Spacer(Modifier.height(PicaSpace.xs + 2.dp))
        Text(
            text = galleryCredit(index = index, total = visible.size, image = current),
            style = PicaType.TabularMeta,
            color = scheme.outline,
            modifier = Modifier.fillMaxWidth()
        )
        if (visible.size > 1) {
            Spacer(Modifier.height(PicaSpace.sm))
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .horizontalScroll(rememberScrollState()),
                horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm),
                verticalAlignment = Alignment.CenterVertically
            ) {
                visible.forEachIndexed { thumbIndex, image ->
                    val active = thumbIndex == index
                    Surface(
                        onClick = { selectedIndex = thumbIndex },
                        shape = PicaShapeCorner4,
                        color = Color.Transparent,
                        border = BorderStroke(
                            if (active) PicaStroke.Focus else PicaStroke.Hairline,
                            if (active) scheme.primary else scheme.outlineVariant
                        ),
                        tonalElevation = 0.dp,
                        shadowElevation = 0.dp
                    ) {
                        AsyncImage(
                            model = image.thumbUrl?.takeIf { it.isNotBlank() } ?: image.url,
                            contentDescription = "第 ${thumbIndex + 1} 张配图",
                            contentScale = ContentScale.Crop,
                            onError = { failedUrls[image.url] = true },
                            modifier = Modifier
                                .width(60.dp)
                                .height(40.dp)
                                .clip(PicaShapeCorner4)
                        )
                    }
                }
            }
        }
        Spacer(Modifier.height(PicaSpace.xs))
    }
}

private fun galleryCredit(
    index: Int,
    total: Int,
    image: PlumeSpeciesImage
): String {
    val position = "${index + 1}/$total"
    val credit = PlumeLabels.imageCredit(image.attribution, image.license)
    return if (credit == null) position else "$position  $credit"
}

private fun collectGalleryImages(
    entry: PlumeSpeciesEntry?,
    detail: PlumeSpeciesDetail?
): List<PlumeSpeciesImage> {
    val fromDetail = detail?.images.orEmpty().filter { it.url.isNotBlank() }
    if (fromDetail.isNotEmpty()) return fromDetail.take(5)
    val source = detail?.entry ?: entry ?: return emptyList()
    if (!source.hasImage) return emptyList()
    val url = source.imageUrl?.takeIf { it.isNotBlank() } ?: return emptyList()
    return listOf(
        PlumeSpeciesImage(
            url = url,
            thumbUrl = source.imageThumbUrl,
            license = source.imageLicense,
            attribution = source.imageAttribution
        )
    )
}
