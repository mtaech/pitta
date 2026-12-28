package cn.cyber_nest.pica.core.birdtrace

import kotlinx.coroutines.test.runTest
import okhttp3.OkHttpClient
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okio.Buffer
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.nio.file.Files
import java.security.MessageDigest
import java.util.Locale
import java.util.zip.CRC32
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

class BirdTraceModelStoreTest {

    private fun sha256Hex(bytes: ByteArray): String {
        val digest = MessageDigest.getInstance("SHA-256").digest(bytes)
        return digest.joinToString("") { String.format(Locale.US, "%02x", it.toInt() and 0xff) }
    }

    private fun buildStoredPpArchive(entries: Map<String, ByteArray>): ByteArray {
        val baos = ByteArrayOutputStream()
        ZipOutputStream(baos).use { zos ->
            for ((name, data) in entries) {
                val crc = CRC32().apply { update(data) }.value
                val entry = ZipEntry(name).apply {
                    method = ZipEntry.STORED
                    size = data.size.toLong()
                    compressedSize = data.size.toLong()
                    this.crc = crc
                }
                zos.putNextEntry(entry)
                zos.write(data)
                zos.closeEntry()
            }
        }
        return baos.toByteArray()
    }

    private fun newTempDir(): File = Files.createTempDirectory("birdtrace-store-test").toFile()

    @Test
    fun `parseRegistryRelease picks highest android SemVer release and resolves mirror`() {
        val json = """
            {
              "schema": 1,
              "mirrors": ["https://mirror.example.org/pitta/"],
              "plugins": [
                {
                  "id": "pitta.detector.bird",
                  "targets": ["desktop"],
                  "releases": []
                },
                {
                  "id": "pitta.classifier.birdtrace",
                  "targets": ["desktop", "android"],
                  "releases": [
                    {
                      "version": "1.0.0",
                      "pittaVersion": ">=0.2.0",
                      "archive": "pitta.classifier.birdtrace-1.0.0.pp",
                      "sizeBytes": 1000,
                      "sha256": "aaa",
                      "files": [
                        { "path": "birdtrace.onnx", "sizeBytes": 900, "sha256": "sha100" }
                      ]
                    },
                    {
                      "version": "1.2.0",
                      "pittaVersion": ">=0.3.0",
                      "targets": ["desktop"],
                      "archive": "desktop-only.pp",
                      "sizeBytes": 1200,
                      "sha256": "bbb",
                      "files": []
                    },
                    {
                      "version": "1.1.0",
                      "pittaVersion": ">=0.2.0",
                      "targets": ["desktop", "Android"],
                      "archive": "pitta.classifier.birdtrace-1.1.0.pp",
                      "sizeBytes": 1100,
                      "sha256": "ccc",
                      "files": [
                        { "path": "plugin.toml", "sizeBytes": 50, "sha256": "zzz" },
                        { "path": "weights/birdtrace.onnx", "sizeBytes": 1050, "sha256": "sha110" }
                      ]
                    }
                  ]
                }
              ]
            }
        """.trimIndent()

        val rel = BirdTraceModelStore.parseRegistryRelease(json)
        assertNotNull(rel)
        assertEquals("1.1.0", rel!!.version)
        assertEquals("https://mirror.example.org/pitta/pitta.classifier.birdtrace-1.1.0.pp", rel.downloadUrl)
        assertEquals("ccc", rel.archiveSha256)
        assertEquals("weights/birdtrace.onnx", rel.modelFilePath)
        assertEquals(1050L, rel.modelSizeBytes)
        assertEquals("sha110", rel.modelSha256)
    }

    @Test
    fun `parseRegistryRelease falls back to registry URL base and rejects missing android target`() {
        val noAndroidJson = """
            {
              "schema": 1,
              "plugins": [
                {
                  "id": "pitta.classifier.birdtrace",
                  "targets": ["desktop"],
                  "releases": [{ "version": "1.0.0", "archive": "bt.pp", "sizeBytes": 1, "sha256": "a" }]
                }
              ]
            }
        """.trimIndent()
        assertNull(BirdTraceModelStore.parseRegistryRelease(noAndroidJson))

        val noMirrorJson = """
            {
              "schema": 1,
              "plugins": [
                {
                  "id": "pitta.classifier.birdtrace",
                  "targets": ["android"],
                  "releases": [{ "version": "1.0.0", "archive": "bt-1.0.0.pp", "sizeBytes": 123, "sha256": "a" }]
                }
              ]
            }
        """.trimIndent()
        val rel = BirdTraceModelStore.parseRegistryRelease(
            noMirrorJson,
            fallbackBaseUrl = "https://cdn.example.org/releases/registry.json"
        )
        assertNotNull(rel)
        assertEquals("https://cdn.example.org/releases/bt-1.0.0.pp", rel!!.downloadUrl)
    }

