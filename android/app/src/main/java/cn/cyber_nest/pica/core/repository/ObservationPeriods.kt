package cn.cyber_nest.pica.core.repository

import java.time.Instant
import java.time.ZoneId

internal object ObservationPeriods {
    fun starts(
        nowMillis: Long = System.currentTimeMillis(),
        zone: ZoneId = ZoneId.systemDefault(),
    ): Pair<Long, Long> {
        val today = Instant.ofEpochMilli(nowMillis).atZone(zone).toLocalDate()
        val yearStart = today.withDayOfYear(1).atStartOfDay(zone).toInstant().toEpochMilli()
        val monthStart = today.withDayOfMonth(1).atStartOfDay(zone).toInstant().toEpochMilli()
        return yearStart to monthStart
    }
}
