package cn.cyber_nest.pica.core.export

import androidx.room.withTransaction
import cn.cyber_nest.pica.core.database.PicaDatabase
import cn.cyber_nest.pica.core.database.entity.BirdingTripEntity
import cn.cyber_nest.pica.core.database.entity.ObservationRecordEntity
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import kotlin.math.roundToLong

data class PicaBackupPayload(
    val schemaVersion: Int,
    val exportedAt: Long,
    val trips: List<BirdingTripEntity>,
    val observations: List<ObservationRecordEntity>,
)

data class BackupExportResult(
    val json: String,
    val tripCount: Int,
    val observationCount: Int,
)

data class BackupRestoreResult(
    val insertedTrips: Int,
    val skippedTrips: Int,
    val insertedObservations: Int,
    val skippedObservations: Int,
)

/**
 * 本地观测记录与行程的 JSON 备份 / 恢复服务。
 *
 * 特点：
 * - 带版本号（`format = "pica-backup"`, `schemaVersion = 1`），拒绝无法识别的高版本或损坏文件；
 * - 恢复采用**幂等合并去重**：绝不覆盖或清空本地既有记录，重复导入同一份备份不会产生重复行程或观测；
 * - 行程按 `(title, locationName, startTime, protocol)` 匹配并重映射 `tripId`，观测按内容指纹去重；
 * - 不包含任何登录 Token 或账号信息。
 */
