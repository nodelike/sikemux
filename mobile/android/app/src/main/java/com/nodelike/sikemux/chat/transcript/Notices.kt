package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AccountMove
import com.nodelike.sikemux.core.AgentFace
import com.nodelike.sikemux.core.AgentNotice
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ContextHandoff
import com.nodelike.sikemux.core.MoveReason
import com.nodelike.sikemux.core.NoticeSeverity
import com.nodelike.sikemux.core.NoticeState
import com.nodelike.sikemux.core.TaskNotice
import com.nodelike.sikemux.core.TeamLine
import com.nodelike.sikemux.design.AgentBuddyMark
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.BuddyFace
import com.nodelike.sikemux.design.BuddyState
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.mixedWith
import com.nodelike.sikemux.haptics.Haptics
import kotlin.math.roundToInt

@Composable
fun WorkSummaryRow(
    tookMs: Long?,
    calls: Long,
    thought: Boolean,
    open: Boolean,
    provider: String,
    chief: Boolean,
    onToggle: () -> Unit,
    modifier: Modifier = Modifier,
    face: AgentFace? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val ink = palette.ink.mixedWith(palette.inkDim, 0.6f)
    val worked = ChatWords.worked(tookMs, thought)
    Column(modifier = modifier.fillMaxWidth().padding(top = 8.dp, bottom = 4.dp)) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .height(24.dp)
                    .clickable {
                        Haptics.treeFold(!open)
                        onToggle()
                    },
        ) {
            AgentMarkIcon(provider = provider, chief = chief, sizeDp = 17f, face = face)
            Text(text = worked, style = typography.ui(12.5f), color = ink)
            if (calls > 0L) {
                Text(text = "·", style = typography.ui(12.5f), color = ink)
                Text(text = ChatWords.calls(calls.toInt()), style = typography.ui(12.5f), color = ink)
            }
            BrandMark(
                vector = PhoneIcons.Chevron,
                size = 10.dp,
                tint = ink.copy(alpha = 0.7f),
                modifier = Modifier.rotate(if (open) 90f else 0f),
            )
        }
        Hairline(color = palette.ink.copy(alpha = 0.14f), modifier = Modifier.padding(top = 4.dp))
    }
}

@Composable
fun TeamFoldLineRow(
    line: TeamLine,
    open: Boolean,
    all: Boolean,
    onToggle: () -> Unit,
    onShowAll: () -> Unit,
    modifier: Modifier = Modifier,
    crew: TranscriptCrew = TranscriptCrew.Empty,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val countLabel = if (line.messages == 1L) "1 message" else "${line.messages} messages"
    val said = line.latest?.let { "${ChatWords.formatHandle(it.name)}: ${it.text}" }.orEmpty()
    Column(modifier = modifier.fillMaxWidth().padding(top = 6.dp, bottom = 2.dp)) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .height(28.dp)
                    .clickable {
                        Haptics.treeFold(!open)
                        onToggle()
                    },
        ) {
            BrandMark(
                vector = PhoneIcons.Chevron,
                size = 10.dp,
                tint = palette.inkDim,
                modifier = Modifier.rotate(if (open) 90f else 0f),
            )
            Row(horizontalArrangement = Arrangement.spacedBy(2.dp), verticalAlignment = Alignment.CenterVertically) {
                line.agents.forEach { agent ->
                    val known = crew.agent(agent.agentId)
                    AgentMarkIcon(
                        provider = agent.cli,
                        chief = known?.chief == true,
                        sizeDp = 15f,
                        face = known?.face,
                    )
                }
                if (line.more > 0L) {
                    Text(text = "+${line.more}", style = typography.ui(11f), color = palette.inkDim)
                }
            }
            Text(text = countLabel, style = typography.ui(12.5f, FontWeight.SemiBold), color = palette.ink)
            Text(
                text = said,
                style = typography.ui(12.5f),
                color = palette.inkDim,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            line.took?.let { tookMs ->
                Text(text = formatRunTook(tookMs), style = typography.ui(12f), color = palette.inkDim)
            }
        }
        if (open && !all && line.earlier > 0L) {
            Text(
                text = "Show ${line.earlier} earlier",
                style = typography.ui(12f),
                color = palette.inkDim,
                modifier =
                    Modifier
                        .padding(start = 18.dp, top = 4.dp)
                        .clickable(onClick = onShowAll),
            )
        }
    }
}

private fun formatRunTook(ms: Long): String {
    if (ms < 60_000L) return ChatWords.duration(ms.toDouble())
    val mins = (ms / 60_000.0).roundToInt()
    return if (mins < 60) "${mins}m" else "${mins / 60}h ${mins % 60}m"
}

@Composable
fun AgentMarkIcon(
    provider: String,
    chief: Boolean,
    sizeDp: Float,
    modifier: Modifier = Modifier,
    face: AgentFace? = null,
    state: BuddyState = BuddyState.Idle,
    moves: Boolean = false,
) {
    val buddy = face?.let { BuddyFace(it.pack, it.shape, it.color.toInt(), it.box) }
    AgentBuddyMark(
        provider = provider,
        face = buddy,
        modifier = modifier,
        chief = chief,
        state = state,
        moves = moves,
        size = sizeDp.dp,
    )
}

