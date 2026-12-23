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
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineHeightStyle
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.WakeEntry
import com.nodelike.sikemux.core.WorkStretch
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.SikemuxTypography
import com.nodelike.sikemux.haptics.Haptics

private val ICON_WIDTH = 14.dp
private val ENTRY_GAP = 8.dp

// Room for `902ms`, so the kinds of tool before it stand in one column down the trace.
internal val TRACE_TOOK_WIDTH = 32.dp

// The column of the calls' words, cut for the longest in the stretch so what they were about starts on one line.
internal fun traceWordWidth(stretch: WorkStretch): Dp {
    val longest =
        stretch.wakes.orEmpty().maxOfOrNull { wake ->
            wake.entries.orEmpty().maxOfOrNull { entry -> (entry as? WakeEntry.Tool)?.verb?.length ?: 0 } ?: 0
        } ?: 0
    return (longest.coerceIn(4, 9) * 6.9f + 1f).dp
}

// Compose trims the first and last line by default; a trace row keeps its whole 18 line.
private val wholeLine = LineHeightStyle(LineHeightStyle.Alignment.Center, LineHeightStyle.Trim.None)

private fun SikemuxTypography.traceValue(
    sizeSp: Float = 12f,
    weight: FontWeight = FontWeight.Normal,
): TextStyle = ui(sizeSp, weight).copy(lineHeight = 18.sp, lineHeightStyle = wholeLine)

@Composable
internal fun WakeBody(
    entries: List<WakeEntry>,
    rows: List<ChatMessage>,
    word: Dp,
    whole: Boolean,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
    modifier: Modifier = Modifier,
) {
    val tools =
        remember(rows) {
            buildMap {
                for (row in rows) {
                    for (part in row.parts) if (part is ChatPart.Tool) put(part.id, part)
                }
            }
        }
    Column(modifier = modifier.fillMaxWidth()) {
        for (entry in entries) {
            when (entry) {
                is WakeEntry.Thought ->
                    key(entry.partId) { TraceThoughtRow(entry = entry, word = word, whole = whole, ctx = ctx) }
                is WakeEntry.Tool ->
                    key(entry.partId) {
                        TraceToolRow(
                            entry = entry,
                            part = tools[entry.partId],
                            word = word,
                            ctx = ctx,
                            callbacks = callbacks,
                        )
                    }
                is WakeEntry.Subagent -> key(entry.partId) { TraceSubagentRow(entry = entry, word = word) }
                WakeEntry.Unknown, is WakeEntry.Unrecognised -> Unit
            }
        }
    }
}

// A call's line in a wake, as its own row draws it: its icon and word in the colour of what it did, what it was
// about, then the kind of tool it was and how long it took.
@Composable
private fun TraceCallLine(
    icon: ImageVector,
    tint: Color,
    said: String,
    word: Dp,
    kind: String?,
    time: String?,
    modifier: Modifier = Modifier,
    about: @Composable RowScope.() -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(ENTRY_GAP),
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier.fillMaxWidth().heightIn(min = 22.dp),
    ) {
        Box(contentAlignment = Alignment.CenterStart, modifier = Modifier.width(ICON_WIDTH)) {
            BrandMark(vector = icon, size = 12.dp, tint = tint)
        }
        Text(
            text = said,
            style = typography.mono(11.5f),
            color = tint,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.width(word),
        )
        about()
        if (kind != null) {
            Text(text = kind, style = typography.mono(10.5f), color = palette.tertiary, maxLines = 1)
        }
        Text(
            text = time.orEmpty(),
            style = typography.mono(10.5f),
            color = palette.tertiary,
            textAlign = TextAlign.End,
            maxLines = 1,
            modifier = Modifier.widthIn(min = TRACE_TOOK_WIDTH),
        )
    }
}

@Composable
private fun RowScope.TraceAbout(text: String) {
    Text(
        text = text,
        style = SikemuxTheme.typography.mono(11.5f),
        color = SikemuxTheme.palette.secondary,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = Modifier.weight(1f),
    )
}

@Composable
private fun TraceSubagentRow(
    entry: WakeEntry.Subagent,
    word: Dp,
) {
    TraceCallLine(
        icon = PhoneIcons.Agent,
        tint = SikemuxTheme.palette.tertiary,
        said = "agent",
        word = word,
        kind = null,
        time = subagentStatusWord(entry.state),
    ) {
        TraceAbout(text = "${ChatWords.formatHandle(entry.name)} ${entry.task}".trim())
    }
}

