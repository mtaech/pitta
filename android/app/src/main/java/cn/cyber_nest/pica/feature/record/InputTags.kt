package cn.cyber_nest.pica.feature.record

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaType

/** 行为备注用空格分隔，例如「鸣唱 觅食」 */
internal const val NOTES_TAG_SEPARATOR = " "

/** 观测地点用空格分隔，例如「奥森南园 芦苇荡」 */
internal const val LOCATION_TAG_SEPARATOR = " "

/**
 * 快捷标签的拼接规则：点一下加入，再点一下移除。
 */
internal object InputTags {

    fun tokens(value: String, separator: String): List<String> =
        (if (separator == " ") value.trim().split(Regex("\\s+")) else value.split(separator))
            .map { it.trim() }
            .filter { it.isNotEmpty() }

    fun contains(value: String, tag: String, separator: String): Boolean =
        tokens(value, separator).contains(tag)

    fun toggle(value: String, tag: String, separator: String): String {
        val current = tokens(value, separator)
        return if (current.contains(tag)) {
            current.filterNot { it == tag }.joinToString(separator)
        } else {
            (current + tag).joinToString(separator)
        }
    }
}

/** 可选中的快捷标签：0.5dp 极细线、12sp 最小可读字号。 */
@Composable
internal fun RecordTagChip(
    label: String,
    selected: Boolean,
    onClick: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    Surface(
        shape = PicaShapeCorner4,
        border = BorderStroke(
            if (selected) PicaStroke.Focus else PicaStroke.Hairline,
            if (selected) scheme.primary else scheme.outlineVariant
        ),
        color = if (selected) scheme.primaryContainer else scheme.surfaceContainerLow,
        tonalElevation = 0.dp,
        shadowElevation = 0.dp,
        modifier = Modifier.clickable(onClick = onClick)
    ) {
        Text(
            text = label,
            style = PicaType.Meta,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
            color = if (selected) scheme.onPrimaryContainer else scheme.onSurfaceVariant,
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp)
        )
    }
}
