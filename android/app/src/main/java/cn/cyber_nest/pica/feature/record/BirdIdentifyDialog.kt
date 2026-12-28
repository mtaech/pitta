package cn.cyber_nest.pica.feature.record

import android.net.Uri
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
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
import androidx.compose.material.icons.filled.AutoStories
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.filled.FolderOpen
import androidx.compose.material.icons.filled.PhotoCamera
import androidx.compose.material.icons.filled.PhotoLibrary
import androidx.compose.material.icons.filled.Search
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import coil.compose.AsyncImage
import cn.cyber_nest.pica.core.birdtrace.BirdTraceCandidate
import cn.cyber_nest.pica.core.birdtrace.BirdTraceClassifier
import cn.cyber_nest.pica.core.birdtrace.BirdTraceCountryOption
import cn.cyber_nest.pica.core.birdtrace.BirdTraceModelStore
import cn.cyber_nest.pica.core.birdtrace.BirdTraceResult
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.media.PhotoAttachmentStore
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.component.picaDialogMaxHeight
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner2
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaType
import kotlinx.coroutines.launch
import java.util.Locale

/**
 * 端侧离线拍照 / 相册识鸟浮层（BirdTrace-FastViT-MA36-10K）。
 *
 * - 支持现场拍照（复用 CameraCaptureDialog）与系统相册选图；
 * - 全程在端侧 ONNX Runtime 完成推理，无需联网；
 * - 识别结果支持一键「记入目击（附带本照片）」或「查看图鉴」。
 */
