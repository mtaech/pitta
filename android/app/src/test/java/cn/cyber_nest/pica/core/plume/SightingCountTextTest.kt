package cn.cyber_nest.pica.core.plume

import cn.cyber_nest.pica.core.plume.model.PlumeSighting
import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * 只数展示口径：**多条记录的组不显示只数**。
 *
 * 后端的 how_many 是组内各条上报的 SUM，同一只鸟被分单 checklist 报两次、
 * 或留鸟连续几天各报 1 只，都会把它抬高；写出来只会被读成「这里有这么多只个体」。
 * 单条记录的组不存在累加，照旧显示那一刻的只数。
 */
class SightingCountTextTest {

    private fun sighting(count: Int, howMany: Int?) = PlumeSighting(
        id = 1L,
        subId = "S1",
        source = "ebird",
        species = null,
        rawSpeciesName = "Some bird",
        loc = null,
        lat = null,
        lng = null,
        coordPrecision = "city",
        region = null,
        obsDt = "2026-10-18 09:00",
        sightingCount = count,
        howMany = howMany,
        isNotable = false,
    )

    @Test
    fun multipleRecords_onlyShowsRecordCount() {
        assertEquals("5 条", sighting(5, 5).displayCount)
        // 上游没给数量也一样，只报条数
        assertEquals("3 条", sighting(3, null).displayCount)
        // 只数再大也不透出：35 只是 2 次上报相加，不能当个体数
        assertEquals("2 条", sighting(2, 35).displayCount)
    }

    @Test
    fun singleRecord_showsPlainIndividuals() {
        assertEquals("3 只", sighting(1, 3).displayCount)
    }

    @Test
    fun singleRecordWithoutCount_showsDash() {
        assertEquals("—", sighting(1, null).displayCount)
    }
}
