package cn.cyber_nest.pica.core.map

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Fullscreen
import androidx.compose.material.icons.filled.Layers
import androidx.compose.material.icons.filled.MyLocation
import androidx.compose.material.icons.outlined.Map
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import cn.cyber_nest.pica.BuildConfig
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner2
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaType
import org.maplibre.android.camera.CameraPosition
import org.maplibre.android.camera.CameraUpdateFactory
import org.maplibre.android.geometry.LatLng
import org.maplibre.android.geometry.LatLngBounds
import org.maplibre.android.maps.MapLibreMap
import org.maplibre.android.maps.MapView
import org.maplibre.android.maps.Style
import org.maplibre.android.style.expressions.Expression
import org.maplibre.android.style.layers.CircleLayer
import org.maplibre.android.style.layers.PropertyFactory
import org.maplibre.android.style.sources.GeoJsonSource
import org.maplibre.geojson.Feature
import org.maplibre.geojson.FeatureCollection
import org.maplibre.geojson.Point

/**
 * 地图上的一个落点（WGS-84 坐标，仅承载已通过 ADR 0005 校验的 exact 精度坐标）。
 */
data class MapPinItem(
    val id: String,
    val lat: Double,
    val lng: Double,
    val title: String,
    val subtitle: String = "",
    val isNotable: Boolean = false,
    val count: Int = 1
)

private const val PINS_SOURCE_ID = "pica_pins_source"
private const val PINS_HALO_LAYER_ID = "pica_pins_halo_layer"
private const val PINS_CIRCLE_LAYER_ID = "pica_pins_circle_layer"
private const val PROP_ID = "id"
private const val PROP_NOTABLE = "notable"
private const val PROP_SELECTED = "selected"
private const val PROP_COUNT = "count"

private val DEFAULT_CHINA_CENTER = LatLng(35.0, 105.0)
private const val DEFAULT_CHINA_ZOOM = 3.5

/**
 * 基于 MapLibre Native + 天地图 WMTS 瓦片的可复用 Compose 地图组件。
 *
 * - 支持卫星影像（img_w + cia_w）与电子矢量（vec_w + cva_w）一键切换；
 * - 严格按 GeoJSON CircleLayer 渲染点位，支持普通/稀有配色与选中态高亮；
 * - 绑定宿主 Lifecycle，完整管理 MapView 生命周期避免显存泄漏。
 */
