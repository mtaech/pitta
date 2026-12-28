package cn.cyber_nest.pica.core.plume

import cn.cyber_nest.pica.core.plume.PlumeApiClient
import kotlinx.coroutines.runBlocking
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

class PlumeApiClientTest {

    private lateinit var server: MockWebServer
    private lateinit var client: PlumeApiClient

    @Before
    fun setUp() {
        server = MockWebServer()
        server.start()
        client = PlumeApiClient(baseUrlOverride = server.url("/").toString())
    }

    @After
    fun tearDown() {
        server.shutdown()
    }

    @Test
    fun getMeta_success() = runBlocking {
        val mockBody = """
            {
              "data_updated_at": "2026-10-16T14:40:49+08:00",
              "counts": {
                "sightings": 7757,
                "hotspots": 6506,
                "species": 1549,
                "unmapped": 12
              },
              "stale": false
            }
        """.trimIndent()
        server.enqueue(MockResponse().setResponseCode(200).setBody(mockBody))

        val result = client.getMeta()
        assertTrue(result.isSuccess)
        val meta = result.getOrThrow()
        assertEquals(7757L, meta.sightingsCount)
        assertEquals("2026-10-16T14:40:49+08:00", meta.dataUpdatedAt)
        assertFalse(meta.stale)

        val recorded = server.takeRequest()
        assertEquals("/api/meta", recorded.path)
    }

    @Test
    fun getObservations_queryParameters() = runBlocking {
        val mockBody = """
            {
              "total": 1,
              "total_records": 4,
              "limit": 20,
              "offset": 0,
              "items": [
                {
                  "id": 1,
                  "source": "ebird",
                  "species": {
                    "id": 10,
                    "zh_name": "白颊噪鹛",
                    "scientific_name": "Pterorhinus sannio",
                    "en_name": "White-browed Laughingthrush"
                  },
                  "raw_species_name": null,
                  "loc": { "id": "L1", "name": "鸿恩寺森林公园", "is_hotspot": true },
                  "lat": 29.56,
                  "lng": 106.50,
                  "coord_precision": "exact",
                  "region": { "province_code": "500000", "province_name": "重庆市", "city_code": "500000", "city_name": "重庆市" },
                  "obs_dt": "2026-10-16 12:33",
                  "first_obs_dt": "2026-10-16 09:00",
                  "sighting_count": 4,
                  "how_many": 10,
                  "is_notable": false
                }
              ]
            }
        """.trimIndent()
        server.enqueue(MockResponse().setResponseCode(200).setBody(mockBody))

        val result = client.getObservations(
            province = "500000",
            city = "500000",
            locId = "L1",
            species = "噪鹛",
            family = "噪鹛科",
            days = 7,
            notable = true,
            hotspotOnly = true,
            limit = 20,
            offset = 0,
            reviewed = true,
            sort = "taxon",
            speciesId = 42
        )

        assertTrue(result.isSuccess)
        val resp = result.getOrThrow()
        assertEquals(1, resp.total)
        assertEquals(4, resp.totalRecords)
        assertEquals(1, resp.items.size)
        assertEquals("白颊噪鹛", resp.items[0].displayName)
        assertEquals(4, resp.items[0].sightingCount)

        val recorded = server.takeRequest()
        val requestUrl = recorded.requestUrl
        assertNotNull(requestUrl)
        assertEquals("500000", requestUrl?.queryParameter("province"))
        assertEquals("500000", requestUrl?.queryParameter("city"))
        assertEquals("L1", requestUrl?.queryParameter("loc_id"))
        assertEquals("噪鹛", requestUrl?.queryParameter("species"))
        assertEquals("噪鹛科", requestUrl?.queryParameter("family"))
        assertEquals("7", requestUrl?.queryParameter("days"))
        assertEquals("true", requestUrl?.queryParameter("notable"))
        assertEquals("true", requestUrl?.queryParameter("hotspot_only"))
        assertEquals("20", requestUrl?.queryParameter("limit"))
        // 新增范围参数：reviewed / sort / species_id
        assertEquals("true", requestUrl?.queryParameter("reviewed"))
        assertEquals("taxon", requestUrl?.queryParameter("sort"))
        assertEquals("42", requestUrl?.queryParameter("species_id"))
    }

