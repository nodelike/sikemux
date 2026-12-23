package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.WakeCause
import com.nodelike.sikemux.core.WakeCauseKind
import com.nodelike.sikemux.core.WakeEntry
import com.nodelike.sikemux.core.WorkStretch
import com.nodelike.sikemux.core.WorkWake
import com.nodelike.sikemux.core.normalized
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

// As wide as the mark on the line a stretch folds behind, so the spine drops from it.
internal val TRACE_NODE_WIDTH = 17.dp
private val SPINE_TOP = 12.dp
private val SPINE_BOTTOM = 16.dp

@Composable
internal fun WorkTrace(
    stretch: WorkStretch,
    rows: List<ChatMessage>,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
    modifier: Modifier = Modifier,
) {
    val spine = SikemuxTheme.palette.borderStrong
    val detail = ctx.detail.normalized()
    val word = remember(stretch) { traceWordWidth(stretch) }
    Column(
        verticalArrangement = Arrangement.spacedBy(9.dp),
        modifier =
            modifier
                .fillMaxWidth()
                .drawBehind {
                    val x = (TRACE_NODE_WIDTH / 2).toPx()
                    val top = SPINE_TOP.toPx()
                    val bottom = size.height - SPINE_BOTTOM.toPx()
                    if (bottom > top) {
                        drawLine(
                            color = spine,
                            start = Offset(x, top),
                            end = Offset(x, bottom),
                            strokeWidth = 1.dp.toPx(),
                        )
                    }
                }
                .padding(top = 4.dp, bottom = 10.dp),
    ) {
        stretch.wakes.orEmpty().forEach { wake ->
            key(wake.id) {
                WakeBlock(wake = wake, rows = rows, word = word, detail = detail, ctx = ctx, callbacks = callbacks)
            }
        }
    }
}

@Composable
private fun WakeBlock(
    wake: WorkWake,
    rows: List<ChatMessage>,
    word: Dp,
    detail: ChatDetail,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
) {
    val foldKey = FoldKeys.wake(wake.id)
    val folds = detail == ChatDetail.COMPACT
    val open = !folds || ctx.isFoldOpen(foldKey, false)
    val entries = wake.entries.orEmpty()
    Column(verticalArrangement = Arrangement.spacedBy(3.dp), modifier = Modifier.fillMaxWidth()) {
        WakeHeader(
            wake = wake,
            crew = ctx.crew,
            open = open,
            onToggle =
                if (folds && entries.isNotEmpty()) {
                    {
                        Haptics.treeFold(!open)
                        ctx.setFold(foldKey, !open)
                    }
                } else {
                    null
                },
        )
        if (open && entries.isNotEmpty()) {
            WakeBody(
                entries = entries,
                rows = rows,
                word = word,
                whole = detail == ChatDetail.FULL,
                ctx = ctx,
                callbacks = callbacks,
                modifier = Modifier.padding(start = TRACE_NODE_WIDTH + 8.dp),
            )
        }
    }
}

@Composable
private fun WakeHeader(
    wake: WorkWake,
    crew: TranscriptCrew,
    open: Boolean,
    onToggle: (() -> Unit)?,
) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val causes = wake.causes.orEmpty()
    val toggle =
        if (onToggle == null) {
            Modifier
        } else {
            Modifier
                .pressFill(pressed, SikemuxTheme.palette.active)
                .clickable(interactionSource = interaction, indication = null, role = Role.Button, onClick = onToggle)
                .semantics { stateDescription = if (open) "expanded" else "collapsed" }
        }
    Column(verticalArrangement = Arrangement.spacedBy(3.dp), modifier = Modifier.fillMaxWidth().then(toggle)) {
        if (causes.isEmpty()) {
            WakeCauseLine(cause = null, crew = crew, meta = wake)
        } else {
            causes.forEachIndexed { index, cause ->
                WakeCauseLine(cause = cause, crew = crew, meta = wake.takeIf { index == causes.lastIndex })
            }
        }
    }
}

@Composable
private fun WakeCauseLine(
    cause: WakeCause?,
    crew: TranscriptCrew,
    meta: WorkWake?,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val known = cause?.takeIf { it.kind != WakeCauseKind.UNKNOWN }
    val sender = known?.takeIf { it.kind != WakeCauseKind.TRIGGER }?.name
    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().heightIn(min = 20.dp),
    ) {
        // Painted with the transcript's own surface so the one spine reads as broken at each wake.
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier.size(width = TRACE_NODE_WIDTH, height = 18.dp).background(palette.ground),
        ) {
            if (known == null) WakeDot() else WakeMark(cause = known, crew = crew)
        }
        Row(
            horizontalArrangement = Arrangement.spacedBy(5.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.weight(1f),
        ) {
            if (!sender.isNullOrBlank()) {
                Text(
                    text = ChatWords.formatHandle(sender),
                    style = typography.ui(12.5f),
                    color = palette.tertiary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.widthIn(max = 120.dp),
                )
            }
            Text(
                text = known?.title?.takeIf { it.isNotBlank() } ?: "Background wake",
                style = typography.ui(12.5f, FontWeight.Medium),
                color = palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
        }
        if (meta != null) WakeMeta(meta)
    }
}

@Composable
private fun WakeMark(
    cause: WakeCause,
    crew: TranscriptCrew,
) {
    when (cause.kind) {
        WakeCauseKind.TRIGGER ->
            BrandMark(vector = PhoneIcons.Timer, size = 12.5.dp, tint = SikemuxTheme.palette.cmd)
        WakeCauseKind.MAIL -> {
            val sender = crew.agent(cause.agentId)
            AgentMarkIcon(
                provider = cause.cli?.takeIf { it.isNotBlank() } ?: sender?.provider.orEmpty(),
                chief = sender?.chief == true,
                sizeDp = 12.5f,
                face = sender?.face,
                agentId = cause.agentId,
                name = cause.name,
            )
        }
        WakeCauseKind.SIKEMUX -> AgentMarkIcon(provider = "sikemux", chief = false, sizeDp = 12.5f)
        WakeCauseKind.UNKNOWN -> WakeDot()
    }
}

@Composable
private fun WakeDot() {
    Box(modifier = Modifier.size(5.dp).clip(CircleShape).background(SikemuxTheme.palette.inkFaint))
}

@Composable
private fun WakeMeta(wake: WorkWake) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
        if (wake.replied == true) {
            Text(
                text = "replied",
                style = typography.ui(11.5f, FontWeight.Medium),
                color = palette.secondary,
                maxLines = 1,
            )
        }
        wake.at?.let { at ->
            Text(
                text = ChatWords.timeOfDay(at),
                style = typography.mono(10.5f),
                color = palette.inkFaint,
                maxLines = 1,
            )
        }
        wake.took?.let { took ->
            Text(
                text = ChatWords.duration(took.toDouble()),
                style = typography.mono(10.5f),
                color = palette.tertiary,
                textAlign = TextAlign.End,
                maxLines = 1,
                modifier = Modifier.widthIn(min = TRACE_TOOK_WIDTH),
            )
        }
    }
}

internal fun WorkStretch.wakeHolding(partId: String): WorkWake? =
    wakes.orEmpty().firstOrNull { wake ->
        wake.entries.orEmpty().any { entry ->
            when (entry) {
                is WakeEntry.Thought -> entry.partId == partId
                is WakeEntry.Tool -> entry.partId == partId
                is WakeEntry.Subagent -> entry.partId == partId
                else -> false
            }
        }
    }
