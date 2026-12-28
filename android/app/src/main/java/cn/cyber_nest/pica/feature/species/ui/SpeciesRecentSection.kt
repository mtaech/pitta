package cn.cyber_nest.pica.feature.species.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesDetail
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.component.PicaFormSectionHeader
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType

/**
 * 近期鸟讯：近 30 天窗口内的最新记录，带 eBird 必填署名与回链。
 */
@Composable
internal fun SpeciesRecentSection(
    detail: PlumeSpeciesDetail,
    modifier: Modifier = Modifier
) {
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    Column(modifier = modifier.fillMaxWidth()) {
        Spacer(Modifier.height(PicaSpace.lg))
        PicaFormSectionHeader(title = "近期鸟讯")
        Spacer(Modifier.height(PicaSpace.sm))

        if (detail.recent.isEmpty()) {
            Text(
                text = "近 30 天没有该种的记录",
                style = PicaType.Meta,
                color = scheme.outline
            )
            EBirdCredit()
            return@Column
        }

        Text(
            text = "近 30 天 ${detail.entry.recentCount} 条  ${detail.recentCities} 市  ${detail.recentLocations} 个地点",
            style = PicaType.TabularMeta,
            color = scheme.outline
        )
        Spacer(Modifier.height(PicaSpace.xs))

        detail.recent.take(6).forEachIndexed { index, item ->
            if (index > 0) {
                HorizontalDivider(
                    thickness = PicaStroke.Hairline,
                    color = scheme.outlineVariant
                )
            }
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(vertical = PicaSpace.sm),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text(
                    text = PlumeLabels.recentDate(item.obsDt) ?: "—",
                    style = PicaType.TabularMeta,
                    color = scheme.outline,
                    modifier = Modifier.width(44.dp)
                )
                Spacer(Modifier.width(PicaSpace.sm))
                Text(
                    text = item.locName.ifBlank { "未知地点" },
                    style = MaterialTheme.typography.bodyMedium,
                    color = scheme.onSurface,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f)
                )
                if (item.isNotable) {
                    Spacer(Modifier.width(PicaSpace.sm))
                    PicaBadge(
                        text = "少见",
                        color = semantic.danger,
                        style = PicaBadgeStyle.Soft
                    )
                }
                Spacer(Modifier.width(PicaSpace.sm))
                Text(
                    text = item.howMany?.let { "$it 只" } ?: "—",
                    style = PicaType.TabularMeta,
                    color = scheme.onSurfaceVariant
                )
            }
        }

        EBirdCredit()
    }
}

@Composable
private fun EBirdCredit() {
    val scheme = MaterialTheme.colorScheme
    val uriHandler = LocalUriHandler.current
    Spacer(Modifier.height(PicaSpace.sm))
    Text(
        text = "鸟讯数据来自 eBird.org ↗",
        style = PicaType.Meta,
        color = scheme.primary,
        textDecoration = TextDecoration.Underline,
        modifier = Modifier.clickable {
            runCatching { uriHandler.openUri("https://ebird.org") }
        }
    )
}
