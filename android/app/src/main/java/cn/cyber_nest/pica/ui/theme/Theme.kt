package cn.cyber_nest.pica.ui.theme

import android.os.Build
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext

// ============================================================================
// Pica v4 主题装配 (Natural Optics & Specimen Archive Theme)
// ----------------------------------------------------------------------------
// 1) 三套自然强调色（林苔绿 / 翠羽青 / 暖岩棕）× 浅色暖石 / 深色暗曜石；
// 2) 全部 48 个 M3 ColorScheme 角色（含 M3 1.5 Fixed 角色）显式钉死，杜绝未传参回落淡紫底色；
// 3) 语义色通过 PicaTheme.semantic 按明暗模式自适应提供。
// ============================================================================

private fun lightPaletteSet(accent: PicaThemeAccent): PaletteSet = when (accent) {
    PicaThemeAccent.MOSS -> PaletteSet(
        MossLightPrimary, MossLightOnPrimary, MossLightPrimaryContainer, MossLightOnPrimaryContainer,
        MossLightSecondary, MossLightSecondaryContainer, MossLightOnSecondaryContainer,
        MossLightTertiary, MossLightTertiaryContainer, MossLightOnTertiaryContainer
    )
    PicaThemeAccent.KINGFISHER -> PaletteSet(
        KingfisherLightPrimary, KingfisherLightOnPrimary, KingfisherLightPrimaryContainer, KingfisherLightOnPrimaryContainer,
        KingfisherLightSecondary, KingfisherLightSecondaryContainer, KingfisherLightOnSecondaryContainer,
        KingfisherLightTertiary, KingfisherLightTertiaryContainer, KingfisherLightOnTertiaryContainer
    )
    PicaThemeAccent.OCHRE -> PaletteSet(
        OchreLightPrimary, OchreLightOnPrimary, OchreLightPrimaryContainer, OchreLightOnPrimaryContainer,
        OchreLightSecondary, OchreLightSecondaryContainer, OchreLightOnSecondaryContainer,
        OchreLightTertiary, OchreLightTertiaryContainer, OchreLightOnTertiaryContainer
    )
}

private fun darkPaletteSet(accent: PicaThemeAccent): PaletteSet = when (accent) {
    PicaThemeAccent.MOSS -> PaletteSet(
        MossDarkPrimary, MossDarkOnPrimary, MossDarkPrimaryContainer, MossDarkOnPrimaryContainer,
        MossDarkSecondary, MossDarkSecondaryContainer, MossDarkOnSecondaryContainer,
        MossDarkTertiary, MossDarkTertiaryContainer, MossDarkOnTertiaryContainer
    )
    PicaThemeAccent.KINGFISHER -> PaletteSet(
        KingfisherDarkPrimary, KingfisherDarkOnPrimary, KingfisherDarkPrimaryContainer, KingfisherDarkOnPrimaryContainer,
        KingfisherDarkSecondary, KingfisherDarkSecondaryContainer, KingfisherDarkOnSecondaryContainer,
        KingfisherDarkTertiary, KingfisherDarkTertiaryContainer, KingfisherDarkOnTertiaryContainer
    )
    PicaThemeAccent.OCHRE -> PaletteSet(
        OchreDarkPrimary, OchreDarkOnPrimary, OchreDarkPrimaryContainer, OchreDarkOnPrimaryContainer,
        OchreDarkSecondary, OchreDarkSecondaryContainer, OchreDarkOnSecondaryContainer,
        OchreDarkTertiary, OchreDarkTertiaryContainer, OchreDarkOnTertiaryContainer
    )
}

private fun buildLightColorScheme(accent: PicaThemeAccent): ColorScheme {
    val light = lightPaletteSet(accent)
    val dark = darkPaletteSet(accent)

    return lightColorScheme(
        primary = light.primary,
        onPrimary = light.onPrimary,
        primaryContainer = light.primaryContainer,
        onPrimaryContainer = light.onPrimaryContainer,
        inversePrimary = accentSwatchColor(accent, dark = true),
        secondary = light.secondary,
        onSecondary = Color.White,
        secondaryContainer = light.secondaryContainer,
        onSecondaryContainer = light.onSecondaryContainer,
        tertiary = light.tertiary,
        onTertiary = Color.White,
        tertiaryContainer = light.tertiaryContainer,
        onTertiaryContainer = light.onTertiaryContainer,
        background = PicaLightBackground,
        onBackground = PicaLightTextPrimary,
        surface = PicaLightSurface,
        onSurface = PicaLightTextPrimary,
        surfaceVariant = PicaLightSurfaceContainer,
        onSurfaceVariant = PicaLightTextSecondary,
        surfaceTint = Color.Transparent,
        inverseSurface = Color(0xFF232724),
        inverseOnSurface = Color(0xFFF2F0EB),
        error = LightPicaSemanticColors.danger,
        onError = LightPicaSemanticColors.onDanger,
        errorContainer = LightPicaSemanticColors.dangerContainer,
        onErrorContainer = Color(0xFF470B06),
        outline = PicaLightTextTertiary,
        outlineVariant = PicaLightOutlineVariant,
        scrim = Color(0xFF0E100F),
        surfaceBright = PicaLightSurface,
        surfaceContainerLowest = PicaLightSurface,
        surfaceContainerLow = PicaLightSurfaceLow,
        surfaceContainer = PicaLightSurfaceContainer,
        surfaceContainerHigh = PicaLightSurfaceHigh,
        surfaceContainerHighest = PicaLightSurfaceHighest,
        surfaceDim = PicaLightSurfaceDim,
        primaryFixed = light.primaryContainer,
        primaryFixedDim = dark.primary,
        onPrimaryFixed = light.onPrimaryContainer,
        onPrimaryFixedVariant = light.primary,
        secondaryFixed = light.secondaryContainer,
        secondaryFixedDim = dark.secondary,
        onSecondaryFixed = light.onSecondaryContainer,
        onSecondaryFixedVariant = light.secondary,
        tertiaryFixed = light.tertiaryContainer,
        tertiaryFixedDim = dark.tertiary,
        onTertiaryFixed = light.onTertiaryContainer,
        onTertiaryFixedVariant = light.tertiary
    )
}

