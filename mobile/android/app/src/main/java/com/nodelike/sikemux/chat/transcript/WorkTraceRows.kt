package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ToolStatus
import com.nodelike.sikemux.core.WakeEntry
import com.nodelike.sikemux.core.WhyChip
import com.nodelike.sikemux.core.normalized
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

internal val TRACE_ICON_WIDTH = 14.dp
internal val TRACE_GAP = 8.dp
internal val TRACE_ROW_HEIGHT = 32.dp

// Where a call's words start, past its icon.
internal val TRACE_WORDS_START = TRACE_ICON_WIDTH + TRACE_GAP

// Room for `2m 12s`, so every time down the trace stands in one column.
internal val TRACE_TOOK_WIDTH = 38.dp

// The space between the line's mark, which the rail drops from, and what hangs off it.
internal val TRACE_RAIL_GAP = 8.dp
internal val TRACE_INSET = TRACE_NODE_WIDTH + TRACE_RAIL_GAP

// Nothing in a trace or on its line says how long it took until that is a second.
internal const val SHORTEST_TIME_MS = 1_000L

// How wide the column of the calls' verbs is, cut for the longest of them.
internal fun verbWidth(chars: Int): Dp = (verbChars(chars) * 6.9f + 1f).dp

@Immutable
internal data class TraceScope(
    val ctx: TranscriptRowContext,
    val callbacks: MessageRowCallbacks,
    val mdCallbacks: MarkdownCallbacks,
    val crew: TranscriptCrew,
    val whyChips: List<WhyChip>,
    val verb: Dp,
)

// How far under a line's top its mark stands.
private val CALL_MIDDLE = TRACE_ROW_HEIGHT / 2
private val THOUGHT_MIDDLE = 14.dp
private val PROSE_MIDDLE = 12.dp

// Room over a thought that comes after something, so it reads with the calls it leads to.
private val THOUGHT_ABOVE = 5.dp

private fun Modifier.thoughtMark(
    rail: TraceRail,
    first: Boolean,
    live: Boolean = false,
): Modifier = padding(top = if (first) 0.dp else THOUGHT_ABOVE).traceMark(rail, TraceMark.DOT, THOUGHT_MIDDLE, live)

// A run of a turn's work, one line to each thing, hung off the rail.
@Composable
internal fun TraceGroup(
    group: PartGroup.Trace,
    live: Boolean,
    scope: TraceScope,
    fromAbove: Boolean,
    below: Boolean,
    single: @Composable (ChatPart) -> Unit,
) {
    val rail = rememberTraceRail()
    val whole = scope.ctx.detail.normalized() == ChatDetail.FULL
    Column(modifier = Modifier.fillMaxWidth().traceRail(rail, fromAbove, below).padding(start = TRACE_INSET)) {
        group.parts.forEachIndexed { index, part ->
            key(part.partId) {
                val last = live && index == group.parts.lastIndex
                val tick = Modifier.traceMark(rail, TraceMark.TICK, CALL_MIDDLE, last)
                when (part) {
                    is ChatPart.Tool -> TraceCallRow(part = part, scope = scope, modifier = tick)
                    is ChatPart.Thought ->
                        TraceThoughtRow(
                            partId = part.id,
                            text = part.text,
                            tree = part.md,
                            last = last,
                            whole = whole,
                            scope = scope,
                            modifier = Modifier.thoughtMark(rail, first = index == 0, live = last),
                        )
                    is ChatPart.Subagent -> TraceSubagentRow(card = part.subagent, scope = scope, modifier = tick)
                    is ChatPart.Text ->
                        Box(modifier = Modifier.traceMark(rail, TraceMark.TICK, PROSE_MIDDLE, last)) { single(part) }
                    else -> Box(modifier = tick) { single(part) }
                }
            }
        }
    }
}

@Composable
internal fun WakeBody(
    entries: List<WakeEntry>,
    rows: List<ChatMessage>,
    whole: Boolean,
    scope: TraceScope,
    rail: TraceRail,
    modifier: Modifier = Modifier,
) {
    val parts = remember(rows) { rows.flatMap { it.parts }.associateBy { it.partId } }
    val tick = Modifier.traceMark(rail, TraceMark.TICK, CALL_MIDDLE)
    Column(modifier = modifier.fillMaxWidth()) {
        entries.forEachIndexed { index, entry ->
            when (entry) {
                is WakeEntry.Thought ->
                    key(entry.partId) {
                        val part = parts[entry.partId] as? ChatPart.Thought
                        TraceThoughtRow(
                            partId = entry.partId,
                            text = part?.text ?: entry.text,
                            tree = part?.md,
                            last = false,
                            whole = whole,
                            scope = scope,
                            modifier = Modifier.thoughtMark(rail, first = index == 0),
                        )
                    }
                is WakeEntry.Tool ->
                    key(entry.partId) {
                        val part = parts[entry.partId] as? ChatPart.Tool
                        if (part == null) WakeCallLine(entry, scope, tick) else TraceCallRow(part, scope, tick, entry)
                    }
                is WakeEntry.Subagent ->
                    key(entry.partId) {
                        TraceSubagentRow(entry.sessionId, entry.name, entry.task, entry.state, scope, tick)
                    }
                WakeEntry.Unknown, is WakeEntry.Unrecognised -> Unit
            }
        }
    }
}

