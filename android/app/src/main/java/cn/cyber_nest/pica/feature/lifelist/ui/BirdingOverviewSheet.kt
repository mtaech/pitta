package cn.cyber_nest.pica.feature.lifelist.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Logout
import androidx.compose.material.icons.filled.BarChart
import androidx.compose.material.icons.filled.CloudOff
import androidx.compose.material.icons.filled.Description
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Shield
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.core.birdreport.BirdReportAuthState
import cn.cyber_nest.pica.feature.lifelist.LifeSpeciesFiltering
import cn.cyber_nest.pica.feature.lifelist.MergedLifeListEntry
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.component.PicaConfirmDialog
import cn.cyber_nest.pica.ui.component.PicaMetaRow
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.component.PicaRegistrationMark
import cn.cyber_nest.pica.ui.component.PicaSectionHeader
import cn.cyber_nest.pica.ui.component.PicaSheetDragHandle
import cn.cyber_nest.pica.ui.component.PicaStat
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner2
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSheetShape
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

data class MergedLifeSummary(
    val speciesCount: Int,
    val sightingCount: Int,
    val protectedCount: Int,
    val firstSeenDate: String?,
    val familyCount: Int = 0,
    val orderCount: Int = 0,
    val firstClassCount: Int = 0,
    val secondClassCount: Int = 0,
    val threeHasCount: Int = 0,
    val thisYearNewCount: Int = 0,
    val catalogTotalCount: Int = 0
) {
    val coverageFraction: Float
        get() = if (catalogTotalCount > 0) {
            (speciesCount.toFloat() / catalogTotalCount).coerceIn(0f, 1f)
        } else {
            0f
        }

    val coveragePercent: Float
        get() = coverageFraction * 100f
}

fun mergedLifeSummaryOf(
    entries: List<MergedLifeListEntry>,
    catalogTotalCount: Int = 0,
    currentYear: String = java.time.Year.now().value.toString()
): MergedLifeSummary {
    var firstClass = 0
    var secondClass = 0
    var threeHas = 0
    val families = HashSet<String>()
    val orders = HashSet<String>()
    var thisYearNew = 0
    var earliest: String? = null

    for (entry in entries) {
        when (LifeSpeciesFiltering.normalizeProtection(entry.protectionLevel)) {
            "国家一级" -> firstClass++
            "国家二级" -> secondClass++
            "三有" -> threeHas++
        }
        entry.familyName?.trim()?.takeIf { it.isNotEmpty() }?.let { families.add(it) }
        entry.orderName?.trim()?.takeIf { it.isNotEmpty() }?.let { orders.add(it) }
        val firstTime = entry.firstSeenTime
        if (!firstTime.isNullOrBlank()) {
            if (firstTime.startsWith(currentYear)) thisYearNew++
            if (firstTime.length >= 10) {
                val datePart = firstTime.take(10)
                if (earliest == null || datePart < earliest) earliest = datePart
            }
        }
    }

    return MergedLifeSummary(
        speciesCount = entries.size,
        sightingCount = entries.sumOf { it.sightingCount },
        protectedCount = firstClass + secondClass + threeHas,
        firstSeenDate = earliest,
        familyCount = families.size,
        orderCount = orders.size,
        firstClassCount = firstClass,
        secondClassCount = secondClass,
        threeHasCount = threeHas,
        thisYearNewCount = thisYearNew,
        catalogTotalCount = catalogTotalCount
    )
}

