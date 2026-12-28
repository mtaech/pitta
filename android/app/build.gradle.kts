import java.io.FileInputStream
import java.util.Properties

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
    alias(libs.plugins.google.devtools.ksp)
}

// ---------------------------------------------------------------------------
// release 签名
//
// 仓库根目录放 keystore.properties（不进 git）就会用它签名：
//   storeFile=keystore/pica-release.jks
//   storePassword=...
//   keyAlias=pica
//   keyPassword=...
// 没配的时候退回 debug 签名，保证 clone 下来直接能出 release 包。
// ⚠️ keystore 丢了就再也签不出能覆盖安装的同名包，记得备份。
// ---------------------------------------------------------------------------
val keystorePropertiesFile = rootProject.file("keystore.properties")
val keystoreProperties = Properties().apply {
    if (keystorePropertiesFile.isFile) {
        FileInputStream(keystorePropertiesFile).use { load(it) }
    }
}
val hasReleaseKeystore = keystorePropertiesFile.isFile &&
    keystoreProperties.getProperty("storeFile")
        ?.let { rootProject.file(it).isFile } == true

// ---------------------------------------------------------------------------
// PlumeWire 后端服务环境配置（支持 plume.properties / local.properties）
// ---------------------------------------------------------------------------
val plumePropertiesFile = rootProject.file("plume.properties")
val plumeProperties = Properties().apply {
    if (plumePropertiesFile.isFile) {
        FileInputStream(plumePropertiesFile).use { load(it) }
    } else {
        val localPropertiesFile = rootProject.file("local.properties")
        if (localPropertiesFile.isFile) {
            FileInputStream(localPropertiesFile).use { load(it) }
        }
    }
}
val plumeDebugBaseUrl = plumeProperties.getProperty("PLUME_API_BASE_URL_DEBUG") ?: "http://10.0.2.2:3000/"
val plumeReleaseBaseUrl = plumeProperties.getProperty("PLUME_API_BASE_URL_RELEASE") ?: plumeDebugBaseUrl
val plumeToken = plumeProperties.getProperty("PLUME_API_TOKEN") ?: ""
val tiandituTk = plumeProperties.getProperty("TIANDITU_TK") ?: ""
val mediaOssBaseUrl = (plumeProperties.getProperty("MEDIA_OSS_BASE_URL") ?: "").trim().trimEnd('/')
val asrModelUrl = (plumeProperties.getProperty("ASR_MODEL_URL") ?: "").trim().ifEmpty {
    if (mediaOssBaseUrl.isNotEmpty()) "$mediaOssBaseUrl/models/sensevoice-small/model.int8.onnx" else ""
}

// ---------------------------------------------------------------------------
// 端侧语音识别模型不再打进 APK
//
// SenseVoice-small（约 228 MiB）首次使用语音速记时从 OSS 下载到 filesDir/sensevoice/，
// 只有 316KB 的词表跟着 App 打包（assets/sensevoice/tokens.txt）。
// 地址 / 字节数 / MD5 见 app/src/main/java/cn/cyber_nest/pica/core/voice/AsrModelStore.kt。
// ---------------------------------------------------------------------------

