package cn.cyber_nest.pica.core.plume

import cn.cyber_nest.pica.core.plume.PlumeJsonParser
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * 物种图鉴两个接口的解析测试。
 *
 * JSON 样本取自线上真实响应（https://api.example.com），测试里**不联网**：
 * - 目录样本：GET /api/species?limit=1（id=1 栗树鸭，带配图与完整 profile）；
 * - 详情样本：GET /api/species/1（5 张图、2 条录音、recent_days 30 格、完整 profile）；
 * - 空档案样本：GET /api/species/140（只有 traits、intro 为 null、recent/images/sounds 全空）。
 */
class PlumeSpeciesParserTest {

    @Test
    fun parseSpeciesCatalog_fullFields() {
        val json = """
            {
              "total": 1549,
              "limit": 1,
              "offset": 0,
              "items": [
                {
                  "id": 1,
                  "zh_name": "栗树鸭",
                  "scientific_name": "Dendrocygna javanica",
                  "en_name": "Lesser Whistling Duck",
                  "family_zh": "鸭科",
                  "family_sci": "Anatidae",
                  "iucn": "LC",
                  "cn_protection": "国家二级",
                  "sighting_count": 1,
                  "recent_count": 1,
                  "aliases": [
                    {"source": "avibase", "key_type": "zh_name", "key_value": "栗树鸭"},
                    {"source": "ebird", "key_type": "species_code", "key_value": "lewduc1"}
                  ],
                  "image_url": "https://media.example.com/bird-photo/dendrocygna_javanica/1/full.jpg",
                  "image_thumb_url": "https://media.example.com/bird-photo/dendrocygna_javanica/1/thumb.jpg",
                  "image_attribution": "(c) Afsar Nayakkan, some rights reserved (CC BY)",
                  "image_license": "cc-by",
                  "profile": {
                    "traits": {
                      "mass_g": 519.6, "wing_mm": 193.8, "tail_mm": 51.2, "tarsus_mm": 41.6, "beak_length_mm": 43.5,
                      "habitat": "Wetland", "habitat_density": 3, "migration": 2,
                      "trophic_level": "Herbivore", "trophic_niche": "Herbivore aquatic", "primary_lifestyle": "Aquatic",
                      "range_size_km2": 7094720.0, "inferred": false, "inherited_from": null
                    },
                    "intro": {
                      "text": "栗树鸭（学名：Dendrocygna javanica）为鸭科树鸭属的鸟类。",
                      "title": "栗树鸭",
                      "url": "https://zh.wikipedia.org/w/index.php?oldid=94720693",
                      "license": "CC BY-SA 4.0",
                      "attribution": "中文维基百科"
                    }
                  }
                }
              ]
            }
        """.trimIndent()

        val resp = PlumeJsonParser.parseSpeciesCatalog(json)
        assertEquals(1549, resp.total)
        assertEquals(1, resp.limit)
        assertEquals(1, resp.items.size)

        val item = resp.items[0]
        assertEquals(1L, item.id)
        assertEquals("栗树鸭", item.zhName)
        assertEquals("Dendrocygna javanica", item.scientificName)
        assertEquals("Lesser Whistling Duck", item.enName)
        assertEquals("鸭科", item.familyZh)
        assertEquals("Anatidae", item.familySci)
        assertEquals("LC", item.iucn)
        assertEquals("国家二级", item.cnProtection)
        assertEquals(1, item.sightingCount)
        assertEquals(1, item.recentCount)
        assertEquals(2, item.aliases.size)
        assertEquals("avibase", item.aliases[0].source)
        assertEquals("zh_name", item.aliases[0].keyType)
        assertEquals("栗树鸭", item.aliases[0].keyValue)

        // 配图四字段：attribution / license 是 CC 许可的强制署名，必须原样带出来
        assertEquals(
            "https://media.example.com/bird-photo/dendrocygna_javanica/1/full.jpg",
            item.imageUrl
        )
        assertEquals(
            "https://media.example.com/bird-photo/dendrocygna_javanica/1/thumb.jpg",
            item.imageThumbUrl
        )
        assertEquals("(c) Afsar Nayakkan, some rights reserved (CC BY)", item.imageAttribution)
        assertEquals("cc-by", item.imageLicense)
        assertTrue(item.hasImage)

        // profile：traits 全字段 + intro 全字段
        val profile = item.profile
        assertNotNull(profile)
        val traits = profile?.traits
        assertNotNull(traits)
        assertEquals(519.6, traits?.massG ?: 0.0, 0.0001)
        assertEquals(193.8, traits?.wingMm ?: 0.0, 0.0001)
        assertEquals(51.2, traits?.tailMm ?: 0.0, 0.0001)
        assertEquals(41.6, traits?.tarsusMm ?: 0.0, 0.0001)
        assertEquals(43.5, traits?.beakLengthMm ?: 0.0, 0.0001)
        assertEquals("Wetland", traits?.habitat)
        assertEquals(3, traits?.habitatDensity)
        assertEquals(2, traits?.migration)
        assertEquals("Herbivore", traits?.trophicLevel)
        assertEquals("Herbivore aquatic", traits?.trophicNiche)
        assertEquals("Aquatic", traits?.primaryLifestyle)
        assertEquals(7094720.0, traits?.rangeSizeKm2 ?: 0.0, 0.001)
        assertFalse(traits?.inferred == true)
        assertNull(traits?.inheritedFrom)
        assertTrue(traits?.hasAnyMetric == true)

        val intro = profile?.intro
        assertNotNull(intro)
        assertEquals("栗树鸭（学名：Dendrocygna javanica）为鸭科树鸭属的鸟类。", intro?.text)
        assertEquals("栗树鸭", intro?.title)
        assertEquals("https://zh.wikipedia.org/w/index.php?oldid=94720693", intro?.url)
        assertEquals("CC BY-SA 4.0", intro?.license)
        assertEquals("中文维基百科", intro?.attribution)
        assertFalse(profile?.isEmpty == true)
    }

