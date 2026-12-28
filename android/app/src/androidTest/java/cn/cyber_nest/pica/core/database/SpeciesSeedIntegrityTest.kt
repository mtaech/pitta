package cn.cyber_nest.pica.core.database

import androidx.room.Room
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import cn.cyber_nest.pica.core.database.entity.ObservationRecordEntity
import cn.cyber_nest.pica.core.database.seed.BirdSeedData
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class SpeciesSeedIntegrityTest {
    @Test fun reseedingUpdatesSpeciesWithoutDeletingObservations() = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val database = Room.inMemoryDatabaseBuilder(context, PicaDatabase::class.java).build()
        try {
            val original = BirdSeedData.commonBirds.first()
            val species = database.birdSpeciesDao()
            val observations = database.observationRecordDao()
            species.insertAll(listOf(original))
            val id = observations.insert(ObservationRecordEntity(
                speciesId = original.id, timestamp = 1L, latitude = 30.0, longitude = 114.0,
            ))
            species.insertAll(listOf(original.copy(description = "updated")))
            assertNotNull(observations.getObservationById(id))
            assertEquals("updated", species.getSpeciesById(original.id)?.description)
            species.insert(original.copy(description = "updated again"))
            assertNotNull(observations.getObservationById(id))
        } finally {
            database.close()
        }
    }
}