class PicaBackupService(
    private val database: PicaDatabase,
) {

    suspend fun exportBackup(): BackupExportResult = withContext(Dispatchers.IO) {
        val trips = database.birdingTripDao().getAllTrips()
        val observations = database.observationRecordDao().getAllObservationEntities()
        val json = encodeBackup(trips = trips, observations = observations)
        BackupExportResult(
            json = json,
            tripCount = trips.size,
            observationCount = observations.size,
        )
    }

    suspend fun restoreBackupJson(json: String): Result<BackupRestoreResult> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = decodeBackup(json)
            val tripDao = database.birdingTripDao()
            val obsDao = database.observationRecordDao()
            val speciesDao = database.birdSpeciesDao()

            database.withTransaction {
                val existingTrips = tripDao.getAllTrips()
                val existingObservations = obsDao.getAllObservationEntities()
                val validSpeciesIds = speciesDao.getAllSpecies().first().mapTo(HashSet()) { it.id }

                mergeIntoStore(
                    payload = payload,
                    existingTrips = existingTrips,
                    existingObservations = existingObservations,
                    validSpeciesIds = validSpeciesIds,
                    insertTrip = { trip -> tripDao.insert(trip) },
                    insertObservation = { obs -> obsDao.insert(obs) },
                )
            }
        }
    }

    companion object {
        const val FORMAT_NAME = "pica-backup"
        const val CURRENT_SCHEMA_VERSION = 1

        private data class TripKey(
            val title: String,
            val locationName: String,
            val startTime: Long,
            val protocol: String,
        )

        private data class ObservationKey(
            val speciesId: Int,
            val timestamp: Long,
            val count: Int,
            val latE5: Long,
            val lngE5: Long,
            val locationName: String,
            val notes: String,
        )

        private fun tripKeyOf(trip: BirdingTripEntity): TripKey = TripKey(
            title = trip.title.trim(),
            locationName = trip.locationName.trim(),
            startTime = trip.startTime,
            protocol = trip.protocol.trim(),
        )

        private fun observationKeyOf(obs: ObservationRecordEntity): ObservationKey = ObservationKey(
            speciesId = obs.speciesId,
            timestamp = obs.timestamp,
            count = obs.count,
            latE5 = (obs.latitude * 100_000.0).roundToLong(),
            lngE5 = (obs.longitude * 100_000.0).roundToLong(),
            locationName = obs.locationName?.trim().orEmpty(),
            notes = obs.notes?.trim().orEmpty(),
        )

        fun encodeBackup(
            trips: List<BirdingTripEntity>,
            observations: List<ObservationRecordEntity>,
            exportedAt: Long = System.currentTimeMillis(),
        ): String {
            val root = JSONObject()
            root.put("format", FORMAT_NAME)
            root.put("schemaVersion", CURRENT_SCHEMA_VERSION)
            root.put("exportedAt", exportedAt)

            val tripsArr = JSONArray()
            for (trip in trips) {
                tripsArr.put(JSONObject().apply {
                    put("id", trip.id)
                    put("title", trip.title)
                    put("locationName", trip.locationName)
                    put("startTime", trip.startTime)
                    if (trip.endTime != null) put("endTime", trip.endTime)
                    if (trip.startLatitude != null) put("startLatitude", trip.startLatitude)
                    if (trip.startLongitude != null) put("startLongitude", trip.startLongitude)
                    put("protocol", trip.protocol)
                    if (trip.distanceKm != null) put("distanceKm", trip.distanceKm)
                    if (trip.durationMinutes != null) put("durationMinutes", trip.durationMinutes)
                    if (trip.notes != null) put("notes", trip.notes)
                    put("isCompleted", trip.isCompleted)
                    put("clientUid", trip.clientUid)
                    put("updatedAt", trip.updatedAt)
                })
            }
            root.put("trips", tripsArr)

            val obsArr = JSONArray()
            for (obs in observations) {
                obsArr.put(JSONObject().apply {
                    put("id", obs.id)
                    if (obs.tripId != null) put("tripId", obs.tripId)
                    put("speciesId", obs.speciesId)
                    put("count", obs.count)
                    put("timestamp", obs.timestamp)
                    put("latitude", obs.latitude)
                    put("longitude", obs.longitude)
                    if (obs.altitude != null) put("altitude", obs.altitude)
                    if (obs.locationName != null) put("locationName", obs.locationName)
                    put("photoUris", JSONArray(obs.photoUris))
                    if (obs.notes != null) put("notes", obs.notes)
                    put("isLifeFirst", obs.isLifeFirst)
                    if (obs.voiceMemoPath != null) put("voiceMemoPath", obs.voiceMemoPath)
                    put("clientUid", obs.clientUid)
                    put("updatedAt", obs.updatedAt)
                })
            }
            root.put("observations", obsArr)

            return root.toString(2)
        }

        fun decodeBackup(json: String): PicaBackupPayload {
            val root = JSONObject(json)
            val format = root.optString("format", "")
            require(format == FORMAT_NAME) { "不是有效的 Pica 备份文件" }

            val version = root.optInt("schemaVersion", -1)
            require(version in 1..CURRENT_SCHEMA_VERSION) {
                "不支持的备份版本（v$version），请更新应用后再恢复"
            }

            val exportedAt = root.optLong("exportedAt", 0L)
            val tripsArr = root.optJSONArray("trips") ?: JSONArray()
            val trips = ArrayList<BirdingTripEntity>(tripsArr.length())
            for (i in 0 until tripsArr.length()) {
                val obj = tripsArr.getJSONObject(i)
                trips.add(
                    BirdingTripEntity(
                        id = obj.optLong("id", 0L),
                        title = obj.optString("title", ""),
                        locationName = obj.optString("locationName", ""),
                        startTime = obj.getLong("startTime"),
                        endTime = obj.optNullableLong("endTime"),
                        startLatitude = obj.optNullableDouble("startLatitude"),
                        startLongitude = obj.optNullableDouble("startLongitude"),
                        protocol = obj.optString("protocol", "Stationary").ifBlank { "Stationary" },
                        distanceKm = obj.optNullableDouble("distanceKm"),
                        durationMinutes = obj.optNullableInt("durationMinutes"),
                        notes = obj.optNullableString("notes"),
                        isCompleted = obj.optBoolean("isCompleted", false),
                        clientUid = obj.optNullableString("clientUid")?.takeIf { it.isNotBlank() }
                            ?: "android-trip-${obj.optLong("id", 0L)}",
                        updatedAt = obj.optNullableLong("updatedAt") ?: obj.getLong("startTime"),
                    )
                )
            }

            val obsArr = root.optJSONArray("observations") ?: JSONArray()
            val observations = ArrayList<ObservationRecordEntity>(obsArr.length())
            for (i in 0 until obsArr.length()) {
                val obj = obsArr.getJSONObject(i)
                val photoUris = ArrayList<String>()
                obj.optJSONArray("photoUris")?.let { arr ->
                    for (j in 0 until arr.length()) {
                        val item = arr.optString(j, "")
                        if (item.isNotBlank()) photoUris.add(item)
                    }
                }
                observations.add(
                    ObservationRecordEntity(
                        id = obj.optLong("id", 0L),
                        tripId = obj.optNullableLong("tripId"),
                        speciesId = obj.getInt("speciesId"),
                        count = obj.optInt("count", 1).coerceAtLeast(1),
                        timestamp = obj.getLong("timestamp"),
                        latitude = obj.optDouble("latitude", 0.0),
                        longitude = obj.optDouble("longitude", 0.0),
                        altitude = obj.optNullableDouble("altitude"),
                        locationName = obj.optNullableString("locationName"),
                        photoUris = photoUris,
                        notes = obj.optNullableString("notes"),
                        isLifeFirst = obj.optBoolean("isLifeFirst", false),
                        voiceMemoPath = obj.optNullableString("voiceMemoPath"),
                        clientUid = obj.optNullableString("clientUid")?.takeIf { it.isNotBlank() }
                            ?: "android-obs-${obj.optLong("id", 0L)}",
                        updatedAt = obj.optNullableLong("updatedAt") ?: obj.getLong("timestamp"),
                    )
                )
            }

            return PicaBackupPayload(
                schemaVersion = version,
                exportedAt = exportedAt,
                trips = trips,
                observations = observations,
            )
        }

        /**
         * 幂等合并算法（纯逻辑，便于 JVM 单测直接验证）：
         * - 既有行程与观测全部保留；
         * - 重复行程跳过但记录 oldTripId → existingTripId 映射；
         * - 重复观测或 speciesId 不在名录中的观测安全跳过。
         */
        suspend fun mergeIntoStore(
            payload: PicaBackupPayload,
            existingTrips: List<BirdingTripEntity>,
            existingObservations: List<ObservationRecordEntity>,
            validSpeciesIds: Set<Int>?,
            insertTrip: suspend (BirdingTripEntity) -> Long,
            insertObservation: suspend (ObservationRecordEntity) -> Long,
        ): BackupRestoreResult {
            val tripIdByKey = HashMap<TripKey, Long>(existingTrips.size)
            for (existing in existingTrips) {
                tripIdByKey.putIfAbsent(tripKeyOf(existing), existing.id)
            }

            val oldToNewTripId = HashMap<Long, Long>()
            var insertedTrips = 0
            var skippedTrips = 0

            for (trip in payload.trips) {
                val key = tripKeyOf(trip)
                val existingId = tripIdByKey[key]
                if (existingId != null) {
                    if (trip.id > 0L) oldToNewTripId[trip.id] = existingId
                    skippedTrips++
                } else {
                    val newId = insertTrip(trip.copy(id = 0L))
                    tripIdByKey[key] = newId
                    if (trip.id > 0L) oldToNewTripId[trip.id] = newId
                    insertedTrips++
                }
            }

            val seenObsKeys = HashSet<ObservationKey>(existingObservations.size)
            for (existing in existingObservations) {
                seenObsKeys.add(observationKeyOf(existing))
            }

            var insertedObs = 0
            var skippedObs = 0

            for (obs in payload.observations) {
                if (validSpeciesIds != null && obs.speciesId !in validSpeciesIds) {
                    skippedObs++
                    continue
                }
                val key = observationKeyOf(obs)
                if (!seenObsKeys.add(key)) {
                    skippedObs++
                    continue
                }
                val mappedTripId = obs.tripId?.let { oldToNewTripId[it] }
                insertObservation(obs.copy(id = 0L, tripId = mappedTripId))
                insertedObs++
            }

            return BackupRestoreResult(
                insertedTrips = insertedTrips,
                skippedTrips = skippedTrips,
                insertedObservations = insertedObs,
                skippedObservations = skippedObs,
            )
        }

        private fun JSONObject.optNullableString(key: String): String? =
            if (!has(key) || isNull(key)) null else optString(key)

        private fun JSONObject.optNullableLong(key: String): Long? =
            if (!has(key) || isNull(key)) null else optLong(key)

        private fun JSONObject.optNullableInt(key: String): Int? =
            if (!has(key) || isNull(key)) null else optInt(key)

        private fun JSONObject.optNullableDouble(key: String): Double? {
            if (!has(key) || isNull(key)) return null
            val v = optDouble(key)
            return if (v.isNaN()) null else v
        }
    }
}
