package cn.cyber_nest.pica.ui.component

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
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
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner2
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType
import kotlin.math.roundToInt

// ============================================================================
// Pica v4 组件库 · 交互件
// ----------------------------------------------------------------------------
// 1) 全系 4dp / 2dp 微圆角，0.5dp 极细线；
// 2) 去投影、去左缘竖条、最小字号 12sp。
// ============================================================================

@Composable
fun picaDialogMaxHeight(fraction: Float = 0.90f): Dp =
    (LocalConfiguration.current.screenHeightDp * fraction).dp

// ---------------------------------------------------------------------------
// 1. 按钮 (PicaButton)
// ---------------------------------------------------------------------------

enum class PicaButtonVariant {
    /** 主题主操作键 */
    Ink,

    /** 警示实底操作键 */
    Red,

    /** 细边空心键 */
    Outline,

    /** 次级柔和键 */
    Quiet,

    /** 危险细边键 */
    Danger
}

@Composable
fun PicaButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    variant: PicaButtonVariant = PicaButtonVariant.Ink,
    icon: ImageVector? = null,
    enabled: Boolean = true,
    shape: Shape = PicaShapeCorner4,
    height: Dp = 40.dp
) {
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    val container = when (variant) {
        PicaButtonVariant.Ink -> scheme.primary
        PicaButtonVariant.Red -> semantic.danger
        PicaButtonVariant.Outline -> scheme.surface
        PicaButtonVariant.Quiet -> scheme.surfaceContainer
        PicaButtonVariant.Danger -> scheme.surface
    }
    val content = when (variant) {
        PicaButtonVariant.Ink -> scheme.onPrimary
        PicaButtonVariant.Red -> semantic.onDanger
        PicaButtonVariant.Outline -> scheme.onSurface
        PicaButtonVariant.Quiet -> scheme.onSurface
        PicaButtonVariant.Danger -> semantic.danger
    }
    val border = when (variant) {
        PicaButtonVariant.Outline -> BorderStroke(PicaStroke.Hairline, scheme.outlineVariant)
        PicaButtonVariant.Quiet -> BorderStroke(PicaStroke.Hairline, scheme.outlineVariant)
        PicaButtonVariant.Danger -> BorderStroke(PicaStroke.Hairline, semantic.danger.copy(alpha = 0.55f))
        else -> null
    }

    Surface(
        onClick = onClick,
        enabled = enabled,
        shape = shape,
        color = container,
        contentColor = content,
        border = border,
        tonalElevation = 0.dp,
        shadowElevation = 0.dp,
        modifier = modifier
            .height(height)
            .alpha(if (enabled) 1f else 0.45f)
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 14.dp),
            horizontalArrangement = Arrangement.Center,
            verticalAlignment = Alignment.CenterVertically
        ) {
            if (icon != null) {
                Icon(icon, contentDescription = null, modifier = Modifier.size(16.dp))
                Spacer(Modifier.width(PicaSpace.xs + 2.dp))
            }
            Text(
                text = text,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                softWrap = false,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}

// ---------------------------------------------------------------------------
// 2. 元数据行 (PicaMetaRow)
// ---------------------------------------------------------------------------

@Composable
fun PicaMetaRow(
    label: String,
    value: String,
    modifier: Modifier = Modifier,
    labelWidth: Dp = 68.dp,
    valueColor: Color = MaterialTheme.colorScheme.onSurface,
    valueWeight: FontWeight = FontWeight.Normal
) {
    Row(
        modifier = modifier.fillMaxWidth(),
        verticalAlignment = Alignment.Top
    ) {
        Text(
            text = label,
            style = PicaType.Meta,
            color = MaterialTheme.colorScheme.outline,
            maxLines = 1,
            modifier = Modifier
                .width(labelWidth)
                .padding(top = 1.dp)
        )
        Spacer(Modifier.width(PicaSpace.sm))
        Text(
            text = value,
            style = MaterialTheme.typography.bodyMedium,
            fontWeight = valueWeight,
            color = valueColor,
            maxLines = 3,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f)
        )
    }
}

// ---------------------------------------------------------------------------
// 3. 空态 (PicaEmptyState)
// ---------------------------------------------------------------------------

