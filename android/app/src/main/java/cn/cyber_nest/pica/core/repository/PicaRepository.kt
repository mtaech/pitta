package cn.cyber_nest.pica.core.repository

import android.content.Context
import cn.cyber_nest.pica.core.database.PicaDatabase
import cn.cyber_nest.pica.core.database.dao.ObservationWithSpecies
import cn.cyber_nest.pica.core.database.dao.TripWithCount
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.database.entity.BirdingTripEntity
import cn.cyber_nest.pica.core.database.entity.ObservationRecordEntity
import cn.cyber_nest.pica.core.database.seed.BirdSeedData
import cn.cyber_nest.pica.core.model.LifeListStats
import cn.cyber_nest.pica.core.region.RegionLibrary
import cn.cyber_nest.pica.core.voice.VoiceMemoStore
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.firstOrNull
import kotlinx.coroutines.withContext
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

class PicaRepository(
    private val database: PicaDatabase,
    private val context: Context? = null
) {

    private val speciesDao = database.birdSpeciesDao()
    private val tripDao = database.birdingTripDao()
    private val observationDao = database.observationRecordDao()

    private val seedMutex = Mutex()

    suspend fun ensureSeedDataLoaded() = seedMutex.withLock {
        if (speciesDao.getSpeciesCount() < 1000) {
            val birds = withContext(Dispatchers.IO) {
                context?.let { BirdSeedData.loadZheng4BirdsFromAssets(it) }
                    ?: BirdSeedData.commonBirds
            }
            speciesDao.insertAll(birds)
        }
    }

    /** 加载「地区 → 鸟种」关联数据（assets/regions.json + species_regions.json），IO 线程上做阻塞解析 */
    suspend fun ensureRegionDataLoaded() {
        val ctx = context ?: return
        withContext(Dispatchers.IO) {
            RegionLibrary.ensureLoaded(ctx)
        }
    }

    // --- 鸟种库 (Bird Species) ---

    fun getAllSpecies(): Flow<List<BirdSpeciesEntity>> = speciesDao.getAllSpecies()

    fun searchSpecies(query: String): Flow<List<BirdSpeciesEntity>> {
        return if (query.isBlank()) {
            speciesDao.getAllSpecies()
        } else {
            speciesDao.searchSpecies(query.trim())
        }
    }

    fun getAllOrders(): Flow<List<String>> = speciesDao.getAllOrders()

    fun getFamiliesByOrder(orderName: String): Flow<List<String>> =
        speciesDao.getFamiliesByOrder(orderName)

    fun getSpeciesByFamily(familyName: String): Flow<List<BirdSpeciesEntity>> =
        speciesDao.getSpeciesByFamily(familyName)

    suspend fun getSpeciesById(id: Int): BirdSpeciesEntity? = speciesDao.getSpeciesById(id)

    // --- 观鸟行程 (Birding Trips) ---

    fun getAllTrips(): Flow<List<TripWithCount>> = tripDao.getAllTripsWithCount()

    fun getActiveTrip(): Flow<BirdingTripEntity?> = tripDao.getActiveTrip()

    suspend fun startTrip(
        title: String,
        locationName: String,
        protocol: String = "Stationary",
        latitude: Double? = null,
        longitude: Double? = null
    ): Long {
        val trip = BirdingTripEntity(
            title = title.ifBlank { "观鸟行程 - ${System.currentTimeMillis()}" },
            locationName = locationName.ifBlank { "未定地点" },
            startTime = System.currentTimeMillis(),
            startLatitude = latitude,
            startLongitude = longitude,
            protocol = protocol,
            isCompleted = false
        )
        return tripDao.insert(trip)
    }

    suspend fun finishTrip(tripId: Long, notes: String? = null) {
        val trip = tripDao.getTripById(tripId) ?: return
        val now = System.currentTimeMillis()
        val durationMins = ((now - trip.startTime) / (1000 * 60)).toInt()
        val updated = trip.copy(
            endTime = now,
            durationMinutes = durationMins,
            notes = notes ?: trip.notes,
            isCompleted = true
        )
        tripDao.update(updated)
    }

    suspend fun deleteTrip(tripId: Long) {
        val trip = tripDao.getTripById(tripId) ?: return
        tripDao.delete(trip)
    }

    // --- 观鸟记录 (Observations) ---

    fun getAllObservations(): Flow<List<ObservationWithSpecies>> =
        observationDao.getAllObservations()

    fun getObservationsByTrip(tripId: Long): Flow<List<ObservationWithSpecies>> =
        observationDao.getObservationsByTrip(tripId)

    fun getObservationsWithLocation(): Flow<List<ObservationWithSpecies>> =
        observationDao.getObservationsWithLocation()

    suspend fun addObservation(
        speciesId: Int,
        count: Int = 1,
        latitude: Double = 0.0,
        longitude: Double = 0.0,
        altitude: Double? = null,
        locationName: String? = null,
        photoUris: List<String> = emptyList(),
        notes: String? = null,
        tripId: Long? = null,
        voiceMemoPath: String? = null
    ): Long {
        // 判断是否为生涯首见 (Life First)
        val priorCount = observationDao.getObservationCountForSpecies(speciesId)
        val isLifeFirst = (priorCount == 0)

        // 如果未指定 tripId，尝试关联当前正在进行的活动行程
        val actualTripId = tripId ?: tripDao.getActiveTrip().firstOrNull()?.id

        val record = ObservationRecordEntity(
            tripId = actualTripId,
            speciesId = speciesId,
            count = if (count > 0) count else 1,
            timestamp = System.currentTimeMillis(),
            latitude = latitude,
            longitude = longitude,
            altitude = altitude,
            locationName = locationName,
            photoUris = photoUris,
            notes = notes,
            isLifeFirst = isLifeFirst,
            voiceMemoPath = voiceMemoPath
        )
        return observationDao.insert(record)
    }

    suspend fun getObservationRecord(recordId: Long): ObservationRecordEntity? =
        observationDao.getObservationById(recordId)

    suspend fun updateObservation(
        recordId: Long,
        count: Int,
        locationName: String?,
        notes: String?,
        photoUris: List<String>
    ) {
        val entity = observationDao.getObservationById(recordId)
        if (entity != null) {
            observationDao.update(
                entity.copy(
                    count = if (count > 0) count else 1,
                    locationName = locationName,
                    notes = notes,
                    photoUris = photoUris
                )
            )
        }
    }

    suspend fun deleteObservation(recordId: Long) {
        val entity = observationDao.getObservationById(recordId)
        if (entity != null) {
            observationDao.delete(entity)
            // 记录删掉后，绑定的语音速记录音也一起清理，避免残留占空间
            VoiceMemoStore.delete(entity.voiceMemoPath)
        }
    }

    // --- 生涯统计与汇总 (Life List Stats) ---

    fun getLifeListStats(): Flow<LifeListStats> {
        val (yearStart, monthStart) = ObservationPeriods.starts()

        return combine(
            observationDao.getDistinctLifeSpeciesCount(),
            observationDao.getTotalObservationsCount(),
            observationDao.getNationalProtectedSpeciesCount(),
            observationDao.getSpeciesCountSince(yearStart),
            observationDao.getSpeciesCountSince(monthStart)
        ) { lifeSpecies, totalObs, protectedCount, yearSpecies, monthSpecies ->
            LifeListStats(
                totalLifeSpeciesCount = lifeSpecies,
                totalObservationsCount = totalObs,
                totalTripsCount = 0, // 可通过后续 combine 补充
                thisYearSpeciesCount = yearSpecies,
                thisMonthSpeciesCount = monthSpecies,
                nationalProtectedCount = protectedCount
            )
        }
    }
}