android {
    namespace = "cn.cyber_nest.pica"
    compileSdk {
        version = release(37) {
            minorApiLevel = 1
        }
    }

    defaultConfig {
        applicationId = "cn.cyber_nest.pica"
        minSdk = 29
        targetSdk = 37
        versionCode = 1
        versionName = "1.0"

        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        buildConfigField("String", "TIANDITU_TK", "\"$tiandituTk\"")
        buildConfigField("String", "MEDIA_OSS_BASE_URL", "\"$mediaOssBaseUrl\"")
        buildConfigField("String", "ASR_MODEL_URL", "\"$asrModelUrl\"")

        ndk {
            // 默认只保留 64 位 ARM，避免把四套推理运行时打进 APK；
            // 需要跑 x86_64 模拟器时：-Ppica.abisfilters=arm64-v8a,x86_64
            abiFilters += ((findProperty("pica.abisfilters") as String?) ?: "arm64-v8a")
                .split(",")
                .map { it.trim() }
                .filter { it.isNotEmpty() }
        }
    }

    signingConfigs {
        if (hasReleaseKeystore) {
            create("release") {
                storeFile = rootProject.file(keystoreProperties.getProperty("storeFile"))
                storePassword = keystoreProperties.getProperty("storePassword")
                keyAlias = keystoreProperties.getProperty("keyAlias")
                keyPassword = keystoreProperties.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        debug {
            buildConfigField("String", "PLUME_API_BASE_URL", "\"$plumeDebugBaseUrl\"")
            buildConfigField("String", "PLUME_API_TOKEN", "\"$plumeToken\"")
            // debug 包也用 release 签名：这样 adb install -r 能原地覆盖（保留已下载的 228MB
            // 语音模型），并且 debug 包可调试（run-as / DEBUG_ASR 自检）——排查真机问题用。
            // 没有 keystore.properties 时退回 Android 默认 debug 签名。
            if (hasReleaseKeystore) {
                signingConfig = signingConfigs.getByName("release")
            }
        }
        release {
            buildConfigField("String", "PLUME_API_BASE_URL", "\"$plumeReleaseBaseUrl\"")
            buildConfigField("String", "PLUME_API_TOKEN", "\"$plumeToken\"")
            // R8：dex 从 ~81MiB 掉到 ~5MiB（见 .agent/voice-asr.md §15）
            optimization {
                enable = true
                // sherpa-onnx 的 JNI 按字段名反射读配置类，必须整包 keep
                // （否则真机报 "failed to get field Id for decodingmethod"）
                keepRules {
                    files.add(file("proguard-rules.pro"))
                }
            }
            signingConfig = if (hasReleaseKeystore) {
                signingConfigs.getByName("release")
            } else {
                signingConfigs.getByName("debug")
            }
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_11
        targetCompatibility = JavaVersion.VERSION_11
    }
    buildFeatures {
        compose = true
        buildConfig = true
    }

    packaging {
        jniLibs {
            // sherpa-onnx AAR 与 onnxruntime-android 均含 libonnxruntime.so，
            // 统一保留 onnxruntime-android 提供的完整运行时，避免合并冲突。
            pickFirsts += "**/libonnxruntime.so"
        }
    }

}

dependencies {
    // BirdTrace-FastViT-MA36-10K 端侧识鸟推理运行时（写在 sherpa-onnx 前，优先采用其完整 libonnxruntime.so）
    implementation(libs.onnxruntime.android)
    // 端侧 ONNX 语音识别运行时（sherpa-onnx 官方 Android AAR，见 app/libs/）
    implementation("com.k2fsa.sherpa.onnx:sherpa-onnx:1.13.8@aar")

    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.accompanist.permissions)
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.camera.camera2)
    implementation(libs.androidx.camera.core)
    implementation(libs.androidx.camera.lifecycle)
    implementation(libs.androidx.camera.view)
    implementation(libs.androidx.compose.adaptive)
    implementation(libs.androidx.compose.adaptive.layout)
    implementation(libs.androidx.compose.adaptive.navigation3)
    implementation(libs.androidx.compose.material.icons.core)
    implementation(libs.androidx.compose.material.icons.extended)
    implementation(libs.androidx.compose.material3)
    implementation(libs.androidx.compose.ui)
    implementation(libs.androidx.compose.ui.graphics)
    implementation(libs.androidx.compose.ui.tooling.preview)
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.lifecycle.runtime.compose)
    implementation(libs.androidx.lifecycle.runtime.ktx)
    implementation(libs.androidx.lifecycle.viewmodel.compose)
    implementation(libs.androidx.lifecycle.viewmodel.navigation3)
    implementation(libs.androidx.navigation3.runtime)
    implementation(libs.androidx.navigation3.ui)
    implementation(libs.androidx.room.ktx)
    implementation(libs.androidx.room.runtime)
    implementation(libs.coil.compose)
    implementation(libs.kotlinx.coroutines.android)
    implementation(libs.kotlinx.coroutines.core)
    implementation(libs.logging.interceptor)
    implementation(libs.material)
    implementation(libs.okhttp)
    implementation(libs.koin.android)
    implementation(libs.koin.androidx.compose)
    implementation(libs.androidx.media3.exoplayer)
    implementation(libs.androidx.media3.session)
    implementation(libs.maplibre.android)
    testImplementation(libs.androidx.core)
    testImplementation(libs.androidx.junit)
    testImplementation(libs.junit)
    testImplementation(libs.kotlinx.coroutines.test)
    // 语音模型下载器的 JVM 单测（Range 续传 / 校验）
    testImplementation(libs.mockwebserver)
    // 单元测试里用真正的 org.json（Android 桩实现会抛 "not mocked"）
    testImplementation(libs.org.json)
    androidTestImplementation(platform(libs.androidx.compose.bom))
    androidTestImplementation(libs.androidx.compose.ui.test.junit4)
    androidTestImplementation(libs.androidx.espresso.core)
    androidTestImplementation(libs.androidx.junit)
    androidTestImplementation(libs.androidx.runner)
    debugImplementation(libs.androidx.compose.ui.test.manifest)
    debugImplementation(libs.androidx.compose.ui.tooling)
    "ksp"(libs.androidx.room.compiler)
}