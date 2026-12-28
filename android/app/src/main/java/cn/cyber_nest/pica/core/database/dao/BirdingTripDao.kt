package cn.cyber_nest.pica.core.database.dao

import androidx.room.Dao
import androidx.room.Delete
import androidx.room.Insert
import androidx.room.OnConflictStrategy
import androidx.room.Query
import androidx.room.RewriteQueriesToDropUnusedColumns
import androidx.room.Update
import cn.cyber_nest.pica.core.database.entity.BirdingTripEntity
import kotlinx.coroutines.flow.Flow

data class TripWithCount(
    val id: Long,
    val title: String,
    val locationName: String,
    val startTime: Long,
    val endTime: Long?,
    val startLatitude: Double?,
    val startLongitude: Double?,
    val protocol: String,
    val distanceKm: Double?,
    val durationMinutes: Int?,
    val notes: String?,
    val isCompleted: Boolean,
    val recordCount: Int,
    val speciesCount: Int
)

@Dao
interface BirdingTripDao {

    @RewriteQueriesToDropUnusedColumns
    @Query("""
        SELECT t.*, 
               COUNT(r.id) as recordCount, 
               COUNT(DISTINCT r.speciesId) as speciesCount
        FROM birding_trips t
        LEFT JOIN observation_records r ON t.id = r.tripId
        GROUP BY t.id
        ORDER BY t.startTime DESC
    """)
    fun getAllTripsWithCount(): Flow<List<TripWithCount>>

    @Query("SELECT * FROM birding_trips WHERE id = :id")
    suspend fun getTripById(id: Long): BirdingTripEntity?

    @Query("SELECT * FROM birding_trips WHERE clientUid = :clientUid LIMIT 1")
    suspend fun getTripByClientUid(clientUid: String): BirdingTripEntity?

    @Query("SELECT * FROM birding_trips WHERE isCompleted = 0 ORDER BY startTime DESC LIMIT 1")
    fun getActiveTrip(): Flow<BirdingTripEntity?>

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun insert(trip: BirdingTripEntity): Long

    @Update
    suspend fun update(trip: BirdingTripEntity)

    @Delete
    suspend fun delete(trip: BirdingTripEntity)

    @Query("SELECT * FROM birding_trips ORDER BY startTime ASC, id ASC")
    suspend fun getAllTrips(): List<BirdingTripEntity>

    @Query("SELECT COUNT(*) FROM birding_trips")
    suspend fun getTripsCount(): Int
}
