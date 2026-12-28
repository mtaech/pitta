package cn.cyber_nest.pica.core.database.entity

import androidx.room.Entity
import androidx.room.Index
import androidx.room.PrimaryKey

/**
 * 中国观鸟记录中心（birdreport.cn）的**原始观测记录**本地副本（一行 = 一条记录）。
 *
 * 与 [BirdReportSpeciesEntity] 的分工：
 * - 名录表是按种聚合后的生涯摘要（首见时间/地点/出现次数），给「我的」页看；
 * - 这张表保留每次同步拿到的全部原始记录，离线也能查「哪年哪地看过什么」，
 *   将来做年度统计、按地点回顾、导出时不用再联网。
 *
 * 记录只读：写入永远是「同步成功后整表替换」，不在本地编辑，也绝不上报回记录中心。
 */
@Entity(
    tableName = "bird_report_records",
    indices = [
        Index(value = ["startTime"]),
        Index(value = ["taxonName"]),
        Index(value = ["serialId"]),
        Index(value = ["plumeSpeciesId"])
    ]
)
data class BirdReportRecordEntity(
    @PrimaryKey(autoGenerate = true)
    val id: Long = 0,
    /** 记录中心侧的清单编号（serial_id）；上游偶尔不给，那就只能靠其余字段区分 */
    val serialId: String? = null,
    val taxonId: Long? = null,
    val taxonName: String,
    val latinName: String? = null,
    val englishName: String? = null,
    /** 观测起止时间，原样保存（记录中心给的是 `yyyy-MM-dd HH:mm` 形式的字符串） */
    val startTime: String? = null,
    val endTime: String? = null,
    val provinceName: String? = null,
    val cityName: String? = null,
    val districtName: String? = null,
    val pointName: String? = null,
    /** 这条记录里该种的数量（上游 `taxon_count`，至少 1） */
    val taxonCount: Int = 1,
    /** 所属观鸟活动/报告 id */
    val activityId: Long? = null,
    /** 记录中心的外来种标记，原样保留 */
    val outsideType: Int = 0,
    /**
     * 已弃用：原本用来标记「存疑记录」，上游没有可靠字段，已从界面与业务里移除。
     * **保留这一列**是 v6 schema 的一部分（删列会让已安装设备 Room 校验失败）；代码不读也不写。
     */
    val isDoubt: Boolean = false,
    /** 映射到的 plume_wire 物种 id（同步时顺带算，查不到为 null） */
    val plumeSpeciesId: Long? = null,
    val syncedAt: Long = System.currentTimeMillis()
)
