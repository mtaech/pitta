package cn.cyber_nest.pica.core.location

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class GeoTest {

    @Test
    fun wgs84ToGcj02ConvertsBeijingTiananmenAccurately() {
        val wgsLat = 39.9087
        val wgsLng = 116.3975
        val (gcjLat, gcjLng) = wgs84ToGcj02(wgsLat, wgsLng)

        // 北京天安门标准火星坐标偏移：纬度约 +0.0014°，经度约 +0.0062°（约 550 米）
        assertEquals(39.9101, gcjLat, 0.0005)
        assertEquals(116.4037, gcjLng, 0.0005)
        val shiftMeters = distanceMeters(wgsLat, wgsLng, gcjLat, gcjLng)
        assertTrue("北京偏移应在 450~650 米区间，实际 $shiftMeters", shiftMeters in 450.0..650.0)
    }

    @Test
    fun wgs84ToGcj02ConvertsNanjingAccurately() {
        val wgsLat = 32.0415
        val wgsLng = 118.7841
        val (gcjLat, gcjLng) = wgs84ToGcj02(wgsLat, wgsLng)

        // 南京新街口标准火星坐标偏移：纬度约 -0.0020°，经度约 +0.0051°（约 530 米）
        assertEquals(32.0395, gcjLat, 0.0005)
        assertEquals(118.7892, gcjLng, 0.0005)
        val shiftMeters = distanceMeters(wgsLat, wgsLng, gcjLat, gcjLng)
        assertTrue("南京偏移应在 430~630 米区间，实际 $shiftMeters", shiftMeters in 430.0..630.0)
    }

    @Test
    fun wgs84ToGcj02ConvertsShanghaiAccurately() {
        val wgsLat = 31.2304
        val wgsLng = 121.4737
        val (gcjLat, gcjLng) = wgs84ToGcj02(wgsLat, wgsLng)

        // 上海人民广场标准火星坐标偏移：纬度约 -0.0019°，经度约 +0.0045°（约 480 米）
        assertEquals(31.2285, gcjLat, 0.0005)
        assertEquals(121.4782, gcjLng, 0.0005)
        val shiftMeters = distanceMeters(wgsLat, wgsLng, gcjLat, gcjLng)
        assertTrue("上海偏移应在 380~580 米区间，实际 $shiftMeters", shiftMeters in 380.0..580.0)
    }

    @Test
    fun wgs84ToGcj02PassesThroughCoordinatesOutsideChina() {
        val foreignCoords = listOf(
            35.6762 to 139.6503, // Tokyo
            51.5074 to -0.1278,  // London
            40.7128 to -74.0060, // New York
            -33.8688 to 151.2093 // Sydney
        )
        for ((lat, lng) in foreignCoords) {
            val (outLat, outLng) = wgs84ToGcj02(lat, lng)
            assertEquals(lat, outLat, 0.0)
            assertEquals(lng, outLng, 0.0)
        }
    }
}
