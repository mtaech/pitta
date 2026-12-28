package cn.cyber_nest.pica.feature.record

import android.Manifest
import android.content.pm.PackageManager
import android.net.Uri
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.AddPhotoAlternate
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.EditNote
import androidx.compose.material.icons.filled.Flag
import androidx.compose.material.icons.filled.GraphicEq
import androidx.compose.material.icons.filled.Mic
import androidx.compose.material.icons.filled.MyLocation
import androidx.compose.material.icons.filled.PhotoCamera
import androidx.compose.material.icons.filled.Place
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Remove
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material.icons.filled.SwapHoriz
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import coil.compose.AsyncImage
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.location.PicaLocation
import cn.cyber_nest.pica.core.media.PhotoAttachmentStore
import cn.cyber_nest.pica.core.voice.AsrModel
import cn.cyber_nest.pica.core.voice.AsrModelManager
import cn.cyber_nest.pica.core.voice.AsrModelState
import cn.cyber_nest.pica.core.voice.AsrModelStore
import cn.cyber_nest.pica.core.voice.ParsedVoiceObservation
import cn.cyber_nest.pica.core.voice.SpeechUiState
import cn.cyber_nest.pica.core.voice.VoiceLogger
import cn.cyber_nest.pica.core.voice.VoiceMemoHelper
import cn.cyber_nest.pica.core.voice.VoiceObservationParser
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.component.PicaConfirmDialog
import cn.cyber_nest.pica.ui.component.PicaFormSectionHeader
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.component.PicaProtectionBadge
import cn.cyber_nest.pica.ui.component.PicaSearchBar
import cn.cyber_nest.pica.ui.component.picaDialogMaxHeight
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType
import kotlinx.coroutines.launch
import java.util.Locale

