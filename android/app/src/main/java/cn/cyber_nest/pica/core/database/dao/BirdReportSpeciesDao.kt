package cn.cyber_nest.pica.core.database.dao

import androidx.room.Dao
import androidx.room.Insert
import androidx.room.OnConflictStrategy
import androidx.room.Query
import cn.cyber_nest.pica.core.database.entity.BirdReportSpeciesEntity
import kotlinx.coroutines.flow.Flow

@Dao
interface BirdReportSpeciesDao {
    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun insertAll(species: List<BirdReportSpeciesEntity>)

    @Query("DELETE FROM bird_report_species")
    suspend fun deleteAll()

    @Query("SELECT * FROM bird_report_species ORDER BY taxonName ASC")
    fun getAll(): Flow<List<BirdReportSpeciesEntity>>

    @Query("SELECT * FROM bird_report_species ORDER BY taxonName ASC")
    suspend fun getAllSync(): List<BirdReportSpeciesEntity>

    @Query("SELECT DISTINCT taxonName FROM bird_report_species")
    fun getAllTaxonNames(): Flow<List<String>>

    @Query("SELECT DISTINCT taxonName FROM bird_report_species")
    suspend fun getAllTaxonNamesSync(): List<String>

    @Query("SELECT DISTINCT latinName FROM bird_report_species WHERE latinName IS NOT NULL AND latinName != ''")
    suspend fun getAllLatinNamesSync(): List<String>

    @Query("SELECT DISTINCT plumeSpeciesId FROM bird_report_species WHERE plumeSpeciesId IS NOT NULL")
    suspend fun getAllPlumeSpeciesIdsSync(): List<Long>

    @Query("SELECT COUNT(*) FROM bird_report_species")
    fun getCount(): Flow<Int>

    @Query("SELECT COUNT(*) FROM bird_report_species")
    suspend fun getCountSync(): Int
}