@Composable
fun TiandituMapView(
    pins: List<MapPinItem>,
    modifier: Modifier = Modifier,
    selectedPinId: String? = null,
    initialMode: TiandituLayerMode = TiandituLayerMode.SATELLITE,
    singlePointZoom: Double = 13.5,
    interactive: Boolean = true,
    showLayerToggle: Boolean = true,
    showRecenterButton: Boolean = true,
    onExpandClick: (() -> Unit)? = null,
    onPinClick: ((MapPinItem) -> Unit)? = null,
    onMapEmptyClick: (() -> Unit)? = null
) {
    val tk = BuildConfig.TIANDITU_TK
    val scheme = MaterialTheme.colorScheme

    if (tk.isBlank()) {
        Box(
            modifier = modifier
                .background(scheme.surfaceContainerLow),
            contentAlignment = Alignment.Center
        ) {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                modifier = Modifier.padding(PicaSpace.lg)
            ) {
                Icon(
                    imageVector = Icons.Outlined.Map,
                    contentDescription = null,
                    tint = scheme.outline,
                    modifier = Modifier.size(28.dp)
                )
                Text(
                    text = "未配置天地图密钥（TIANDITU_TK）",
                    style = PicaType.Meta,
                    color = scheme.onSurfaceVariant,
                    modifier = Modifier.padding(top = PicaSpace.xs)
                )
            }
        }
        return
    }

    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current

    var layerMode by remember(initialMode) { mutableStateOf(initialMode) }
    var mapLibreMap by remember { mutableStateOf<MapLibreMap?>(null) }
    var hasAppliedInitialCamera by remember { mutableStateOf(false) }

    val latestPins by rememberUpdatedState(pins)
    val latestSelectedId by rememberUpdatedState(selectedPinId)
    val latestOnPinClick by rememberUpdatedState(onPinClick)
    val latestOnMapEmptyClick by rememberUpdatedState(onMapEmptyClick)

    val mapView = remember(context) {
        MapView(context).apply { onCreate(null) }
    }

    // 绑定宿主生命周期
    DisposableEffect(lifecycleOwner, mapView) {
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_START -> mapView.onStart()
                Lifecycle.Event.ON_RESUME -> mapView.onResume()
                Lifecycle.Event.ON_PAUSE -> mapView.onPause()
                Lifecycle.Event.ON_STOP -> mapView.onStop()
                Lifecycle.Event.ON_DESTROY -> mapView.onDestroy()
                else -> Unit
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        // 如果 Composable 在 RESUMED 之后才挂载（如弹窗/切换 tab），手动追齐状态
        val currentState = lifecycleOwner.lifecycle.currentState
        if (currentState.isAtLeast(Lifecycle.State.STARTED)) {
            mapView.onStart()
        }
        if (currentState.isAtLeast(Lifecycle.State.RESUMED)) {
            mapView.onResume()
        }
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(observer)
            mapView.onPause()
            mapView.onStop()
            mapView.onDestroy()
        }
    }

    // 切换底图样式（卫星 / 矢量）后重新挂载点位图层
    LaunchedEffect(mapLibreMap, layerMode) {
        val map = mapLibreMap ?: return@LaunchedEffect
        val styleJson = TiandituStyleBuilder.buildStyleJson(layerMode, tk)
        map.setStyle(Style.Builder().fromJson(styleJson)) { style ->
            installOrUpdatePinsLayer(style, latestPins, latestSelectedId)
        }
    }

    // 点位或选中状态变化时增量刷新 GeoJsonSource
    LaunchedEffect(mapLibreMap, pins, selectedPinId) {
        val map = mapLibreMap ?: return@LaunchedEffect
        map.getStyle { style ->
            installOrUpdatePinsLayer(style, pins, selectedPinId)
        }
        if (!hasAppliedInitialCamera && pins.isNotEmpty()) {
            fitCameraToPins(map, pins, singlePointZoom, animate = false)
            hasAppliedInitialCamera = true
        }
    }

    Box(modifier = modifier) {
        AndroidView(
            factory = { mapView },
            modifier = Modifier.fillMaxSize(),
            update = { view ->
                if (mapLibreMap == null) {
                    view.getMapAsync { map ->
                        map.uiSettings.apply {
                            isCompassEnabled = false
                            isLogoEnabled = false
                            isAttributionEnabled = false
                            isRotateGesturesEnabled = false
                            isTiltGesturesEnabled = false
                            isScrollGesturesEnabled = interactive
                            isZoomGesturesEnabled = interactive
                            isDoubleTapGesturesEnabled = interactive
                            isQuickZoomGesturesEnabled = interactive
                        }
                        map.setMinZoomPreference(1.0)
                        map.setMaxZoomPreference(17.5)

                        if (latestPins.isNotEmpty()) {
                            fitCameraToPins(map, latestPins, singlePointZoom, animate = false)
                            hasAppliedInitialCamera = true
                        } else {
                            map.cameraPosition = CameraPosition.Builder()
                                .target(DEFAULT_CHINA_CENTER)
                                .zoom(DEFAULT_CHINA_ZOOM)
                                .build()
                        }

                        map.addOnMapClickListener { latLng ->
                            val screenPoint = map.projection.toScreenLocation(latLng)
                            val hitFeatures = map.queryRenderedFeatures(screenPoint, PINS_CIRCLE_LAYER_ID)
                            val hitId = hitFeatures.firstOrNull()?.getStringProperty(PROP_ID)
                            if (hitId != null) {
                                val pin = latestPins.firstOrNull { it.id == hitId }
                                if (pin != null) {
                                    latestOnPinClick?.invoke(pin)
                                    return@addOnMapClickListener true
                                }
                            }
                            latestOnMapEmptyClick?.invoke()
                            false
                        }

                        mapLibreMap = map
                    }
                }
            }
        )

        // 右上角浮层控制条：底图切换 + 全屏展开（可选）
        if (showLayerToggle || onExpandClick != null) {
            Row(
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .padding(PicaSpace.sm),
                horizontalArrangement = Arrangement.spacedBy(PicaSpace.xs)
            ) {
                if (showLayerToggle) {
                    MapOverlayPill(
                        onClick = {
                            layerMode = if (layerMode == TiandituLayerMode.SATELLITE) {
                                TiandituLayerMode.VECTOR
                            } else {
                                TiandituLayerMode.SATELLITE
                            }
                        }
                    ) {
                        Icon(
                            imageVector = Icons.Default.Layers,
                            contentDescription = "切换底图",
                            tint = scheme.onSurface,
                            modifier = Modifier.size(14.dp)
                        )
                        Spacer(Modifier.width(4.dp))
                        Text(
                            text = layerMode.label,
                            style = PicaType.Meta,
                            fontWeight = FontWeight.Medium,
                            color = scheme.onSurface
                        )
                    }
                }
                if (onExpandClick != null) {
                    MapOverlayPill(onClick = onExpandClick) {
                        Icon(
                            imageVector = Icons.Default.Fullscreen,
                            contentDescription = "全屏查看地图",
                            tint = scheme.onSurface,
                            modifier = Modifier.size(16.dp)
                        )
                    }
                }
            }
        }

        // 右下角：回到点位视野
        if (showRecenterButton && pins.isNotEmpty()) {
            MapOverlayPill(
                onClick = {
                    mapLibreMap?.let { map ->
                        fitCameraToPins(map, pins, singlePointZoom, animate = true)
                    }
                },
                modifier = Modifier
                    .align(Alignment.BottomEnd)
                    .padding(PicaSpace.sm)
            ) {
                Icon(
                    imageVector = Icons.Default.MyLocation,
                    contentDescription = "居中到点位",
                    tint = scheme.onSurface,
                    modifier = Modifier.size(16.dp)
                )
            }
        }

        // 左下角：天地图署名角标
        Surface(
            shape = PicaShapeCorner2,
            color = Color.Black.copy(alpha = 0.48f),
            modifier = Modifier
                .align(Alignment.BottomStart)
                .padding(PicaSpace.xs + 2.dp)
        ) {
            Text(
                text = "© 天地图",
                style = PicaType.Meta,
                color = Color.White.copy(alpha = 0.9f),
                modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp)
            )
        }
    }
}

