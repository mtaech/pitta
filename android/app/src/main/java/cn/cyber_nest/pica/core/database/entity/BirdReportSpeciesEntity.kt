package cn.cyber_nest.pica.core.database.entity

import androidx.room.Entity
import androidx.room.Index
import androidx.room.PrimaryKey

/**
 * 中国观鸟记录中心同步的个人生涯鸟种名录条目（完全存储在本地，绝不上报）
 */
@Entity(
    tableName = "bird_report_species",
    indices = [
        Index(value = ["taxonName"]),
        Index(value = ["latinName"]),
        Index(value = ["plumeSpeciesId"])
    ]
)
data class BirdReportSpeciesEntity(
    @PrimaryKey(autoGenerate = true)
    val id: Long = 0,
    val taxonName: String,
    val latinName: String? = null,
    val taxonId: Long? = null,
    val plumeSpeciesId: Long? = null,
    val firstSeenTime: String? = null,
    val firstSeenLocation: String? = null,
    val recordCount: Int = 1,
    /**
     * 已弃用：原本用来标记记录中心的「存疑种」，但上游只给数量、不给名单，已从界面与业务里移除。
     * **保留这一列**是因为它属于已发布的 v6 schema，删掉会让已安装设备触发
     * “Room cannot verify the data integrity”；代码不读也不写它。
     */
    val isDoubt: Boolean = false,
    val syncedAt: Long = System.currentTimeMillis()
)
