package cn.cyber_nest.pica.core.model

/**
 * 鸟种数据模型
 */
data class BirdSpecies(
    val id: Int,
    val chineseName: String,
    val pinyin: String,
    val pinyinAbbr: String,
    val scientificName: String,
    val englishName: String,
    val orderName: String,
    val familyName: String,
    val genusName: String,
    val protectionLevel: String, // 国家一级, 国家二级, 三有, 常见
    val iucnStatus: String,      // LC, NT, VU, EN, CR
    val habit: String,           // 留鸟/冬候鸟/夏候鸟/旅鸟
    val description: String,     // 辨识特征
    val photoUrl: String? = null
)

/**
 * 观鸟行程模型 (Trip / Checklist)
 */
data class BirdingTrip(
    val id: Long = 0,
    val title: String,
    val locationName: String,
    val startTime: Long,
    val endTime: Long? = null,
    val startLatitude: Double? = null,
    val startLongitude: Double? = null,
    val protocol: String = "Stationary", // Stationary(定点), Traveling(行进), Incidental(随手记)
    val distanceKm: Double? = null,
    val durationMinutes: Int? = null,
    val notes: String? = null,
    val isCompleted: Boolean = false,
    val recordCount: Int = 0,
    val speciesCount: Int = 0
)

/**
 * 单条目击/打点记录模型
 */
data class ObservationRecord(
    val id: Long = 0,
    val tripId: Long? = null,
    val speciesId: Int,
    val speciesChineseName: String = "",
    val speciesScientificName: String = "",
    val count: Int = 1,
    val timestamp: Long,
    val latitude: Double,
    val longitude: Double,
    val altitude: Double? = null,
    val locationName: String? = null,
    val photoUris: List<String> = emptyList(),
    val notes: String? = null,
    val isLifeFirst: Boolean = false,
    /** 语音速记录音文件路径（低保真 wav） */
    val voiceMemoPath: String? = null
)

/**
 * 生涯与年度统计信息
 */
data class LifeListStats(
    val totalLifeSpeciesCount: Int = 0,
    val totalObservationsCount: Int = 0,
    val totalTripsCount: Int = 0,
    val thisYearSpeciesCount: Int = 0,
    val thisMonthSpeciesCount: Int = 0,
    val nationalProtectedCount: Int = 0
)
