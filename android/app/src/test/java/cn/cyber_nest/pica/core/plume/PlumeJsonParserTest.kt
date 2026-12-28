package cn.cyber_nest.pica.core.plume

import cn.cyber_nest.pica.core.plume.PlumeJsonParser
import cn.cyber_nest.pica.core.plume.model.PlumeSighting
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PlumeJsonParserTest {

    @Test
    fun parseObservations_aggregatedResponse() {
        val json = """
            {
              "total": 2,
              "total_records": 7,
              "limit": 50,
              "offset": 0,
              "data_updated_at": "2026-10-16T15:32:47+08:00",
              "items": [
                {
                  "id": 88123,
                  "sub_id": "S402480681",
                  "source": "ebird",
                  "species": {
                    "id": 42,
                    "zh_name": "勺嘴鹬",
                    "scientific_name": "Calidris pygmaea",
                    "en_name": "Spoon-billed Sandpiper"
                  },
                  "raw_species_name": null,
                  "loc": {
                    "id": "L42934410",
                    "name": "东凌防风林",
                    "is_hotspot": true
                  },
                  "lat": null,
                  "lng": null,
                  "coord_precision": "city",
                  "region": {
                    "province_code": "320000",
                    "province_name": "江苏省",
                    "city_code": "320600",
                    "city_name": "南通市"
                  },
                  "obs_dt": "2026-09-22 17:14",
                  "first_obs_dt": "2026-09-19 16:00",
                  "sighting_count": 4,
                  "how_many": 12,
                  "days": [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1,1,0,2],
                  "is_notable": true,
                  "obs_valid": true,
                  "obs_reviewed": true
                },
                {
                  "id": 88124,
                  "sub_id": null,
                  "source": "ebird",
                  "species": {
                    "id": 42,
                    "zh_name": "勺嘴鹬",
                    "scientific_name": "Calidris pygmaea",
                    "en_name": "Spoon-billed Sandpiper"
                  },
                  "raw_species_name": null,
                  "loc": {
                    "id": null,
                    "name": "个人地点",
                    "is_hotspot": false
                  },
                  "lat": null,
                  "lng": null,
                  "coord_precision": "city",
                  "region": {
                    "province_code": "320000",
                    "province_name": "江苏省",
                    "city_code": "320600",
                    "city_name": "南通市"
                  },
                  "obs_dt": "2026-09-27 10:00",
                  "first_obs_dt": "2026-09-22 17:00",
                  "sighting_count": 3,
                  "how_many": null,
                  "is_notable": false
                }
              ]
            }
        """.trimIndent()

        val resp = PlumeJsonParser.parseObservations(json)
        assertEquals(2, resp.total)
        assertEquals(7, resp.totalRecords)
        assertEquals(50, resp.limit)
        assertEquals(0, resp.offset)
        assertEquals("2026-10-16T15:32:47+08:00", resp.dataUpdatedAt)
        assertEquals(2, resp.items.size)

        val hot = resp.items[0]
        assertEquals(88123L, hot.id)
        assertEquals("S402480681", hot.subId)
        assertEquals("ebird", hot.source)
        assertNotNull(hot.species)
        assertEquals("勺嘴鹬", hot.species?.zhName)
        assertEquals("勺嘴鹬", hot.displayName)
        assertEquals("Calidris pygmaea", hot.species?.scientificName)
        assertNull(hot.rawSpeciesName)
        assertNotNull(hot.loc)
        assertEquals("L42934410", hot.loc?.id)
        assertEquals("东凌防风林", hot.loc?.name)
        assertTrue(hot.loc?.isHotspot == true)
        assertNull(hot.lat)
        assertNull(hot.lng)
        assertEquals("city", hot.coordPrecision)
        assertEquals("江苏省", hot.region?.provinceName)
        assertEquals("南通市", hot.region?.cityName)
        assertEquals("江苏省 南通市", hot.displayRegion)
        assertEquals("2026-09-22 17:14", hot.obsDt)
        assertEquals("2026-09-19 16:00", hot.firstObsDt)
        assertEquals(4, hot.sightingCount)
        assertEquals(12, hot.howMany)
        // 多记录组只报条数：how_many 是各条上报相加，展示会被误读成个体数（见 SightingCountTextTest）
        assertEquals("4 条", hot.displayCount)
        assertTrue(hot.isNotable)
        // 每日柱尺：与请求 days 等长（真实响应恒为 30），求和 = sighting_count
        assertEquals(30, hot.days.size)
        assertEquals(4, hot.days.sum())
        assertEquals(2, hot.days[29])
        // eBird 组级核验状态：true,true = 人工审核通过
        assertTrue(hot.obsValid)
        assertTrue(hot.obsReviewed)

        val personal = resp.items[1]
        assertNull(personal.loc?.id)
        assertEquals("个人地点", personal.loc?.name)
        assertFalse(personal.loc?.isHotspot == true)
        assertEquals(3, personal.sightingCount)
        assertNull(personal.howMany)
        assertEquals("3 条", personal.displayCount)
        // 缺失 days / obs_* 时容错：空数组 + false
        assertTrue(personal.days.isEmpty())
        assertFalse(personal.obsValid)
        assertFalse(personal.obsReviewed)
    }

    @Test
    fun parseObservations_timeSpanFormatting() {
        // 同天跨时间
        assertEquals("09-22 16:00 ~ 17:14", PlumeSighting.formatTimeSpan("2026-09-22 16:00", "2026-09-22 17:14"))
        // 跨天
        assertEquals("09-19 ~ 09-27", PlumeSighting.formatTimeSpan("2026-09-19 16:00", "2026-09-27 10:00"))
        // 单条
        assertEquals("09-22 17:14", PlumeSighting.formatTimeSpan("2026-09-22 17:14", "2026-09-22 17:14"))
        // 仅日期无时间
        assertEquals("09-22", PlumeSighting.formatTimeSpan("2026-09-22", "2026-09-22"))
    }

    @Test
    fun parseObservations_unmappedSpeciesUsesRawSpeciesName() {
        val json = """
            {
              "total": 1,
              "limit": 50,
              "offset": 0,
              "items": [
                {
                  "id": 999,
                  "source": "ebird",
                  "species": null,
                  "raw_species_name": "Barnacle x Canada Goose (hybrid)",
                  "loc": {
                    "id": "L123",
                    "name": "某公园",
                    "is_hotspot": false
                  },
                  "lat": 31.23,
                  "lng": 121.47,
                  "coord_precision": "exact",
                  "obs_dt": "2026-10-15 08:30",
                  "how_many": null,
                  "is_notable": false
                }
              ]
            }
        """.trimIndent()

        val resp = PlumeJsonParser.parseObservations(json)
        val item = resp.items[0]
        assertNull(item.species)
        assertEquals("Barnacle x Canada Goose (hybrid)", item.rawSpeciesName)
        assertEquals("Barnacle x Canada Goose (hybrid)", item.displayName)
        assertEquals("—", item.displayCount)
        assertFalse(item.isNotable)
        assertEquals(31.23, item.lat ?: 0.0, 0.001)
        assertEquals(121.47, item.lng ?: 0.0, 0.001)
        assertEquals("exact", item.coordPrecision)
    }

    @Test
    fun parseObservations_verificationCombination() {
        // false,true = 组内含已被 eBird 否决的记录（组合读法见 contracts.md §2）
        val json = """
            {
              "total": 1,
              "total_records": 4,
              "limit": 50,
              "offset": 0,
              "items": [
                {
                  "id": 100,
                  "source": "ebird",
                  "species": {
                    "id": 42,
                    "scientific_name": "Calidris pygmaea"
                  },
                  "raw_species_name": null,
                  "loc": { "name": "东凌防风林", "is_hotspot": true },
                  "coord_precision": "city",
                  "obs_dt": "2026-10-15 08:30",
                  "first_obs_dt": "2026-10-14 08:30",
                  "sighting_count": 4,
                  "how_many": null,
                  "days": [0, 1, 1, 1, 1, 0, 0],
                  "is_notable": true,
                  "obs_valid": false,
                  "obs_reviewed": true
                }
              ]
            }
        """.trimIndent()

        val item = PlumeJsonParser.parseObservations(json).items[0]
        assertFalse(item.obsValid)
        assertTrue(item.obsReviewed)
        // days 长度 = 请求的 days（这里是 7），索引 0 最旧、最后一项今天
        assertEquals(7, item.days.size)
        assertEquals(1, item.days[1])
        assertEquals(0, item.days[6])
        assertEquals(4, item.days.sum())
        assertEquals("Calidris pygmaea", item.displayName)
        assertEquals("4 条", item.displayCount)
    }

    @Test
    fun parseHotspots_success() {
        val json = """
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

        val resp = PlumeJsonParser.parseHotspots(json)
        assertEquals(1, resp.items.size)
        val h = resp.items[0]
        assertEquals("L1", h.locId)
        assertEquals("固戍堡公园", h.name)
        assertEquals("深圳市", h.cityName)
        assertEquals(128, h.numSpeciesAllTime)
    }

    @Test
    fun parseRegions_success() {
        val json = """
            {
              "provinces": [
                {
                  "code": "440000",
                  "name": "广东省",
                  "cities": [
                    { "code": "440300", "name": "深圳市" }
                  ]
                }
              ]
            }
        """.trimIndent()

        val resp = PlumeJsonParser.parseRegions(json)
        assertEquals(1, resp.provinces.size)
        assertEquals("440000", resp.provinces[0].code)
        assertEquals("广东省", resp.provinces[0].name)
        assertEquals(1, resp.provinces[0].cities.size)
        assertEquals("深圳市", resp.provinces[0].cities[0].name)
    }

    @Test
    fun parseMeta_standard() {
        val json = """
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

        val meta = PlumeJsonParser.parseMeta(json)
        assertEquals("2026-10-16T14:40:49+08:00", meta.dataUpdatedAt)
        assertEquals(7757L, meta.sightingsCount)
        assertEquals(6506L, meta.hotspotsCount)
        assertEquals(1549L, meta.speciesCount)
        assertEquals(12L, meta.unmappedCount)
        assertFalse(meta.stale)
    }
}
