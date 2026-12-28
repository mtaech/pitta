package cn.cyber_nest.pica.ui.component

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.size
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.ui.theme.PicaGeo

// ============================================================================
// Pica v4 图形语言：极简状态指示
// ----------------------------------------------------------------------------
// 去除卡片左缘彩色线条与投影，只保留干净的状态圆点标。
// ============================================================================

/**
 * 柔和的状态圆点标（用于定位就绪/校准中/未定位指示）。
 */
@Composable
fun PicaRegistrationMark(
    modifier: Modifier = Modifier,
    color: Color = MaterialTheme.colorScheme.primary,
    size: Dp = PicaGeo.RegistrationMark
) {
    Canvas(modifier = modifier.size(size)) {
        val centerOffset = Offset(this.size.width / 2f, this.size.height / 2f)
        val outerRadius = this.size.minDimension / 2f
        drawCircle(
            color = color.copy(alpha = 0.22f),
            radius = outerRadius,
            center = centerOffset
        )
        drawCircle(
            color = color,
            radius = outerRadius * 0.54f,
            center = centerOffset
        )
    }
}
