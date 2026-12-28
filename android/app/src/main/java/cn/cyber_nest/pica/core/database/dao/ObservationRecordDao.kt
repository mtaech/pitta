package cn.cyber_nest.pica.core.database.dao

import androidx.room.Dao
import androidx.room.Delete
import androidx.room.Insert
import androidx.room.OnConflictStrategy
import androidx.room.Query
import androidx.room.Update
import cn.cyber_nest.pica.core.database.entity.ObservationRecordEntity
import kotlinx.coroutines.flow.Flow

data class ObservationWithSpecies(
    val id: Long,
    val tripId: Long?,
    val speciesId: Int,
    val speciesChineseName: String,
    val speciesScientificName: String,
    val orderName: String,
    val familyName: String,
    val protectionLevel: String,
    val count: Int,
    val timestamp: Long,
    val latitude: Double,
    val longitude: Double,
    val altitude: Double?,
    val locationName: String?,
    val photoUris: List<String>,
    val notes: String?,
    val isLifeFirst: Boolean,
    /** 语音速记录音文件路径（低保真 wav），没有则为 null */
    val voiceMemoPath: String? = null
)

@Dao
interface ObservationRecordDao {

    @Query("""
        SELECT r.id, r.tripId, r.speciesId, 
               s.chineseName as speciesChineseName, 
               s.scientificName as speciesScientificName,
               s.orderName, s.familyName, s.protectionLevel,
               r.count, r.timestamp, r.latitude, r.longitude, 
               r.altitude, r.locationName, r.photoUris, r.notes, r.isLifeFirst, r.voiceMemoPath
        FROM observation_records r
        INNER JOIN bird_species s ON r.speciesId = s.id
        ORDER BY r.timestamp DESC
    """)
    fun getAllObservations(): Flow<List<ObservationWithSpecies>>

    @Query("""
        SELECT r.id, r.tripId, r.speciesId, 
               s.chineseName as speciesChineseName, 
               s.scientificName as speciesScientificName,
               s.orderName, s.familyName, s.protectionLevel,
               r.count, r.timestamp, r.latitude, r.longitude, 
               r.altitude, r.locationName, r.photoUris, r.notes, r.isLifeFirst, r.voiceMemoPath
        FROM observation_records r
        INNER JOIN bird_species s ON r.speciesId = s.id
        WHERE r.tripId = :tripId
        ORDER BY r.timestamp DESC
    """)
    fun getObservationsByTrip(tripId: Long): Flow<List<ObservationWithSpecies>>

    @Query("""
        SELECT r.id, r.tripId, r.speciesId, 
               s.chineseName as speciesChineseName, 
               s.scientificName as speciesScientificName,
               s.orderName, s.familyName, s.protectionLevel,
               r.count, r.timestamp, r.latitude, r.longitude, 
               r.altitude, r.locationName, r.photoUris, r.notes, r.isLifeFirst, r.voiceMemoPath
        FROM observation_records r
        INNER JOIN bird_species s ON r.speciesId = s.id
        WHERE r.latitude != 0.0 AND r.longitude != 0.0
        ORDER BY r.timestamp DESC
    """)
    fun getObservationsWithLocation(): Flow<List<ObservationWithSpecies>>

    @Query("SELECT COUNT(DISTINCT speciesId) FROM observation_records")
    fun getDistinctLifeSpeciesCount(): Flow<Int>

    @Query("SELECT COUNT(*) FROM observation_records")
    fun getTotalObservationsCount(): Flow<Int>

    @Query("""
        SELECT COUNT(DISTINCT r.speciesId) 
        FROM observation_records r
        INNER JOIN bird_species s ON r.speciesId = s.id
        WHERE s.protectionLevel IN ('国家一级', '国家二级')
    """)
    fun getNationalProtectedSpeciesCount(): Flow<Int>

    @Query("""
        SELECT COUNT(DISTINCT speciesId) 
        FROM observation_records 
        WHERE timestamp >= :startTime
    """)
    fun getSpeciesCountSince(startTime: Long): Flow<Int>

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun insert(record: ObservationRecordEntity): Long

    @Update
    suspend fun update(record: ObservationRecordEntity)

    @Delete
    suspend fun delete(record: ObservationRecordEntity)

    @Query("SELECT * FROM observation_records ORDER BY timestamp ASC, id ASC")
    suspend fun getAllObservationEntities(): List<ObservationRecordEntity>

    @Query("SELECT * FROM observation_records WHERE id = :id")
    suspend fun getObservationById(id: Long): ObservationRecordEntity?

    @Query("SELECT * FROM observation_records WHERE clientUid = :clientUid LIMIT 1")
    suspend fun getByClientUid(clientUid: String): ObservationRecordEntity?

    @Query("SELECT COUNT(*) FROM observation_records WHERE speciesId = :speciesId")
    suspend fun getObservationCountForSpecies(speciesId: Int): Int
}
