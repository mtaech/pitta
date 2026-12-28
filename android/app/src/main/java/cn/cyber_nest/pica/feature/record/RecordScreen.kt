package cn.cyber_nest.pica.feature.record

import android.Manifest
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.ChevronRight
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Explore
import androidx.compose.material.icons.filled.GraphicEq
import androidx.compose.material.icons.filled.Mic
import androidx.compose.material.icons.filled.MyLocation
import androidx.compose.material.icons.filled.PhotoCamera
import androidx.compose.material.icons.filled.Place
import androidx.compose.material.icons.filled.Stars
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import coil.compose.AsyncImage
import cn.cyber_nest.pica.core.database.dao.ObservationWithSpecies
import cn.cyber_nest.pica.core.database.dao.TripWithCount
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.feature.species.SpeciesDetailSheet
import cn.cyber_nest.pica.feature.species.SpeciesProfileViewModel
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.component.PicaConfirmDialog
import cn.cyber_nest.pica.ui.component.PicaEmptyState
import cn.cyber_nest.pica.ui.component.PicaExtendedFab
import cn.cyber_nest.pica.ui.component.PicaFab
import cn.cyber_nest.pica.ui.component.PicaFormSectionHeader
import cn.cyber_nest.pica.ui.component.PicaPageHeader
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.component.PicaProtectionBadge
import cn.cyber_nest.pica.ui.component.PicaRegistrationMark
import cn.cyber_nest.pica.ui.component.PicaSegmentedTabs
import cn.cyber_nest.pica.ui.component.picaDialogMaxHeight
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType
import org.koin.androidx.compose.koinViewModel
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun RecordScreen(
    recordViewModel: RecordViewModel = koinViewModel(),
    speciesProfileViewModel: SpeciesProfileViewModel = koinViewModel(),
    speciesList: List<BirdSpeciesEntity> = emptyList(),
    triggerVoiceRecord: Boolean = false,
    onVoiceRecordConsumed: () -> Unit = {}
) {
    val activeTrip by recordViewModel.activeTrip.collectAsStateWithLifecycle()
    val observations by recordViewModel.recentObservations.collectAsStateWithLifecycle()
    val trips by recordViewModel.allTrips.collectAsStateWithLifecycle()
    val currentLocation by recordViewModel.currentLocation.collectAsStateWithLifecycle()
    val isLocating by recordViewModel.isLocating.collectAsStateWithLifecycle()
    val speciesProfileState by speciesProfileViewModel.state.collectAsStateWithLifecycle()

    var showQuickRecordDialog by remember { mutableStateOf(false) }
    var showVoiceRecordDialog by remember { mutableStateOf(false) }
    var showBirdIdentifyDialog by remember { mutableStateOf(false) }
    var showStartTripDialog by remember { mutableStateOf(false) }
    var selectedTabIndex by remember { mutableIntStateOf(0) }
    var selectedObservationForDetail by remember { mutableStateOf<ObservationWithSpecies?>(null) }
    var selectedTripForDetail by remember { mutableStateOf<TripWithCount?>(null) }
    var tripPendingDelete by remember { mutableStateOf<TripWithCount?>(null) }
    var observationPendingDelete by remember { mutableStateOf<ObservationWithSpecies?>(null) }
    var showFinishTripConfirm by remember { mutableStateOf(false) }
    val tripTitles = remember(trips) { trips.associate { it.id to it.title } }
    var speciesDetailToShow by remember { mutableStateOf<BirdSpeciesEntity?>(null) }

    LaunchedEffect(triggerVoiceRecord) {
        if (triggerVoiceRecord) {
            showVoiceRecordDialog = true
            onVoiceRecordConsumed()
        }
    }

    val permissionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestMultiplePermissions()
    ) { permissions ->
        if (permissions[Manifest.permission.ACCESS_FINE_LOCATION] == true) {
            recordViewModel.refreshLocation()
        }
    }

    LaunchedEffect(Unit) {
        permissionLauncher.launch(
            arrayOf(
                Manifest.permission.ACCESS_FINE_LOCATION,
                Manifest.permission.ACCESS_COARSE_LOCATION,
                Manifest.permission.CAMERA
            )
        )
        if (recordViewModel.hasLocationPermission()) {
            recordViewModel.refreshLocation()
        }
    }

    Box(modifier = Modifier.fillMaxSize()) {
        Column(modifier = Modifier.fillMaxSize()) {
            // 极简单行页头，常驻「新行程」按钮（无进行中行程时显示，修复有记录后无法新开行程的问题）
            PicaPageHeader(
                title = "记录",
                trailing = {
                    if (activeTrip == null) {
                        PicaButton(
                            text = "新行程",
                            icon = Icons.Default.Explore,
                            onClick = { showStartTripDialog = true },
                            variant = PicaButtonVariant.Outline,
                            height = 34.dp
                        )
                    }
                }
            )

            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(horizontal = PicaSpace.Screen)
            ) {
                // 1. 轻盈单卡定位条
                GpsStatusBar(
                    currentLocation = currentLocation,
                    isLocating = isLocating,
                    onRefresh = { recordViewModel.refreshLocation() }
                )

                Spacer(modifier = Modifier.height(PicaSpace.sm))

                // 2. 进行中的行程卡
                activeTrip?.let { trip ->
                    val activeTripWithCount = trips.firstOrNull { it.id == trip.id }
                    ActiveTripCard(
                        tripTitle = trip.title,
                        locationName = trip.locationName,
                        startTime = trip.startTime,
                        onOpen = {
                            if (activeTripWithCount != null) {
                                selectedTripForDetail = activeTripWithCount
                            }
                        },
                        onFinishTrip = { showFinishTripConfirm = true }
                    )
                    Spacer(modifier = Modifier.height(PicaSpace.sm))
                }

                // 3. 记录分段器
                PicaSegmentedTabs(
                    items = listOf(
                        "目击条目 (${observations.size})",
                        "观鸟行程 (${trips.size})"
                    ),
                    selectedIndex = selectedTabIndex,
                    onSelect = { selectedTabIndex = it }
                )

                Spacer(modifier = Modifier.height(PicaSpace.sm))

                // 4. 列表视图
                if (selectedTabIndex == 0) {
                    if (observations.isEmpty()) {
                        EmptyObservationsView(
                            onQuickRecordClick = { showQuickRecordDialog = true },
                            onVoiceRecordClick = { showVoiceRecordDialog = true },
                            onStartTripClick = { showStartTripDialog = true }
                        )
                    } else {
                        LazyColumn(
                            modifier = Modifier.fillMaxSize(),
                            contentPadding = PaddingValues(bottom = PicaSpace.ListTail),
                            verticalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)
                        ) {
                            items(observations, key = { it.id }) { item ->
                                ObservationItemCard(
                                    item = item,
                                    onClick = { selectedObservationForDetail = item },
                                    onLongPressDelete = { observationPendingDelete = item },
                                    tripLabel = item.tripId?.let { tripTitles[it] } ?: "随手记"
                                )
                            }
                        }
                    }
                } else {
                    if (trips.isEmpty()) {
                        EmptyTripsView(onStartTripClick = { showStartTripDialog = true })
                    } else {
                        LazyColumn(
                            modifier = Modifier.fillMaxSize(),
                            contentPadding = PaddingValues(bottom = PicaSpace.ListTail),
                            verticalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)
                        ) {
                            items(trips, key = { it.id }) { trip ->
                                TripItemCard(
                                    trip = trip,
                                    onClick = { selectedTripForDetail = trip },
                                    onDelete = { tripPendingDelete = trip }
                                )
                            }
                        }
                    }
                }
            }
        }

        // 5. 悬浮操作按键组：拍照识鸟 + 语音速记 + 随手记
        Row(
            modifier = Modifier
                .align(Alignment.BottomEnd)
                .padding(end = PicaSpace.Screen, bottom = PicaSpace.lg),
            horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm),
            verticalAlignment = Alignment.CenterVertically
        ) {
            PicaFab(
                icon = Icons.Default.PhotoCamera,
                contentDescription = "离线识鸟",
                onClick = { showBirdIdentifyDialog = true }
            )
            PicaFab(
                icon = Icons.Default.Mic,
                contentDescription = "语音速记",
                onClick = { showVoiceRecordDialog = true }
            )
            PicaExtendedFab(
                text = "随手记",
                icon = Icons.Default.Add,
                onClick = { showQuickRecordDialog = true }
            )
        }
    }

    if (showBirdIdentifyDialog) {
        BirdIdentifyDialog(
            allSpecies = speciesList,
            onDismiss = { showBirdIdentifyDialog = false },
            onRecordSpecies = { species, retainedPhotoUri ->
                val locName = activeTrip?.locationName ?: currentLocation?.locationName ?: ""
                val photos = listOfNotNull(retainedPhotoUri)
                recordViewModel.addQuickObservation(
                    speciesId = species.id,
                    count = 1,
                    locationName = locName,
                    photoUris = photos,
                    notes = "BirdTrace 识鸟记录"
                )
                showBirdIdentifyDialog = false
            },
            onViewSpecies = { species ->
                showBirdIdentifyDialog = false
                speciesDetailToShow = species
            }
        )
    }

    if (showVoiceRecordDialog) {
        VoiceRecordDialog(
            allSpecies = speciesList,
            currentLocation = currentLocation,
            activeTripLocation = activeTrip?.locationName,
            activeTripTitle = activeTrip?.title,
            autoStart = false,
            onDismiss = { showVoiceRecordDialog = false },
            onConfirm = { speciesId, count, locName, notes, photoUris, voiceMemoPath ->
                recordViewModel.addQuickObservation(
                    speciesId,
                    count,
                    locName,
                    photoUris,
                    notes,
                    voiceMemoPath
                )
                showVoiceRecordDialog = false
            }
        )
    }

    if (showQuickRecordDialog) {
        QuickRecordDialog(
            allSpecies = speciesList,
            currentLocation = currentLocation,
            activeTripLocation = activeTrip?.locationName,
            onDismiss = { showQuickRecordDialog = false },
            onConfirm = { speciesId, count, locName, notes, photoUris ->
                recordViewModel.addQuickObservation(speciesId, count, locName, photoUris, notes)
                showQuickRecordDialog = false
            }
        )
    }

    if (showStartTripDialog) {
        StartTripDialog(
            initialLocation = currentLocation?.locationName,
            onDismiss = { showStartTripDialog = false },
            onConfirm = { title, loc, protocol ->
                recordViewModel.startTrip(title, loc, protocol)
                showStartTripDialog = false
            }
        )
    }

    if (selectedObservationForDetail != null) {
        ObservationDetailSheet(
            obs = selectedObservationForDetail!!,
            allSpecies = speciesList,
            tripName = selectedObservationForDetail!!.tripId?.let { tripTitles[it] },
            onDismiss = { selectedObservationForDetail = null },
            onUpdate = { count, locName, notes, photos ->
                recordViewModel.updateObservation(
                    recordId = selectedObservationForDetail!!.id,
                    count = count,
                    locationName = locName,
                    notes = notes,
                    photoUris = photos
                )
                selectedObservationForDetail = null
            },
            onDelete = {
                recordViewModel.deleteObservation(selectedObservationForDetail!!.id)
                selectedObservationForDetail = null
            },
            onViewSpeciesDetail = { species ->
                speciesDetailToShow = species
            }
        )
    }

    val tripForDetail = selectedTripForDetail
    if (tripForDetail != null) {
        val tripObservations by remember(tripForDetail.id) {
            recordViewModel.observationsOfTrip(tripForDetail.id)
        }.collectAsStateWithLifecycle(initialValue = emptyList())

        TripObservationsSheet(
            trip = tripForDetail,
            observations = tripObservations,
            onDismiss = { selectedTripForDetail = null },
            onOpenObservation = { observation ->
                selectedTripForDetail = null
                selectedObservationForDetail = observation
            }
        )
    }

    speciesDetailToShow?.let { species ->
        val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
        LaunchedEffect(species.id) { speciesProfileViewModel.load(species.id) }
        SpeciesDetailSheet(
            species = species,
            sheetState = sheetState,
            onDismiss = {
                speciesDetailToShow = null
                speciesProfileViewModel.clear()
            },
            onRecordObservation = {
                speciesDetailToShow = null
                speciesProfileViewModel.clear()
                showQuickRecordDialog = true
            },
            profileState = speciesProfileState,
            onRetryProfile = { speciesProfileViewModel.retry() }
        )
    }

    tripPendingDelete?.let { trip ->
        PicaConfirmDialog(
            title = "删除这次观鸟行程？",
            message = buildString {
                append("「").append(trip.title).append("」将被删除。")
                append("\n行程下的 ").append(trip.recordCount).append(" 条目击记录会保留，但不再归属任何行程；")
                append("行程本身的时间与路线信息无法恢复。")
            },
            onDismiss = { tripPendingDelete = null },
            onConfirm = {
                recordViewModel.deleteTrip(trip.id)
                tripPendingDelete = null
            }
        )
    }

    observationPendingDelete?.let { item ->
        PicaConfirmDialog(
            title = "删除这条目击记录？",
            message = buildString {
                append("「").append(item.speciesChineseName).append(" × ").append(item.count).append(" 只」")
                append("删除后无法恢复")
                append(if (item.voiceMemoPath.isNullOrBlank()) "。" else "，绑定的语音速记录音也会一起清理。")
            },
            onDismiss = { observationPendingDelete = null },
            onConfirm = {
                recordViewModel.deleteObservation(item.id)
                observationPendingDelete = null
            }
        )
    }

    if (showFinishTripConfirm) {
        val trip = activeTrip
        if (trip != null) {
            PicaConfirmDialog(
                title = "完成这次观鸟行程？",
                message = "「${trip.title}」将结束并封单，之后记下的目击不会再自动归入这次行程。封单后无法重新开启。",
                confirmText = "完成封单",
                destructive = false,
                onDismiss = { showFinishTripConfirm = false },
                onConfirm = {
                    recordViewModel.finishTrip(trip.id)
                    showFinishTripConfirm = false
                }
            )
        }
    }
}

