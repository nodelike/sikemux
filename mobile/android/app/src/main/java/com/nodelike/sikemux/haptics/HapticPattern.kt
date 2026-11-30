package com.nodelike.sikemux.haptics

import androidx.compose.runtime.Immutable

@Immutable
data class PrimitiveStep(
    val primitive: HapticPrimitive,
    val scale: Float,
    val delayMs: Int = 0,
) {
    init {
        require(scale in 0.01f..1.0f) { "Haptic scale must be in (0, 1], got $scale" }
        require(delayMs >= 0) { "Haptic delay must be >= 0, got $delayMs" }
    }
}

@Immutable
enum class FallbackEffect(
    val oneShotMs: Long,
    val oneShotAmplitude: Int,
) {
    ClockTick(oneShotMs = 8L, oneShotAmplitude = 72),
    EffectClick(oneShotMs = 12L, oneShotAmplitude = 128),
    EffectTick(oneShotMs = 10L, oneShotAmplitude = 96),
    EffectHeavyClick(oneShotMs = 18L, oneShotAmplitude = 200),
    Confirm(oneShotMs = 16L, oneShotAmplitude = 160),
    Reject(oneShotMs = 28L, oneShotAmplitude = 220),
    LongPress(oneShotMs = 20L, oneShotAmplitude = 150),
    GestureStart(oneShotMs = 10L, oneShotAmplitude = 84),
    GestureThresholdActivate(oneShotMs = 14L, oneShotAmplitude = 140),
    SegmentFrequentTick(oneShotMs = 8L, oneShotAmplitude = 64),
}

@Immutable
enum class HapticPattern(
    private val first: PrimitiveStep,
    private val second: PrimitiveStep? = null,
    private val third: PrimitiveStep? = null,
    val fallback: FallbackEffect,
    val rateLimited: Boolean = false,
) {
    TabSwitch(
        first = PrimitiveStep(HapticPrimitive.Tick, 0.45f),
        fallback = FallbackEffect.ClockTick,
        rateLimited = true,
    ),
    Select(
        first = PrimitiveStep(HapticPrimitive.Tick, 0.35f),
        fallback = FallbackEffect.EffectTick,
        rateLimited = true,
    ),
    HostPill(
        first = PrimitiveStep(HapticPrimitive.Click, 0.55f),
        fallback = FallbackEffect.EffectClick,
        rateLimited = true,
    ),
    TreeFoldOpen(
        first = PrimitiveStep(HapticPrimitive.LowTick, 0.35f),
        second = PrimitiveStep(HapticPrimitive.Tick, 0.30f, delayMs = 18),
        fallback = FallbackEffect.SegmentFrequentTick,
        rateLimited = true,
    ),
    TreeFoldClose(
        first = PrimitiveStep(HapticPrimitive.Tick, 0.35f),
        second = PrimitiveStep(HapticPrimitive.LowTick, 0.25f, delayMs = 16),
        fallback = FallbackEffect.ClockTick,
        rateLimited = true,
    ),
    PullThreshold(
        first = PrimitiveStep(HapticPrimitive.QuickRise, 0.40f),
        second = PrimitiveStep(HapticPrimitive.Click, 0.65f, delayMs = 25),
        fallback = FallbackEffect.GestureThresholdActivate,
        rateLimited = true,
    ),
    SendMessage(
        first = PrimitiveStep(HapticPrimitive.QuickRise, 0.55f),
        second = PrimitiveStep(HapticPrimitive.Tick, 0.45f, delayMs = 15),
        fallback = FallbackEffect.EffectClick,
    ),
    StreamDone(
        first = PrimitiveStep(HapticPrimitive.LowTick, 0.30f),
        second = PrimitiveStep(HapticPrimitive.Tick, 0.40f, delayMs = 65),
        fallback = FallbackEffect.Confirm,
    ),
    AskApprove(
        first = PrimitiveStep(HapticPrimitive.QuickRise, 0.50f),
        second = PrimitiveStep(HapticPrimitive.Click, 0.75f, delayMs = 22),
        fallback = FallbackEffect.Confirm,
    ),
    AskDeny(
        first = PrimitiveStep(HapticPrimitive.Thud, 0.70f),
        fallback = FallbackEffect.EffectHeavyClick,
    ),
    ErrorReject(
        first = PrimitiveStep(HapticPrimitive.QuickFall, 0.60f),
        second = PrimitiveStep(HapticPrimitive.Thud, 0.75f, delayMs = 45),
        third = PrimitiveStep(HapticPrimitive.Thud, 0.50f, delayMs = 45),
        fallback = FallbackEffect.Reject,
    ),
    LongPressMenu(
        first = PrimitiveStep(HapticPrimitive.LowTick, 0.50f),
        second = PrimitiveStep(HapticPrimitive.Click, 0.60f, delayMs = 12),
        fallback = FallbackEffect.LongPress,
    ),
    Copy(
        first = PrimitiveStep(HapticPrimitive.Tick, 0.55f),
        fallback = FallbackEffect.EffectTick,
    ),
    SwipeThreshold(
        first = PrimitiveStep(HapticPrimitive.LowTick, 0.40f),
        fallback = FallbackEffect.GestureStart,
        rateLimited = true,
    ),
    JumpToBottom(
        first = PrimitiveStep(HapticPrimitive.QuickFall, 0.35f),
        second = PrimitiveStep(HapticPrimitive.LowTick, 0.40f, delayMs = 18),
        fallback = FallbackEffect.EffectTick,
        rateLimited = true,
    ),
    PinKeep(
        first = PrimitiveStep(HapticPrimitive.Click, 0.60f),
        fallback = FallbackEffect.ClockTick,
    ),
    PinRelease(
        first = PrimitiveStep(HapticPrimitive.LowTick, 0.40f),
        fallback = FallbackEffect.ClockTick,
    ),
    ;

    val stepCount: Int
        get() =
            when {
                third != null -> 3
                second != null -> 2
                else -> 1
            }

    fun stepAt(index: Int): PrimitiveStep =
        when (index) {
            0 -> first
            1 -> requireNotNull(second) { "No second step on $name" }
            2 -> requireNotNull(third) { "No third step on $name" }
            else -> throw IndexOutOfBoundsException("Invalid step $index for $name")
        }

    fun toStepList(): List<PrimitiveStep> = List(stepCount, ::stepAt)
}
