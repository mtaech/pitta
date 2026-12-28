package cn.cyber_nest.pica.ui.component

import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Clear
import androidx.compose.material.icons.filled.Search
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.ui.theme.PicaLightTextPrimary
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner2
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType

// ============================================================================
// Pica v4 组件库 · 结构件
// ----------------------------------------------------------------------------
// 1) 4dp / 2dp 极简微圆角；
// 2) 全端统一 0.5dp 极细边框与平面色阶层级，零阴影、零左缘彩条；
// 3) 最小字号 12sp，数字统一 tnum 对齐，零中点文案。
// ============================================================================

/**
 * 智能前景色对比度计算：直接比较白字与深墨字的对比度，取更优者。
 */
fun picaOnColor(background: Color): Color {
    val l = background.luminance()
    val contrastWithWhite = 1.05f / (l + 0.05f)
    val contrastWithDark = (l + 0.05f) / (PicaLightTextPrimary.luminance() + 0.05f)
    return if (contrastWithDark >= contrastWithWhite) PicaLightTextPrimary else Color.White
}

/**
 * 保护级别 → 主题自适应语义色。
 */
@Composable
fun picaProtectionColor(level: String): Color {
    val semantic = PicaTheme.semantic
    return when {
        level.contains("一级") -> semantic.danger
        level.contains("二级") -> semantic.warning
        level.contains("三有") -> semantic.positive
        level.contains("外来") -> semantic.exotic
        else -> semantic.neutral
    }
}

// ---------------------------------------------------------------------------
// 1. 页面级极简单行页头 (PicaPageHeader)
// ---------------------------------------------------------------------------

@Composable
fun PicaPageHeader(
    title: String,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    trailing: @Composable RowScope.() -> Unit = {}
) {
    val scheme = MaterialTheme.colorScheme
    Row(
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = PicaSpace.Screen, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = title,
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.SemiBold,
                color = scheme.onBackground,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
            if (!subtitle.isNullOrBlank()) {
                Spacer(Modifier.height(PicaSpace.xxs))
                Text(
                    text = subtitle,
                    style = PicaType.Meta,
                    color = scheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs),
            content = trailing
        )
    }
}

// ---------------------------------------------------------------------------
// 2. 面板卡片 (PicaPanel)
// ---------------------------------------------------------------------------

@Composable
fun PicaPanel(
    modifier: Modifier = Modifier,
    shape: Shape = PicaShapeCorner4,
    containerColor: Color = MaterialTheme.colorScheme.surface,
    borderColor: Color = MaterialTheme.colorScheme.outlineVariant,
    borderWidth: Dp = PicaStroke.Hairline,
    contentPadding: PaddingValues = PaddingValues(0.dp),
    onClick: (() -> Unit)? = null,
    content: @Composable () -> Unit
) {
    val border = if (borderWidth > 0.dp) BorderStroke(borderWidth, borderColor) else null
    if (onClick != null) {
        Surface(
            onClick = onClick,
            shape = shape,
            color = containerColor,
            border = border,
            tonalElevation = 0.dp,
            shadowElevation = 0.dp,
            modifier = modifier
        ) {
            Box(Modifier.padding(contentPadding)) { content() }
        }
    } else {
        Surface(
            shape = shape,
            color = containerColor,
            border = border,
            tonalElevation = 0.dp,
            shadowElevation = 0.dp,
            modifier = modifier
        ) {
            Box(Modifier.padding(contentPadding)) { content() }
        }
    }
}

// ---------------------------------------------------------------------------
// 3. 统一检索台 (PicaSearchBar)
// ---------------------------------------------------------------------------