    @Test
    fun parseSpeciesCatalog_toleratesMissingOptionalFields() {
        // 最小形状：没有配图、没有 profile、没有 recent_count / aliases（真实响应里这两种块经常缺席）
        val json = """
            {
              "total": 1549,
              "limit": 1,
              "offset": 0,
              "items": [
                {
                  "id": 2,
                  "zh_name": "棉凫",
                  "scientific_name": "Nettapus coromandelianus",
                  "en_name": "Cotton Pygmy Goose",
                  "family_zh": "鸭科",
                  "family_sci": "Anatidae",
                  "iucn": "LC",
                  "cn_protection": null,
                  "sighting_count": 0
                }
              ]
            }
        """.trimIndent()

        val item = PlumeJsonParser.parseSpeciesCatalog(json).items[0]
        assertEquals(2L, item.id)
        assertEquals(0, item.recentCount)
        assertTrue(item.aliases.isEmpty())
        assertNull(item.imageUrl)
        assertNull(item.imageThumbUrl)
        assertNull(item.imageAttribution)
        assertNull(item.imageLicense)
        assertFalse(item.hasImage)
        assertNull(item.profile)
        assertEquals("棉凫", item.displayName)
    }

    @Test
    fun parseSpeciesCatalog_disabledImageKeepsAttributionButHasImageFalse() {
        // 人工停用配图：两个 URL 变 null，attribution/license 照旧返回；客户端按「没有图」处理。
        val json = """
            {
              "total": 1,
              "limit": 20,
              "offset": 0,
              "items": [
                {
                  "id": 3,
                  "scientific_name": "Oxyura leucocephala",
                  "sighting_count": 5,
                  "recent_count": 0,
                  "aliases": [],
                  "image_url": null,
                  "image_thumb_url": null,
                  "image_attribution": "(c) 某人, some rights reserved (CC BY)",
                  "image_license": "cc-by"
                }
              ]
            }
        """.trimIndent()

        val item = PlumeJsonParser.parseSpeciesCatalog(json).items[0]
        assertNull(item.imageUrl)
        assertFalse(item.hasImage)
        // 署名数据仍在 DTO 里，但展示层没有 URL 时整块不渲染
        assertEquals("(c) 某人, some rights reserved (CC BY)", item.imageAttribution)
        assertEquals("cc-by", item.imageLicense)
    }

