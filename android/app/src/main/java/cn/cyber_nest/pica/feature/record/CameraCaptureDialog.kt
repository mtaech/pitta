package cn.cyber_nest.pica.feature.record

import android.Manifest
import android.content.pm.PackageManager
import android.net.Uri
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageCapture
import androidx.camera.core.ImageCaptureException
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import cn.cyber_nest.pica.ui.theme.PicaType
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.LocalLifecycleOwner
import cn.cyber_nest.pica.core.media.PhotoAttachmentStore
import java.io.File

/**
 * 现场拍照浮层：CameraX 取景 + 快门，拍到的 JPEG 直接落进 PhotoAttachmentStore 的私有目录，
 * 回传的 URI 字符串和相册导入（retain）是同一种形状，调用方不需要区分照片从哪来。
 */
@Composable
fun CameraCaptureDialog(
    onDismiss: () -> Unit,
    onCaptured: (uri: String) -> Unit
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    var hasPermission by remember {
        mutableStateOf(
            ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) ==
                    PackageManager.PERMISSION_GRANTED
        )
    }
    var cameraFailure by remember { mutableStateOf<String?>(null) }
    var capturing by remember { mutableStateOf(false) }
    // 拍成之前不算数：中途退出要把半成品文件删掉，别在私有目录里留垃圾
    val slot = remember { CaptureSlot() }

    val permissionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission()
    ) { granted ->
        hasPermission = granted
        if (!granted) cameraFailure = "未获得相机权限，无法现场拍照"
    }

    LaunchedEffect(hasPermission) {
        if (!hasPermission && cameraFailure == null) {
            permissionLauncher.launch(Manifest.permission.CAMERA)
        }
    }

    val previewView = remember {
        PreviewView(context).apply { scaleType = PreviewView.ScaleType.FILL_CENTER }
    }
    val imageCapture = remember {
        ImageCapture.Builder()
            .setCaptureMode(ImageCapture.CAPTURE_MODE_MINIMIZE_LATENCY)
            .build()
    }

    // 相机跟着浮层走：打开时绑到当前 lifecycle，退出时解绑并回收预览
    DisposableEffect(lifecycleOwner, hasPermission) {
        if (!hasPermission) return@DisposableEffect onDispose { }
        var provider: ProcessCameraProvider? = null
        var released = false
        val future = ProcessCameraProvider.getInstance(context)
        future.addListener(
            {
                if (released) return@addListener
                try {
                    provider = future.get().also { it.unbindAll() }
                    val preview = Preview.Builder().build().apply {
                        setSurfaceProvider(previewView.surfaceProvider)
                    }
                    provider?.bindToLifecycle(
                        lifecycleOwner,
                        CameraSelector.DEFAULT_BACK_CAMERA,
                        preview,
                        imageCapture
                    )
                } catch (t: Throwable) {
                    cameraFailure = "相机启动失败：${t.message ?: "未知错误"}"
                }
            },
            ContextCompat.getMainExecutor(context)
        )
        onDispose {
            released = true
            runCatching { provider?.unbindAll() }
        }
    }

    DisposableEffect(Unit) {
        onDispose {
            slot.alive = false
            slot.file?.delete()
            slot.file = null
        }
    }

    val shutter: () -> Unit = {
        if (!capturing) {
            val file = PhotoAttachmentStore.newCaptureFile(context)
            if (file == null) {
                Toast.makeText(context, "无法创建照片文件，请检查存储空间", Toast.LENGTH_SHORT).show()
            } else {
                capturing = true
                slot.file = file
                imageCapture.takePicture(
                    ImageCapture.OutputFileOptions.Builder(file).build(),
                    ContextCompat.getMainExecutor(context),
                    object : ImageCapture.OnImageSavedCallback {
                        override fun onImageSaved(outputFileResults: ImageCapture.OutputFileResults) {
                            capturing = false
                            slot.file = null
                            if (slot.alive) {
                                onCaptured(Uri.fromFile(file).toString())
                            } else {
                                file.delete()
                            }
                        }

                        override fun onError(exception: ImageCaptureException) {
                            capturing = false
                            slot.file = null
                            file.delete()
                            if (slot.alive) {
                                Toast.makeText(
                                    context,
                                    "拍照失败：${exception.message ?: "未知错误"}",
                                    Toast.LENGTH_SHORT
                                ).show()
                            }
                        }
                    }
                )
            }
        }
    }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(
            usePlatformDefaultWidth = false,
            dismissOnBackPress = true,
            dismissOnClickOutside = false,
            decorFitsSystemWindows = false
        )
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(Color.Black)
        ) {
            val cameraReady = hasPermission && cameraFailure == null
            if (cameraReady) {
                AndroidView(
                    factory = { previewView },
                    modifier = Modifier.fillMaxSize()
                )
            } else {
                CameraUnavailablePanel(
                    message = cameraFailure ?: "正在准备相机…",
                    showRequestPermission = !hasPermission,
                    onRequestPermission = { permissionLauncher.launch(Manifest.permission.CAMERA) },
                    onDismiss = onDismiss
                )
            }

            // 天头：只留一个关闭键，取景画面尽量干净
            Row(
                modifier = Modifier
                    .align(Alignment.TopStart)
                    .fillMaxWidth()
                    .systemBarsPadding()
                    .padding(horizontal = 14.dp, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                // 取景画面明暗不可控，标签得自带底色，否则拍到亮场景时白字会糊掉
                Box(
                    modifier = Modifier
                        .clip(CircleShape)
                        .background(Color.Black.copy(alpha = 0.55f))
                        .padding(horizontal = 10.dp, vertical = 6.dp)
                ) {
                    Text(
                        text = "现场拍照",
                        style = PicaType.Meta,
                        fontWeight = FontWeight.SemiBold,
                        color = Color.White
                    )
                }
                Spacer(modifier = Modifier.weight(1f))
                IconButton(
                    onClick = onDismiss,
                    modifier = Modifier
                        .size(34.dp)
                        .clip(CircleShape)
                        .background(Color.Black.copy(alpha = 0.55f))
                ) {
                    Icon(
                        imageVector = Icons.Default.Close,
                        contentDescription = "关闭相机",
                        tint = Color.White,
                        modifier = Modifier.size(18.dp)
                    )
                }
            }

            if (cameraReady) {
                Column(
                    modifier = Modifier
                        .align(Alignment.BottomCenter)
                        .systemBarsPadding()
                        .padding(bottom = 26.dp),
                    horizontalAlignment = Alignment.CenterHorizontally
                ) {
                    Box(
                        modifier = Modifier
                            .size(72.dp)
                            .clip(CircleShape)
                            .border(3.dp, Color.White.copy(alpha = 0.9f), CircleShape)
                            .padding(7.dp)
                            .clip(CircleShape)
                            .background(if (capturing) Color.White.copy(alpha = 0.45f) else Color.White)
                            .clickable(enabled = !capturing, onClick = shutter)
                    )
                    Spacer(modifier = Modifier.height(10.dp))
                    Text(
                        text = if (capturing) "正在保存照片" else "点击快门，照片直接挂到这条记录",
                        style = PicaType.Meta,
                        color = Color.White.copy(alpha = 0.85f)
                    )
                }
            }
        }
    }
}

@Composable
private fun CameraUnavailablePanel(
    message: String,
    showRequestPermission: Boolean,
    onRequestPermission: () -> Unit,
    onDismiss: () -> Unit
) {
    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(horizontal = 32.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center
    ) {
        Text(
            text = message,
            style = MaterialTheme.typography.bodyMedium,
            color = Color.White,
            fontWeight = FontWeight.Medium
        )
        Spacer(modifier = Modifier.height(16.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            if (showRequestPermission) {
                OutlinedButton(
                    onClick = onRequestPermission,
                    border = BorderStroke(1.dp, Color.White.copy(alpha = 0.7f)),
                    colors = ButtonDefaults.outlinedButtonColors(contentColor = Color.White)
                ) {
                    Text("授予相机权限")
                }
            }
            OutlinedButton(
                onClick = onDismiss,
                border = BorderStroke(1.dp, Color.White.copy(alpha = 0.7f)),
                colors = ButtonDefaults.outlinedButtonColors(contentColor = Color.White)
            ) {
                Text("取消")
            }
        }
    }
}

/** 记录"正在拍的那张"和浮层是否还活着；只给回调与 onDispose 用，不参与 UI 刷新。 */
private class CaptureSlot {
    var file: File? = null
    var alive: Boolean = true
}
