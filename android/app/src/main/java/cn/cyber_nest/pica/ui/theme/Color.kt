package cn.cyber_nest.pica.ui.theme

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color

// ============================================================================
// Pica v4 色彩体系：现代自然光学 × 标本档案风
// ----------------------------------------------------------------------------
// 1) 中性基底：浅色暖石标本纸白 (#F3F1EC) / 深色暗曜石板岩 (#121413)
// 2) 三套自然主色：林苔绿 (Moss) / 翠羽青 (Kingfisher) / 暖岩棕 (Ochre)
// 3) 自适应语义色：全部通过 PicaTheme.semantic 访问，双主题各自保证对比度。
// ============================================================================

// ---------------------------------------------------------------------------
// 1. 中性层 (Surfaces & Inks)
// ---------------------------------------------------------------------------

/** 浅色标本暖石表面阶梯 */
val PicaLightBackground = Color(0xFFF3F1EC)
val PicaLightSurface = Color(0xFFFFFFFF)
val PicaLightSurfaceLow = Color(0xFFF8F7F3)
val PicaLightSurfaceContainer = Color(0xFFEFECE5)
val PicaLightSurfaceHigh = Color(0xFFE7E4DC)
val PicaLightSurfaceHighest = Color(0xFFDFDBD2)
val PicaLightSurfaceDim = Color(0xFFDAD5CB)
val PicaLightOutline = Color(0xFF888D87)
val PicaLightOutlineVariant = Color(0xFFDBD7CE)

val PicaLightTextPrimary = Color(0xFF181B18)
val PicaLightTextSecondary = Color(0xFF4E544F)
val PicaLightTextTertiary = Color(0xFF6E736E)

/** 深色暗曜石板岩表面阶梯 */
val PicaDarkBackground = Color(0xFF121413)
val PicaDarkSurface = Color(0xFF191C1B)
val PicaDarkSurfaceLowest = Color(0xFF0E100F)
val PicaDarkSurfaceLow = Color(0xFF151817)
val PicaDarkSurfaceContainer = Color(0xFF1F2322)
val PicaDarkSurfaceHigh = Color(0xFF252A28)
val PicaDarkSurfaceHighest = Color(0xFF2E3431)
val PicaDarkSurfaceBright = Color(0xFF363C39)
val PicaDarkSurfaceDim = Color(0xFF101211)
val PicaDarkOutline = Color(0xFF7B837D)
val PicaDarkOutlineVariant = Color(0xFF2D3330)

val PicaDarkTextPrimary = Color(0xFFE8EBE8)
val PicaDarkTextSecondary = Color(0xFFA8B0AA)
val PicaDarkTextTertiary = Color(0xFF8C938E)

// ---------------------------------------------------------------------------
// 2. 三套自然强调色方案 (Natural Accent Palettes)
// ---------------------------------------------------------------------------

/** 林苔绿 Moss（默认） */
val MossLightPrimary = Color(0xFF2F6B4F)
val MossLightOnPrimary = Color(0xFFFFFFFF)
val MossLightPrimaryContainer = Color(0xFFDDEBE3)
val MossLightOnPrimaryContainer = Color(0xFF103121)
val MossLightSecondary = Color(0xFF4B6055)
val MossLightSecondaryContainer = Color(0xFFE3EAE6)
val MossLightOnSecondaryContainer = Color(0xFF192820)
val MossLightTertiary = Color(0xFF8B622D)
val MossLightTertiaryContainer = Color(0xFFF4E6D3)
val MossLightOnTertiaryContainer = Color(0xFF32200A)

val MossDarkPrimary = Color(0xFF63B389)
val MossDarkOnPrimary = Color(0xFF0A291A)
val MossDarkPrimaryContainer = Color(0xFF1D4431)
val MossDarkOnPrimaryContainer = Color(0xFFC8EBD7)
val MossDarkSecondary = Color(0xFFA8BDB2)
val MossDarkSecondaryContainer = Color(0xFF27352E)
val MossDarkOnSecondaryContainer = Color(0xFFD6E4DC)
val MossDarkTertiary = Color(0xFFD9A96A)
val MossDarkTertiaryContainer = Color(0xFF43311A)
val MossDarkOnTertiaryContainer = Color(0xFFF3DEC0)

/** 翠羽青 Kingfisher */
val KingfisherLightPrimary = Color(0xFF1F6E7A)
val KingfisherLightOnPrimary = Color(0xFFFFFFFF)
val KingfisherLightPrimaryContainer = Color(0xFFD9ECEF)
val KingfisherLightOnPrimaryContainer = Color(0xFF0B2F35)
val KingfisherLightSecondary = Color(0xFF4B6066)
val KingfisherLightSecondaryContainer = Color(0xFFE1EAEC)
val KingfisherLightOnSecondaryContainer = Color(0xFF16272C)
val KingfisherLightTertiary = Color(0xFF915C34)
val KingfisherLightTertiaryContainer = Color(0xFFF4E4D8)
val KingfisherLightOnTertiaryContainer = Color(0xFF361D0B)

