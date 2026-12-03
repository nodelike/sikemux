package com.nodelike.sikemux.haptics

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class HapticsTest {
    private class RecordingSink : HapticSink {
        val compositions = mutableListOf<HapticPattern>()
        val fallbacks = mutableListOf<FallbackEffect>()

        override fun playComposition(pattern: HapticPattern) {
            compositions += pattern
        }

        override fun playFallback(fallback: FallbackEffect) {
            fallbacks += fallback
        }
    }

    @Test
    fun allPatternsHaveValidStepsAndScales() {
        for (pattern in HapticPattern.entries) {
            assertTrue(pattern.stepCount in 1..3, "${pattern.name} must have 1..3 steps")
            val steps = pattern.toStepList()
            assertEquals(pattern.stepCount, steps.size)
            for (step in steps) {
                assertTrue(step.scale in 0.01f..1.0f, "${pattern.name} scale out of bounds")
                assertTrue(step.delayMs >= 0, "${pattern.name} delay negative")
            }
        }
    }

    @Test
    fun fullLraCapabilityPlaysCompositionsForAllFourteenEvents() {
        var now = 1000L
        val sink = RecordingSink()
        val caps =
            HapticCapabilities(
                hasVibrator = true,
                supportedMask = HapticCapabilities.AllPrimitivesMask,
                apiLevel = 35,
            )
        val engine =
            HapticEngine(
                capabilities = caps,
                isEnabled = { true },
                sink = sink,
                rateLimiter = HapticRateLimiter(minIntervalMs = 35L, clockMs = { now }),
            )

        engine.tabSwitch()
        now += 40L
        engine.select()
        now += 40L
        engine.hostPill()
        now += 40L
        engine.treeFold(opening = true)
        now += 40L
        engine.treeFold(opening = false)
        now += 40L
        engine.pullThreshold()
        engine.sendMessage()
        engine.streamDone()
        engine.askApprove()
        engine.askDeny()
        engine.errorReject()
        engine.longPressMenu()
        engine.copy()
        now += 40L
        engine.swipeThreshold()
        now += 40L
        engine.jumpToBottom()
        engine.pinToggle(kept = true)
        engine.pinToggle(kept = false)

        assertEquals(HapticPattern.entries.size, sink.compositions.size)
        assertTrue(sink.fallbacks.isEmpty())
    }

    @Test
    fun partialCapabilityFallsBackOnlyWhenRequiredPrimitiveIsMissing() {
        val sink = RecordingSink()
        val api30Mask = HapticPrimitive.Tick.bit or HapticPrimitive.Click.bit or HapticPrimitive.QuickRise.bit
        val caps =
            HapticCapabilities(
                hasVibrator = true,
                supportedMask = api30Mask,
                apiLevel = 30,
            )
        val engine =
            HapticEngine(
                capabilities = caps,
                isEnabled = { true },
                sink = sink,
                rateLimiter = HapticRateLimiter(minIntervalMs = 0L, clockMs = { 100L }),
            )

        engine.sendMessage()
        engine.askDeny()
        engine.treeFold(opening = true)
        engine.hostPill()

        assertEquals(listOf(HapticPattern.SendMessage, HapticPattern.HostPill), sink.compositions)
        assertEquals(
            listOf(FallbackEffect.EffectHeavyClick, FallbackEffect.SegmentFrequentTick),
            sink.fallbacks,
        )
    }

    @Test
    fun api28And29AlwaysUseFallbacks() {
        val sink = RecordingSink()
        val caps =
            HapticCapabilities(
                hasVibrator = true,
                supportedMask = HapticCapabilities.AllPrimitivesMask,
                apiLevel = 29,
            )
        val engine =
            HapticEngine(
                capabilities = caps,
                isEnabled = { true },
                sink = sink,
            )

        engine.askApprove()
        engine.errorReject()

        assertTrue(sink.compositions.isEmpty())
        assertEquals(listOf(FallbackEffect.Confirm, FallbackEffect.Reject), sink.fallbacks)
    }

    @Test
    fun disabledOrMissingVibratorEmitsNothing() {
        val sink = RecordingSink()
        val caps =
            HapticCapabilities(
                hasVibrator = true,
                supportedMask = HapticCapabilities.AllPrimitivesMask,
                apiLevel = 35,
            )
        val disabledEngine = HapticEngine(capabilities = caps, isEnabled = { false }, sink = sink)
        val noVibratorEngine =
            HapticEngine(
                capabilities = HapticCapabilities.None,
                isEnabled = { true },
                sink = sink,
            )

        disabledEngine.sendMessage()
        disabledEngine.askApprove()
        noVibratorEngine.sendMessage()
        noVibratorEngine.tabSwitch()

        assertTrue(sink.compositions.isEmpty())
        assertTrue(sink.fallbacks.isEmpty())
    }

    @Test
    fun rateLimiterThrottlesRapidTicksButAllowsCriticalEvents() {
        var now = 500L
        val sink = RecordingSink()
        val caps =
            HapticCapabilities(
                hasVibrator = true,
                supportedMask = HapticCapabilities.AllPrimitivesMask,
                apiLevel = 35,
            )
        val engine =
            HapticEngine(
                capabilities = caps,
                isEnabled = { true },
                sink = sink,
                rateLimiter = HapticRateLimiter(minIntervalMs = 35L, clockMs = { now }),
            )

        engine.tabSwitch()
        now += 10L
        engine.swipeThreshold()
        now += 24L
        engine.jumpToBottom()
        engine.errorReject()
        now += 1L
        engine.tabSwitch()

        assertEquals(
            listOf(HapticPattern.TabSwitch, HapticPattern.ErrorReject, HapticPattern.TabSwitch),
            sink.compositions,
        )
    }

    @Test
    fun rateLimiterUnitBehavior() {
        var now = 0L
        val limiter = HapticRateLimiter(minIntervalMs = 35L, clockMs = { now })

        assertTrue(limiter.tryAcquire())
        now = 34L
        assertFalse(limiter.tryAcquire())
        now = 35L
        assertTrue(limiter.tryAcquire())
    }
}
