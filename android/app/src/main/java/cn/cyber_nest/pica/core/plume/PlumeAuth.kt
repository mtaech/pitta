package cn.cyber_nest.pica.core.plume

import cn.cyber_nest.pica.BuildConfig
import okhttp3.Request

/**
 * API token 的统一出口。
 *
 * 服务端设了 `PLUME_API_TOKEN` 之后，`/api` 下的所有请求都要带（仅 `/api/health` 豁免）——
 * 不只是 JSON 接口，还有同源代理的音频 `/api/sounds/{xc_id}/audio`：播放器流式播与后台
 * 缓存下载走的是各自的 HTTP 栈（ExoPlayer 的数据源 / 裸 OkHttp），不在这里挂上 token 就 401。
 *
 * 与服务端校验一致：`X-Api-Token` 与 `Authorization: Bearer` 二选一即可，这里两个都带，
 * 免得各处挑一种写法。没配 token 时什么都不加；OSS 直链这类不经过 `/api` 的请求多出的
 * 两个头会被对方忽略，无害。
 */
object PlumeAuth {

    private fun token(): String = BuildConfig.PLUME_API_TOKEN.trim()

    /** 配了 token 才为 true；不需要鉴权的请求方可以据此整体跳过 */
    val isConfigured: Boolean get() = token().isNotEmpty()

    /** 给 OkHttp 请求挂 token；没配就原样返回 */
    fun attach(builder: Request.Builder): Request.Builder {
        val t = token()
        if (t.isNotEmpty()) {
            builder.header("X-Api-Token", t)
            builder.header("Authorization", "Bearer $t")
        }
        return builder
    }

    /** 给 ExoPlayer 的 DefaultHttpDataSource 用：没配 token 时是空 map */
    fun httpHeaders(): Map<String, String> {
        val t = token()
        if (t.isEmpty()) return emptyMap()
        return mapOf("X-Api-Token" to t, "Authorization" to "Bearer $t")
    }
}
