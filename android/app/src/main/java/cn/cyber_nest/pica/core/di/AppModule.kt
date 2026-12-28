package cn.cyber_nest.pica.core.di

import cn.cyber_nest.pica.core.birdreport.BirdReportClient
import cn.cyber_nest.pica.core.birdreport.BirdReportPreferences
import cn.cyber_nest.pica.core.birdreport.BirdReportRepository
import cn.cyber_nest.pica.core.database.PicaDatabase
import cn.cyber_nest.pica.core.export.ExportService
import cn.cyber_nest.pica.core.export.PicaBackupService
import cn.cyber_nest.pica.core.location.LocationService
import cn.cyber_nest.pica.core.player.BirdSongPlayer
import cn.cyber_nest.pica.core.repository.PicaRepository
import cn.cyber_nest.pica.feature.lifelist.LifeListViewModel
import cn.cyber_nest.pica.feature.observations.ObservationsViewModel
import cn.cyber_nest.pica.feature.observations.data.ObservationsRepository
import cn.cyber_nest.pica.core.plume.PlumeApiClient
import cn.cyber_nest.pica.core.plume.PlumeNameVoice
import cn.cyber_nest.pica.feature.record.RecordViewModel
import cn.cyber_nest.pica.feature.species.SpeciesProfileViewModel
import cn.cyber_nest.pica.feature.species.SpeciesViewModel
import cn.cyber_nest.pica.feature.species.data.PlumeSpeciesRepository
import cn.cyber_nest.pica.feature.species.data.PlumeSpeciesRepositoryImpl
import cn.cyber_nest.pica.ui.theme.ThemePreferences
import org.koin.android.ext.koin.androidContext
import org.koin.core.module.dsl.viewModel
import org.koin.dsl.module

val appModule = module {
    // Database & Persistence
    single { PicaDatabase.getInstance(androidContext()) }
    single { ThemePreferences(androidContext()) }

    // Repository
    single { PicaRepository(get(), androidContext()) }

    // Hardware & Location & Export Services
    single { LocationService(androidContext()) }
    // 听鸟鸣：全 App 一个播放器（列表是内存态，退出即清空）
    single {
        val db = get<PicaDatabase>()
        BirdSongPlayer(
            context = androidContext(),
            nameVoice = PlumeNameVoice(androidContext(), db.plumeSpeciesDao(), get()),
        )
    }
    single { ExportService() }
    single { PicaBackupService(get()) }

    // PlumeWire 后端网络与观测流仓储
    single { PlumeApiClient() }
    single { ObservationsRepository(get()) }

    // 中国观鸟记录中心 (本地安全存储，零数据上传)
    single { BirdReportClient() }
    single { BirdReportPreferences(androidContext()) }
    single {
        val db = get<PicaDatabase>()
        BirdReportRepository(
            client = get(),
            preferences = get(),
            birdReportSpeciesDao = db.birdReportSpeciesDao(),
            birdReportRecordDao = db.birdReportRecordDao(),
            birdSpeciesDao = db.birdSpeciesDao(),
            observationRecordDao = db.observationRecordDao(),
            plumeSpeciesDao = db.plumeSpeciesDao(),
            plumeApiClient = get()
        )
    }

    // plume_wire 图鉴缓存：全量目录同步 + 本地种映射 + 单种详情（离线可用）
    single<PlumeSpeciesRepository> {
        val db = get<PicaDatabase>()
        PlumeSpeciesRepositoryImpl(
            localSpeciesDao = db.birdSpeciesDao(),
            plumeSpeciesDao = db.plumeSpeciesDao(),
            apiClient = get()
        )
    }

    // ViewModels
    viewModel { RecordViewModel(get(), get()) }
    viewModel { SpeciesViewModel(get(), get(), get()) }
    // 记录页等「非图鉴入口」的单种档案：与图鉴页状态解耦（见 SpeciesProfileViewModel 注释）
    viewModel { SpeciesProfileViewModel(get()) }
    viewModel { LifeListViewModel(get(), get(), get()) }
    viewModel { ObservationsViewModel(get(), get()) }
}