@Composable
fun BirdingOverviewCard(
    summary: MergedLifeSummary,
    authState: BirdReportAuthState,
    speciesThisYear: Int,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    isSyncing: Boolean = false,
    hasThisYearData: Boolean = authState.isLoggedIn || speciesThisYear > 0
) {
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    val statusColor = when {
        isSyncing -> semantic.warning
        authState.isLoggedIn -> semantic.positive
        else -> semantic.neutral
    }
    val statusLabel = when {
        isSyncing -> "正在同步记录中心"
        authState.isLoggedIn -> {
            val name = authState.username?.takeIf { it.isNotBlank() }
                ?: authState.account?.takeIf { it.isNotBlank() }
            if (name != null) "$name  已绑定记录中心" else "记录中心已绑定"
        }
        else -> "未绑定记录中心"
    }

    PicaPanel(
        onClick = onClick,
        modifier = modifier.fillMaxWidth()
    ) {
        Column(modifier = Modifier.fillMaxWidth()) {
            // 1. 顶部档案状态窄带
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(scheme.surfaceContainerLow)
                    .padding(horizontal = PicaSpace.lg, vertical = 9.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                PicaRegistrationMark(color = statusColor, size = 8.dp)
                Spacer(Modifier.width(PicaSpace.sm))
                Text(
                    text = statusLabel,
                    style = PicaType.Meta,
                    color = scheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f)
                )
                Spacer(Modifier.width(PicaSpace.sm))
                Text(
                    text = "总览 ›",
                    style = MaterialTheme.typography.labelMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.primary
                )
            }

            HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)

            // 2. 核心生涯指标 + 名录覆盖进度
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = PicaSpace.lg, vertical = PicaSpace.md)
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.Bottom
                ) {
                    Row(verticalAlignment = Alignment.Bottom) {
                        Text(
                            text = "${summary.speciesCount}",
                            style = PicaType.Metric,
                            color = scheme.primary
                        )
                        Spacer(Modifier.width(PicaSpace.xs))
                        Text(
                            text = "种",
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.SemiBold,
                            color = scheme.primary,
                            modifier = Modifier.padding(bottom = 4.dp)
                        )
                    }
                    Spacer(Modifier.weight(1f))
                    Column(horizontalAlignment = Alignment.End) {
                        if (summary.thisYearNewCount > 0) {
                            PicaBadge(
                                text = "今年加新 +${summary.thisYearNewCount}",
                                color = scheme.primary,
                                style = PicaBadgeStyle.Soft
                            )
                            Spacer(Modifier.height(PicaSpace.xxs + 1.dp))
                        }
                        Text(
                            text = "累计 ${summary.sightingCount} 次记录",
                            style = PicaType.TabularMeta,
                            color = scheme.onSurfaceVariant
                        )
                    }
                }

                if (summary.catalogTotalCount > 0) {
                    Spacer(Modifier.height(PicaSpace.sm + 2.dp))
                    CoverageProgressBar(summary = summary)
                }
            }

            HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)

            // 3. 底部四格紧凑指标带
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = PicaSpace.sm, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                CompactCareerMetric(
                    value = "${summary.protectedCount}",
                    label = "重点保护",
                    accent = if (summary.protectedCount > 0) semantic.warning else scheme.onSurface,
                    modifier = Modifier.weight(1f)
                )
                MetricVerticalDivider()
                CompactCareerMetric(
                    value = if (summary.familyCount > 0) "${summary.familyCount}" else "—",
                    label = "涉足科数",
                    modifier = Modifier.weight(1f)
                )
                MetricVerticalDivider()
                CompactCareerMetric(
                    value = if (hasThisYearData) "$speciesThisYear" else "—",
                    label = "今年已见",
                    modifier = Modifier.weight(1f)
                )
                MetricVerticalDivider()
                CompactCareerMetric(
                    value = summary.firstSeenDate?.take(4) ?: "—",
                    label = "始于年份",
                    modifier = Modifier.weight(1f)
                )
            }
        }
    }
}

@Composable
private fun CoverageProgressBar(
    summary: MergedLifeSummary,
    modifier: Modifier = Modifier
) {
    val scheme = MaterialTheme.colorScheme
    val barFraction = if (summary.speciesCount > 0) {
        summary.coverageFraction.coerceAtLeast(0.015f)
    } else {
        0f
    }
    Column(modifier = modifier.fillMaxWidth()) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(4.dp)
                .clip(PicaShapeCorner2)
                .background(scheme.surfaceContainer)
        ) {
            if (barFraction > 0f) {
                Box(
                    modifier = Modifier
                        .fillMaxWidth(barFraction)
                        .fillMaxHeight()
                        .clip(PicaShapeCorner2)
                        .background(scheme.primary)
                )
            }
        }
        Spacer(Modifier.height(PicaSpace.xs))
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text(
                text = "中国名录覆盖  ${summary.speciesCount} / ${summary.catalogTotalCount}",
                style = PicaType.TabularMeta,
                color = scheme.outline
            )
            Text(
                text = String.format(Locale.US, "%.1f%%", summary.coveragePercent),
                style = PicaType.TabularMeta,
                fontWeight = FontWeight.SemiBold,
                color = scheme.primary
            )
        }
    }
}