    @Test
    fun getHotspots_and_getRegions_success() = runBlocking {
        val hotspotsJson = """
            {
              "items": [
                {
                  "loc_id": "L1",
                  "name": "固戍堡公园",
                  "city_code": "440300",
                  "city_name": "深圳市",
                  "province_code": "440000",
                  "num_species_all_time": 128,
                  "latest_obs_dt": "2026-09-22 17:00"
                }
              ]
            }
        """.trimIndent()
        server.enqueue(MockResponse().setResponseCode(200).setBody(hotspotsJson))

        val hotspotsResult = client.getHotspots(province = "440000", city = "440300")
        assertTrue(hotspotsResult.isSuccess)
        val hotspots = hotspotsResult.getOrThrow()
        assertEquals(1, hotspots.items.size)
        assertEquals("固戍堡公园", hotspots.items[0].name)

        val req1 = server.takeRequest()
        assertTrue(req1.path?.contains("/api/hotspots") == true)
        assertTrue(req1.path?.contains("province=440000") == true)

        val regionsJson = """
            {
              "provinces": [
                {
                  "code": "440000",
                  "name": "广东省",
                  "cities": [{ "code": "440300", "name": "深圳市" }]
                }
              ]
            }
        """.trimIndent()
        server.enqueue(MockResponse().setResponseCode(200).setBody(regionsJson))

        val regionsResult = client.getRegions()
        assertTrue(regionsResult.isSuccess)
        val regions = regionsResult.getOrThrow()
        assertEquals(1, regions.provinces.size)
        assertEquals("广东省", regions.provinces[0].name)

        val req2 = server.takeRequest()
        assertEquals("/api/regions", req2.path)
    }

    @Test
    fun getObservations_rateLimited429() = runBlocking {
        val errBody = """
            {"error": {"code": "rate_limited", "message": "请求太频：同一 IP 的窗口额度用完了，歇一会儿再来"}}
        """.trimIndent()
        server.enqueue(MockResponse().setResponseCode(429).setBody(errBody))

        val result = client.getObservations()
        assertTrue(result.isFailure)
        val ex = result.exceptionOrNull()
        assertTrue(ex?.message?.contains("请求太频") == true)
    }

    @Test
    fun getSpecies_filterParameters() = runBlocking {
        val mockBody = """
            {"total": 0, "limit": 100, "offset": 20, "items": []}
        """.trimIndent()
        server.enqueue(MockResponse().setResponseCode(200).setBody(mockBody))

        val result = client.getSpecies(
            q = "山雀",
            family = "山雀科",
            order = "Passeriformes",
            prot = "two",
            iucn = "CR,EN",
            image = true,
            sound = true,
            divergent = true,
            recent = true,
            limit = 500,   // 超过契约上限 100，客户端钳住
            offset = 20
        )

        assertTrue(result.isSuccess)
        assertEquals(0, result.getOrThrow().total)

        val url = server.takeRequest().requestUrl
        assertNotNull(url)
        assertEquals("/api/species", url?.encodedPath)
        assertEquals("山雀", url?.queryParameter("q"))
        assertEquals("山雀科", url?.queryParameter("family"))
        assertEquals("Passeriformes", url?.queryParameter("order"))
        assertEquals("two", url?.queryParameter("prot"))
        assertEquals("CR,EN", url?.queryParameter("iucn"))
        assertEquals("1", url?.queryParameter("image"))
        assertEquals("1", url?.queryParameter("sound"))
        assertEquals("1", url?.queryParameter("divergent"))
        assertEquals("1", url?.queryParameter("recent"))
        assertEquals("100", url?.queryParameter("limit"))
        assertEquals("20", url?.queryParameter("offset"))
    }

