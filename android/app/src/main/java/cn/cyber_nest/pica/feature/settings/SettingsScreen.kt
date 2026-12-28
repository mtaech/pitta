package cn.cyber_nest.pica.feature.settings

import android.os.Build
import android.widget.Toast
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.filled.FileUpload
import androidx.compose.material.icons.filled.Mic
import androidx.compose.material.icons.filled.SaveAlt
import androidx.compose.material.icons.filled.Sync
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.UriHandler
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import cn.cyber_nest.pica.BuildConfig
import cn.cyber_nest.pica.core.database.PicaDatabase
import cn.cyber_nest.pica.core.export.PicaBackupService
import cn.cyber_nest.pica.core.plume.NestPersonalSyncManager
import cn.cyber_nest.pica.core.shortcut.DesktopShortcutHelper
import cn.cyber_nest.pica.core.voice.AsrModel
import cn.cyber_nest.pica.core.voice.AsrModelManager
import cn.cyber_nest.pica.core.voice.AsrModelState
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.component.PicaConfirmDialog
import cn.cyber_nest.pica.ui.component.PicaMetaRow
import cn.cyber_nest.pica.ui.component.PicaMeter
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.component.PicaSectionHeader
import cn.cyber_nest.pica.ui.component.PicaSegmentedTabs
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner2
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaThemeAccent
import cn.cyber_nest.pica.ui.theme.PicaThemeMode
import cn.cyber_nest.pica.ui.theme.PicaType
import cn.cyber_nest.pica.ui.theme.ThemePreferences
import cn.cyber_nest.pica.ui.theme.accentSwatchColor
import cn.cyber_nest.pica.ui.theme.isPicaDarkTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.koin.compose.koinInject
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter

