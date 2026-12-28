package cn.cyber_nest.pica.core.birdtrace

import android.content.Context
import android.net.Uri
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import okhttp3.Request
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedReader
import java.io.File
import java.io.FilterInputStream
import java.io.IOException
import java.io.InputStream
import java.io.InputStreamReader
import java.io.PushbackInputStream
import java.security.DigestInputStream
import java.security.MessageDigest
import java.util.Locale
import java.util.concurrent.TimeUnit
import java.util.zip.ZipInputStream

/**
 * BirdTrace-FastViT-MA36-10K 单条类别元数据（来自 assets/birdtrace/labels.tsv）。
 */
data class BirdTraceLabel(
    val index: Int,
    val latinName: String,
    val enName: String,
    val zhName: String,
    val inChina: Boolean,
    val hybrid: Boolean,
    val countries: Set<String> = emptySet()
) {
    val displayName: String
        get() = zhName.ifBlank { enName.ifBlank { latinName } }
}

/**
 * 国家/地区候选项（来自 assets/birdtrace/countries.tsv，与 desktop/region.rs 同源）。
 */
data class BirdTraceCountryOption(
    val code: String,
    val zhName: String,
    val enName: String
) {
    val displayLabel: String
        get() = when (code) {
            BirdTraceClassifier.GLOBAL_COUNTRY_CODE -> "全球（不限地区）"
            BirdTraceClassifier.CHINA_COUNTRY_CODE -> "中国 (CN)"
            else -> "$zhName ($code)"
        }
}

data class BirdTraceRegistryRelease(
    val version: String,
    val archive: String,
    val downloadUrl: String,
    val archiveSizeBytes: Long,
    val archiveSha256: String,
    val modelFilePath: String,
    val modelSizeBytes: Long,
    val modelSha256: String
)

/**
 * BirdTrace-FastViT-MA36-10K 模型资产管理。
 *
 * 模型权重（birdtrace.onnx，约 213 MiB，CC BY-NC 4.0）不打进 APK：
 * 1. 优先读取私有目录 `filesDir/birdtrace/birdtrace.onnx`；
 * 2. 若不存在，自动回退读取外部应用目录 `Android/data/cn.cyber_nest.pica/files/birdtrace/birdtrace.onnx`
 *    （支持 `adb push` 直接推入，无需重复拷贝）；
 * 3. 也支持从与桌面端 Pitta 共用的 `registry.json` 在线下载 `.pp` 并流式解包，或通过文件选择器导入 `.onnx` / `.pp`。
 */
object BirdTraceModelStore {

    const val PLUGIN_ID = "pitta.classifier.birdtrace"
    const val TARGET_ANDROID = "android"
    const val DEFAULT_REGISTRY_URL =
        "https://github.com/mtaech/nest/releases/download/models-v1/registry.json"

    const val DIR_NAME = "birdtrace"
    const val MODEL_FILE_NAME = "birdtrace.onnx"
    const val LABELS_ASSET_PATH = "birdtrace/labels.tsv"
    const val COUNTRIES_ASSET_PATH = "birdtrace/countries.tsv"
    const val MIN_VALID_BYTES = 50L * 1024 * 1024 // 正常 FP32/INT8 权重至少 > 50 MiB

    private val defaultHttpClient: OkHttpClient by lazy {
        OkHttpClient.Builder()
            .connectTimeout(15, TimeUnit.SECONDS)
            .readTimeout(30, TimeUnit.SECONDS)
            .callTimeout(0, TimeUnit.MILLISECONDS)
            .retryOnConnectionFailure(true)
            .build()
    }

    fun internalModelFile(context: Context): File =
        File(File(context.filesDir, DIR_NAME), MODEL_FILE_NAME)

    fun externalModelFile(context: Context): File? =
        context.getExternalFilesDir(null)?.let { File(File(it, DIR_NAME), MODEL_FILE_NAME) }

    /** 返回当前可用的模型文件（优先私有目录，其次外部目录）；均不存在返回 null */
    fun resolveUsableModelFile(context: Context): File? {
        val internal = internalModelFile(context)
        if (internal.isFile && internal.length() >= MIN_VALID_BYTES) return internal
        val external = externalModelFile(context)
        if (external != null && external.isFile && external.length() >= MIN_VALID_BYTES) return external
        return null
    }