@Composable
private fun CompactCareerMetric(
    value: String,
    label: String,
    modifier: Modifier = Modifier,
    accent: Color = MaterialTheme.colorScheme.onSurface
) {
    val scheme = MaterialTheme.colorScheme
    Column(
        modifier = modifier,
        horizontalAlignment = Alignment.CenterHorizontally
    ) {
        Text(
            text = value,
            style = MaterialTheme.typography.titleMedium.copy(fontFeatureSettings = "tnum"),
            fontWeight = FontWeight.Bold,
            color = accent,
            maxLines = 1
        )
        Spacer(Modifier.height(PicaSpace.xxs))
        Text(
            text = label,
            style = PicaType.Meta,
            color = scheme.onSurfaceVariant,
            maxLines = 1
        )
    }
}

@Composable
private fun MetricVerticalDivider() {
    Box(
        modifier = Modifier
            .width(PicaStroke.Hairline)
            .height(22.dp)
            .background(MaterialTheme.colorScheme.outlineVariant)
    )
}

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
fun BirdingOverviewSheet(
    summary: MergedLifeSummary,
    authState: BirdReportAuthState,
    localRecordCount: Int,
    speciesThisYear: Int,
    isSyncing: Boolean,
    onDismiss: () -> Unit,
    onOpenReports: () -> Unit,
    onOpenSpeciesStats: () -> Unit,
    onOpenLifeSpecies: () -> Unit,
    onOpenLogin: () -> Unit,
    onSync: () -> Unit,
    onLogout: () -> Unit,
    onExportCsv: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    var showLogoutConfirm by remember { mutableStateOf(false) }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = scheme.surface,
        shape = PicaSheetShape,
        dragHandle = { PicaSheetDragHandle() }
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = PicaSpace.lg)
                .navigationBarsPadding()
                .padding(bottom = PicaSpace.xl)
        ) {
            Text(
                text = "观鸟总览",
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.SemiBold,
                color = scheme.onSurface
            )
            Spacer(Modifier.height(PicaSpace.md))

            PicaSectionHeader(title = "生涯成就", trailing = "本地与记录中心合并")
            Spacer(Modifier.height(PicaSpace.sm))

            PicaPanel(
                modifier = Modifier.fillMaxWidth(),
                containerColor = scheme.surfaceContainerLow,
                contentPadding = PaddingValues(PicaSpace.md)
            ) {
                Column(modifier = Modifier.fillMaxWidth()) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.Bottom
                    ) {
                        Column {
                            Text(
                                text = "生涯累计",
                                style = PicaType.Meta,
                                color = scheme.onSurfaceVariant
                            )
                            Row(verticalAlignment = Alignment.Bottom) {
                                Text(
                                    text = "${summary.speciesCount}",
                                    style = PicaType.Metric,
                                    color = scheme.primary
                                )
                                Spacer(Modifier.width(PicaSpace.xs))
                                Text(
                                    text = "种",
                                    style = MaterialTheme.typography.titleSmall,
                                    fontWeight = FontWeight.SemiBold,
                                    color = scheme.primary,
                                    modifier = Modifier.padding(bottom = 4.dp)
                                )
                            }
                        }
                        if (summary.thisYearNewCount > 0) {
                            PicaBadge(
                                text = "今年加新 +${summary.thisYearNewCount}",
                                color = scheme.primary,
                                style = PicaBadgeStyle.Soft
                            )
                        }
                    }

                    if (summary.catalogTotalCount > 0) {
                        Spacer(Modifier.height(PicaSpace.sm))
                        CoverageProgressBar(summary = summary)
                    }

                    Spacer(Modifier.height(PicaSpace.md))
                    HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
                    Spacer(Modifier.height(PicaSpace.md))

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(PicaSpace.md)
                    ) {
                        PicaStat(value = "${summary.sightingCount}", label = "目击总次", modifier = Modifier.weight(1f))
                        PicaStat(
                            value = if (summary.familyCount > 0) "${summary.familyCount}" else "—",
                            label = "涉足科数",
                            modifier = Modifier.weight(1f)
                        )
                        PicaStat(
                            value = if (authState.isLoggedIn || speciesThisYear > 0) "$speciesThisYear" else "—",
                            label = "今年已见",
                            modifier = Modifier.weight(1f)
                        )
                        PicaStat(
                            value = summary.firstSeenDate?.take(4) ?: "—",
                            label = "始于年份",
                            modifier = Modifier.weight(1f)
                        )
                    }

                    if (summary.protectedCount > 0) {
                        Spacer(Modifier.height(PicaSpace.md))
                        HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
                        Spacer(Modifier.height(PicaSpace.sm))
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp),
                            verticalArrangement = Arrangement.spacedBy(PicaSpace.xs)
                        ) {
                            if (summary.firstClassCount > 0) {
                                PicaBadge(
                                    text = "国家一级 ${summary.firstClassCount}",
                                    color = semantic.danger,
                                    style = PicaBadgeStyle.Soft
                                )
                            }
                            if (summary.secondClassCount > 0) {
                                PicaBadge(
                                    text = "国家二级 ${summary.secondClassCount}",
                                    color = semantic.warning,
                                    style = PicaBadgeStyle.Soft
                                )
                            }
                            if (summary.threeHasCount > 0) {
                                PicaBadge(
                                    text = "三有 ${summary.threeHasCount}",
                                    color = semantic.positive,
                                    style = PicaBadgeStyle.Soft
                                )
                            }
                        }
                    }
                }
            }

            Spacer(Modifier.height(PicaSpace.md))
            PicaButton(
                text = "导出本地观测 CSV",
                onClick = onExportCsv,
                variant = PicaButtonVariant.Outline,
                icon = Icons.Default.Download,
                height = 38.dp,
                modifier = Modifier.fillMaxWidth()
            )

            Spacer(Modifier.height(PicaSpace.lg))

            PicaSectionHeader(
                title = "中国观鸟记录中心",
                trailing = if (authState.isLoggedIn) "已绑定" else "未绑定",
                accent = if (authState.isLoggedIn) semantic.positive else scheme.outline
            )
            Spacer(Modifier.height(PicaSpace.sm))

            if (!authState.isLoggedIn) {
                PicaPanel(
                    modifier = Modifier.fillMaxWidth(),
                    containerColor = scheme.surfaceContainerLow,
                    contentPadding = PaddingValues(PicaSpace.md)
                ) {
                    Column {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Icon(
                                imageVector = Icons.Default.CloudOff,
                                contentDescription = null,
                                tint = scheme.onSurfaceVariant,
                                modifier = Modifier.size(16.dp)
                            )
                            Spacer(Modifier.width(PicaSpace.sm))
                            Text(
                                text = "登录后可同步个人总鸟种与观鸟报告",
                                style = MaterialTheme.typography.bodyMedium,
                                color = scheme.onSurfaceVariant
                            )
                        }
                        Spacer(Modifier.height(PicaSpace.xs + 2.dp))
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Icon(
                                imageVector = Icons.Default.Shield,
                                contentDescription = null,
                                modifier = Modifier.size(14.dp),
                                tint = semantic.positive
                            )
                            Spacer(Modifier.width(PicaSpace.xs + 2.dp))
                            Text(
                                text = "数据仅存本地  绝不上传分享",
                                style = PicaType.Meta,
                                color = semantic.positive
                            )
                        }
                        Spacer(Modifier.height(PicaSpace.md))
                        PicaButton(
                            text = "登录记录中心并同步",
                            onClick = onOpenLogin,
                            variant = PicaButtonVariant.Ink,
                            modifier = Modifier.fillMaxWidth()
                        )
                    }
                }
            } else {
                PicaPanel(
                    modifier = Modifier.fillMaxWidth(),
                    containerColor = scheme.surfaceContainerLow,
                    contentPadding = PaddingValues(PicaSpace.md)
                ) {
                    Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.xs)) {
                        PicaMetaRow(
                            label = "账号",
                            value = authState.account.orEmpty() +
                                (authState.username?.takeIf { it.isNotBlank() }?.let { " ($it)" } ?: "")
                        )
                        PicaMetaRow(
                            label = "最近同步",
                            value = syncTimeText(authState.lastSyncTime) +
                                if (localRecordCount > 0) "  本地 $localRecordCount 条" else ""
                        )
                        PicaMetaRow(
                            label = "官方口径",
                            value = "总鸟种 ${authState.totalSpeciesCount}  报告 ${authState.totalReportCount} 份  今年 $speciesThisYear 种"
                        )
                    }
                }

                Spacer(Modifier.height(PicaSpace.md))
                Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)) {
                    OverviewEntryRow(
                        icon = Icons.Default.Description,
                        title = "观鸟报告",
                        subtitle = "按清单查看鸟种明细",
                        trailing = "${authState.totalReportCount} 份",
                        onClick = onOpenReports
                    )
                    OverviewEntryRow(
                        icon = Icons.Default.BarChart,
                        title = "鸟种数据",
                        subtitle = "按区县与年月统计",
                        trailing = "$localRecordCount 条",
                        onClick = onOpenSpeciesStats
                    )
                    OverviewEntryRow(
                        icon = Icons.Default.Search,
                        title = "生涯鸟种清单",
                        subtitle = "按年份与保护级别筛选",
                        trailing = "${summary.speciesCount} 种",
                        onClick = onOpenLifeSpecies
                    )
                }

                Spacer(Modifier.height(PicaSpace.md))
                Row(horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)) {
                    PicaButton(
                        text = if (isSyncing) "同步中" else "重新同步",
                        onClick = onSync,
                        enabled = !isSyncing,
                        variant = PicaButtonVariant.Quiet,
                        modifier = Modifier.weight(1f)
                    )
                    PicaButton(
                        text = "退出登录",
                        onClick = { showLogoutConfirm = true },
                        enabled = !isSyncing,
                        variant = PicaButtonVariant.Outline,
                        icon = Icons.AutoMirrored.Filled.Logout,
                        modifier = Modifier.weight(1f)
                    )
                }
            }
        }
    }

    if (showLogoutConfirm) {
        PicaConfirmDialog(
            title = "退出观鸟记录中心",
            message = "退出登录后，本地已同步的记录中心名录将被清除，鸟讯将暂停「加新」比对，直到再次登录。",
            confirmText = "确认退出",
            dismissText = "取消",
            onConfirm = {
                showLogoutConfirm = false
                onLogout()
            },
            onDismiss = { showLogoutConfirm = false }
        )
    }
}