@Composable
fun PicaEmptyState(
    icon: ImageVector,
    title: String,
    body: String,
    modifier: Modifier = Modifier,
    actions: @Composable RowScope.() -> Unit = {}
) {
    val scheme = MaterialTheme.colorScheme
    PicaPanel(
        modifier = modifier.fillMaxWidth(),
        borderWidth = PicaStroke.Hairline,
        contentPadding = PaddingValues(PicaSpace.xxl)
    ) {
        Column(
            modifier = Modifier.fillMaxWidth(),
            horizontalAlignment = Alignment.CenterHorizontally
        ) {
            Box(
                Modifier
                    .size(48.dp)
                    .clip(PicaShapeCorner4)
                    .background(scheme.primaryContainer.copy(alpha = 0.55f)),
                contentAlignment = Alignment.Center
            ) {
                Icon(
                    imageVector = icon,
                    contentDescription = null,
                    tint = scheme.primary,
                    modifier = Modifier.size(24.dp)
                )
            }
            Spacer(Modifier.height(PicaSpace.md))
            Text(
                text = title,
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
                color = scheme.onSurface,
                textAlign = TextAlign.Center
            )
            Spacer(Modifier.height(PicaSpace.xs))
            Text(
                text = body,
                style = PicaType.Meta,
                color = scheme.onSurfaceVariant,
                textAlign = TextAlign.Center
            )
            Spacer(Modifier.height(PicaSpace.lg))
            Row(
                horizontalArrangement = Arrangement.spacedBy(PicaSpace.md),
                verticalAlignment = Alignment.CenterVertically,
                content = actions
            )
        }
    }
}

// ---------------------------------------------------------------------------
// 4. 分段标尺 (PicaMeter)
// ---------------------------------------------------------------------------

@Composable
fun PicaMeter(
    fraction: Float,
    modifier: Modifier = Modifier,
    segments: Int = 10,
    segmentWidth: Dp = 5.dp,
    gap: Dp = 3.dp,
    segmentHeight: Dp = 8.dp,
    activeColor: Color = MaterialTheme.colorScheme.primary,
    inactiveColor: Color = MaterialTheme.colorScheme.surfaceContainerHighest
) {
    val filled = (fraction.coerceIn(0f, 1f) * segments).roundToInt()
    Row(
        modifier = modifier,
        verticalAlignment = Alignment.CenterVertically
    ) {
        repeat(segments) { index ->
            if (index > 0) Spacer(Modifier.width(gap))
            Box(
                Modifier
                    .width(segmentWidth)
                    .height(segmentHeight)
                    .clip(PicaShapeCorner2)
                    .background(if (index < filled) activeColor else inactiveColor)
            )
        }
    }
}

// ---------------------------------------------------------------------------
// 5. 紧凑筛选入口按钮 (PicaFilterField)
// ---------------------------------------------------------------------------

@Composable
fun PicaFilterField(
    label: String,
    value: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    active: Boolean = false,
    height: Dp = 34.dp
) {
    val scheme = MaterialTheme.colorScheme
    val displayText = if (active && value.isNotBlank()) value else label
    Surface(
        onClick = onClick,
        shape = PicaShapeCorner4,
        color = if (active) scheme.primaryContainer else scheme.surface,
        border = BorderStroke(
            if (active) PicaStroke.Focus else PicaStroke.Hairline,
            if (active) scheme.primary else scheme.outlineVariant
        ),
        tonalElevation = 0.dp,
        shadowElevation = 0.dp,
        modifier = modifier.height(height)
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 10.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text(
                text = displayText,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = if (active) FontWeight.SemiBold else FontWeight.Normal,
                color = if (active) scheme.onPrimaryContainer else scheme.onSurface,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
            Spacer(Modifier.width(2.dp))
            Icon(
                imageVector = Icons.Default.ArrowDropDown,
                contentDescription = null,
                tint = if (active) scheme.primary else scheme.onSurfaceVariant,
                modifier = Modifier.size(16.dp)
            )
        }
    }
}

// ---------------------------------------------------------------------------
// 6. 分段选择器 (PicaSegmentedTabs)
// ---------------------------------------------------------------------------