    fun isModelReady(context: Context): Boolean = resolveUsableModelFile(context) != null

    /** 解析与桌面端 Pitta 共用的 `registry.json`，选出适配 `android` 的最高 SemVer `birdtrace` 发布版本。 */
    fun parseRegistryRelease(
        registryJson: String,
        fallbackBaseUrl: String? = null
    ): BirdTraceRegistryRelease? {
        val root = JSONObject(registryJson)
        val mirrors = jsonStringList(root.optJSONArray("mirrors"))
        val plugins = root.optJSONArray("plugins") ?: return null
        var matchedPlugin: JSONObject? = null
        for (i in 0 until plugins.length()) {
            val obj = plugins.optJSONObject(i) ?: continue
            if (obj.optString("id") == PLUGIN_ID && containsAndroidTarget(obj.optJSONArray("targets"))) {
                matchedPlugin = obj
                break
            }
        }
        val plugin = matchedPlugin ?: return null
        val releases = plugin.optJSONArray("releases") ?: return null

        var bestRelease: JSONObject? = null
        var bestVer: ParsedSemVer? = null
        for (i in 0 until releases.length()) {
            val rel = releases.optJSONObject(i) ?: continue
            val verStr = rel.optString("version").trim()
            val archive = rel.optString("archive").trim()
            if (verStr.isEmpty() || archive.isEmpty()) continue
            val relTargets = rel.optJSONArray("targets")
            if (relTargets != null && relTargets.length() > 0 && !containsAndroidTarget(relTargets)) {
                continue
            }
            val parsed = parseSemVer(verStr) ?: continue
            if (bestVer == null || parsed > bestVer) {
                bestVer = parsed
                bestRelease = rel
            }
        }
        val chosen = bestRelease ?: return null
        val archive = chosen.optString("archive").trim()
        val downloadUrl = resolveArchiveUrl(archive, mirrors, fallbackBaseUrl) ?: return null

        var modelPath = ""
        var modelSize = 0L
        var modelSha = ""
        val files = chosen.optJSONArray("files")
        if (files != null) {
            for (i in 0 until files.length()) {
                val f = files.optJSONObject(i) ?: continue
                val norm = f.optString("path").replace('\\', '/').trimStart('/')
                if (norm == MODEL_FILE_NAME || norm.endsWith("/$MODEL_FILE_NAME")) {
                    modelPath = norm
                    modelSize = f.optLong("sizeBytes", 0L)
                    modelSha = f.optString("sha256").trim()
                    break
                }
            }
        }

        return BirdTraceRegistryRelease(
            version = chosen.optString("version").trim(),
            archive = archive,
            downloadUrl = downloadUrl,
            archiveSizeBytes = chosen.optLong("sizeBytes", 0L),
            archiveSha256 = chosen.optString("sha256").trim(),
            modelFilePath = modelPath,
            modelSizeBytes = modelSize,
            modelSha256 = modelSha
        )
    }

