package cn.cyber_nest.pica.core.plume

import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.database.entity.BirdingTripEntity
import cn.cyber_nest.pica.core.database.entity.ObservationRecordEntity
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Test

class NestPersonalSyncTest {

    @Test
    fun `formatRfc3339 and parseRfc3339Millis roundtrip`() {
        val millis = 1765440000000L
        val formatted = NestPersonalSyncManager.formatRfc3339(millis)
        val parsed = NestPersonalSyncManager.parseRfc3339Millis(formatted)
        assertNotNull(parsed)
        assertEquals(millis, parsed)
    }

    @Test
    fun `buildPushPayloadJson serializes trips and observations cleanly`() {
        val species = BirdSpeciesEntity(
            id = 1,
            chineseName = "树麻雀",
            pinyin = "shumaque",
            pinyinAbbr = "smq",
            englishName = "Eurasian Tree Sparrow",
            scientificName = "Passer montanus",
            orderName = "雀形目",
            familyName = "雀科",
            genusName = "麻雀属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "留鸟",
            description = ""
        )
        val trip = BirdingTripEntity(
            id = 10,
            title = "西湖晨观",
            locationName = "杭州西湖",
            startTime = 1765440000000L,
            protocol = "Traveling",
            clientUid = "android-trip-10",
            updatedAt = 1765443600000L
        )
        val obs = ObservationRecordEntity(
            id = 100,
            tripId = 10,
            speciesId = 1,
            count = 4,
            timestamp = 1765441000000L,
            latitude = 30.25,
            longitude = 120.13,
            photoUris = listOf("content://local/1.jpg", "https://cdn.example/sparrow.webp"),
            clientUid = "android-obs-100",
            updatedAt = 1765443600000L
        )

        val payload = NestPersonalSyncManager.buildPushPayloadJson(
            trips = listOf(trip),
            observations = listOf(obs),
            tripUidByLocalId = mapOf(10L to "android-trip-10"),
            speciesById = mapOf(1 to species)
        )
        val tripsArr = payload.getJSONArray("trips")
        val obsArr = payload.getJSONArray("observations")
        assertEquals(1, tripsArr.length())
        assertEquals(1, obsArr.length())

        val oJson = obsArr.getJSONObject(0)
        assertEquals("android-obs-100", oJson.getString("client_uid"))
        assertEquals("android-trip-10", oJson.getString("trip_client_uid"))
        assertEquals("Passer montanus", oJson.getString("sci_name"))
        assertEquals("树麻雀", oJson.getString("zh_name"))
        assertEquals(4, oJson.getInt("count"))
        // 本地 content:// 不应推送到云端 photo_urls，仅保留 https://
        assertEquals(1, oJson.getJSONArray("photo_urls").length())
        assertEquals("https://cdn.example/sparrow.webp", oJson.getJSONArray("photo_urls").getString(0))
    }
}
