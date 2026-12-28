package cn.cyber_nest.pica.core.database.dao

import androidx.room.Dao
import androidx.room.Upsert
import androidx.room.Query
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import kotlinx.coroutines.flow.Flow

@Dao
interface BirdSpeciesDao {

    @Query("SELECT * FROM bird_species ORDER BY id ASC")
    fun getAllSpecies(): Flow<List<BirdSpeciesEntity>>

    @Query("SELECT * FROM bird_species WHERE id = :id")
    suspend fun getSpeciesById(id: Int): BirdSpeciesEntity?

    @Query("""
        SELECT * FROM bird_species 
        WHERE chineseName LIKE '%' || :query || '%'
           OR pinyin LIKE '%' || :query || '%'
           OR pinyinAbbr LIKE '%' || :query || '%'
           OR scientificName LIKE '%' || :query || '%'
           OR englishName LIKE '%' || :query || '%'
        ORDER BY id ASC
    """)
    fun searchSpecies(query: String): Flow<List<BirdSpeciesEntity>>

    @Query("SELECT DISTINCT orderName FROM bird_species ORDER BY orderName ASC")
    fun getAllOrders(): Flow<List<String>>

    @Query("SELECT DISTINCT familyName FROM bird_species WHERE orderName = :orderName ORDER BY familyName ASC")
    fun getFamiliesByOrder(orderName: String): Flow<List<String>>

    @Query("SELECT * FROM bird_species WHERE familyName = :familyName ORDER BY id ASC")
    fun getSpeciesByFamily(familyName: String): Flow<List<BirdSpeciesEntity>>

    @Query("SELECT COUNT(*) FROM bird_species")
    suspend fun getSpeciesCount(): Int

    @Upsert
    suspend fun insertAll(species: List<BirdSpeciesEntity>)

    @Upsert
    suspend fun insert(species: BirdSpeciesEntity)
}