@Composable
fun VoiceRecordDialog(
    allSpecies: List<BirdSpeciesEntity>,
    currentLocation: PicaLocation?,
    activeTripLocation: String? = null,
    activeTripTitle: String? = null,
    autoStart: Boolean = false,
    onDismiss: () -> Unit,
    onConfirm: (
        speciesId: Int,
        count: Int,
        locationName: String?,
        notes: String?,
        photoUris: List<String>,
        voiceMemoPath: String?
    ) -> Unit
) {
    val context = LocalContext.current
    val scheme = MaterialTheme.colorScheme
    val speechHelper = remember { VoiceMemoHelper(context) }

    val speechState by speechHelper.uiState.collectAsStateWithLifecycle()
    val partialText by speechHelper.partialText.collectAsStateWithLifecycle()
    val rmsDb by speechHelper.rmsDb.collectAsStateWithLifecycle()
    val modelState by AsrModelManager.state.collectAsStateWithLifecycle()

    var showMeteredConfirm by remember { mutableStateOf(false) }
    var autoDownloadTriggered by remember { mutableStateOf(false) }

    var hasPermission by remember {
        mutableStateOf(
            ContextCompat.checkSelfPermission(
                context,
                Manifest.permission.RECORD_AUDIO
            ) == PackageManager.PERMISSION_GRANTED
        )
    }

    val permissionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission()
    ) { granted ->
        hasPermission = granted
        if (granted && autoStart) {
            speechHelper.startListening()
        }
    }

    var parsedResult by remember { mutableStateOf<ParsedVoiceObservation?>(null) }
    var selectedSpecies by remember { mutableStateOf<BirdSpeciesEntity?>(null) }
    var isChangingSpecies by remember { mutableStateOf(false) }
    var showRestartConfirm by remember { mutableStateOf(false) }
    var speciesSearchQuery by remember { mutableStateOf("") }
    var count by remember { mutableIntStateOf(1) }
    var locationName by remember { mutableStateOf(activeTripLocation ?: currentLocation?.locationName ?: "") }
    var notes by remember { mutableStateOf("") }
    val photoUris = remember { mutableStateListOf<String>() }
    val photoScope = rememberCoroutineScope()
    var importingPhotos by remember { mutableStateOf(false) }
    var showCamera by remember { mutableStateOf(false) }

    val photoLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.PickMultipleVisualMedia(maxItems = 4)
    ) { uris: List<Uri> ->
        if (!importingPhotos) {
            importingPhotos = true
            photoScope.launch {
                try {
                    for (uri in uris) {
                        if (photoUris.size >= 4) break
                        if (uri.toString() in photoUris) continue
                        val retained = PhotoAttachmentStore.retain(context, uri)
                        if (retained != null) {
                            if (retained !in photoUris) photoUris.add(retained)
                        } else {
                            Toast.makeText(context, "无法保存照片，请重新选择", Toast.LENGTH_SHORT).show()
                        }
                    }
                } finally {
                    importingPhotos = false
                }
            }
        }
    }

    LaunchedEffect(speechState) {
        if (speechState is SpeechUiState.Success) {
            val finalTranscribed = (speechState as SpeechUiState.Success).text
            if (finalTranscribed.isNotBlank()) {
                val startParseTime = System.currentTimeMillis()
                val parsed = VoiceObservationParser.parse(finalTranscribed, allSpecies)
                val cost = System.currentTimeMillis() - startParseTime
                VoiceLogger.log(
                    context,
                    "VoiceObservationParser parsed '$finalTranscribed' in ${cost}ms: species='${parsed.matchedSpecies?.chineseName}', count=${parsed.count}"
                )
                parsedResult = parsed
                selectedSpecies = parsed.matchedSpecies
                isChangingSpecies = parsed.matchedSpecies == null
                count = parsed.count
                notes = parsed.notes ?: ""
            }
        }
    }

    LaunchedEffect(Unit) {
        AsrModelManager.refresh(context)
        speechHelper.preload()
        if (!hasPermission) {
            permissionLauncher.launch(Manifest.permission.RECORD_AUDIO)
        } else if (autoStart) {
            speechHelper.startListening()
        }
    }

    LaunchedEffect(modelState) {
        when (modelState) {
            is AsrModelState.Ready -> speechHelper.preload()
            is AsrModelState.Missing -> {
                if (!autoDownloadTriggered && AsrModelManager.onUnmeteredNetwork(context)) {
                    autoDownloadTriggered = true
                    AsrModelManager.startDownload(context)
                }
            }
            else -> Unit
        }
    }

    val lifecycleOwner = LocalLifecycleOwner.current
    DisposableEffect(lifecycleOwner, speechHelper) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_STOP) speechHelper.onBackground()
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    DisposableEffect(Unit) {
        onDispose { speechHelper.destroy() }
    }

    val filteredSpecies = remember(speciesSearchQuery, allSpecies, parsedResult) {
        if (speciesSearchQuery.isBlank()) {
            parsedResult?.candidateSpecies?.takeIf { it.isNotEmpty() } ?: emptyList()
        } else {
            val q = speciesSearchQuery.trim().lowercase()
            allSpecies.filter {
                it.chineseName.contains(q) ||
                    it.pinyin.lowercase().contains(q) ||
                    it.pinyinAbbr.lowercase().contains(q) ||
                    it.scientificName.lowercase().contains(q)
            }.take(8)
        }
    }

    Dialog(
        onDismissRequest = {
            speechHelper.cancel()
            onDismiss()
        },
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
                .fillMaxWidth(0.94f)
                .widthIn(max = 500.dp)
                .heightIn(max = picaDialogMaxHeight())
                .padding(vertical = PicaSpace.lg)
                .imePadding()
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(PicaSpace.lg)
            ) {
                // 顶栏
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        PicaBadge(
                            text = "语音速记",
                            color = scheme.primary,
                            style = PicaBadgeStyle.Soft
                        )
                        Spacer(Modifier.width(PicaSpace.sm))
                        Text(
                            text = "语音观测记录",
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = FontWeight.SemiBold,
                            color = scheme.onSurface
                        )
                    }
                    IconButton(
                        onClick = {
                            speechHelper.cancel()
                            onDismiss()
                        },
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

                // 定位与行程状态条
                PicaPanel(
                    modifier = Modifier.fillMaxWidth(),
                    containerColor = scheme.surfaceContainerLow
                ) {
                    Column(modifier = Modifier.padding(horizontal = PicaSpace.md, vertical = PicaSpace.sm)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Icon(
                                imageVector = Icons.Default.MyLocation,
                                contentDescription = null,
                                tint = if (currentLocation != null) scheme.primary else scheme.outline,
                                modifier = Modifier.size(14.dp)
                            )
                            Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                            Text(
                                text = if (currentLocation != null) {
                                    String.format(
                                        Locale.US,
                                        "%.4f°N %.4f°E  精度 ±%.0fm",
                                        currentLocation.latitude,
                                        currentLocation.longitude,
                                        currentLocation.accuracy
                                    )
                                } else {
                                    "定位信号采集中"
                                },
                                style = PicaType.TabularMeta,
                                color = scheme.onSurfaceVariant
                            )
                        }
                        Spacer(modifier = Modifier.height(PicaSpace.xs))
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Icon(
                                imageVector = Icons.Default.Flag,
                                contentDescription = null,
                                tint = if (activeTripTitle.isNullOrBlank()) scheme.outline else scheme.primary,
                                modifier = Modifier.size(14.dp)
                            )
                            Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                            Text(
                                text = if (activeTripTitle.isNullOrBlank()) {
                                    "未归入观鸟行程（记为随手记）"
                                } else {
                                    "归入行程  $activeTripTitle"
                                },
                                style = PicaType.Meta,
                                color = if (activeTripTitle.isNullOrBlank()) scheme.outline else scheme.primary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis
                            )
                        }
                    }
                }

                Spacer(modifier = Modifier.height(PicaSpace.md))

                if (parsedResult == null) {
                    RecordingStagePanel(
                        speechState = speechState,
                        partialText = partialText,
                        rmsDb = rmsDb,
                        modelState = modelState,
                        hasPartialDownload = AsrModelManager.hasPartialDownload(context),
                        hasPermission = hasPermission,
                        onRequestPermission = { permissionLauncher.launch(Manifest.permission.RECORD_AUDIO) },
                        onStartListening = { speechHelper.startListening() },
                        onStopListening = { speechHelper.stopListening() },
                        onCancel = { speechHelper.cancel() },
                        onCloseDialog = {
                            speechHelper.cancel()
                            onDismiss()
                        },
                        onDownloadModel = {
                            if (AsrModelManager.onUnmeteredNetwork(context)) {
                                AsrModelManager.startDownload(context)
                            } else {
                                showMeteredConfirm = true
                            }
                        },
                        onCancelDownload = { AsrModelManager.cancel() }
                    )
                } else {
                    ParsedConfirmationPanel(
                        parsedResult = parsedResult!!,
                        selectedSpecies = selectedSpecies,
                        isChangingSpecies = isChangingSpecies,
                        searchQuery = speciesSearchQuery,
                        filteredSpecies = filteredSpecies,
                        count = count,
                        locationName = locationName,
                        notes = notes,
                        activeTripLocation = activeTripLocation,
                        onSpeciesChangeRequest = { isChangingSpecies = true },
                        onSpeciesSelected = {
                            selectedSpecies = it
                            isChangingSpecies = false
                            speciesSearchQuery = ""
                        },
                        onSearchQueryChanged = { speciesSearchQuery = it },
                        onCountChanged = { count = it },
                        onLocationChanged = { locationName = it },
                        onNotesChanged = { notes = it },
                        photoUris = photoUris,
                        importingPhotos = importingPhotos,
                        onTakePhoto = { showCamera = true },
                        onImportPhotos = {
                            photoLauncher.launch(
                                PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly)
                            )
                        },
                        onRemovePhoto = { photoUris.remove(it) },
                        onRestartRecord = { showRestartConfirm = true },
                        onConfirm = {
                            val species = selectedSpecies
                            if (species != null) {
                                val voiceMemoPath = speechHelper.saveLastRecording()
                                onConfirm(
                                    species.id,
                                    count,
                                    locationName.ifBlank { null },
                                    notes.ifBlank { null },
                                    photoUris.toList(),
                                    voiceMemoPath
                                )
                            }
                        }
                    )
                }
            }
        }
    }

    if (showMeteredConfirm) {
        PicaConfirmDialog(
            title = "使用移动网络下载？",
            message = "端侧语音模型约 ${AsrModel.SIZE_TEXT}，当前不在 Wi-Fi 下，继续下载会消耗手机流量。",
            confirmText = "继续下载",
            dismissText = "稍后",
            destructive = false,
            onDismiss = { showMeteredConfirm = false },
            onConfirm = {
                showMeteredConfirm = false
                AsrModelManager.startDownload(context)
            }
        )
    }

    if (showCamera) {
        CameraCaptureDialog(
            onDismiss = { showCamera = false },
            onCaptured = { uri ->
                if (photoUris.size < 4 && uri !in photoUris) photoUris.add(uri)
                showCamera = false
            }
        )
    }

    if (showRestartConfirm) {
        PicaConfirmDialog(
            title = "重新录音？",
            message = "当前已转写的文字与刚才那段录音都会被丢弃，需要对着麦克风再说一遍。",
            confirmText = "重新录音",
            destructive = false,
            onDismiss = { showRestartConfirm = false },
            onConfirm = {
                showRestartConfirm = false
                parsedResult = null
                selectedSpecies = null
                isChangingSpecies = false
                speechHelper.startListening()
            }
        )
    }
}

