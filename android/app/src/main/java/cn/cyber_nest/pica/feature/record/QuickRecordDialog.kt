package cn.cyber_nest.pica.feature.record

import android.net.Uri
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
import androidx.compose.material.icons.filled.Clear
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.EditNote
import androidx.compose.material.icons.filled.MyLocation
import androidx.compose.material.icons.filled.PhotoCamera
import androidx.compose.material.icons.filled.Place
import androidx.compose.material.icons.filled.Remove
import androidx.compose.material.icons.filled.SwapHoriz
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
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
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.location.PicaLocation
import cn.cyber_nest.pica.core.media.PhotoAttachmentStore
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.component.PicaFormSectionHeader
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.component.PicaProtectionBadge
import cn.cyber_nest.pica.ui.component.PicaSearchBar
import cn.cyber_nest.pica.ui.component.picaDialogMaxHeight
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaType
import kotlinx.coroutines.launch
import java.util.Locale

@Composable
fun QuickRecordDialog(
    allSpecies: List<BirdSpeciesEntity>,
    currentLocation: PicaLocation?,
    onDismiss: () -> Unit,
    onConfirm: (speciesId: Int, count: Int, locationName: String?, notes: String?, photoUris: List<String>) -> Unit,
    initialSpecies: BirdSpeciesEntity? = null,
    activeTripLocation: String? = null
) {
    val scheme = MaterialTheme.colorScheme
    var searchQuery by remember { mutableStateOf("") }
    var selectedSpecies by remember { mutableStateOf<BirdSpeciesEntity?>(initialSpecies) }
    var isChangingSpecies by remember { mutableStateOf(initialSpecies == null) }
    var count by remember { mutableIntStateOf(1) }
    var locationName by remember { mutableStateOf(activeTripLocation ?: currentLocation?.locationName ?: "") }
    var notes by remember { mutableStateOf("") }
    val photoUris = remember { mutableStateListOf<String>() }
    val context = LocalContext.current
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

    val filteredSpecies = remember(searchQuery, allSpecies) {
        if (searchQuery.isBlank()) {
            emptyList()
        } else {
            val q = searchQuery.trim().lowercase()
            allSpecies.filter {
                it.chineseName.contains(q) ||
                    it.pinyin.lowercase().contains(q) ||
                    it.pinyinAbbr.lowercase().contains(q) ||
                    it.scientificName.lowercase().contains(q)
            }.take(10)
        }
    }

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
                    Text(
                        text = "随手记",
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

                // 定位状态条
                PicaPanel(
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
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier.weight(1f)
                        ) {
                            Icon(
                                imageVector = Icons.Default.MyLocation,
                                contentDescription = null,
                                tint = if (currentLocation != null) scheme.primary else scheme.outline,
                                modifier = Modifier.size(16.dp)
                            )
                            Spacer(modifier = Modifier.width(PicaSpace.sm))
                            Column {
                                if (currentLocation != null) {
                                    Text(
                                        text = String.format(
                                            Locale.US,
                                            "%.4f°N %.4f°E",
                                            currentLocation.latitude,
                                            currentLocation.longitude
                                        ),
                                        style = PicaType.TabularMeta,
                                        fontWeight = FontWeight.SemiBold,
                                        color = scheme.onSurface
                                    )
                                    Text(
                                        text = "精度 ±${String.format(Locale.US, "%.0fm", currentLocation.accuracy)}" +
                                            (currentLocation.altitude?.let { "  海拔 ${String.format(Locale.US, "%.0fm", it)}" } ?: ""),
                                        style = PicaType.TabularMeta,
                                        color = scheme.outline
                                    )
                                } else {
                                    Text(
                                        text = "定位信号采集中",
                                        style = PicaType.Meta,
                                        color = scheme.outline
                                    )
                                }
                            }
                        }

                        if (currentLocation != null && locationName.isBlank()) {
                            Text(
                                text = "填入坐标",
                                style = MaterialTheme.typography.labelMedium,
                                fontWeight = FontWeight.SemiBold,
                                color = scheme.primary,
                                modifier = Modifier
                                    .clickable {
                                        locationName = String.format(
                                            Locale.US,
                                            "%.4f°N %.4f°E",
                                            currentLocation.latitude,
                                            currentLocation.longitude
                                        )
                                    }
                                    .padding(horizontal = PicaSpace.xs, vertical = PicaSpace.xs)
                            )
                        }
                    }
                }

                Spacer(modifier = Modifier.height(PicaSpace.md))

                // 01 观测鸟种
                PicaFormSectionHeader(title = "观测鸟种", isRequired = true)
                Spacer(modifier = Modifier.height(PicaSpace.sm))

                if (selectedSpecies != null && !isChangingSpecies) {
                    SelectedSpeciesCard(
                        species = selectedSpecies!!,
                        onChangeSpecies = { isChangingSpecies = true }
                    )
                } else {
                    Column(modifier = Modifier.fillMaxWidth()) {
                        PicaSearchBar(
                            query = searchQuery,
                            onQueryChange = { searchQuery = it },
                            placeholder = "输入中文名、拼音或简拼 (如 btb)"
                        )

                        if (filteredSpecies.isNotEmpty()) {
                            Spacer(modifier = Modifier.height(PicaSpace.sm))
                            Column(
                                verticalArrangement = Arrangement.spacedBy(PicaSpace.xs),
                                modifier = Modifier.fillMaxWidth()
                            ) {
                                filteredSpecies.forEach { species ->
                                    SpeciesCandidateItem(
                                        species = species,
                                        onClick = {
                                            selectedSpecies = species
                                            isChangingSpecies = false
                                            searchQuery = ""
                                        }
                                    )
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
                                onClick = { if (count > 1) count-- },
                                enabled = count > 1,
                                modifier = Modifier.size(36.dp)
                            ) {
                                Icon(
                                    imageVector = Icons.Default.Remove,
                                    contentDescription = "减",
                                    modifier = Modifier.size(16.dp),
                                    tint = if (count > 1) scheme.onSurface else scheme.outlineVariant
                                )
                            }

                            Text(
                                text = "$count 只",
                                style = PicaType.TabularBody,
                                color = scheme.onSurface,
                                modifier = Modifier.padding(horizontal = PicaSpace.md)
                            )

                            IconButton(
                                onClick = { count++ },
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
                                modifier = Modifier.clickable { count = preset }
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
                    onValueChange = { locationName = it },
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
                    trailingIcon = {
                        if (locationName.isNotEmpty()) {
                            IconButton(onClick = { locationName = "" }, modifier = Modifier.size(28.dp)) {
                                Icon(Icons.Default.Clear, contentDescription = "清除", modifier = Modifier.size(16.dp))
                            }
                        }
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
                    if (!activeTripLocation.isNullOrBlank()) {
                        RecordTagChip(
                            label = "行程 $activeTripLocation",
                            selected = locationName == activeTripLocation
                        ) {
                            locationName = activeTripLocation
                        }
                    }
                    listOf("湿地水域", "树冠林缘", "林下灌丛", "草甸农田", "空中过境").forEach { tag ->
                        RecordTagChip(
                            label = tag,
                            selected = InputTags.contains(locationName, tag, LOCATION_TAG_SEPARATOR)
                        ) {
                            locationName = InputTags.toggle(locationName, tag, LOCATION_TAG_SEPARATOR)
                        }
                    }
                }

                Spacer(modifier = Modifier.height(PicaSpace.md))

                // 04 行为与备注
                PicaFormSectionHeader(title = "行为与备注")
                Spacer(modifier = Modifier.height(PicaSpace.sm))

                OutlinedTextField(
                    value = notes,
                    onValueChange = { notes = it },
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
                    trailingIcon = {
                        if (notes.isNotEmpty()) {
                            IconButton(onClick = { notes = "" }, modifier = Modifier.size(28.dp)) {
                                Icon(Icons.Default.Clear, contentDescription = "清除", modifier = Modifier.size(16.dp))
                            }
                        }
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
                    listOf("鸣唱", "觅食", "停栖", "飞行", "求偶", "筑巢/育雏", "幼鸟乞食").forEach { tag ->
                        RecordTagChip(
                            label = tag,
                            selected = InputTags.contains(notes, tag, NOTES_TAG_SEPARATOR)
                        ) {
                            notes = InputTags.toggle(notes, tag, NOTES_TAG_SEPARATOR)
                        }
                    }
                }

                Spacer(modifier = Modifier.height(PicaSpace.md))

                // 05 照片记录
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
                                onClick = { showCamera = true },
                                variant = PicaButtonVariant.Outline,
                                height = 32.dp
                            )
                            PicaButton(
                                text = if (photoUris.isEmpty()) "导入" else "添加",
                                icon = Icons.Default.AddPhotoAlternate,
                                onClick = {
                                    photoLauncher.launch(
                                        PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly)
                                    )
                                },
                                variant = PicaButtonVariant.Quiet,
                                height = 32.dp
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
                                        .clickable { photoUris.remove(uriStr) },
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
                        text = "取消",
                        onClick = onDismiss,
                        variant = PicaButtonVariant.Outline,
                        height = 42.dp,
                        modifier = Modifier.weight(1f)
                    )
                    PicaButton(
                        text = if (selectedSpecies != null) "保存记录" else "请选择鸟种",
                        icon = Icons.Default.Check,
                        enabled = selectedSpecies != null && !importingPhotos,
                        onClick = {
                            val species = selectedSpecies
                            if (species != null) {
                                onConfirm(
                                    species.id,
                                    count,
                                    locationName.ifBlank { null },
                                    notes.ifBlank { null },
                                    photoUris.toList()
                                )
                            }
                        },
                        variant = PicaButtonVariant.Ink,
                        height = 42.dp,
                        modifier = Modifier.weight(1.5f)
                    )
                }
            }
        }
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
}