@Composable
private fun GpsStatusBar(
    currentLocation: cn.cyber_nest.pica.core.location.PicaLocation?,
    isLocating: Boolean,
    onRefresh: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    val statusColor = when {
        isLocating -> semantic.warning
        currentLocation != null -> semantic.positive
        else -> scheme.outline
    }
    val placeName = currentLocation?.locationName?.takeIf { it.isNotBlank() }
    val accuracy = currentLocation?.accuracy

    PicaPanel(
        modifier = Modifier.fillMaxWidth(),
        containerColor = scheme.surface,
        contentPadding = PaddingValues(horizontal = PicaSpace.md, vertical = PicaSpace.sm)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically
        ) {
            PicaRegistrationMark(color = statusColor, size = 10.dp)
            Spacer(Modifier.width(PicaSpace.sm))
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = when {
                        placeName != null -> placeName
                        currentLocation != null -> "已定位  地名解析中"
                        isLocating -> "正在捕获卫星信号"
                        else -> "尚未定位"
                    },
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.Medium,
                    color = scheme.onSurface,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                Spacer(Modifier.height(PicaSpace.xxs))
                Text(
                    text = if (currentLocation != null) {
                        buildString {
                            if (accuracy != null) {
                                append(String.format(Locale.US, "±%.0fm ", accuracy))
                                append(accuracyQuality(accuracy))
                                append("  ")
                            }
                            append(
                                String.format(
                                    Locale.US,
                                    "%.4f°N %.4f°E",
                                    currentLocation.latitude,
                                    currentLocation.longitude
                                )
                            )
                            currentLocation.altitude?.let {
                                append(String.format(Locale.US, "  海拔 %.0fm", it))
                            }
                            if (isLocating) append("  校准中")
                        }
                    } else {
                        if (isLocating) "卫星校准中" else "点击右侧按钮获取定位"
                    },
                    style = PicaType.TabularMeta,
                    color = scheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
            Spacer(Modifier.width(PicaSpace.xs))
            IconButton(
                onClick = onRefresh,
                modifier = Modifier.size(36.dp)
            ) {
                Icon(
                    imageVector = Icons.Default.MyLocation,
                    contentDescription = "重新定位",
                    tint = scheme.primary,
                    modifier = Modifier.size(18.dp)
                )
            }
        }
    }
}

