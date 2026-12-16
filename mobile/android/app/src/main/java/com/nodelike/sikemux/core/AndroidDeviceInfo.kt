package com.nodelike.sikemux.core

import android.content.Context
import android.os.Build
import android.provider.Settings
import java.security.MessageDigest

internal fun chooseAndroidDeviceName(
    candidates: List<String?>,
    manufacturer: String?,
    model: String?,
): String {
    val rawModel = model?.trim().orEmpty()
    val rawModelIsCode = rawModel.isNotEmpty() && !rawModel.contains(' ')
    val friendly =
        candidates
            .asSequence()
            .mapNotNull { it?.trim()?.takeIf(String::isNotEmpty) }
            .firstOrNull { candidate -> !(rawModelIsCode && candidate.equals(rawModel, ignoreCase = true)) }
    if (friendly != null) return friendly
    return formatBuildDeviceName(manufacturer, model)
}

private fun formatBuildDeviceName(
    manufacturer: String?,
    model: String?,
): String {
    val cleanManufacturer = manufacturer?.trim().orEmpty()
    val cleanModel = model?.trim().orEmpty()
    return when {
        cleanModel.isBlank() -> "Android"
        cleanManufacturer.isBlank() || cleanModel.startsWith(cleanManufacturer, ignoreCase = true) -> cleanModel
        else -> "${cleanManufacturer.replaceFirstChar { it.uppercaseChar() }} $cleanModel"
    }
}

fun resolveAndroidDeviceName(context: Context): String {
    val resolver = context.contentResolver
    val candidates =
        listOf(
            runCatching { Settings.Global.getString(resolver, Settings.Global.DEVICE_NAME) }.getOrNull(),
            runCatching { Settings.System.getString(resolver, "device_name") }.getOrNull(),
            runCatching { Settings.Secure.getString(resolver, "bluetooth_name") }.getOrNull(),
        )
    return chooseAndroidDeviceName(candidates, Build.MANUFACTURER, Build.MODEL)
}

internal fun hashInstallationId(
    packageName: String,
    androidId: String?,
): String? {
    val cleanPackage = packageName.trim()
    val cleanId = androidId?.trim().orEmpty()
    if (cleanPackage.isEmpty() || cleanId.isEmpty()) return null
    val bytes = "sikemux-installation-v1|$cleanPackage|$cleanId".toByteArray(Charsets.UTF_8)
    return MessageDigest.getInstance("SHA-256").digest(bytes).toLowerHex()
}

fun resolveAndroidInstallationId(context: Context): String? {
    val androidId =
        runCatching {
            Settings.Secure.getString(context.contentResolver, Settings.Secure.ANDROID_ID)
        }.getOrNull()
    return hashInstallationId(context.packageName, androidId)
}