@Composable
fun BirdIdentifyDialog(
    allSpecies: List<BirdSpeciesEntity>,
    onDismiss: () -> Unit,
    onRecordSpecies: (species: BirdSpeciesEntity, retainedPhotoUri: String?) -> Unit,
    onViewSpecies: (species: BirdSpeciesEntity) -> Unit
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val scheme = MaterialTheme.colorScheme

    var modelReady by remember { mutableStateOf(BirdTraceModelStore.isModelReady(context)) }
    var importingModel by remember { mutableStateOf(false) }
    var downloadingModel by remember { mutableStateOf(false) }
    var downloadProgress by remember { mutableStateOf<Pair<Long, Long>?>(null) }
    val countryOptions = remember(context) { BirdTraceModelStore.loadCountries(context) }
    var selectedCountry by remember { mutableStateOf(BirdTraceClassifier.CHINA_COUNTRY_CODE) }
    var showCountryPicker by remember { mutableStateOf(false) }

    var showCamera by remember { mutableStateOf(false) }
    var currentImageUri by remember { mutableStateOf<Uri?>(null) }
    var isClassifying by remember { mutableStateOf(false) }
    var result by remember { mutableStateOf<BirdTraceResult?>(null) }
    var errorMsg by remember { mutableStateOf<String?>(null) }

    val selectedCountryOption = remember(selectedCountry, countryOptions) {
        countryOptions.firstOrNull { it.code == selectedCountry }
    }

    // 快速索引本地名录（学名与中文名）
    val speciesBySci = remember(allSpecies) {
        allSpecies.associateBy { it.scientificName.trim().lowercase(Locale.US) }
    }
    val speciesByZh = remember(allSpecies) {
        allSpecies.associateBy { it.chineseName.trim() }
    }

    fun runClassify(uri: Uri, country: String = selectedCountry) {
        currentImageUri = uri
        isClassifying = true
        errorMsg = null
        result = null
        scope.launch {
            val res = BirdTraceClassifier.classifyUri(context, uri, countryCode = country)
            isClassifying = false
            res.fold(
                onSuccess = { result = it },
                onFailure = { errorMsg = it.localizedMessage ?: "识鸟推理失败" }
            )
        }
    }

    fun selectCountry(code: String) {
        if (code != selectedCountry) {
            selectedCountry = code
            currentImageUri?.let { runClassify(it, country = code) }
        }
    }

    val photoPicker = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.PickVisualMedia()
    ) { uri ->
        if (uri != null) runClassify(uri)
    }

    val modelFilePicker = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenDocument()
    ) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        importingModel = true
        errorMsg = null
        scope.launch {
            val res = BirdTraceModelStore.importModelFromUri(context, uri)
            importingModel = false
            res.fold(
                onSuccess = {
                    modelReady = true
                    Toast.makeText(context, "BirdTrace 模型导入成功", Toast.LENGTH_SHORT).show()
                },
                onFailure = {
                    errorMsg = it.localizedMessage ?: "导入模型失败"
                }
            )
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
            color = scheme.surface,
            border = BorderStroke(PicaStroke.Hairline, scheme.outlineVariant),
            modifier = Modifier
                .fillMaxWidth(0.94f)
                .widthIn(max = 460.dp)
                .heightIn(max = picaDialogMaxHeight())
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
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = "离线识鸟",
                            style = MaterialTheme.typography.titleLarge,
                            fontWeight = FontWeight.SemiBold,
                            color = scheme.onSurface
                        )
                        Text(
                            text = "BirdTrace-FastViT-MA36 · 10,480 种",
                            style = PicaType.Meta,
                            color = scheme.outline
                        )
                    }
                    IconButton(onClick = onDismiss, modifier = Modifier.size(32.dp)) {
                        Icon(
                            imageVector = Icons.Default.Close,
                            contentDescription = "关闭",
                            tint = scheme.onSurfaceVariant,
                            modifier = Modifier.size(18.dp)
                        )
                    }
                }

                Spacer(Modifier.height(PicaSpace.md))

                if (!modelReady) {
                    // 未安装模型时的引导
                    PicaPanel(
                        modifier = Modifier.fillMaxWidth(),
                        containerColor = scheme.surfaceContainerLow,
                        contentPadding = PaddingValues(PicaSpace.md)
                    ) {
                        Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.sm)) {
                            Text(
                                text = "尚未安装端侧识鸟模型（birdtrace.onnx）",
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.SemiBold,
                                color = scheme.onSurface
                            )
                            Text(
                                text = "支持通过共享插件索引在线下载或从手机导入 birdtrace.onnx / .pp 插件包（约 213 MiB，未内置于安装包）。",
                                style = PicaType.Meta,
                                color = scheme.onSurfaceVariant
                            )
                            if (downloadingModel) {
                                val prog = downloadProgress
                                if (prog != null && prog.second > 0L) {
                                    val fraction = (prog.first.toFloat() / prog.second.toFloat()).coerceIn(0f, 1f)
                                    val gotMb = prog.first / (1024f * 1024f)
                                    val totalMb = prog.second / (1024f * 1024f)
                                    LinearProgressIndicator(
                                        progress = { fraction },
                                        modifier = Modifier.fillMaxWidth()
                                    )
                                    Text(
                                        text = String.format(Locale.US, "正在下载校验：%.1f / %.1f MiB", gotMb, totalMb),
                                        style = PicaType.Meta,
                                        color = scheme.onSurfaceVariant
                                    )
                                } else {
                                    LinearProgressIndicator(modifier = Modifier.fillMaxWidth())
                                }
                            }
                            PicaButton(
                                text = if (downloadingModel) "正在下载识鸟模型…" else "在线下载识鸟模型",
                                icon = Icons.Default.Download,
                                variant = PicaButtonVariant.Ink,
                                enabled = !downloadingModel && !importingModel,
                                onClick = {
                                    downloadingModel = true
                                    downloadProgress = null
                                    errorMsg = null
                                    scope.launch {
                                        val res = BirdTraceModelStore.downloadFromRegistry(
                                            context = context,
                                            onProgress = { received, total ->
                                                downloadProgress = received to total
                                            }
                                        )
                                        downloadingModel = false
                                        downloadProgress = null
                                        res.fold(
                                            onSuccess = {
                                                modelReady = true
                                                Toast.makeText(context, "BirdTrace 模型下载校验成功", Toast.LENGTH_SHORT).show()
                                            },
                                            onFailure = {
                                                errorMsg = it.localizedMessage ?: "下载识鸟模型失败"
                                            }
                                        )
                                    }
                                },
                                modifier = Modifier.fillMaxWidth()
                            )
                            PicaButton(
                                text = if (importingModel) "正在导入模型…" else "从手机导入 .onnx 或 .pp",
                                icon = Icons.Default.FolderOpen,
                                variant = PicaButtonVariant.Outline,
                                enabled = !importingModel && !downloadingModel,
                                onClick = { modelFilePicker.launch(arrayOf("*/*")) },
                                modifier = Modifier.fillMaxWidth()
                            )
                        }
                    }
                } else {
                    // 操作按钮栏：拍照 / 相册 + 国内优先开关
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                    ) {
                        PicaButton(
                            text = "现场拍照",
                            icon = Icons.Default.PhotoCamera,
                            variant = PicaButtonVariant.Ink,
                            enabled = !isClassifying,
                            onClick = { showCamera = true },
                            modifier = Modifier.weight(1f)
                        )
                        PicaButton(
                            text = "相册选图",
                            icon = Icons.Default.PhotoLibrary,
                            variant = PicaButtonVariant.Outline,
                            enabled = !isClassifying,
                            onClick = {
                                photoPicker.launch(
                                    PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly)
                                )
                            },
                            modifier = Modifier.weight(1f)
                        )
                    }

                    Spacer(Modifier.height(PicaSpace.sm))

                    // 识鸟国家/地区切换（中国 / 全球 / 其余国家可搜选择）
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Text(
                            text = "识鸟地区",
                            style = PicaType.Meta,
                            color = scheme.outline
                        )
                        Row(horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs)) {
                            ModeChip(
                                text = "中国",
                                selected = selectedCountry == BirdTraceClassifier.CHINA_COUNTRY_CODE,
                                onClick = { selectCountry(BirdTraceClassifier.CHINA_COUNTRY_CODE) }
                            )
                            ModeChip(
                                text = "全球",
                                selected = selectedCountry == BirdTraceClassifier.GLOBAL_COUNTRY_CODE,
                                onClick = { selectCountry(BirdTraceClassifier.GLOBAL_COUNTRY_CODE) }
                            )
                            val isOtherCountry = selectedCountry != BirdTraceClassifier.CHINA_COUNTRY_CODE &&
                                selectedCountry != BirdTraceClassifier.GLOBAL_COUNTRY_CODE
                            ModeChip(
                                text = if (isOtherCountry) {
                                    selectedCountryOption?.displayLabel ?: selectedCountry
                                } else {
                                    "其他国家…"
                                },
                                selected = isOtherCountry,
                                onClick = { showCountryPicker = true }
                            )
                        }
                    }

                    // 照片预览
                    if (currentImageUri != null) {
                        Spacer(Modifier.height(PicaSpace.md))
                        AsyncImage(
                            model = currentImageUri,
                            contentDescription = "待识别鸟类照片",
                            contentScale = ContentScale.Crop,
                            modifier = Modifier
                                .fillMaxWidth()
                                .height(190.dp)
                                .clip(PicaShapeCorner4)
                                .background(scheme.surfaceContainerLow)
                        )
                    }

                    // 推理状态
                    if (isClassifying) {
                        Spacer(Modifier.height(PicaSpace.md))
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.Center
                        ) {
                            CircularProgressIndicator(
                                modifier = Modifier.size(18.dp),
                                strokeWidth = 2.dp,
                                color = scheme.primary
                            )
                            Spacer(Modifier.width(PicaSpace.sm))
                            Text(
                                text = "端侧推理中（首次加载权重约 1–2 秒）…",
                                style = PicaType.Meta,
                                color = scheme.onSurfaceVariant
                            )
                        }
                    }

                    // 候选结果列表
                    val res = result
                    if (res != null && !isClassifying) {
                        Spacer(Modifier.height(PicaSpace.md))
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Text(
                                text = "识别结果（Top ${res.candidates.size}）",
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.SemiBold,
                                color = scheme.onSurface
                            )
                            Text(
                                text = "${res.inferenceMs} ms",
                                style = PicaType.TabularMeta,
                                color = scheme.outline
                            )
                        }
                        Spacer(Modifier.height(PicaSpace.xs))
                        HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
                        Spacer(Modifier.height(PicaSpace.xs))

                        Column(verticalArrangement = Arrangement.spacedBy(PicaSpace.sm)) {
                            res.candidates.forEachIndexed { idx, cand ->
                                val matched = speciesBySci[cand.label.latinName.lowercase(Locale.US)]
                                    ?: speciesByZh[cand.label.zhName]
                                CandidateRow(
                                    rank = idx + 1,
                                    candidate = cand,
                                    matchedLocal = matched,
                                    onViewSpecies = { matched?.let(onViewSpecies) },
                                    onRecord = {
                                        if (matched != null) {
                                            scope.launch {
                                                val retained = currentImageUri?.let { uri ->
                                                    if (uri.scheme == "file") uri.toString()
                                                    else PhotoAttachmentStore.retain(context, uri)
                                                }
                                                onRecordSpecies(matched, retained)
                                            }
                                        } else {
                                            Toast.makeText(
                                                context,
                                                "该境外/特殊种暂未收录在本地中国鸟类名录中",
                                                Toast.LENGTH_SHORT
                                            ).show()
                                        }
                                    }
                                )
                            }
                        }
                    }
                }

                if (errorMsg != null) {
                    Spacer(Modifier.height(PicaSpace.sm))
                    Text(
                        text = errorMsg!!,
                        style = PicaType.Meta,
                        color = scheme.error
                    )
                }
            }
        }
    }

    if (showCamera) {
        CameraCaptureDialog(
            onDismiss = { showCamera = false },
            onCaptured = { uriStr ->
                showCamera = false
                runClassify(Uri.parse(uriStr))
            }
        )
    }

    if (showCountryPicker) {
        CountryPickerDialog(
            options = countryOptions,
            selectedCode = selectedCountry,
            onDismiss = { showCountryPicker = false },
            onSelect = { code ->
                showCountryPicker = false
                selectCountry(code)
            }
        )
    }
}

