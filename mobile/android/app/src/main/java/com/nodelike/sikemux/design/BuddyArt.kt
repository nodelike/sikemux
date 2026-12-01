package com.nodelike.sikemux.design

import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.keyframes
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import java.io.ByteArrayOutputStream
import java.util.Base64
import java.util.Locale
import java.util.zip.Inflater
import kotlin.math.max

@Immutable
data class BuddyFace(
    val pack: String,
    val shape: String,
    val color: Int,
    val box: String,
)

@Immutable
enum class BuddyState(
    val slotIndex: Int,
) {
    Idle(0),
    Working(1),
    Waiting(2),
    Done(3),
    Error(4),
    ;

    val animates: Boolean
        get() = this == Working || this == Waiting || this == Error
}

object BuddyArt {
    private const val FULL_BOX = "0 0 24 24"
    private const val DRAWING_CACHE_LIMIT = 256
    private const val STYLED_CACHE_LIMIT = 256
    private const val INFLATE_BUF = 4096

    private val packsById: Map<String, BuddyPackData> by lazy { buddyPacks.associateBy { it.id } }
    private val inflatedPacks = HashMap<String, List<String>>()
    private val drawings = boundedCache<SvgDrawing>(DRAWING_CACHE_LIMIT)
    private val styled = boundedCache<BuddyFace>(STYLED_CACHE_LIMIT)

    internal fun drawing(
        face: BuddyFace,
        state: BuddyState,
    ): SvgDrawing? {
        val key = "${face.pack}|${face.shape}|${face.color}|${face.box}|${state.slotIndex}"
        synchronized(drawings) { drawings[key] }?.let { return it }
        val markup = svg(face, state) ?: return null
        val parsed = SvgDrawing.parse(markup) ?: return null
        synchronized(drawings) { drawings[key] = parsed }
        return parsed
    }

    fun styledFace(
        agentId: String,
        pack: String,
        shape: String,
    ): BuddyFace? {
        val key = "$agentId|$pack|$shape"
        synchronized(styled) { styled[key] }?.let { return it }
        val resolved = resolveFace(agentId, pack, shape) ?: return null
        synchronized(styled) { styled[key] = resolved }
        return resolved
    }

    fun resolveFace(
        agentId: String,
        packId: String,
        shapeId: String,
    ): BuddyFace? {
        val firstPack = buddyPacks.firstOrNull() ?: return null
        val h = hash(agentId)
        val everyPack = packId == "all"
        val chosenPack =
            if (everyPack) {
                buddyPacks[(h % buddyPacks.size.toUInt()).toInt()]
            } else {
                packsById[packId] ?: firstPack
            }
        if (chosenPack.shapes.isEmpty() || chosenPack.colors <= 0) return null
        val chosenShape =
            if (everyPack || shapeId == "mixed") {
                chosenPack.shapes[((h shr 8) % chosenPack.shapes.size.toUInt()).toInt()]
            } else if (shapeId in chosenPack.shapes) {
                shapeId
            } else {
                chosenPack.shapes[0]
            }
        val colorIndex = (h % chosenPack.colors.toUInt()).toInt()
        return BuddyFace(pack = chosenPack.id, shape = chosenShape, color = colorIndex, box = FULL_BOX)
    }

    fun svg(
        face: BuddyFace,
        state: BuddyState,
    ): String? {
        val pack = packsById[face.pack] ?: return null
        val shapeIndex = pack.shapes.indexOf(face.shape)
        if (shapeIndex < 0 || pack.colors <= 0) return null
        val colorIndex = ((face.color % pack.colors) + pack.colors) % pack.colors
        val entryIndex = (shapeIndex * pack.colors + colorIndex) * BuddyState.entries.size + state.slotIndex
        val inner = segmentsOf(pack).getOrNull(entryIndex) ?: return null
        val sparkle = if (state == BuddyState.Done) doneSparkle(face.box) else ""
        return "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"${face.box}\"><g>$inner$sparkle</g></svg>"
    }

    fun hash(text: String): UInt {
        var h = 2_166_136_261u
        for (i in 0 until text.length) {
            h = h xor text[i].code.toUInt()
            h *= 16_777_619u
        }
        h = h xor (h shr 16)
        h *= 0x85eb_ca6bu
        h = h xor (h shr 13)
        return h
    }

    private fun segmentsOf(pack: BuddyPackData): List<String> =
        synchronized(inflatedPacks) {
            inflatedPacks.getOrPut(pack.id) { inflateSegments(pack.compressed) }
        }

    private fun inflateSegments(base64: String): List<String> {
        val raw = Base64.getDecoder().decode(base64)
        val inflater = Inflater(true)
        val out = ByteArrayOutputStream(raw.size * 4)
        val buf = ByteArray(INFLATE_BUF)
        try {
            inflater.setInput(raw)
            while (!inflater.finished()) {
                val n = inflater.inflate(buf)
                if (n > 0) {
                    out.write(buf, 0, n)
                } else if (inflater.needsInput() || inflater.needsDictionary()) {
                    break
                }
            }
        } finally {
            inflater.end()
        }
        return String(out.toByteArray(), Charsets.UTF_8).split('\u0000')
    }

    private fun <V> boundedCache(limit: Int): LinkedHashMap<String, V> =
        object : LinkedHashMap<String, V>(limit, 0.75f, true) {
            override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, V>): Boolean = size > limit
        }

    private fun doneSparkle(box: String): String {
        val parts = box.trim().split(' ').mapNotNull { it.toDoubleOrNull() }
        if (parts.size < 3) return ""
        val x = parts[0] + parts[2] - parts[2] * 0.08
        val y = parts[1] + parts[2] * 0.1
        return "<path d=\"m $x ${y - 1.4} .45 1 1 .4 -1 .45 -.45 1 -.45 -1 -1 -.45 1 -.4 Z\" fill=\"#ffe27a\"/>"
    }
}

