package com.nodelike.sikemux.home

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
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
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.HostCalls
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.OpenChiefParams
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.TurnPhase
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.ShimmerText
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.WorkingSquares
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

const val CHIEF_HANDLE = "@Chief"
const val CHIEF_ROLE = "Chief of staff"
private const val CHIEF_OFFLINE_MSG = "Not connected to this host yet, so its chief can't open."

@OptIn(ExperimentalFoundationApi::class)
@Composable
fun ChiefRow(
    core: String,
    project: ProjectInfo,
    shown: AgentShown?,
    mixed: Boolean,
    nowMs: Long,
    hub: Hub,
    onOpenChat: (core: String, agentId: String) -> Unit,
    modifier: Modifier = Modifier,
    foldCount: Int? = null,
    foldOpen: Boolean = true,
    onToggleFold: (() -> Unit)? = null,
    teamNeedsYou: Boolean = false,
    hostTag: String? = null,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()

    var opening by remember(core, project.id) { mutableStateOf(false) }
    var refused by remember(core, project.id) { mutableStateOf<String?>(null) }

    val home = project.chiefHome
    val awaySince = home?.awaySince
    val fullAccess = (hub.device(core)?.access ?: DeviceAccess.FULL) == DeviceAccess.FULL
    val working = shown?.turn?.state == TurnPhase.WORKING && shown.turn.seen != true
    val subtitle = resolveChiefSubtitle(refused, home, nowMs)

    fun requestChief(takeOver: Boolean) {
        if (opening) return
        val connection = hub.live(core).connection
        if (connection == null) {
            haptics.errorReject()
            refused = CHIEF_OFFLINE_MSG
            return
        }
        opening = true
        refused = null
        scope.launch {
            val result = invokeChiefCall(connection, project.id, takeOver)
            opening = false
            result.onSuccess { opened -> onOpenChat(core, opened.agentId) }
                .onFailure { error ->
                    haptics.errorReject()
                    refused = problemOf(error)
                }
        }
    }

    val shape = RoundedCornerShape(SikemuxRadius.rowPress)
    Row(verticalAlignment = Alignment.CenterVertically, modifier = modifier.fillMaxWidth()) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .weight(1f)
                    .defaultMinSize(minHeight = if (subtitle == null) 38.dp else 48.dp)
                    .clip(shape)
                    .background(if (pressed) palette.active else Color.Transparent)
                    .combinedClickable(
                        interactionSource = interaction,
                        indication = null,
                        onClick = {
                            haptics.tabSwitch()
                            dispatchChiefOpen(
                                core = core,
                                shown = shown,
                                home = home,
                                hub = hub,
                                onOpenChat = onOpenChat,
                                onRequestOpen = { requestChief(takeOver = false) },
                                onRefused = { msg ->
                                    haptics.errorReject()
                                    refused = msg
                                },
                            )
                        },
                    )
                    .padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1h),
        ) {
            Box(contentAlignment = Alignment.Center, modifier = Modifier.size(20.dp)) {
                AgentFaceMark(provider = shown?.cli ?: "claude", chief = true, size = 20.dp)
            }
            ChiefLabelColumn(
                working = working,
                subtitle = subtitle,
                isError = refused != null,
                modifier = Modifier.weight(1f),
            )
            ChiefRowEnd(
                project = project,
                shown = shown,
                mixed = mixed,
                nowMs = nowMs,
                hostTag = hostTag,
                opening = opening,
                canTakeOver = awaySince != null && fullAccess,
                teamNeedsYou = teamNeedsYou,
                onTakeOver = {
                    haptics.askApprove()
                    requestChief(takeOver = true)
                },
            )
        }
        if (foldCount != null && foldCount > 0 && onToggleFold != null) {
            Box(modifier = Modifier.padding(end = SikemuxSpace.s2)) {
                TreeFoldButton(count = foldCount, open = foldOpen, onToggle = onToggleFold)
            }
        }
    }
}

