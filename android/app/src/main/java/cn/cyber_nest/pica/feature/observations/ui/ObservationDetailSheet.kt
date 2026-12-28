package cn.cyber_nest.pica.feature.observations.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.net.Uri
import android.widget.Toast
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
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
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowForwardIos
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.AutoStories
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.Map
import androidx.compose.material.icons.outlined.Place
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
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
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.graphics.drawable.toBitmap
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.location.wgs84ToGcj02
import cn.cyber_nest.pica.core.map.MapPinItem
import cn.cyber_nest.pica.core.map.TiandituLayerMode
import cn.cyber_nest.pica.core.map.TiandituMapView
import cn.cyber_nest.pica.core.plume.model.PlumeSighting
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.component.PicaMetaRow
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.component.PicaSheetDragHandle
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner2
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSheetShape
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType
import java.util.Locale

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ObservationDetailSheet(
    sighting: PlumeSighting,
    matchedLocalSpecies: BirdSpeciesEntity?,
    onViewSpecies: (BirdSpeciesEntity) -> Unit,
    onRecordSighting: ((PlumeSighting, BirdSpeciesEntity) -> Unit)? = null,
    onDismiss: () -> Unit
) {
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    val context = LocalContext.current
    val uriHandler = LocalUriHandler.current

    var showMapPicker by remember { mutableStateOf(false) }
    var showFullscreenMap by remember { mutableStateOf(false) }
    var availableMapApps by remember { mutableStateOf<List<MapAppOption>>(emptyList()) }

    val exactPin = remember(sighting) {
        if (sighting.lat != null && sighting.lng != null && sighting.coordPrecision == "exact") {
            MapPinItem(
                id = sighting.id.toString(),
                lat = sighting.lat,
                lng = sighting.lng,
                title = sighting.displayLocation,
                subtitle = sighting.displayRegion,
                isNotable = sighting.isNotable
            )
        } else {
            null
        }
    }

    val onTriggerMap: () -> Unit = {
        val apps = resolveAvailableMapApps(context)
        if (apps.size == 1) {
            launchMapApp(context, sighting, apps.first().packageName)
        } else if (apps.size > 1) {
            availableMapApps = apps
            showMapPicker = true
        } else {
            openWebMapFallback(context, sighting)
        }
    }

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
            // 顶栏
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text(
                    text = "鸟讯档案",
                    style = PicaType.Meta,
                    color = scheme.outline
                )
                IconButton(onClick = onDismiss, modifier = Modifier.size(32.dp)) {
                    Icon(
                        imageVector = Icons.Default.Close,
                        contentDescription = "关闭",
                        tint = scheme.onSurfaceVariant,
                        modifier = Modifier.size(18.dp)
                    )
                }
            }

            Spacer(Modifier.height(PicaSpace.xs))

            // 鸟种名 + 稀有标
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text(
                    text = sighting.displayName,
                    style = MaterialTheme.typography.headlineMedium,
                    fontWeight = FontWeight.Bold,
                    color = scheme.onSurface,
                    modifier = Modifier.weight(1f)
                )
                if (sighting.isNotable) {
                    Spacer(Modifier.width(PicaSpace.sm))
                    PicaBadge(
                        text = "稀有鸟讯",
                        color = semantic.danger,
                        style = PicaBadgeStyle.Soft
                    )
                }
            }

            val verification = sighting.verification
            if (verification != null) {
                Spacer(Modifier.height(PicaSpace.sm))
                Row(verticalAlignment = Alignment.CenterVertically) {
                    VerificationBadge(verification = verification)
                    Spacer(Modifier.width(PicaSpace.sm))
                    Text(
                        text = verification.detail,
                        style = PicaType.Meta,
                        color = scheme.onSurfaceVariant
                    )
                }
            }

            val sciName = sighting.species?.scientificName
            val enName = sighting.species?.enName
            if (!sciName.isNullOrBlank() || !enName.isNullOrBlank()) {
                Spacer(Modifier.height(PicaSpace.xs))
                val subtitle = listOfNotNull(sciName, enName).joinToString("  ")
                Text(
                    text = subtitle,
                    style = MaterialTheme.typography.bodyMedium,
                    fontStyle = FontStyle.Italic,
                    color = scheme.onSurfaceVariant
                )
            }

            Spacer(Modifier.height(PicaSpace.lg))

            // 地点卡片（点开调起地图）
            PicaPanel(
                modifier = Modifier.fillMaxWidth(),
                containerColor = scheme.surfaceContainerLow,
                contentPadding = PaddingValues(PicaSpace.md),
                onClick = onTriggerMap
            ) {
                Column {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Icon(
                            imageVector = Icons.Outlined.Place,
                            contentDescription = null,
                            tint = scheme.primary,
                            modifier = Modifier.size(18.dp)
                        )
                        Spacer(Modifier.width(PicaSpace.xs + 2.dp))
                        Text(
                            text = sighting.displayLocation,
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = FontWeight.SemiBold,
                            color = scheme.onSurface,
                            modifier = Modifier.weight(1f)
                        )
                        if (sighting.loc?.isHotspot == true) {
                            Spacer(Modifier.width(PicaSpace.sm))
                            PicaBadge(
                                text = "热点",
                                color = scheme.tertiary,
                                style = PicaBadgeStyle.Soft
                            )
                        }
                    }

                    Spacer(Modifier.height(PicaSpace.sm))
                    Text(
                        text = "行政区划  ${sighting.displayRegion}",
                        style = PicaType.Meta,
                        color = scheme.onSurfaceVariant
                    )

                    Spacer(Modifier.height(PicaSpace.xs))
                    if (sighting.lat != null && sighting.lng != null && sighting.coordPrecision == "exact") {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Text(
                                text = String.format(Locale.US, "精确坐标  %.5f, %.5f", sighting.lat, sighting.lng),
                                style = PicaType.TabularMeta,
                                color = scheme.onSurfaceVariant,
                                modifier = Modifier.weight(1f)
                            )
                            IconButton(
                                onClick = {
                                    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                                    cm.setPrimaryClip(
                                        ClipData.newPlainText("Coordinates", "${sighting.lat}, ${sighting.lng}")
                                    )
                                    Toast.makeText(context, "坐标已复制", Toast.LENGTH_SHORT).show()
                                },
                                modifier = Modifier.size(28.dp)
                            ) {
                                Icon(
                                    imageVector = Icons.Default.ContentCopy,
                                    contentDescription = "复制坐标",
                                    tint = scheme.primary,
                                    modifier = Modifier.size(15.dp)
                                )
                            }
                        }
                    } else {
                        Text(
                            text = "坐标保护  " + when (sighting.coordPrecision) {
                                "province" -> "省级脱敏（坐标已隐去）"
                                "city" -> "城市级脱敏（坐标已隐去）"
                                else -> "已脱敏处理"
                            },
                            style = PicaType.Meta,
                            color = scheme.outline
                        )
                    }
                }
            }

            // 精确坐标时内嵌天地图卫星预览（点全屏可自由缩放拖拽，避免与底部弹窗手势冲突）
            if (exactPin != null) {
                Spacer(Modifier.height(PicaSpace.sm))
                Surface(
                    shape = PicaShapeCorner4,
                    border = BorderStroke(PicaStroke.Hairline, scheme.outlineVariant),
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(184.dp)
                ) {
                    TiandituMapView(
                        pins = listOf(exactPin),
                        selectedPinId = exactPin.id,
                        initialMode = TiandituLayerMode.SATELLITE,
                        singlePointZoom = 14.0,
                        interactive = false,
                        showLayerToggle = true,
                        showRecenterButton = false,
                        onExpandClick = { showFullscreenMap = true },
                        onMapEmptyClick = { showFullscreenMap = true },
                        onPinClick = { showFullscreenMap = true },
                        modifier = Modifier.fillMaxSize()
                    )
                }
            }

            Spacer(Modifier.height(PicaSpace.md))

            // 元数据列表
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)
            ) {
                PicaMetaRow(label = "观测时间", value = sighting.displayTimeSpanDetail)
                if (sighting.sightingCount > 1) {
                    PicaMetaRow(label = "聚合记录", value = "${sighting.sightingCount} 条记录")
                } else {
                    PicaMetaRow(
                        label = "记录数量",
                        value = sighting.howMany?.let { "$it 只" } ?: "—"
                    )
                }
                PicaMetaRow(
                    label = "鸟点性质",
                    value = if (sighting.loc?.isHotspot == true) "热点鸟点" else "个人地点"
                )
                PicaMetaRow(label = "数据源", value = sighting.source.uppercase())
                verification?.let {
                    PicaMetaRow(label = "核验状态", value = "${it.label} (${it.detail})")
                }
                if (!sighting.subId.isNullOrBlank()) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clickable {
                                runCatching {
                                    uriHandler.openUri("https://ebird.org/checklist/${sighting.subId}")
                                }
                            },
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Text(
                            text = "原始清单",
                            style = PicaType.Meta,
                            color = scheme.outline,
                            modifier = Modifier.width(68.dp)
                        )
                        Spacer(Modifier.width(PicaSpace.sm))
                        Text(
                            text = "${sighting.subId} ↗",
                            style = PicaType.TabularBody,
                            color = scheme.primary,
                            textDecoration = TextDecoration.Underline
                        )
                    }
                }
            }

            Spacer(Modifier.height(PicaSpace.lg))
            HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
            Spacer(Modifier.height(PicaSpace.md))

            // 动作按钮栏
            Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.sm)) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                ) {
                    if (matchedLocalSpecies != null) {
                        PicaButton(
                            text = "查看图鉴",
                            icon = Icons.Default.AutoStories,
                            variant = PicaButtonVariant.Outline,
                            onClick = {
                                onViewSpecies(matchedLocalSpecies)
                                onDismiss()
                            },
                            modifier = Modifier.weight(1f)
                        )
                    }
                    PicaButton(
                        text = "外部导航",
                        icon = Icons.Default.Map,
                        variant = PicaButtonVariant.Ink,
                        onClick = onTriggerMap,
                        modifier = Modifier.weight(1f)
                    )
                }
                if (matchedLocalSpecies != null && onRecordSighting != null) {
                    PicaButton(
                        text = "快速记入我的目击",
                        icon = Icons.Default.Add,
                        variant = PicaButtonVariant.Quiet,
                        onClick = { onRecordSighting(sighting, matchedLocalSpecies) },
                        modifier = Modifier.fillMaxWidth()
                    )
                }
            }
        }
    }

    if (showFullscreenMap && exactPin != null) {
        FullscreenSightingMapDialog(
            sighting = sighting,
            pin = exactPin,
            onOpenExternalNav = {
                showFullscreenMap = false
                onTriggerMap()
            },
            onDismiss = { showFullscreenMap = false }
        )
    }

    if (showMapPicker) {
        MapAppPickerDialog(
            sighting = sighting,
            apps = availableMapApps,
            onSelectApp = { app ->
                showMapPicker = false
                launchMapApp(context, sighting, app.packageName)
            },
            onDismiss = { showMapPicker = false }
        )
    }
}