    @Test
    fun parseSpeciesDetail_fullFieldsAndAttachments() {
        // GET /api/species/1 的真实形状：entry 字段 + recent_days(30) + recent + 三个计数 + 5 图 + 2 录音
        val json = """
            {
              "id": 1,
              "zh_name": "栗树鸭",
              "scientific_name": "Dendrocygna javanica",
              "en_name": "Lesser Whistling Duck",
              "family_zh": "鸭科",
              "family_sci": "Anatidae",
              "iucn": "LC",
              "cn_protection": "国家二级",
              "sighting_count": 1,
              "recent_count": 1,
              "aliases": [
                {"source": "avibase", "key_type": "zh_name", "key_value": "栗树鸭"},
                {"source": "ebird", "key_type": "species_code", "key_value": "lewduc1"}
              ],
              "image_url": "https://media.example.com/bird-photo/dendrocygna_javanica/1/full.jpg",
              "image_thumb_url": "https://media.example.com/bird-photo/dendrocygna_javanica/1/thumb.jpg",
              "image_attribution": "(c) Afsar Nayakkan, some rights reserved (CC BY)",
              "image_license": "cc-by",
              "profile": {
                "traits": {
                  "mass_g": 519.6, "wing_mm": 193.8, "tail_mm": 51.2, "tarsus_mm": 41.6, "beak_length_mm": 43.5,
                  "habitat": "Wetland", "habitat_density": 3, "migration": 2,
                  "trophic_level": "Herbivore", "trophic_niche": "Herbivore aquatic", "primary_lifestyle": "Aquatic",
                  "range_size_km2": 7094720.0, "inferred": false, "inherited_from": null
                },
                "intro": {
                  "text": "栗树鸭（学名：Dendrocygna javanica）为鸭科树鸭属的鸟类。",
                  "title": "栗树鸭",
                  "url": "https://zh.wikipedia.org/w/index.php?oldid=94720693",
                  "license": "CC BY-SA 4.0",
                  "attribution": "中文维基百科"
                }
              },
              "recent_days": [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1,0,0,0],
              "recent": [
                {
                  "obs_dt": "2026-10-16 10:01",
                  "loc_name": "漓江桂林至阳朔段 (Guilin-Yangshuo Ferry on Li River)",
                  "is_hotspot": true,
                  "province_name": "广西壮族自治区",
                  "city_name": "桂林市",
                  "how_many": 5,
                  "is_notable": false
                }
              ],
              "recent_cities": 1,
              "recent_provinces": 1,
              "recent_locations": 1,
              "sounds": [
                {
                  "url": "/api/sounds/1051833/audio",
                  "xc_id": "1051833",
                  "recordist": "Ujjal Kishor De",
                  "license": "CC BY-SA 4.0",
                  "license_url": "https://creativecommons.org/licenses/by-sa/4.0/",
                  "page_url": "https://xeno-canto.org/1051833",
                  "bytes": 7994508,
                  "sound_type": "song, subsong",
                  "sound_class": "song",
                  "quality": "A",
                  "length": "0:45",
                  "country": "India",
                  "location": "Ambedkar College, fatikroy, Unakoti, Tripura",
                  "recorded_at": "2025-11-01"
                },
                {
                  "url": "/api/sounds/991324/audio",
                  "xc_id": "991324",
                  "recordist": "Joost van Bruggen",
                  "license": "CC BY-NC-ND 4.0",
                  "license_url": "https://creativecommons.org/licenses/by-nc-nd/4.0/",
                  "page_url": "https://xeno-canto.org/991324",
                  "bytes": 15425990,
                  "sound_type": "call, flight call",
                  "sound_class": "call",
                  "quality": "A",
                  "length": "0:58",
                  "country": "Cambodia",
                  "location": "Prey Veng-marsh, Cambodia",
                  "recorded_at": "2025-02-25"
                }
              ],
              "images": [
                {
                  "url": "https://media.example.com/bird-photo/dendrocygna_javanica/1/full.jpg",
                  "thumb_url": "https://media.example.com/bird-photo/dendrocygna_javanica/1/thumb.jpg",
                  "license": "cc-by",
                  "attribution": "(c) Afsar Nayakkan, some rights reserved (CC BY)"
                },
                {
                  "url": "https://media.example.com/bird-photo/dendrocygna_javanica/2/full.jpg",
                  "thumb_url": "https://media.example.com/bird-photo/dendrocygna_javanica/2/thumb.jpg",
                  "license": "cc-by",
                  "attribution": "(c) Donald Davesne, some rights reserved (CC BY)"
                }
              ]
            }
        """.trimIndent()

        val detail = PlumeJsonParser.parseSpeciesDetail(json)

        // entry 部分
        assertEquals(1L, detail.entry.id)
        assertEquals("栗树鸭", detail.entry.displayName)
        assertEquals(1, detail.entry.recentCount)
        assertTrue(detail.entry.hasImage)
        assertNotNull(detail.entry.profile?.traits)
        assertEquals("CC BY-SA 4.0", detail.entry.profile?.intro?.license)

        // recent_days：契约定长 30，求和 = recent_count
        assertEquals(30, detail.recentDays.size)
        assertEquals(1, detail.recentDays.sum())
        assertEquals(1, detail.recentDays[26])

        // recent：最多 6 条，地点名已按 ADR 0005 降级
        assertEquals(1, detail.recent.size)
        val recent = detail.recent[0]
        assertEquals("2026-10-16 10:01", recent.obsDt)
        assertEquals("漓江桂林至阳朔段 (Guilin-Yangshuo Ferry on Li River)", recent.locName)
        assertTrue(recent.isHotspot)
        assertEquals("广西壮族自治区", recent.provinceName)
        assertEquals("桂林市", recent.cityName)
        assertEquals(5, recent.howMany)
        assertFalse(recent.isNotable)

        // 三个去重计数
        assertEquals(1, detail.recentCities)
        assertEquals(1, detail.recentProvinces)
        assertEquals(1, detail.recentLocations)

        // 多图：逐张带 license / attribution（CC 强制署名）
        assertEquals(2, detail.images.size)
        assertEquals("cc-by", detail.images[0].license)
        assertEquals("(c) Afsar Nayakkan, some rights reserved (CC BY)", detail.images[0].attribution)
        assertNotNull(detail.images[0].thumbUrl)
        assertEquals(
            "https://media.example.com/bird-photo/dendrocygna_javanica/2/full.jpg",
            detail.images[1].url
        )

        // 多录音：url 是相对路径（播放前需 resolveUrl），署名/许可/回链逐条保留
        assertEquals(2, detail.sounds.size)
        val sound = detail.sounds[0]
        assertEquals("/api/sounds/1051833/audio", sound.url)
        assertEquals("1051833", sound.xcId)
        assertEquals("Ujjal Kishor De", sound.recordist)
        assertEquals("CC BY-SA 4.0", sound.license)
        assertEquals("https://creativecommons.org/licenses/by-sa/4.0/", sound.licenseUrl)
        assertEquals("https://xeno-canto.org/1051833", sound.pageUrl)
        assertEquals(7994508L, sound.bytes)
        assertEquals("song, subsong", sound.soundType)
        assertEquals("song", sound.soundClass)
        assertEquals("A", sound.quality)
        assertEquals("0:45", sound.length)
        assertEquals("India", sound.country)
        assertEquals("2025-11-01", sound.recordedAt)
        assertEquals("call", detail.sounds[1].soundClass)
    }

