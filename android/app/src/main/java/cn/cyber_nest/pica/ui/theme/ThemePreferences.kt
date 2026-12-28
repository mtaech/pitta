package cn.cyber_nest.pica.ui.theme

import android.content.Context
import android.content.SharedPreferences
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** 颜色主题模式 */
enum class PicaThemeMode(val label: String) {
    SYSTEM("跟随系统"),
    LIGHT("浅色"),
    DARK("深色")
}

/** 主题强调色方案 */
enum class PicaThemeAccent(val label: String) {
    MOSS("林苔绿"),
    KINGFISHER("翠羽青"),
    OCHRE("暖岩棕")
}

/** 主题配置快照 */
data class PicaThemeConfig(
    val mode: PicaThemeMode = PicaThemeMode.SYSTEM,
    val accent: PicaThemeAccent = PicaThemeAccent.MOSS,
    val dynamicColor: Boolean = false
)

/**
 * 应用内主题偏好持久化：
 * 默认浅/深跟随系统、林苔绿主题、关闭系统动态取色，保留标本档案的暖石/暗曜石质感。
 */
class ThemePreferences(context: Context) {
    companion object {
        private const val PREF_NAME = "pica_theme_prefs"
        private const val KEY_MODE = "theme_mode"
        private const val KEY_ACCENT = "theme_accent"
        private const val KEY_DYNAMIC = "dynamic_color"
    }

    private val prefs: SharedPreferences =
        context.getSharedPreferences(PREF_NAME, Context.MODE_PRIVATE)

    private val _config = MutableStateFlow(readConfig())
    val config: StateFlow<PicaThemeConfig> = _config.asStateFlow()

    private fun readConfig(): PicaThemeConfig {
        val mode = prefs.getString(KEY_MODE, null)
            ?.let { raw -> PicaThemeMode.entries.firstOrNull { it.name == raw } }
            ?: PicaThemeMode.SYSTEM
        val accent = prefs.getString(KEY_ACCENT, null)
            ?.let { raw -> PicaThemeAccent.entries.firstOrNull { it.name == raw } }
            ?: PicaThemeAccent.MOSS
        val dynamic = prefs.getBoolean(KEY_DYNAMIC, false)
        return PicaThemeConfig(mode = mode, accent = accent, dynamicColor = dynamic)
    }

    fun setMode(mode: PicaThemeMode) {
        prefs.edit().putString(KEY_MODE, mode.name).apply()
        _config.value = readConfig()
    }

    fun setAccent(accent: PicaThemeAccent) {
        prefs.edit().putString(KEY_ACCENT, accent.name).apply()
        _config.value = readConfig()
    }

    fun setDynamicColor(enabled: Boolean) {
        prefs.edit().putBoolean(KEY_DYNAMIC, enabled).apply()
        _config.value = readConfig()
    }
}
