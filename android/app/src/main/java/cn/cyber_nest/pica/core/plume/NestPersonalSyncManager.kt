package cn.cyber_nest.pica.core.plume

import android.content.Context
import cn.cyber_nest.pica.BuildConfig
import cn.cyber_nest.pica.core.database.PicaDatabase
import cn.cyber_nest.pica.core.database.entity.BirdingTripEntity
import cn.cyber_nest.pica.core.database.entity.ObservationRecordEntity
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONArray
import org.json.JSONObject
import java.io.IOException
import java.time.Instant
import java.util.Locale
import java.util.concurrent.TimeUnit

data class NestSyncCredentials(
    val serverUrl: String,
    val username: String,
    val sessionToken: String,
    val lastSyncAt: String
) {
    val isLoggedIn: Boolean get() = serverUrl.isNotBlank() && sessionToken.isNotBlank()
}

data class NestSyncSummary(
    val acceptedTrips: Int,
    val skippedTrips: Int,
    val acceptedObservations: Int,
    val skippedObservations: Int,
    val pulledTrips: Int,
    val pulledObservations: Int,
    val serverTime: String
)

/**
 * Nest 个人观鸟行程与目击双向增量同步管理器（对接 `/api/auth/login` 与 `/api/me/sync`）。
 */
object NestPersonalSyncManager {

    private const val PREFS_NAME = "nest_personal_sync"
    private const val KEY_SERVER_URL = "server_url"
    private const val KEY_USERNAME = "username"
    private const val KEY_SESSION_TOKEN = "session_token"
    private const val KEY_LAST_SYNC_AT = "last_sync_at"
    private val JSON_MEDIA = "application/json; charset=utf-8".toMediaType()

    private val client: OkHttpClient by lazy {
        OkHttpClient.Builder()
            .connectTimeout(12, TimeUnit.SECONDS)
            .readTimeout(25, TimeUnit.SECONDS)
            .build()
    }

    fun loadCredentials(context: Context): NestSyncCredentials {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val defaultUrl = BuildConfig.PLUME_API_BASE_URL.trim().trimEnd('/')
        return NestSyncCredentials(
            serverUrl = prefs.getString(KEY_SERVER_URL, defaultUrl).orEmpty().trim().trimEnd('/'),
            username = prefs.getString(KEY_USERNAME, "").orEmpty().trim(),
            sessionToken = prefs.getString(KEY_SESSION_TOKEN, "").orEmpty().trim(),
            lastSyncAt = prefs.getString(KEY_LAST_SYNC_AT, "").orEmpty().trim()
        )
    }

    fun clearCredentials(context: Context) {
        context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .remove(KEY_USERNAME)
            .remove(KEY_SESSION_TOKEN)
            .remove(KEY_LAST_SYNC_AT)
            .apply()
    }

    suspend fun login(
        context: Context,
        serverUrl: String,
        username: String,
        password: String
    ): Result<NestSyncCredentials> = withContext(Dispatchers.IO) {
        runCatching {
            val base = serverUrl.trim().trimEnd('/')
            if (base.isEmpty()) error("请先填写 Nest 服务端地址")
            val body = JSONObject()
                .put("username", username.trim())
                .put("password", password)
                .toString()
                .toRequestBody(JSON_MEDIA)

            val reqBuilder = Request.Builder()
                .url("$base/api/auth/login")
                .post(body)
            attachApiTokenIfNeeded(reqBuilder)

            client.newCall(reqBuilder.build()).execute().use { resp ->
                val text = resp.body?.string().orEmpty()
                if (!resp.isSuccessful) {
                    throw IOException(extractError(resp.code, text))
                }
                val json = JSONObject(text)
                val token = json.optString("session_token", "").trim()
                val user = json.optString("username", username.trim())
                if (token.isEmpty()) {
                    throw IOException("服务端未返回 session_token，请确认已升级至 Phase 2.1+")
                }
                context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                    .edit()
                    .putString(KEY_SERVER_URL, base)
                    .putString(KEY_USERNAME, user)
                    .putString(KEY_SESSION_TOKEN, token)
                    .apply()
                loadCredentials(context)
            }
        }
    }

