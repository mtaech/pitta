package cn.cyber_nest.pica.core.database.entity

import androidx.room.Entity
import androidx.room.Index
import androidx.room.PrimaryKey
import cn.cyber_nest.pica.core.model.BirdSpecies

@Entity(
    tableName = "bird_species",
    indices = [
        Index(value = ["chineseName"]),
        Index(value = ["pinyinAbbr"]),
        Index(value = ["scientificName"]),
        Index(value = ["orderName", "familyName"])
    ]
)
data class BirdSpeciesEntity(
    @PrimaryKey
    val id: Int,
    val chineseName: String,
    val pinyin: String,
    val pinyinAbbr: String,
    val scientificName: String,
    val englishName: String,
    val orderName: String,
    val familyName: String,
    val genusName: String,
    val protectionLevel: String,
    val iucnStatus: String,
    val habit: String,
    val description: String,
    val photoUrl: String? = null
) {
    fun toDomain(): BirdSpecies = BirdSpecies(
        id = id,
        chineseName = chineseName,
        pinyin = pinyin,
        pinyinAbbr = pinyinAbbr,
        scientificName = scientificName,
        englishName = englishName,
        orderName = orderName,
        familyName = familyName,
        genusName = genusName,
        protectionLevel = protectionLevel,
        iucnStatus = iucnStatus,
        habit = habit,
        description = description,
        photoUrl = photoUrl
    )

    companion object {
        fun fromDomain(domain: BirdSpecies): BirdSpeciesEntity = BirdSpeciesEntity(
            id = domain.id,
            chineseName = domain.chineseName,
            pinyin = domain.pinyin,
            pinyinAbbr = domain.pinyinAbbr,
            scientificName = domain.scientificName,
            englishName = domain.englishName,
            orderName = domain.orderName,
            familyName = domain.familyName,
            genusName = domain.genusName,
            protectionLevel = domain.protectionLevel,
            iucnStatus = domain.iucnStatus,
            habit = domain.habit,
            description = domain.description,
            photoUrl = domain.photoUrl
        )
    }
}
