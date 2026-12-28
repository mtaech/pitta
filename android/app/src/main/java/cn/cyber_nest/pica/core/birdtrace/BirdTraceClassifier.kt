package cn.cyber_nest.pica.core.birdtrace

import ai.onnxruntime.OnnxTensor
import ai.onnxruntime.OrtEnvironment
import ai.onnxruntime.OrtSession
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.media.ExifInterface
import android.net.Uri
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import java.io.File
import java.nio.FloatBuffer
import kotlin.math.exp
import kotlin.math.min

data class BirdTraceCandidate(
    val label: BirdTraceLabel,
    val confidence: Float
)

data class BirdTraceResult(
    val candidates: List<BirdTraceCandidate>,
    val inferenceMs: Long
)

/**
 * BirdTrace-FastViT-MA36-10K 端侧 ONNX 识鸟推理引擎。
 *
 * 推理契约（与 desktop/crates/photo-recognize/src/birdtrace.rs 严格对齐）：
 * - 输入 `image`: float32 [1, 3, 384, 384] NCHW RGB，值域 [0.0, 1.0]（ONNX 图内置 ImageNet 归一化，禁止外部再归一化）
 * - 预处理：居中正方形裁剪（保持 1:1 比例不压扁鸟体）+ 双线性缩放到 384×384
 * - 输出 `visual_logits`: float32 [1, 10480]
 * - 后处理：屏蔽杂交种；按国家/地区代码施加软先验（GLOBAL 不降权；CN 对非中国鸟 -4.0f；其他 ISO 国家码对非目标国且非盲区鸟种 -4.0f），数值稳定 Softmax 取 Top-K
 */
object BirdTraceClassifier {

    const val INPUT_SIZE = 384
    const val NON_CHINA_LOGIT_PENALTY = 4.0f
    const val DEFAULT_TOP_K = 5
    const val CHINA_COUNTRY_CODE = "CN"
    const val GLOBAL_COUNTRY_CODE = "GLOBAL"

    private val mutex = Mutex()
    private var cachedPath: String? = null
    private var session: OrtSession? = null
    private var labels: List<BirdTraceLabel>? = null

    suspend fun classifyUri(
        context: Context,
        uri: Uri,
        countryCode: String = CHINA_COUNTRY_CODE,
        topK: Int = DEFAULT_TOP_K
    ): Result<BirdTraceResult> = withContext(Dispatchers.Default) {
        runCatching {
            val bitmap = decodeOrientedBitmap(context, uri)
                ?: error("无法解码所选图片")
            try {
                classifyBitmapInternal(context, bitmap, countryCode, topK)
            } finally {
                bitmap.recycle()
            }
        }
    }

    private suspend fun classifyBitmapInternal(
        context: Context,
        source: Bitmap,
        countryCode: String,
        topK: Int
    ): BirdTraceResult = mutex.withLock {
        val modelFile = BirdTraceModelStore.resolveUsableModelFile(context)
            ?: error("尚未安装 BirdTrace 识鸟模型（birdtrace.onnx）")

        val activeLabels = labels ?: BirdTraceModelStore.loadLabels(context).also { labels = it }
        val activeSession = ensureSession(modelFile)

        val startNs = System.nanoTime()
        val inputBuffer = preprocessToNchwFloatBuffer(source)
        val env = OrtEnvironment.getEnvironment()
        val inputName = activeSession.inputNames.firstOrNull() ?: "image"

        val logits: FloatArray = OnnxTensor.createTensor(
            env,
            inputBuffer,
            longArrayOf(1L, 3L, INPUT_SIZE.toLong(), INPUT_SIZE.toLong())
        ).use { tensor ->
            activeSession.run(mapOf(inputName to tensor)).use { results ->
                val raw = results[0].value
                when (raw) {
                    is Array<*> -> (raw[0] as FloatArray)
                    is FloatArray -> raw
                    else -> error("未知模型输出格式: ${raw?.javaClass?.name}")
                }
            }
        }

        val candidates = postprocessLogits(
            logits = logits,
            labels = activeLabels,
            countryCode = countryCode,
            topK = topK
        )
        val elapsedMs = (System.nanoTime() - startNs) / 1_000_000L
        BirdTraceResult(candidates = candidates, inferenceMs = elapsedMs)
    }