private fun accuracyQuality(accuracyMeters: Float): String = when {
    accuracyMeters <= 12f -> "优"
    accuracyMeters <= 50f -> "良"
    accuracyMeters <= 150f -> "一般"
    else -> "差"
}

@Composable
private fun ActiveTripCard(
    tripTitle: String,
    locationName: String,
    startTime: Long,
    onOpen: () -> Unit,
    onFinishTrip: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    val timeFormat = remember { SimpleDateFormat("HH:mm", Locale.getDefault()) }
    PicaPanel(
        onClick = onOpen,
        modifier = Modifier.fillMaxWidth(),
        containerColor = scheme.primaryContainer.copy(alpha = 0.45f),
        borderColor = scheme.primary.copy(alpha = 0.5f),
        contentPadding = PaddingValues(horizontal = PicaSpace.md, vertical = PicaSpace.sm + 2.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Column(modifier = Modifier.weight(1f)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    PicaBadge(
                        text = "进行中",
                        color = scheme.primary,
                        style = PicaBadgeStyle.Soft
                    )
                    Spacer(Modifier.width(PicaSpace.sm))
                    Text(
                        text = tripTitle,
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.SemiBold,
                        color = scheme.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
                Spacer(Modifier.height(PicaSpace.xs))
                Text(
                    text = "$locationName  始于 ${timeFormat.format(Date(startTime))}",
                    style = PicaType.TabularMeta,
                    color = scheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
            Spacer(Modifier.width(PicaSpace.sm))
            PicaButton(
                text = "封单",
                onClick = onFinishTrip,
                variant = PicaButtonVariant.Ink,
                height = 34.dp
            )
        }
    }
}

@Composable
internal fun ObservationItemCard(
    item: ObservationWithSpecies,
    onClick: () -> Unit,
    onLongPressDelete: (() -> Unit)? = null,
    tripLabel: String? = null
) {
    val timeFormat = remember { SimpleDateFormat("HH:mm", Locale.getDefault()) }
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic

    Surface(
        shape = PicaShapeCorner4,
        color = scheme.surface,
        border = BorderStroke(PicaStroke.Hairline, scheme.outlineVariant),
        tonalElevation = 0.dp,
        shadowElevation = 0.dp,
        modifier = Modifier
            .fillMaxWidth()
            .combinedClickable(
                onClick = onClick,
                onLongClick = onLongPressDelete
            )
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = PicaSpace.md, vertical = PicaSpace.md),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Column(modifier = Modifier.weight(1f)) {
                // 第一行：中文名 + 数量 + 首见/保护 + 右侧时间
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Row(
                        modifier = Modifier.weight(1f),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Text(
                            text = item.speciesChineseName,
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = FontWeight.SemiBold,
                            color = scheme.onSurface,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false)
                        )
                        Spacer(Modifier.width(PicaSpace.sm))
                        PicaBadge(
                            text = "${item.count} 只",
                            color = scheme.primary,
                            style = PicaBadgeStyle.Soft
                        )
                        if (item.isLifeFirst) {
                            Spacer(Modifier.width(PicaSpace.xs))
                            PicaBadge(
                                text = "首见",
                                color = semantic.warning,
                                style = PicaBadgeStyle.Soft
                            )
                        }
                        if (item.protectionLevel != "常见" && item.protectionLevel.isNotBlank()) {
                            Spacer(Modifier.width(PicaSpace.xs))
                            PicaProtectionBadge(level = item.protectionLevel)
                        }
                    }
                    Spacer(Modifier.width(PicaSpace.sm))
                    Text(
                        text = timeFormat.format(Date(item.timestamp)),
                        style = PicaType.TabularMeta,
                        color = scheme.outline
                    )
                }

                Spacer(Modifier.height(PicaSpace.xxs))

                // 第二行：斜体学名 + 科名
                Text(
                    text = "${item.speciesScientificName}  ${item.familyName}",
                    style = PicaType.Meta,
                    fontStyle = FontStyle.Italic,
                    color = scheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )

                Spacer(Modifier.height(PicaSpace.xs + 2.dp))

                // 第三行：地点 + 行程/语音标志
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    if (!item.locationName.isNullOrBlank()) {
                        Icon(
                            imageVector = Icons.Default.Place,
                            contentDescription = null,
                            tint = scheme.outline,
                            modifier = Modifier.size(14.dp)
                        )
                        Spacer(Modifier.width(3.dp))
                        Text(
                            text = item.locationName,
                            style = PicaType.Meta,
                            color = scheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false)
                        )
                    }
                    if (tripLabel != null) {
                        if (!item.locationName.isNullOrBlank()) Spacer(Modifier.width(PicaSpace.sm))
                        Text(
                            text = tripLabel,
                            style = PicaType.Meta,
                            color = if (item.tripId != null) scheme.primary else scheme.outline,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false)
                        )
                    }
                    if (item.voiceMemoPath != null) {
                        Spacer(Modifier.width(PicaSpace.sm))
                        Icon(
                            imageVector = Icons.Default.GraphicEq,
                            contentDescription = "含语音速记",
                            tint = scheme.primary,
                            modifier = Modifier.size(14.dp)
                        )
                        Spacer(Modifier.width(2.dp))
                        Text(
                            text = "录音",
                            style = PicaType.Meta,
                            color = scheme.primary
                        )
                    }
                }

                if (item.photoUris.isNotEmpty()) {
                    Spacer(Modifier.height(PicaSpace.sm))
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp),
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        item.photoUris.take(4).forEach { uriStr ->
                            AsyncImage(
                                model = uriStr,
                                contentDescription = "现场照片",
                                contentScale = ContentScale.Crop,
                                modifier = Modifier
                                    .size(48.dp)
                                    .clip(PicaShapeCorner4)
                                    .border(PicaStroke.Hairline, scheme.outlineVariant, PicaShapeCorner4)
                                    .background(scheme.surfaceContainer)
                            )
                        }
                    }
                }

                if (!item.notes.isNullOrBlank()) {
                    Spacer(Modifier.height(PicaSpace.xs + 2.dp))
                    Text(
                        text = item.notes,
                        style = PicaType.Meta,
                        color = scheme.onSurfaceVariant,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis
                    )
                }
            }

            Spacer(Modifier.width(PicaSpace.xs))
            Icon(
                imageVector = Icons.Default.ChevronRight,
                contentDescription = "查看详情",
                tint = scheme.outline,
                modifier = Modifier.size(18.dp)
            )
        }
    }
}