    /** 从任意输入流安装 `birdtrace.onnx`（自动识别 ZIP/`.pp` 插件包并流式提取，也兼容裸 `.onnx`）。 */
    fun importModelFromStream(
        targetDir: File,
        input: InputStream,
        expectedModelSha256: String? = null,
        minValidBytes: Long = MIN_VALID_BYTES
    ): File {
        if (!targetDir.isDirectory && !targetDir.mkdirs()) {
            error("无法创建模型目录：${targetDir.absolutePath}")
        }
        val pb = PushbackInputStream(input, 4)
        val header = ByteArray(4)
        var nRead = 0
        while (nRead < 4) {
            val r = pb.read(header, nRead, 4 - nRead)
            if (r < 0) break
            nRead += r
        }
        if (nRead > 0) {
            pb.unread(header, 0, nRead)
        }
        val isZip = nRead == 4 &&
            header[0] == 0x50.toByte() &&
            header[1] == 0x4B.toByte() &&
            header[2] == 0x03.toByte() &&
            header[3] == 0x04.toByte()

        val target = File(targetDir, MODEL_FILE_NAME)
        val tmp = File(targetDir, "$MODEL_FILE_NAME.part")
        if (isZip) {
            val zis = ZipInputStream(pb)
            while (true) {
                val entry = zis.nextEntry ?: break
                val norm = entry.name.replace('\\', '/').trimStart('/')
                if (norm.split('/').any { it == ".." }) {
                    error("插件包包含非法路径：${entry.name}")
                }
                if (!entry.isDirectory && (norm == MODEL_FILE_NAME || norm.endsWith("/$MODEL_FILE_NAME"))) {
                    return writeVerifiedTempFile(
                        stream = zis,
                        tmp = tmp,
                        target = target,
                        expectedSha256 = expectedModelSha256,
                        minValidBytes = minValidBytes
                    )
                }
            }
            error("插件包中未找到 $MODEL_FILE_NAME")
        }
        return writeVerifiedTempFile(
            stream = pb,
            tmp = tmp,
            target = target,
            expectedSha256 = expectedModelSha256,
            minValidBytes = minValidBytes
        )
    }

    /** 从系统文件选择器导入本地 `.onnx` 或 `.pp` 插件包到私有目录。 */
    suspend fun importModelFromUri(context: Context, uri: Uri): Result<File> =
        withContext(Dispatchers.IO) {
            runCatching {
                val targetDir = File(context.filesDir, DIR_NAME)
                context.contentResolver.openInputStream(uri)?.use { input ->
                    importModelFromStream(targetDir, input)
                } ?: error("无法打开所选文件")
            }
        }

    /** 从共享 `registry.json` 拉取最新兼容版本并流式解包/校验安装到本地目录。 */
    suspend fun downloadFromRegistry(
        targetDir: File,
        registryUrl: String = DEFAULT_REGISTRY_URL,
        client: OkHttpClient = defaultHttpClient,
        minValidBytes: Long = MIN_VALID_BYTES,
        onProgress: (receivedBytes: Long, totalBytes: Long) -> Unit = { _, _ -> }
    ): Result<File> = withContext(Dispatchers.IO) {
        runCatching {
            val regReq = Request.Builder().url(registryUrl).get().build()
            val release = client.newCall(regReq).execute().use { resp ->
                if (!resp.isSuccessful) {
                    error("拉取插件索引失败（HTTP ${resp.code}）")
                }
                val body = resp.body?.string().orEmpty()
                parseRegistryRelease(body, fallbackBaseUrl = registryUrl)
                    ?: error("索引中未找到适用于 Android 的 BirdTrace 模型发布项")
            }

            val dlReq = Request.Builder().url(release.downloadUrl).get().build()
            client.newCall(dlReq).execute().use { resp ->
                if (!resp.isSuccessful) {
                    error("下载模型包失败（HTTP ${resp.code}）")
                }
                val body = resp.body ?: error("模型下载响应体为空")
                val totalBytes = body.contentLength().takeIf { it > 0L } ?: release.archiveSizeBytes
                val archiveDigest = MessageDigest.getInstance("SHA-256")
                val trackedStream = CountingDigestInputStream(
                    input = DigestInputStream(body.byteStream(), archiveDigest),
                    totalBytes = totalBytes,
                    onProgress = onProgress
                )
                val installed = importModelFromStream(
                    targetDir = targetDir,
                    input = trackedStream,
                    expectedModelSha256 = release.modelSha256.ifBlank { null },
                    minValidBytes = minValidBytes
                )
                try {
                    val tailBuf = ByteArray(16 * 1024)
                    while (trackedStream.read(tailBuf) >= 0) {
                        // Drain remaining ZIP central-directory/trailing bytes to complete full archive SHA-256.
                    }
                    if (release.archiveSha256.isNotBlank()) {
                        val actualArchiveSha = hexLower(archiveDigest.digest())
                        if (!actualArchiveSha.equals(release.archiveSha256, ignoreCase = true)) {
                            error("插件包 SHA-256 校验失败（期望 ${release.archiveSha256}，实际 $actualArchiveSha）")
                        }
                    }
                } catch (e: Throwable) {
                    installed.delete()
                    throw e
                }
                installed
            }
        }
    }

