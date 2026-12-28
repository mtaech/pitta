package cn.cyber_nest.pica.core.media

import android.content.Context
import android.content.Intent
import android.net.Uri
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import java.io.File
import java.io.IOException
import java.util.UUID
import kotlin.coroutines.coroutineContext

object PhotoAttachmentStore {
    /** 观测照片统一收在这个私有目录：相册导入的副本和现场拍的原片都放这里。 */
    private const val DIRECTORY = "observation_photos"

    /**
     * 现场拍照的落盘目标：相机直接写私有目录，省掉"先落缓存再拷贝一遍"。
     * 返回 null 表示目录建不出来（存储不可用）。
     */
    fun newCaptureFile(context: Context): File? {
        val directory = File(context.filesDir, DIRECTORY)
        if (!directory.isDirectory && !directory.mkdirs()) return null
        return File(directory, UUID.randomUUID().toString() + ".img")
    }

    suspend fun retain(context: Context, uri: Uri): String? = withContext(Dispatchers.IO) {
        try {
            context.contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
            return@withContext uri.toString()
        } catch (_: SecurityException) {
            // Providers without persistable grants need a private copy.
        } catch (_: IllegalArgumentException) {
        }
        val target = newCaptureFile(context) ?: return@withContext null
        var complete = false
        try {
            val input = context.contentResolver.openInputStream(uri) ?: return@withContext null
            input.use { source ->
                target.outputStream().use { output ->
                    val buffer = ByteArray(64 * 1024)
                    while (true) {
                        coroutineContext.ensureActive()
                        val read = source.read(buffer)
                        if (read < 0) break
                        output.write(buffer, 0, read)
                    }
                }
            }
            coroutineContext.ensureActive()
            complete = true
            Uri.fromFile(target).toString()
        } catch (_: IOException) {
            null
        } catch (_: SecurityException) {
            null
        } finally {
            if (!complete) target.delete()
        }
    }
}
