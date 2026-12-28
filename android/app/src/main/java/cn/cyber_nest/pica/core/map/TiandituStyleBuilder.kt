package cn.cyber_nest.pica.core.map

import org.json.JSONArray
import org.json.JSONObject

/**
 * 天地图底图模式：
 * - [SATELLITE]：卫星影像（img_w）+ 中文注记（cia_w），观鸟看湿地/林缘/滩涂默认首选
 * - [VECTOR]：电子矢量（vec_w）+ 中文注记（cva_w），道路与水系清晰
 */
enum class TiandituLayerMode(
    val label: String,
    val baseLayer: String,
    val baseService: String,
    val labelLayer: String,
    val labelService: String,
    val backgroundColor: String
) {
    SATELLITE(
        label = "卫星",
        baseLayer = "img",
        baseService = "img_w",
        labelLayer = "cia",
        labelService = "cia_w",
        backgroundColor = "#141A1E"
    ),
    VECTOR(
        label = "矢量",
        baseLayer = "vec",
        baseService = "vec_w",
        labelLayer = "cva",
        labelService = "cva_w",
        backgroundColor = "#F3F4F6"
    )
}

/**
 * 构建天地图球面墨卡托（EPSG:3857 / TILEMATRIXSET=w）的 MapLibre Style v8 JSON。
 *
 * 坐标系说明：天地图 CGCS2000 与 eBird / GPS 的 WGS-84 偏差在厘米级，
 * 在常规观鸟尺度下可视为零偏移，直接落点无需做 GCJ-02 纠偏。
 */
object TiandituStyleBuilder {

    private val SUBDOMAINS = (0..7).toList()

    fun buildTileUrls(service: String, layer: String, tk: String): List<String> =
        SUBDOMAINS.map { sub ->
            "https://t$sub.tianditu.gov.cn/$service/wmts" +
                "?SERVICE=WMTS&REQUEST=GetTile&VERSION=1.0.0" +
                "&LAYER=$layer&STYLE=default&TILEMATRIXSET=w&FORMAT=tiles" +
                "&TILEMATRIX={z}&TILEROW={y}&TILECOL={x}&tk=$tk"
        }

    fun buildStyleJson(mode: TiandituLayerMode, tk: String): String {
        val baseSource = JSONObject().apply {
            put("type", "raster")
            put("tiles", JSONArray(buildTileUrls(mode.baseService, mode.baseLayer, tk)))
            put("tileSize", 256)
            put("minzoom", 1)
            put("maxzoom", 18)
            put("attribution", "© 天地图")
        }

        val labelSource = JSONObject().apply {
            put("type", "raster")
            put("tiles", JSONArray(buildTileUrls(mode.labelService, mode.labelLayer, tk)))
            put("tileSize", 256)
            put("minzoom", 1)
            put("maxzoom", 18)
        }

        val sources = JSONObject().apply {
            put("tdt_base", baseSource)
            put("tdt_label", labelSource)
        }

        val layers = JSONArray().apply {
            put(
                JSONObject().apply {
                    put("id", "bg")
                    put("type", "background")
                    put("paint", JSONObject().put("background-color", mode.backgroundColor))
                }
            )
            put(
                JSONObject().apply {
                    put("id", "tdt_base_layer")
                    put("type", "raster")
                    put("source", "tdt_base")
                }
            )
            put(
                JSONObject().apply {
                    put("id", "tdt_label_layer")
                    put("type", "raster")
                    put("source", "tdt_label")
                }
            )
        }

        return JSONObject().apply {
            put("version", 8)
            put("name", "Tianditu ${mode.label}")
            put("sources", sources)
            put("layers", layers)
        }.toString()
    }
}