@Composable
fun PicaSegmentedTabs(
    items: List<String>,
    selectedIndex: Int,
    onSelect: (Int) -> Unit,
    modifier: Modifier = Modifier,
    height: Dp = 38.dp
) {
    val scheme = MaterialTheme.colorScheme
    Surface(
        shape = PicaShapeCorner4,
        color = scheme.surfaceContainer,
        border = BorderStroke(PicaStroke.Hairline, scheme.outlineVariant),
        tonalElevation = 0.dp,
        shadowElevation = 0.dp,
        modifier = modifier
            .fillMaxWidth()
            .height(height)
    ) {
        Row(
            modifier = Modifier
                .fillMaxSize()
                .padding(3.dp),
            horizontalArrangement = Arrangement.spacedBy(3.dp)
        ) {
            items.forEachIndexed { index, label ->
                val selected = index == selectedIndex
                Surface(
                    onClick = { onSelect(index) },
                    shape = PicaShapeCorner4,
                    color = if (selected) scheme.surface else Color.Transparent,
                    border = if (selected) {
                        BorderStroke(PicaStroke.Hairline, scheme.outlineVariant)
                    } else {
                        null
                    },
                    tonalElevation = 0.dp,
                    shadowElevation = 0.dp,
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxHeight()
                ) {
                    Box(
                        modifier = Modifier.fillMaxSize(),
                        contentAlignment = Alignment.Center
                    ) {
                        Text(
                            text = label,
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                            color = if (selected) scheme.primary else scheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 7. 浮动操作按键 (PicaExtendedFab / PicaFab)
// ---------------------------------------------------------------------------

@Composable
fun PicaExtendedFab(
    text: String,
    icon: ImageVector,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    containerColor: Color = MaterialTheme.colorScheme.primary,
    contentColor: Color = MaterialTheme.colorScheme.onPrimary
) {
    Surface(
        onClick = onClick,
        shape = PicaShapeCorner4,
        color = containerColor,
        contentColor = contentColor,
        tonalElevation = 0.dp,
        shadowElevation = 1.dp,
        modifier = modifier.height(46.dp)
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 16.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Icon(icon, contentDescription = null, modifier = Modifier.size(18.dp))
            Spacer(Modifier.width(PicaSpace.sm))
            Text(
                text = text,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold
            )
        }
    }
}

@Composable
fun PicaFab(
    icon: ImageVector,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    contentDescription: String? = null,
    containerColor: Color = MaterialTheme.colorScheme.surface,
    contentColor: Color = MaterialTheme.colorScheme.onSurface
) {
    Surface(
        onClick = onClick,
        shape = PicaShapeCorner4,
        color = containerColor,
        contentColor = contentColor,
        border = BorderStroke(PicaStroke.Hairline, MaterialTheme.colorScheme.outlineVariant),
        tonalElevation = 0.dp,
        shadowElevation = 1.dp,
        modifier = modifier.size(46.dp)
    ) {
        Box(contentAlignment = Alignment.Center) {
            Icon(icon, contentDescription = contentDescription, modifier = Modifier.size(20.dp))
        }
    }
}

// ---------------------------------------------------------------------------
// 8. 底部弹层拖拽手柄 (PicaSheetDragHandle)
// ---------------------------------------------------------------------------

@Composable
fun PicaSheetDragHandle(
    label: String? = null,
    modifier: Modifier = Modifier
) {
    Column(
        modifier = modifier.fillMaxWidth(),
        horizontalAlignment = Alignment.CenterHorizontally
    ) {
        Spacer(Modifier.height(10.dp))
        Box(
            Modifier
                .width(32.dp)
                .height(3.dp)
                .clip(PicaShapeCorner2)
                .background(MaterialTheme.colorScheme.outlineVariant)
        )
        Spacer(Modifier.height(8.dp))
        if (!label.isNullOrBlank()) {
            Surface(
                shape = PicaShapeCorner4,
                color = MaterialTheme.colorScheme.surfaceContainer,
                border = BorderStroke(PicaStroke.Hairline, MaterialTheme.colorScheme.outlineVariant)
            ) {
                Box(Modifier.padding(horizontal = PicaSpace.md, vertical = 3.dp)) {
                    Text(
                        text = label,
                        style = PicaType.Meta,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1
                    )
                }
            }
            Spacer(Modifier.height(PicaSpace.xs))
        }
    }
}