internal fun protocolLabel(protocol: String): String = when (protocol) {
    "Stationary" -> "定点观测"
    "Traveling" -> "行进观测"
    "Incidental" -> "随手记"
    else -> protocol
}

@Composable
private fun TripItemCard(
    trip: TripWithCount,
    onClick: () -> Unit,
    onDelete: () -> Unit
) {
    val dateFormat = remember { SimpleDateFormat("yyyy-MM-dd HH:mm", Locale.getDefault()) }
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic

    PicaPanel(
        onClick = onClick,
        modifier = Modifier.fillMaxWidth(),
        contentPadding = PaddingValues(horizontal = PicaSpace.md, vertical = PicaSpace.md)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Column(modifier = Modifier.weight(1f)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        text = trip.title,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = scheme.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false)
                    )
                    Spacer(Modifier.width(PicaSpace.sm))
                    PicaBadge(
                        text = if (trip.isCompleted) "已完成" else "进行中",
                        color = if (trip.isCompleted) semantic.neutral else semantic.positive,
                        style = PicaBadgeStyle.Soft
                    )
                }
                Spacer(Modifier.height(PicaSpace.xs))
                Text(
                    text = "${trip.locationName}  ${protocolLabel(trip.protocol)}",
                    style = PicaType.Meta,
                    color = scheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                Spacer(Modifier.height(PicaSpace.xxs))
                Text(
                    text = "${dateFormat.format(Date(trip.startTime))}  记录 ${trip.speciesCount} 种 ${trip.recordCount} 条",
                    style = PicaType.TabularMeta,
                    color = scheme.outline,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }

            IconButton(
                onClick = onDelete,
                modifier = Modifier.size(36.dp)
            ) {
                Icon(
                    imageVector = Icons.Default.Delete,
                    contentDescription = "删除行程",
                    tint = scheme.outline,
                    modifier = Modifier.size(18.dp)
                )
            }
        }
    }
}

