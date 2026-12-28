package cn.cyber_nest.pica.feature.observations.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Place
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.core.plume.model.FreshnessLevel
import cn.cyber_nest.pica.core.plume.model.PlumeSighting
import cn.cyber_nest.pica.core.plume.model.SightingVerification
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType

@Composable
fun ObservationCard(
    sighting: PlumeSighting,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    isLifer: Boolean = false
) {
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic

    val freshnessDotColor = when (sighting.freshness) {
        FreshnessLevel.TODAY -> semantic.positive
        FreshnessLevel.WITHIN_THREE_DAYS -> scheme.primary
        FreshnessLevel.EARLIER -> scheme.outline
    }

    val countText = when {
        sighting.sightingCount > 1 -> "${sighting.sightingCount} 条"
        sighting.howMany != null -> "${sighting.howMany} 只"
        else -> null
    }

    val subName = sighting.species?.scientificName
        ?: sighting.species?.enName
        ?: sighting.rawSpeciesName
    val hasSubName = !subName.isNullOrBlank() && subName != sighting.displayName
    val verification = sighting.verification

    PicaPanel(
        modifier = modifier.fillMaxWidth(),
        onClick = onClick,
        containerColor = scheme.surface,
        contentPadding = PaddingValues(horizontal = PicaSpace.md, vertical = PicaSpace.md)
    ) {
        Column(modifier = Modifier.fillMaxWidth()) {
            // 第一行：中文种名 + 右侧数量/记录条数
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Text(
                    text = sighting.displayName,
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.onSurface,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f)
                )

                if (countText != null) {
                    Spacer(Modifier.width(PicaSpace.sm))
                    Text(
                        text = countText,
                        style = PicaType.TabularBody,
                        color = if (sighting.isNotable) semantic.danger else scheme.primary
                    )
                }
            }

            // 第二行：斜体学名 + 标签组（稀有 / 加新 / 热点 / eBird 核验）
            if (hasSubName || sighting.isNotable || isLifer || sighting.loc?.isHotspot == true || verification != null) {
                Spacer(Modifier.height(PicaSpace.xs))
                FlowRow(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp),
                    verticalArrangement = Arrangement.spacedBy(PicaSpace.xs)
                ) {
                    if (hasSubName) {
                        Text(
                            text = subName!!,
                            style = PicaType.Meta,
                            color = scheme.onSurfaceVariant,
                            fontStyle = FontStyle.Italic,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.align(Alignment.CenterVertically)
                        )
                    }
                    if (sighting.isNotable) {
                        PicaBadge(text = "稀有", color = semantic.danger, style = PicaBadgeStyle.Soft)
                    }
                    if (isLifer) {
                        PicaBadge(text = "加新", color = semantic.warning, style = PicaBadgeStyle.Soft)
                    }
                    if (sighting.loc?.isHotspot == true) {
                        PicaBadge(text = "热点", color = scheme.tertiary, style = PicaBadgeStyle.Soft)
                    }
                    if (verification != null) {
                        VerificationBadge(verification = verification)
                    }
                }
            }

            Spacer(Modifier.height(PicaSpace.xs + 2.dp))

            // 第三行：鸟点位置 + 脱敏
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Icon(
                    imageVector = Icons.Outlined.Place,
                    contentDescription = null,
                    tint = scheme.onSurfaceVariant,
                    modifier = Modifier.size(14.dp)
                )
                Spacer(Modifier.width(PicaSpace.xs))
                Text(
                    text = sighting.displayLocation,
                    style = PicaType.Meta,
                    color = scheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false)
                )
                if (sighting.coordPrecision != "exact") {
                    Spacer(Modifier.width(PicaSpace.sm))
                    Text(
                        text = when (sighting.coordPrecision) {
                            "province" -> "省级脱敏"
                            else -> "城市脱敏"
                        },
                        style = PicaType.Meta,
                        color = scheme.outline
                    )
                }
            }

            Spacer(Modifier.height(PicaSpace.xs))

            // 第四行：地区 + 鲜度时间
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Text(
                    text = sighting.displayRegion,
                    style = PicaType.Meta,
                    color = scheme.outline,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f)
                )
                Spacer(Modifier.width(PicaSpace.sm))
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Box(
                        modifier = Modifier
                            .size(6.dp)
                            .clip(CircleShape)
                            .background(freshnessDotColor)
                    )
                    Spacer(Modifier.width(5.dp))
                    Text(
                        text = sighting.displayTime,
                        style = PicaType.TabularMeta,
                        color = scheme.onSurfaceVariant
                    )
                }
            }
        }
    }
}

/**
 * eBird 核验徽章（组级）。
 */
@Composable
fun VerificationBadge(
    verification: SightingVerification,
    modifier: Modifier = Modifier
) {
    val semantic = PicaTheme.semantic
    val color = when (verification) {
        SightingVerification.REVIEWED_OK -> semantic.positive
        SightingVerification.REVIEWED_REJECTED -> semantic.danger
        SightingVerification.PENDING -> semantic.warning
    }
    PicaBadge(
        text = verification.label,
        color = color,
        style = PicaBadgeStyle.Soft,
        modifier = modifier
    )
}
