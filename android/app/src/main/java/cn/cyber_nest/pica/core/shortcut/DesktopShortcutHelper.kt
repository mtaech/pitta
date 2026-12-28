package cn.cyber_nest.pica.core.shortcut

import android.content.Context
import android.content.Intent
import android.widget.Toast
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.drawable.IconCompat
import cn.cyber_nest.pica.MainActivity
import cn.cyber_nest.pica.R

object DesktopShortcutHelper {

    const val ACTION_VOICE_RECORD = "cn.cyber_nest.pica.action.VOICE_RECORD"
    const val EXTRA_START_VOICE_RECORD = "EXTRA_START_VOICE_RECORD"
    private const val SHORTCUT_ID_PINNED = "pica_voice_record_pinned"
    private const val SHORTCUT_ID_DYNAMIC = "pica_voice_record_dynamic"

    fun isPinSupported(context: Context): Boolean {
        return ShortcutManagerCompat.isRequestPinShortcutSupported(context)
    }

    /**
     * 注册/更新系统的动态快捷方式（长按应用图标出现的快捷菜单）
     */
    fun setupDynamicShortcut(context: Context) {
        try {
            val intent = Intent(context, MainActivity::class.java).apply {
                action = ACTION_VOICE_RECORD
                flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
                putExtra(EXTRA_START_VOICE_RECORD, true)
            }

            val shortcut = ShortcutInfoCompat.Builder(context, SHORTCUT_ID_DYNAMIC)
                .setShortLabel(context.getString(R.string.shortcut_voice_short))
                .setLongLabel(context.getString(R.string.shortcut_voice_long))
                .setIcon(IconCompat.createWithResource(context, R.drawable.ic_shortcut_voice))
                .setIntent(intent)
                .build()

            ShortcutManagerCompat.pushDynamicShortcut(context, shortcut)
        } catch (_: Exception) {}
    }

    /**
     * 请求将「语音速记」快捷方式固定到手机桌面
     */
    fun pinVoiceRecordShortcut(context: Context, onResult: (Boolean) -> Unit = {}) {
        if (!isPinSupported(context)) {
            Toast.makeText(context, "当前手机桌面启动器不支持直接添加快捷方式，请长按桌面或 App 图标添加", Toast.LENGTH_LONG).show()
            onResult(false)
            return
        }

        try {
            val intent = Intent(context, MainActivity::class.java).apply {
                action = ACTION_VOICE_RECORD
                flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
                putExtra(EXTRA_START_VOICE_RECORD, true)
            }

            val shortcut = ShortcutInfoCompat.Builder(context, SHORTCUT_ID_PINNED)
                .setShortLabel(context.getString(R.string.shortcut_voice_short))
                .setLongLabel(context.getString(R.string.shortcut_voice_long))
                .setIcon(IconCompat.createWithResource(context, R.drawable.ic_shortcut_voice))
                .setIntent(intent)
                .build()

            val success = ShortcutManagerCompat.requestPinShortcut(context, shortcut, null)
            if (success) {
                Toast.makeText(context, "已发送添加快捷方式请求，请在桌面查看或确认授权", Toast.LENGTH_SHORT).show()
            }
            onResult(success)
        } catch (e: Exception) {
            Toast.makeText(context, "添加桌面快捷方式失败: ${e.message}", Toast.LENGTH_SHORT).show()
            onResult(false)
        }
    }
}