@Composable
private fun FullscreenSightingMapDialog(
    sighting: PlumeSighting,
    pin: MapPinItem,
    onOpenExternalNav: () -> Unit,
    onDismiss: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(
            usePlatformDefaultWidth = false,
            decorFitsSystemWindows = false
        )
    ) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .background(scheme.surface)
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .statusBarsPadding()
                    .padding(horizontal = PicaSpace.md, vertical = PicaSpace.sm),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = sighting.displayName,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = scheme.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                    Text(
                        text = sighting.displayLocation,
                        style = PicaType.Meta,
                        color = scheme.outline,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
                Spacer(Modifier.width(PicaSpace.sm))
                PicaButton(
                    text = "外部导航",
                    icon = Icons.Default.Map,
                    variant = PicaButtonVariant.Outline,
                    onClick = onOpenExternalNav
                )
                Spacer(Modifier.width(PicaSpace.xs))
                IconButton(onClick = onDismiss, modifier = Modifier.size(36.dp)) {
                    Icon(
                        imageVector = Icons.Default.Close,
                        contentDescription = "关闭全屏地图",
                        tint = scheme.onSurfaceVariant,
                        modifier = Modifier.size(20.dp)
                    )
                }
            }
            HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
            TiandituMapView(
                pins = listOf(pin),
                selectedPinId = pin.id,
                initialMode = TiandituLayerMode.SATELLITE,
                singlePointZoom = 14.5,
                interactive = true,
                showLayerToggle = true,
                showRecenterButton = true,
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .navigationBarsPadding()
            )
        }
    }
}