    private fun ensureSession(modelFile: File): OrtSession {
        val path = modelFile.absolutePath
        val existing = session
        if (existing != null && cachedPath == path) return existing

        runCatching { existing?.close() }
        val env = OrtEnvironment.getEnvironment()
        val opts = OrtSession.SessionOptions().apply {
            setIntraOpNumThreads(4)
            setOptimizationLevel(OrtSession.SessionOptions.OptLevel.ALL_OPT)
        }
        val created = env.createSession(path, opts)
        session = created
        cachedPath = path
        return created
    }

    fun release() {
        runCatching { session?.close() }
        session = null
        cachedPath = null
    }

    /**
     * 居中正方形裁剪 + 双线性缩放至 384×384 + 转为 NCHW RGB [0, 1] FloatBuffer。
     */
    private fun preprocessToNchwFloatBuffer(source: Bitmap): FloatBuffer {
        val w = source.width
        val h = source.height
        val side = min(w, h)
        val left = (w - side) / 2
        val top = (h - side) / 2

        val cropped = if (w == h) {
            source
        } else {
            Bitmap.createBitmap(source, left, top, side, side)
        }
        val scaled = if (cropped.width == INPUT_SIZE && cropped.height == INPUT_SIZE) {
            cropped
        } else {
            Bitmap.createScaledBitmap(cropped, INPUT_SIZE, INPUT_SIZE, true)
        }

        val pixels = IntArray(INPUT_SIZE * INPUT_SIZE)
        scaled.getPixels(pixels, 0, INPUT_SIZE, 0, 0, INPUT_SIZE, INPUT_SIZE)

        if (scaled !== cropped) scaled.recycle()
        if (cropped !== source) cropped.recycle()

        val planeSize = INPUT_SIZE * INPUT_SIZE
        val floats = FloatArray(3 * planeSize)
        val inv255 = 1.0f / 255.0f
        for (i in 0 until planeSize) {
            val px = pixels[i]
            floats[i] = ((px ushr 16) and 0xFF) * inv255
            floats[planeSize + i] = ((px ushr 8) and 0xFF) * inv255
            floats[2 * planeSize + i] = (px and 0xFF) * inv255
        }
        return FloatBuffer.wrap(floats)
    }

    /**
     * 兼容旧布尔参数入口（preferChina=true → "CN"，false → "GLOBAL"）。
     */
    internal fun postprocessLogits(
        logits: FloatArray,
        labels: List<BirdTraceLabel>,
        preferChina: Boolean,
        topK: Int = DEFAULT_TOP_K
    ): List<BirdTraceCandidate> = postprocessLogits(
        logits = logits,
        labels = labels,
        countryCode = if (preferChina) CHINA_COUNTRY_CODE else GLOBAL_COUNTRY_CODE,
        topK = topK
    )

