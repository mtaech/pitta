package cn.cyber_nest.pica.feature.record

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.widget.Toast
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.Flag
import androidx.compose.material.icons.filled.Share
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetState
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.core.content.FileProvider
import cn.cyber_nest.pica.core.database.dao.ObservationWithSpecies
import cn.cyber_nest.pica.core.database.dao.TripWithCount
import cn.cyber_nest.pica.core.export.BirdListRow
import cn.cyber_nest.pica.core.export.BirdListXlsx
import cn.cyber_nest.pica.core.export.ExportService
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.component.PicaSheetDragHandle
import cn.cyber_nest.pica.ui.theme.PicaSheetShape
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaType
import org.koin.compose.koinInject
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TripObservationsSheet(
    trip: TripWithCount,
    observations: List<ObservationWithSpecies>,
    onDismiss: () -> Unit,
    onOpenObservation: (ObservationWithSpecies) -> Unit,
    sheetState: SheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
    exportService: ExportService = koinInject()
) {
    val context = LocalContext.current
    val scheme = MaterialTheme.colorScheme
    val dateFormat = remember { SimpleDateFormat("yyyy-MM-dd HH:mm", Locale.getDefault()) }
    val voiceMemoCount = remember(observations) {
        observations.count { !it.voiceMemoPath.isNullOrBlank() }
    }
    val birdRows = remember(observations) { exportService.birdListRows(observations) }
    val birdListText = remember(birdRows) { BirdListXlsx.toText(birdRows) }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        shape = PicaSheetShape,
        containerColor = scheme.surface,
        dragHandle = { PicaSheetDragHandle() }
    ) {
        LazyColumn(
            modifier = Modifier
                .fillMaxWidth()
                .navigationBarsPadding(),
            contentPadding = PaddingValues(start = PicaSpace.lg, end = PicaSpace.lg, bottom = PicaSpace.xl),
            verticalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)
        ) {
            item {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.Top
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Icon(
                                imageVector = Icons.Default.Flag,
                                contentDescription = null,
                                tint = scheme.primary,
                                modifier = Modifier.size(16.dp)
                            )
                            Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                            Text(
                                text = trip.title,
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.SemiBold,
                                color = scheme.onSurface
                            )
                        }
                        Spacer(modifier = Modifier.height(PicaSpace.xs))
                        Text(
                            text = "${trip.locationName}  ${protocolLabel(trip.protocol)}",
                            style = PicaType.Meta,
                            color = scheme.onSurfaceVariant
                        )
                        Spacer(modifier = Modifier.height(PicaSpace.xxs))
                        Text(
                            text = dateFormat.format(Date(trip.startTime)) +
                                "  共 ${trip.speciesCount} 种 ${trip.recordCount} 条" +
                                if (voiceMemoCount > 0) "  含 $voiceMemoCount 条录音" else "",
                            style = PicaType.TabularMeta,
                            color = scheme.outline
                        )
                    }
                    IconButton(onClick = onDismiss, modifier = Modifier.size(32.dp)) {
                        Icon(
                            imageVector = Icons.Default.Close,
                            contentDescription = "关闭",
                            tint = scheme.outline,
                            modifier = Modifier.size(18.dp)
                        )
                    }
                }
            }

            item {
                Spacer(modifier = Modifier.height(PicaSpace.xs))
                HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
                Spacer(modifier = Modifier.height(PicaSpace.xs))
            }

            if (observations.isEmpty()) {
                item {
                    PicaPanel(
                        modifier = Modifier.fillMaxWidth(),
                        containerColor = scheme.surfaceContainerLow
                    ) {
                        Text(
                            text = "这次行程还没有记录，用语音速记或随手记记下的条目会自动归入当前行程。",
                            style = PicaType.Meta,
                            color = scheme.outline,
                            modifier = Modifier.padding(PicaSpace.md)
                        )
                    }
                }
            } else {
                item {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(bottom = PicaSpace.xs),
                        horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                    ) {
                        PicaButton(
                            text = "复制鸟单",
                            onClick = { copyBirdList(context, birdListText) },
                            variant = PicaButtonVariant.Outline,
                            icon = Icons.Default.ContentCopy,
                            height = 36.dp,
                            modifier = Modifier.weight(1f)
                        )
                        PicaButton(
                            text = "分享鸟单",
                            onClick = { shareBirdList(context, trip.title, birdRows) },
                            variant = PicaButtonVariant.Ink,
                            icon = Icons.Default.Share,
                            height = 36.dp,
                            modifier = Modifier.weight(1f)
                        )
                    }
                }

                items(observations, key = { it.id }) { item ->
                    ObservationItemCard(
                        item = item,
                        onClick = { onOpenObservation(item) }
                    )
                }
            }
        }
    }
}

private fun copyBirdList(context: Context, birdList: String) {
    val clipboard = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
    clipboard.setPrimaryClip(ClipData.newPlainText("Pica_BirdList", birdList))
    Toast.makeText(context, "鸟单已复制", Toast.LENGTH_SHORT).show()
}

private fun shareBirdList(context: Context, tripTitle: String, rows: List<BirdListRow>) {
    try {
        val dir = File(context.cacheDir, "bird_lists")
        if (!dir.isDirectory && !dir.mkdirs()) error("无法创建分享目录")
        val file = File(dir, BirdListXlsx.fileNameOf(tripTitle))
        file.writeBytes(BirdListXlsx.toBytes(rows))
        val uri = FileProvider.getUriForFile(context, context.packageName + ".fileprovider", file)
        val send = Intent(Intent.ACTION_SEND).apply {
            type = BirdListXlsx.MIME
            putExtra(Intent.EXTRA_STREAM, uri)
            putExtra(Intent.EXTRA_SUBJECT, tripTitle)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        context.startActivity(Intent.createChooser(send, "分享鸟单"))
    } catch (e: Exception) {
        Toast.makeText(context, "鸟单分享失败：${e.message ?: "未知错误"}", Toast.LENGTH_SHORT).show()
    }
}