private data class MapAppOption(
    val packageName: String,
    val name: String,
    val icon: Bitmap?
)

@Composable
private fun MapAppPickerDialog(
    sighting: PlumeSighting,
    apps: List<MapAppOption>,
    onSelectApp: (MapAppOption) -> Unit,
    onDismiss: () -> Unit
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
                .fillMaxWidth(0.9f)
                .widthIn(max = 420.dp)
        ) {
            Column(modifier = Modifier.padding(PicaSpace.lg)) {
                Text(
                    text = "选择地图应用",
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.onSurface
                )
                Spacer(Modifier.height(PicaSpace.xs))
                Text(
                    text = "观测地点  ${sighting.displayLocation}",
                    style = PicaType.Meta,
                    color = scheme.outline,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                Spacer(Modifier.height(PicaSpace.md))
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                ) {
                    apps.forEach { app ->
                        MapAppItemRow(app = app, onClick = { onSelectApp(app) })
                    }
                }
                Spacer(Modifier.height(PicaSpace.md))
                PicaButton(
                    text = "取消",
                    variant = PicaButtonVariant.Outline,
                    onClick = onDismiss,
                    modifier = Modifier.fillMaxWidth()
                )
            }
        }
    }
}

@Composable
private fun MapAppItemRow(
    app: MapAppOption,
    onClick: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    PicaPanel(
        onClick = onClick,
        modifier = Modifier.fillMaxWidth(),
        containerColor = scheme.surfaceContainerLow,
        contentPadding = PaddingValues(horizontal = PicaSpace.md, vertical = PicaSpace.sm + 2.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically
        ) {
            if (app.icon != null) {
                Image(
                    bitmap = app.icon.asImageBitmap(),
                    contentDescription = null,
                    modifier = Modifier
                        .size(34.dp)
                        .clip(PicaShapeCorner2)
                )
            } else {
                Box(
                    modifier = Modifier
                        .size(34.dp)
                        .background(scheme.surfaceContainer, PicaShapeCorner2),
                    contentAlignment = Alignment.Center
                ) {
                    Icon(
                        imageVector = Icons.Default.Map,
                        contentDescription = null,
                        tint = scheme.primary,
                        modifier = Modifier.size(18.dp)
                    )
                }
            }

            Spacer(Modifier.width(PicaSpace.md))

            Text(
                text = app.name,
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.Medium,
                color = scheme.onSurface,
                modifier = Modifier.weight(1f)
            )

            Icon(
                imageVector = Icons.AutoMirrored.Filled.ArrowForwardIos,
                contentDescription = null,
                tint = scheme.outline,
                modifier = Modifier.size(13.dp)
            )
        }
    }
}

