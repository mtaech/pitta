package cn.cyber_nest.pica.feature.record

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import cn.cyber_nest.pica.core.database.dao.ObservationWithSpecies
import cn.cyber_nest.pica.core.database.dao.TripWithCount
import cn.cyber_nest.pica.core.database.entity.BirdingTripEntity
import cn.cyber_nest.pica.core.location.LocationService
import cn.cyber_nest.pica.core.location.PicaLocation
import cn.cyber_nest.pica.core.repository.PicaRepository
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch

class RecordViewModel(
    private val repository: PicaRepository,
    private val locationService: LocationService
) : ViewModel() {

    val activeTrip: StateFlow<BirdingTripEntity?> = repository.getActiveTrip()
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), null)

    val recentObservations: StateFlow<List<ObservationWithSpecies>> = repository.getAllObservations()
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    val allTrips: StateFlow<List<TripWithCount>> = repository.getAllTrips()
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    val currentLocation: StateFlow<PicaLocation?> = locationService.currentLocation
    val isLocating: StateFlow<Boolean> = locationService.isLocating

    init {
        viewModelScope.launch {
            repository.ensureSeedDataLoaded()
        }
        refreshLocation()
    }

    fun refreshLocation() {
        viewModelScope.launch {
            locationService.getCurrentLocation()
        }
    }

    fun hasLocationPermission(): Boolean = locationService.hasLocationPermission()

    fun startTrip(title: String, locationName: String, protocol: String) {
        viewModelScope.launch {
            val loc = locationService.currentFreshLocation()
            val finalLocName = if (locationName.isNotBlank()) locationName else (loc?.locationName ?: "定点观测")
            // 用户自己起的地方名（不是自动解析出来的那个）记在点位附近，下次自动带出
            loc?.let { locationService.rememberPlaceName(it.latitude, it.longitude, finalLocName) }
            repository.startTrip(
                title = title,
                locationName = finalLocName,
                protocol = protocol,
                latitude = loc?.latitude,
                longitude = loc?.longitude
            )
        }
    }

    fun finishTrip(tripId: Long, notes: String? = null) {
        viewModelScope.launch {
            repository.finishTrip(tripId, notes)
        }
    }

    fun addQuickObservation(
        speciesId: Int,
        count: Int,
        locationName: String?,
        photoUris: List<String> = emptyList(),
        notes: String? = null,
        voiceMemoPath: String? = null
    ) {
        viewModelScope.launch {
            val loc = locationService.currentFreshLocation()
            val finalLocName = if (!locationName.isNullOrBlank()) locationName else loc?.locationName
            loc?.let { locationService.rememberPlaceName(it.latitude, it.longitude, finalLocName) }
            repository.addObservation(
                speciesId = speciesId,
                count = count,
                latitude = loc?.latitude ?: 0.0,
                longitude = loc?.longitude ?: 0.0,
                altitude = loc?.altitude,
                locationName = finalLocName,
                photoUris = photoUris,
                notes = notes,
                voiceMemoPath = voiceMemoPath
            )
        }
    }

    fun updateObservation(
        recordId: Long,
        count: Int,
        locationName: String?,
        notes: String?,
        photoUris: List<String>
    ) {
        viewModelScope.launch {
            // 详情页里改过的地名同样值得记在这个点位附近
            repository.getObservationRecord(recordId)?.let { record ->
                locationService.rememberPlaceName(record.latitude, record.longitude, locationName)
            }
            repository.updateObservation(recordId, count, locationName, notes, photoUris)
        }
    }

    /** 某个观鸟行程下的全部目击/速记条目 */
    fun observationsOfTrip(tripId: Long): Flow<List<ObservationWithSpecies>> =
        repository.getObservationsByTrip(tripId)

    fun deleteObservation(id: Long) {
        viewModelScope.launch {
            repository.deleteObservation(id)
        }
    }

    fun deleteTrip(tripId: Long) {
        viewModelScope.launch {
            repository.deleteTrip(tripId)
        }
    }
}
