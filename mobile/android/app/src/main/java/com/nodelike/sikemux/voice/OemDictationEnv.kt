package com.nodelike.sikemux.voice

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import androidx.core.content.edit
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

const val QUICK_DICTATE_ALIAS_CLASS = "com.nodelike.sikemux.QuickDictateAlias"

@Immutable
enum class OemFamily {
    XIAOMI_HYPEROS,
    PIXEL,
    SAMSUNG,
    ONEPLUS,
    NOTHING,
    OTHER,
}

@Immutable
data class HyperOsInfo(
    val isXiaomiFamily: Boolean = false,
    val isHyperOs: Boolean = false,
    val osVersionName: String? = null,
    val incrementalVersion: String? = null,
    val isChinaRom: Boolean = false,
)

@Immutable
data class OemDictationProfile(
    val family: OemFamily = OemFamily.OTHER,
    val manufacturer: String = "",
    val brand: String = "",
    val hyperOs: HyperOsInfo = HyperOsInfo(),
)

@Immutable
data class OemDictationState(
    val profile: OemDictationProfile = OemDictationProfile(),
    val batteryUnrestricted: Boolean = false,
    val lockScreenVerified: Boolean = false,
    val lockedTileSilentlyDropped: Boolean = false,
    val quickDictateAliasEnabled: Boolean = false,
)

/**
 * Play-safe Android OEM & HyperOS environment detection and Settings deep-link plumbing.
 * Sysprop reads run strictly on [Dispatchers.IO] and are cached once (zero main-thread I/O).
 */
object OemDictationEnv {
    private const val PROP_HYPEROS_NAME = "ro.mi.os.version.name"
    private const val PROP_HYPEROS_INCREMENTAL = "ro.mi.os.version.incremental"
    private const val PROP_MIUI_VERSION = "ro.miui.ui.version.name"
    private const val PROP_BUILD_INCREMENTAL = "ro.build.version.incremental"
    private const val HYPEROS_MIUI_MARKER = "V816"
    private const val CHINA_ROM_TOKEN = "CNXM"

    private const val MIUI_SECURITY_PKG = "com.miui.securitycenter"
    private const val MIUI_PERM_EDITOR_ACTION = "miui.intent.action.APP_PERM_EDITOR"
    private const val MIUI_PERM_EDITOR_ACTIVITY = "com.miui.permcenter.permissions.PermissionsEditorActivity"
    private const val MIUI_PERM_EDITOR_LEGACY = "com.miui.permcenter.permissions.AppPermissionsEditorActivity"
    private const val MIUI_AUTOSTART_ACTIVITY = "com.miui.permcenter.autostart.AutoStartManagementActivity"

    private const val MIUI_POWERKEEPER_PKG = "com.miui.powerkeeper"
    private const val MIUI_BATTERY_HIDDEN_ACTIVITY = "com.miui.powerkeeper.ui.HiddenAppsConfigActivity"
    private const val MIUI_BATTERY_HIDE_MODE_ACTIVITY = "com.miui.powerkeeper.ui.PowerHideModeActivity"

    private val cacheLock = Mutex()

    @Volatile
    private var cachedProfile: OemDictationProfile? = null

    suspend fun detect(ioDispatcher: CoroutineDispatcher = Dispatchers.IO): OemDictationProfile {
        cachedProfile?.let { return it }
        return cacheLock.withLock {
            cachedProfile?.let { return it }
            withContext(ioDispatcher) {
                detectProfile(
                    manufacturer = Build.MANUFACTURER.orEmpty(),
                    brand = Build.BRAND.orEmpty(),
                    readProp = ::readSystemProperty,
                )
            }.also { cachedProfile = it }
        }
    }

    internal fun detectProfile(
        manufacturer: String,
        brand: String,
        readProp: (String) -> String?,
    ): OemDictationProfile {
        val mfr = manufacturer.trim()
        val brd = brand.trim()
        val isXiaomiFamily = isXiaomiBrand(mfr) || isXiaomiBrand(brd)
        val hyperOs =
            if (isXiaomiFamily) {
                val osName = readProp(PROP_HYPEROS_NAME)?.trim()?.takeIf(String::isNotEmpty)
                val miuiName = readProp(PROP_MIUI_VERSION)?.trim()?.takeIf(String::isNotEmpty)
                val incremental =
                    readProp(PROP_HYPEROS_INCREMENTAL)?.trim()?.takeIf(String::isNotEmpty)
                        ?: readProp(PROP_BUILD_INCREMENTAL)?.trim()?.takeIf(String::isNotEmpty)
                val isHyperOs = osName != null || miuiName.equals(HYPEROS_MIUI_MARKER, ignoreCase = true)
                val isChinaRom = incremental?.contains(CHINA_ROM_TOKEN, ignoreCase = true) == true
                HyperOsInfo(
                    isXiaomiFamily = true,
                    isHyperOs = isHyperOs,
                    osVersionName = osName ?: miuiName,
                    incrementalVersion = incremental,
                    isChinaRom = isChinaRom,
                )
            } else {
                HyperOsInfo()
            }
        val family = resolveOemFamily(mfr, brd, hyperOs)
        return OemDictationProfile(
            family = family,
            manufacturer = mfr,
            brand = brd,
            hyperOs = hyperOs,
        )
    }

