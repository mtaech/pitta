package cn.cyber_nest.pica.feature.lifelist.ui

import android.graphics.BitmapFactory
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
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
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.Person
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Visibility
import androidx.compose.material.icons.filled.VisibilityOff
import androidx.compose.material3.Checkbox
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import cn.cyber_nest.pica.core.birdreport.CaptchaData
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.PicaType
import java.util.Base64

@Composable
fun BirdReportLoginDialog(
    initialAccount: String?,
    initialRememberAccount: Boolean,
    isLoading: Boolean,
    isCaptchaLoading: Boolean,
    captchaData: CaptchaData?,
    errorMessage: String?,
    onDismissRequest: () -> Unit,
    onFetchCaptcha: () -> Unit,
    onLogin: (account: String, password: String, vercode: String, authToken: String, rememberAccount: Boolean) -> Unit
) {
    var account by remember { mutableStateOf(initialAccount ?: "") }
    var password by remember { mutableStateOf("") }
    var vercode by remember { mutableStateOf("") }
    var rememberAccount by remember { mutableStateOf(initialRememberAccount) }
    var passwordVisible by remember { mutableStateOf(false) }

    LaunchedEffect(Unit) {
        if (captchaData == null && !isCaptchaLoading) {
            onFetchCaptcha()
        }
    }

    val captchaBitmap = remember(captchaData?.imageBase64) {
        captchaData?.imageBase64?.let { base64Str ->
            try {
                val clean = if (base64Str.contains(",")) base64Str.substringAfter(",") else base64Str
                val bytes = Base64.getDecoder().decode(clean.trim())
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
            } catch (_: Exception) {
                null
            }
        }
    }

    val scheme = MaterialTheme.colorScheme
    val semantic = PicaTheme.semantic

    Dialog(
        onDismissRequest = { if (!isLoading) onDismissRequest() },
        properties = DialogProperties(
            usePlatformDefaultWidth = false,
            dismissOnBackPress = !isLoading,
            dismissOnClickOutside = !isLoading
        )
    ) {
        Surface(
            shape = PicaShapeCorner4,
            color = scheme.surface,
            border = BorderStroke(PicaStroke.Hairline, scheme.outlineVariant),
            tonalElevation = 0.dp,
            shadowElevation = 0.dp,
            modifier = Modifier
                .fillMaxWidth(0.92f)
                .widthIn(max = 440.dp)
        ) {
            Column(modifier = Modifier.padding(PicaSpace.lg)) {
                Text(
                    text = "登录中国观鸟记录中心",
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.onSurface
                )
                Spacer(Modifier.height(PicaSpace.xs))
                Text(
                    text = "仅在本地保留凭据与名录，绝不分享上传",
                    style = PicaType.Meta,
                    color = scheme.onSurfaceVariant
                )

                Spacer(Modifier.height(PicaSpace.md))

                OutlinedTextField(
                    value = account,
                    onValueChange = { account = it },
                    label = { Text("用户名 / 手机号 / 邮箱") },
                    leadingIcon = {
                        Icon(Icons.Default.Person, contentDescription = null, Modifier.size(18.dp))
                    },
                    singleLine = true,
                    shape = PicaShapeCorner4,
                    colors = OutlinedTextFieldDefaults.colors(
                        focusedBorderColor = scheme.primary,
                        unfocusedBorderColor = scheme.outlineVariant
                    ),
                    modifier = Modifier.fillMaxWidth()
                )

                Spacer(Modifier.height(PicaSpace.sm + 2.dp))

                OutlinedTextField(
                    value = password,
                    onValueChange = { password = it },
                    label = { Text("密码") },
                    leadingIcon = {
                        Icon(Icons.Default.Lock, contentDescription = null, Modifier.size(18.dp))
                    },
                    trailingIcon = {
                        IconButton(onClick = { passwordVisible = !passwordVisible }) {
                            Icon(
                                imageVector = if (passwordVisible) Icons.Default.VisibilityOff else Icons.Default.Visibility,
                                contentDescription = if (passwordVisible) "隐藏密码" else "显示密码",
                                modifier = Modifier.size(18.dp)
                            )
                        }
                    },
                    visualTransformation = if (passwordVisible) VisualTransformation.None else PasswordVisualTransformation(),
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                    singleLine = true,
                    shape = PicaShapeCorner4,
                    colors = OutlinedTextFieldDefaults.colors(
                        focusedBorderColor = scheme.primary,
                        unfocusedBorderColor = scheme.outlineVariant
                    ),
                    modifier = Modifier.fillMaxWidth()
                )

                Spacer(Modifier.height(PicaSpace.sm + 2.dp))

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    OutlinedTextField(
                        value = vercode,
                        onValueChange = { if (it.length <= 6) vercode = it },
                        label = { Text("验证码") },
                        placeholder = { Text("4位数字") },
                        singleLine = true,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                        shape = PicaShapeCorner4,
                        colors = OutlinedTextFieldDefaults.colors(
                            focusedBorderColor = scheme.primary,
                            unfocusedBorderColor = scheme.outlineVariant
                        ),
                        modifier = Modifier.weight(1f)
                    )

                    Spacer(Modifier.width(PicaSpace.sm))

                    Surface(
                        shape = PicaShapeCorner4,
                        border = BorderStroke(PicaStroke.Hairline, scheme.outlineVariant),
                        color = scheme.surfaceContainerLow,
                        tonalElevation = 0.dp,
                        shadowElevation = 0.dp,
                        modifier = Modifier
                            .size(width = 110.dp, height = 54.dp)
                            .clickable(enabled = !isCaptchaLoading) { onFetchCaptcha() }
                    ) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier.fillMaxSize()
                        ) {
                            when {
                                isCaptchaLoading -> {
                                    CircularProgressIndicator(
                                        strokeWidth = 2.dp,
                                        modifier = Modifier.size(20.dp)
                                    )
                                }
                                captchaBitmap != null -> {
                                    Image(
                                        bitmap = captchaBitmap.asImageBitmap(),
                                        contentDescription = "验证码图片，点击刷新",
                                        contentScale = ContentScale.Fit,
                                        modifier = Modifier.fillMaxSize()
                                    )
                                }
                                else -> {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.Center
                                    ) {
                                        Icon(
                                            Icons.Default.Refresh,
                                            contentDescription = "点击获取",
                                            modifier = Modifier.size(16.dp),
                                            tint = scheme.primary
                                        )
                                        Spacer(Modifier.width(PicaSpace.xxs))
                                        Text(
                                            text = "换一张",
                                            style = PicaType.Meta,
                                            color = scheme.primary
                                        )
                                    }
                                }
                            }
                        }
                    }
                }

                Spacer(Modifier.height(PicaSpace.xs + 2.dp))

                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.clickable { rememberAccount = !rememberAccount }
                ) {
                    Checkbox(
                        checked = rememberAccount,
                        onCheckedChange = { rememberAccount = it }
                    )
                    Text(
                        text = "记住账号",
                        style = MaterialTheme.typography.bodyMedium,
                        color = scheme.onSurface
                    )
                }

                if (!errorMessage.isNullOrBlank()) {
                    Spacer(Modifier.height(PicaSpace.xs))
                    Text(
                        text = errorMessage,
                        style = PicaType.Meta,
                        color = semantic.danger,
                        fontWeight = FontWeight.Medium
                    )
                }

                Spacer(Modifier.height(PicaSpace.lg))

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                ) {
                    PicaButton(
                        text = "取消",
                        onClick = onDismissRequest,
                        enabled = !isLoading,
                        variant = PicaButtonVariant.Outline,
                        modifier = Modifier.weight(1f)
                    )
                    PicaButton(
                        text = if (isLoading) "正在登录" else "登录并同步",
                        onClick = {
                            val authTok = captchaData?.authToken ?: ""
                            onLogin(account.trim(), password.trim(), vercode.trim(), authTok, rememberAccount)
                        },
                        enabled = !isLoading && account.isNotBlank() && password.isNotBlank() && vercode.isNotBlank(),
                        variant = PicaButtonVariant.Ink,
                        modifier = Modifier.weight(1.4f)
                    )
                }
            }
        }
    }
}
