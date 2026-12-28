package cn.cyber_nest.pica.feature.record

import android.media.MediaPlayer
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.AddPhotoAlternate
import androidx.compose.material.icons.filled.AutoStories
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.filled.EditNote
import androidx.compose.material.icons.filled.Flag
import androidx.compose.material.icons.filled.MyLocation
import androidx.compose.material.icons.filled.PhotoCamera
import androidx.compose.material.icons.filled.Place
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Remove
import androidx.compose.material.icons.filled.Save
import androidx.compose.material.icons.filled.Schedule
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.SheetState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import coil.compose.AsyncImage
import cn.cyber_nest.pica.core.database.dao.ObservationWithSpecies
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.media.PhotoAttachmentStore
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.component.PicaConfirmDialog
import cn.cyber_nest.pica.ui.component.PicaFormSectionHeader
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.component.PicaProtectionBadge
import cn.cyber_nest.pica.ui.component.PicaSheetDragHandle
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSheetShape
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ObservationDetailSheet(
    obs: ObservationWithSpecies,
    allSpecies: List<BirdSpeciesEntity>,
    tripName: String? = null,
    onDismiss: () -> Unit,
    onUpdate: (count: Int, locationName: String?, notes: String?, photoUris: List<String>) -> Unit,
    onDelete: () -> Unit,
    onViewSpeciesDetail: ((BirdSpeciesEntity) -> Unit)? = null,
    sheetState: SheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
) {
    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic
    var isEditMode by remember { mutableStateOf(false) }
    var editCount by remember(obs) { mutableIntStateOf(obs.count) }
    var editLocation by remember(obs) { mutableStateOf(obs.locationName ?: "") }
    var editNotes by remember(obs) { mutableStateOf(obs.notes ?: "") }
    val editPhotos = remember(obs) { mutableStateListOf<String>().apply { addAll(obs.photoUris) } }
    var showDeleteConfirmDialog by remember { mutableStateOf(false) }
    var previewPhotoUri by remember { mutableStateOf<String?>(null) }
    val context = LocalContext.current
    val photoScope = rememberCoroutineScope()
    var importingPhoto by remember { mutableStateOf(false) }
    var photoImportJob by remember { mutableStateOf<Job?>(null) }
    var photoImportGeneration by remember { mutableIntStateOf(0) }
    var showCamera by remember { mutableStateOf(false) }

    val photoLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.PickVisualMedia()
    ) { uri ->
        if (uri != null && isEditMode && editPhotos.size < 4 && !importingPhoto) {
            importingPhoto = true
            val generation = ++photoImportGeneration
            photoImportJob = photoScope.launch {
                try {
                    val retained = PhotoAttachmentStore.retain(context, uri)
                    if (generation != photoImportGeneration || !isEditMode) return@launch
                    if (retained != null) {
                        if (editPhotos.size < 4 && retained !in editPhotos) editPhotos.add(retained)
                    } else {
                        Toast.makeText(context, "无法保存照片，请重新选择", Toast.LENGTH_SHORT).show()
                    }
                } finally {
                    if (generation == photoImportGeneration) {
                        importingPhoto = false
                        photoImportJob = null
                    }
                }
            }
        }
    }

    val matchedSpecies = remember(obs.speciesId, allSpecies) {
        allSpecies.find { it.id == obs.speciesId }
    }
    val dateFormat = remember { SimpleDateFormat("yyyy-MM-dd HH:mm:ss", Locale.getDefault()) }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        shape = PicaSheetShape,
        containerColor = scheme.surface,
        dragHandle = { PicaSheetDragHandle() }
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = PicaSpace.lg)
                .navigationBarsPadding()
                .padding(bottom = PicaSpace.lg)
        ) {
            // 顶栏
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    PicaBadge(
                        text = "#${obs.id}",
                        color = scheme.primary,
                        style = PicaBadgeStyle.Soft
                    )
                    Spacer(Modifier.width(PicaSpace.sm))
                    Text(
                        text = if (isEditMode) "编辑目击条目" else "目击详情",
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = scheme.onSurface
                    )
                }

                Row(verticalAlignment = Alignment.CenterVertically) {
                    if (!isEditMode) {
                        IconButton(
                            onClick = { isEditMode = true },
                            modifier = Modifier.size(34.dp)
                        ) {
                            Icon(
                                imageVector = Icons.Default.Edit,
                                contentDescription = "编辑条目",
                                tint = scheme.primary,
                                modifier = Modifier.size(18.dp)
                            )
                        }
                    }
                    IconButton(
                        onClick = onDismiss,
                        modifier = Modifier.size(34.dp)
                    ) {
                        Icon(
                            imageVector = Icons.Default.Close,
                            contentDescription = "关闭",
                            tint = scheme.outline,
                            modifier = Modifier.size(18.dp)
                        )
                    }
                }
            }

            Spacer(modifier = Modifier.height(PicaSpace.xs + 2.dp))

            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(
                    imageVector = Icons.Default.Flag,
                    contentDescription = null,
                    tint = if (tripName.isNullOrBlank()) scheme.outline else scheme.primary,
                    modifier = Modifier.size(14.dp)
                )
                Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                Text(
                    text = if (tripName.isNullOrBlank()) "随手记  未归入行程" else "观鸟行程  $tripName",
                    style = PicaType.Meta,
                    color = if (tripName.isNullOrBlank()) scheme.outline else scheme.primary
                )
            }

            Spacer(modifier = Modifier.height(PicaSpace.sm + 2.dp))

            // 鸟种信息卡
            PicaPanel(
                modifier = Modifier.fillMaxWidth(),
                containerColor = scheme.surfaceContainerLow
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = PicaSpace.md, vertical = PicaSpace.md)
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Text(
                            text = obs.speciesChineseName,
                            style = MaterialTheme.typography.headlineSmall,
                            fontWeight = FontWeight.Bold,
                            color = scheme.onSurface,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false)
                        )
                        if (matchedSpecies != null && onViewSpeciesDetail != null) {
                            Spacer(Modifier.width(PicaSpace.sm))
                            PicaButton(
                                text = "图鉴",
                                onClick = { onViewSpeciesDetail(matchedSpecies) },
                                variant = PicaButtonVariant.Outline,
                                icon = Icons.Default.AutoStories,
                                height = 32.dp
                            )
                        }
                    }

                    if (obs.isLifeFirst || (obs.protectionLevel != "常见" && obs.protectionLevel.isNotBlank())) {
                        Spacer(Modifier.height(PicaSpace.xs + 2.dp))
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)
                        ) {
                            if (obs.isLifeFirst) {
                                PicaBadge(
                                    text = "首见加新",
                                    color = semantic.warning,
                                    style = PicaBadgeStyle.Soft
                                )
                            }
                            if (obs.protectionLevel != "常见" && obs.protectionLevel.isNotBlank()) {
                                PicaProtectionBadge(level = obs.protectionLevel)
                            }
                        }
                    }

                    Spacer(modifier = Modifier.height(PicaSpace.xs))
                    Text(
                        text = "${obs.speciesScientificName}${matchedSpecies?.let { "  ${it.englishName}" } ?: ""}",
                        style = PicaType.Meta,
                        fontStyle = FontStyle.Italic,
                        color = scheme.onSurfaceVariant
                    )
                    Spacer(modifier = Modifier.height(PicaSpace.xs))
                    Text(
                        text = "${obs.orderName} › ${obs.familyName}${matchedSpecies?.habit?.take(20)?.let { "  $it" } ?: ""}",
                        style = PicaType.Meta,
                        color = scheme.primary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
            }

            Spacer(modifier = Modifier.height(PicaSpace.md))

            // 目击数量
            PicaFormSectionHeader(title = "目击数量")
            Spacer(modifier = Modifier.height(PicaSpace.xs + 2.dp))

            if (!isEditMode) {
                PicaPanel(
                    modifier = Modifier.fillMaxWidth(),
                    containerColor = scheme.surfaceContainerLow
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = PicaSpace.md, vertical = PicaSpace.sm + 2.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Text(
                            text = "${obs.count} 只",
                            style = PicaType.TabularBody,
                            color = scheme.primary
                        )
                    }
                }
            } else {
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
                                onClick = { if (editCount > 1) editCount-- },
                                enabled = editCount > 1,
                                modifier = Modifier.size(36.dp)
                            ) {
                                Icon(
                                    imageVector = Icons.Default.Remove,
                                    contentDescription = "减",
                                    modifier = Modifier.size(16.dp),
                                    tint = if (editCount > 1) scheme.onSurface else scheme.outlineVariant
                                )
                            }
                            Text(
                                text = "$editCount 只",
                                style = PicaType.TabularBody,
                                modifier = Modifier.padding(horizontal = PicaSpace.md)
                            )
                            IconButton(
                                onClick = { editCount++ },
                                modifier = Modifier.size(36.dp)
                            ) {
                                Icon(
                                    imageVector = Icons.Default.Add,
                                    contentDescription = "加",
                                    modifier = Modifier.size(16.dp),
                                    tint = scheme.onSurface
                                )
                            }
                        }
                    }

                    Row(
                        horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        listOf(1, 2, 5, 10, 20).forEach { preset ->
                            val isCurrent = editCount == preset
                            Surface(
                                shape = PicaShapeCorner4,
                                border = BorderStroke(
                                    if (isCurrent) PicaStroke.Focus else PicaStroke.Hairline,
                                    if (isCurrent) scheme.primary else scheme.outlineVariant
                                ),
                                color = if (isCurrent) scheme.primaryContainer else scheme.surfaceContainerLow,
                                tonalElevation = 0.dp,
                                shadowElevation = 0.dp,
                                modifier = Modifier.clickable { editCount = preset }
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
            }

            Spacer(modifier = Modifier.height(PicaSpace.md))

            // 观测时空与地点
            PicaFormSectionHeader(title = "观测时空与地点")
            Spacer(modifier = Modifier.height(PicaSpace.xs + 2.dp))

            PicaPanel(
                modifier = Modifier.fillMaxWidth(),
                containerColor = scheme.surfaceContainerLow
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = PicaSpace.md, vertical = PicaSpace.sm + 2.dp)
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Icon(
                            imageVector = Icons.Default.Schedule,
                            contentDescription = null,
                            tint = scheme.outline,
                            modifier = Modifier.size(15.dp)
                        )
                        Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                        Text(
                            text = dateFormat.format(Date(obs.timestamp)),
                            style = PicaType.TabularMeta,
                            color = scheme.onSurface
                        )
                    }

                    if (obs.latitude != 0.0 || obs.longitude != 0.0) {
                        Spacer(modifier = Modifier.height(PicaSpace.xs))
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Icon(
                                imageVector = Icons.Default.MyLocation,
                                contentDescription = null,
                                tint = scheme.primary,
                                modifier = Modifier.size(15.dp)
                            )
                            Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                            Text(
                                text = String.format(Locale.US, "%.4f°N %.4f°E", obs.latitude, obs.longitude) +
                                    (obs.altitude?.let { "  海拔 ${String.format(Locale.US, "%.0fm", it)}" } ?: ""),
                                style = PicaType.TabularMeta,
                                color = scheme.onSurface
                            )
                        }
                    }

                    if (!isEditMode) {
                        Spacer(modifier = Modifier.height(PicaSpace.xs))
                        Row(verticalAlignment = Alignment.Top) {
                            Icon(
                                imageVector = Icons.Default.Place,
                                contentDescription = null,
                                tint = scheme.primary,
                                modifier = Modifier
                                    .size(15.dp)
                                    .padding(top = 1.dp)
                            )
                            Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                            Text(
                                text = obs.locationName.takeIf { !it.isNullOrBlank() } ?: "未记录详细地点",
                                style = PicaType.Meta,
                                color = if (obs.locationName.isNullOrBlank()) scheme.outline else scheme.onSurface
                            )
                        }
                    }
                }
            }

            if (isEditMode) {
                Spacer(modifier = Modifier.height(PicaSpace.sm))
                OutlinedTextField(
                    value = editLocation,
                    onValueChange = { editLocation = it },
                    placeholder = {
                        Text(
                            "记录地点 (如 奥森南园芦苇荡)",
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

                Spacer(modifier = Modifier.height(PicaSpace.xs + 2.dp))
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)
                ) {
                    listOf("湿地水域", "树冠林缘", "林下灌丛", "草甸农田", "空中过境").forEach { tag ->
                        RecordTagChip(
                            label = tag,
                            selected = InputTags.contains(editLocation, tag, LOCATION_TAG_SEPARATOR)
                        ) {
                            editLocation = InputTags.toggle(editLocation, tag, LOCATION_TAG_SEPARATOR)
                        }
                    }
                }
            }

            Spacer(modifier = Modifier.height(PicaSpace.md))

            // 行为与特征备注
            PicaFormSectionHeader(title = "行为与特征备注")
            Spacer(modifier = Modifier.height(PicaSpace.xs + 2.dp))

            if (!isEditMode) {
                PicaPanel(
                    modifier = Modifier.fillMaxWidth(),
                    containerColor = scheme.surfaceContainerLow
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = PicaSpace.md, vertical = PicaSpace.sm + 2.dp),
                        verticalAlignment = Alignment.Top
                    ) {
                        Icon(
                            imageVector = Icons.Default.EditNote,
                            contentDescription = null,
                            tint = scheme.outline,
                            modifier = Modifier
                                .size(16.dp)
                                .padding(top = 1.dp)
                        )
                        Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                        Text(
                            text = obs.notes.takeIf { !it.isNullOrBlank() } ?: "暂无行为特征备注",
                            style = MaterialTheme.typography.bodyMedium,
                            color = if (obs.notes.isNullOrBlank()) scheme.outline else scheme.onSurface
                        )
                    }
                }
            } else {
                OutlinedTextField(
                    value = editNotes,
                    onValueChange = { editNotes = it },
                    placeholder = {
                        Text(
                            "行为特征备注 (如 雄鸟鸣唱、树冠觅食)",
                            style = MaterialTheme.typography.bodyMedium
                        )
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
                    colors = OutlinedTextFieldDefaults.colors(
                        focusedBorderColor = scheme.primary,
                        unfocusedBorderColor = scheme.outlineVariant
                    ),
                    textStyle = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier.fillMaxWidth(),
                    minLines = 2
                )

                Spacer(modifier = Modifier.height(PicaSpace.xs + 2.dp))
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp)
                ) {
                    listOf("鸣唱", "觅食", "停栖", "飞行", "求偶", "筑巢/育雏", "幼鸟乞食").forEach { tag ->
                        RecordTagChip(
                            label = tag,
                            selected = InputTags.contains(editNotes, tag, NOTES_TAG_SEPARATOR)
                        ) {
                            editNotes = InputTags.toggle(editNotes, tag, NOTES_TAG_SEPARATOR)
                        }
                    }
                }
            }

            Spacer(modifier = Modifier.height(PicaSpace.md))

            // 现场照片
            val displayPhotos = if (isEditMode) editPhotos else obs.photoUris
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically
            ) {
                PicaFormSectionHeader(
                    title = "照片记录 (${displayPhotos.size}/4)",
                    modifier = Modifier.weight(1f)
                )

                if (isEditMode && editPhotos.size < 4) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs + 2.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        PicaButton(
                            text = "拍照",
                            icon = Icons.Default.PhotoCamera,
                            onClick = { showCamera = true },
                            variant = PicaButtonVariant.Outline,
                            height = 30.dp
                        )
                        PicaButton(
                            text = if (editPhotos.isEmpty()) "导入" else "添加",
                            icon = Icons.Default.AddPhotoAlternate,
                            onClick = {
                                photoLauncher.launch(
                                    PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly)
                                )
                            },
                            variant = PicaButtonVariant.Quiet,
                            height = 30.dp
                        )
                    }
                }
            }

            Spacer(modifier = Modifier.height(PicaSpace.xs + 2.dp))

            if (displayPhotos.isEmpty()) {
                PicaPanel(
                    modifier = Modifier.fillMaxWidth(),
                    containerColor = scheme.surfaceContainerLow
                ) {
                    Text(
                        text = "暂无现场相片",
                        style = PicaType.Meta,
                        color = scheme.outline,
                        modifier = Modifier.padding(horizontal = PicaSpace.md, vertical = PicaSpace.sm + 2.dp)
                    )
                }
            } else {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm),
                    modifier = Modifier.fillMaxWidth()
                ) {
                    displayPhotos.forEach { uriStr ->
                        Box(
                            modifier = Modifier
                                .size(72.dp)
                                .clip(PicaShapeCorner4)
                                .border(PicaStroke.Hairline, scheme.outlineVariant, PicaShapeCorner4)
                                .clickable { previewPhotoUri = uriStr }
                        ) {
                            AsyncImage(
                                model = uriStr,
                                contentDescription = "观测相片",
                                contentScale = ContentScale.Crop,
                                modifier = Modifier.fillMaxSize()
                            )

                            if (isEditMode) {
                                Box(
                                    modifier = Modifier
                                        .align(Alignment.TopEnd)
                                        .padding(3.dp)
                                        .size(20.dp)
                                        .clip(CircleShape)
                                        .background(Color.Black.copy(alpha = 0.72f))
                                        .clickable { editPhotos.remove(uriStr) },
                                    contentAlignment = Alignment.Center
                                ) {
                                    Icon(
                                        imageVector = Icons.Default.Close,
                                        contentDescription = "移除",
                                        tint = Color.White,
                                        modifier = Modifier.size(12.dp)
                                    )
                                }
                            }
                        }
                    }
                }
            }

            val voiceMemoPath = obs.voiceMemoPath
            if (!voiceMemoPath.isNullOrBlank()) {
                Spacer(modifier = Modifier.height(PicaSpace.md))
                PicaFormSectionHeader(title = "语音速记录音")
                Spacer(modifier = Modifier.height(PicaSpace.xs + 2.dp))
                VoiceMemoPlayer(path = voiceMemoPath)
            }

            Spacer(modifier = Modifier.height(PicaSpace.lg))
            HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
            Spacer(modifier = Modifier.height(PicaSpace.md))

            if (!isEditMode) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                ) {
                    PicaButton(
                        text = "删除条目",
                        onClick = { showDeleteConfirmDialog = true },
                        variant = PicaButtonVariant.Danger,
                        icon = Icons.Default.Delete,
                        height = 42.dp,
                        modifier = Modifier.weight(1f)
                    )
                    PicaButton(
                        text = "编辑记录",
                        onClick = { isEditMode = true },
                        variant = PicaButtonVariant.Ink,
                        icon = Icons.Default.Edit,
                        height = 42.dp,
                        modifier = Modifier.weight(1.3f)
                    )
                }
            } else {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                ) {
                    PicaButton(
                        text = "取消",
                        onClick = {
                            photoImportGeneration++
                            photoImportJob?.cancel()
                            photoImportJob = null
                            importingPhoto = false
                            editCount = obs.count
                            editLocation = obs.locationName ?: ""
                            editNotes = obs.notes ?: ""
                            editPhotos.clear()
                            editPhotos.addAll(obs.photoUris)
                            isEditMode = false
                        },
                        variant = PicaButtonVariant.Outline,
                        height = 42.dp,
                        modifier = Modifier.weight(1f)
                    )
                    PicaButton(
                        text = "保存修改",
                        enabled = !importingPhoto,
                        onClick = {
                            onUpdate(
                                editCount,
                                editLocation.ifBlank { null },
                                editNotes.ifBlank { null },
                                editPhotos.toList()
                            )
                            isEditMode = false
                        },
                        variant = PicaButtonVariant.Ink,
                        icon = Icons.Default.Save,
                        height = 42.dp,
                        modifier = Modifier.weight(1.5f)
                    )
                }
            }
        }
    }

    if (previewPhotoUri != null) {
        Dialog(
            onDismissRequest = { previewPhotoUri = null },
            properties = DialogProperties(usePlatformDefaultWidth = false)
        ) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(Color.Black.copy(alpha = 0.92f))
                    .clickable { previewPhotoUri = null },
                contentAlignment = Alignment.Center
            ) {
                AsyncImage(
                    model = previewPhotoUri,
                    contentDescription = "照片大图预览",
                    contentScale = ContentScale.Fit,
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(PicaSpace.lg)
                )
                IconButton(
                    onClick = { previewPhotoUri = null },
                    modifier = Modifier
                        .align(Alignment.TopEnd)
                        .padding(PicaSpace.xxl)
                        .size(36.dp)
                        .clip(CircleShape)
                        .background(Color.White.copy(alpha = 0.2f))
                ) {
                    Icon(
                        imageVector = Icons.Default.Close,
                        contentDescription = "关闭预览",
                        tint = Color.White
                    )
                }
            }
        }
    }

    if (showCamera) {
        CameraCaptureDialog(
            onDismiss = { showCamera = false },
            onCaptured = { uri ->
                if (isEditMode && editPhotos.size < 4 && uri !in editPhotos) editPhotos.add(uri)
                showCamera = false
            }
        )
    }

    if (showDeleteConfirmDialog) {
        PicaConfirmDialog(
            title = "删除这条目击记录？",
            message = "确定要删除「${obs.speciesChineseName} × ${obs.count} 只」的目击记录吗？删除后无法恢复。",
            confirmText = "确认删除",
            onDismiss = { showDeleteConfirmDialog = false },
            onConfirm = {
                showDeleteConfirmDialog = false
                onDelete()
            }
        )
    }
}

