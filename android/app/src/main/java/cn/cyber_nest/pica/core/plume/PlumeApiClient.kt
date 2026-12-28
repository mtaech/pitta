package cn.cyber_nest.pica.core.plume

import android.util.Log
import cn.cyber_nest.pica.BuildConfig
import cn.cyber_nest.pica.core.plume.model.*
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import java.io.IOException
import java.util.concurrent.TimeUnit

class PlumeApiClient(
    private val client: OkHttpClient = OkHttpClient.Builder()
        .connectTimeout(10, TimeUnit.SECONDS)
        .readTimeout(15, TimeUnit.SECONDS)
        .build(),
    private val baseUrlOverride: String? = null
) {
    private val tag = "PlumeApiClient"

    private fun getBaseUrl(): String {
        var base = baseUrlOverride ?: BuildConfig.PLUME_API_BASE_URL.trim()
        if (base.isEmpty()) base = "http://10.0.2.2:3000/"
        if (!base.endsWith("/")) base = "$base/"
        return base
    }

    /** token 的拼装统一走 [PlumeAuth]：JSON 接口与音频流必须带同一份凭据。 */
    private fun newRequestBuilder(url: String): Request.Builder =
        PlumeAuth.attach(Request.Builder().url(url))

    suspend fun getMeta(): Result<PlumeMetaResponse> = withContext(Dispatchers.IO) {
        try {
            val url = "${getBaseUrl()}api/meta"
            val request = newRequestBuilder(url).build()
            client.newCall(request).execute().use { response ->
                val body = response.body?.string() ?: ""
                if (!response.isSuccessful) {
                    val errMsg = extractErrorMessage(response.code, body)
                    return@withContext Result.failure(IOException(errMsg))
                }
                val meta = PlumeJsonParser.parseMeta(body)
                Result.success(meta)
            }
        } catch (e: Exception) {
            Log.w(tag, "Failed to fetch meta", e)
            Result.failure(e)
        }
    }

    suspend fun getObservations(
        province: String? = null,
        city: String? = null,
        locId: String? = null,
        species: String? = null,
        family: String? = null,
        days: Int = 30,
        notable: Boolean = false,
        hotspotOnly: Boolean = false,
        limit: Int = 50,
        offset: Int = 0,
        /** 只看含 eBird 人工审核记录的组（服务端 `reviewed=1`）。 */
        reviewed: Boolean = false,
        /** 组排序：latest（默认）/ taxon / count；null 不带参数，走服务端默认 latest。 */
        sort: String? = null,
        /** 精确到种的鸟种 id（`/api/species` 的 id）；与 [species] 正交，同时给则都要满足。 */
        speciesId: Long? = null,
    ): Result<PlumeObservationsResponse> = withContext(Dispatchers.IO) {
        try {
            val base = getBaseUrl()
            val urlBuilder = "${base}api/observations".toHttpUrlOrNull()?.newBuilder()
                ?: return@withContext Result.failure(IllegalArgumentException("Invalid Base URL: $base"))

            if (!province.isNullOrBlank()) urlBuilder.addQueryParameter("province", province)
            if (!city.isNullOrBlank()) urlBuilder.addQueryParameter("city", city)
            if (!locId.isNullOrBlank()) urlBuilder.addQueryParameter("loc_id", locId)
            if (!species.isNullOrBlank()) urlBuilder.addQueryParameter("species", species)
            if (!family.isNullOrBlank()) urlBuilder.addQueryParameter("family", family)
            // days 默认 30；契约上限也是 30，只有偏离默认时才显式带参数（服务端 0 会钳到 1）。
            if (days in 1..29) urlBuilder.addQueryParameter("days", days.toString())
            if (notable) urlBuilder.addQueryParameter("notable", "true")
            if (hotspotOnly) urlBuilder.addQueryParameter("hotspot_only", "true")
            if (reviewed) urlBuilder.addQueryParameter("reviewed", "true")
            if (!sort.isNullOrBlank()) urlBuilder.addQueryParameter("sort", sort)
            if (speciesId != null && speciesId > 0) {
                urlBuilder.addQueryParameter("species_id", speciesId.toString())
            }
            urlBuilder.addQueryParameter("limit", limit.coerceIn(1, 200).toString())
            urlBuilder.addQueryParameter("offset", offset.coerceAtLeast(0).toString())

            val request = newRequestBuilder(urlBuilder.build().toString()).build()
            client.newCall(request).execute().use { response ->
                val body = response.body?.string() ?: ""
                if (!response.isSuccessful) {
                    val errMsg = extractErrorMessage(response.code, body)
                    return@withContext Result.failure(IOException(errMsg))
                }
                val result = PlumeJsonParser.parseObservations(body)
                Result.success(result)
            }
        } catch (e: Exception) {
            Log.w(tag, "Failed to fetch observations", e)
            Result.failure(e)
        }
    }

    suspend fun getSpecies(
        q: String? = null,
        family: String? = null,
        order: String? = null,
        prot: String? = null,
        iucn: String? = null,
        image: Boolean = false,
        sound: Boolean = false,
        divergent: Boolean = false,
        recent: Boolean = false,
        limit: Int = 100,
        offset: Int = 0
    ): Result<PlumeSpeciesCatalogResponse> = withContext(Dispatchers.IO) {
        try {
            val base = getBaseUrl()
            val urlBuilder = "${base}api/species".toHttpUrlOrNull()?.newBuilder()
                ?: return@withContext Result.failure(IllegalArgumentException("Invalid Base URL: $base"))

            if (!q.isNullOrBlank()) urlBuilder.addQueryParameter("q", q)
            if (!family.isNullOrBlank()) urlBuilder.addQueryParameter("family", family)
            if (!order.isNullOrBlank()) urlBuilder.addQueryParameter("order", order)
            if (!prot.isNullOrBlank()) urlBuilder.addQueryParameter("prot", prot)
            if (!iucn.isNullOrBlank()) urlBuilder.addQueryParameter("iucn", iucn)
            if (image) urlBuilder.addQueryParameter("image", "1")
            if (sound) urlBuilder.addQueryParameter("sound", "1")
            if (divergent) urlBuilder.addQueryParameter("divergent", "1")
            if (recent) urlBuilder.addQueryParameter("recent", "1")
            urlBuilder.addQueryParameter("limit", limit.coerceIn(1, 100).toString())
            urlBuilder.addQueryParameter("offset", offset.coerceAtLeast(0).toString())

            val request = newRequestBuilder(urlBuilder.build().toString()).build()
            client.newCall(request).execute().use { response ->
                val body = response.body?.string() ?: ""
                if (!response.isSuccessful) {
                    val errMsg = extractErrorMessage(response.code, body)
                    return@withContext Result.failure(IOException(errMsg))
                }
                val result = PlumeJsonParser.parseSpeciesCatalog(body)
                Result.success(result)
            }
        } catch (e: Exception) {
            Log.w(tag, "Failed to fetch species catalog", e)
            Result.failure(e)
        }
    }

    /**
     * 单个鸟种详情：`GET /api/species/{id}`。
     * 响应是列表条目的超集，额外带 recent_days / recent / images / sounds。
     *
     * id 不存在时后端回 404（错误体 `{"error":{"code":"not_found","message":"..."}}`）：
     * 这里统一转成 [Result.failure]（IOException），消息优先取错误体里的 message，
     * 拿不到时给出人话兜底，调用方直接把 message 显示给用户即可。
     */
    suspend fun getSpeciesDetail(id: Long): Result<PlumeSpeciesDetail> = withContext(Dispatchers.IO) {
        try {
            val url = "${getBaseUrl()}api/species/$id"
            val request = newRequestBuilder(url).build()
            client.newCall(request).execute().use { response ->
                val body = response.body?.string() ?: ""
                if (!response.isSuccessful) {
                    return@withContext Result.failure(IOException(extractErrorMessage(response.code, body)))
                }
                Result.success(PlumeJsonParser.parseSpeciesDetail(body))
            }
        } catch (e: Exception) {
            Log.w(tag, "Failed to fetch species detail $id", e)
            Result.failure(e)
        }
    }

    /**
     * 单个鸟种在各名录下的名称对照：`GET /api/species/{id}/checklists`。
     */
    suspend fun getSpeciesChecklists(id: Long): Result<List<PlumeSpeciesChecklistName>> =
        withContext(Dispatchers.IO) {
            try {
                val url = "${getBaseUrl()}api/species/$id/checklists"
                val request = newRequestBuilder(url).build()
                client.newCall(request).execute().use { response ->
                    val body = response.body?.string() ?: ""
                    if (!response.isSuccessful) {
                        return@withContext Result.failure(IOException(extractErrorMessage(response.code, body)))
                    }
                    Result.success(PlumeJsonParser.parseSpeciesChecklists(body))
                }
            } catch (e: Exception) {
                Log.w(tag, "Failed to fetch species checklists $id", e)
                Result.failure(e)
            }
        }

    /**
     * 鸟名播报：`POST /api/species/{id}/tts`（站点念的大陆主名，服务端合成一次后缓存于 OSS）。
     *
     * 不吃请求体，念什么由 id 查库决定。首次合成通常要等几秒；之后命中缓存就快了。
     * 服务端没配 OSS 或语音上游时回 503，物种不存在回 404，没有中文名回 400——
     * 调用方拿 failure 回退自己的名字音频即可。返回可直接播放的绝对地址。
     */
    suspend fun synthesizeName(speciesId: Long): Result<String> = withContext(Dispatchers.IO) {
        try {
            val url = "${getBaseUrl()}api/species/$speciesId/tts"
            val request = newRequestBuilder(url)
                .post(ByteArray(0).toRequestBody(null))
                .build()
            client.newCall(request).execute().use { response ->
                val body = response.body?.string() ?: ""
                if (!response.isSuccessful) {
                    return@withContext Result.failure(IOException(extractErrorMessage(response.code, body)))
                }
                val audio = JSONObject(body).optString("url")
                if (audio.isBlank()) {
                    return@withContext Result.failure(IOException("响应缺少 url 字段"))
                }
                Result.success(resolveUrl(audio))
            }
        } catch (e: Exception) {
            Log.w(tag, "Failed to synthesize name for species $speciesId", e)
            Result.failure(e)
        }
    }

    /**
     * 把后端返回的相对路径补成可直接请求的绝对地址。
     *
     * - 绝对 URL（http:// 或 https://）原样返回——物种配图是 OSS 绝对地址；
     * - 以 `/` 开头的路径补到 baseUrl 后面——录音的 `url` 是
     *   `/api/sounds/<xc_id>/audio` 这种同源代理路径，播放前必须先过这个方法。
     */
    fun resolveUrl(path: String): String {
        if (path.startsWith("http://") || path.startsWith("https://")) return path
        val base = getBaseUrl()
        return if (path.startsWith("/")) base.trimEnd('/') + path else base + path
    }

    suspend fun getHotspots(
        province: String? = null,
        city: String? = null,
        q: String? = null,
        limit: Int = 50
    ): Result<PlumeHotspotsResponse> = withContext(Dispatchers.IO) {
        try {
            val base = getBaseUrl()
            val urlBuilder = "${base}api/hotspots".toHttpUrlOrNull()?.newBuilder()
                ?: return@withContext Result.failure(IllegalArgumentException("Invalid Base URL: $base"))

            if (!province.isNullOrBlank()) urlBuilder.addQueryParameter("province", province)
            if (!city.isNullOrBlank()) urlBuilder.addQueryParameter("city", city)
            if (!q.isNullOrBlank()) urlBuilder.addQueryParameter("q", q)
            urlBuilder.addQueryParameter("limit", limit.coerceIn(1, 500).toString())

            val request = newRequestBuilder(urlBuilder.build().toString()).build()
            client.newCall(request).execute().use { response ->
                val body = response.body?.string() ?: ""
                if (!response.isSuccessful) {
                    val errMsg = extractErrorMessage(response.code, body)
                    return@withContext Result.failure(IOException(errMsg))
                }
                val result = PlumeJsonParser.parseHotspots(body)
                Result.success(result)
            }
        } catch (e: Exception) {
            Log.w(tag, "Failed to fetch hotspots", e)
            Result.failure(e)
        }
    }

    suspend fun getRegions(): Result<PlumeRegionsResponse> = withContext(Dispatchers.IO) {
        try {
            val url = "${getBaseUrl()}api/regions"
            val request = newRequestBuilder(url).build()
            client.newCall(request).execute().use { response ->
                val body = response.body?.string() ?: ""
                if (!response.isSuccessful) {
                    val errMsg = extractErrorMessage(response.code, body)
                    return@withContext Result.failure(IOException(errMsg))
                }
                val result = PlumeJsonParser.parseRegions(body)
                Result.success(result)
            }
        } catch (e: Exception) {
            Log.w(tag, "Failed to fetch regions", e)
            Result.failure(e)
        }
    }

    private fun extractErrorMessage(statusCode: Int, responseBody: String): String {
        try {
            val json = JSONObject(responseBody)
            val errObj = json.optJSONObject("error")
            val message = errObj?.optString("message")
            if (!message.isNullOrBlank()) return message
        } catch (_: Exception) {
        }
        return when (statusCode) {
            400 -> "请求参数错误 (HTTP 400)"
            401 -> "缺少或无效的 API Token，请在配置中填入正确的 PLUME_API_TOKEN"
            403 -> "没有权限执行这个操作 (HTTP 403)"
            404 -> "未找到相关数据 (HTTP 404)"
            429 -> "请求过于频繁，服务器限流中，请稍后再试"
            // 服务端依赖没配或上游挂了（OSS/语音合成/图片源），重试可能就好
            503 -> "服务暂不可用，请稍后再试 (HTTP 503)"
            500 -> "PlumeWire 服务器内部错误 (HTTP 500)"
            else -> "请求失败 (HTTP $statusCode)"
        }
    }
}
