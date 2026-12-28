package cn.cyber_nest.pica.core.location

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.location.Location
import android.location.LocationListener
import android.location.LocationManager
import android.os.Build
import android.os.Looper
import android.os.SystemClock
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import android.util.Log
import androidx.core.content.ContextCompat
import cn.cyber_nest.pica.core.region.DistrictBounds
import cn.cyber_nest.pica.core.region.RegionLibrary
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.coroutines.resume

data class PicaLocation(
    val latitude: Double,
    val longitude: Double,
    val altitude: Double? = null,
    val accuracy: Float = 0f,
    val locationName: String? = null,
    val fixElapsedRealtimeMillis: Long? = null,
)

/**
 * 定位 + 地名解析。
 *
 * 设计：**定位与命名分开**，两者互不拖累。
 *
 * - 定位只用系统 [LocationManager]（Android 12+ 的 FUSED_PROVIDER 就是厂商融合定位，
 *   国内 vivo / 小米 / 华为底层即高德/百度），单次请求 + 最近缓存兜底。
 * - 地名解析完全离线：坐标 → [DistrictBounds] 区县 adcode → [RegionLibrary] 省市区名，
 *   不接地图 SDK、不调逆地理接口。街道/具体点位名交给用户命名并由 [PlaceNameMemory] 记住
 *   （见 core/location/PlaceNameMemory.kt 的说明）。
 *
 * 为什么不复用 Google Play 服务定位（已移除该依赖）：2026-09-28 在 vivo V2573A 上实测，
 * 系统 provider 给的是本机位置，而 FusedLocationProviderClient.getCurrentLocation() 返回了
 * 缓存的历史位置 —— 南非 Polokwane（−23.7308/29.3119），且时间戳看起来"刚刚"（age 仅 7 秒），
 * 无法用时延判断，App 于是显示「波洛夸内地方市镇」。国内无 GMS 的机型上它本来也只是空转。
 */
class LocationService(private val context: Context) {

    companion object {
        private const val TAG = "LocationService"
        private const val TWO_MINUTES_MS = 2 * 60 * 1000L
        private const val NATIVE_FIX_TIMEOUT_MS = 5000L

    }

    private val locationScope = CoroutineScope(Dispatchers.IO + SupervisorJob())
    private val fixMutex = Mutex()
    private var expiryJob: Job? = null

    private val locationManager: LocationManager by lazy {
        context.getSystemService(Context.LOCATION_SERVICE) as LocationManager
    }

    private val placeNames = PlaceNameMemory(context)

    private val _currentLocation = MutableStateFlow<PicaLocation?>(null)
    val currentLocation: StateFlow<PicaLocation?> = _currentLocation.asStateFlow()

    private val _isLocating = MutableStateFlow(false)
    val isLocating: StateFlow<Boolean> = _isLocating.asStateFlow()

    init {
        // 行政区划边界 + 区县鸟种库都在 assets 里（合计约 3MB），后台预热，
        // 这样首次定位就不用等解析；解析完补一次地名（冷启动时定位可能比解析更快）
        locationScope.launch {
            ensureRegionData()
            val current = _currentLocation.value ?: return@launch
            if (!current.locationName.isNullOrBlank()) return@launch
            val name = resolvePlaceName(current.latitude, current.longitude) ?: return@launch
            _currentLocation.compareAndSet(current, current.copy(locationName = name))
        }
    }

