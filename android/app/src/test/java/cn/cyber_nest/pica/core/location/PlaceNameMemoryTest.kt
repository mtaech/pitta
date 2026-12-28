package cn.cyber_nest.pica.core.location

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * 地名记忆的纯逻辑单测（不碰 SharedPreferences）：半径内取最近一条。
 */
class PlaceNameMemoryTest {

    private val entries = listOf(
        PlaceNameMemory.Entry(30.0000, 114.0000, "沙湖公园"),
        PlaceNameMemory.Entry(30.0100, 114.0000, "东湖磨山"),
    )

    @Test
    fun 取半径内最近的一条() {
        val hit = PlaceNameMemory.nearest(entries, 30.0005, 114.0000, 250.0)
        assertEquals("沙湖公园", hit?.name)
    }

    @Test
    fun 半径外的点位不会被串到一起() {
        // 两点相距约 1.1km，站在北边那个点时不该复用南边那条记忆
        assertEquals("沙湖公园", PlaceNameMemory.nearest(entries, 30.0000, 114.0000, 250.0)?.name)
        assertEquals("东湖磨山", PlaceNameMemory.nearest(entries, 30.0100, 114.0000, 250.0)?.name)
    }

    @Test
    fun 附近没有记忆时返回空() {
        assertNull(PlaceNameMemory.nearest(entries, 31.0, 121.0, 250.0))
    }

    @Test
    fun 半径内取更近的一条() {
        // 同在 250m 内时选更近的那个
        val close = listOf(
            PlaceNameMemory.Entry(30.0000, 114.0000, "北门"),
            PlaceNameMemory.Entry(30.0018, 114.0000, "南门"),
        )
        assertEquals("北门", PlaceNameMemory.nearest(close, 30.0002, 114.0000, 250.0)?.name)
    }
}