    @Test
    fun parseSpeciesDetail_emptySections() {
        // GET /api/species/140 的真实形状：intro 为 null、recent 为空、30 个 0、无图无声
        val json = """
            {
              "id": 140,
              "zh_name": "霍氏金鹃",
              "scientific_name": "Chrysococcyx basalis",
              "en_name": "Horsfield's Bronze Cuckoo",
              "family_zh": "杜鹃科",
              "family_sci": "Cuculidae",
              "iucn": "LC",
              "cn_protection": null,
              "sighting_count": 0,
              "recent_count": 0,
              "aliases": [],
              "image_url": null,
              "image_thumb_url": null,
              "image_attribution": null,
              "image_license": null,
              "profile": {
                "traits": {
                  "mass_g": 23.1, "wing_mm": 99.6, "tail_mm": 68.4, "tarsus_mm": 18.0, "beak_length_mm": 15.9,
                  "habitat": "Woodland", "habitat_density": 2, "migration": 1,
                  "trophic_level": "Carnivore", "trophic_niche": "Invertivore", "primary_lifestyle": "Generalist",
                  "range_size_km2": 7686831.0, "inferred": false, "inherited_from": null
                },
                "intro": null
              },
              "recent_days": [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              "recent": [],
              "recent_cities": 0,
              "recent_provinces": 0,
              "recent_locations": 0,
              "sounds": [],
              "images": []
            }
        """.trimIndent()

        val detail = PlumeJsonParser.parseSpeciesDetail(json)
        assertEquals(140L, detail.entry.id)
        assertEquals(0, detail.entry.recentCount)
        assertFalse(detail.entry.hasImage)
        assertEquals(30, detail.recentDays.size)
        assertTrue(detail.recentDays.all { it == 0 })
        assertTrue(detail.recent.isEmpty())
        assertEquals(0, detail.recentCities)
        assertEquals(0, detail.recentProvinces)
        assertEquals(0, detail.recentLocations)
        assertTrue(detail.images.isEmpty())
        assertTrue(detail.sounds.isEmpty())
        // 只有 traits 的 profile：intro 为 null，但整块 profile 不丢
        assertNotNull(detail.entry.profile)
        assertNull(detail.entry.profile?.intro)
        assertNotNull(detail.entry.profile?.traits)
        assertEquals("Woodland", detail.entry.profile?.traits?.habitat)
    }

