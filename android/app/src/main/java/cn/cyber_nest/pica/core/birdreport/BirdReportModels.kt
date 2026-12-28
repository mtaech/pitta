package cn.cyber_nest.pica.core.birdreport

import cn.cyber_nest.pica.core.database.entity.BirdReportRecordEntity

/**
 * 中国观鸟记录中心图形验证码数据
 */
data class CaptchaData(
    val authToken: String,
    val imageBase64: String
)

/**
 * 中国观鸟记录中心登录成功用户信息
 */
data class BirdReportUser(
    val id: Long,
    val account: String,
    val username: String? = null,
    val token: String
)

/**
 * 中国观鸟记录中心单条观测记录（来自 /member/system/record/excel）
 */
data class BirdReportRecord(
    val taxonId: Long,
    val taxonName: String,
    val latinName: String,
    val englishName: String? = null,
    val startTime: String? = null,
    val endTime: String? = null,
    val pointName: String? = null,
    val cityName: String? = null,
    val provinceName: String? = null,
    val districtName: String? = null,
    val activityId: Long? = null,
    val serialId: String? = null,
    val taxonCount: Int = 1,
    val outsideType: Int = 0
)

/**
 * 个人统计数据（来自 /member/system/user/statistics/total）
 */
data class BirdReportTotalStats(
    val taxonNum: Int,
    val taxonErrorNum: Int = 0,
    val reportNum: Int = 0,
    val recordNum: Int = 0
)

/**
 * 原始观测记录 → 本地缓存实体。
 *
 * 只做字段搬运与规范化（去空白、空字符串转 null、非法 id 归 null），
 * 不在这里算映射：`plumeSpeciesId` 由调用方按名称表查好后传入。
 */
fun BirdReportRecord.toEntity(
    plumeSpeciesId: Long? = null,
    syncedAt: Long = System.currentTimeMillis()
): BirdReportRecordEntity = BirdReportRecordEntity(
    serialId = serialId,
    taxonId = taxonId.takeIf { it > 0 },
    taxonName = taxonName.trim(),
    latinName = latinName.trim().ifBlank { null },
    englishName = englishName?.trim()?.ifBlank { null },
    startTime = startTime,
    endTime = endTime,
    provinceName = provinceName?.trim()?.ifBlank { null },
    cityName = cityName?.trim()?.ifBlank { null },
    districtName = districtName?.trim()?.ifBlank { null },
    pointName = pointName?.trim()?.ifBlank { null },
    taxonCount = taxonCount.coerceAtLeast(1),
    activityId = activityId?.takeIf { it > 0 },
    outsideType = outsideType,
    plumeSpeciesId = plumeSpeciesId,
    syncedAt = syncedAt
)

/**
 * 按鸟种聚合后的去厚生涯记录条目
 */
data class DistinctSpeciesSummary(
    val taxonName: String,
    val latinName: String,
    val taxonId: Long,
    val englishName: String? = null,
    val firstSeenTime: String? = null,
    val firstSeenLocation: String? = null,
    val recordCount: Int = 1
)