    /**
     * 屏蔽杂交种 + 按国家/地区软先验惩罚 + 数值稳定 Softmax + Top-K。
     *
     * 与 desktop/crates/photo-recognize/src/birdtrace.rs 严格对齐：
     * - `GLOBAL`：不施加任何地理惩罚；
     * - `""` 或 `CN`：对 `!inChina` 施加 `-4.0f` 惩罚；
     * - 其他 ISO 国家码（如 `JP`、`US`）：仅当该鸟种具备国家分布数据且不在目标国时施加 `-4.0f` 惩罚，
     *   无分布数据的盲区鸟种恒不降权。
     */
    internal fun postprocessLogits(
        logits: FloatArray,
        labels: List<BirdTraceLabel>,
        countryCode: String = CHINA_COUNTRY_CODE,
        topK: Int = DEFAULT_TOP_K
    ): List<BirdTraceCandidate> {
        val n = min(logits.size, labels.size)
        if (n == 0) return emptyList()

        val normalizedCode = countryCode.trim().uppercase().ifEmpty { CHINA_COUNTRY_CODE }
        val isGlobal = normalizedCode == GLOBAL_COUNTRY_CODE
        val isChina = normalizedCode == CHINA_COUNTRY_CODE

        val adjusted = FloatArray(n)
        var maxLogit = Float.NEGATIVE_INFINITY
        for (i in 0 until n) {
            val lbl = labels[i]
            if (lbl.hybrid || lbl.latinName.isEmpty()) {
                adjusted[i] = Float.NEGATIVE_INFINITY
                continue
            }
            var v = logits[i]
            if (!isGlobal) {
                val penalize = if (isChina) {
                    !lbl.inChina
                } else {
                    lbl.countries.isNotEmpty() && normalizedCode !in lbl.countries
                }
                if (penalize) {
                    v -= NON_CHINA_LOGIT_PENALTY
                }
            }
            adjusted[i] = v
            if (v > maxLogit) maxLogit = v
        }
        if (maxLogit == Float.NEGATIVE_INFINITY) return emptyList()

        var sumExp = 0.0
        for (i in 0 until n) {
            val v = adjusted[i]
            if (v != Float.NEGATIVE_INFINITY) {
                sumExp += exp((v - maxLogit).toDouble())
            }
        }
        if (sumExp <= 0.0) return emptyList()

        // 轻量选 Top-K（避免对 10,480 元素全排序）
        val bestIndices = IntArray(topK) { -1 }
        val bestScores = FloatArray(topK) { Float.NEGATIVE_INFINITY }
        for (i in 0 until n) {
            val v = adjusted[i]
            if (v <= bestScores[topK - 1]) continue
            var pos = topK - 1
            while (pos > 0 && v > bestScores[pos - 1]) {
                bestScores[pos] = bestScores[pos - 1]
                bestIndices[pos] = bestIndices[pos - 1]
                pos--
            }
            bestScores[pos] = v
            bestIndices[pos] = i
        }

        val out = ArrayList<BirdTraceCandidate>(topK)
        for (k in 0 until topK) {
            val idx = bestIndices[k]
            if (idx < 0) break
            val prob = (exp((bestScores[k] - maxLogit).toDouble()) / sumExp).toFloat()
            out.add(BirdTraceCandidate(label = labels[idx], confidence = prob))
        }
        return out
    }

    private fun decodeOrientedBitmap(context: Context, uri: Uri): Bitmap? {
        // 1. 读原图尺寸做安全下采样（防止 5000 万像素相机原图 OOM）
        val boundsOpts = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        context.contentResolver.openInputStream(uri)?.use {
            BitmapFactory.decodeStream(it, null, boundsOpts)
        }
        val maxDim = maxOf(boundsOpts.outWidth, boundsOpts.outHeight)
        var sampleSize = 1
        while (maxDim > 0 && maxDim / (sampleSize * 2) >= INPUT_SIZE * 2) {
            sampleSize *= 2
        }

        val decodeOpts = BitmapFactory.Options().apply {
            inSampleSize = sampleSize
            inPreferredConfig = Bitmap.Config.ARGB_8888
        }
        val raw = context.contentResolver.openInputStream(uri)?.use {
            BitmapFactory.decodeStream(it, null, decodeOpts)
        } ?: return null

        // 2. 按 EXIF 旋转纠偏
        val rotation = runCatching {
            context.contentResolver.openInputStream(uri)?.use { stream ->
                when (ExifInterface(stream).getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL)) {
                    ExifInterface.ORIENTATION_ROTATE_90 -> 90f
                    ExifInterface.ORIENTATION_ROTATE_180 -> 180f
                    ExifInterface.ORIENTATION_ROTATE_270 -> 270f
                    else -> 0f
                }
            } ?: 0f
        }.getOrDefault(0f)

        if (rotation == 0f) return raw
        val matrix = Matrix().apply { postRotate(rotation) }
        val rotated = Bitmap.createBitmap(raw, 0, 0, raw.width, raw.height, matrix, true)
        if (rotated !== raw) raw.recycle()
        return rotated
    }
}
