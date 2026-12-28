package cn.cyber_nest.pica.core.export

import cn.cyber_nest.pica.core.database.entity.BirdingTripEntity
import cn.cyber_nest.pica.core.database.entity.ObservationRecordEntity
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PicaBackupServiceTest {

    private fun sampleTrips() = listOf(
        BirdingTripEntity(
            id = 10L,
            title = "春迁早鸟",
            locationName = "奥林匹克森林公园",
            startTime = 1_710_000_000_000L,
            endTime = 1_710_007_200_000L,
            startLatitude = 40.015,
            startLongitude = 116.392,
            protocol = "Traveling",
            distanceKm = 3.5,
            durationMinutes = 120,
            notes = "晴，微风",
            isCompleted = true,
        )
    )

    private fun sampleObservations() = listOf(
        ObservationRecordEntity(
            id = 101L,
            tripId = 10L,
            speciesId = 1,
            count = 2,
            timestamp = 1_710_001_000_000L,
            latitude = 40.01523,
            longitude = 116.39245,
            altitude = 45.0,
            locationName = "奥森北园",
            photoUris = listOf("file:///photos/1.jpg", "file:///photos/2.jpg"),
            notes = "灌丛鸣唱",
            isLifeFirst = true,
            voiceMemoPath = null,
        ),
        ObservationRecordEntity(
            id = 102L,
            tripId = null,
            speciesId = 2,
            count = 5,
            timestamp = 1_710_002_000_000L,
            latitude = 39.9087,
            longitude = 116.3975,
            altitude = null,
            locationName = null,
            photoUris = emptyList(),
            notes = null,
            isLifeFirst = false,
            voiceMemoPath = "/memo/a.wav",
        ),
    )

    @Test
    fun encodeAndDecodeRoundTripsTripsAndObservations() {
        val trips = sampleTrips()
        val observations = sampleObservations()

        val json = PicaBackupService.encodeBackup(
            trips = trips,
            observations = observations,
            exportedAt = 1_765_000_000_000L,
        )
        val decoded = PicaBackupService.decodeBackup(json)

        assertEquals(PicaBackupService.CURRENT_SCHEMA_VERSION, decoded.schemaVersion)
        assertEquals(1_765_000_000_000L, decoded.exportedAt)
        assertEquals(trips, decoded.trips)
        assertEquals(observations, decoded.observations)
    }

    @Test
    fun mergeIntoStoreIsIdempotentAndRemapsTripIds() = runTest {
        val tripsStore = mutableListOf<BirdingTripEntity>()
        val obsStore = mutableListOf<ObservationRecordEntity>()
        var nextTripId = 100L
        var nextObsId = 500L

        val payload = PicaBackupService.decodeBackup(
            PicaBackupService.encodeBackup(sampleTrips(), sampleObservations())
        )

        // 首次恢复：全部写入，行程 id 从 10 重映射为 100
        val first = PicaBackupService.mergeIntoStore(
            payload = payload,
            existingTrips = tripsStore.toList(),
            existingObservations = obsStore.toList(),
            validSpeciesIds = setOf(1, 2),
            insertTrip = { t ->
                val id = nextTripId++
                tripsStore.add(t.copy(id = id))
                id
            },
            insertObservation = { o ->
                val id = nextObsId++
                obsStore.add(o.copy(id = id))
                id
            },
        )

        assertEquals(1, first.insertedTrips)
        assertEquals(0, first.skippedTrips)
        assertEquals(2, first.insertedObservations)
        assertEquals(0, first.skippedObservations)
        assertEquals(1, tripsStore.size)
        assertEquals(2, obsStore.size)
        assertEquals(100L, obsStore[0].tripId)
        assertNull(obsStore[1].tripId)

        // 二次恢复同一份备份：全部命中去重，0 新增，本地数据保持原样
        val second = PicaBackupService.mergeIntoStore(
            payload = payload,
            existingTrips = tripsStore.toList(),
            existingObservations = obsStore.toList(),
            validSpeciesIds = setOf(1, 2),
            insertTrip = { t ->
                val id = nextTripId++
                tripsStore.add(t.copy(id = id))
                id
            },
            insertObservation = { o ->
                val id = nextObsId++
                obsStore.add(o.copy(id = id))
                id
            },
        )

        assertEquals(0, second.insertedTrips)
        assertEquals(1, second.skippedTrips)
        assertEquals(0, second.insertedObservations)
        assertEquals(2, second.skippedObservations)
        assertEquals(1, tripsStore.size)
        assertEquals(2, obsStore.size)
    }

    @Test
    fun mergeSkipsInvalidSpeciesAndLinksNewObsToExistingTrip() = runTest {
        val existingTrip = sampleTrips().single().copy(id = 77L)
        val tripsStore = mutableListOf(existingTrip)
        val obsStore = mutableListOf<ObservationRecordEntity>()

        val extraObs = listOf(
            sampleObservations()[0], // speciesId=1, tripId=10 -> 应挂到既有 trip id 77
            sampleObservations()[1].copy(speciesId = 99999), // 不在名录中 -> 跳过
        )
        val payload = PicaBackupService.decodeBackup(
            PicaBackupService.encodeBackup(sampleTrips(), extraObs)
        )

        val result = PicaBackupService.mergeIntoStore(
            payload = payload,
            existingTrips = tripsStore.toList(),
            existingObservations = obsStore.toList(),
            validSpeciesIds = setOf(1, 2),
            insertTrip = { error("不应重复插入已有行程") },
            insertObservation = { o ->
                obsStore.add(o.copy(id = 1L))
                1L
            },
        )

        assertEquals(0, result.insertedTrips)
        assertEquals(1, result.skippedTrips)
        assertEquals(1, result.insertedObservations)
        assertEquals(1, result.skippedObservations)
        assertEquals(77L, obsStore.single().tripId)
    }

    @Test
    fun decodeRejectsUnknownFormatOrFutureSchemaVersion() {
        val badFormat = runCatching {
            PicaBackupService.decodeBackup("""{"format":"other","schemaVersion":1}""")
        }
        assertTrue(badFormat.isFailure)

        val futureVersion = runCatching {
            PicaBackupService.decodeBackup("""{"format":"pica-backup","schemaVersion":99}""")
        }
        assertTrue(futureVersion.isFailure)
    }
}