@Composable
private fun EmptyObservationsView(
    onQuickRecordClick: () -> Unit,
    onVoiceRecordClick: () -> Unit,
    onStartTripClick: () -> Unit
) {
    PicaEmptyState(
        icon = Icons.Default.Stars,
        title = "暂无观测条目",
        body = "开启一次观鸟行程，或用语音速记、随手记立即录入",
        modifier = Modifier.padding(top = PicaSpace.xl)
    ) {
        Column(
            modifier = Modifier.fillMaxWidth(),
            verticalArrangement = Arrangement.spacedBy(PicaSpace.sm)
        ) {
            PicaButton(
                text = "开启观鸟行程",
                onClick = onStartTripClick,
                variant = PicaButtonVariant.Outline,
                icon = Icons.Default.Explore,
                modifier = Modifier.fillMaxWidth()
            )
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
            ) {
                PicaButton(
                    text = "语音速记",
                    onClick = onVoiceRecordClick,
                    variant = PicaButtonVariant.Outline,
                    icon = Icons.Default.Mic,
                    modifier = Modifier.weight(1f)
                )
                PicaButton(
                    text = "随手记",
                    onClick = onQuickRecordClick,
                    variant = PicaButtonVariant.Ink,
                    icon = Icons.Default.Add,
                    modifier = Modifier.weight(1f)
                )
            }
        }
    }
}