@Composable
private fun OverviewEntryRow(
    icon: ImageVector,
    title: String,
    subtitle: String,
    trailing: String,
    onClick: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    PicaPanel(
        onClick = onClick,
        modifier = Modifier.fillMaxWidth(),
        containerColor = scheme.surfaceContainerLow
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = PicaSpace.md, vertical = PicaSpace.sm + 2.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Box(
                modifier = Modifier
                    .size(30.dp)
                    .clip(PicaShapeCorner2)
                    .background(scheme.primaryContainer.copy(alpha = 0.55f)),
                contentAlignment = Alignment.Center
            ) {
                Icon(
                    imageVector = icon,
                    contentDescription = null,
                    tint = scheme.primary,
                    modifier = Modifier.size(16.dp)
                )
            }
            Spacer(Modifier.width(PicaSpace.md))
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = title,
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.onSurface
                )
                Spacer(Modifier.height(PicaSpace.xxs))
                Text(
                    text = subtitle,
                    style = PicaType.Meta,
                    color = scheme.outline,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
            Spacer(Modifier.width(PicaSpace.sm))
            Text(
                text = trailing,
                style = PicaType.TabularMeta,
                fontWeight = FontWeight.SemiBold,
                color = scheme.primary
            )
            Spacer(Modifier.width(PicaSpace.xs))
            Text(
                text = "›",
                style = MaterialTheme.typography.titleMedium,
                color = scheme.outline
            )
        }
    }
}

private fun syncTimeText(lastSyncTime: Long): String =
    if (lastSyncTime > 0) {
        SimpleDateFormat("MM-dd HH:mm", Locale.US).format(Date(lastSyncTime))
    } else {
        "未同步"
    }
