package com.nodelike.sikemux.haptics

import android.content.Context
import android.os.Build
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.provider.Settings
import androidx.annotation.RequiresApi
import androidx.compose.runtime.Immutable

@Immutable
enum class HapticPrimitive(
    val bit: Int,
    val androidId: Int,
    val minApi: Int,
) {
    Click(bit = 1 shl 0, androidId = 1, minApi = Build.VERSION_CODES.R),
    Thud(bit = 1 shl 1, androidId = 2, minApi = Build.VERSION_CODES.S),
    Spin(bit = 1 shl 2, androidId = 3, minApi = Build.VERSION_CODES.S),
    QuickRise(bit = 1 shl 3, androidId = 4, minApi = Build.VERSION_CODES.R),
    SlowRise(bit = 1 shl 4, androidId = 5, minApi = Build.VERSION_CODES.R),
    QuickFall(bit = 1 shl 5, androidId = 6, minApi = Build.VERSION_CODES.R),
    Tick(bit = 1 shl 6, androidId = 7, minApi = Build.VERSION_CODES.R),
    LowTick(bit = 1 shl 7, androidId = 8, minApi = Build.VERSION_CODES.S),
}

@Immutable
data class HapticCapabilities(
    val hasVibrator: Boolean,
    val supportedMask: Int,
    val apiLevel: Int,
) {
    fun supports(primitive: HapticPrimitive): Boolean =
        apiLevel >= primitive.minApi && (supportedMask and primitive.bit) != 0

    fun supportsAll(pattern: HapticPattern): Boolean {
        if (!hasVibrator || apiLevel < Build.VERSION_CODES.R) return false
        for (index in 0 until pattern.stepCount) {
            if (!supports(pattern.stepAt(index).primitive)) return false
        }
        return true
    }

    companion object {
        val None = HapticCapabilities(hasVibrator = false, supportedMask = 0, apiLevel = 0)

        val AllPrimitivesMask: Int = HapticPrimitive.entries.fold(0) { acc, primitive -> acc or primitive.bit }

        fun resolveVibrator(context: Context): Vibrator? =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                context.getSystemService(VibratorManager::class.java)?.defaultVibrator
            } else {
                context.getSystemService(Vibrator::class.java)
            }

        fun probe(context: Context): HapticCapabilities {
            val vibrator = resolveVibrator(context) ?: return None
            if (!vibrator.hasVibrator()) return None
            val api = Build.VERSION.SDK_INT
            val mask =
                if (api >= Build.VERSION_CODES.R) {
                    probePrimitivesApi30(vibrator, api)
                } else {
                    0
                }
            return HapticCapabilities(hasVibrator = true, supportedMask = mask, apiLevel = api)
        }

        private const val HAPTIC_FEEDBACK_SETTING = "haptic_feedback_enabled"

        fun isSystemHapticsEnabled(context: Context): Boolean =
            try {
                Settings.System.getInt(
                    context.contentResolver,
                    HAPTIC_FEEDBACK_SETTING,
                    1,
                ) != 0
            } catch (_: SecurityException) {
                true
            }

        @RequiresApi(Build.VERSION_CODES.R)
        private fun probePrimitivesApi30(
            vibrator: Vibrator,
            api: Int,
        ): Int {
            var mask = 0
            for (primitive in HapticPrimitive.entries) {
                if (api < primitive.minApi) continue
                val supported =
                    try {
                        vibrator.areAllPrimitivesSupported(primitive.androidId)
                    } catch (_: RuntimeException) {
                        false
                    }
                if (supported) {
                    mask = mask or primitive.bit
                }
            }
            return mask
        }

        internal fun toAndroidPrimitiveId(primitive: HapticPrimitive): Int =
            when (primitive) {
                HapticPrimitive.Click -> VibrationEffect.Composition.PRIMITIVE_CLICK
                HapticPrimitive.Thud ->
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                        VibrationEffect.Composition.PRIMITIVE_THUD
                    } else {
                        primitive.androidId
                    }
                HapticPrimitive.Spin ->
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                        VibrationEffect.Composition.PRIMITIVE_SPIN
                    } else {
                        primitive.androidId
                    }
                HapticPrimitive.QuickRise -> VibrationEffect.Composition.PRIMITIVE_QUICK_RISE
                HapticPrimitive.SlowRise -> VibrationEffect.Composition.PRIMITIVE_SLOW_RISE
                HapticPrimitive.QuickFall -> VibrationEffect.Composition.PRIMITIVE_QUICK_FALL
                HapticPrimitive.Tick -> VibrationEffect.Composition.PRIMITIVE_TICK
                HapticPrimitive.LowTick ->
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                        VibrationEffect.Composition.PRIMITIVE_LOW_TICK
                    } else {
                        primitive.androidId
                    }
            }
    }
}
