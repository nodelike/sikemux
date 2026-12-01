package com.nodelike.sikemux.home

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.RemoteAgent
import com.nodelike.sikemux.core.TurnPhase
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.ShimmerText
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

@Composable
fun ChatAgentRow(
    shown: AgentShown,
    nowMs: Long,
    onOpen: () -> Unit,
    modifier: Modifier = Modifier,
    onHold: (() -> Unit)? = null,
    leadName: String? = null,
    projectTag: String? = null,
    hostTag: String? = null,
    foldCount: Int? = null,
    foldOpen: Boolean = true,
    onToggleFold: (() -> Unit)? = null,
    teamNeedsYou: Boolean = false,
    faceMotion: Boolean = true,
) {
    val haptics = LocalHaptics.current
    val snoozed = shown.snoozedUntil != null
    val settled = shown.settledAt != null
    val working = !snoozed && !settled && shown.turn?.state == TurnPhase.WORKING && shown.turn.seen != true

    AgentRowFrame(
        title = shown.title,
        agentName = if (snoozed) null else shown.name,
        leadName = leadName,
        place = projectTag,
        working = working,
        dim = snoozed || settled,
        onClick = {
            haptics.tabSwitch()
            onOpen()
        },
        onLongClick =
            onHold?.let {
                {
                    haptics.longPressMenu()
                    it()
                }
            },
        modifier = modifier,
        mark = {
            AgentFaceMark(
                provider = shown.cli,
                chief = shown.chief == true,
                faded = snoozed || settled,
                face = shown.face,
                turn = shown.turn,
                group = shown.group,
                moves = faceMotion,
            )
        },
        end = { ChatAgentRowEnd(shown, nowMs, hostTag, teamNeedsYou) },
        after = foldAfter(foldCount, foldOpen, onToggleFold),
    )
}

@Composable
private fun ChatAgentRowEnd(
    shown: AgentShown,
    nowMs: Long,
    hostTag: String?,
    teamNeedsYou: Boolean,
) {
    if (hostTag != null) HostTag(name = hostTag)
    val wakeAt = shown.snoozedUntil
    if (wakeAt != null) {
        WakeTime(atMs = wakeAt, nowMs = nowMs)
        return
    }
    if (shown.subagents > 0L) SubagentCount(count = shown.subagents.toInt())
    if (shown.tasks > 0L) ShellCount(count = shown.tasks.toInt())
    shown.line?.let { LinePlace(line = it) }
    if (teamNeedsYou && shown.turn?.state != TurnPhase.NEEDS_YOU) NeedsYouDot()
    TurnMark(turn = shown.turn, nowMs = nowMs)
}

@Composable
fun TerminalAgentRow(
    shown: AgentShown,
    nowMs: Long,
    onOpenTerminals: () -> Unit,
    modifier: Modifier = Modifier,
    onHold: (() -> Unit)? = null,
    leadName: String? = null,
    projectTag: String? = null,
    hostTag: String? = null,
    foldCount: Int? = null,
    foldOpen: Boolean = true,
    onToggleFold: (() -> Unit)? = null,
    teamNeedsYou: Boolean = false,
    faceMotion: Boolean = true,
) {
    val haptics = LocalHaptics.current
    val snoozed = shown.snoozedUntil != null
    val settled = shown.settledAt != null
    val working = !snoozed && !settled && shown.turn?.state == TurnPhase.WORKING && shown.turn.seen != true

    AgentRowFrame(
        title = shown.title,
        agentName = if (snoozed) null else shown.name,
        leadName = leadName,
        place = projectTag,
        working = working,
        dim = snoozed || settled,
        onClick = {
            haptics.tabSwitch()
            onOpenTerminals()
        },
        onLongClick =
            onHold?.let {
                {
                    haptics.longPressMenu()
                    it()
                }
            },
        modifier = modifier,
        mark = {
            AgentFaceMark(
                provider = shown.cli,
                chief = shown.chief == true,
                faded = snoozed || settled,
                face = shown.face,
                turn = shown.turn,
                group = shown.group,
                moves = faceMotion,
            )
        },
        end = {
            if (hostTag != null) HostTag(name = hostTag)
            val wakeAt = shown.snoozedUntil
            if (wakeAt != null) {
                WakeTime(atMs = wakeAt, nowMs = nowMs)
            } else {
                if (teamNeedsYou && shown.turn?.state != TurnPhase.NEEDS_YOU) NeedsYouDot()
                TurnMark(turn = shown.turn, nowMs = nowMs)
            }
        },
        after = foldAfter(foldCount, foldOpen, onToggleFold),
    )
}

