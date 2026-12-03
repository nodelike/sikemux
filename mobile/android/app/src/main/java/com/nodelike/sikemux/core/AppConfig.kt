package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.BuildConfig

@Immutable
object AppConfig {
    val isDev: Boolean = BuildConfig.IS_DEV
    val urlScheme: String = BuildConfig.URL_SCHEME
    val apiUrl: String = BuildConfig.API_URL
    val clerkPublishableKey: String = BuildConfig.CLERK_PUBLISHABLE_KEY
    val restorableDays: Int = BuildConfig.RESTORABLE_DAYS
    val backupDays: Int = BuildConfig.BACKUP_DAYS
    val versionName: String = BuildConfig.VERSION_NAME
    val versionCode: Int = BuildConfig.VERSION_CODE
    val channel: String = BuildConfig.CHANNEL
    val isPlayDistribution: Boolean = BuildConfig.IS_PLAY_DISTRIBUTION
    const val UPDATE_LINK: String = "https://sikemux.com/?utm_source=android-app&utm_medium=app"
}

object Versions {
    private val SEMVER_REGEX = Regex("""^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?$""")
    private val VERSION_CODE_REGEX = Regex("""^(\d+)\.(\d+)\.(\d+)(?:-nightly\.(\d+))?$""")
    private val NUMERIC_REGEX = Regex("""^\d+$""")

    fun computeVersionCode(version: String): Int? {
        val match = VERSION_CODE_REGEX.matchEntire(version.trim()) ?: return null
        val major = match.groupValues[1].toIntOrNull() ?: return null
        val minor = match.groupValues[2].toIntOrNull() ?: return null
        val patch = match.groupValues[3].toIntOrNull() ?: return null
        val nightly = match.groupValues[4].takeIf { it.isNotEmpty() }?.toIntOrNull()
        if (minor > 99 || patch > 99) return null
        if (nightly != null && nightly > 998) return null
        return major * 10_000_000 + minor * 100_000 + patch * 1_000 + (nightly ?: 999)
    }

    fun fromVersionCode(code: Int): String? {
        if (code < 1_000) return null
        val major = code / 10_000_000
        val minor = (code / 100_000) % 100
        val patch = (code / 1_000) % 100
        val nightly = code % 1_000
        val base = "$major.$minor.$patch"
        return if (nightly == 999) base else "$base-nightly.$nightly"
    }

    fun base(version: String): String = version.substringBefore('-')

    fun compare(
        a: String,
        b: String,
    ): Int? {
        val left = parse(a) ?: return null
        val right = parse(b) ?: return null
        for (i in 0 until 3) {
            if (left.core[i] != right.core[i]) return left.core[i] - right.core[i]
        }
        return comparePrerelease(left.pre, right.pre)
    }

    fun tooOld(
        installed: String,
        minimum: ChannelVersions,
    ): String? {
        val oldest = if ('-' in installed) minimum.nightly else minimum.stable
        if (oldest == "0.0.0") return null
        val order = compare(installed, oldest) ?: return null
        return if (order < 0) oldest else null
    }

    private fun comparePrerelease(
        left: List<String>,
        right: List<String>,
    ): Int {
        if (left.isEmpty() || right.isEmpty()) return right.size - left.size
        val shared = minOf(left.size, right.size)
        for (i in 0 until shared) {
            val order = compareIdentifier(left[i], right[i])
            if (order != 0) return order
        }
        return left.size - right.size
    }

    private fun compareIdentifier(
        a: String,
        b: String,
    ): Int {
        val aNum = NUMERIC_REGEX.matches(a)
        val bNum = NUMERIC_REGEX.matches(b)
        return when {
            aNum && bNum -> (a.toLongOrNull() ?: 0L).compareTo(b.toLongOrNull() ?: 0L)
            aNum -> -1
            bNum -> 1
            else -> a.compareTo(b)
        }
    }

    private data class ParsedVersion(
        val core: IntArray,
        val pre: List<String>,
    )

    private fun parse(version: String): ParsedVersion? {
        val match = SEMVER_REGEX.matchEntire(version) ?: return null
        val major = match.groupValues[1].toIntOrNull() ?: return null
        val minor = match.groupValues[2].toIntOrNull() ?: return null
        val patch = match.groupValues[3].toIntOrNull() ?: return null
        val pre = match.groupValues[4].takeIf { it.isNotEmpty() }?.split('.') ?: emptyList()
        return ParsedVersion(intArrayOf(major, minor, patch), pre)
    }
}
