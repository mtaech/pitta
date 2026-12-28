package cn.cyber_nest.pica.core.export

import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.widget.Toast
import androidx.core.content.FileProvider
import java.io.File

/**
 * 将 eBird 导出文件（单份 CSV / 全量 ZIP）通过 FileProvider 分享出去（支持微信等应用）。
 */
object EbirdShareHelper {

    fun shareExportFile(
        context: Context,
        fileName: String,
        bytes: ByteArray,
        isZip: Boolean,
        chooserTitle: String
    ) {
        try {
            val dir = File(context.cacheDir, "ebird_exports")
            if (!dir.isDirectory && !dir.mkdirs()) error("无法创建导出缓存目录")

            // 清理超过 20 个的历史临时文件，避免缓存无限增长
            dir.listFiles()
                ?.sortedByDescending { it.lastModified() }
                ?.drop(20)
                ?.forEach { runCatching { it.delete() } }

            val file = File(dir, fileName)
            file.writeBytes(bytes)

            val uri = FileProvider.getUriForFile(
                context,
                "${context.packageName}.fileprovider",
                file
            )

            // ZIP 用 application/zip；CSV 用 */* 避免部分 ROM 分享面板隐藏微信，同时保留 .csv 后缀名
            val mimeType = if (isZip) EbirdRecordExporter.MIME_ZIP else "*/*"

            val sendIntent = Intent(Intent.ACTION_SEND).apply {
                type = mimeType
                putExtra(Intent.EXTRA_STREAM, uri)
                putExtra(Intent.EXTRA_SUBJECT, fileName)
                clipData = ClipData.newRawUri(fileName, uri)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }

            val chooser = Intent.createChooser(sendIntent, chooserTitle).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(chooser)
        } catch (e: Exception) {
            Toast.makeText(
                context,
                "导出分享失败：${e.message ?: "未知错误"}",
                Toast.LENGTH_SHORT
            ).show()
        }
    }
}