    fun hasLocationPermission(): Boolean {
        val fine = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.ACCESS_FINE_LOCATION
        ) == PackageManager.PERMISSION_GRANTED
        val coarse = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.ACCESS_COARSE_LOCATION
        ) == PackageManager.PERMISSION_GRANTED
        return fine || coarse
    }

    /**
     * 读取系统最近缓存定位（0ms 响应：厂商融合 / GPS / 网络 / 被动）。
     */
    @SuppressLint("MissingPermission")
    fun getBestLastKnownLocation(): PicaLocation? {
        if (!hasLocationPermission()) return null

        val candidateProviders = mutableListOf<String>()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            candidateProviders.add(LocationManager.FUSED_PROVIDER)
        }
        candidateProviders.add(LocationManager.GPS_PROVIDER)
        candidateProviders.add(LocationManager.NETWORK_PROVIDER)
        candidateProviders.add(LocationManager.PASSIVE_PROVIDER)

        var bestLocation: Location? = null
        for (provider in candidateProviders) {
            try {
                if (locationManager.isProviderEnabled(provider)) {
                    val loc = locationManager.getLastKnownLocation(provider) ?: continue
                    if (!LocationFixPolicy.isFresh(loc.elapsedRealtimeNanos / 1_000_000L, SystemClock.elapsedRealtime())) continue
                    if (isBetterLocation(loc, bestLocation)) {
                        bestLocation = loc
                    }
                }
            } catch (e: Exception) {
                Log.w(TAG, "Failed to get last known location from $provider", e)
            }
        }

        return bestLocation?.toPicaLocation()
    }

    /**
     * 获取当前位置：
     * 1. 先命中系统缓存，立刻给出坐标
     * 2. 同时向本机 provider（厂商融合 / 网络 / GPS）请求一次实时定位（最多 5s）
     * 3. 用离线行政区划把坐标翻译成「市 · 区县」，或命中用户之前给这个点位起的名字
     */
    suspend fun getCurrentLocation(): PicaLocation? = fixMutex.withLock {
        coroutineScope {
            if (!hasLocationPermission()) {
                Log.d(TAG, "Location permission not granted")
                publishLocation(null)
                return@coroutineScope null
            }

            _isLocating.value = true
            try {
                // 行政区划资产与卫星定位并行准备：首次约 200~400ms，之后是空转
                val regionReady = async(Dispatchers.IO) { ensureRegionData() }

                val cached = getBestLastKnownLocation()
                publishLocation(cached)

                val fresh = withContext(Dispatchers.Main) { requestNativeSingleLocation() }
                val best = LocationFixPolicy.choose(fresh?.toPicaLocation(), cached, SystemClock.elapsedRealtime())

                regionReady.await()
                // 资产就绪后补一次地名：缓存分支可能还没解析出行政区划
                val named = best?.let { fix ->
                    if (!fix.locationName.isNullOrBlank()) {
                        fix
                    } else {
                        fix.copy(locationName = resolvePlaceName(fix.latitude, fix.longitude))
                    }
                }
                publishLocation(named)
                named
            } finally {
                _isLocating.value = false
            }
        }
    }

    /**
     * 坐标 → 地名，纯离线、不发网络请求：
     * 1. 用户之前给这个点位起的名字（[PlaceNameMemory]，250m 内）
     * 2. 本地行政区划边界 → 「武汉市 · 洪山区」
     * 3. 都没有（境外 / 资产未就绪）返回 null，UI 自己决定退化成坐标文案
     */
    fun resolvePlaceName(latitude: Double, longitude: Double): String? {
        placeNames.find(latitude, longitude)?.let { return it }
        val code = DistrictBounds.locate(latitude, longitude) ?: return null
        return displayName(RegionLibrary.namesOf(code))
    }

    /**
     * 把用户手填的地名记在该点位附近，下次自动带出。
     *
     * 只有「与自动解析结果不同」的名字才值得记（用户确实改过），
     * 纯坐标文案也跳过 —— 那是「填入坐标」按钮的产物，不是地名。
     */
    fun rememberPlaceName(latitude: Double, longitude: Double, name: String?) {
        val trimmed = name?.trim().orEmpty()
        if (trimmed.isEmpty() || trimmed.contains('°')) return
        if (latitude == 0.0 && longitude == 0.0) return // 没打上点的记录别往几内亚湾记
        if (trimmed == resolvePlaceName(latitude, longitude)) return
        placeNames.remember(latitude, longitude, trimmed)
    }

    private fun ensureRegionData() {
        RegionLibrary.ensureLoaded(context)
        DistrictBounds.ensureLoaded(context)
    }

    /** 三级里取最有信息量的两级：有市就省掉省（"武汉市 洪山区"），港澳/直辖市也不会重复 */
    private fun displayName(names: List<String>): String? = when {
        names.isEmpty() -> null
        names.size == 1 -> names[0]
        else -> names.takeLast(2).joinToString(" ")
    }

    /**
     * 缓存与新定位之间取一个：新定位明显更差（例如只有基站级精度）且缓存还算新鲜时先用缓存，
     * 否则一律用新定位。
     */
    fun currentFreshLocation(): PicaLocation? = _currentLocation.value?.takeIf {
        LocationFixPolicy.isFresh(it.fixElapsedRealtimeMillis, SystemClock.elapsedRealtime())
    }

    private fun publishLocation(fix: PicaLocation?) {
        expiryJob?.cancel()
        val valid = fix?.takeIf { LocationFixPolicy.isFresh(it.fixElapsedRealtimeMillis, SystemClock.elapsedRealtime()) }
        _currentLocation.value = valid
        if (valid != null) {
            expiryJob = locationScope.launch {
                val remaining = LocationFixPolicy.MAX_AGE_MS -
                    (SystemClock.elapsedRealtime() - requireNotNull(valid.fixElapsedRealtimeMillis))
                delay(remaining.coerceAtLeast(0L) + 1L)
                val current = _currentLocation.value
                if (current?.fixElapsedRealtimeMillis == valid.fixElapsedRealtimeMillis) {
                    _currentLocation.compareAndSet(current, null)
                }
            }
        }
    }

    /**
     * 借助系统原生 LocationManager（集成厂商高德/基站/GPS/北斗）进行主动实时定位
     */
    @SuppressLint("MissingPermission")
    private suspend fun requestNativeSingleLocation(): Location? = withTimeoutOrNull(NATIVE_FIX_TIMEOUT_MS) {
        suspendCancellableCoroutine { cont ->
            val listener = object : LocationListener {
                override fun onLocationChanged(location: Location) {
                    Log.d(TAG, "Native location received: ${location.latitude}, ${location.longitude} via ${location.provider}")
                    try {
                        locationManager.removeUpdates(this)
                    } catch (_: Exception) {
                    }
                    if (cont.isActive) {
                        cont.resume(location)
                    }
                }
            }

            cont.invokeOnCancellation {
                try {
                    locationManager.removeUpdates(listener)
                } catch (_: Exception) {
                }
            }

            val enabledProviders = mutableListOf<String>()
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S &&
                isProviderSafelyEnabled(LocationManager.FUSED_PROVIDER)
            ) {
                enabledProviders.add(LocationManager.FUSED_PROVIDER)
            }
            if (isProviderSafelyEnabled(LocationManager.NETWORK_PROVIDER)) {
                enabledProviders.add(LocationManager.NETWORK_PROVIDER)
            }
            if (isProviderSafelyEnabled(LocationManager.GPS_PROVIDER)) {
                enabledProviders.add(LocationManager.GPS_PROVIDER)
            }

            var registered = false
            for (provider in enabledProviders) {
                try {
                    locationManager.requestLocationUpdates(
                        provider,
                        1000L,
                        0f,
                        listener,
                        Looper.getMainLooper()
                    )
                    registered = true
                } catch (e: Exception) {
                    Log.w(TAG, "Could not register listener for $provider", e)
                }
            }

            if (!registered && cont.isActive) {
                cont.resume(null)
            }
        }
    }

    private fun isProviderSafelyEnabled(provider: String): Boolean {
        return try {
            locationManager.isProviderEnabled(provider)
        } catch (_: Exception) {
            false
        }
    }

    private fun isBetterLocation(location: Location, currentBestLocation: Location?): Boolean {
        if (currentBestLocation == null) return true

        val timeDelta: Long = location.time - currentBestLocation.time
        val isSignificantlyNewer: Boolean = timeDelta > TWO_MINUTES_MS
        val isSignificantlyOlder: Boolean = timeDelta < -TWO_MINUTES_MS
        val isNewer: Boolean = timeDelta > 0

        if (isSignificantlyNewer) return true
        if (isSignificantlyOlder) return false

        val accuracyDelta: Float = location.accuracy - currentBestLocation.accuracy
        val isLessAccurate: Boolean = accuracyDelta > 0
        val isMoreAccurate: Boolean = accuracyDelta < 0
        val isSignificantlyLessAccurate: Boolean = accuracyDelta > 200

        val isFromSameProvider: Boolean = location.provider == currentBestLocation.provider

        if (isMoreAccurate) return true
        if (isNewer && !isLessAccurate) return true
        if (isNewer && !isSignificantlyLessAccurate && isFromSameProvider) return true

        return false
    }

    private fun Location.toPicaLocation(): PicaLocation = PicaLocation(
        latitude = latitude,
        longitude = longitude,
        altitude = if (hasAltitude()) altitude else null,
        accuracy = accuracy,
        locationName = resolvePlaceName(latitude, longitude),
        fixElapsedRealtimeMillis = elapsedRealtimeNanos / 1_000_000L,
    )
}