    @Test
    fun getSpeciesDetail_success() = runBlocking {
        val mockBody = """
            {
              "id": 786,
              "zh_name": "大山雀",
              "scientific_name": "Parus cinereus",
              "en_name": "Cinereous Tit",
              "family_zh": "山雀科",
              "family_sci": "Paridae",
              "iucn": "NE",
              "cn_protection": null,
              "sighting_count": 14,
              "recent_count": 2,
              "aliases": [],
              "image_url": null,
              "image_thumb_url": null,
              "image_attribution": null,
              "image_license": null,
              "profile": null,
              "recent_days": [0,0,0,0,1,1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              "recent": [
                {"obs_dt": "2026-10-16 09:12", "loc_name": "个人地点", "is_hotspot": false,
                 "province_name": "广东省", "city_name": "深圳市", "how_many": 2, "is_notable": false},
                {"obs_dt": "2026-10-15 17:40", "loc_name": "个人地点", "is_hotspot": false,
                 "province_name": "广东省", "city_name": "深圳市", "how_many": null, "is_notable": false}
              ],
              "recent_cities": 1,
              "recent_provinces": 1,
              "recent_locations": 2,
              "images": [
                {"url": "https://example.com/full.jpg", "thumb_url": "https://example.com/thumb.jpg",
                 "license": "cc-by", "attribution": "(c) 某人, some rights reserved (CC BY)"}
              ],
              "sounds": [
                {"url": "/api/sounds/1088253/audio", "xc_id": "1088253", "recordist": "Ray Tsu 诸仁",
                 "license": "CC BY-NC-SA 4.0", "license_url": "https://creativecommons.org/licenses/by-nc-sa/4.0/",
                 "page_url": "https://xeno-canto.org/1088253", "bytes": 4729254, "sound_type": "song",
                 "sound_class": "song", "quality": "A", "length": "0:16", "country": "China",
                 "location": "Bai Hua Gang, Songjiang, Shanghai", "recorded_at": "2026-03-13"}
              ]
            }
        """.trimIndent()
        server.enqueue(MockResponse().setResponseCode(200).setBody(mockBody))

        val result = client.getSpeciesDetail(786)
        assertTrue(result.isSuccess)
        val detail = result.getOrThrow()
        assertEquals(786L, detail.entry.id)
        assertEquals("大山雀", detail.entry.displayName)
        assertEquals(2, detail.entry.recentCount)
        // 详情独有：定长 30 的每日柱尺 + 近 30 天记录 + 计数
        assertEquals(30, detail.recentDays.size)
        assertEquals(2, detail.recentDays.sum())
        assertEquals(2, detail.recent.size)
        assertEquals(1, detail.recentCities)
        assertEquals(2, detail.recentLocations)
        // 附件
        assertEquals(1, detail.images.size)
        assertEquals("cc-by", detail.images[0].license)
        assertEquals(1, detail.sounds.size)
        // sounds.url 是相对路径，播放前由调用方 resolveUrl
        assertEquals("/api/sounds/1088253/audio", detail.sounds[0].url)
        assertEquals("Ray Tsu 诸仁", detail.sounds[0].recordist)

        assertEquals("/api/species/786", server.takeRequest().path)
    }

    @Test
    fun getSpeciesDetail_notFound() = runBlocking {
        // 404 带标准错误体：消息取服务端 error.message
        val errBody = """
            {"error": {"code": "not_found", "message": "物种不存在"}}
        """.trimIndent()
        server.enqueue(MockResponse().setResponseCode(404).setBody(errBody))

        val result = client.getSpeciesDetail(999999)
        assertTrue(result.isFailure)
        assertTrue(result.exceptionOrNull()?.message?.contains("物种不存在") == true)

        // 404 没有 JSON 错误体：给可读兜底文案
        server.enqueue(MockResponse().setResponseCode(404))
        val fallback = client.getSpeciesDetail(999999)
        assertTrue(fallback.isFailure)
        assertTrue(fallback.exceptionOrNull()?.message?.contains("404") == true)
    }

    @Test
    fun resolveUrl_relativeAndAbsolute() {
        val base = server.url("/").toString()

        // 同源代理路径（录音）补 baseUrl
        assertEquals(
            base.trimEnd('/') + "/api/sounds/1088253/audio",
            client.resolveUrl("/api/sounds/1088253/audio")
        )
        // 不带前导斜杠的相对路径也补在 baseUrl 后面
        assertEquals(base + "api/meta", client.resolveUrl("api/meta"))
        // 绝对 URL（配图在 OSS 上）原样返回
        val absolute = "https://media.example.com/bird-photo/parus_cinereus/1/full.jpg"
        assertEquals(absolute, client.resolveUrl(absolute))
        assertEquals("http://example.com/x", client.resolveUrl("http://example.com/x"))
    }
}
