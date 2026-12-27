package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.node.LayoutAwareModifierNode
import androidx.compose.ui.node.ModifierNodeElement
import androidx.compose.ui.platform.InspectorInfo
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.SikemuxTheme

private val DOT = 5.dp
private val DOT_GAP = 5.5.dp
private val TICK = 9.dp

// The rail fades over its last 44, and runs 6 past the last line.
private val FADE = 44.dp
private val TAIL = 6.dp

// What stands on the rail beside a line of opened work: a dot by a thought, a tick towards a call or anything else, and
// a mark of its own by what woke the agent.
internal enum class TraceMark { DOT, TICK, NODE }

@Stable
internal class TraceRail(private val rule: Color, private val faint: Color, private val accent: Color) {
    private val stops = ArrayList<TraceStopNode>()
    private var placed by mutableIntStateOf(0)
    private var fade: Brush? = null
    private var fadeFoot = Float.NaN
    private var tick: Brush? = null
    private var liveTick: Brush? = null

    var root: LayoutCoordinates? = null

    fun add(stop: TraceStopNode) {
        stops.add(stop)
        moved()
    }

    fun remove(stop: TraceStopNode) {
        stops.remove(stop)
        moved()
    }

    fun moved() {
        placed += 1
    }

    fun DrawScope.draw(
        fromAbove: Boolean,
        below: Boolean,
    ) {
        if (placed == 0) return
        val root = root?.takeIf { it.isAttached } ?: return
        sort(root)
        val first = stops.firstOrNull { it.top >= 0f } ?: return
        val last = stops.last()
        // Nothing hangs off a last node, so the rail stops at it.
        val foot =
            when {
                below -> size.height
                last.mark == TraceMark.NODE -> last.top
                else -> size.height + TAIL.toPx()
            }
        val line = if (below) null else fadeTo(foot, FADE.toPx())
        val width = 1.dp.toPx()
        val x = (TRACE_NODE_WIDTH.toPx() - width) / 2f
        var from = if (fromAbove) 0f else first.top + first.middle.toPx()
        for (index in stops.indices) {
            val stop = stops[index]
            if (stop.top < 0f) continue
            val middle = stop.top + stop.middle.toPx()
            when (stop.mark) {
                TraceMark.TICK -> tick(stop.live, Offset(x + width, middle - width / 2f), width)
                TraceMark.DOT -> {
                    rail(line, x, from, middle - DOT_GAP.toPx(), width)
                    from = middle + DOT_GAP.toPx()
                    val ink = if (stop.live) accent else faint
                    drawCircle(ink, radius = DOT.toPx() / 2f, center = Offset(x + width / 2f, middle))
                }
                TraceMark.NODE -> {
                    rail(line, x, from, stop.top, width)
                    from = stop.top + stop.height
                }
            }
        }
        rail(line, x, from, foot, width)
    }

    // Kept in order as they stand; they nearly always are already.
    private fun sort(root: LayoutCoordinates) {
        for (index in stops.indices) stops[index].measureIn(root)
        for (index in 1 until stops.size) {
            val stop = stops[index]
            var at = index
            while (at > 0 && stops[at - 1].top > stop.top) {
                stops[at] = stops[at - 1]
                at -= 1
            }
            stops[at] = stop
        }
    }

    private fun DrawScope.rail(
        line: Brush?,
        x: Float,
        from: Float,
        to: Float,
        width: Float,
    ) {
        if (to <= from) return
        if (line == null) {
            drawRect(rule, Offset(x, from), Size(width, to - from))
        } else {
            drawRect(line, Offset(x, from), Size(width, to - from))
        }
    }

    private fun DrawScope.tick(
        live: Boolean,
        at: Offset,
        width: Float,
    ) {
        val ink = if (live) accent.copy(alpha = 0.7f) else rule
        val made =
            (if (live) liveTick else tick)
                ?: Brush.horizontalGradient(listOf(ink, ink.copy(alpha = 0f)), at.x, at.x + TICK.toPx())
        if (live) liveTick = made else tick = made
        drawRect(made, at, Size(TICK.toPx(), width))
    }

    private fun fadeTo(
        foot: Float,
        over: Float,
    ): Brush {
        val kept = fade
        if (kept != null && fadeFoot == foot) return kept
        return Brush.verticalGradient(listOf(rule, rule.copy(alpha = 0f)), foot - over, foot).also {
            fade = it
            fadeFoot = foot
        }
    }
}

@Composable
internal fun rememberTraceRail(): TraceRail {
    val palette = SikemuxTheme.palette
    return remember(palette) { TraceRail(palette.borderStrong, palette.inkFaint, palette.accent) }
}

// Runs the rail behind the marks within. It starts at the first of them unless it runs on from above, and fades out
// where the work ends unless it runs on below.
internal fun Modifier.traceRail(
    rail: TraceRail,
    fromAbove: Boolean = false,
    below: Boolean = false,
): Modifier = onPlaced { rail.root = it }.drawBehind { with(rail) { draw(fromAbove, below) } }

// Marks a line of the trace `middle` under its top. The newest line of a running turn is `live`.
internal fun Modifier.traceMark(
    rail: TraceRail,
    mark: TraceMark,
    middle: Dp = 0.dp,
    live: Boolean = false,
): Modifier = this then TraceStopElement(rail, mark, middle, live)

private data class TraceStopElement(
    val rail: TraceRail,
    val mark: TraceMark,
    val middle: Dp,
    val live: Boolean,
) : ModifierNodeElement<TraceStopNode>() {
    override fun create() = TraceStopNode(rail, mark, middle, live)

    override fun update(node: TraceStopNode) = node.update(rail, mark, middle, live)

    override fun InspectorInfo.inspectableProperties() {
        name = "traceMark"
    }
}

internal class TraceStopNode(
    private var rail: TraceRail,
    var mark: TraceMark,
    var middle: Dp,
    var live: Boolean,
) : Modifier.Node(), LayoutAwareModifierNode {
    private var coordinates: LayoutCoordinates? = null

    // Under nought until it has been placed.
    var top = -1f
        private set
    var height = 0f
        private set

    override fun onAttach() = rail.add(this)

    override fun onDetach() {
        rail.remove(this)
        coordinates = null
    }

    override fun onPlaced(coordinates: LayoutCoordinates) {
        this.coordinates = coordinates
        rail.moved()
    }

    fun update(
        rail: TraceRail,
        mark: TraceMark,
        middle: Dp,
        live: Boolean,
    ) {
        this.mark = mark
        this.middle = middle
        this.live = live
        if (rail === this.rail) {
            rail.moved()
        } else {
            this.rail.remove(this)
            this.rail = rail
            rail.add(this)
        }
    }

    fun measureIn(root: LayoutCoordinates) {
        val row = coordinates?.takeIf { it.isAttached }
        top = row?.let { root.localPositionOf(it, Offset.Zero).y } ?: -1f
        height = row?.size?.height?.toFloat() ?: 0f
    }
}