    @Test
    fun parseSpeciesDetail_missingOptionalBlocks() {
        // 容错：整个 profile / images / sounds / recent* 缺席时也不抛异常
        val json = """
            {
              "id": 999,
              "scientific_name": "Testus invisibilis",
              "sighting_count": 0,
              "recent_count": 0,
              "aliases": []
            }
        """.trimIndent()

        val detail = PlumeJsonParser.parseSpeciesDetail(json)
        assertEquals(999L, detail.entry.id)
        assertNull(detail.entry.zhName)
        assertEquals("Testus invisibilis", detail.entry.displayName)
        assertNull(detail.entry.profile)
        assertEquals(30, detail.recentDays.size)
        assertTrue(detail.recentDays.all { it == 0 })
        assertTrue(detail.recent.isEmpty())
        assertTrue(detail.images.isEmpty())
        assertTrue(detail.sounds.isEmpty())
        assertEquals(0, detail.recentCities)
    }

    @Test
    fun parseSpeciesDetail_recentListAndMalformedAttachments() {
        // recent 最多 6 条；how_many 可空；没有 url 的图片/录音条目直接跳过（其余字段是署名，不能单独成图）
        val json = """
            {
              "id": 786,
              "scientific_name": "Parus cinereus",
              "sighting_count": 14,
              "recent_count": 96,
              "aliases": [],
              "recent": [
                {"obs_dt": "2026-10-18 16:48", "loc_name": "中山大学南校园", "is_hotspot": true,
                 "province_name": "广东省", "city_name": "广州市", "how_many": 2, "is_notable": false},
                {"obs_dt": "2026-10-18 16:00", "loc_name": "上海植物园", "is_hotspot": true,
                 "province_name": "上海市", "city_name": "上海市", "how_many": null, "is_notable": false},
                {"obs_dt": "2026-10-18 15:30", "loc_name": "个人地点", "is_hotspot": false,
                 "province_name": "浙江省", "city_name": "杭州市", "how_many": 2, "is_notable": false},
                {"obs_dt": "2026-10-18 15:06", "loc_name": "绿水湾湿地", "is_hotspot": true,
                 "province_name": "江苏省", "city_name": "南京市", "how_many": 1, "is_notable": false},
                {"obs_dt": "2026-10-18 15:05", "loc_name": "百望山公园北门腹", "is_hotspot": false,
                 "province_name": "北京市", "city_name": "北京市", "how_many": 1, "is_notable": false},
                {"obs_dt": "2026-10-18 14:13", "loc_name": "边村湿地", "is_hotspot": true,
                 "province_name": "天津市", "city_name": "天津市", "how_many": 1, "is_notable": false}
              ],
              "images": [
                {"thumb_url": "https://example.com/thumb.jpg", "license": "cc-by", "attribution": "(c) 某人"},
                {"url": "https://example.com/2/full.jpg", "thumb_url": null, "license": "cc0", "attribution": "(c) 某人"}
              ],
              "sounds": [
                {"xc_id": "1", "recordist": "某人", "license": "CC BY", "page_url": "https://xeno-canto.org/1"},
                {"url": "https://example.com/sound.mp3", "xc_id": "2", "recordist": "某人", "license": "CC BY"}
              ]
            }
        """.trimIndent()

        val detail = PlumeJsonParser.parseSpeciesDetail(json)
        assertEquals(6, detail.recent.size)
        assertNull(detail.recent[1].howMany)
        assertEquals("个人地点", detail.recent[2].locName)
        assertFalse(detail.recent[2].isHotspot)

        assertEquals(1, detail.images.size)
        assertEquals("https://example.com/2/full.jpg", detail.images[0].url)
        assertNull(detail.images[0].thumbUrl)

        assertEquals(1, detail.sounds.size)
        assertEquals("https://example.com/sound.mp3", detail.sounds[0].url)
        assertNull(detail.sounds[0].pageUrl)
    }

