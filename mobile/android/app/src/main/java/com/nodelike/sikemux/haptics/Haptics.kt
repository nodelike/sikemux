package com.nodelike.sikemux.haptics

import android.content.Context
import android.os.Build
import android.os.SystemClock
import android.os.VibrationAttributes
import android.os.VibrationEffect
import android.os.Vibrator
import androidx.annotation.RequiresApi
import androidx.compose.runtime.Stable
import androidx.compose.runtime.staticCompositionLocalOf
import java.util.concurrent.atomic.AtomicLong

interface HapticSink {
    fun playComposition(pattern: HapticPattern)

    fun playFallback(fallback: FallbackEffect)
}

@Stable
class HapticRateLimiter(
    private val minIntervalMs: Long = DEFAULT_MIN_INTERVAL_MS,
    private val clockMs: () -> Long = SystemClock::elapsedRealtime,
) {
    private val lastPlayedMs = AtomicLong(Long.MIN_VALUE)

    fun tryAcquire(): Boolean {
        val now = clockMs()
        while (true) {
            val previous = lastPlayedMs.get()
            if (previous != Long.MIN_VALUE && now - previous < minIntervalMs) {
                return false
            }
            if (lastPlayedMs.compareAndSet(previous, now)) {
                return true
            }
        }
    }

    companion object {
        const val DEFAULT_MIN_INTERVAL_MS = 35L
    }
}

@Stable
class HapticEngine(
    val capabilities: HapticCapabilities,
    private val isEnabled: () -> Boolean,
    private val sink: HapticSink,
    private val rateLimiter: HapticRateLimiter = HapticRateLimiter(),
) {
    fun tabSwitch() = play(HapticPattern.TabSwitch)

    fun select() = play(HapticPattern.Select)

    fun hostPill() = play(HapticPattern.HostPill)

    fun treeFold(opening: Boolean) =
        play(
            if (opening) HapticPattern.TreeFoldOpen else HapticPattern.TreeFoldClose,
        )

    fun pullThreshold() = play(HapticPattern.PullThreshold)

    fun sendMessage() = play(HapticPattern.SendMessage)

    fun streamDone() = play(HapticPattern.StreamDone)

    fun askApprove() = play(HapticPattern.AskApprove)

    fun askDeny() = play(HapticPattern.AskDeny)

    fun errorReject() = play(HapticPattern.ErrorReject)

    fun longPressMenu() = play(HapticPattern.LongPressMenu)

    fun copy() = play(HapticPattern.Copy)

    fun swipeThreshold() = play(HapticPattern.SwipeThreshold)

    fun jumpToBottom() = play(HapticPattern.JumpToBottom)

    fun pinToggle(kept: Boolean) =
        play(
            if (kept) HapticPattern.PinKeep else HapticPattern.PinRelease,
        )

    fun play(pattern: HapticPattern) {
        if (!capabilities.hasVibrator || !isEnabled()) return
        if (pattern.rateLimited && !rateLimiter.tryAcquire()) return
        if (capabilities.supportsAll(pattern)) {
            sink.playComposition(pattern)
        } else {
            sink.playFallback(pattern.fallback)
        }
    }

    companion object {
        val NoOp =
            HapticEngine(
                capabilities = HapticCapabilities.None,
                isEnabled = { false },
                sink = NoOpSink,
            )
    }
}

private object NoOpSink : HapticSink {
    override fun playComposition(pattern: HapticPattern) = Unit

    override fun playFallback(fallback: FallbackEffect) = Unit
}

private class AndroidHapticSink(
    private val vibrator: Vibrator,
) : HapticSink {
    private val touchAttributes: VibrationAttributes? by lazy {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            VibrationAttributes.Builder()
                .setUsage(VibrationAttributes.USAGE_TOUCH)
                .build()
        } else {
            null
        }
    }

    override fun playComposition(pattern: HapticPattern) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            playFallback(pattern.fallback)
            return
        }
        vibrateEffect(buildCompositionEffect(pattern))
    }

    override fun playFallback(fallback: FallbackEffect) {
        val effect =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                buildPredefinedFallback(fallback)
            } else {
                VibrationEffect.createOneShot(fallback.oneShotMs, fallback.oneShotAmplitude)
            }
        vibrateEffect(effect)
    }

    @RequiresApi(Build.VERSION_CODES.R)
    private fun buildCompositionEffect(pattern: HapticPattern): VibrationEffect {
        val composition = VibrationEffect.startComposition()
        for (index in 0 until pattern.stepCount) {
            val step = pattern.stepAt(index)
            composition.addPrimitive(
                HapticCapabilities.toAndroidPrimitiveId(step.primitive),
                step.scale,
                step.delayMs,
            )
        }
        return composition.compose()
    }

    @RequiresApi(Build.VERSION_CODES.Q)
    private fun buildPredefinedFallback(fallback: FallbackEffect): VibrationEffect {
        val predefinedId =
            when (fallback) {
                FallbackEffect.ClockTick,
                FallbackEffect.EffectTick,
                FallbackEffect.GestureStart,
                FallbackEffect.SegmentFrequentTick,
                -> VibrationEffect.EFFECT_TICK
                FallbackEffect.EffectClick,
                FallbackEffect.Confirm,
                FallbackEffect.GestureThresholdActivate,
                -> VibrationEffect.EFFECT_CLICK
                FallbackEffect.EffectHeavyClick,
                FallbackEffect.LongPress,
                -> VibrationEffect.EFFECT_HEAVY_CLICK
                FallbackEffect.Reject -> VibrationEffect.EFFECT_DOUBLE_CLICK
            }
        return VibrationEffect.createPredefined(predefinedId)
    }

    private fun vibrateEffect(effect: VibrationEffect) {
        try {
            val attrs = touchAttributes
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && attrs != null) {
                vibrator.vibrate(effect, attrs)
            } else {
                vibrator.vibrate(effect)
            }
        } catch (_: RuntimeException) {
            // Device vibrator service unavailable or permission revoked.
        }
    }
}

@Stable
object Haptics {
    @Volatile
    private var engine: HapticEngine = HapticEngine.NoOp

    fun init(
        context: Context,
        userEnabled: () -> Boolean = { true },
    ) {
        val appContext = context.applicationContext
        val capabilities = HapticCapabilities.probe(appContext)
        val vibrator = HapticCapabilities.resolveVibrator(appContext)
        engine =
            if (capabilities.hasVibrator && vibrator != null) {
                HapticEngine(
                    capabilities = capabilities,
                    isEnabled = { userEnabled() && HapticCapabilities.isSystemHapticsEnabled(appContext) },
                    sink = AndroidHapticSink(vibrator),
                )
            } else {
                HapticEngine.NoOp
            }
    }

    fun current(): HapticEngine = engine

    fun tabSwitch() = engine.tabSwitch()

    fun select() = engine.select()

    fun hostPill() = engine.hostPill()

    fun treeFold(opening: Boolean) = engine.treeFold(opening)

    fun pullThreshold() = engine.pullThreshold()

    fun sendMessage() = engine.sendMessage()

    fun streamDone() = engine.streamDone()

    fun askApprove() = engine.askApprove()

    fun askDeny() = engine.askDeny()

    fun errorReject() = engine.errorReject()

    fun longPressMenu() = engine.longPressMenu()

    fun copy() = engine.copy()

    fun swipeThreshold() = engine.swipeThreshold()

    fun jumpToBottom() = engine.jumpToBottom()

    fun pinToggle(kept: Boolean) = engine.pinToggle(kept)
}

val LocalHaptics = staticCompositionLocalOf { Haptics.current() }