    fun isBatteryUnrestricted(context: Context): Boolean {
        val pm = context.applicationContext.getSystemService(PowerManager::class.java) ?: return false
        return runCatching { pm.isIgnoringBatteryOptimizations(context.packageName) }.getOrDefault(false)
    }

    /** Opens HyperOS / MIUI "Other permissions" (Show on Lock screen + Background pop-up windows). */
    fun openHyperOsOtherPermissions(context: Context): Boolean {
        val pkg = context.packageName
        val primary =
            Intent(MIUI_PERM_EDITOR_ACTION)
                .setClassName(MIUI_SECURITY_PKG, MIUI_PERM_EDITOR_ACTIVITY)
                .putExtra("extra_pkgname", pkg)
        val legacy =
            Intent(MIUI_PERM_EDITOR_ACTION)
                .setClassName(MIUI_SECURITY_PKG, MIUI_PERM_EDITOR_LEGACY)
                .putExtra("extra_pkgname", pkg)
        val actionOnly = Intent(MIUI_PERM_EDITOR_ACTION).putExtra("extra_pkgname", pkg)
        return startFirstAvailable(context, listOf(primary, legacy, actionOnly, appDetailsIntent(pkg)))
    }

    /**
     * Opens HyperOS battery saver exemption ("No restrictions") and falls back to the Play-safe
     * system battery optimization list (never `ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS`).
     */
    fun openHyperOsBatterySettings(context: Context): Boolean {
        val pkg = context.packageName
        val uid = context.applicationInfo.uid
        val hiddenApps =
            Intent()
                .setComponent(ComponentName(MIUI_POWERKEEPER_PKG, MIUI_BATTERY_HIDDEN_ACTIVITY))
                .putExtra("package_name", pkg)
                .putExtra("extra_pkgname", pkg)
                .putExtra("extra_package_uid", uid)
        val powerHide =
            Intent()
                .setComponent(ComponentName(MIUI_POWERKEEPER_PKG, MIUI_BATTERY_HIDE_MODE_ACTIVITY))
                .putExtra("package_name", pkg)
        val systemList = Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)
        return startFirstAvailable(context, listOf(hiddenApps, powerHide, systemList, appDetailsIntent(pkg)))
    }

    /** Opens HyperOS / MIUI Background Autostart settings, falling back to App Info. */
    fun openHyperOsAutostart(context: Context): Boolean {
        val autostart =
            Intent()
                .setComponent(ComponentName(MIUI_SECURITY_PKG, MIUI_AUTOSTART_ACTIVITY))
                .putExtra("extra_pkgname", context.packageName)
        return startFirstAvailable(context, listOf(autostart, appDetailsIntent(context.packageName)))
    }

    fun isQuickDictateAliasEnabled(
        context: Context,
        aliasClassName: String = QUICK_DICTATE_ALIAS_CLASS,
    ): Boolean =
        runCatching {
            val component = ComponentName(context.packageName, aliasClassName)
            val state = context.packageManager.getComponentEnabledSetting(component)
            state == PackageManager.COMPONENT_ENABLED_STATE_ENABLED
        }.getOrDefault(false)

    fun setQuickDictateAliasEnabled(
        context: Context,
        enabled: Boolean,
        aliasClassName: String = QUICK_DICTATE_ALIAS_CLASS,
    ): Boolean =
        runCatching {
            val component = ComponentName(context.packageName, aliasClassName)
            val newState =
                if (enabled) {
                    PackageManager.COMPONENT_ENABLED_STATE_ENABLED
                } else {
                    PackageManager.COMPONENT_ENABLED_STATE_DISABLED
                }
            context.packageManager.setComponentEnabledSetting(
                component,
                newState,
                PackageManager.DONT_KILL_APP,
            )
            true
        }.getOrDefault(false)

    private fun appDetailsIntent(packageName: String): Intent =
        Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS).setData(Uri.fromParts("package", packageName, null))

    private fun startFirstAvailable(
        context: Context,
        candidates: List<Intent>,
    ): Boolean {
        for (candidate in candidates) {
            val intent = Intent(candidate).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            val launched = runCatching { context.startActivity(intent) }.isSuccess
            if (launched) return true
        }
        return false
    }

    private fun isXiaomiBrand(value: String): Boolean {
        val lower = value.lowercase()
        return lower == "xiaomi" || lower == "redmi" || lower == "poco"
    }

    private fun resolveOemFamily(
        manufacturer: String,
        brand: String,
        hyperOs: HyperOsInfo,
    ): OemFamily {
        if (hyperOs.isXiaomiFamily) return OemFamily.XIAOMI_HYPEROS
        val lowerMfr = manufacturer.lowercase()
        val lowerBrand = brand.lowercase()
        return when {
            lowerMfr == "google" || lowerBrand == "google" -> OemFamily.PIXEL
            lowerMfr == "samsung" || lowerBrand == "samsung" -> OemFamily.SAMSUNG
            lowerMfr == "oneplus" || lowerBrand == "oneplus" -> OemFamily.ONEPLUS
            lowerMfr == "nothing" || lowerBrand == "nothing" -> OemFamily.NOTHING
            else -> OemFamily.OTHER
        }
    }

    private fun readSystemProperty(key: String): String? =
        runCatching {
            val process = ProcessBuilder("/system/bin/getprop", key).redirectErrorStream(true).start()
            val value = process.inputStream.bufferedReader().use { it.readText().trim() }
            process.waitFor()
            value.takeIf(String::isNotEmpty)
        }.getOrNull()
}

