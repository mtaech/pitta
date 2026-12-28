package cn.cyber_nest.pica.feature.lifelist.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.ArrowForwardIos
import androidx.compose.material.icons.filled.CloudSync
import androidx.compose.material.icons.filled.FolderZip
import androidx.compose.material.icons.filled.Share
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.core.database.dao.BirdReportSummaryRow
import cn.cyber_nest.pica.core.database.entity.BirdReportRecordEntity
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.component.PicaEmptyState
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.component.PicaSheetDragHandle
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSheetShape
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun BirdReportReportsSheet(
    reports: List<BirdReportSummaryRow>,
    openedReportId: Long?,
    openedRecords: List<BirdReportRecordEntity>,
    onOpenReport: (Long?) -> Unit,
    onExportSingleReportCsv: (List<BirdReportRecordEntity>) -> Unit,
    onExportAllReportsZip: () -> Unit,
    onDismiss: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = scheme.surface,
        shape = PicaSheetShape,
        dragHandle = { PicaSheetDragHandle() }
    ) {
        if (openedReportId != null) {
            ReportDetailContent(
                summary = reports.firstOrNull { it.activityId == openedReportId },
                records = openedRecords,
                onExportCsv = { onExportSingleReportCsv(openedRecords) },
                onBack = { onOpenReport(null) }
            )
        } else {
            ReportsListContent(
                reports = reports,
                onOpenReport = onOpenReport,
                onExportAllZip = onExportAllReportsZip
            )
        }
    }
}

@Composable
private fun ReportsListContent(
    reports: List<BirdReportSummaryRow>,
    onOpenReport: (Long) -> Unit,
    onExportAllZip: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = PicaSpace.lg)
            .navigationBarsPadding()
            .padding(bottom = PicaSpace.lg)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    text = "观鸟报告",
                    style = MaterialTheme.typography.titleLarge,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.onSurface
                )
                Spacer(Modifier.width(PicaSpace.sm))
                Text(
                    text = "${reports.size} 份",
                    style = PicaType.TabularMeta,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.primary
                )
            }
            if (reports.isNotEmpty()) {
                PicaButton(
                    text = "全量导 eBird",
                    icon = Icons.Default.FolderZip,
                    variant = PicaButtonVariant.Outline,
                    onClick = onExportAllZip
                )
            }
        }
        Spacer(Modifier.height(PicaSpace.md))

        if (reports.isEmpty()) {
            PicaEmptyState(
                icon = Icons.Default.CloudSync,
                title = "本地还没有观鸟报告",
                body = "在观鸟总览里登录记录中心并同步一次即可查看",
                modifier = Modifier.fillMaxWidth()
            )
            return@Column
        }

        LazyColumn(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(max = 520.dp),
            contentPadding = PaddingValues(bottom = PicaSpace.sm),
            verticalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)
        ) {
            items(reports, key = { it.activityId }) { report ->
                ReportRow(report = report, onClick = { onOpenReport(report.activityId) })
            }
        }
    }
}

@Composable
private fun ReportRow(
    report: BirdReportSummaryRow,
    onClick: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    val dateStr = report.startedAt?.takeIf { it.length >= 10 }?.substring(0, 10)
    val yearText = dateStr?.substring(0, 4) ?: "—"
    val monthDayText = dateStr?.substring(5, 10) ?: "未知"
    val timeText = report.startedAt?.takeIf { it.length >= 16 }?.substring(11, 16)
    val placeText = listOfNotNull(report.pointName, report.cityName)
        .filter { it.isNotBlank() }
        .distinct()
        .joinToString(" ")
        .ifEmpty { "未标注地点" }

    PicaPanel(
        onClick = onClick,
        modifier = Modifier.fillMaxWidth(),
        containerColor = scheme.surface,
        contentPadding = PaddingValues(horizontal = PicaSpace.md, vertical = PicaSpace.sm + 2.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically
        ) {
            // 左侧档案日期块
            Box(
                modifier = Modifier
                    .width(52.dp)
                    .clip(PicaShapeCorner4)
                    .background(scheme.surfaceContainerLow)
                    .padding(vertical = PicaSpace.xs + 2.dp),
                contentAlignment = Alignment.Center
            ) {
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Text(
                        text = monthDayText,
                        style = PicaType.TabularBody,
                        fontWeight = FontWeight.Bold,
                        color = scheme.primary
                    )
                    Text(
                        text = yearText,
                        style = PicaType.TabularMeta,
                        color = scheme.outline
                    )
                }
            }

            Spacer(Modifier.width(PicaSpace.md))

            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = placeText,
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.Medium,
                    color = scheme.onSurface,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                Spacer(Modifier.height(PicaSpace.xxs))
                Text(
                    text = if (timeText != null) "始于 $timeText" else "时间未记录",
                    style = PicaType.TabularMeta,
                    color = scheme.outline,
                    maxLines = 1
                )
            }

            Spacer(Modifier.width(PicaSpace.sm))

            Column(horizontalAlignment = Alignment.End) {
                Text(
                    text = "${report.speciesCount} 种",
                    style = PicaType.TabularBody,
                    color = scheme.primary
                )
                Text(
                    text = "${report.recordCount} 条",
                    style = PicaType.TabularMeta,
                    color = scheme.outline
                )
            }
            Spacer(Modifier.width(PicaSpace.xs + 2.dp))
            Icon(
                imageVector = Icons.AutoMirrored.Filled.ArrowForwardIos,
                contentDescription = null,
                tint = scheme.outline,
                modifier = Modifier.size(12.dp)
            )
        }
    }
}

