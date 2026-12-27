package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.SubagentCard
import com.nodelike.sikemux.core.SubagentState
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.ShimmerText
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Composable
internal fun TraceSubagentRow(
    card: SubagentCard,
    scope: TraceScope,
    modifier: Modifier = Modifier,
) = TraceSubagentRow(
    sessionId = card.sessionId,
    name = card.name,
    task =
        card.headlineText().ifEmpty {
            if (card.state == SubagentState.RUNNING) card.activityText() else ""
        },
    state = card.state,
    scope = scope,
    modifier = modifier,
)

// A subagent as one line: its mark, name and task, then how it stands. Pressing it opens its own chat.
@Composable
internal fun TraceSubagentRow(
    sessionId: String,
    name: String,
    task: String,
    state: SubagentState,
    scope: TraceScope,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val onOpen = scope.callbacks.onOpenSubagent
    val tap =
        if (onOpen == null) {
            Modifier
        } else {
            Modifier
                .pressFill(pressed, palette.active, radius = 5.dp)
                .clickable(interactionSource = interaction, indication = null, role = Role.Button) {
                    Haptics.tabSwitch()
                    onOpen(sessionId)
                }
        }
    Row(
        horizontalArrangement = Arrangement.spacedBy(TRACE_GAP),
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier.then(tap).fillMaxWidth().heightIn(min = TRACE_ROW_HEIGHT),
    ) {
        Box(contentAlignment = Alignment.CenterStart, modifier = Modifier.width(TRACE_ICON_WIDTH)) {
            SubagentMark(provider = scope.ctx.provider)
        }
        Text(
            text = name,
            style = typography.ui(12.5f, FontWeight.Medium),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.widthIn(max = 140.dp),
        )
        when {
            task.isBlank() -> Spacer(modifier = Modifier.weight(1f))
            state == SubagentState.RUNNING ->
                ShimmerText(
                    text = task,
                    style = typography.ui(12.5f),
                    baseColor = palette.inkDim,
                    highlightColor = palette.ink,
                    modifier = Modifier.weight(1f),
                )
            else ->
                Text(
                    text = task,
                    style = typography.ui(12.5f),
                    color = palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
        }
        Text(
            text = subagentStatusWord(state),
            style = typography.mono(10.5f),
            color = subagentStatusInk(state),
            maxLines = 1,
        )
    }
}

@Composable
internal fun SubagentMark(provider: String) {
    val icon = PhoneIcons.agentMark(provider) ?: PhoneIcons.Agent
    val tint = if (PhoneIcons.isMulticolor(icon.name)) null else SikemuxTheme.palette.secondary
    BrandMark(vector = icon, size = 13.dp, tint = tint)
}