@Composable
private fun CountryPickerDialog(
    options: List<BirdTraceCountryOption>,
    selectedCode: String,
    onDismiss: () -> Unit,
    onSelect: (String) -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    var query by remember { mutableStateOf("") }
    val filtered = remember(options, query) {
        val q = query.trim().lowercase(Locale.US)
        if (q.isEmpty()) options
        else options.filter {
            it.zhName.lowercase(Locale.US).contains(q) ||
                it.enName.lowercase(Locale.US).contains(q) ||
                it.code.lowercase(Locale.US).contains(q)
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
            color = scheme.surface,
            border = BorderStroke(PicaStroke.Hairline, scheme.outlineVariant),
            modifier = Modifier
                .fillMaxWidth(0.9f)
                .widthIn(max = 420.dp)
                .heightIn(max = picaDialogMaxHeight() * 0.85f)
        ) {
            Column(modifier = Modifier.padding(PicaSpace.md)) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text(
                        text = "选择识鸟国家/地区",
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = scheme.onSurface,
                        modifier = Modifier.weight(1f)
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
                Spacer(Modifier.height(PicaSpace.sm))
                OutlinedTextField(
                    value = query,
                    onValueChange = { query = it },
                    placeholder = { Text("搜索中文、英文或国家码（如 JP / 日本）", style = PicaType.Meta) },
                    leadingIcon = { Icon(Icons.Default.Search, contentDescription = null, modifier = Modifier.size(18.dp)) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth()
                )
                Spacer(Modifier.height(PicaSpace.sm))
                LazyColumn(
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(max = 360.dp)
                ) {
                    items(filtered, key = { it.code }) { item ->
                        val isSelected = item.code == selectedCode
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clickable { onSelect(item.code) }
                                .padding(horizontal = PicaSpace.sm, vertical = 10.dp),
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = item.displayLabel,
                                    style = MaterialTheme.typography.bodyMedium,
                                    fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Normal,
                                    color = if (isSelected) scheme.primary else scheme.onSurface
                                )
                                if (item.enName.isNotBlank()) {
                                    Text(
                                        text = item.enName,
                                        style = PicaType.Meta,
                                        color = scheme.outline
                                    )
                                }
                            }
                            if (isSelected) {
                                Icon(
                                    imageVector = Icons.Default.Check,
                                    contentDescription = "已选",
                                    tint = scheme.primary,
                                    modifier = Modifier.size(18.dp)
                                )
                            }
                        }
                        HorizontalDivider(color = scheme.outlineVariant.copy(alpha = 0.5f))
                    }
                }
            }
        }
    }
}