    /** Android 便捷重载：下载到应用私有 `filesDir/birdtrace/` 目录。 */
    suspend fun downloadFromRegistry(
        context: Context,
        registryUrl: String = DEFAULT_REGISTRY_URL,
        onProgress: (receivedBytes: Long, totalBytes: Long) -> Unit = { _, _ -> }
    ): Result<File> = downloadFromRegistry(
        targetDir = File(context.filesDir, DIR_NAME),
        registryUrl = registryUrl,
        onProgress = onProgress
    )

    private fun writeVerifiedTempFile(
        stream: InputStream,
        tmp: File,
        target: File,
        expectedSha256: String?,
        minValidBytes: Long
    ): File {
        try {
            val digest = MessageDigest.getInstance("SHA-256")
            val buf = ByteArray(256 * 1024)
            tmp.outputStream().use { out ->
                while (true) {
                    val n = stream.read(buf)
                    if (n < 0) break
                    if (n > 0) {
                        digest.update(buf, 0, n)
                        out.write(buf, 0, n)
                    }
                }
            }
            val actualBytes = tmp.length()
            if (actualBytes < minValidBytes) {
                error("文件体积过小（${actualBytes / (1024 * 1024)} MiB），请确认模型包完整性")
            }
            if (!expectedSha256.isNullOrBlank()) {
                val actualSha = hexLower(digest.digest())
                if (!actualSha.equals(expectedSha256.trim(), ignoreCase = true)) {
                    error("模型文件 SHA-256 校验失败（期望 $expectedSha256，实际 $actualSha）")
                }
            }
            if (target.exists() && !target.delete()) {
                throw IOException("无法替换已有模型文件")
            }
            if (!tmp.renameTo(target)) {
                throw IOException("模型写入失败")
            }
            return target
        } catch (e: Throwable) {
            tmp.delete()
            throw e
        }
    }

    private class CountingDigestInputStream(
        input: InputStream,
        private val totalBytes: Long,
        private val onProgress: (Long, Long) -> Unit
    ) : FilterInputStream(input) {
        private var received = 0L
        private var lastReported = -1L

        override fun read(): Int {
            val b = super.read()
            if (b >= 0) advance(1L)
            return b
        }

        override fun read(b: ByteArray, off: Int, len: Int): Int {
            val n = super.read(b, off, len)
            if (n > 0) advance(n.toLong())
            return n
        }

        private fun advance(delta: Long) {
            received += delta
            if (lastReported < 0L || received - lastReported >= 64 * 1024 || (totalBytes > 0L && received >= totalBytes)) {
                lastReported = received
                onProgress(received, totalBytes)
            }
        }
    }

    private data class ParsedSemVer(
        val major: Int,
        val minor: Int,
        val patch: Int,
        val preRelease: String
    ) : Comparable<ParsedSemVer> {
        override fun compareTo(other: ParsedSemVer): Int {
            if (major != other.major) return major.compareTo(other.major)
            if (minor != other.minor) return minor.compareTo(other.minor)
            if (patch != other.patch) return patch.compareTo(other.patch)
            if (preRelease.isEmpty() && other.preRelease.isNotEmpty()) return 1
            if (preRelease.isNotEmpty() && other.preRelease.isEmpty()) return -1
            return preRelease.compareTo(other.preRelease)
        }
    }

    private fun parseSemVer(raw: String): ParsedSemVer? {
        val coreAndPre = raw.trim().removePrefix("v").substringBefore('+')
        val dashIdx = coreAndPre.indexOf('-')
        val core = if (dashIdx >= 0) coreAndPre.substring(0, dashIdx) else coreAndPre
        val pre = if (dashIdx >= 0) coreAndPre.substring(dashIdx + 1) else ""
        val parts = core.split('.')
        if (parts.size != 3) return null
        val maj = parts[0].toIntOrNull() ?: return null
        val min = parts[1].toIntOrNull() ?: return null
        val pat = parts[2].toIntOrNull() ?: return null
        return ParsedSemVer(maj, min, pat, pre)
    }