private fun buildDarkColorScheme(accent: PicaThemeAccent): ColorScheme {
    val light = lightPaletteSet(accent)
    val dark = darkPaletteSet(accent)

    return darkColorScheme(
        primary = dark.primary,
        onPrimary = dark.onPrimary,
        primaryContainer = dark.primaryContainer,
        onPrimaryContainer = dark.onPrimaryContainer,
        inversePrimary = accentSwatchColor(accent, dark = false),
        secondary = dark.secondary,
        onSecondary = Color(0xFF17211C),
        secondaryContainer = dark.secondaryContainer,
        onSecondaryContainer = dark.onSecondaryContainer,
        tertiary = dark.tertiary,
        onTertiary = Color(0xFF281A09),
        tertiaryContainer = dark.tertiaryContainer,
        onTertiaryContainer = dark.onTertiaryContainer,
        background = PicaDarkBackground,
        onBackground = PicaDarkTextPrimary,
        surface = PicaDarkSurface,
        onSurface = PicaDarkTextPrimary,
        surfaceVariant = PicaDarkSurfaceContainer,
        onSurfaceVariant = PicaDarkTextSecondary,
        surfaceTint = Color.Transparent,
        inverseSurface = Color(0xFFE8EBE8),
        inverseOnSurface = Color(0xFF181B18),
        error = DarkPicaSemanticColors.danger,
        onError = DarkPicaSemanticColors.onDanger,
        errorContainer = DarkPicaSemanticColors.dangerContainer,
        onErrorContainer = Color(0xFFFCD8D4),
        outline = PicaDarkTextTertiary,
        outlineVariant = PicaDarkOutlineVariant,
        scrim = Color(0xFF000000),
        surfaceBright = PicaDarkSurfaceBright,
        surfaceContainerLowest = PicaDarkSurfaceLowest,
        surfaceContainerLow = PicaDarkSurfaceLow,
        surfaceContainer = PicaDarkSurfaceContainer,
        surfaceContainerHigh = PicaDarkSurfaceHigh,
        surfaceContainerHighest = PicaDarkSurfaceHighest,
        surfaceDim = PicaDarkSurfaceDim,
        primaryFixed = light.primaryContainer,
        primaryFixedDim = dark.primary,
        onPrimaryFixed = light.onPrimaryContainer,
        onPrimaryFixedVariant = light.primary,
        secondaryFixed = light.secondaryContainer,
        secondaryFixedDim = dark.secondary,
        onSecondaryFixed = light.onSecondaryContainer,
        onSecondaryFixedVariant = light.secondary,
        tertiaryFixed = light.tertiaryContainer,
        tertiaryFixedDim = dark.tertiary,
        onTertiaryFixed = light.onTertiaryContainer,
        onTertiaryFixedVariant = light.tertiary
    )
}

private data class PaletteSet(
    val primary: Color,
    val onPrimary: Color,
    val primaryContainer: Color,
    val onPrimaryContainer: Color,
    val secondary: Color,
    val secondaryContainer: Color,
    val onSecondaryContainer: Color,
    val tertiary: Color,
    val tertiaryContainer: Color,
    val onTertiaryContainer: Color
)

object PicaTheme {
    val semantic: PicaSemanticColors
        @Composable
        @ReadOnlyComposable
        get() = LocalPicaSemanticColors.current
}

@Composable
fun isPicaDarkTheme(config: PicaThemeConfig): Boolean = when (config.mode) {
    PicaThemeMode.SYSTEM -> isSystemInDarkTheme()
    PicaThemeMode.LIGHT -> false
    PicaThemeMode.DARK -> true
}

@Composable
fun PicaTheme(
    config: PicaThemeConfig = PicaThemeConfig(),
    content: @Composable () -> Unit
) {
    val darkTheme = isPicaDarkTheme(config)
    val colorScheme = when {
        config.dynamicColor && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S -> {
            val context = LocalContext.current
            if (darkTheme) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
        }
        darkTheme -> buildDarkColorScheme(config.accent)
        else -> buildLightColorScheme(config.accent)
    }
    val semanticColors = if (darkTheme) DarkPicaSemanticColors else LightPicaSemanticColors

    CompositionLocalProvider(LocalPicaSemanticColors provides semanticColors) {
        MaterialTheme(
            colorScheme = colorScheme,
            typography = Typography,
            shapes = PicaShapes,
            content = content
        )
    }
}
