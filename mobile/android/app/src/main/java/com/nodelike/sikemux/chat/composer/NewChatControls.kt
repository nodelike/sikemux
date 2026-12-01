package com.nodelike.sikemux.chat.composer

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.LauncherInfo
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SheetLabel
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxSwitch
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

private const val TALL_AFTER = 6

// The account's own name, without the agent's name the launcher's label leads with.
fun accountName(
    launcher: LauncherInfo,
    agentLabel: String,
): String = launcher.label.removePrefix("$agentLabel · ")

// Which of the agent's accounts a new chat starts on.
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun NewChatAccountSheet(
    accounts: List<LauncherInfo>,
    chosen: LauncherInfo,
    agentLabel: String,
    mark: @Composable (provider: String, size: Dp) -> Unit,
    onChoose: (LauncherInfo) -> Unit,
    onDismiss: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    SikemuxSheet(
        onDismissRequest = onDismiss,
        header = {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
                modifier = Modifier.padding(horizontal = SikemuxSpace.s1),
            ) {
                mark(chosen.provider, 20.dp)
                Text(agentLabel, style = typography.heading, color = palette.ink)
            }
            SheetLabel("Account")
        },
    ) {
        Box(Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) {
            Choices(accounts.map { it.id }, chosen.id, { id -> accounts.first { it.id == id }.let(onChoose) }) {
                    id,
                    on,
                ->
                val launcher = accounts.first { it.id == id }
                mark(launcher.provider, 18.dp)
                Text(
                    accountName(launcher, agentLabel),
                    style = typography.row,
                    color = if (on) palette.ink else palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
            }
        }
    }
}

// Which of the host's open projects a new chat starts in.
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun NewChatProjectSheet(
    projects: List<ProjectInfo>,
    chosen: String?,
    onChoose: (ProjectInfo) -> Unit,
    onDismiss: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val tall = projects.size > TALL_AFTER
    SikemuxSheet(
        onDismissRequest = onDismiss,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = !tall),
        header = { SheetLabel("Project") },
    ) {
        Box(Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) {
            Choices(projects.map { it.id }, chosen, { id -> projects.first { it.id == id }.let(onChoose) }) { id, on ->
                val project = projects.first { it.id == id }
                BrandMark(PhoneIcons.Folder, size = 16.dp, tint = palette.live)
                Column(Modifier.weight(1f)) {
                    Text(
                        project.name,
                        style = typography.row,
                        color = if (on) palette.ink else palette.secondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        project.path,
                        style = typography.meta,
                        color = palette.tertiary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

@Composable
private fun Choices(
    ids: List<String>,
    chosen: String?,
    onChoose: (String) -> Unit,
    row: @Composable RowScope.(id: String, on: Boolean) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val shape = RoundedCornerShape(SikemuxRadius.card)
    Column(
        Modifier
            .fillMaxWidth()
            .clip(shape)
            .background(palette.raised)
            .border(1.dp, palette.border, shape),
    ) {
        ids.forEachIndexed { index, id ->
            val on = id == chosen
            if (index > 0) Box(Modifier.fillMaxWidth().height(1.dp).background(palette.border))
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .heightIn(min = 52.dp)
                        .background(if (on) palette.active else Color.Transparent)
                        .clickable(role = Role.Button) {
                            haptics.select()
                            onChoose(id)
                        }
                        .padding(horizontal = SikemuxSpace.s3h),
            ) {
                row(id, on)
                if (on) BrandMark(PhoneIcons.Check, size = 17.dp, tint = palette.ink)
            }
        }
    }
}

@Composable
internal fun NewChatStartButton(
    sendable: Boolean,
    starting: Boolean,
    stashable: Boolean,
    onStart: () -> Unit,
    onHold: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val shown by animateFloatAsState(if (sendable) 1f else 0.28f, label = "start")
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(34.dp)
                .alpha(shown)
                .clip(CircleShape)
                .background(palette.ink)
                .combinedClickable(
                    enabled = sendable || stashable,
                    role = Role.Button,
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    onLongClick = {
                        if (stashable) {
                            haptics.longPressMenu()
                            onHold()
                        }
                    },
                    onClick = onStart,
                )
                .semantics { contentDescription = "Start" },
    ) {
        if (starting) {
            CircularProgressIndicator(color = palette.ground, strokeWidth = 2.dp, modifier = Modifier.size(16.dp))
        } else {
            BrandMark(PhoneIcons.ArrowUp, size = 16.dp, tint = palette.ground)
        }
    }
}

// Where the chat will run, as on the Mac's new chat: the host, then the project to pick, and the worktree switch.
@Composable
internal fun NewChatPlace(
    state: NewChatState,
    hostName: String,
    hostIcon: ImageVector,
    project: ProjectInfo?,
    onHost: (() -> Unit)?,
    onProject: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val hostTapModifier =
        if (onHost != null) {
            Modifier
                .heightIn(min = 32.dp)
                .combinedClickable(
                    enabled = state.started == null,
                    role = Role.Button,
                    onClick = {
                        haptics.select()
                        onHost()
                    },
                )
                .semantics { contentDescription = "Host, $hostName" }
        } else {
            Modifier
        }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
        modifier = Modifier.fillMaxWidth().padding(start = 18.dp, end = 18.dp, top = SikemuxSpace.s1, bottom = 6.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
            modifier = Modifier.weight(1f, fill = false).then(hostTapModifier).padding(horizontal = SikemuxSpace.s1),
        ) {
            BrandMark(hostIcon, size = 12.dp, tint = if (onHost != null) palette.host else palette.tertiary)
            Text(
                hostName,
                style = if (onHost != null) typography.ui(12f, FontWeight.Medium) else typography.ui(12f),
                color = if (onHost != null) palette.ink else palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (onHost != null) {
                BrandMark(PhoneIcons.Chevron, size = 10.dp, tint = palette.inkFaint, modifier = Modifier.rotate(90f))
            }
        }
        if (project != null) {
            Text("/", style = typography.ui(13f), color = palette.borderStrong)
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
                modifier =
                    Modifier
                        .heightIn(min = 32.dp)
                        .combinedClickable(
                            enabled = state.started == null,
                            role = Role.Button,
                            onClick = {
                                haptics.select()
                                onProject()
                            },
                        )
                        .semantics { contentDescription = "Project, ${project.name}" }
                        .padding(horizontal = SikemuxSpace.s1),
            ) {
                BrandMark(PhoneIcons.Folder, size = 12.dp, tint = palette.live)
                Text(
                    project.name,
                    style = typography.ui(12f, FontWeight.Medium),
                    color = palette.ink,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                BrandMark(PhoneIcons.Chevron, size = 10.dp, tint = palette.inkFaint, modifier = Modifier.rotate(90f))
            }
        }
        Spacer(Modifier.weight(1f))
        if (project?.git != null) {
            Text("Worktree", style = typography.ui(12f), color = palette.tertiary)
            SikemuxSwitch(
                checked = state.worktree(project) || state.inWorktree,
                onCheckedChange = {
                    haptics.select()
                    state.flipWorktree(project)
                },
                enabled = !state.starting && !state.inWorktree,
            )
        }
    }
}
