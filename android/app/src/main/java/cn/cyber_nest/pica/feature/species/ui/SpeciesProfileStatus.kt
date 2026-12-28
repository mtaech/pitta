package cn.cyber_nest.pica.feature.species.ui

import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner2

/** 详情顶部细进度条：档案正在拉取/刷新时给一个不打断内容的加载提示。 */
@Composable
internal fun SpeciesProfileLoadingBar(modifier: Modifier = Modifier) {
    val scheme = MaterialTheme.colorScheme
    LinearProgressIndicator(
        modifier = modifier
            .fillMaxWidth()
            .height(2.dp)
            .clip(PicaShapeCorner2),
        color = scheme.primary,
        trackColor = scheme.surfaceContainerHigh
    )
}

/**
 * 档案数据不可用时的安静兜底行（仅在没有缓存内容时出现）。
 * 有缓存内容时错误不打断本地图鉴，重试入口不占版面。
 */
@Composable
internal fun SpeciesProfileErrorRow(
    onRetry: () -> Unit,
    modifier: Modifier = Modifier
) {
    val scheme = MaterialTheme.colorScheme
    Row(
        modifier = modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Text(
            text = "档案数据暂不可用",
            style = MaterialTheme.typography.bodySmall,
            color = scheme.outline,
            modifier = Modifier.weight(1f)
        )
        PicaButton(
            text = "重试",
            onClick = onRetry,
            variant = PicaButtonVariant.Quiet,
            height = 32.dp
        )
    }
}
