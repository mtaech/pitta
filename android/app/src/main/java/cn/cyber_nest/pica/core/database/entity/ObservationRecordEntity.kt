package cn.cyber_nest.pica.core.database.entity

import androidx.room.Entity
import androidx.room.ForeignKey
import androidx.room.Index
import androidx.room.PrimaryKey
import cn.cyber_nest.pica.core.model.ObservationRecord
import java.util.UUID

@Entity(
    tableName = "observation_records",
    foreignKeys = [
        ForeignKey(
            entity = BirdingTripEntity::class,
            parentColumns = ["id"],
            childColumns = ["tripId"],
            onDelete = ForeignKey.SET_NULL
        ),
        ForeignKey(
            entity = BirdSpeciesEntity::class,
            parentColumns = ["id"],
            childColumns = ["speciesId"],
            onDelete = ForeignKey.CASCADE
        )
    ],
    indices = [
        Index(value = ["tripId"]),
        Index(value = ["speciesId"]),
        Index(value = ["timestamp"]),
        Index(value = ["latitude", "longitude"])
    ]
)
data class ObservationRecordEntity(
    @PrimaryKey(autoGenerate = true)
    val id: Long = 0,
    val tripId: Long? = null,
    val speciesId: Int,
    val count: Int = 1,
    val timestamp: Long,
    val latitude: Double,
    val longitude: Double,
    val altitude: Double? = null,
    val locationName: String? = null,
    val photoUris: List<String> = emptyList(),
    val notes: String? = null,
    val isLifeFirst: Boolean = false,
    /** 语音速记录音文件路径（低保真 wav，可回溯当时说了什么） */
    val voiceMemoPath: String? = null,
    val clientUid: String = UUID.randomUUID().toString(),
    val updatedAt: Long = System.currentTimeMillis()
) {
    fun toDomain(speciesChineseName: String = "", speciesScientificName: String = ""): ObservationRecord =
        ObservationRecord(
            id = id,
            tripId = tripId,
            speciesId = speciesId,
            speciesChineseName = speciesChineseName,
            speciesScientificName = speciesScientificName,
            count = count,
            timestamp = timestamp,
            latitude = latitude,
            longitude = longitude,
            altitude = altitude,
            locationName = locationName,
            photoUris = photoUris,
            notes = notes,
            isLifeFirst = isLifeFirst,
            voiceMemoPath = voiceMemoPath
        )

    companion object {
        fun fromDomain(domain: ObservationRecord): ObservationRecordEntity =
            ObservationRecordEntity(
                id = domain.id,
                tripId = domain.tripId,
                speciesId = domain.speciesId,
                count = domain.count,
                timestamp = domain.timestamp,
                latitude = domain.latitude,
                longitude = domain.longitude,
                altitude = domain.altitude,
                locationName = domain.locationName,
                photoUris = domain.photoUris,
                notes = domain.notes,
                isLifeFirst = domain.isLifeFirst,
                voiceMemoPath = domain.voiceMemoPath
            )
    }
}