@Composable
private fun Modifier.voiceTouchHandler(
    isListening: Boolean,
    enabled: Boolean = true,
    onStartListening: () -> Unit,
    onStopListening: () -> Unit,
    onCancel: () -> Unit,
    onSlideCancelChange: (Boolean) -> Unit
): Modifier {
    val haptic = LocalHapticFeedback.current
    val context = LocalContext.current
    val currentIsListening by rememberUpdatedState(isListening)
    val currentOnStart by rememberUpdatedState(onStartListening)
    val currentOnStop by rememberUpdatedState(onStopListening)
    val currentOnCancel by rememberUpdatedState(onCancel)
    val currentOnSlideCancel by rememberUpdatedState(onSlideCancelChange)

    return this.pointerInput(Unit, enabled) {
        awaitEachGesture {
            if (!enabled) return@awaitEachGesture
            val down = awaitFirstDown(requireUnconsumed = false)
            val startTime = System.currentTimeMillis()
            val startY = down.position.y
            val wasListening = currentIsListening
            var cancelActive = false
            VoiceLogger.log(context, "voiceTouchHandler DOWN: wasListening=$wasListening")

            try {
                haptic.performHapticFeedback(HapticFeedbackType.LongPress)
            } catch (_: Exception) {
            }

            if (!wasListening) {
                currentOnStart()
            }

            while (true) {
                val event = awaitPointerEvent()
                val change = event.changes.firstOrNull() ?: break
                if (!change.pressed) {
                    val duration = System.currentTimeMillis() - startTime
                    VoiceLogger.log(context, "voiceTouchHandler UP: duration=${duration}ms, wasListening=$wasListening, cancelActive=$cancelActive")
                    currentOnSlideCancel(false)
                    if (wasListening) {
                        currentOnStop()
                    } else {
                        if (cancelActive) {
                            currentOnCancel()
                        } else if (duration > 350) {
                            currentOnStop()
                        }
                    }
                    break
                } else {
                    val diffY = startY - change.position.y
                    val shouldCancel = diffY > 120f
                    if (shouldCancel != cancelActive) {
                        cancelActive = shouldCancel
                        currentOnSlideCancel(cancelActive)
                    }
                }
            }
        }
    }
}