    @Test
    fun parseSpeciesChecklists_parsesArrayAndToleratesNullFields() {
        val json = """
            [
              {
                "checklist": "avilist",
                "version": "2025",
                "sci_name": "Parus cinereus",
                "zh_name": "苍背山雀",
                "en_name": "Cinereous Tit",
                "code": null,
                "extra": null
              },
              {
                "checklist": "ebird",
                "version": "2024",
                "sci_name": "Parus cinereus",
                "zh_name": "苍背山雀",
                "en_name": "Cinereous Tit",
                "code": "cintit1"
              },
              {
                "checklist": "zheng4",
                "version": "4th",
                "sci_name": "Parus minor",
                "zh_name": "大山雀",
                "en_name": null,
                "code": null
              }
            ]
        """.trimIndent()

        val list = PlumeJsonParser.parseSpeciesChecklists(json)
        assertEquals(3, list.size)

        assertEquals("avilist", list[0].checklist)
        assertEquals("2025", list[0].version)
        assertEquals("Parus cinereus", list[0].sciName)
        assertEquals("苍背山雀", list[0].zhName)
        assertEquals("Cinereous Tit", list[0].enName)
        assertNull(list[0].code)

        assertEquals("ebird", list[1].checklist)
        assertEquals("cintit1", list[1].code)

        assertEquals("zheng4", list[2].checklist)
        assertEquals("Parus minor", list[2].sciName)
        assertEquals("大山雀", list[2].zhName)
        assertNull(list[2].enName)

        assertTrue(PlumeJsonParser.parseSpeciesChecklists("[]").isEmpty())
    }
}