private fun resolveChiefSubtitle(
    refused: String?,
    home: com.nodelike.sikemux.core.ChiefHome?,
    nowMs: Long,
): String? {
    if (refused != null) return refused
    if (home == null) return null
    val away = home.awaySince
    return if (away == null) {
        home.hostName
    } else {
        "Out of reach since ${formatClockShort(away, nowMs)}"
    }
}

private suspend fun invokeChiefCall(
    connection: uniffi.sikemux_mobile.ConnectionInterface,
    projectId: String,
    takeOver: Boolean,
) = runCatching {
    val spec = if (takeOver) PhoneCall.TakeOverChief else PhoneCall.OpenChief
    HostCalls.invoke(connection, spec, OpenChiefParams(project = projectId))
}

private fun dispatchChiefOpen(
    core: String,
    shown: AgentShown?,
    home: com.nodelike.sikemux.core.ChiefHome?,
    hub: Hub,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onRequestOpen: () -> Unit,
    onRefused: (String) -> Unit,
) {
    when {
        shown != null -> onOpenChat(core, shown.agentId)
        home != null && hub.device(home.host) != null -> onOpenChat(home.host, home.agentId)
        home != null -> {
            val hostLabel = home.hostName
            onRefused("$CHIEF_HANDLE lives on $hostLabel. Pair this phone with $hostLabel to open its chat.")
        }
        else -> onRequestOpen()
    }
}

@Composable
private fun ChiefLabelColumn(
    working: Boolean,
    subtitle: String?,
    isError: Boolean,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(verticalArrangement = Arrangement.spacedBy(1.dp), modifier = modifier) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            if (working) {
                ShimmerText(
                    text = CHIEF_HANDLE,
                    style = typography.rowCompact,
                    baseColor = palette.inkDim,
                    highlightColor = palette.ink,
                )
            } else {
                Text(
                    text = CHIEF_HANDLE,
                    style = typography.rowCompact,
                    color = palette.ink,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Text(
                text = "  $CHIEF_ROLE",
                style = typography.ui(13.5f),
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (subtitle != null) {
            Text(
                text = subtitle,
                style = typography.ui(12f),
                color = if (isError) palette.danger else palette.tertiary,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun ChiefRowEnd(
    project: ProjectInfo,
    shown: AgentShown?,
    mixed: Boolean,
    nowMs: Long,
    hostTag: String?,
    opening: Boolean,
    canTakeOver: Boolean,
    teamNeedsYou: Boolean,
    onTakeOver: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (mixed) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(4.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.widthIn(max = 110.dp),
            ) {
                BrandMark(vector = PhoneIcons.Folder, size = 11.dp, tint = palette.live)
                Text(
                    text = project.name,
                    style = typography.ui(12f),
                    color = palette.tertiary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        if (hostTag != null) {
            HostTag(name = hostTag)
        }
        when {
            opening -> WorkingSquares()
            canTakeOver -> {
                val chipShape = RoundedCornerShape(8.dp)
                Box(
                    contentAlignment = Alignment.Center,
                    modifier =
                        Modifier
                            .defaultMinSize(minHeight = 28.dp)
                            .clip(chipShape)
                            .border(1.dp, palette.borderStrong, chipShape)
                            .clickable(role = Role.Button, onClick = onTakeOver)
                            .padding(horizontal = 10.dp),
                ) {
                    Text(
                        text = "Take over here",
                        style = typography.ui(12.5f, FontWeight.Medium),
                        color = palette.ink,
                        maxLines = 1,
                    )
                }
            }
            else -> {
                if (teamNeedsYou && shown?.turn?.state != TurnPhase.NEEDS_YOU) {
                    NeedsYouDot()
                }
                if (shown != null) {
                    TurnMark(turn = shown.turn, nowMs = nowMs)
                }
            }
        }
    }
}
