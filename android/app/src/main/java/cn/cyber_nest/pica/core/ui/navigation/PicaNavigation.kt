package cn.cyber_nest.pica.core.ui.navigation

import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.AutoStories
import androidx.compose.material.icons.filled.DynamicFeed
import androidx.compose.material.icons.filled.EditCalendar
import androidx.compose.material.icons.filled.Leaderboard
import androidx.compose.material.icons.outlined.AutoStories
import androidx.compose.material.icons.outlined.DynamicFeed
import androidx.compose.material.icons.outlined.EditCalendar
import androidx.compose.material.icons.outlined.Leaderboard
import androidx.compose.ui.graphics.vector.ImageVector

enum class PicaDestination(
    val title: String,
    val selectedIcon: ImageVector,
    val unselectedIcon: ImageVector
) {
    RECORD("记录", Icons.Filled.EditCalendar, Icons.Outlined.EditCalendar),
    OBSERVATIONS("鸟讯", Icons.Filled.DynamicFeed, Icons.Outlined.DynamicFeed),
    SPECIES("图鉴", Icons.Filled.AutoStories, Icons.Outlined.AutoStories),
    LIFE_LIST("我的", Icons.Filled.Leaderboard, Icons.Outlined.Leaderboard)
}
