package cn.cyber_nest.pica.core.map

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class TiandituStyleBuilderTest {

    @Test
    fun `buildTileUrls generates 8 subdomains with wmts parameters`() {
        val urls = TiandituStyleBuilder.buildTileUrls(
            service = "img_w",
            layer = "img",
            tk = "test_token"
        )
        assertEquals(8, urls.size)
        assertTrue(urls.first().startsWith("https://t0.tianditu.gov.cn/img_w/wmts?"))
        assertTrue(urls.last().startsWith("https://t7.tianditu.gov.cn/img_w/wmts?"))
        assertTrue(urls.first().contains("LAYER=img"))
        assertTrue(urls.first().contains("TILEMATRIXSET=w"))
        assertTrue(urls.first().contains("tk=test_token"))
    }

    @Test
    fun `buildStyleJson produces valid v8 style with base and label raster layers`() {
        val satJson = TiandituStyleBuilder.buildStyleJson(TiandituLayerMode.SATELLITE, "demo_tk")
        val root = JSONObject(satJson)
        assertEquals(8, root.getInt("version"))

        val sources = root.getJSONObject("sources")
        val baseTiles = sources.getJSONObject("tdt_base").getJSONArray("tiles")
        val labelTiles = sources.getJSONObject("tdt_label").getJSONArray("tiles")
        assertEquals(8, baseTiles.length())
        assertEquals(8, labelTiles.length())
        assertTrue(baseTiles.getString(0).contains("img_w"))
        assertTrue(labelTiles.getString(0).contains("cia_w"))

        val layers = root.getJSONArray("layers")
        assertEquals(3, layers.length())
        assertEquals("tdt_base_layer", layers.getJSONObject(1).getString("id"))
        assertEquals("tdt_label_layer", layers.getJSONObject(2).getString("id"))
    }
}