@Composable
private fun ReportDetailContent(
    summary: BirdReportSummaryRow?,
    records: List<BirdReportRecordEntity>,
    onExportCsv: () -> Unit,
    onBack: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    val totalBirds = records.sumOf { it.taxonCount.coerceAtLeast(1) }
    val distinctSpeciesCount = records.map { it.taxonName }.distinct().size
    val startTimeText = summary?.startedAt?.takeIf { it.length >= 16 }?.substring(11, 16)

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = PicaSpace.lg)
            .navigationBarsPadding()
            .padding(bottom = PicaSpace.lg)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically
        ) {
            IconButton(onClick = onBack, modifier = Modifier.size(34.dp)) {
                Icon(
                    imageVector = Icons.AutoMirrored.Filled.ArrowBack,
                    contentDescription = "返回报告列表",
                    tint = scheme.onSurface,
                    modifier = Modifier.size(20.dp)
                )
            }
            Spacer(Modifier.width(PicaSpace.xs))
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = summary?.startedAt?.take(10) ?: "观鸟报告",
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.onSurface
                )
                Text(
                    text = listOfNotNull(summary?.pointName, summary?.cityName)
                        .filter { it.isNotBlank() }
                        .distinct()
                        .joinToString(" ")
                        .ifEmpty { "未标注地点" },
                    style = PicaType.Meta,
                    color = scheme.outline,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis
                )
            }
            if (records.isNotEmpty()) {
                Spacer(Modifier.width(PicaSpace.sm))
                PicaButton(
                    text = "导 eBird",
                    icon = Icons.Default.Share,
                    variant = PicaButtonVariant.Outline,
                    onClick = onExportCsv
                )
            }
        }

        Spacer(Modifier.height(PicaSpace.sm))
        PicaPanel(
            modifier = Modifier.fillMaxWidth(),
            containerColor = scheme.surfaceContainerLow,
            contentPadding = PaddingValues(horizontal = PicaSpace.md, vertical = PicaSpace.sm)
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically
            ) {
                PicaBadge(
                    text = "$distinctSpeciesCount 种",
                    color = scheme.primary,
                    style = PicaBadgeStyle.Soft
                )
                Spacer(Modifier.width(PicaSpace.xs + 2.dp))
                PicaBadge(
                    text = "${records.size} 条",
                    color = scheme.outline,
                    style = PicaBadgeStyle.Outline
                )
                Spacer(Modifier.width(PicaSpace.xs + 2.dp))
                PicaBadge(
                    text = "$totalBirds 只",
                    color = scheme.outline,
                    style = PicaBadgeStyle.Outline
                )
                if (startTimeText != null) {
                    Spacer(Modifier.weight(1f))
                    Text(
                        text = startTimeText,
                        style = PicaType.TabularMeta,
                        color = scheme.outline
                    )
                }
            }
        }

        Spacer(Modifier.height(PicaSpace.md))
        HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
        Spacer(Modifier.height(PicaSpace.xs))

        LazyColumn(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(max = 480.dp),
            state = rememberLazyListState()
        ) {
            items(records, key = { it.id }) { record ->
                ReportRecordRow(record = record)
                HorizontalDivider(
                    thickness = PicaStroke.Hairline,
                    color = scheme.outlineVariant.copy(alpha = 0.5f)
                )
            }
        }
    }
}

@Composable
private fun ReportRecordRow(record: BirdReportRecordEntity) {
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = PicaSpace.sm),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Column(modifier = Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    text = record.taxonName,
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.Medium,
                    color = scheme.onSurface,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                if (record.outsideType > 0) {
                    Spacer(Modifier.width(PicaSpace.xs + 2.dp))
                    PicaBadge(
                        text = "外来种",
                        color = semantic.exotic,
                        style = PicaBadgeStyle.Soft
                    )
                }
            }
            record.latinName?.takeIf { it.isNotBlank() }?.let { latin ->
                Text(
                    text = latin,
                    style = PicaType.Meta,
                    fontStyle = FontStyle.Italic,
                    color = scheme.outline,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }
        Spacer(Modifier.width(PicaSpace.sm))
        Text(
            text = "${record.taxonCount} 只",
            style = PicaType.TabularMeta,
            fontWeight = FontWeight.SemiBold,
            color = scheme.primary
        )
    }
}