// A thought has no icon: its kind starts where a call's icon does, and its words where what a call was about does.
@Composable
private fun TraceThoughtRow(
    entry: WakeEntry.Thought,
    word: Dp,
    whole: Boolean,
    ctx: TranscriptRowContext,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val foldKey = FoldKeys.more(entry.partId)
    val open = whole || ctx.isFoldOpen(foldKey, false)
    var overflows by remember(entry.text) { mutableStateOf(false) }
    val toggles = !whole && (open || overflows)
    val tap =
        if (toggles) {
            Modifier.clickable(interactionSource = null, indication = null, role = Role.Button) {
                Haptics.treeFold(!open)
                ctx.setFold(foldKey, !open)
            }
        } else {
            Modifier
        }
    Row(
        horizontalArrangement = Arrangement.spacedBy(ENTRY_GAP),
        modifier = tap.fillMaxWidth().padding(vertical = 2.dp),
    ) {
        Text(
            text = "thought",
            style = typography.mono(10.5f),
            color = palette.tertiary,
            maxLines = 1,
            modifier = Modifier.width(ICON_WIDTH + ENTRY_GAP + word).alignByBaseline(),
        )
        Text(
            text = entry.text,
            style = typography.traceValue(),
            color = palette.tertiary,
            maxLines = if (open) Int.MAX_VALUE else 2,
            overflow = TextOverflow.Ellipsis,
            onTextLayout = { layout -> if (!open) overflows = layout.hasVisualOverflow },
            modifier = Modifier.weight(1f).alignByBaseline(),
        )
        if (toggles) {
            Text(
                text = if (open) "less" else "more",
                style = typography.traceValue(sizeSp = 11.5f, weight = FontWeight.Medium),
                color = palette.secondary,
                maxLines = 1,
                modifier = Modifier.align(Alignment.Bottom).padding(start = 6.dp),
            )
        }
    }
}

@Composable
private fun TraceToolRow(
    entry: WakeEntry.Tool,
    part: ChatPart.Tool?,
    word: Dp,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
) {
    val palette = SikemuxTheme.palette
    val foldKey = FoldKeys.call(entry.toolCallId)
    val canOpen = entry.hasDetail == true && part?.hasDetail == true
    val open = canOpen && ctx.isFoldOpen(foldKey, false)
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val (icon, tint) = part?.let { toolVisual(it.tool, palette) } ?: (PhoneIcons.Agent to palette.tertiary)
    val kind =
        remember(entry.times, entry.category) {
            listOfNotNull(entry.times?.takeIf { it > 1L }?.let { "×$it" }, entry.category).joinToString(" ")
        }
    val tap =
        if (canOpen) {
            Modifier
                .pressFill(pressed, palette.active, radius = 5.dp)
                .clickable(interactionSource = interaction, indication = null, role = Role.Button) {
                    Haptics.treeFold(!open)
                    ctx.setFold(foldKey, !open)
                }
        } else {
            Modifier
        }
    Column(modifier = Modifier.fillMaxWidth()) {
        TraceCallLine(
            icon = icon,
            tint = tint,
            said = entry.verb,
            word = word,
            kind = kind,
            time = entry.took?.let { ChatWords.duration(it.toDouble()) },
            modifier = tap,
        ) {
            if (part != null) {
                ToolRowTarget(
                    row = part.tool.row,
                    running = part.tool.isRunning,
                    provider = ctx.provider,
                    crew = ctx.crew,
                    onOpenAgent = callbacks.onOpenAgent,
                    modifier = Modifier.weight(1f),
                )
            } else {
                TraceAbout(text = listOfNotNull(entry.target, entry.detail).joinToString(" "))
            }
        }
        if (open) {
            // Under what the call was about, past its icon and word.
            ToolDetailSection(
                part = part,
                command = part.shellCommand?.takeIf { it != part.tool.row.target },
                group = foldKey,
                isFoldOpen = ctx.isFoldOpen,
                setFold = ctx.setFold,
                loadDetail = ctx.loadToolDetail,
                onOpenImage = callbacks.onOpenImage,
                modifier = Modifier.padding(start = ICON_WIDTH + word + ENTRY_GAP * 2, top = 3.dp, bottom = 5.dp),
            )
        }
    }
}