@Composable
fun TaskNoticeRow(
    notice: TaskNotice,
    open: Boolean,
    onToggle: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val summary = notice.summary?.trim()?.takeIf { it.isNotEmpty() }
    val failed = notice.state == NoticeState.FAILED
    val word =
        when (notice.state) {
            NoticeState.COMPLETED -> "completed"
            NoticeState.FAILED -> "failed"
            NoticeState.STOPPED -> "stopped"
            NoticeState.UNKNOWN -> notice.state.wire
        }
    Column(
        modifier =
            Modifier
                .fillMaxWidth()
                .then(if (summary != null) Modifier.clickable(onClick = onToggle) else Modifier)
                .padding(start = 12.dp, top = 4.dp, bottom = 4.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
            BrandMark(
                vector = if (notice.taskType == "workflow") PhoneIcons.Workflow else PhoneIcons.Timer,
                size = 12.dp,
                tint = palette.inkDim,
            )
            Text(text = notice.name, style = typography.mono(12f), color = palette.ink, maxLines = 1)
            Text(text = word, style = typography.ui(12.5f), color = if (failed) palette.danger else palette.inkDim)
            if (summary != null && !open) {
                Text(
                    text = summary,
                    style = typography.ui(12.5f),
                    color = palette.inkDim,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        if (summary != null && open) {
            Text(
                text = summary,
                style = typography.ui(12.5f),
                color = palette.inkDim,
                modifier = Modifier.padding(start = 20.dp, top = 2.dp),
            )
        }
    }
}

@Composable
fun AgentNoticeRow(notice: AgentNotice) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val tint =
        when (notice.severity) {
            NoticeSeverity.ERROR -> palette.danger
            NoticeSeverity.WARNING -> palette.warn
            else -> palette.inkDim
        }
    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(start = 12.dp, top = 4.dp, bottom = 4.dp),
    ) {
        BrandMark(
            vector = if (notice.severity == NoticeSeverity.INFO) PhoneIcons.Inbox else PhoneIcons.Warning,
            size = 12.dp,
            tint = tint,
        )
        Text(
            text = notice.title,
            style = typography.ui(12.5f),
            color = if (notice.severity == NoticeSeverity.ERROR) tint else palette.inkDim,
        )
        notice.description?.let { desc ->
            Text(
                text = desc,
                style = typography.ui(12.5f),
                color = palette.inkDim,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
fun AccountMoveRow(move: AccountMove) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val why = if (move.reason == MoveReason.LIMIT) move.from?.let { "$it reached its usage limit" } else null
    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(start = 12.dp, top = 4.dp, bottom = 4.dp),
    ) {
        BrandMark(vector = PhoneIcons.User, size = 12.dp, tint = palette.inkDim)
        Text(text = "Moved to", style = typography.ui(12.5f), color = palette.inkDim)
        Text(text = move.label, style = typography.ui(12.5f), color = palette.ink, maxLines = 1)
        if (why != null) {
            Text(
                text = why,
                style = typography.ui(12.5f),
                color = palette.inkDim,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
fun ContextHandoffRow(handoff: ContextHandoff) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(vertical = 6.dp),
    ) {
        Box(modifier = Modifier.weight(1f).height(1.dp).background(palette.border))
        BrandMark(vector = PhoneIcons.Swap, size = 12.dp, tint = palette.inkFaint)
        Text(text = "Context handoff", style = typography.ui(12f), color = palette.inkFaint)
        Text(
            text = handoff.from.model ?: handoff.from.agent,
            style = typography.ui(12f),
            color = palette.inkDim,
            maxLines = 1,
        )
        Text(text = "→", style = typography.ui(12f), color = palette.inkFaint)
        Text(
            text = handoff.to.model ?: handoff.to.agent,
            style = typography.ui(12f),
            color = palette.inkDim,
            maxLines = 1,
        )
        Box(modifier = Modifier.weight(1f).height(1.dp).background(palette.border))
    }
}

@Composable
fun SmartPickBanner(
    move: AccountMove,
    provider: String,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp),
        modifier = modifier.fillMaxWidth().padding(top = 40.dp, start = 16.dp, end = 16.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(7.dp), verticalAlignment = Alignment.CenterVertically) {
            AgentMarkIcon(provider = provider, chief = false, sizeDp = 12f)
            Text(text = move.label, style = typography.ui(12.5f, FontWeight.Medium), color = palette.ink)
            Text(text = "SMART PICK", style = typography.section, color = palette.tertiary)
        }
        move.placed?.let { placed ->
            Text(text = placed, style = typography.ui(12f), color = palette.inkFaint)
        }
    }
}

@Composable
fun LeftOutRow(
    message: ChatMessage,
    shown: Boolean,
    hasRestoredTree: Boolean,
    onToggle: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val count = remember(message.leftOut) { message.leftOut.orEmpty().sumOf { it.sentences.toInt() } }
    if (count <= 0) return
    val text = if (count == 1) "1 sentence with no source left out" else "$count sentences with no source left out"
    Column(verticalArrangement = Arrangement.spacedBy(4.dp), modifier = Modifier.padding(top = 6.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(text = text, style = typography.ui(12.5f), color = palette.tertiary)
            Text(text = "·", style = typography.ui(12.5f), color = palette.tertiary)
            Text(
                text = if (shown) "Hide" else "Show",
                style = typography.ui(12.5f, FontWeight.Medium),
                color = palette.secondary,
                modifier = Modifier.clickable(onClick = onToggle),
            )
        }
        if (shown && !hasRestoredTree) {
            message.leftOut.orEmpty().forEach { item ->
                Text(text = item.text.trim(), style = typography.ui(14.5f), color = palette.tertiary)
            }
        }
    }
}