private fun isTaxiApp(packageName: String, label: String): Boolean {
    val lowerPkg = packageName.lowercase()
    val lowerLabel = label.lowercase()
    val taxiKeywords = listOf(
        "滴滴", "打车", "出行", "顺风车", "代驾", "出租车", "专车",
        "didi", "taxi", "cab", "ride", "t3go", "caocao", "huaxiaozhu"
    )
    return taxiKeywords.any { lowerPkg.contains(it) || lowerLabel.contains(it) }
}

private fun isPureMapApp(packageName: String, label: String): Boolean {
    if (isTaxiApp(packageName, label)) return false
    val lowerPkg = packageName.lowercase()
    val lowerLabel = label.lowercase()
    val mapKeywords = listOf("地图", "导航", "map", "navi", "autonavi", "baidumap", "tencent.map")
    return mapKeywords.any { lowerPkg.contains(it) || lowerLabel.contains(it) }
}

private fun resolveAvailableMapApps(context: Context): List<MapAppOption> {
    val pm = context.packageManager
    val testGeoUri = Uri.parse("geo:0,0?q=test")
    val queryIntent = Intent(Intent.ACTION_VIEW, testGeoUri)
    val resolvedList = pm.queryIntentActivities(queryIntent, PackageManager.MATCH_DEFAULT_ONLY)

    val options = ArrayList<MapAppOption>()
    val seenPackages = HashSet<String>()

    for (info in resolvedList) {
        val pkg = info.activityInfo.packageName
        if (pkg == context.packageName || !seenPackages.add(pkg)) continue
        val label = try {
            info.loadLabel(pm).toString()
        } catch (_: Exception) {
            pkg
        }

        if (isTaxiApp(pkg, label) || !isPureMapApp(pkg, label)) continue

        val iconBitmap = try {
            info.loadIcon(pm)?.toBitmap(width = 96, height = 96)
        } catch (_: Exception) {
            null
        }

        options.add(MapAppOption(packageName = pkg, name = label, icon = iconBitmap))
    }

    val knownMapPackages = listOf(
        "com.autonavi.minimap" to "高德地图",
        "com.baidu.BaiduMap" to "百度地图",
        "com.tencent.map" to "腾讯地图",
        "com.google.android.apps.maps" to "Google 地图",
        "com.huawei.maps.app" to "Petal 地图"
    )
    for ((pkg, defaultName) in knownMapPackages) {
        if (seenPackages.contains(pkg)) continue
        try {
            val appInfo = pm.getApplicationInfo(pkg, 0)
            seenPackages.add(pkg)
            val label = try {
                pm.getApplicationLabel(appInfo).toString()
            } catch (_: Exception) {
                defaultName
            }
            if (isTaxiApp(pkg, label) || !isPureMapApp(pkg, label)) continue
            val icon = try {
                pm.getApplicationIcon(appInfo).toBitmap(width = 96, height = 96)
            } catch (_: Exception) {
                null
            }
            options.add(MapAppOption(pkg, label, icon))
        } catch (_: PackageManager.NameNotFoundException) {
            // 未安装
        }
    }

    return options.sortedWith(
        compareBy<MapAppOption> {
            when (it.packageName) {
                "com.autonavi.minimap" -> 0
                "com.baidu.BaiduMap" -> 1
                "com.tencent.map" -> 2
                "com.google.android.apps.maps" -> 3
                else -> 10
            }
        }.thenBy { it.name }
    )
}

