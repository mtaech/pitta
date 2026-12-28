package cn.cyber_nest.pica.core.media

import android.net.Uri
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class PhotoAttachmentStoreTest {
    @Test fun fileWithoutPersistableGrantIsCopiedToPrivateStorage(): Unit = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val source = File.createTempFile("photo-input", ".jpg", context.cacheDir)
        val bytes = byteArrayOf(1, 2, 3, 4)
        source.writeBytes(bytes)
        var retained: File? = null
        try {
            val original = Uri.fromFile(source)
            val result = PhotoAttachmentStore.retain(context, original)
            assertNotNull(result)
            assertNotEquals(original.toString(), result)
            retained = File(requireNotNull(Uri.parse(result).path))
            source.delete()
            assertArrayEquals(bytes, retained.readBytes())
        } finally {
            source.delete()
            retained?.delete()
        }
    }

    @Test fun unreadablePhotoIsNotStoredAsAnAttachment(): Unit = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val absent = File(context.cacheDir, "absent-photo-" + System.nanoTime())
        assertNull(PhotoAttachmentStore.retain(context, Uri.fromFile(absent)))
    }
}
