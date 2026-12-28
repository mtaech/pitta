package cn.cyber_nest.pica.core.player

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import android.graphics.Typeface
import android.util.LruCache
import androidx.compose.ui.graphics.toArgb
import androidx.core.graphics.ColorUtils
import cn.cyber_nest.pica.ui.theme.LightPicaSemanticColors
import cn.cyber_nest.pica.ui.theme.MossLightPrimary
import java.io.ByteArrayOutputStream

/**
 * 通知栏封面：把"这一条是什么鸟"画成一张渐变封面。
 *
 * 为什么要自己画：鸟类照片没有随包分发（素材里只有叫声），而系统媒体通知的整张卡片
 * 都靠封面撑版面 —— 大图标用它、背景色从它取。不传封面，通知就退化成
 * "一行灰底文字 + 一个被硬塞进小图标槽的应用图标"，也就是之前那副样子。
 *
 * 封面色按保护级别取，和列表左缘的色标柱同源，所以通知卡片和 App 内是同一套语义。
 */
object BirdSongArtwork {

    private const val SIZE = 384

    /** 切歌时每条都会要一张；8 条足够覆盖一次来回翻页，避免反复重绘 */
    private val cache = LruCache<Int, ByteArray>(8)

    fun bytes(entry: BirdSongEntry): ByteArray =
        cache.get(entry.speciesId) ?: render(entry).also { cache.put(entry.speciesId, it) }

    private fun baseColor(protectionLevel: String): Int = when {
        protectionLevel.contains("一级") -> LightPicaSemanticColors.danger.toArgb()
        protectionLevel.contains("二级") -> LightPicaSemanticColors.warning.toArgb()
        protectionLevel.contains("三有") -> LightPicaSemanticColors.info.toArgb()
        protectionLevel.contains("外来") -> LightPicaSemanticColors.exotic.toArgb()
        else -> MossLightPrimary.toArgb()
    }

    private fun render(entry: BirdSongEntry): ByteArray {
        val base = baseColor(entry.protectionLevel)
        val bitmap = Bitmap.createBitmap(SIZE, SIZE, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bitmap)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG)

        // 竖向渐变：提亮 → 本体 → 压暗。纯色在小尺寸缩略图里会显得很扁平
        paint.shader = LinearGradient(
            0f, 0f, 0f, SIZE.toFloat(),
            intArrayOf(
                ColorUtils.blendARGB(base, Color.WHITE, 0.20f),
                base,
                ColorUtils.blendARGB(base, Color.BLACK, 0.30f),
            ),
            floatArrayOf(0f, 0.52f, 1f),
            Shader.TileMode.CLAMP,
        )
        canvas.drawRect(0f, 0f, SIZE.toFloat(), SIZE.toFloat(), paint)
        paint.shader = null

        // 底部压暗：系统会在封面右下角叠一枚应用图标徽标，
        // 留出这块暗底，徽标才像是"设计的一部分"而不是糊在字上
        paint.shader = LinearGradient(
            0f, SIZE * 0.62f, 0f, SIZE.toFloat(),
            intArrayOf(Color.TRANSPARENT, ColorUtils.setAlphaComponent(Color.BLACK, 0x59)),
            null,
            Shader.TileMode.CLAMP,
        )
        canvas.drawRect(0f, SIZE * 0.62f, SIZE.toFloat(), SIZE.toFloat(), paint)
        paint.shader = null

        // 中文名：按可用宽度自适应，整体上移，把右下角让给系统徽标
        paint.color = Color.WHITE
        paint.typeface = Typeface.create(Typeface.SANS_SERIF, Typeface.BOLD)
        paint.textAlign = Paint.Align.CENTER
        paint.textSize = SIZE * 0.34f
        val name = entry.chineseName.ifBlank { "鸟鸣" }
        val measured = paint.measureText(name)
        val maxWidth = SIZE * 0.86f
        if (measured > maxWidth) paint.textSize *= maxWidth / measured
        val baseline = SIZE * 0.42f - (paint.descent() + paint.ascent()) / 2f
        canvas.drawText(name, SIZE / 2f, baseline, paint)

        // 拉丁名：紧跟其下的一行小字，锁屏/大图时用来认种
        if (entry.scientificName.isNotBlank()) {
            paint.typeface = Typeface.create(Typeface.SANS_SERIF, Typeface.ITALIC)
            paint.textSize = SIZE * 0.062f
            paint.color = ColorUtils.setAlphaComponent(Color.WHITE, 0xD9)
            canvas.drawText(entry.scientificName, SIZE / 2f, SIZE * 0.64f, paint)
        }

        return ByteArrayOutputStream().use { out ->
            bitmap.compress(Bitmap.CompressFormat.JPEG, 88, out)
            bitmap.recycle()
            out.toByteArray()
        }
    }
}
