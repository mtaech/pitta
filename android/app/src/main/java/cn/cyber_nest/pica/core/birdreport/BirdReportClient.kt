package cn.cyber_nest.pica.core.birdreport

import android.util.Log
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONArray
import org.json.JSONObject
import java.io.IOException
import java.nio.charset.StandardCharsets
import java.util.Base64
import java.util.concurrent.TimeUnit
import javax.crypto.Cipher
import javax.crypto.spec.IvParameterSpec
import javax.crypto.spec.SecretKeySpec

class BirdReportAuthException(message: String) : Exception(message)

/**
 * 中国观鸟记录中心 (birdreport.cn) 会员中心客户端
 *
 * 核心通信逻辑逆向自网页端 /member/login.html 及用户中心 API。
 * 遵循严格的数据隐私约束：所有请求仅与 api.birdreport.cn 直接通信，
 * 绝不上报任何私有凭据或记录至第三方。
 */
class BirdReportClient(
    private val client: OkHttpClient = OkHttpClient.Builder()
        .connectTimeout(15, TimeUnit.SECONDS)
        .readTimeout(30, TimeUnit.SECONDS)
        .build()
) {
    companion object {
        private const val TAG = "BirdReportClient"
        const val BASE_URL = "https://api.birdreport.cn"
        const val WEB_URL = "https://www.birdreport.cn"
        const val UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 " +
                "(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"

        private val AES_KEY = "C8EB5514AF5ADDB94B2207B08C66601C".toByteArray(StandardCharsets.UTF_8)
        private val AES_IV = "55DD79C6F04E1A67".toByteArray(StandardCharsets.UTF_8)
        private val JSON_MEDIA_TYPE = "application/json; charset=utf-8".toMediaType()

        /**
         * 解密响应中的 data 密文 (AES-256-CBC + PKCS#5/7)
         */
        fun decrypt(payload: String): String {
            val trimmed = payload.trim()
            val raw = Base64.getDecoder().decode(trimmed)
            val cipher = Cipher.getInstance("AES/CBC/PKCS5Padding")
            val keySpec = SecretKeySpec(AES_KEY, "AES")
            val ivSpec = IvParameterSpec(AES_IV)
            cipher.init(Cipher.DECRYPT_MODE, keySpec, ivSpec)
            val decryptedBytes = cipher.doFinal(raw)
            var text = String(decryptedBytes, StandardCharsets.UTF_8)
            val idx = text.lastIndexOf("]")
            if (idx >= 0) {
                text = text.substring(0, idx + 1)
            }
            return text
        }
    }

    private fun buildHeaders(referer: String, token: String? = null): Request.Builder {
        val builder = Request.Builder()
            .header("User-Agent", UA)
            .header("Referer", referer)
            .header("Origin", WEB_URL)
            .header("X-Requested-With", "XMLHttpRequest")
            .header("Accept", "application/json, text/javascript, */*; q=0.01")
        if (!token.isNullOrBlank()) {
            builder.header("X-Auth-Token", token)
        }
        return builder
    }

    /**
     * 获取登录图形验证码
     * GET /member/system/auth/kaptcha?t={timestamp}
     */
    suspend fun getCaptcha(): Result<CaptchaData> = withContext(Dispatchers.IO) {
        try {
            val url = "$BASE_URL/member/system/auth/kaptcha?t=${System.currentTimeMillis()}"
            val request = buildHeaders("$WEB_URL/member/login.html")
                .url(url)
                .get()
                .build()

            client.newCall(request).execute().use { response ->
                val bodyStr = response.body?.string() ?: ""
                if (!response.isSuccessful) {
                    return@withContext Result.failure(IOException("获取验证码网络失败: HTTP ${response.code}"))
                }
                val json = JSONObject(bodyStr)
                val code = json.optInt("code", -1)
                if (code != 0 && code != 200) {
                    val msg = json.optString("msg", "获取验证码失败")
                    return@withContext Result.failure(IOException(msg))
                }
                val dataObj = json.getJSONObject("data")
                val authToken = dataObj.getString("authToken")
                var imgBase64 = dataObj.getString("image")
                if (imgBase64.contains(",")) {
                    imgBase64 = imgBase64.substringAfter(",")
                }
                Result.success(CaptchaData(authToken = authToken, imageBase64 = imgBase64))
            }
        } catch (e: Exception) {
            Log.e(TAG, "getCaptcha failed", e)
            Result.failure(e)
        }
    }

    /**
     * 提交账号密码与验证码登录
     * POST /member/system/auth/login
     */
    suspend fun login(
        account: String,
        password: String,
        vercode: String,
        authToken: String
    ): Result<BirdReportUser> = withContext(Dispatchers.IO) {
        try {
            val url = "$BASE_URL/member/system/auth/login"
            // 注意：device 必须传入最小 windows json，传 android 等字段会被 WAF 拦截并报验证码错误
            val payload = JSONObject().apply {
                put("account", account)
                put("password", password)
                put("vercode", vercode)
                put("authToken", authToken)
                put("device", "{\"os\":\"windows\"}")
                put("user_agent", UA.lowercase())
            }

            val request = buildHeaders("$WEB_URL/member/login.html")
                .url(url)
                .post(payload.toString().toRequestBody(JSON_MEDIA_TYPE))
                .build()

            client.newCall(request).execute().use { response ->
                val bodyStr = response.body?.string() ?: ""
                if (!response.isSuccessful) {
                    return@withContext Result.failure(IOException("登录请求失败: HTTP ${response.code}"))
                }
                val json = JSONObject(bodyStr)
                val code = json.optInt("code", -1)
                val msg = json.optString("msg", "登录失败")
                if (code != 0 && code != 200) {
                    return@withContext Result.failure(IOException(msg))
                }

                val dataObj = json.optJSONObject("data")
                    ?: return@withContext Result.failure(IOException("登录返回数据格式异常"))

                val token = dataObj.getString("token")
                val id = dataObj.getLong("id")
                val userAccount = dataObj.optString("account", account)
                val username = dataObj.optString("username", userAccount)

                Result.success(
                    BirdReportUser(
                        id = id,
                        account = userAccount,
                        username = username,
                        token = token
                    )
                )
            }
        } catch (e: Exception) {
            Log.e(TAG, "login failed", e)
            Result.failure(e)
        }
    }

    /**
     * 拉取用户全量个人记录（站点 Excel 导出全量接口）
     * POST /member/system/record/excel
     */
    suspend fun fetchAllRecords(token: String): Result<List<BirdReportRecord>> = withContext(Dispatchers.IO) {
        try {
            val url = "$BASE_URL/member/system/record/excel"
            val payload = JSONObject().apply {
                put("ids", "")
            }

            val request = buildHeaders("$WEB_URL/member/index.html", token)
                .url(url)
                .post(payload.toString().toRequestBody(JSON_MEDIA_TYPE))
                .build()

            client.newCall(request).execute().use { response ->
                val bodyStr = response.body?.string() ?: ""
                if (!response.isSuccessful) {
                    return@withContext Result.failure(IOException("拉取记录失败: HTTP ${response.code}"))
                }
                val json = JSONObject(bodyStr)
                val code = json.optInt("code", -1)
                if (code == -902) {
                    return@withContext Result.failure(BirdReportAuthException("登录态已失效，请重新登录"))
                }
                if (code != 0 && code != 200) {
                    val msg = json.optString("msg", "拉取记录失败")
                    return@withContext Result.failure(IOException(msg))
                }

                val rawData = json.opt("data")
                val recordsJsonString = when (rawData) {
                    is String -> decrypt(rawData)
                    is JSONArray -> rawData.toString()
                    else -> "[]"
                }

                val recordsArray = JSONArray(recordsJsonString)
                val list = ArrayList<BirdReportRecord>(recordsArray.length())
                for (i in 0 until recordsArray.length()) {
                    val obj = recordsArray.getJSONObject(i)
                    val taxonId = obj.optLong("taxon_id", -1L)
                    val taxonName = obj.optString("taxon_name", "").trim()
                    val latinName = obj.optString("latinname", "").trim()
                    if (taxonName.isNotEmpty()) {
                        list.add(
                            BirdReportRecord(
                                taxonId = taxonId,
                                taxonName = taxonName,
                                latinName = latinName,
                                englishName = obj.optString("englishname", "").ifBlank { null },
                                startTime = obj.optString("start_time", "").ifBlank { null },
                                endTime = obj.optString("end_time", "").ifBlank { null },
                                pointName = obj.optString("point_name", "").ifBlank { null },
                                cityName = obj.optString("city_name", "").ifBlank { null },
                                provinceName = obj.optString("province_name", "").ifBlank { null },
                                districtName = obj.optString("district_name", "").ifBlank { null },
                                activityId = obj.optLong("activity_id").takeIf { it > 0 },
                                serialId = obj.optString("serial_id", "").ifBlank { null },
                                taxonCount = obj.optInt("taxon_count", 1).coerceAtLeast(1),
                                outsideType = obj.optInt("outside_type", 0)
                            )
                        )
                    }
                }
                Result.success(list)
            }
        } catch (e: Exception) {
            Log.e(TAG, "fetchAllRecords failed", e)
            Result.failure(e)
        }
    }

    /**
     * 查个人总鸟种与报告统计
     * POST /member/system/user/statistics/total
     */
    suspend fun fetchTotalStats(token: String, memberId: Long): Result<BirdReportTotalStats> = withContext(Dispatchers.IO) {
        try {
            val url = "$BASE_URL/member/system/user/statistics/total"
            val payload = JSONObject().apply {
                put("member_id", memberId)
                put("version", "CH4")
                put("start_min_time", "1900-01-01")
                put("start_max_time", "2100-12-31")
            }

            val request = buildHeaders("$WEB_URL/member/index.html", token)
                .url(url)
                .post(payload.toString().toRequestBody(JSON_MEDIA_TYPE))
                .build()

            client.newCall(request).execute().use { response ->
                val bodyStr = response.body?.string() ?: ""
                if (!response.isSuccessful) {
                    return@withContext Result.failure(IOException("查询统计失败: HTTP ${response.code}"))
                }
                val json = JSONObject(bodyStr)
                val code = json.optInt("code", -1)
                if (code == -902) {
                    return@withContext Result.failure(BirdReportAuthException("登录态已失效，请重新登录"))
                }
                if (code != 0 && code != 200) {
                    return@withContext Result.failure(IOException(json.optString("msg", "查询统计失败")))
                }

                val dataRaw = json.opt("data")
                val dataObj = when (dataRaw) {
                    is JSONObject -> dataRaw
                    is String -> JSONObject(decrypt(dataRaw))
                    else -> JSONObject()
                }

                Result.success(
                    BirdReportTotalStats(
                        taxonNum = dataObj.optInt("taxon_num", 0),
                        taxonErrorNum = dataObj.optInt("taxon_error_num", 0),
                        reportNum = dataObj.optInt("report_num", 0),
                        recordNum = dataObj.optInt("record_num", 0)
                    )
                )
            }
        } catch (e: Exception) {
            Log.e(TAG, "fetchTotalStats failed", e)
            Result.failure(e)
        }
    }
}
