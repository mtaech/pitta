package cn.cyber_nest.pica.core.voice

import android.content.Context
import android.util.Log
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

object VoiceLogger {
    private val dateFormat = SimpleDateFormat("HH:mm:ss.SSS", Locale.getDefault())

    fun log(context: Context?, msg: String) {
        val time = dateFormat.format(Date())
        val formatted = "[$time] $msg"
        Log.i("PicaVoice", formatted)
        if (context != null) {
            try {
                val file = File(context.cacheDir, "voice_log.txt")
                file.appendText("$formatted\n")
            } catch (_: Exception) {}
        }
    }

    fun clear(context: Context?) {
        if (context != null) {
            try {
                File(context.cacheDir, "voice_log.txt").delete()
            } catch (_: Exception) {}
        }
    }
}
