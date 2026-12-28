package cn.cyber_nest.pica.ui.theme

import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Shapes
import androidx.compose.ui.unit.dp

// ============================================================================
// Pica v4 圆角规范：极简硬朗微圆角 (4dp / 2dp)
// ============================================================================

/** 默认微圆角：4dp */
val PicaCornerRadius = 4.dp

/** 细微圆角：2dp */
val PicaCornerRadiusSmall = 2.dp

/** 卡片 / 面板 / 按钮 / 输入框统一 4dp */
val PicaShapeCorner4 = RoundedCornerShape(PicaCornerRadius)

/** 极小徽标 / 刻线 / 进度条统一 2dp */
val PicaShapeCorner2 = RoundedCornerShape(PicaCornerRadiusSmall)

/** ModalBottomSheet 顶部微圆角（覆盖 Material 默认 28dp 大圆角） */
val PicaSheetShape = RoundedCornerShape(topStart = PicaCornerRadius, topEnd = PicaCornerRadius)

val PicaShapes = Shapes(
    extraSmall = PicaShapeCorner2,
    small = PicaShapeCorner4,
    medium = PicaShapeCorner4,
    large = PicaShapeCorner4,
    extraLarge = PicaShapeCorner4
)