@Composable
fun WorkerAgentRow(
    worker: RemoteAgent,
    nowMs: Long,
    paired: Boolean,
    showHostTag: Boolean,
    onOpenChat: (core: String, agentId: String) -> Unit,
    modifier: Modifier = Modifier,
    leadName: String? = null,
    projectTag: String? = null,
    foldCount: Int? = null,
    foldOpen: Boolean = true,
    onToggleFold: (() -> Unit)? = null,
    faceMotion: Boolean = true,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    var told by remember(worker.agentId) { mutableStateOf(false) }

    val working = worker.reachable && worker.turn?.state == TurnPhase.WORKING && worker.turn.seen != true
    val who = worker.name?.let(::atHandle) ?: worker.title
    val hostNote = if (worker.reachable) worker.host else "${worker.host} · out of reach"

    Column(modifier = modifier.fillMaxWidth()) {
        AgentRowFrame(
            title = if (worker.titled == true) worker.title else null,
            agentName = worker.name,
            leadName = leadName,
            place = projectTag,
            subtitle = if (showHostTag) hostNote else null,
            working = working,
            dim = !worker.reachable,
            onClick = {
                haptics.tabSwitch()
                if (paired) {
                    onOpenChat(worker.hostId, worker.agentId)
                } else {
                    told = !told
                }
            },
            onLongClick = null,
            mark = {
                AgentFaceMark(
                    provider = worker.cli,
                    chief = worker.chief == true,
                    faded = !worker.reachable,
                    face = worker.face,
                    turn = worker.turn,
                    group = worker.group,
                    moves = faceMotion,
                )
            },
            end = {
                if (worker.reachable) {
                    if (worker.subagents > 0L) SubagentCount(count = worker.subagents.toInt())
                    if (worker.tasks > 0L) ShellCount(count = worker.tasks.toInt())
                    worker.line?.let { LinePlace(line = it) }
                    TurnMark(turn = worker.turn, nowMs = nowMs)
                }
            },
            after = foldAfter(foldCount, foldOpen, onToggleFold),
        )
        if (told && !paired) {
            Text(
                text = "$who runs on ${worker.host}. Pair this phone with ${worker.host} to open its chat.",
                style = typography.ui(12.5f),
                color = palette.tertiary,
                modifier = Modifier.padding(start = 38.dp, end = SikemuxSpace.s2, bottom = SikemuxSpace.s2),
            )
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun AgentRowFrame(
    title: String?,
    agentName: String?,
    leadName: String?,
    working: Boolean,
    dim: Boolean,
    onClick: () -> Unit,
    onLongClick: (() -> Unit)?,
    mark: @Composable () -> Unit,
    end: @Composable () -> Unit,
    modifier: Modifier = Modifier,
    place: String? = null,
    subtitle: String? = null,
    after: (@Composable () -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()

    val handle = agentName?.takeIf { it.isNotBlank() }?.let(::atHandle)
    val primaryLabel = title?.takeIf { it.isNotBlank() } ?: handle.orEmpty()
    val trailingName = if (title != null && title.isNotBlank()) handle else null
    val shape = RoundedCornerShape(SikemuxRadius.rowPress)

    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier.fillMaxWidth(),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .weight(1f)
                    .defaultMinSize(minHeight = if (subtitle == null && place == null) 38.dp else 44.dp)
                    .clip(shape)
                    .background(if (pressed) palette.active else Color.Transparent)
                    .combinedClickable(
                        interactionSource = interaction,
                        indication = null,
                        onClick = onClick,
                        onLongClick = onLongClick,
                    )
                    .padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1h),
        ) {
            Box(contentAlignment = Alignment.Center, modifier = Modifier.size(20.dp)) {
                mark()
            }
            Column(
                verticalArrangement = Arrangement.spacedBy(1.dp),
                modifier = Modifier.weight(1f),
            ) {
                if (working) {
                    ShimmerText(
                        text = primaryLabel,
                        style = typography.rowCompact,
                        baseColor = palette.inkDim,
                        highlightColor = palette.ink,
                    )
                } else {
                    Text(
                        text = primaryLabel,
                        style = typography.rowCompact,
                        color = if (dim) palette.tertiary else palette.ink,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                if (place != null) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        BrandMark(vector = PhoneIcons.Folder, size = 11.dp, tint = palette.live)
                        Text(
                            text = if (subtitle != null) "$place · $subtitle" else place,
                            style = typography.ui(11.5f),
                            color = palette.tertiary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                } else if (subtitle != null) {
                    Text(
                        text = subtitle,
                        style = typography.ui(12f),
                        color = palette.tertiary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (leadName != null) {
                    Text(
                        text = "${atHandle(leadName)} ›",
                        style = typography.ui(11.5f),
                        color = palette.tertiary,
                        maxLines = 1,
                    )
                }
                if (trailingName != null) {
                    Text(
                        text = trailingName,
                        style = typography.ui(11.5f),
                        color = palette.tertiary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.widthIn(max = 110.dp),
                    )
                }
                end()
            }
        }
        if (after != null) {
            Box(modifier = Modifier.padding(end = SikemuxSpace.s2)) {
                after()
            }
        }
    }
}

private fun foldAfter(
    foldCount: Int?,
    foldOpen: Boolean,
    onToggleFold: (() -> Unit)?,
): (@Composable () -> Unit)? =
    if (foldCount != null && foldCount > 0 && onToggleFold != null) {
        { TreeFoldButton(count = foldCount, open = foldOpen, onToggle = onToggleFold) }
    } else {
        null
    }

fun atHandle(raw: String): String = if (raw.startsWith("@")) raw else "@$raw"
