package cn.cyber_nest.pica.ui.theme

import androidx.compose.ui.unit.dp

// ============================================================================
// Pica v4 尺度令牌 (Spacing & Stroke Tokens)
// ============================================================================

/** 极细边框规范：全端统一 0.5dp 发丝线，聚焦/选中态最多 1dp */
object PicaStroke {
    /** 默认极细线（卡片、控件、分割线） */
    val Hairline = 0.5.dp

    /** 聚焦/选中强化线 */
    val Focus = 1.dp

    /** 结构线（与 Focus 同阶，不超过 1dp） */
    val Structural = 0.5.dp
}

/** 间距尺：4dp 网格体系 */
object PicaSpace {
    val xxs = 2.dp
    val xs = 4.dp
    val sm = 8.dp
    val md = 12.dp
    val lg = 16.dp
    val xl = 20.dp
    val xxl = 24.dp
    val xxxl = 32.dp

    /** 页面左右安全边距 */
    val Screen = 16.dp

    /** 列表底部留白：让出悬浮按钮与导航栏 */
    val ListTail = 88.dp
}

/** 图形几何尺 */
object PicaGeo {
    /** 状态圆点直径 */
    val RegistrationMark = 10.dp

    /** 最小可点触控区 */
    val MinTouch = 48.dp
}