@Composable
private fun VoiceMemoPlayer(path: String) {
    val context = LocalContext.current
    val scheme = MaterialTheme.colorScheme
    var player by remember { mutableStateOf<MediaPlayer?>(null) }
    var isPlaying by remember { mutableStateOf(false) }

    fun stopPlayback() {
        player?.let {
            runCatching { it.stop() }
            runCatching { it.release() }
        }
        player = null
        isPlaying = false
    }

    DisposableEffect(Unit) {
        onDispose { stopPlayback() }
    }

    PicaPanel(
        onClick = {
            if (isPlaying) {
                stopPlayback()
                return@PicaPanel
            }
            if (!File(path).isFile) {
                Toast.makeText(context, "录音文件已不存在", Toast.LENGTH_SHORT).show()
                return@PicaPanel
            }
            runCatching {
                MediaPlayer().apply {
                    setDataSource(path)
                    prepare()
                    start()
                    setOnCompletionListener { stopPlayback() }
                }
            }.onSuccess {
                player = it
                isPlaying = true
            }.onFailure {
                Toast.makeText(context, "播放失败：${it.message}", Toast.LENGTH_SHORT).show()
            }
        },
        modifier = Modifier.fillMaxWidth(),
        containerColor = if (isPlaying) scheme.primaryContainer else scheme.surfaceContainerLow,
        borderColor = if (isPlaying) scheme.primary else scheme.outlineVariant,
        borderWidth = if (isPlaying) PicaStroke.Focus else PicaStroke.Hairline
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = PicaSpace.md, vertical = PicaSpace.sm + 2.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Icon(
                imageVector = if (isPlaying) Icons.Default.Stop else Icons.Default.PlayArrow,
                contentDescription = null,
                tint = scheme.primary,
                modifier = Modifier.size(18.dp)
            )
            Spacer(modifier = Modifier.width(PicaSpace.sm))
            Text(
                text = if (isPlaying) "正在播放录下的原声" else "播放语音速记录音（低保真）",
                style = PicaType.Meta,
                color = if (isPlaying) scheme.onPrimaryContainer else scheme.onSurface
            )
        }
    }
}
