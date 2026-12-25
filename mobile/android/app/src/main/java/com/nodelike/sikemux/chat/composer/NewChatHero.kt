package com.nodelike.sikemux.chat.composer

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.AccountMove
import com.nodelike.sikemux.core.AgentNeed
import com.nodelike.sikemux.core.LauncherInfo
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.need
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMark
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun NewChatHero(
    project: ProjectInfo?,
    hostName: String,
    hostIcon: ImageVector,
    hostOnline: Boolean,
    hostConnecting: Boolean,
    locked: Boolean,
    noAgents: Boolean,
    problem: String?,
    blocked: String?,
    smartPick: AccountMove?,
    launcher: LauncherInfo?,
    otherAgents: Boolean,
    smartPickRow: @Composable (AccountMove, String) -> Unit,
    onPickHost: (() -> Unit)?,
    onPickProject: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val reducedMotion = SikemuxTheme.reducedMotion
    val focusManager = LocalFocusManager.current
    val imeOpen = WindowInsets.isImeVisible
    val spacing by animateDpAsState(
        targetValue = if (imeOpen) 10.dp else 16.dp,
        animationSpec = tween(if (reducedMotion) 0 else 180),
        label = "heroGap",
    )

    Column(
        verticalArrangement = Arrangement.spacedBy(spacing, Alignment.CenterVertically),
        horizontalAlignment = Alignment.CenterHorizontally,
        modifier =
            modifier
                .fillMaxWidth()
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    onClick = { focusManager.clearFocus() },
                )
                .padding(start = 20.dp, end = 20.dp, bottom = 12.dp),
    ) {
        if (reducedMotion) {
            if (!imeOpen) {
                SikemuxMark(size = 72.dp, tint = palette.accent)
            }
        } else {
            AnimatedVisibility(
                visible = !imeOpen,
                enter = fadeIn(tween(180)) + expandVertically(tween(180)),
                exit = fadeOut(tween(140)) + shrinkVertically(tween(140)),
            ) {
                SikemuxMark(size = 72.dp, tint = palette.accent)
            }
        }

        NewChatGreeting(project = project, hostName = hostName, noAgents = noAgents, compact = imeOpen)

        if (project != null || onPickHost != null || hostName.isNotBlank()) {
            NewChatTargetPill(
                hostName = hostName,
                hostIcon = hostIcon,
                hostOnline = hostOnline,
                hostConnecting = hostConnecting,
                project = project,
                locked = locked,
                onPickHost = onPickHost,
                onPickProject = onPickProject,
            )
        }

        problem?.let {
            Text(
                text = it,
                style = typography.ui(13.5f),
                color = palette.danger,
                textAlign = TextAlign.Center,
            )
        }
        val need = launcher?.need
        when {
            blocked != null ->
                Text(
                    text = blocked,
                    style = typography.meta,
                    color = palette.tertiary,
                    textAlign = TextAlign.Center,
                )
            smartPick != null && launcher != null -> smartPickRow(smartPick, launcher.provider)
            need != null ->
                AgentNeedNote(
                    need = need,
                    title = need.title(launcher.label, hostName),
                    hint = if (otherAgents) "Or pick another agent below." else null,
                )
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun NewChatGreeting(
    project: ProjectInfo?,
    hostName: String,
    noAgents: Boolean,
    compact: Boolean,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val proseSize = if (compact) 14.5f else 17.5f
    val monoSize = if (compact) 13.5f else 15.5f
    val iconSize = if (compact) 13.dp else 15.dp
    val proseStyle = typography.ui(proseSize, FontWeight.Medium).copy(letterSpacing = (-0.35).sp)

    when {
        noAgents ->
            AgentNeedNote(
                need = AgentNeed.Install,
                title = "Install an agent on $hostName",
                hint = "Then start a chat with it here.",
            )
        project != null ->
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(5.dp, Alignment.CenterHorizontally),
                verticalArrangement = Arrangement.spacedBy(2.dp),
                itemVerticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(
                    text = "What are we making in",
                    style = proseStyle,
                    color = palette.ink,
                    maxLines = 1,
                )
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    BrandMark(PhoneIcons.Folder, size = iconSize, tint = palette.live)
                    Text(
                        text = project.name,
                        style = typography.mono(monoSize),
                        color = palette.ink,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    Text(
                        text = "?",
                        style = proseStyle,
                        color = palette.ink,
                        maxLines = 1,
                    )
                }
            }
        else ->
            Text(
                text = "What are we making?",
                style = proseStyle,
                color = palette.ink,
                textAlign = TextAlign.Center,
            )
    }
}

@Composable
private fun NewChatTargetPill(
    hostName: String,
    hostIcon: ImageVector,
    hostOnline: Boolean,
    hostConnecting: Boolean,
    project: ProjectInfo?,
    locked: Boolean,
    onPickHost: (() -> Unit)?,
    onPickProject: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val hostDot =
        when {
            hostOnline -> palette.live
            hostConnecting -> palette.warn
            else -> palette.danger
        }
    val hostTint = if (hostOnline || hostConnecting || onPickHost != null) palette.host else palette.tertiary
    val hostClick =
        if (onPickHost != null) {
            Modifier
                .clip(CircleShape)
                .clickable(
                    enabled = !locked,
                    role = Role.Button,
                    onClick = {
                        haptics.select()
                        onPickHost()
                    },
                )
                .semantics { contentDescription = "Host, $hostName" }
        } else {
            Modifier
        }

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(2.dp),
        modifier =
            Modifier
                .clip(CircleShape)
                .background(palette.composer)
                .border(1.dp, palette.border, CircleShape)
                .padding(horizontal = 4.dp, vertical = 2.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(5.dp),
            modifier =
                Modifier
                    .weight(1f, fill = false)
                    .heightIn(min = 30.dp)
                    .then(hostClick)
                    .padding(horizontal = 9.dp, vertical = 5.dp),
        ) {
            BrandMark(hostIcon, size = 12.dp, tint = hostTint)
            Box(Modifier.size(6.dp).clip(CircleShape).background(hostDot))
            Text(
                text = hostName,
                style = typography.ui(12f, FontWeight.Medium),
                color = if (project == null || onPickHost != null) palette.ink else palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
            if (onPickHost != null) {
                BrandMark(PhoneIcons.Chevron, size = 10.dp, tint = palette.inkFaint, modifier = Modifier.rotate(90f))
            }
        }

        if (project != null) {
            Box(Modifier.width(1.dp).height(13.dp).background(palette.borderStrong))
            val branch = project.git?.branch?.takeIf { it.isNotBlank() }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(5.dp),
                modifier =
                    Modifier
                        .weight(1f, fill = false)
                        .heightIn(min = 30.dp)
                        .clip(CircleShape)
                        .clickable(
                            enabled = !locked,
                            role = Role.Button,
                            onClick = {
                                haptics.select()
                                onPickProject()
                            },
                        )
                        .semantics {
                            contentDescription =
                                if (branch != null) {
                                    "Project, ${project.name}, branch $branch"
                                } else {
                                    "Project, ${project.name}"
                                }
                        }
                        .padding(horizontal = 9.dp, vertical = 5.dp),
            ) {
                BrandMark(PhoneIcons.Folder, size = 12.dp, tint = palette.live)
                Text(
                    text = project.name,
                    style = typography.ui(12f, FontWeight.Medium),
                    color = palette.ink,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false),
                )
                if (branch != null) {
                    Text(text = "·", style = typography.ui(10.5f), color = palette.inkFaint)
                    Text(
                        text = branch,
                        style = typography.mono(10.5f),
                        color = palette.tertiary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                }
                BrandMark(PhoneIcons.Chevron, size = 10.dp, tint = palette.inkFaint, modifier = Modifier.rotate(90f))
            }
        }
    }
}