@Composable
private fun EmptyTripsView(onStartTripClick: () -> Unit) {
    PicaEmptyState(
        icon = Icons.Default.Explore,
        title = "暂无观鸟行程",
        body = "开启观鸟行程后，随手记与语音速记将自动归入当前行程",
        modifier = Modifier.padding(top = PicaSpace.xl)
    ) {
        PicaButton(
            text = "开启新行程",
            onClick = onStartTripClick,
            variant = PicaButtonVariant.Ink,
            icon = Icons.Default.Add
        )
    }
}

@Composable
private fun StartTripDialog(
    initialLocation: String? = null,
    onDismiss: () -> Unit,
    onConfirm: (title: String, location: String, protocol: String) -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    var title by remember { mutableStateOf("") }
    var location by remember { mutableStateOf(initialLocation ?: "") }
    var protocol by remember { mutableStateOf("Stationary") }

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
            border = BorderStroke(PicaStroke.Hairline, scheme.outlineVariant),
            color = scheme.surface,
            tonalElevation = 0.dp,
            shadowElevation = 0.dp,
            modifier = Modifier
                .fillMaxWidth(0.92f)
                .widthIn(max = 480.dp)
                .heightIn(max = picaDialogMaxHeight())
                .padding(vertical = PicaSpace.lg)
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(PicaSpace.lg)
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text(
                        text = "开启新观鸟行程",
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = scheme.onSurface
                    )
                    IconButton(
                        onClick = onDismiss,
                        modifier = Modifier.size(32.dp)
                    ) {
                        Icon(
                            imageVector = Icons.Default.Close,
                            contentDescription = "关闭",
                            tint = scheme.outline,
                            modifier = Modifier.size(18.dp)
                        )
                    }
                }

                Spacer(modifier = Modifier.height(PicaSpace.sm))
                HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
                Spacer(modifier = Modifier.height(PicaSpace.md))

                PicaFormSectionHeader(title = "行程名称")
                Spacer(modifier = Modifier.height(PicaSpace.xs + 2.dp))
                OutlinedTextField(
                    value = title,
                    onValueChange = { title = it },
                    placeholder = {
                        Text(
                            "如 延庆野鸭湖周末观鸟",
                            style = MaterialTheme.typography.bodyMedium
                        )
                    },
                    leadingIcon = {
                        Icon(
                            Icons.Default.Explore,
                            contentDescription = null,
                            tint = scheme.primary,
                            modifier = Modifier.size(18.dp)
                        )
                    },
                    shape = PicaShapeCorner4,
                    singleLine = true,
                    colors = OutlinedTextFieldDefaults.colors(
                        focusedBorderColor = scheme.primary,
                        unfocusedBorderColor = scheme.outlineVariant
                    ),
                    modifier = Modifier.fillMaxWidth()
                )

                Spacer(modifier = Modifier.height(PicaSpace.md))

                PicaFormSectionHeader(title = "观鸟地点")
                Spacer(modifier = Modifier.height(PicaSpace.xs + 2.dp))
                OutlinedTextField(
                    value = location,
                    onValueChange = { location = it },
                    placeholder = {
                        Text(
                            "如 奥森南园湿地",
                            style = MaterialTheme.typography.bodyMedium
                        )
                    },
                    leadingIcon = {
                        Icon(
                            Icons.Default.Place,
                            contentDescription = null,
                            tint = scheme.primary,
                            modifier = Modifier.size(18.dp)
                        )
                    },
                    shape = PicaShapeCorner4,
                    singleLine = true,
                    colors = OutlinedTextFieldDefaults.colors(
                        focusedBorderColor = scheme.primary,
                        unfocusedBorderColor = scheme.outlineVariant
                    ),
                    modifier = Modifier.fillMaxWidth()
                )

                Spacer(modifier = Modifier.height(PicaSpace.sm))
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)
                ) {
                    listOf("野鸭湖湿地", "奥森南园", "圆明园遗址", "颐和园后山", "密云水库", "海坨山林区").forEach { locTag ->
                        RecordTagChip(
                            label = locTag,
                            selected = location == locTag
                        ) {
                            location = locTag
                            if (title.isBlank()) title = "$locTag 观鸟行程"
                        }
                    }
                }

                Spacer(modifier = Modifier.height(PicaSpace.md))

                PicaFormSectionHeader(title = "观测方式")
                Spacer(modifier = Modifier.height(PicaSpace.sm))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                ) {
                    listOf(
                        "Stationary" to ("定点观测" to "固定点位守候"),
                        "Traveling" to ("行进观测" to "沿路线徒步记录")
                    ).forEach { (key, pair) ->
                        val (label, desc) = pair
                        val isSelected = protocol == key
                        Surface(
                            onClick = { protocol = key },
                            shape = PicaShapeCorner4,
                            border = BorderStroke(
                                if (isSelected) PicaStroke.Focus else PicaStroke.Hairline,
                                if (isSelected) scheme.primary else scheme.outlineVariant
                            ),
                            color = if (isSelected) scheme.primaryContainer else scheme.surfaceContainerLow,
                            tonalElevation = 0.dp,
                            shadowElevation = 0.dp,
                            modifier = Modifier.weight(1f)
                        ) {
                            Column(modifier = Modifier.padding(PicaSpace.md)) {
                                Text(
                                    text = label,
                                    style = MaterialTheme.typography.titleSmall,
                                    fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Medium,
                                    color = if (isSelected) scheme.onPrimaryContainer else scheme.onSurface
                                )
                                Spacer(modifier = Modifier.height(PicaSpace.xxs))
                                Text(
                                    text = desc,
                                    style = PicaType.Meta,
                                    color = if (isSelected) scheme.onPrimaryContainer.copy(alpha = 0.8f) else scheme.outline
                                )
                            }
                        }
                    }
                }

                Spacer(modifier = Modifier.height(PicaSpace.lg))
                HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
                Spacer(modifier = Modifier.height(PicaSpace.md))

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                ) {
                    PicaButton(
                        text = "取消",
                        onClick = onDismiss,
                        variant = PicaButtonVariant.Outline,
                        height = 42.dp,
                        modifier = Modifier.weight(1f)
                    )
                    PicaButton(
                        text = "开启行程",
                        onClick = {
                            onConfirm(
                                title.ifBlank { "观鸟行程" },
                                location.ifBlank { "未定地点" },
                                protocol
                            )
                        },
                        enabled = title.isNotBlank() || location.isNotBlank(),
                        variant = PicaButtonVariant.Ink,
                        height = 42.dp,
                        modifier = Modifier.weight(1.4f)
                    )
                }
            }
        }
    }
}
