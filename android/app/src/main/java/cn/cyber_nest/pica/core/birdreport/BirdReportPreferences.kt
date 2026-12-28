package cn.cyber_nest.pica.core.birdreport

import android.content.Context
import android.content.SharedPreferences
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

data class BirdReportAuthState(
    val isLoggedIn: Boolean = false,
    val token: String? = null,
    val account: String? = null,
    val userId: Long? = null,
    val username: String? = null,
    val lastSyncTime: Long = 0L,
    val totalSpeciesCount: Int = 0, // 官方 CH4 个人总鸟种数 (如 270)
    val totalReportCount: Int = 0,  // 官方观鸟报告数 (如 188)
    val totalRecordCount: Int = 0,  // 官方 CH4 记录条数 (如 1546)
    val savedAccount: String? = null,
    val rememberAccount: Boolean = true
)

/**
 * 中国观鸟记录中心本地偏好与会话管理
 *
 * 保证数据绝不外泄：Token 仅在本地持久化，用于与 api.birdreport.cn 通信；
 * 密码绝不保存到磁盘。
 */
class BirdReportPreferences(context: Context) {
    companion object {
        private const val PREF_NAME = "pica_bird_report_auth"
        private const val KEY_TOKEN = "token"
        private const val KEY_ACCOUNT = "account"
        private const val KEY_USER_ID = "user_id"
        private const val KEY_USERNAME = "username"
        private const val KEY_LAST_SYNC_TIME = "last_sync_time"
        private const val KEY_TOTAL_SPECIES_COUNT = "total_species_count"
        private const val KEY_TOTAL_REPORT_COUNT = "total_report_count"
        private const val KEY_TOTAL_RECORD_COUNT = "total_record_count"
        private const val KEY_SAVED_ACCOUNT = "saved_account"
        private const val KEY_REMEMBER_ACCOUNT = "remember_account"
    }

    private val prefs: SharedPreferences = context.getSharedPreferences(PREF_NAME, Context.MODE_PRIVATE)

    private val _authState = MutableStateFlow(readAuthState())
    val authState: StateFlow<BirdReportAuthState> = _authState.asStateFlow()

    private fun readAuthState(): BirdReportAuthState {
        val token = prefs.getString(KEY_TOKEN, null)
        val account = prefs.getString(KEY_ACCOUNT, null)
        val userId = if (prefs.contains(KEY_USER_ID)) prefs.getLong(KEY_USER_ID, 0L) else null
        val username = prefs.getString(KEY_USERNAME, null)
        val lastSyncTime = prefs.getLong(KEY_LAST_SYNC_TIME, 0L)
        val totalSpeciesCount = prefs.getInt(KEY_TOTAL_SPECIES_COUNT, 0)
        val totalReportCount = prefs.getInt(KEY_TOTAL_REPORT_COUNT, 0)
        val totalRecordCount = prefs.getInt(KEY_TOTAL_RECORD_COUNT, 0)
        val savedAccount = prefs.getString(KEY_SAVED_ACCOUNT, null)
        val rememberAccount = prefs.getBoolean(KEY_REMEMBER_ACCOUNT, true)

        val isLoggedIn = !token.isNullOrBlank() && !account.isNullOrBlank()
        return BirdReportAuthState(
            isLoggedIn = isLoggedIn,
            token = token,
            account = account,
            userId = userId,
            username = username,
            lastSyncTime = lastSyncTime,
            totalSpeciesCount = totalSpeciesCount,
            totalReportCount = totalReportCount,
            totalRecordCount = totalRecordCount,
            savedAccount = savedAccount,
            rememberAccount = rememberAccount
        )
    }

    fun saveSession(user: BirdReportUser, rememberAccount: Boolean) {
        prefs.edit().apply {
            putString(KEY_TOKEN, user.token)
            putString(KEY_ACCOUNT, user.account)
            putLong(KEY_USER_ID, user.id)
            putString(KEY_USERNAME, user.username ?: user.account)
            putBoolean(KEY_REMEMBER_ACCOUNT, rememberAccount)
            if (rememberAccount) {
                putString(KEY_SAVED_ACCOUNT, user.account)
            } else {
                remove(KEY_SAVED_ACCOUNT)
            }
            apply()
        }
        _authState.value = readAuthState()
    }

    fun updateSyncStats(
        syncTime: Long,
        speciesCount: Int,
        reportCount: Int,
        recordCount: Int
    ) {
        prefs.edit().apply {
            putLong(KEY_LAST_SYNC_TIME, syncTime)
            putInt(KEY_TOTAL_SPECIES_COUNT, speciesCount)
            putInt(KEY_TOTAL_REPORT_COUNT, reportCount)
            putInt(KEY_TOTAL_RECORD_COUNT, recordCount)
            apply()
        }
        _authState.value = readAuthState()
    }

    fun clearSession() {
        val savedAcc = if (prefs.getBoolean(KEY_REMEMBER_ACCOUNT, true)) {
            prefs.getString(KEY_SAVED_ACCOUNT, null)
        } else null

        prefs.edit().apply {
            remove(KEY_TOKEN)
            remove(KEY_ACCOUNT)
            remove(KEY_USER_ID)
            remove(KEY_USERNAME)
            remove(KEY_LAST_SYNC_TIME)
            remove(KEY_TOTAL_SPECIES_COUNT)
            remove(KEY_TOTAL_REPORT_COUNT)
            remove(KEY_TOTAL_RECORD_COUNT)
            if (savedAcc != null) {
                putString(KEY_SAVED_ACCOUNT, savedAcc)
            } else {
                remove(KEY_SAVED_ACCOUNT)
            }
            apply()
        }
        _authState.value = readAuthState()
    }

    fun getToken(): String? = prefs.getString(KEY_TOKEN, null)

    fun getUserId(): Long? = if (prefs.contains(KEY_USER_ID)) prefs.getLong(KEY_USER_ID, 0L) else null
}
