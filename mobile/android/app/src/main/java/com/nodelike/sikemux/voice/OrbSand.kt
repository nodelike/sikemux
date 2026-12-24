package com.nodelike.sikemux.voice

import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.max
import kotlin.math.min
import kotlin.math.sin
import kotlin.math.sqrt
import kotlin.random.Random

/**
 * The orb's grains. Each slides towards where a plate sounding the state's figure lies still, and the
 * voice shakes them loose. Everything is worked out in place, so a frame makes no garbage.
 */
internal class OrbSand(
    phase: VoiceCallPhase,
) {
    var phase = phase
        private set
    var since = 0f
        private set
    var level = 0f
        private set
    var turn = 0f
        private set

    /** How much of the glow behind the grains shows: none of it once muted. */
    var lit = 1f
        private set

    private val random = Random(7)
    private val u = FloatArray(GRAINS)
    private val v = FloatArray(GRAINS)
    private val inks = FloatArray(INKS * 3)
    private val spots = Array(INKS) { FloatArray(GRAINS / INKS * 2) }
    private var energy = 0.2f
    private var n = 3f
    private var m = 5f
    private var started = false

    init {
        for (grain in 0 until GRAINS) spawn(grain)
    }

    fun enter(next: VoiceCallPhase) {
        if (next == phase) return
        phase = next
        since = 0f
    }

    /** Where the sand comes to rest, for a screen that holds still. */
    fun settle(
        heard: Float,
        to: FloatArray,
    ) {
        repeat(SETTLES_IN) { step(1f / 60f, heard, to) }
        to.copyInto(inks)
        lit = if (quiet) 0f else 1f
    }

    fun step(
        dt: Float,
        heard: Float,
        to: FloatArray,
    ) {
        if (!started) {
            started = true
            to.copyInto(inks)
            repeat(STARTS_IN) { step(1f / 60f, heard, to) }
            since = 0f
        }
        since += dt
        level += ((if (quiet) 0f else heard) - level) * min(1f, dt * 14f)
        energy += (wantedEnergy() - energy) * min(1f, dt * 6f)
        lit += ((if (quiet) 0f else 1f) - lit) * min(1f, dt * 3f)
        turn += dt * spin()
        val figure = figure()
        val ease = min(1f, dt * 1.8f)
        n += (figure / 10 - n) * ease
        m += (figure % 10 - m) * ease
        val tinted = min(1f, dt * 3f)
        for (part in inks.indices) inks[part] += (to[part] - inks[part]) * tinted
        shake(dt)
    }

    private fun shake(dt: Float) {
        val a = n * PI.toFloat()
        val b = m * PI.toFloat()
        val pull = min(0.5f, 6f * dt)
        val loose = (0.003f + 0.045f * energy) * min(2f, dt * 60f)
        for (grain in 0 until GRAINS) {
            val x = u[grain]
            val y = v[grain]
            val cosAx = cos(a * x)
            val cosBy = cos(b * y)
            val cosBx = cos(b * x)
            val cosAy = cos(a * y)
            val still = cosAx * cosBy - cosBx * cosAy
            val slopeX = -a * sin(a * x) * cosBy + b * sin(b * x) * cosAy
            val slopeY = -b * cosAx * sin(b * y) + a * cosBx * sin(a * y)
            val steep = slopeX * slopeX + slopeY * slopeY + 4f
            val jolt = loose * (abs(still) + 0.15f)
            var nextX = x - still * slopeX / steep * pull + (random.nextFloat() - 0.5f) * jolt
            var nextY = y - still * slopeY / steep * pull + (random.nextFloat() - 0.5f) * jolt
            val out = sqrt(nextX * nextX + nextY * nextY)
            if (out > EDGE) {
                nextX *= EDGE / out
                nextY *= EDGE / out
            }
            u[grain] = nextX
            v[grain] = nextY
            if (random.nextFloat() < 0.0012f) spawn(grain)
        }
    }

    /** One ink's grains as x and y pairs on a plate of the given centre and radius. */
    fun points(
        ink: Int,
        centerX: Float,
        centerY: Float,
        radius: Float,
    ): FloatArray {
        val spot = spots[ink]
        var at = 0
        for (grain in ink until GRAINS step INKS) {
            spot[at++] = centerX + u[grain] * radius
            spot[at++] = centerY + v[grain] * radius
        }
        return spot
    }

    fun inkColor(ink: Int): Int {
        fun part(offset: Int) = (inks[ink * 3 + offset].coerceIn(0f, 1f) * 255f).toInt()
        val alpha = (ALPHAS[ink] * 255f).toInt()
        return (alpha shl 24) or (part(0) shl 16) or (part(1) shl 8) or part(2)
    }

    private val quiet get() = phase == VoiceCallPhase.MUTED || phase == VoiceCallPhase.IDLE

    private fun wantedEnergy(): Float =
        when (phase) {
            VoiceCallPhase.MUTED, VoiceCallPhase.IDLE -> 0.02f
            VoiceCallPhase.THINKING, VoiceCallPhase.CONNECTING -> 0.16f
            VoiceCallPhase.BARGE_IN -> max(0.35f, 1f - since)
            VoiceCallPhase.LISTENING, VoiceCallPhase.SPEAKING -> 0.22f + level * 0.95f
        }

    private fun spin(): Float =
        when (phase) {
            VoiceCallPhase.THINKING, VoiceCallPhase.CONNECTING -> 0.5f
            VoiceCallPhase.MUTED, VoiceCallPhase.IDLE -> 0.01f
            else -> 0.04f
        }

    // The plate's two counts of waves as the two digits of one number.
    private fun figure(): Int =
        when (phase) {
            VoiceCallPhase.THINKING, VoiceCallPhase.CONNECTING ->
                THINKING_FIGURES[(since / 1.3f).toInt() % THINKING_FIGURES.size]
            VoiceCallPhase.SPEAKING -> SPEAKING_FIGURES[(since / 1.8f).toInt() % SPEAKING_FIGURES.size]
            VoiceCallPhase.BARGE_IN -> if (since < 0.9f) 14 else 35
            VoiceCallPhase.LISTENING, VoiceCallPhase.MUTED, VoiceCallPhase.IDLE -> 35
        }

    private fun spawn(grain: Int) {
        val out = sqrt(random.nextFloat()) * 0.94f
        val angle = random.nextFloat() * 2f * PI.toFloat()
        u[grain] = out * cos(angle)
        v[grain] = out * sin(angle)
    }

    companion object {
        const val INKS = 4
        private const val GRAINS = 1_700
        private const val EDGE = 0.95f
        private const val STARTS_IN = 60
        private const val SETTLES_IN = 180
        private val ALPHAS = floatArrayOf(0.6f, 0.78f, 0.62f, 0.51f)
        private val THINKING_FIGURES = intArrayOf(23, 34, 25, 45)
        private val SPEAKING_FIGURES = intArrayOf(47, 56, 37)
    }
}