private fun launchMapApp(context: Context, sighting: PlumeSighting, packageName: String) {
    val lat = sighting.lat
    val lng = sighting.lng
    val locName = sighting.displayLocation.ifBlank { sighting.displayName }
    val safeLocName = locName.replace(Regex("[(),]"), " ").trim().ifBlank { sighting.displayName }
    val query = listOfNotNull(
        sighting.displayRegion.takeIf { it.isNotBlank() },
        safeLocName.takeIf { it.isNotBlank() }
    ).joinToString(" ").ifBlank { sighting.displayName }

    val gcjCoords = if (lat != null && lng != null) wgs84ToGcj02(lat, lng) else null

    val intent = when (packageName) {
        "com.autonavi.minimap" -> {
            val amapUri = if (gcjCoords != null) {
                val (gcjLat, gcjLng) = gcjCoords
                Uri.parse("geo:$gcjLat,$gcjLng?q=$gcjLat,$gcjLng($safeLocName)")
            } else {
                Uri.parse("geo:0,0?q=$query")
            }
            Intent(Intent.ACTION_VIEW, amapUri).setPackage("com.autonavi.minimap")
        }

        "com.baidu.BaiduMap" -> {
            val baiduUri = if (lat != null && lng != null) {
                Uri.parse("baidumap://map/marker?location=$lat,$lng&title=$safeLocName&content=$safeLocName&coord_type=wgs84&src=pica")
            } else {
                Uri.parse("baidumap://map/geocoder?address=$query&src=pica")
            }
            Intent(Intent.ACTION_VIEW, baiduUri).setPackage("com.baidu.BaiduMap")
        }

        "com.tencent.map" -> {
            val tencentUri = if (gcjCoords != null) {
                val (gcjLat, gcjLng) = gcjCoords
                Uri.parse("qqmap://map/marker?marker=coord:$gcjLat,$gcjLng;title:$safeLocName&referer=pica")
            } else {
                Uri.parse("qqmap://map/search?keyword=$query&referer=pica")
            }
            Intent(Intent.ACTION_VIEW, tencentUri).setPackage("com.tencent.map")
        }

        else -> {
            val geoUri = if (lat != null && lng != null) {
                Uri.parse("geo:$lat,$lng?q=$lat,$lng($safeLocName)")
            } else {
                Uri.parse("geo:0,0?q=$query")
            }
            Intent(Intent.ACTION_VIEW, geoUri).apply { setPackage(packageName) }
        }
    }.apply {
        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    }

    try {
        context.startActivity(intent)
    } catch (_: Exception) {
        try {
            val fallbackCoords = if (
                packageName == "com.autonavi.minimap" || packageName == "com.tencent.map"
            ) {
                gcjCoords
            } else if (lat != null && lng != null) {
                lat to lng
            } else {
                null
            }
            val fallbackGeo = if (fallbackCoords != null) {
                val (fLat, fLng) = fallbackCoords
                Uri.parse("geo:$fLat,$fLng?q=$fLat,$fLng($locName)")
            } else {
                Uri.parse("geo:0,0?q=$query")
            }
            context.startActivity(Intent(Intent.ACTION_VIEW, fallbackGeo).apply {
                setPackage(packageName)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            })
        } catch (_: Exception) {
            openWebMapFallback(context, sighting)
        }
    }
}

private fun openWebMapFallback(context: Context, sighting: PlumeSighting) {
    val lat = sighting.lat
    val lng = sighting.lng
    val locName = sighting.displayLocation.ifBlank { sighting.displayName }
    try {
        val webUri = if (lat != null && lng != null) {
            val (gcjLat, gcjLng) = wgs84ToGcj02(lat, lng)
            Uri.parse("https://uri.amap.com/marker?position=$gcjLng,$gcjLat&name=${Uri.encode(locName)}")
        } else {
            val query = listOfNotNull(
                sighting.displayRegion.takeIf { it.isNotBlank() },
                locName.takeIf { it.isNotBlank() }
            ).joinToString(" ").ifBlank { sighting.displayName }
            Uri.parse("https://uri.amap.com/search?keyword=${Uri.encode(query)}")
        }
        context.startActivity(Intent(Intent.ACTION_VIEW, webUri).apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        })
    } catch (_: Exception) {
        Toast.makeText(context, "未找到可用地图应用", Toast.LENGTH_SHORT).show()
    }
}