@Composable
private fun SelectedSpeciesCard(
    species: BirdSpeciesEntity,
    onChangeSpecies: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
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
                        text = species.chineseName,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = scheme.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false)
                    )
                    Spacer(modifier = Modifier.width(PicaSpace.sm))
                    Text(
                        text = species.pinyinAbbr,
                        style = PicaType.Meta,
                        color = scheme.outline
                    )
                    if (species.protectionLevel != "常见" && species.protectionLevel.isNotBlank()) {
                        Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                        PicaProtectionBadge(level = species.protectionLevel)
                    }
                }

                Spacer(modifier = Modifier.width(PicaSpace.sm))
                PicaButton(
                    text = "更换",
                    icon = Icons.Default.SwapHoriz,
                    onClick = onChangeSpecies,
                    variant = PicaButtonVariant.Outline,
                    height = 30.dp
                )
            }

            Spacer(modifier = Modifier.height(PicaSpace.xs))
            Text(
                text = "${species.scientificName}  ${species.englishName}",
                style = PicaType.Meta,
                fontStyle = FontStyle.Italic,
                color = scheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )

            Spacer(modifier = Modifier.height(PicaSpace.xs))
            Text(
                text = "${species.orderName} › ${species.familyName}  ${species.habit.take(22)}",
                style = PicaType.Meta,
                color = scheme.primary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}

@Composable
private fun SpeciesCandidateItem(
    species: BirdSpeciesEntity,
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
                .padding(horizontal = PicaSpace.md, vertical = PicaSpace.sm)
                .fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically
        ) {
            Column(modifier = Modifier.weight(1f)) {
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
                    if (species.protectionLevel != "常见" && species.protectionLevel.isNotBlank()) {
                        Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                        PicaProtectionBadge(level = species.protectionLevel)
                    }
                }
                Spacer(modifier = Modifier.height(PicaSpace.xxs))
                Text(
                    text = "${species.scientificName}  ${species.orderName} › ${species.familyName}",
                    style = PicaType.Meta,
                    fontStyle = FontStyle.Italic,
                    color = scheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }

            Spacer(modifier = Modifier.width(PicaSpace.sm))
            Text(
                text = "选择",
                style = MaterialTheme.typography.labelMedium,
                color = scheme.primary,
                fontWeight = FontWeight.SemiBold
            )
        }
    }
}