@Composable
fun SettingsScreen(
    onBack: () -> Unit,
    themePreferences: ThemePreferences = koinInject(),
    backupService: PicaBackupService = koinInject()
) {
    val context = LocalContext.current
    val uriHandler = LocalUriHandler.current
    val scope = rememberCoroutineScope()
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    val modelState by AsrModelManager.state.collectAsStateWithLifecycle()
    val themeConfig by themePreferences.config.collectAsStateWithLifecycle()
    val darkTheme = isPicaDarkTheme(themeConfig)

    var confirmDelete by remember { mutableStateOf(false) }
    var confirmMetered by remember { mutableStateOf(false) }
    var backupBusy by remember { mutableStateOf(false) }
    var backupStatus by remember { mutableStateOf<String?>(null) }

    val exportBackupLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.CreateDocument("application/json")
    ) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            backupBusy = true
            backupStatus = null
            val result = runCatching {
                val exported = backupService.exportBackup()
                withContext(Dispatchers.IO) {
                    context.contentResolver.openOutputStream(uri)?.use { out ->
                        out.write(exported.json.toByteArray(Charsets.UTF_8))
                    } ?: error("无法写入所选文件")
                }
                exported
            }
            backupBusy = false
            result.fold(
                onSuccess = { exported ->
                    val msg = "已导出 ${exported.tripCount} 次行程  ${exported.observationCount} 条观测"
                    backupStatus = msg
                    Toast.makeText(context, msg, Toast.LENGTH_SHORT).show()
                },
                onFailure = { err ->
                    val msg = "导出失败：${err.localizedMessage ?: "未知错误"}"
                    backupStatus = msg
                    Toast.makeText(context, msg, Toast.LENGTH_SHORT).show()
                }
            )
        }
    }

    val restoreBackupLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenDocument()
    ) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            backupBusy = true
            backupStatus = null
            val result = runCatching {
                val json = withContext(Dispatchers.IO) {
                    context.contentResolver.openInputStream(uri)?.bufferedReader(Charsets.UTF_8)
                        ?.use { it.readText() }
                        ?: error("无法读取所选文件")
                }
                backupService.restoreBackupJson(json).getOrThrow()
            }
            backupBusy = false
            result.fold(
                onSuccess = { restored ->
                    val msg = buildString {
                        append("已恢复 ${restored.insertedTrips} 次行程  ${restored.insertedObservations} 条观测")
                        val skipped = restored.skippedTrips + restored.skippedObservations
                        if (skipped > 0) append("（跳过重复 $skipped 条）")
                    }
                    backupStatus = msg
                    Toast.makeText(context, msg, Toast.LENGTH_SHORT).show()
                },
                onFailure = { err ->
                    val msg = "恢复失败：${err.localizedMessage ?: "文件格式无效"}"
                    backupStatus = msg
                    Toast.makeText(context, msg, Toast.LENGTH_SHORT).show()
                }
            )
        }
    }
    val hasPartialDownload = remember(modelState is AsrModelState.Downloading) {
        AsrModelManager.hasPartialDownload(context)
    }

    LaunchedEffect(Unit) { AsrModelManager.refresh(context) }
    BackHandler { onBack() }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(scheme.background)
            .statusBarsPadding()
            .navigationBarsPadding()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = PicaSpace.Screen)
    ) {
        Spacer(Modifier.height(PicaSpace.sm))

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(vertical = PicaSpace.xs),
            verticalAlignment = Alignment.CenterVertically
        ) {
            IconButton(
                onClick = onBack,
                modifier = Modifier.size(38.dp)
            ) {
                Icon(
                    imageVector = Icons.AutoMirrored.Filled.ArrowBack,
                    contentDescription = "返回",
                    tint = scheme.onSurface
                )
            }
            Spacer(Modifier.width(PicaSpace.xs))
            Text(
                text = "设置",
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.SemiBold,
                color = scheme.onSurface
            )
        }

        Spacer(Modifier.height(PicaSpace.md))

        // 01 外观与主题
        PicaSectionHeader(title = "外观与主题")
        Spacer(Modifier.height(PicaSpace.sm))

        PicaPanel(
            modifier = Modifier.fillMaxWidth(),
            contentPadding = PaddingValues(PicaSpace.md)
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.md)) {
                Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)) {
                    Text(
                        text = "颜色模式",
                        style = PicaType.Meta,
                        color = scheme.onSurfaceVariant
                    )
                    PicaSegmentedTabs(
                        items = PicaThemeMode.entries.map { it.label },
                        selectedIndex = PicaThemeMode.entries.indexOf(themeConfig.mode),
                        onSelect = { idx ->
                            themePreferences.setMode(PicaThemeMode.entries[idx])
                        }
                    )
                }

                Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)) {
                    Text(
                        text = "主题强调色",
                        style = PicaType.Meta,
                        color = scheme.onSurfaceVariant
                    )
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                    ) {
                        PicaThemeAccent.entries.forEach { accent ->
                            val selected = themeConfig.accent == accent
                            val swatch = accentSwatchColor(accent, darkTheme)
                            Surface(
                                onClick = { themePreferences.setAccent(accent) },
                                shape = PicaShapeCorner4,
                                color = if (selected) scheme.primaryContainer else scheme.surfaceContainerLow,
                                border = BorderStroke(
                                    if (selected) PicaStroke.Focus else PicaStroke.Hairline,
                                    if (selected) scheme.primary else scheme.outlineVariant
                                ),
                                tonalElevation = 0.dp,
                                shadowElevation = 0.dp,
                                modifier = Modifier
                                    .weight(1f)
                                    .height(38.dp)
                            ) {
                                Row(
                                    modifier = Modifier
                                        .fillMaxSize()
                                        .padding(horizontal = PicaSpace.sm),
                                    horizontalArrangement = Arrangement.Center,
                                    verticalAlignment = Alignment.CenterVertically
                                ) {
                                    Box(
                                        Modifier
                                            .size(12.dp)
                                            .clip(PicaShapeCorner2)
                                            .background(swatch)
                                    )
                                    Spacer(Modifier.width(PicaSpace.xs + 2.dp))
                                    Text(
                                        text = accent.label,
                                        style = MaterialTheme.typography.labelMedium,
                                        fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                                        color = if (selected) scheme.onPrimaryContainer else scheme.onSurface
                                    )
                                }
                            }
                        }
                    }
                }

                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = "跟随壁纸动态取色",
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.Medium,
                                color = scheme.onSurface
                            )
                            Text(
                                text = "关闭时使用标本纸色与自然主题",
                                style = PicaType.Meta,
                                color = scheme.outline
                            )
                        }
                        Spacer(Modifier.width(PicaSpace.sm))
                        Switch(
                            checked = themeConfig.dynamicColor,
                            onCheckedChange = { themePreferences.setDynamicColor(it) }
                        )
                    }
                }
            }
        }

        Spacer(Modifier.height(PicaSpace.lg))

        // 02 快捷方式
        PicaSectionHeader(title = "快捷方式")
        Spacer(Modifier.height(PicaSpace.sm))

        PicaPanel(
            modifier = Modifier.fillMaxWidth(),
            contentPadding = PaddingValues(PicaSpace.md)
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = "桌面语音速记图标",
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.Medium,
                        color = scheme.onSurface
                    )
                    Text(
                        text = "点按桌面图标直接进入语音速记",
                        style = PicaType.Meta,
                        color = scheme.outline
                    )
                }
                Spacer(Modifier.width(PicaSpace.sm))
                PicaButton(
                    text = "添加到桌面",
                    icon = Icons.Default.Mic,
                    onClick = { DesktopShortcutHelper.pinVoiceRecordShortcut(context) },
                    variant = PicaButtonVariant.Outline,
                    height = 34.dp
                )
            }
        }

        Spacer(Modifier.height(PicaSpace.lg))

        // 03 端侧语音模型
        PicaSectionHeader(
            title = "端侧语音模型",
            trailing = modelStateTrailing(modelState),
            accent = if (modelState is AsrModelState.Failed) semantic.danger else scheme.primary
        )
        Spacer(Modifier.height(PicaSpace.sm))

        PicaPanel(
            modifier = Modifier.fillMaxWidth(),
            contentPadding = PaddingValues(PicaSpace.md)
        ) {
            Column {
                PicaMetaRow(
                    label = "模型",
                    value = "SenseVoice-Small (离线运行)"
                )
                Spacer(Modifier.height(PicaSpace.xs + 2.dp))
                PicaMetaRow(
                    label = "状态",
                    value = modelStateText(modelState),
                    valueColor = if (modelState is AsrModelState.Failed) semantic.danger else scheme.onSurface,
                    valueWeight = FontWeight.SemiBold
                )
                Spacer(Modifier.height(PicaSpace.xs + 2.dp))
                PicaMetaRow(label = "体积", value = AsrModel.SIZE_TEXT)
                Spacer(Modifier.height(PicaSpace.xs + 2.dp))
                PicaMetaRow(
                    label = "断点",
                    value = if (hasPartialDownload) "有未完成下载，可断点续传" else "无"
                )
                Spacer(Modifier.height(PicaSpace.xs + 2.dp))
                PicaMetaRow(
                    label = "位置",
                    value = "私有目录 ${AsrModel.DIR}/${AsrModel.MODEL}"
                )

                if (modelState is AsrModelState.Downloading) {
                    Spacer(Modifier.height(PicaSpace.md))
                    PicaMeter(
                        fraction = progressOf(modelState as AsrModelState.Downloading),
                        segments = 20,
                        segmentWidth = 4.dp,
                        segmentHeight = 8.dp,
                        activeColor = scheme.primary
                    )
                    Spacer(Modifier.height(PicaSpace.xs + 2.dp))
                    Text(
                        text = "离开页面也会继续下载，下次进来自动续传",
                        style = PicaType.Meta,
                        color = scheme.outline
                    )
                }

                Spacer(Modifier.height(PicaSpace.md))

                when (modelState) {
                    is AsrModelState.Checking -> Text(
                        text = "正在检查本地模型",
                        style = PicaType.Meta,
                        color = scheme.outline
                    )

                    is AsrModelState.Ready -> PicaButton(
                        text = "删除模型 (释放 ${AsrModel.SIZE_TEXT})",
                        onClick = { confirmDelete = true },
                        variant = PicaButtonVariant.Danger,
                        icon = Icons.Default.Delete,
                        modifier = Modifier.fillMaxWidth()
                    )

                    is AsrModelState.Downloading -> PicaButton(
                        text = "取消下载（保留断点）",
                        onClick = { AsrModelManager.cancel() },
                        variant = PicaButtonVariant.Outline,
                        modifier = Modifier.fillMaxWidth()
                    )

                    is AsrModelState.Verifying -> Text(
                        text = "正在校验模型完整性",
                        style = PicaType.Meta,
                        color = scheme.outline
                    )

                    else -> PicaButton(
                        text = if (hasPartialDownload) "继续下载（断点续传）" else "下载语音模型",
                        onClick = {
                            if (AsrModelManager.onUnmeteredNetwork(context)) {
                                AsrModelManager.startDownload(context)
                            } else {
                                confirmMetered = true
                            }
                        },
                        variant = PicaButtonVariant.Ink,
                        icon = Icons.Default.Download,
                        modifier = Modifier.fillMaxWidth()
                    )
                }

                Spacer(Modifier.height(PicaSpace.sm))
                Text(
                    text = "识别全程在本机完成，音频不会上传；删除模型不影响已有观测记录。",
                    style = PicaType.Meta,
                    color = scheme.outline
                )
            }
        }

        Spacer(Modifier.height(PicaSpace.lg))

        // 04 数据备份与恢复
        PicaSectionHeader(title = "数据备份与恢复")
        Spacer(Modifier.height(PicaSpace.sm))

        PicaPanel(
            modifier = Modifier.fillMaxWidth(),
            contentPadding = PaddingValues(PicaSpace.md)
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.sm)) {
                Text(
                    text = "将本地行程与观测记录导出为 JSON 文件，换机或重装后可增量合并恢复，不会覆盖已有记录。",
                    style = PicaType.Meta,
                    color = scheme.onSurfaceVariant
                )
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                ) {
                    PicaButton(
                        text = "导出本地备份",
                        icon = Icons.Default.SaveAlt,
                        variant = PicaButtonVariant.Ink,
                        enabled = !backupBusy,
                        onClick = {
                            val stamp = LocalDateTime.now()
                                .format(DateTimeFormatter.ofPattern("yyyyMMdd-HHmm"))
                            exportBackupLauncher.launch("pica-backup-$stamp.json")
                        },
                        modifier = Modifier.weight(1f)
                    )
                    PicaButton(
                        text = "从备份恢复",
                        icon = Icons.Default.FileUpload,
                        variant = PicaButtonVariant.Outline,
                        enabled = !backupBusy,
                        onClick = {
                            restoreBackupLauncher.launch(
                                arrayOf("application/json", "text/plain", "*/*")
                            )
                        },
                        modifier = Modifier.weight(1f)
                    )
                }
                backupStatus?.let { statusText ->
                    Text(
                        text = statusText,
                        style = PicaType.TabularMeta,
                        color = scheme.primary
                    )
                }
            }
        }

        Spacer(Modifier.height(PicaSpace.lg))

        // 04b Nest 云端同步
        NestSyncSection(context = context)

        Spacer(Modifier.height(PicaSpace.lg))

        // 05 关于应用
        PicaSectionHeader(title = "关于应用")
        Spacer(Modifier.height(PicaSpace.sm))

        PicaPanel(
            modifier = Modifier.fillMaxWidth(),
            contentPadding = PaddingValues(PicaSpace.md)
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)) {
                PicaMetaRow(label = "应用", value = "Pica 观鸟笔记")
                PicaMetaRow(label = "版本", value = BuildConfig.VERSION_NAME)
                PicaMetaRow(label = "数据", value = "观测记录与照片索引全部存在本机")
                PicaMetaRow(label = "定位", value = "离线行政区划解析，不接地图")
            }
        }

        Spacer(Modifier.height(PicaSpace.lg))

        // 05 数据来源与许可（保留全部 6 项强制署名与外链）
        PicaSectionHeader(title = "数据来源与许可")
        Spacer(Modifier.height(PicaSpace.sm))

        PicaPanel(
            modifier = Modifier.fillMaxWidth(),
            contentPadding = PaddingValues(PicaSpace.md)
        ) {
            Column {
                DataSourceRow(
                    name = "eBird.org",
                    detail = "鸟讯数据  使用条款见站内",
                    url = "https://ebird.org",
                    onOpen = { uriHandler.openSafely(it) }
                )
                HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
                DataSourceRow(
                    name = "iNaturalist",
                    detail = "物种配图  逐图 CC BY / CC BY-SA / CC0",
                    url = "https://www.inaturalist.org",
                    onOpen = { uriHandler.openSafely(it) }
                )
                HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
                DataSourceRow(
                    name = "xeno-canto",
                    detail = "鸟鸣录音  逐条许可随录音标注",
                    url = "https://xeno-canto.org",
                    onOpen = { uriHandler.openSafely(it) }
                )
                HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
                DataSourceRow(
                    name = "中文维基百科",
                    detail = "物种简介  CC BY-SA 4.0",
                    url = "https://zh.wikipedia.org",
                    onOpen = { uriHandler.openSafely(it) }
                )
                HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
                DataSourceRow(
                    name = "AVONET",
                    detail = "形态与生态性状  CC BY 4.0",
                    url = "https://doi.org/10.6084/m9.figshare.16586228",
                    onOpen = { uriHandler.openSafely(it) }
                )
                HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
                DataSourceRow(
                    name = "中国鸟类分类与分布名录（第四版）",
                    detail = "离线鸟种名录与分类  郑光美",
                    url = null,
                    onOpen = {}
                )
            }
        }

        Spacer(Modifier.height(PicaSpace.xxl))
    }

    if (confirmDelete) {
        PicaConfirmDialog(
            title = "删除端侧语音模型？",
            message = "将释放 ${AsrModel.SIZE_TEXT} 空间。删除后语音速记需要重新下载模型，已有观测记录不受影响。",
            confirmText = "删除",
            onDismiss = { confirmDelete = false },
            onConfirm = {
                AsrModelManager.delete(context)
                confirmDelete = false
            }
        )
    }

    if (confirmMetered) {
        PicaConfirmDialog(
            title = "当前不在 Wi-Fi 下",
            message = "端侧语音模型约 ${AsrModel.SIZE_TEXT}，继续下载会消耗移动流量。",
            confirmText = "继续下载",
            dismissText = "稍后",
            destructive = false,
            onDismiss = { confirmMetered = false },
            onConfirm = {
                AsrModelManager.startDownload(context)
                confirmMetered = false
            }
        )
    }
}

