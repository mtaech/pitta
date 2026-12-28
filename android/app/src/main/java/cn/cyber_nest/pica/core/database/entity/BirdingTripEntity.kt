package cn.cyber_nest.pica.core.database.entity

import androidx.room.Entity
import androidx.room.PrimaryKey
import cn.cyber_nest.pica.core.model.BirdingTrip
import java.util.UUID

@Entity(tableName = "birding_trips")
data class BirdingTripEntity(
    @PrimaryKey(autoGenerate = true)
    val id: Long = 0,
    val title: String,
    val locationName: String,
    val startTime: Long,
    val endTime: Long? = null,
    val startLatitude: Double? = null,
    val startLongitude: Double? = null,
    val protocol: String = "Stationary", // Stationary, Traveling, Incidental
    val distanceKm: Double? = null,
    val durationMinutes: Int? = null,
    val notes: String? = null,
    val isCompleted: Boolean = false,
    val clientUid: String = UUID.randomUUID().toString(),
    val updatedAt: Long = System.currentTimeMillis()
) {
    fun toDomain(recordCount: Int = 0, speciesCount: Int = 0): BirdingTrip = BirdingTrip(
        id = id,
        title = title,
        locationName = locationName,
        startTime = startTime,
        endTime = endTime,
        startLatitude = startLatitude,
        startLongitude = startLongitude,
        protocol = protocol,
        distanceKm = distanceKm,
        durationMinutes = durationMinutes,
        notes = notes,
        isCompleted = isCompleted,
        recordCount = recordCount,
        speciesCount = speciesCount
    )

    companion object {
        fun fromDomain(domain: BirdingTrip): BirdingTripEntity = BirdingTripEntity(
            id = domain.id,
            title = domain.title,
            locationName = domain.locationName,
            startTime = domain.startTime,
            endTime = domain.endTime,
            startLatitude = domain.startLatitude,
            startLongitude = domain.startLongitude,
            protocol = domain.protocol,
            distanceKm = domain.distanceKm,
            durationMinutes = domain.durationMinutes,
            notes = domain.notes,
            isCompleted = domain.isCompleted
        )
    }
}
