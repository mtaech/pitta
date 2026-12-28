package cn.cyber_nest.pica.core.birdreport

import org.json.JSONArray
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.charset.StandardCharsets
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.spec.IvParameterSpec
import javax.crypto.spec.SecretKeySpec

class BirdReportClientTest {

    private val aesKey = "C8EB5514AF5ADDB94B2207B08C66601C".toByteArray(StandardCharsets.UTF_8)
    private val aesIv = "55DD79C6F04E1A67".toByteArray(StandardCharsets.UTF_8)

    private fun encrypt(plain: String): String {
        val cipher = Cipher.getInstance("AES/CBC/PKCS5Padding")
        cipher.init(Cipher.ENCRYPT_MODE, SecretKeySpec(aesKey, "AES"), IvParameterSpec(aesIv))
        val encrypted = cipher.doFinal(plain.toByteArray(StandardCharsets.UTF_8))
        return Base64.getEncoder().encodeToString(encrypted)
    }

    @Test
    fun testDecryptRoundtrip() {
        val sampleJson = """[{"taxon_id":4951,"taxon_name":"鳞头树莺","latinname":"Urosphena squameiceps"}]"""
        val encrypted = encrypt(sampleJson)

        val decrypted = BirdReportClient.decrypt(encrypted)
        assertEquals(sampleJson, decrypted)

        val arr = JSONArray(decrypted)
        assertEquals(1, arr.length())
        val obj = arr.getJSONObject(0)
        assertEquals("鳞头树莺", obj.getString("taxon_name"))
        assertEquals("Urosphena squameiceps", obj.getString("latinname"))
        assertEquals(4951L, obj.getLong("taxon_id"))
    }

    @Test
    fun testDecryptWithTrailingBytes() {
        // 观鸟中心有时候末尾有 PKCS 杂质或者多余字符，验证截断逻辑
        val sampleJson = """[{"taxon_id":1147,"taxon_name":"乌鸫"}]"""
        val encrypted = encrypt(sampleJson)
        val decrypted = BirdReportClient.decrypt(encrypted)
        assertTrue(decrypted.endsWith("]"))
        assertEquals(sampleJson, decrypted)
    }
}