/**
 * Behavioral lock-screen verification state (zero hidden-API AppOps probing).
 * Detects silent HyperOS lock-screen tile drops by comparing locked tile taps vs actual
 * `DictateActivity` starts over the lock screen.
 */
@Stable
class OemDictationStore internal constructor(
    private val prefs: SharedPreferences,
    private val clockMs: () -> Long = System::currentTimeMillis,
) {
    constructor(context: Context) : this(
        context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE),
    )

    fun recordLockedTileTap(nowMs: Long = clockMs()) {
        prefs.edit { putLong(KEY_LAST_LOCKED_TILE_TAP_MS, nowMs) }
    }

    fun markLockScreenDictateStarted(nowMs: Long = clockMs()) {
        prefs.edit { putLong(KEY_LAST_LOCK_SCREEN_START_MS, nowMs) }
    }

    fun isLockScreenVerified(): Boolean = prefs.getLong(KEY_LAST_LOCK_SCREEN_START_MS, 0L) > 0L

    fun wasLockedTileSilentlyDropped(
        nowMs: Long = clockMs(),
        minDelayMs: Long = DROP_MIN_DELAY_MS,
        windowMs: Long = DROP_WINDOW_MS,
    ): Boolean {
        val lastTap = prefs.getLong(KEY_LAST_LOCKED_TILE_TAP_MS, 0L)
        if (lastTap <= 0L) return false
        val lastStart = prefs.getLong(KEY_LAST_LOCK_SCREEN_START_MS, 0L)
        if (lastStart >= lastTap) return false
        val elapsed = nowMs - lastTap
        return elapsed in minDelayMs..windowMs
    }

    /** Whether HyperOS dropped a tap the person has not been told about yet. */
    suspend fun hasUnseenDrop(): Boolean =
        wasLockedTileSilentlyDropped() &&
            prefs.getLong(KEY_LAST_LOCKED_TILE_TAP_MS, 0L) > prefs.getLong(KEY_LAST_SEEN_DROP_MS, 0L) &&
            OemDictationEnv.detect().family == OemFamily.XIAOMI_HYPEROS

    fun markDropSeen() {
        prefs.edit { putLong(KEY_LAST_SEEN_DROP_MS, prefs.getLong(KEY_LAST_LOCKED_TILE_TAP_MS, 0L)) }
    }

    fun resetLockScreenVerification() {
        prefs.edit {
            remove(KEY_LAST_LOCKED_TILE_TAP_MS)
            remove(KEY_LAST_LOCK_SCREEN_START_MS)
        }
    }

    fun snapshot(
        context: Context,
        profile: OemDictationProfile,
        nowMs: Long = clockMs(),
    ): OemDictationState =
        OemDictationState(
            profile = profile,
            batteryUnrestricted = OemDictationEnv.isBatteryUnrestricted(context),
            lockScreenVerified = isLockScreenVerified(),
            lockedTileSilentlyDropped = wasLockedTileSilentlyDropped(nowMs = nowMs),
            quickDictateAliasEnabled = OemDictationEnv.isQuickDictateAliasEnabled(context),
        )

    private companion object {
        const val PREFS_NAME = "sikemux-oem-dictation"
        const val KEY_LAST_LOCKED_TILE_TAP_MS = "last_locked_tile_tap_ms"
        const val KEY_LAST_LOCK_SCREEN_START_MS = "last_lock_screen_start_ms"
        const val KEY_LAST_SEEN_DROP_MS = "last_seen_drop_ms"
        const val DROP_MIN_DELAY_MS = 1_500L
        const val DROP_WINDOW_MS = 5 * 60_000L
    }
}