@Composable
private fun ModeChip(
    text: String,
    selected: Boolean,
    onClick: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    Surface(
        shape = PicaShapeCorner2,
        color = if (selected) scheme.primary.copy(alpha = 0.12f) else scheme.surfaceContainerLow,
        border = BorderStroke(
            PicaStroke.Hairline,
            if (selected) scheme.primary else scheme.outlineVariant
        ),
        modifier = Modifier.clickable(onClick = onClick)
    ) {
        Text(
            text = text,
            style = PicaType.Meta,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
            color = if (selected) scheme.primary else scheme.onSurfaceVariant,
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp)
        )
    }
}

@Composable
private fun CandidateRow(
    rank: Int,
    candidate: BirdTraceCandidate,
    matchedLocal: BirdSpeciesEntity?,
    onViewSpecies: () -> Unit,
    onRecord: () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    val pct = (candidate.confidence * 100f).coerceIn(0f, 100f)
    val pctText = String.format(Locale.US, "%.1f%%", pct)

    PicaPanel(
        modifier = Modifier.fillMaxWidth(),
        containerColor = if (rank == 1) scheme.surfaceContainerLow else scheme.surface,
        contentPadding = PaddingValues(PicaSpace.sm + 2.dp)
    ) {
        Column {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text(
                    text = "#$rank",
                    style = PicaType.TabularMeta,
                    fontWeight = FontWeight.Bold,
                    color = if (rank == 1) scheme.primary else scheme.outline,
                    modifier = Modifier.width(24.dp)
                )
                Column(modifier = Modifier.weight(1f)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            text = matchedLocal?.chineseName ?: candidate.label.displayName,
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.SemiBold,
                            color = scheme.onSurface,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                        if (!candidate.label.inChina) {
                            Spacer(Modifier.width(PicaSpace.xs))
                            PicaBadge(
                                text = "境外",
                                color = scheme.outline,
                                style = PicaBadgeStyle.Outline
                            )
                        }
                    }
                    Text(
                        text = candidate.label.latinName,
                        style = PicaType.Meta,
                        fontStyle = FontStyle.Italic,
                        color = scheme.outline,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
                Spacer(Modifier.width(PicaSpace.sm))
                Text(
                    text = pctText,
                    style = PicaType.TabularBody,
                    fontWeight = FontWeight.Bold,
                    color = if (rank == 1) scheme.primary else scheme.onSurfaceVariant
                )
            }

            Spacer(Modifier.height(PicaSpace.xs))
            LinearProgressIndicator(
                progress = { candidate.confidence.coerceIn(0f, 1f) },
                color = if (rank == 1) scheme.primary else scheme.outline,
                trackColor = scheme.surfaceContainerHighest,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(3.dp)
                    .clip(PicaShapeCorner2)
            )

            if (matchedLocal != null) {
                Spacer(Modifier.height(PicaSpace.xs + 2.dp))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs)
                ) {
                    PicaButton(
                        text = "看图鉴",
                        icon = Icons.Default.AutoStories,
                        variant = PicaButtonVariant.Outline,
                        onClick = onViewSpecies,
                        modifier = Modifier.weight(1f)
                    )
                    PicaButton(
                        text = "记入目击",
                        icon = Icons.Default.Add,
                        variant = if (rank == 1) PicaButtonVariant.Ink else PicaButtonVariant.Quiet,
                        onClick = onRecord,
                        modifier = Modifier.weight(1f)
                    )
                }
            }
        }
    }
}