@Composable
fun PicaSearchBar(
    query: String,
    onQueryChange: (String) -> Unit,
    placeholder: String,
    modifier: Modifier = Modifier,
    trailingText: String? = null,
    height: Dp = 42.dp
) {
    val scheme = MaterialTheme.colorScheme
    Surface(
        shape = PicaShapeCorner4,
        color = scheme.surface,
        border = BorderStroke(
            if (query.isNotEmpty()) PicaStroke.Focus else PicaStroke.Hairline,
            if (query.isNotEmpty()) scheme.primary else scheme.outlineVariant
        ),
        tonalElevation = 0.dp,
        shadowElevation = 0.dp,
        modifier = modifier
            .fillMaxWidth()
            .height(height)
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .fillMaxSize()
                .padding(horizontal = PicaSpace.md)
        ) {
            Icon(
                imageVector = Icons.Default.Search,
                contentDescription = null,
                tint = if (query.isNotEmpty()) scheme.primary else scheme.onSurfaceVariant,
                modifier = Modifier.size(18.dp)
            )
            Spacer(Modifier.width(PicaSpace.sm))
            Box(
                modifier = Modifier.weight(1f),
                contentAlignment = Alignment.CenterStart
            ) {
                if (query.isEmpty()) {
                    Text(
                        text = placeholder,
                        style = MaterialTheme.typography.bodyMedium,
                        color = scheme.outline,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
                BasicTextField(
                    value = query,
                    onValueChange = onQueryChange,
                    singleLine = true,
                    textStyle = MaterialTheme.typography.bodyMedium.copy(color = scheme.onSurface),
                    cursorBrush = SolidColor(scheme.primary),
                    modifier = Modifier.fillMaxWidth()
                )
            }
            if (query.isNotEmpty()) {
                IconButton(
                    onClick = { onQueryChange("") },
                    modifier = Modifier.size(28.dp)
                ) {
                    Icon(
                        imageVector = Icons.Default.Clear,
                        contentDescription = "清除",
                        tint = scheme.onSurfaceVariant,
                        modifier = Modifier.size(16.dp)
                    )
                }
            }
            if (!trailingText.isNullOrBlank()) {
                Spacer(Modifier.width(PicaSpace.xs))
                Box(
                    Modifier
                        .width(PicaStroke.Hairline)
                        .height(16.dp)
                        .background(scheme.outlineVariant)
                )
                Spacer(Modifier.width(PicaSpace.sm))
                Text(
                    text = trailingText,
                    style = PicaType.TabularMeta,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.primary,
                    maxLines = 1
                )
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 4. 章节头与表单分组头 (PicaSectionHeader / PicaFormSectionHeader)
// ---------------------------------------------------------------------------

@Composable
fun PicaSectionHeader(
    title: String,
    modifier: Modifier = Modifier,
    trailing: String? = null,
    accent: Color = MaterialTheme.colorScheme.onSurfaceVariant
) {
    val scheme = MaterialTheme.colorScheme
    Row(
        modifier = modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Text(
            text = title,
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            color = scheme.onSurface,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis
        )
        Spacer(Modifier.width(PicaSpace.md))
        HorizontalDivider(
            modifier = Modifier.weight(1f),
            thickness = PicaStroke.Hairline,
            color = scheme.outlineVariant
        )
        if (!trailing.isNullOrBlank()) {
            Spacer(Modifier.width(PicaSpace.md))
            Text(
                text = trailing,
                style = PicaType.TabularMeta,
                fontWeight = FontWeight.SemiBold,
                color = accent,
                maxLines = 1
            )
        }
    }
}

@Composable
fun PicaFormSectionHeader(
    title: String,
    modifier: Modifier = Modifier,
    isRequired: Boolean = false,
    trailing: String? = null
) {
    val scheme = MaterialTheme.colorScheme
    Row(
        modifier = modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Text(
            text = title,
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            color = scheme.onSurface,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis
        )
        if (isRequired) {
            Spacer(Modifier.width(PicaSpace.xs))
            Box(
                Modifier
                    .size(5.dp)
                    .clip(CircleShape)
                    .background(scheme.error)
            )
        }
        if (!trailing.isNullOrBlank()) {
            Spacer(Modifier.weight(1f))
            Text(
                text = trailing,
                style = PicaType.TabularMeta,
                color = scheme.outline,
                maxLines = 1
            )
        }
    }
}

// ---------------------------------------------------------------------------
// 5. 徽标 (PicaBadge / PicaProtectionBadge)
// ---------------------------------------------------------------------------

enum class PicaBadgeStyle { Soft, Solid, Outline }

@Composable
fun PicaBadge(
    text: String,
    modifier: Modifier = Modifier,
    color: Color = MaterialTheme.colorScheme.primary,
    style: PicaBadgeStyle = PicaBadgeStyle.Soft,
    shape: Shape = PicaShapeCorner2,
    solidContentColor: Color? = null
) {
    val textStyle = MaterialTheme.typography.labelSmall
    val onSolid = solidContentColor ?: picaOnColor(color)
    when (style) {
        PicaBadgeStyle.Soft -> Box(
            modifier
                .background(color.copy(alpha = 0.12f), shape)
                .border(PicaStroke.Hairline, color.copy(alpha = 0.28f), shape)
                .padding(horizontal = 6.dp, vertical = 2.dp),
            contentAlignment = Alignment.Center
        ) {
            Text(
                text = text,
                style = textStyle,
                fontWeight = FontWeight.Medium,
                color = color,
                maxLines = 1
            )
        }

        PicaBadgeStyle.Solid -> Box(
            modifier
                .background(color, shape)
                .padding(horizontal = 6.dp, vertical = 2.dp),
            contentAlignment = Alignment.Center
        ) {
            Text(
                text = text,
                style = textStyle,
                fontWeight = FontWeight.SemiBold,
                color = onSolid,
                maxLines = 1
            )
        }

        PicaBadgeStyle.Outline -> Box(
            modifier
                .border(PicaStroke.Hairline, color.copy(alpha = 0.7f), shape)
                .padding(horizontal = 6.dp, vertical = 2.dp),
            contentAlignment = Alignment.Center
        ) {
            Text(
                text = text,
                style = textStyle,
                fontWeight = FontWeight.Medium,
                color = color,
                maxLines = 1
            )
        }
    }
}

@Composable
fun PicaProtectionBadge(
    level: String,
    modifier: Modifier = Modifier,
    showCommon: Boolean = false
) {
    if (!showCommon && (level == "常见" || level.isBlank())) return
    PicaBadge(
        text = level,
        modifier = modifier,
        color = picaProtectionColor(level),
        style = PicaBadgeStyle.Soft
    )
}

// ---------------------------------------------------------------------------
// 6. 统计计量块 (PicaStat)
// ---------------------------------------------------------------------------

@Composable
fun PicaStat(
    value: String,
    label: String,
    modifier: Modifier = Modifier,
    accent: Color = MaterialTheme.colorScheme.onSurface,
    onClick: (() -> Unit)? = null
) {
    val scheme = MaterialTheme.colorScheme
    val clickable = if (onClick != null) {
        Modifier
            .clip(PicaShapeCorner4)
            .clickable(onClick = onClick)
    } else {
        Modifier
    }
    Column(modifier.then(clickable)) {
        Text(
            text = value,
            style = MaterialTheme.typography.titleLarge.copy(fontFeatureSettings = "tnum"),
            fontWeight = FontWeight.Bold,
            color = accent,
            maxLines = 1
        )
        Spacer(Modifier.height(PicaSpace.xxs))
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                text = label,
                style = PicaType.Meta,
                color = scheme.onSurfaceVariant,
                maxLines = 1
            )
            if (onClick != null) {
                Spacer(Modifier.width(2.dp))
                Text(
                    text = "›",
                    style = PicaType.Meta,
                    color = scheme.primary,
                    maxLines = 1
                )
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 7. 筛选胶囊 (PicaChip)
// ---------------------------------------------------------------------------

@Composable
fun PicaChip(
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    count: Int? = null,
    selected: Boolean = false,
    height: Dp = 32.dp
) {
    val scheme = MaterialTheme.colorScheme
    val containerColor = if (selected) scheme.primaryContainer else scheme.surface
    val contentColor = if (selected) scheme.onPrimaryContainer else scheme.onSurface
    val borderColor = if (selected) scheme.primary else scheme.outlineVariant
    val borderWidth = if (selected) PicaStroke.Focus else PicaStroke.Hairline

    Surface(
        onClick = onClick,
        shape = PicaShapeCorner4,
        color = containerColor,
        contentColor = contentColor,
        border = BorderStroke(borderWidth, borderColor),
        tonalElevation = 0.dp,
        shadowElevation = 0.dp,
        modifier = modifier.height(height)
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 10.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                maxLines = 1
            )
            if (count != null) {
                Spacer(Modifier.width(PicaSpace.xs))
                Text(
                    text = count.toString(),
                    style = PicaType.TabularMeta,
                    color = if (selected) {
                        scheme.onPrimaryContainer.copy(alpha = 0.85f)
                    } else {
                        scheme.outline
                    },
                    maxLines = 1
                )
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 8. 月份热度图 (PicaMonthHeat)
// ---------------------------------------------------------------------------

@Composable
fun PicaMonthHeat(
    months: List<Pair<String, Int>>,
    modifier: Modifier = Modifier,
    height: Dp = 30.dp,
    selected: String? = null,
    onSelect: ((String?) -> Unit)? = null
) {
    val scheme = MaterialTheme.colorScheme
    val values = months.map { it.second }
    val lo = values.minOrNull() ?: 0
    val hi = values.maxOrNull() ?: 0

    Row(
        modifier = modifier.height(height),
        horizontalArrangement = Arrangement.spacedBy(3.dp)
    ) {
        months.forEach { (month, records) ->
            val isSelected = onSelect != null && month == selected
            val strength = if (hi > lo) 0.12f + 0.78f * (records - lo) / (hi - lo) else 0.16f
            val heat = lerp(scheme.surfaceContainer, scheme.primary, strength)
            val container = if (isSelected) scheme.primary else heat
            val border = BorderStroke(
                if (isSelected) PicaStroke.Focus else PicaStroke.Hairline,
                if (isSelected) scheme.primary else scheme.outlineVariant
            )
            val cell: @Composable () -> Unit = {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    Text(
                        text = month.trimStart('0'),
                        style = PicaType.TabularMeta,
                        color = if (isSelected || strength > 0.48f) picaOnColor(container) else scheme.onSurface,
                        fontWeight = if (isSelected) FontWeight.Bold else FontWeight.Normal,
                        maxLines = 1
                    )
                }
            }
            val cellModifier = Modifier
                .weight(1f)
                .fillMaxHeight()
            if (onSelect == null) {
                Surface(
                    shape = PicaShapeCorner4,
                    color = container,
                    border = border,
                    tonalElevation = 0.dp,
                    shadowElevation = 0.dp,
                    modifier = cellModifier,
                    content = cell
                )
            } else {
                Surface(
                    onClick = { onSelect(if (isSelected) null else month) },
                    shape = PicaShapeCorner4,
                    color = container,
                    border = border,
                    tonalElevation = 0.dp,
                    shadowElevation = 0.dp,
                    modifier = cellModifier,
                    content = cell
                )
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 9. 列表加载骨架屏 (PicaSkeletonCard)
// ---------------------------------------------------------------------------

@Composable
fun PicaSkeletonCard(modifier: Modifier = Modifier) {
    val scheme = MaterialTheme.colorScheme
    val transition = rememberInfiniteTransition(label = "skeleton_alpha")
    val pulse by transition.animateFloat(
        initialValue = 0.45f,
        targetValue = 0.85f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 900),
            repeatMode = RepeatMode.Reverse
        ),
        label = "skeleton_pulse"
    )
    val blockColor = scheme.surfaceContainerHigh.copy(alpha = pulse)

    PicaPanel(
        modifier = modifier.fillMaxWidth(),
        contentPadding = PaddingValues(horizontal = PicaSpace.lg, vertical = PicaSpace.md)
    ) {
        Column {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Box(
                    Modifier
                        .width(120.dp)
                        .height(16.dp)
                        .clip(PicaShapeCorner2)
                        .background(blockColor)
                )
                Box(
                    Modifier
                        .width(42.dp)
                        .height(14.dp)
                        .clip(PicaShapeCorner2)
                        .background(blockColor)
                )
            }
            Spacer(Modifier.height(PicaSpace.sm))
            Box(
                Modifier
                    .width(180.dp)
                    .height(12.dp)
                    .clip(PicaShapeCorner2)
                    .background(blockColor)
            )
            Spacer(Modifier.height(PicaSpace.sm))
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Box(
                    Modifier
                        .width(150.dp)
                        .height(12.dp)
                        .clip(PicaShapeCorner2)
                        .background(blockColor)
                )
                Box(
                    Modifier
                        .width(64.dp)
                        .height(12.dp)
                        .clip(PicaShapeCorner2)
                        .background(blockColor)
                )
            }
        }
    }
}