private val WorkingEasing = CubicBezierEasing(0.42f, 0f, 0.58f, 1f)
private val HopEasing = CubicBezierEasing(0.3f, 0f, 0.3f, 1f)

@Composable
fun BuddyFigure(
    face: BuddyFace,
    state: BuddyState,
    moves: Boolean,
    size: Dp,
    modifier: Modifier = Modifier,
) {
    val drawing = remember(face, state) { BuddyArt.drawing(face, state) } ?: return
    val animate = moves && state.animates && LocalAnimationsActive.current && !SikemuxTheme.reducedMotion
    if (!animate) {
        Canvas(modifier = modifier.size(size)) { drawing.draw(this) }
        return
    }
    val density = LocalDensity.current
    val unitPx = with(density) { size.toPx() / max(drawing.viewBoxW, 1f) }
    val transition = rememberInfiniteTransition(label = "buddy")
    val offset by
        when (state) {
            BuddyState.Working ->
                transition.animateFloat(
                    initialValue = 0f,
                    targetValue = -0.8f,
                    animationSpec =
                        infiniteRepeatable(
                            animation = tween(durationMillis = 700, easing = WorkingEasing),
                            repeatMode = RepeatMode.Reverse,
                        ),
                    label = "bob",
                )
            BuddyState.Waiting ->
                transition.animateFloat(
                    initialValue = 0f,
                    targetValue = 0f,
                    animationSpec =
                        infiniteRepeatable(
                            animation =
                                keyframes {
                                    durationMillis = 1200
                                    0f at 0 using HopEasing
                                    -1.8f at 300 using HopEasing
                                    0f at 660 using LinearEasing
                                    0f at 1200
                                },
                        ),
                    label = "hop",
                )
            else ->
                transition.animateFloat(
                    initialValue = 0f,
                    targetValue = 0f,
                    animationSpec =
                        infiniteRepeatable(
                            animation =
                                keyframes {
                                    durationMillis = 500
                                    0f at 0
                                    0.5f at 125
                                    -0.5f at 250
                                    0.3f at 375
                                    0f at 500
                                },
                        ),
                    label = "shake",
                )
        }
    val shakes = state == BuddyState.Error
    Canvas(
        modifier =
            modifier
                .size(size)
                .graphicsLayer {
                    if (shakes) translationX = offset * unitPx else translationY = offset * unitPx
                },
    ) {
        drawing.draw(this)
    }
}

enum class AgentSourceKind {
    Sikemux,
    Trigger,
    Agent,
}

fun resolveAgentSource(
    provider: String,
    chief: Boolean = false,
    agentId: String? = null,
    name: String? = null,
): AgentSourceKind {
    if (chief) return AgentSourceKind.Sikemux
    val normalizedProvider = provider.trim().lowercase(Locale.US)
    val normalizedId = agentId?.trim()?.lowercase(Locale.US).orEmpty()
    val normalizedName = name?.trim()?.trimStart('@')?.lowercase(Locale.US).orEmpty()
    return when {
        normalizedProvider == "sikemux" || normalizedId == "sikemux" || normalizedName == "sikemux" ->
            AgentSourceKind.Sikemux
        normalizedProvider == "trigger" || normalizedId == "trigger" ->
            AgentSourceKind.Trigger
        else -> AgentSourceKind.Agent
    }
}

@Composable
fun AgentBuddyMark(
    provider: String,
    face: BuddyFace?,
    modifier: Modifier = Modifier,
    chief: Boolean = false,
    agentId: String? = null,
    name: String? = null,
    state: BuddyState = BuddyState.Idle,
    moves: Boolean = false,
    faded: Boolean = false,
    size: Dp = 20.dp,
    logoSize: Dp = size,
) {
    val palette = SikemuxTheme.palette
    val contentModifier = if (faded) modifier.alpha(0.55f) else modifier
    when (resolveAgentSource(provider = provider, chief = chief, agentId = agentId, name = name)) {
        AgentSourceKind.Sikemux -> {
            Box(contentAlignment = Alignment.Center, modifier = contentModifier.size(size)) {
                SikemuxMark(size = size * 0.9f, tint = palette.accent)
            }
            return
        }
        AgentSourceKind.Trigger -> {
            Box(contentAlignment = Alignment.Center, modifier = contentModifier.size(size)) {
                BrandMark(vector = PhoneIcons.Timer, size = logoSize * 0.85f, tint = palette.cmd)
            }
            return
        }
        AgentSourceKind.Agent -> Unit
    }
    if (face != null) {
        val hasArt = remember(face, state) { BuddyArt.drawing(face, state) != null }
        if (hasArt) {
            BuddyFigure(face = face, state = state, moves = moves, size = size, modifier = contentModifier)
            return
        }
    }
    val vector = PhoneIcons.agentMark(provider.lowercase(Locale.US))
    if (vector != null) {
        val tint = if (PhoneIcons.isMulticolor(vector.name)) null else palette.secondary
        BrandMark(vector = vector, size = logoSize, tint = tint, modifier = contentModifier)
    } else {
        BrandMark(
            vector = PhoneIcons.Agent,
            size = logoSize * 0.85f,
            tint = palette.secondary,
            modifier = contentModifier,
        )
    }
}