// One call as a line, opening onto what it has to show. A wake says it in the core's words for it; elsewhere it goes
// by its own.
@Composable
internal fun TraceCallRow(
    part: ChatPart.Tool,
    scope: TraceScope,
    modifier: Modifier = Modifier,
    wake: WakeEntry.Tool? = null,
    opens: Boolean = part.hasDetail,
) {
    val palette = SikemuxTheme.palette
    val ctx = scope.ctx
    val tool = part.tool
    val row = tool.row
    val foldKey = FoldKeys.call(tool.toolCallId)
    val open = opens && ctx.isFoldOpen(foldKey, false)
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val (icon, tint) = toolVisual(tool, palette)
    val stopped = tool.status == ToolStatus.CANCELLED
    val verb = wake?.verb ?: ChatWords.toolKind(tool)
    val time = if (stopped) "stopped" else took(wake?.took ?: part.tookMs())
    val said =
        remember(tool, verb, time) {
            val kind = wake?.category ?: row.family?.wire ?: row.plugin ?: row.server
            val end = if (tool.status == ToolStatus.FAILED) "failed" else time
            listOfNotNull(kind, "$verb ${row.target}".trim(), end).joinToString(", ")
        }
    val tap =
        if (opens) {
            Modifier
                .pressFill(pressed, palette.active, radius = 5.dp)
                .clickable(interactionSource = interaction, indication = null, role = Role.Button) {
                    Haptics.treeFold(!open)
                    ctx.setFold(foldKey, !open)
                }
                .semantics { stateDescription = if (open) "expanded" else "collapsed" }
        } else {
            Modifier
        }
    Column(modifier = modifier.fillMaxWidth().alpha(if (stopped) 0.6f else 1f)) {
        TraceCallLine(icon = icon, tint = tint, verb = verb, width = scope.verb, said = said, modifier = tap, end = {
            part.diff?.let { DiffCountsText(adds = it.adds, dels = it.dels) }
            TraceTimes(times = wake?.times ?: row.times)
            // While the turn waits for the person, an unfinished call's clock would outrun the turn's own.
            TraceTime(time = time, runningSince = part.startedAt.takeIf { tool.isRunning && !ctx.waiting })
        }) {
            ToolRowTarget(
                row = row,
                running = tool.isRunning,
                provider = ctx.provider,
                crew = scope.crew,
                onOpenAgent = scope.callbacks.onOpenAgent,
                modifier = Modifier.weight(1f),
            )
        }
        if (open) {
            ToolDetailSection(
                part = part,
                command = part.shellCommand?.takeIf { it != row.target },
                group = foldKey,
                isFoldOpen = ctx.isFoldOpen,
                setFold = ctx.setFold,
                loadDetail = ctx.loadToolDetail,
                onOpenImage = scope.callbacks.onOpenImage,
                modifier = Modifier.padding(start = TRACE_WORDS_START, top = 3.dp, bottom = 5.dp),
            )
        }
    }
}

// A wake's call whose own row this phone has not been sent: its words, with nothing to open.
@Composable
private fun WakeCallLine(
    entry: WakeEntry.Tool,
    scope: TraceScope,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val about = listOfNotNull(entry.target, entry.detail).joinToString(" ")
    val time = took(entry.took)
    TraceCallLine(
        icon = PhoneIcons.Agent,
        tint = palette.tertiary,
        verb = entry.verb,
        width = scope.verb,
        said = listOfNotNull(entry.category, "${entry.verb} $about", time).joinToString(", "),
        modifier = modifier,
        end = {
            TraceTimes(times = entry.times)
            TraceTime(time = time, runningSince = null)
        },
    ) {
        Text(
            text = about,
            style = SikemuxTheme.typography.mono(11.5f),
            color = palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
    }
}

@Composable
private fun TraceCallLine(
    icon: ImageVector,
    tint: Color,
    verb: String,
    width: Dp,
    said: String,
    modifier: Modifier = Modifier,
    end: @Composable RowScope.() -> Unit,
    about: @Composable RowScope.() -> Unit,
) {
    Row(
        horizontalArrangement = Arrangement.spacedBy(TRACE_GAP),
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier.fillMaxWidth().heightIn(min = TRACE_ROW_HEIGHT),
    ) {
        Box(
            contentAlignment = Alignment.CenterStart,
            modifier = Modifier.width(TRACE_ICON_WIDTH).semantics { contentDescription = said },
        ) {
            BrandMark(vector = icon, size = 13.dp, tint = tint)
        }
        Text(
            text = verb,
            style = SikemuxTheme.typography.mono(11.5f),
            color = tint,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.width(width).clearAndSetSemantics {},
        )
        about()
        end()
    }
}

@Composable
private fun TraceTimes(times: Long?) {
    if (times == null || times <= 1L) return
    Text(
        text = "×$times",
        style = SikemuxTheme.typography.mono(10.5f),
        color = SikemuxTheme.palette.tertiary,
        maxLines = 1,
    )
}

@Composable
private fun TraceTime(
    time: String?,
    runningSince: Long?,
) {
    val style = SikemuxTheme.typography.mono(10.5f)
    val ink = SikemuxTheme.palette.tertiary
    Box(contentAlignment = Alignment.CenterEnd, modifier = Modifier.widthIn(min = TRACE_TOOK_WIDTH)) {
        if (runningSince != null) {
            LiveElapsedSeconds(sinceMs = runningSince, color = ink, style = style)
        } else if (time != null) {
            Text(text = time, style = style, color = ink, textAlign = TextAlign.End, maxLines = 1)
        }
    }
}

private fun ChatPart.Tool.tookMs(): Long? = startedAt?.let { start -> endedAt?.let { it - start } }

private fun took(ms: Long?): String? = ms?.takeIf { it >= SHORTEST_TIME_MS }?.let { ChatWords.duration(it.toDouble()) }