    suspend fun syncNow(context: Context, db: PicaDatabase): Result<NestSyncSummary> =
        withContext(Dispatchers.IO) {
            runCatching {
                val creds = loadCredentials(context)
                if (!creds.isLoggedIn) error("尚未登录 Nest 同步账号")

                val tripDao = db.birdingTripDao()
                val obsDao = db.observationRecordDao()
                val speciesList = db.birdSpeciesDao().getAllSpecies().first()
                val speciesById = speciesList.associateBy { it.id }
                val speciesBySci = speciesList.associateBy { it.scientificName.trim().lowercase(Locale.US) }
                val speciesByZh = speciesList.associateBy { it.chineseName.trim() }

                val localTrips = tripDao.getAllTrips()
                val tripUidByLocalId = localTrips.associate { it.id to it.clientUid.ifBlank { "android-trip-${it.id}" } }
                val localObs = obsDao.getAllObservationEntities()

                // 1. Push local trips & observations
                val pushJson = buildPushPayloadJson(localTrips, localObs, tripUidByLocalId, speciesById)
                val pushReq = Request.Builder()
                    .url("${creds.serverUrl}/api/me/sync")
                    .post(pushJson.toString().toRequestBody(JSON_MEDIA))
                attachSessionHeaders(pushReq, creds.sessionToken)

                var acceptedTrips = 0
                var skippedTrips = 0
                var acceptedObs = 0
                var skippedObs = 0
                var serverTime = ""

                client.newCall(pushReq.build()).execute().use { resp ->
                    val text = resp.body?.string().orEmpty()
                    if (!resp.isSuccessful) throw IOException(extractError(resp.code, text))
                    val parsed = JSONObject(text)
                    acceptedTrips = parsed.optInt("accepted_trips", 0)
                    skippedTrips = parsed.optInt("skipped_trips", 0)
                    acceptedObs = parsed.optInt("accepted_observations", 0)
                    skippedObs = parsed.optInt("skipped_observations", 0)
                    serverTime = parsed.optString("server_time", "")
                }

                // 2. Pull incremental changes from server (including Desktop pushes)
                val pullUrl = if (creds.lastSyncAt.isNotBlank()) {
                    "${creds.serverUrl}/api/me/sync?since=${java.net.URLEncoder.encode(creds.lastSyncAt, "UTF-8")}"
                } else {
                    "${creds.serverUrl}/api/me/sync"
                }
                val pullReq = Request.Builder().url(pullUrl).get()
                attachSessionHeaders(pullReq, creds.sessionToken)

                var pulledTrips = 0
                var pulledObs = 0

                client.newCall(pullReq.build()).execute().use { resp ->
                    val text = resp.body?.string().orEmpty()
                    if (!resp.isSuccessful) throw IOException(extractError(resp.code, text))
                    val parsed = JSONObject(text)
                    serverTime = parsed.optString("server_time", serverTime)

                    val remoteTrips = parsed.optJSONArray("trips") ?: JSONArray()
                    val remoteTripIdMap = HashMap<String, Long>()
                    for (i in 0 until remoteTrips.length()) {
                        val obj = remoteTrips.getJSONObject(i)
                        val uid = obj.optString("client_uid", "").trim()
                        if (uid.isEmpty()) continue
                        val deletedAt = obj.optString("deleted_at", "").takeIf { !obj.isNull("deleted_at") && it.isNotBlank() }
                        val existing = tripDao.getTripByClientUid(uid)
                        if (deletedAt != null) {
                            if (existing != null) tripDao.delete(existing)
                            continue
                        }
                        val remoteUpdated = parseRfc3339Millis(obj.optString("updated_at", "")) ?: System.currentTimeMillis()
                        if (existing != null && existing.updatedAt >= remoteUpdated) {
                            remoteTripIdMap[uid] = existing.id
                            continue
                        }
                        val entity = BirdingTripEntity(
                            id = existing?.id ?: 0,
                            title = obj.optString("title", "观鸟行程"),
                            locationName = obj.optString("location_name", ""),
                            startTime = parseRfc3339Millis(obj.optString("start_time", "")) ?: System.currentTimeMillis(),
                            endTime = obj.optString("end_time", "").takeIf { !obj.isNull("end_time") && it.isNotBlank() }?.let(::parseRfc3339Millis),
                            startLatitude = if (obj.isNull("start_lat")) null else obj.optDouble("start_lat"),
                            startLongitude = if (obj.isNull("start_lng")) null else obj.optDouble("start_lng"),
                            protocol = obj.optString("protocol", "Incidental"),
                            distanceKm = if (obj.isNull("distance_km")) null else obj.optDouble("distance_km"),
                            durationMinutes = if (obj.isNull("duration_minutes")) null else obj.optInt("duration_minutes"),
                            notes = obj.optString("notes", "").takeIf { !obj.isNull("notes") && it.isNotBlank() },
                            isCompleted = obj.optBoolean("is_completed", false),
                            clientUid = uid,
                            updatedAt = remoteUpdated
                        )
                        val savedId = tripDao.insert(entity)
                        remoteTripIdMap[uid] = if (existing != null) existing.id else savedId
                        pulledTrips++
                    }

                    val remoteObs = parsed.optJSONArray("observations") ?: JSONArray()
                    for (i in 0 until remoteObs.length()) {
                        val obj = remoteObs.getJSONObject(i)
                        val uid = obj.optString("client_uid", "").trim()
                        if (uid.isEmpty()) continue
                        val deletedAt = obj.optString("deleted_at", "").takeIf { !obj.isNull("deleted_at") && it.isNotBlank() }
                        val existing = obsDao.getByClientUid(uid)
                        if (deletedAt != null) {
                            if (existing != null) obsDao.delete(existing)
                            continue
                        }
                        val remoteUpdated = parseRfc3339Millis(obj.optString("updated_at", "")) ?: System.currentTimeMillis()
                        if (existing != null && existing.updatedAt >= remoteUpdated) continue

                        val sci = obj.optString("sci_name", "").trim()
                        val zh = obj.optString("zh_name", "").trim()
                        val matchedSpecies = speciesBySci[sci.lowercase(Locale.US)] ?: speciesByZh[zh]
                            ?: continue // 仅落库本地名录存在的物种（外键约束 bird_species.id）

                        val tripUid = obj.optString("trip_client_uid", "").takeIf { !obj.isNull("trip_client_uid") && it.isNotBlank() }
                        val localTripId = tripUid?.let { u ->
                            remoteTripIdMap[u] ?: tripDao.getTripByClientUid(u)?.id
                        }
                        val photoList = ArrayList<String>()
                        val photosArr = obj.optJSONArray("photo_urls")
                        if (photosArr != null) {
                            for (p in 0 until photosArr.length()) {
                                val u = photosArr.optString(p, "").trim()
                                if (u.isNotEmpty()) photoList.add(u)
                            }
                        }

                        val entity = ObservationRecordEntity(
                            id = existing?.id ?: 0,
                            tripId = localTripId,
                            speciesId = matchedSpecies.id,
                            count = obj.optInt("count", 1).coerceAtLeast(1),
                            timestamp = parseRfc3339Millis(obj.optString("observed_at", "")) ?: System.currentTimeMillis(),
                            latitude = if (obj.isNull("lat")) 0.0 else obj.optDouble("lat", 0.0),
                            longitude = if (obj.isNull("lng")) 0.0 else obj.optDouble("lng", 0.0),
                            altitude = if (obj.isNull("altitude")) null else obj.optDouble("altitude"),
                            locationName = obj.optString("location_name", "").takeIf { !obj.isNull("location_name") && it.isNotBlank() },
                            photoUris = photoList,
                            notes = obj.optString("notes", "").takeIf { !obj.isNull("notes") && it.isNotBlank() },
                            isLifeFirst = existing?.isLifeFirst ?: false,
                            voiceMemoPath = existing?.voiceMemoPath,
                            clientUid = uid,
                            updatedAt = remoteUpdated
                        )
                        obsDao.insert(entity)
                        pulledObs++
                    }
                }

                if (serverTime.isNotBlank()) {
                    context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                        .edit()
                        .putString(KEY_LAST_SYNC_AT, serverTime)
                        .apply()
                }

                NestSyncSummary(
                    acceptedTrips = acceptedTrips,
                    skippedTrips = skippedTrips,
                    acceptedObservations = acceptedObs,
                    skippedObservations = skippedObs,
                    pulledTrips = pulledTrips,
                    pulledObservations = pulledObs,
                    serverTime = serverTime
                )
            }
        }

