package cn.cyber_nest.pica.core.repository

import java.time.ZonedDateTime
import java.time.ZoneId
import org.junit.Assert.assertEquals
import org.junit.Test

class ObservationPeriodsTest {
    private val zone = ZoneId.of("Asia/Shanghai")
    private fun millis(date: String) = ZonedDateTime.parse(date).toInstant().toEpochMilli()

    @Test fun octoberDoesNotReuseJanuaryForMonthStart() {
        val (year, month) = ObservationPeriods.starts(millis("2026-10-10T15:27:47.123+08:00"), zone)
        assertEquals(millis("2026-01-01T00:00:00+08:00"), year)
        assertEquals(millis("2026-10-01T00:00:00+08:00"), month)
    }

    @Test fun januaryAndLeapYearBoundariesAreAtMidnight() {
        val january = millis("2027-01-01T00:00:00+08:00")
        assertEquals(january to january, ObservationPeriods.starts(january, zone))
        val (_, month) = ObservationPeriods.starts(millis("2024-02-29T23:59:59.999+08:00"), zone)
        assertEquals(millis("2024-02-01T00:00:00+08:00"), month)
    }
}
