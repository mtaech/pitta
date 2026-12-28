package cn.cyber_nest.pica

import android.app.Application
import cn.cyber_nest.pica.core.di.appModule
import cn.cyber_nest.pica.core.voice.PinyinUtil
import org.koin.android.ext.koin.androidContext
import org.koin.android.ext.koin.androidLogger
import org.koin.core.context.startKoin
import org.maplibre.android.MapLibre

class PicaApplication : Application() {

    override fun onCreate() {
        super.onCreate()

        // 0. 初始化 MapLibre 渲染引擎（天地图底图用，免商业 Key）
        MapLibre.getInstance(this)

        // 1. 初始化 Koin 依赖注入
        startKoin {
            androidLogger()
            androidContext(this@PicaApplication)
            modules(appModule)
        }

        // 2. 后台加载拼音表（语音识别结果按读音匹配鸟种，见 PinyinUtil）
        Thread({ PinyinUtil.init(this) }, "pica-pinyin-init").apply { isDaemon = true }.start()
    }
}