    internal fun formatRfc3339(epochMillis: Long): String =
        Instant.ofEpochMilli(epochMillis).toString()

    internal fun parseRfc3339Millis(raw: String): Long? =
        runCatching { Instant.parse(raw.trim()).toEpochMilli() }.getOrNull()

    internal fun buildPushPayloadJson(
        trips: List<BirdingTripEntity>,
        observations: List<ObservationRecordEntity>,
        tripUidByLocalId: Map<Long, String>,
        speciesById: Map<Int, cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity>
    ): JSONObject {
        val tripsArr = JSONArray()
        for (t in trips) {
            val uid = t.clientUid.ifBlank { "android-trip-${t.id}" }
            val obj = JSONObject()
                .put("client_uid", uid)
                .put("source", "android")
                .put("title", t.title)
                .put("location_name", t.locationName)
                .put("start_time", formatRfc3339(t.startTime))
                .put("protocol", t.protocol.ifBlank { "Incidental" })
                .put("is_completed", t.isCompleted)
                .put("updated_at", formatRfc3339(if (t.updatedAt > 0) t.updatedAt else t.startTime))
            if (t.endTime != null) obj.put("end_time", formatRfc3339(t.endTime))
            if (t.startLatitude != null) obj.put("start_lat", t.startLatitude)
            if (t.startLongitude != null) obj.put("start_lng", t.startLongitude)
            if (t.distanceKm != null) obj.put("distance_km", t.distanceKm)
            if (t.durationMinutes != null) obj.put("duration_minutes", t.durationMinutes)
            if (!t.notes.isNullOrBlank()) obj.put("notes", t.notes)
            tripsArr.put(obj)
        }

        val obsArr = JSONArray()
        for (o in observations) {
            val sp = speciesById[o.speciesId] ?: continue
            val uid = o.clientUid.ifBlank { "android-obs-${o.id}" }
            val obj = JSONObject()
                .put("client_uid", uid)
                .put("source", "android")
                .put("sci_name", sp.scientificName)
                .put("zh_name", sp.chineseName)
                .put("count", o.count.coerceAtLeast(1))
                .put("observed_at", formatRfc3339(o.timestamp))
                .put("photo_urls", JSONArray(o.photoUris.filter { it.startsWith("http://") || it.startsWith("https://") }))
                .put("updated_at", formatRfc3339(if (o.updatedAt > 0) o.updatedAt else o.timestamp))
            val tripUid = o.tripId?.let { tripUidByLocalId[it] }
            if (tripUid != null) obj.put("trip_client_uid", tripUid)
            if (o.latitude != 0.0 || o.longitude != 0.0) {
                obj.put("lat", o.latitude)
                obj.put("lng", o.longitude)
            }
            if (o.altitude != null) obj.put("altitude", o.altitude)
            if (!o.locationName.isNullOrBlank()) obj.put("location_name", o.locationName)
            if (!o.notes.isNullOrBlank()) obj.put("notes", o.notes)
            obsArr.put(obj)
        }

        return JSONObject()
            .put("trips", tripsArr)
            .put("observations", obsArr)
    }

    private fun attachApiTokenIfNeeded(builder: Request.Builder) {
        val apiToken = BuildConfig.PLUME_API_TOKEN.trim()
        if (apiToken.isNotEmpty()) {
            builder.header("X-Api-Token", apiToken)
        }
    }

    private fun attachSessionHeaders(builder: Request.Builder, sessionToken: String) {
        attachApiTokenIfNeeded(builder)
        builder.header("Authorization", "Bearer $sessionToken")
    }

    private fun extractError(code: Int, body: String): String {
        val parsed = runCatching {
            val j = JSONObject(body)
            j.optString("message").ifBlank { j.optString("error") }
        }.getOrDefault("")
        return if (parsed.isNotBlank()) "HTTP $code: $parsed" else "HTTP $code"
    }
}