@Composable
private fun RecordingStagePanel(
    speechState: SpeechUiState,
    partialText: String,
    rmsDb: Float,
    modelState: AsrModelState,
    hasPartialDownload: Boolean,
    hasPermission: Boolean,
    onRequestPermission: () -> Unit,
    onStartListening: () -> Unit,
    onStopListening: () -> Unit,
    onCancel: () -> Unit,
    onCloseDialog: () -> Unit,
    onDownloadModel: () -> Unit,
    onCancelDownload: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    val isListening = speechState is SpeechUiState.Listening
    val isProcessing = speechState is SpeechUiState.Processing
    val isError = speechState is SpeechUiState.Error
    val modelReady = modelState is AsrModelState.Ready
    var isSlidingCancel by remember { mutableStateOf(false) }

    val animatedRms by animateFloatAsState(
        targetValue = if (isListening) (rmsDb / 10f).coerceIn(0.1f, 1.5f) else 0.1f,
        label = "rms_anim"
    )

    val infiniteTransition = rememberInfiniteTransition(label = "pulse_transition")
    val pulseScale by infiniteTransition.animateFloat(
        initialValue = 1f,
        targetValue = 1.15f,
        animationSpec = infiniteRepeatable(
            animation = tween(900, easing = FastOutSlowInEasing),
            repeatMode = RepeatMode.Reverse
        ),
        label = "pulse_scale"
    )

    Column(
        modifier = Modifier.fillMaxWidth(),
        horizontalAlignment = Alignment.CenterHorizontally
    ) {
        if (!hasPermission) {
            PicaPanel(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(vertical = PicaSpace.sm),
                borderColor = semantic.warning,
                containerColor = semantic.warningContainer.copy(alpha = 0.45f)
            ) {
                Column(
                    modifier = Modifier.padding(PicaSpace.md),
                    horizontalAlignment = Alignment.CenterHorizontally
                ) {
                    Text(
                        text = "语音速记需要麦克风权限",
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.SemiBold,
                        color = scheme.onSurface
                    )
                    Spacer(modifier = Modifier.height(PicaSpace.xs))
                    Text(
                        text = "授权后即可按住或点击说话记录鸟种",
                        style = PicaType.Meta,
                        color = scheme.onSurfaceVariant,
                        textAlign = TextAlign.Center
                    )
                    Spacer(modifier = Modifier.height(PicaSpace.md))
                    PicaButton(
                        text = "授权麦克风权限",
                        onClick = onRequestPermission,
                        variant = PicaButtonVariant.Ink
                    )
                }
            }
        } else {
            ModelStatusCard(
                modelState = modelState,
                hasPartialDownload = hasPartialDownload,
                onDownload = onDownloadModel,
                onCancelDownload = onCancelDownload
            )

            Spacer(modifier = Modifier.height(PicaSpace.md))

            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier.size(104.dp)
            ) {
                if (isListening && !isSlidingCancel) {
                    Box(
                        modifier = Modifier
                            .size(96.dp)
                            .scale(pulseScale * (1f + animatedRms * 0.22f))
                            .clip(CircleShape)
                            .background(scheme.primary.copy(alpha = 0.14f))
                    )
                    Box(
                        modifier = Modifier
                            .size(78.dp)
                            .scale(1f + animatedRms * 0.35f)
                            .clip(CircleShape)
                            .background(scheme.primary.copy(alpha = 0.24f))
                    )
                } else if (isSlidingCancel) {
                    Box(
                        modifier = Modifier
                            .size(86.dp)
                            .clip(CircleShape)
                            .background(semantic.danger.copy(alpha = 0.18f))
                    )
                }

                Surface(
                    shape = CircleShape,
                    color = when {
                        !modelReady -> scheme.surfaceContainer
                        isSlidingCancel -> semantic.danger
                        isListening -> scheme.primary
                        else -> scheme.surfaceContainerLow
                    },
                    border = BorderStroke(
                        PicaStroke.Focus,
                        when {
                            isSlidingCancel -> semantic.danger
                            isListening -> scheme.primary
                            else -> scheme.outlineVariant
                        }
                    ),
                    tonalElevation = 0.dp,
                    shadowElevation = 0.dp,
                    modifier = Modifier
                        .size(66.dp)
                        .voiceTouchHandler(
                            isListening = isListening,
                            enabled = modelReady,
                            onStartListening = onStartListening,
                            onStopListening = onStopListening,
                            onCancel = onCancel,
                            onSlideCancelChange = { isSlidingCancel = it }
                        )
                ) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier.fillMaxSize()
                    ) {
                        Icon(
                            imageVector = when {
                                isSlidingCancel -> Icons.Default.Close
                                isListening -> Icons.Default.GraphicEq
                                else -> Icons.Default.Mic
                            },
                            contentDescription = "麦克风",
                            tint = when {
                                !modelReady -> scheme.outline
                                isListening || isSlidingCancel -> scheme.onPrimary
                                else -> scheme.onSurface
                            },
                            modifier = Modifier.size(30.dp)
                        )
                    }
                }
            }

            Spacer(modifier = Modifier.height(PicaSpace.sm))

            if (isListening && !isSlidingCancel) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.height(26.dp)
                ) {
                    listOf(0.4f, 0.7f, 1.2f, 1.8f, 1.1f, 0.6f, 0.3f).forEach { factor ->
                        val barHeight = (8.dp + (18.dp * (animatedRms * factor).coerceIn(0.1f, 1.2f)))
                        Box(
                            modifier = Modifier
                                .width(4.dp)
                                .height(barHeight)
                                .clip(PicaShapeCorner4)
                                .background(scheme.primary)
                        )
                    }
                }
            } else {
                Spacer(modifier = Modifier.height(26.dp))
            }

            Spacer(modifier = Modifier.height(PicaSpace.xs))

            Text(
                text = when {
                    isError -> (speechState as SpeechUiState.Error).message
                    isSlidingCancel -> "松开手指，取消本次录音"
                    !modelReady -> when (modelState) {
                        is AsrModelState.Downloading -> "正在下载语音模型 ${percentOf(modelState)}%"
                        is AsrModelState.Checking -> "正在检查本地语音模型"
                        is AsrModelState.Verifying -> "正在校验语音模型"
                        is AsrModelState.Failed -> modelState.message
                        else -> "需要先下载端侧语音模型 (${AsrModel.SIZE_TEXT})"
                    }
                    isProcessing -> "正在识别分析语音"
                    isListening -> "正在倾听  松开发送或点击完成"
                    else -> "点击开始或按住说话速记"
                },
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                color = when {
                    isSlidingCancel || isError -> semantic.danger
                    !modelReady -> semantic.warning
                    isListening -> scheme.primary
                    else -> scheme.onSurface
                },
                textAlign = TextAlign.Center
            )

            Spacer(modifier = Modifier.height(PicaSpace.xxs))
            Text(
                text = if (isListening) "上滑可取消录音" else "如 两只大山雀在树冠鸣叫",
                style = PicaType.Meta,
                color = if (isListening) semantic.warning else scheme.outline
            )

            Spacer(modifier = Modifier.height(PicaSpace.md))

            PicaPanel(
                modifier = Modifier.fillMaxWidth(),
                containerColor = scheme.surfaceContainerLow
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = PicaSpace.md, vertical = PicaSpace.sm + 2.dp)
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Text(
                            text = "语音转写",
                            style = PicaType.Meta,
                            fontWeight = FontWeight.SemiBold,
                            color = scheme.outline
                        )
                        if (partialText.isNotBlank()) {
                            Text(
                                text = "${partialText.length} 字",
                                style = PicaType.TabularMeta,
                                color = scheme.outline
                            )
                        }
                    }

                    Spacer(modifier = Modifier.height(PicaSpace.xs))

                    Text(
                        text = partialText.ifBlank {
                            when {
                                !modelReady -> "语音模型就绪后即可说话"
                                isListening -> "正在收音，松手后开始识别"
                                isProcessing -> "正在识别"
                                else -> "准备就绪"
                            }
                        },
                        style = MaterialTheme.typography.bodyMedium.copy(
                            fontStyle = if (partialText.isBlank()) FontStyle.Italic else FontStyle.Normal
                        ),
                        color = if (partialText.isBlank()) scheme.outline else scheme.onSurface,
                        minLines = 2
                    )
                }
            }

            Spacer(modifier = Modifier.height(PicaSpace.lg))

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
            ) {
                PicaButton(
                    text = if (isListening) "重置" else "取消",
                    onClick = { if (isListening) onCancel() else onCloseDialog() },
                    variant = PicaButtonVariant.Outline,
                    height = 42.dp,
                    modifier = Modifier.weight(1f)
                )

                Surface(
                    shape = PicaShapeCorner4,
                    color = when {
                        !modelReady -> scheme.outline
                        isSlidingCancel -> semantic.danger
                        else -> scheme.primary
                    },
                    tonalElevation = 0.dp,
                    shadowElevation = 0.dp,
                    modifier = Modifier
                        .weight(1.5f)
                        .height(42.dp)
                        .voiceTouchHandler(
                            isListening = isListening,
                            enabled = modelReady,
                            onStartListening = onStartListening,
                            onStopListening = onStopListening,
                            onCancel = onCancel,
                            onSlideCancelChange = { isSlidingCancel = it }
                        )
                ) {
                    Row(
                        modifier = Modifier.fillMaxSize(),
                        horizontalArrangement = Arrangement.Center,
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Icon(
                            imageVector = when {
                                isSlidingCancel -> Icons.Default.Close
                                isListening -> Icons.Default.Stop
                                else -> Icons.Default.Mic
                            },
                            contentDescription = null,
                            tint = scheme.onPrimary,
                            modifier = Modifier.size(16.dp)
                        )
                        Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                        Text(
                            text = when {
                                !modelReady -> "请先下载模型"
                                isSlidingCancel -> "松开取消"
                                isListening -> "完成说话"
                                else -> "按住或点击说话"
                            },
                            fontWeight = FontWeight.SemiBold,
                            color = scheme.onPrimary,
                            style = MaterialTheme.typography.labelLarge
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun ModelStatusCard(
    modelState: AsrModelState,
    hasPartialDownload: Boolean,
    onDownload: () -> Unit,
    onCancelDownload: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    when (modelState) {
        is AsrModelState.Checking -> ModelCardShell(color = scheme.primary) {
            Text("正在检查本地语音模型", style = MaterialTheme.typography.bodyMedium)
        }

        is AsrModelState.Ready -> {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(bottom = PicaSpace.xs),
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Text(
                    text = "端侧语音模型  已安装 ${AsrModel.SIZE_TEXT}",
                    style = PicaType.Meta,
                    color = scheme.outline
                )
                Text(
                    text = "设置页可管理",
                    style = PicaType.Meta,
                    color = scheme.outline
                )
            }
        }

        is AsrModelState.Downloading -> ModelCardShell(color = scheme.primary) {
            Text(
                text = "正在下载端侧语音模型 ${percentOf(modelState)}%",
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                color = scheme.onSurface
            )
            Spacer(modifier = Modifier.height(PicaSpace.sm))
            LinearProgressIndicator(
                progress = { (modelState.received.toFloat() / modelState.total.toFloat()).coerceIn(0f, 1f) },
                modifier = Modifier.fillMaxWidth()
            )
            Spacer(modifier = Modifier.height(PicaSpace.xs + 2.dp))
            Text(
                text = "${AsrModelStore.humanBytes(modelState.received)} / ${AsrModel.SIZE_TEXT}  支持断点续传",
                style = PicaType.TabularMeta,
                color = scheme.outline
            )
            Spacer(modifier = Modifier.height(PicaSpace.xs))
            TextButton(onClick = onCancelDownload) {
                Text("取消下载（保留断点）", style = MaterialTheme.typography.labelMedium)
            }
        }

        is AsrModelState.Verifying -> ModelCardShell(color = scheme.primary) {
            Text(
                text = "正在校验语音模型",
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                color = scheme.onSurface
            )
        }

        else -> ModelCardShell(color = semantic.warning) {
            Text(
                text = when (modelState) {
                    is AsrModelState.Failed -> modelState.message
                    else -> "语音速记需要端侧模型 (${AsrModel.SIZE_TEXT})，Wi-Fi 下会自动下载"
                },
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                color = scheme.onSurface
            )
            Spacer(modifier = Modifier.height(PicaSpace.xs))
            Text(
                text = "识别全程在本机完成，音频不会上传",
                style = PicaType.Meta,
                color = scheme.outline
            )
            Spacer(modifier = Modifier.height(PicaSpace.sm))
            PicaButton(
                text = if (hasPartialDownload) "继续下载（断点续传）" else "下载语音模型",
                onClick = onDownload,
                variant = PicaButtonVariant.Ink,
                height = 36.dp
            )
        }
    }
}

@Composable
private fun ModelCardShell(color: Color, content: @Composable ColumnScope.() -> Unit) {
    Surface(
        shape = PicaShapeCorner4,
        border = BorderStroke(PicaStroke.Hairline, color),
        color = color.copy(alpha = 0.08f),
        tonalElevation = 0.dp,
        shadowElevation = 0.dp,
        modifier = Modifier
            .fillMaxWidth()
            .padding(bottom = PicaSpace.sm)
    ) {
        Column(modifier = Modifier.padding(PicaSpace.md)) { content() }
    }
}

private fun percentOf(state: AsrModelState.Downloading): Int =
    if (state.total <= 0L) 0 else ((state.received * 100) / state.total).toInt().coerceIn(0, 100)

@Composable
private fun ParsedConfirmationPanel(
    parsedResult: ParsedVoiceObservation,
    selectedSpecies: BirdSpeciesEntity?,
    isChangingSpecies: Boolean,
    searchQuery: String,
    filteredSpecies: List<BirdSpeciesEntity>,
    count: Int,
    locationName: String,
    notes: String,
    photoUris: List<String>,
    importingPhotos: Boolean,
    activeTripLocation: String?,
    onSpeciesChangeRequest: () -> Unit,
    onSpeciesSelected: (BirdSpeciesEntity) -> Unit,
    onSearchQueryChanged: (String) -> Unit,
    onCountChanged: (Int) -> Unit,
    onLocationChanged: (String) -> Unit,
    onNotesChanged: (String) -> Unit,
    onTakePhoto: () -> Unit,
    onImportPhotos: () -> Unit,
    onRemovePhoto: (String) -> Unit,
    onRestartRecord: () -> Unit,
    onConfirm: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    Column(modifier = Modifier.fillMaxWidth()) {
        PicaPanel(
            modifier = Modifier.fillMaxWidth(),
            containerColor = scheme.surfaceContainerLow
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = PicaSpace.md, vertical = PicaSpace.sm),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Icon(
                    imageVector = Icons.Default.Mic,
                    contentDescription = null,
                    tint = scheme.primary,
                    modifier = Modifier.size(15.dp)
                )
                Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                Text(
                    text = "原话  「${parsedResult.rawText}」",
                    style = PicaType.Meta,
                    color = scheme.onSurfaceVariant,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }

        Spacer(modifier = Modifier.height(PicaSpace.md))

        // 01 鸟种确认
        PicaFormSectionHeader(title = "识别鸟种", isRequired = true)
        Spacer(modifier = Modifier.height(PicaSpace.sm))

        if (selectedSpecies != null && !isChangingSpecies) {
            PicaPanel(
                modifier = Modifier.fillMaxWidth(),
                containerColor = scheme.primaryContainer.copy(alpha = 0.4f),
                borderColor = scheme.primary,
                borderWidth = PicaStroke.Focus
            ) {
                Column(
                    modifier = Modifier
                        .padding(horizontal = PicaSpace.md, vertical = PicaSpace.md)
                        .fillMaxWidth()
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier.weight(1f)
                        ) {
                            Text(
                                text = selectedSpecies.chineseName,
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.SemiBold,
                                color = scheme.onSurface,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f, fill = false)
                            )
                            Spacer(modifier = Modifier.width(PicaSpace.sm))
                            Text(
                                text = selectedSpecies.pinyinAbbr,
                                style = PicaType.Meta,
                                color = scheme.outline
                            )
                            if (selectedSpecies.protectionLevel != "常见" && selectedSpecies.protectionLevel.isNotBlank()) {
                                Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                                PicaProtectionBadge(level = selectedSpecies.protectionLevel)
                            }
                        }

                        Spacer(modifier = Modifier.width(PicaSpace.sm))
                        PicaButton(
                            text = "更换",
                            icon = Icons.Default.SwapHoriz,
                            onClick = onSpeciesChangeRequest,
                            variant = PicaButtonVariant.Outline,
                            height = 30.dp
                        )
                    }

                    Spacer(modifier = Modifier.height(PicaSpace.xs))
                    Text(
                        text = "${selectedSpecies.scientificName}  ${selectedSpecies.englishName}",
                        style = PicaType.Meta,
                        fontStyle = FontStyle.Italic,
                        color = scheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
            }
        } else {
            Column(modifier = Modifier.fillMaxWidth()) {
                PicaSearchBar(
                    query = searchQuery,
                    onQueryChange = onSearchQueryChanged,
                    placeholder = "输入中文名或拼音缩写选择"
                )

                if (filteredSpecies.isNotEmpty()) {
                    Spacer(modifier = Modifier.height(PicaSpace.sm))
                    Column(
                        verticalArrangement = Arrangement.spacedBy(PicaSpace.xs),
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        filteredSpecies.forEach { species ->
                            PicaPanel(
                                onClick = { onSpeciesSelected(species) },
                                modifier = Modifier.fillMaxWidth(),
                                containerColor = scheme.surfaceContainerLow
                            ) {
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .padding(horizontal = PicaSpace.md, vertical = PicaSpace.sm),
                                    horizontalArrangement = Arrangement.SpaceBetween,
                                    verticalAlignment = Alignment.CenterVertically
                                ) {
                                    Row(verticalAlignment = Alignment.CenterVertically) {
                                        Text(
                                            text = species.chineseName,
                                            style = MaterialTheme.typography.titleSmall,
                                            fontWeight = FontWeight.SemiBold,
                                            color = scheme.onSurface
                                        )
                                        Spacer(modifier = Modifier.width(PicaSpace.sm))
                                        Text(
                                            text = species.pinyinAbbr,
                                            style = PicaType.Meta,
                                            color = scheme.outline
                                        )
                                    }
                                    Text(
                                        text = species.familyName,
                                        style = PicaType.Meta,
                                        color = scheme.outline
                                    )
                                }
                            }
                        }
                    }
                } else if (searchQuery.isNotBlank()) {
                    Spacer(modifier = Modifier.height(PicaSpace.sm))
                    PicaPanel(
                        modifier = Modifier.fillMaxWidth(),
                        containerColor = scheme.surfaceContainerLow
                    ) {
                        Text(
                            text = "未找到匹配鸟种，可尝试输入拼音简拼 (如 btb)",
                            style = PicaType.Meta,
                            color = scheme.outline,
                            modifier = Modifier.padding(horizontal = PicaSpace.md, vertical = PicaSpace.sm)
                        )
                    }
                }
            }
        }

        Spacer(modifier = Modifier.height(PicaSpace.md))

        // 02 目击数量
        PicaFormSectionHeader(title = "目击数量")
        Spacer(modifier = Modifier.height(PicaSpace.sm))
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically
        ) {
            Surface(
                shape = PicaShapeCorner4,
                border = BorderStroke(PicaStroke.Hairline, scheme.outlineVariant),
                color = scheme.surface,
                tonalElevation = 0.dp,
                shadowElevation = 0.dp
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    IconButton(
                        onClick = { if (count > 1) onCountChanged(count - 1) },
                        enabled = count > 1,
                        modifier = Modifier.size(34.dp)
                    ) {
                        Icon(Icons.Default.Remove, contentDescription = "减", modifier = Modifier.size(16.dp))
                    }
                    Text(
                        text = "$count 只",
                        style = PicaType.TabularBody,
                        modifier = Modifier.padding(horizontal = PicaSpace.md)
                    )
                    IconButton(
                        onClick = { onCountChanged(count + 1) },
                        modifier = Modifier.size(34.dp)
                    ) {
                        Icon(Icons.Default.Add, contentDescription = "加", modifier = Modifier.size(16.dp))
                    }
                }
            }

            Row(horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs)) {
                listOf(1, 2, 5, 10, 20).forEach { preset ->
                    val isCurrent = count == preset
                    Surface(
                        shape = PicaShapeCorner4,
                        border = BorderStroke(
                            if (isCurrent) PicaStroke.Focus else PicaStroke.Hairline,
                            if (isCurrent) scheme.primary else scheme.outlineVariant
                        ),
                        color = if (isCurrent) scheme.primaryContainer else scheme.surfaceContainerLow,
                        tonalElevation = 0.dp,
                        shadowElevation = 0.dp,
                        modifier = Modifier.clickable { onCountChanged(preset) }
                    ) {
                        Text(
                            text = if (preset == 20) "20+" else "$preset",
                            style = PicaType.TabularMeta,
                            fontWeight = if (isCurrent) FontWeight.Bold else FontWeight.Medium,
                            color = if (isCurrent) scheme.onPrimaryContainer else scheme.onSurfaceVariant,
                            modifier = Modifier.padding(horizontal = 9.dp, vertical = 7.dp)
                        )
                    }
                }
            }
        }

        Spacer(modifier = Modifier.height(PicaSpace.md))

        // 03 观测地点
        PicaFormSectionHeader(title = "观测地点")
        Spacer(modifier = Modifier.height(PicaSpace.sm))
        OutlinedTextField(
            value = locationName,
            onValueChange = onLocationChanged,
            placeholder = {
                Text(
                    if (!activeTripLocation.isNullOrBlank()) activeTripLocation else "观测地点 (可手动修改)",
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
            textStyle = MaterialTheme.typography.bodyMedium,
            modifier = Modifier.fillMaxWidth()
        )

        Spacer(modifier = Modifier.height(PicaSpace.md))

        // 04 行为与备注
        PicaFormSectionHeader(title = "行为与特征备注")
        Spacer(modifier = Modifier.height(PicaSpace.sm))
        OutlinedTextField(
            value = notes,
            onValueChange = onNotesChanged,
            placeholder = {
                Text("输入或补充行为备注 (如 鸣叫、树冠觅食)", style = MaterialTheme.typography.bodyMedium)
            },
            leadingIcon = {
                Icon(
                    Icons.Default.EditNote,
                    contentDescription = null,
                    tint = scheme.outline,
                    modifier = Modifier.size(18.dp)
                )
            },
            shape = PicaShapeCorner4,
            singleLine = true,
            colors = OutlinedTextFieldDefaults.colors(
                focusedBorderColor = scheme.primary,
                unfocusedBorderColor = scheme.outlineVariant
            ),
            textStyle = MaterialTheme.typography.bodyMedium,
            modifier = Modifier.fillMaxWidth()
        )

        Spacer(modifier = Modifier.height(PicaSpace.sm))
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)
        ) {
            listOf("鸣唱", "觅食", "停栖", "飞行", "求偶", "筑巢", "幼鸟乞食").forEach { tag ->
                RecordTagChip(
                    label = tag,
                    selected = InputTags.contains(notes, tag, NOTES_TAG_SEPARATOR)
                ) {
                    onNotesChanged(InputTags.toggle(notes, tag, NOTES_TAG_SEPARATOR))
                }
            }
        }

        Spacer(modifier = Modifier.height(PicaSpace.md))

        // 05 现场照片
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically
        ) {
            PicaFormSectionHeader(
                title = "照片记录 (${photoUris.size}/4)",
                modifier = Modifier.weight(1f)
            )

            if (photoUris.size < 4) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    PicaButton(
                        text = "拍照",
                        icon = Icons.Default.PhotoCamera,
                        onClick = onTakePhoto,
                        variant = PicaButtonVariant.Outline,
                        height = 30.dp
                    )
                    PicaButton(
                        text = if (photoUris.isEmpty()) "导入" else "添加",
                        icon = Icons.Default.AddPhotoAlternate,
                        onClick = onImportPhotos,
                        variant = PicaButtonVariant.Quiet,
                        height = 30.dp
                    )
                }
            }
        }

        if (photoUris.isNotEmpty()) {
            Spacer(modifier = Modifier.height(PicaSpace.sm))
            Row(
                horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm),
                modifier = Modifier.fillMaxWidth()
            ) {
                photoUris.forEach { uriStr ->
                    Box(
                        modifier = Modifier
                            .size(62.dp)
                            .clip(PicaShapeCorner4)
                            .border(PicaStroke.Hairline, scheme.outlineVariant, PicaShapeCorner4)
                    ) {
                        AsyncImage(
                            model = uriStr,
                            contentDescription = "观测相片",
                            contentScale = ContentScale.Crop,
                            modifier = Modifier.fillMaxSize()
                        )
                        Box(
                            modifier = Modifier
                                .align(Alignment.TopEnd)
                                .padding(3.dp)
                                .size(18.dp)
                                .clip(CircleShape)
                                .background(Color.Black.copy(alpha = 0.72f))
                                .clickable { onRemovePhoto(uriStr) },
                            contentAlignment = Alignment.Center
                        ) {
                            Icon(
                                imageVector = Icons.Default.Close,
                                contentDescription = "移除",
                                tint = Color.White,
                                modifier = Modifier.size(11.dp)
                            )
                        }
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
                text = "重录",
                icon = Icons.Default.Refresh,
                onClick = onRestartRecord,
                variant = PicaButtonVariant.Outline,
                height = 42.dp,
                modifier = Modifier.weight(1f)
            )
            PicaButton(
                text = if (selectedSpecies != null) "保存速记" else "请选择鸟种",
                icon = Icons.Default.Check,
                enabled = selectedSpecies != null && !importingPhotos,
                onClick = onConfirm,
                variant = PicaButtonVariant.Ink,
                height = 42.dp,
                modifier = Modifier.weight(1.5f)
            )
        }
    }
}