@Composable
private fun MapOverlayPill(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    Surface(
        shape = PicaShapeCorner4,
        color = scheme.surface.copy(alpha = 0.92f),
        border = BorderStroke(PicaStroke.Hairline, scheme.outlineVariant),
        modifier = modifier.clickable(onClick = onClick)
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            content()
        }
    }
}

private fun installOrUpdatePinsLayer(
    style: Style,
    pins: List<MapPinItem>,
    selectedPinId: String?
) {
    val featureCollection = FeatureCollection.fromFeatures(
        pins.map { pin ->
            Feature.fromGeometry(Point.fromLngLat(pin.lng, pin.lat)).apply {
                addStringProperty(PROP_ID, pin.id)
                addBooleanProperty(PROP_NOTABLE, pin.isNotable)
                addBooleanProperty(PROP_SELECTED, pin.id == selectedPinId)
                addNumberProperty(PROP_COUNT, pin.count)
            }
        }
    )

    val existingSource = style.getSourceAs<GeoJsonSource>(PINS_SOURCE_ID)
    if (existingSource != null) {
        existingSource.setGeoJson(featureCollection)
    } else {
        style.addSource(GeoJsonSource(PINS_SOURCE_ID, featureCollection))
    }

    if (style.getLayer(PINS_HALO_LAYER_ID) == null) {
        val haloLayer = CircleLayer(PINS_HALO_LAYER_ID, PINS_SOURCE_ID).withProperties(
            PropertyFactory.circleRadius(
                Expression.switchCase(
                    Expression.eq(Expression.get(PROP_SELECTED), Expression.literal(true)),
                    Expression.literal(16f),
                    Expression.literal(0f)
                )
            ),
            PropertyFactory.circleColor(
                Expression.switchCase(
                    Expression.eq(Expression.get(PROP_NOTABLE), Expression.literal(true)),
                    Expression.literal("#D93829"),
                    Expression.literal("#1E5AA8")
                )
            ),
            PropertyFactory.circleOpacity(0.28f)
        )
        style.addLayer(haloLayer)
    }

    if (style.getLayer(PINS_CIRCLE_LAYER_ID) == null) {
        val circleLayer = CircleLayer(PINS_CIRCLE_LAYER_ID, PINS_SOURCE_ID).withProperties(
            PropertyFactory.circleRadius(
                Expression.switchCase(
                    Expression.eq(Expression.get(PROP_SELECTED), Expression.literal(true)),
                    Expression.literal(9.5f),
                    Expression.gt(Expression.get(PROP_COUNT), Expression.literal(1)),
                    Expression.literal(8f),
                    Expression.literal(6.5f)
                )
            ),
            PropertyFactory.circleColor(
                Expression.switchCase(
                    Expression.eq(Expression.get(PROP_NOTABLE), Expression.literal(true)),
                    Expression.literal("#D93829"),
                    Expression.literal("#1E5AA8")
                )
            ),
            PropertyFactory.circleStrokeWidth(2f),
            PropertyFactory.circleStrokeColor("#FFFFFF")
        )
        style.addLayer(circleLayer)
    }
}

private fun fitCameraToPins(
    map: MapLibreMap,
    pins: List<MapPinItem>,
    singlePointZoom: Double,
    animate: Boolean
) {
    if (pins.isEmpty()) return
    val update = if (pins.size == 1) {
        val p = pins.first()
        CameraUpdateFactory.newLatLngZoom(LatLng(p.lat, p.lng), singlePointZoom)
    } else {
        val distinct = pins.map { LatLng(it.lat, it.lng) }.distinct()
        if (distinct.size == 1) {
            CameraUpdateFactory.newLatLngZoom(distinct.first(), singlePointZoom)
        } else {
            val boundsBuilder = LatLngBounds.Builder()
            distinct.forEach { boundsBuilder.include(it) }
            CameraUpdateFactory.newLatLngBounds(boundsBuilder.build(), 96)
        }
    }
    if (animate) {
        map.animateCamera(update, 420)
    } else {
        map.moveCamera(update)
    }
}