    private fun jsonStringList(arr: JSONArray?): List<String> {
        if (arr == null) return emptyList()
        val out = ArrayList<String>(arr.length())
        for (i in 0 until arr.length()) {
            val v = arr.optString(i).trim()
            if (v.isNotEmpty()) out.add(v)
        }
        return out
    }

    private fun containsAndroidTarget(arr: JSONArray?): Boolean =
        jsonStringList(arr).any { it.equals(TARGET_ANDROID, ignoreCase = true) }

    private fun resolveArchiveUrl(
        archive: String,
        mirrors: List<String>,
        fallbackBaseUrl: String?
    ): String? {
        if (archive.startsWith("http://") || archive.startsWith("https://")) {
            return archive
        }
        val base = mirrors.firstOrNull { it.isNotBlank() }
            ?: fallbackBaseUrl
                ?.trim()
                ?.takeIf { it.startsWith("http://") || it.startsWith("https://") }
                ?.substringBeforeLast('/')
                ?.let { "$it/" }
            ?: return null
        return base.trimEnd('/') + "/" + archive.trimStart('/')
    }

    private fun hexLower(bytes: ByteArray): String {
        val sb = StringBuilder(bytes.size * 2)
        for (b in bytes) {
            sb.append(String.format(Locale.US, "%02x", b.toInt() and 0xff))
        }
        return sb.toString()
    }

    fun loadLabels(context: Context): List<BirdTraceLabel> {
        context.assets.open(LABELS_ASSET_PATH).use { stream ->
            return parseLabelsTsv(BufferedReader(InputStreamReader(stream, Charsets.UTF_8)).readLines())
        }
    }

    fun loadCountries(context: Context): List<BirdTraceCountryOption> {
        return runCatching {
            context.assets.open(COUNTRIES_ASSET_PATH).use { stream ->
                parseCountriesTsv(BufferedReader(InputStreamReader(stream, Charsets.UTF_8)).readLines())
            }
        }.getOrElse {
            listOf(
                BirdTraceCountryOption(BirdTraceClassifier.CHINA_COUNTRY_CODE, "中国", "China"),
                BirdTraceCountryOption(BirdTraceClassifier.GLOBAL_COUNTRY_CODE, "全球（不限地区）", "Global / Worldwide")
            )
        }
    }

    internal fun parseLabelsTsv(lines: List<String>): List<BirdTraceLabel> {
        val out = ArrayList<BirdTraceLabel>(lines.size)
        lines.forEachIndexed { index, raw ->
            if (raw.isEmpty() && index == lines.lastIndex) return@forEachIndexed
            val parts = raw.split('\t')
            val countriesRaw = parts.getOrNull(5).orEmpty().trim()
            val countries = if (countriesRaw.isEmpty()) {
                emptySet()
            } else {
                countriesRaw.split(',').mapNotNull { it.trim().uppercase().takeIf(String::isNotEmpty) }.toSet()
            }
            out.add(
                BirdTraceLabel(
                    index = index,
                    latinName = parts.getOrNull(0).orEmpty().trim(),
                    enName = parts.getOrNull(1).orEmpty().trim(),
                    zhName = parts.getOrNull(2).orEmpty().trim(),
                    inChina = parts.getOrNull(3)?.trim() == "1",
                    hybrid = parts.getOrNull(4)?.trim() == "1",
                    countries = countries
                )
            )
        }
        return out
    }

    internal fun parseCountriesTsv(lines: List<String>): List<BirdTraceCountryOption> {
        val out = ArrayList<BirdTraceCountryOption>(lines.size)
        for (raw in lines) {
            if (raw.isBlank()) continue
            val parts = raw.split('\t')
            val code = parts.getOrNull(0).orEmpty().trim().uppercase()
            if (code.isEmpty()) continue
            val zh = parts.getOrNull(1).orEmpty().trim()
            val en = parts.getOrNull(2).orEmpty().trim()
            out.add(BirdTraceCountryOption(code = code, zhName = zh.ifBlank { code }, enName = en))
        }
        return out
    }
}