@Composable
private fun DataSourceRow(
    name: String,
    detail: String,
    url: String?,
    onOpen: (String) -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .then(if (url != null) Modifier.clickable { onOpen(url) } else Modifier)
            .padding(vertical = PicaSpace.sm),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = name,
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.Medium,
                color = scheme.onSurface
            )
            Spacer(Modifier.height(PicaSpace.xxs))
            Text(
                text = detail,
                style = PicaType.Meta,
                color = scheme.outline
            )
        }
        if (url != null) {
            Spacer(Modifier.width(PicaSpace.sm))
            Text(
                text = "打开 ↗",
                style = PicaType.Meta,
                color = scheme.primary
            )
        }
    }
}

@Composable
private fun NestSyncSection(context: android.content.Context) {
    val scheme = MaterialTheme.colorScheme
    val scope = rememberCoroutineScope()
    var creds by remember { mutableStateOf(NestPersonalSyncManager.loadCredentials(context)) }
    var syncing by remember { mutableStateOf(false) }
    var syncStatus by remember { mutableStateOf<String?>(null) }
    var showLoginDialog by remember { mutableStateOf(false) }

    PicaSectionHeader(title = "Nest 云端同步")
    Spacer(Modifier.height(PicaSpace.sm))

    PicaPanel(
        modifier = Modifier.fillMaxWidth(),
        contentPadding = PaddingValues(PicaSpace.md)
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.sm)) {
            if (creds.isLoggedIn) {
                PicaMetaRow(label = "同步账号", value = creds.username.ifBlank { "已登录" })
                PicaMetaRow(label = "服务端", value = creds.serverUrl)
                if (creds.lastSyncAt.isNotBlank()) {
                    PicaMetaRow(label = "上次同步", value = creds.lastSyncAt.take(19).replace('T', ' '))
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                ) {
                    PicaButton(
                        text = if (syncing) "同步中…" else "立即双向同步",
                        icon = Icons.Default.Sync,
                        variant = PicaButtonVariant.Ink,
                        enabled = !syncing,
                        onClick = {
                            syncing = true
                            syncStatus = null
                            scope.launch {
                                val res = NestPersonalSyncManager.syncNow(
                                    context,
                                    PicaDatabase.getInstance(context)
                                )
                                syncing = false
                                res.fold(
                                    onSuccess = { s ->
                                        creds = NestPersonalSyncManager.loadCredentials(context)
                                        syncStatus = "同步完成：推送行程 +${s.acceptedTrips} / 目击 +${s.acceptedObservations}，拉取行程 +${s.pulledTrips} / 目击 +${s.pulledObservations}"
                                    },
                                    onFailure = { e ->
                                        syncStatus = "同步失败：${e.localizedMessage ?: "网络错误"}"
                                    }
                                )
                            }
                        },
                        modifier = Modifier.weight(1f)
                    )
                    PicaButton(
                        text = "退出",
                        variant = PicaButtonVariant.Outline,
                        enabled = !syncing,
                        onClick = {
                            NestPersonalSyncManager.clearCredentials(context)
                            creds = NestPersonalSyncManager.loadCredentials(context)
                            syncStatus = "已退出 Nest 同步账号"
                        }
                    )
                }
            } else {
                Text(
                    text = "登录 Nest 账号后，可将手机野外行程与桌面端选片识鸟结果双向增量同步到同一份生涯。",
                    style = PicaType.Meta,
                    color = scheme.onSurfaceVariant
                )
                PicaButton(
                    text = "登录 Nest 同步账号",
                    icon = Icons.Default.Sync,
                    variant = PicaButtonVariant.Ink,
                    onClick = { showLoginDialog = true },
                    modifier = Modifier.fillMaxWidth()
                )
            }
            syncStatus?.let { msg ->
                Text(
                    text = msg,
                    style = PicaType.TabularMeta,
                    color = scheme.primary
                )
            }
        }
    }

    if (showLoginDialog) {
        var urlInput by remember { mutableStateOf(creds.serverUrl.ifBlank { "http://10.0.2.2:3000" }) }
        var userInput by remember { mutableStateOf(creds.username) }
        var passInput by remember { mutableStateOf("") }
        var loggingIn by remember { mutableStateOf(false) }
        var errMsg by remember { mutableStateOf<String?>(null) }

        AlertDialog(
            onDismissRequest = { if (!loggingIn) showLoginDialog = false },
            title = { Text("登录 Nest 云端同步") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.sm)) {
                    OutlinedTextField(
                        value = urlInput,
                        onValueChange = { urlInput = it },
                        label = { Text("服务端地址") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth()
                    )
                    OutlinedTextField(
                        value = userInput,
                        onValueChange = { userInput = it },
                        label = { Text("用户名") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth()
                    )
                    OutlinedTextField(
                        value = passInput,
                        onValueChange = { passInput = it },
                        label = { Text("密码") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth()
                    )
                    errMsg?.let { Text(it, style = PicaType.Meta, color = scheme.error) }
                }
            },
            confirmButton = {
                TextButton(
                    enabled = !loggingIn && urlInput.isNotBlank() && userInput.isNotBlank() && passInput.isNotBlank(),
                    onClick = {
                        loggingIn = true
                        errMsg = null
                        scope.launch {
                            val res = NestPersonalSyncManager.login(context, urlInput, userInput, passInput)
                            loggingIn = false
                            res.fold(
                                onSuccess = {
                                    creds = it
                                    showLoginDialog = false
                                    syncStatus = "已登录账号：${it.username}"
                                },
                                onFailure = { errMsg = it.localizedMessage ?: "登录失败" }
                            )
                        }
                    }
                ) {
                    Text(if (loggingIn) "登录中…" else "登录")
                }
            },
            dismissButton = {
                TextButton(enabled = !loggingIn, onClick = { showLoginDialog = false }) {
                    Text("取消")
                }
            }
        )
    }
}

private fun UriHandler.openSafely(url: String) {
    runCatching { openUri(url) }
}

private fun modelStateText(state: AsrModelState): String = when (state) {
    is AsrModelState.Checking -> "检查中"
    is AsrModelState.Missing -> "未安装"
    is AsrModelState.Downloading -> "下载中 ${(progressOf(state) * 100).toInt()}%"
    is AsrModelState.Verifying -> "校验中"
    is AsrModelState.Ready -> "已安装  可用"
    is AsrModelState.Failed -> state.message
}

private fun modelStateTrailing(state: AsrModelState): String = when (state) {
    is AsrModelState.Checking -> "检查中"
    is AsrModelState.Missing -> "未安装"
    is AsrModelState.Downloading -> "下载中"
    is AsrModelState.Verifying -> "校验中"
    is AsrModelState.Ready -> "已就绪"
    is AsrModelState.Failed -> "异常"
}

private fun progressOf(state: AsrModelState.Downloading): Float =
    if (state.total <= 0L) 0f else (state.received.toFloat() / state.total.toFloat()).coerceIn(0f, 1f)
