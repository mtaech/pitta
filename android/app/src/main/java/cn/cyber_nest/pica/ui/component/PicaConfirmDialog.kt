package cn.cyber_nest.pica.ui.component

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke

/**
 * 不可撤销操作的统一二次确认框（4dp 微圆角 + 0.5dp 极细线，零投影）。
 */
@Composable
fun PicaConfirmDialog(
    title: String,
    message: String,
    onDismiss: () -> Unit,
    onConfirm: () -> Unit,
    confirmText: String = "确认删除",
    dismissText: String = "取消",
    destructive: Boolean = true
) {
    val scheme = MaterialTheme.colorScheme
    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(
            usePlatformDefaultWidth = false,
            dismissOnBackPress = true,
            dismissOnClickOutside = true
        )
    ) {
        Surface(
            shape = PicaShapeCorner4,
            color = scheme.surface,
            border = BorderStroke(PicaStroke.Hairline, scheme.outlineVariant),
            tonalElevation = 0.dp,
            shadowElevation = 0.dp,
            modifier = Modifier
                .fillMaxWidth(0.88f)
                .widthIn(max = 400.dp)
        ) {
            Column(modifier = Modifier.padding(PicaSpace.lg)) {
                Text(
                    text = title,
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.onSurface
                )
                Spacer(Modifier.height(PicaSpace.sm))
                Text(
                    text = message,
                    style = MaterialTheme.typography.bodyMedium,
                    color = scheme.onSurfaceVariant
                )
                Spacer(Modifier.height(PicaSpace.lg))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                ) {
                    PicaButton(
                        text = dismissText,
                        onClick = onDismiss,
                        variant = PicaButtonVariant.Outline,
                        modifier = Modifier.weight(1f)
                    )
                    PicaButton(
                        text = confirmText,
                        onClick = onConfirm,
                        variant = if (destructive) PicaButtonVariant.Red else PicaButtonVariant.Ink,
                        modifier = Modifier.weight(1f)
                    )
                }
            }
        }
    }
}