val KingfisherDarkPrimary = Color(0xFF5EB8C6)
val KingfisherDarkOnPrimary = Color(0xFF07282E)
val KingfisherDarkPrimaryContainer = Color(0xFF17444C)
val KingfisherDarkOnPrimaryContainer = Color(0xFFC5ECF2)
val KingfisherDarkSecondary = Color(0xFFA7BCC2)
val KingfisherDarkSecondaryContainer = Color(0xFF263438)
val KingfisherDarkOnSecondaryContainer = Color(0xFFD5E3E7)
val KingfisherDarkTertiary = Color(0xFFDDA174)
val KingfisherDarkTertiaryContainer = Color(0xFF452E1D)
val KingfisherDarkOnTertiaryContainer = Color(0xFFF5DBC8)

/** 暖岩棕 Ochre */
val OchreLightPrimary = Color(0xFF9A5F24)
val OchreLightOnPrimary = Color(0xFFFFFFFF)
val OchreLightPrimaryContainer = Color(0xFFF3E4D4)
val OchreLightOnPrimaryContainer = Color(0xFF3A1F06)
val OchreLightSecondary = Color(0xFF68594A)
val OchreLightSecondaryContainer = Color(0xFFEDE6DE)
val OchreLightOnSecondaryContainer = Color(0xFF282018)
val OchreLightTertiary = Color(0xFF3E6B58)
val OchreLightTertiaryContainer = Color(0xFFDFECE6)
val OchreLightOnTertiaryContainer = Color(0xFF132D22)

val OchreDarkPrimary = Color(0xFFD99B58)
val OchreDarkOnPrimary = Color(0xFF2E1A04)
val OchreDarkPrimaryContainer = Color(0xFF4E3316)
val OchreDarkOnPrimaryContainer = Color(0xFFF7E0C6)
val OchreDarkSecondary = Color(0xFFC4B5A5)
val OchreDarkSecondaryContainer = Color(0xFF362E26)
val OchreDarkOnSecondaryContainer = Color(0xFFE8DFD5)
val OchreDarkTertiary = Color(0xFF76B499)
val OchreDarkTertiaryContainer = Color(0xFF1F3E31)
val OchreDarkOnTertiaryContainer = Color(0xFFCDE9DC)

// ---------------------------------------------------------------------------
// 3. 语义色体系 (Adaptive Semantic Spectrum)
// ---------------------------------------------------------------------------

@Immutable
data class PicaSemanticColors(
    val danger: Color,
    val onDanger: Color,
    val dangerContainer: Color,
    val warning: Color,
    val warningContainer: Color,
    val positive: Color,
    val positiveContainer: Color,
    val info: Color,
    val infoContainer: Color,
    val exotic: Color,
    val exoticContainer: Color,
    val neutral: Color,
    val neutralContainer: Color
)

val LightPicaSemanticColors = PicaSemanticColors(
    danger = Color(0xFFB83227),
    onDanger = Color(0xFFFFFFFF),
    dangerContainer = Color(0xFFF9E5E3),
    warning = Color(0xFFB56614),
    warningContainer = Color(0xFFF8EBDD),
    positive = Color(0xFF26734D),
    positiveContainer = Color(0xFFE1F0E8),
    info = Color(0xFF246B8F),
    infoContainer = Color(0xFFE0ECF3),
    exotic = Color(0xFF6F519A),
    exoticContainer = Color(0xFFECE6F4),
    neutral = Color(0xFF5D6660),
    neutralContainer = Color(0xFFE7EAE8)
)

val DarkPicaSemanticColors = PicaSemanticColors(
    danger = Color(0xFFEF7E74),
    onDanger = Color(0xFF3D0C08),
    dangerContainer = Color(0xFF3B1E1B),
    warning = Color(0xFFE8A856),
    warningContainer = Color(0xFF382917),
    positive = Color(0xFF5EBA8A),
    positiveContainer = Color(0xFF193225),
    info = Color(0xFF69B3D6),
    infoContainer = Color(0xFF182F3B),
    exotic = Color(0xFFB095DB),
    exoticContainer = Color(0xFF2C233A),
    neutral = Color(0xFF9BA49E),
    neutralContainer = Color(0xFF252A27)
)

val LocalPicaSemanticColors = staticCompositionLocalOf { LightPicaSemanticColors }

/** 主色预览方块颜色（用于设置页主题选择卡） */
fun accentSwatchColor(accent: PicaThemeAccent, dark: Boolean): Color = when (accent) {
    PicaThemeAccent.MOSS -> if (dark) MossDarkPrimary else MossLightPrimary
    PicaThemeAccent.KINGFISHER -> if (dark) KingfisherDarkPrimary else KingfisherLightPrimary
    PicaThemeAccent.OCHRE -> if (dark) OchreDarkPrimary else OchreLightPrimary
}