    @Test
    fun `importModelFromStream extracts ZIP_STORED pp and verifies SHA-256`() {
        val dir = newTempDir()
        try {
            val modelBytes = ByteArray(1024) { (it % 251).toByte() }
            val modelSha = sha256Hex(modelBytes)
            val ppBytes = buildStoredPpArchive(
                linkedMapOf(
                    "plugin.toml" to "id = \"pitta.classifier.birdtrace\"\n".toByteArray(),
                    "birdtrace.onnx" to modelBytes,
                    "birdtrace_map.json" to "{}".toByteArray()
                )
            )

            val out = BirdTraceModelStore.importModelFromStream(
                targetDir = dir,
                input = ByteArrayInputStream(ppBytes),
                expectedModelSha256 = modelSha,
                minValidBytes = 512L
            )
            assertEquals(File(dir, BirdTraceModelStore.MODEL_FILE_NAME), out)
            assertArrayEquals(modelBytes, out.readBytes())

            // Bad SHA-256 must fail and leave no .part
            val err = runCatching {
                BirdTraceModelStore.importModelFromStream(
                    targetDir = dir,
                    input = ByteArrayInputStream(ppBytes),
                    expectedModelSha256 = "0".repeat(64),
                    minValidBytes = 512L
                )
            }.exceptionOrNull()
            assertNotNull(err)
            assertTrue(err!!.message!!.contains("SHA-256"))
            assertFalse(File(dir, "${BirdTraceModelStore.MODEL_FILE_NAME}.part").exists())
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test
    fun `importModelFromStream handles raw onnx and rejects traversal or missing entry`() {
        val dir = newTempDir()
        try {
            val rawBytes = ByteArray(700) { 0x42 }
            val rawOut = BirdTraceModelStore.importModelFromStream(
                targetDir = dir,
                input = ByteArrayInputStream(rawBytes),
                expectedModelSha256 = sha256Hex(rawBytes),
                minValidBytes = 512L
            )
            assertArrayEquals(rawBytes, rawOut.readBytes())

            // Too small raw file rejected
            val tooSmall = runCatching {
                BirdTraceModelStore.importModelFromStream(
                    targetDir = dir,
                    input = ByteArrayInputStream(ByteArray(100)),
                    minValidBytes = 512L
                )
            }.exceptionOrNull()
            assertNotNull(tooSmall)

            // Missing birdtrace.onnx in ZIP rejected
            val missingZip = buildStoredPpArchive(mapOf("plugin.toml" to "id=\"x\"".toByteArray()))
            assertNotNull(
                runCatching {
                    BirdTraceModelStore.importModelFromStream(
                        targetDir = dir,
                        input = ByteArrayInputStream(missingZip),
                        minValidBytes = 1L
                    )
                }.exceptionOrNull()
            )

            // Traversal entry rejected
            val traversalZip = buildStoredPpArchive(mapOf("../evil/birdtrace.onnx" to rawBytes))
            val travErr = runCatching {
                BirdTraceModelStore.importModelFromStream(
                    targetDir = dir,
                    input = ByteArrayInputStream(traversalZip),
                    minValidBytes = 1L
                )
            }.exceptionOrNull()
            assertNotNull(travErr)
            assertTrue(travErr!!.message!!.contains("非法路径"))
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test
    fun `downloadFromRegistry streams pp with progress and rejects tampered archive`() = runTest {
        val dir = newTempDir()
        val server = MockWebServer()
        server.start()
        try {
            val modelBytes = ByteArray(2048) { (it * 7).toByte() }
            val modelSha = sha256Hex(modelBytes)
            val ppBytes = buildStoredPpArchive(
                linkedMapOf(
                    "plugin.toml" to "id = \"pitta.classifier.birdtrace\"\n".toByteArray(),
                    "birdtrace.onnx" to modelBytes,
                    "trailing.txt" to "tail-data".repeat(128).toByteArray()
                )
            )
            val archiveSha = sha256Hex(ppBytes)
            val baseUrl = server.url("/").toString()

            val registryJson = """
                {
                  "schema": 1,
                  "mirrors": ["$baseUrl"],
                  "plugins": [
                    {
                      "id": "pitta.classifier.birdtrace",
                      "targets": ["desktop", "android"],
                      "releases": [
                        {
                          "version": "1.0.0",
                          "pittaVersion": ">=0.2.0",
                          "archive": "pitta.classifier.birdtrace-1.0.0.pp",
                          "sizeBytes": ${ppBytes.size},
                          "sha256": "$archiveSha",
                          "files": [
                            { "path": "birdtrace.onnx", "sizeBytes": ${modelBytes.size}, "sha256": "$modelSha" }
                          ]
                        }
                      ]
                    }
                  ]
                }
            """.trimIndent()

            // 1. Valid download
            server.enqueue(MockResponse().setResponseCode(200).setBody(registryJson))
            server.enqueue(MockResponse().setResponseCode(200).setBody(Buffer().write(ppBytes)))

            val progressEvents = mutableListOf<Pair<Long, Long>>()
            val res = BirdTraceModelStore.downloadFromRegistry(
                targetDir = dir,
                registryUrl = server.url("/registry.json").toString(),
                client = OkHttpClient(),
                minValidBytes = 512L,
                onProgress = { got, total -> progressEvents.add(got to total) }
            )
            assertTrue(res.isSuccess)
            val installed = res.getOrThrow()
            assertArrayEquals(modelBytes, installed.readBytes())
            assertTrue(progressEvents.isNotEmpty())
            assertEquals(ppBytes.size.toLong(), progressEvents.last().first)

            // 2. Tampered archive (trailing byte modified so archive SHA-256 fails while model entry SHA-256 matches)
            val tamperedRegistry = registryJson.replace(archiveSha, "f".repeat(64))
            val dir2 = File(dir, "tampered")
            server.enqueue(MockResponse().setResponseCode(200).setBody(tamperedRegistry))
            server.enqueue(MockResponse().setResponseCode(200).setBody(Buffer().write(ppBytes)))

            val badRes = BirdTraceModelStore.downloadFromRegistry(
                targetDir = dir2,
                registryUrl = server.url("/registry.json").toString(),
                client = OkHttpClient(),
                minValidBytes = 512L
            )
            assertTrue(badRes.isFailure)
            assertTrue(badRes.exceptionOrNull()!!.message!!.contains("SHA-256"))
            assertFalse(File(dir2, BirdTraceModelStore.MODEL_FILE_NAME).exists())
        } finally {
            server.shutdown()
            dir.deleteRecursively()
        }
    }
}
