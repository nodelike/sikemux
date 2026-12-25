package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AccountMove
import com.nodelike.sikemux.core.HostLive
import com.nodelike.sikemux.core.HostSnapshot
import com.nodelike.sikemux.core.LauncherInfo
import com.nodelike.sikemux.core.PermissionMode
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.RoutesParams
import com.nodelike.sikemux.core.SmartPickParams
import com.nodelike.sikemux.core.Workspace
import com.nodelike.sikemux.core.call
import com.nodelike.sikemux.core.need
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch

private const val KEEP_AFTER_MS = 400L
internal const val NEW_CHAT_PLACEHOLDER = "Ask about this project, / for commands, \$ for skills"

// The parts of a new chat drawn the same as in a chat, which the chat screen's composer and transcript own.
@Stable
class NewChatParts(
    val mark: @Composable (provider: String, size: Dp) -> Unit,
    val input: @Composable (state: NewChatState, placeholder: String, enabled: Boolean) -> Unit,
    val attachments: @Composable (state: NewChatState) -> Unit,
    val yolo: @Composable (
        mode: PermissionMode,
        provider: String,
        locked: Boolean,
        onChange: (PermissionMode) -> Unit,
    ) -> Unit,
    val modelChip: @Composable (
        provider: String,
        model: String?,
        effort: String?,
        enabled: Boolean,
        onClick: () -> Unit,
    ) -> Unit,
    val modelSheet: @Composable (state: NewChatState, launcher: LauncherInfo, onDismiss: () -> Unit) -> Unit,
    val sending: @Composable (sending: NewChatSending, provider: String, step: String?) -> Unit,
    val smartPick: @Composable (move: AccountMove, provider: String) -> Unit,
)

private enum class NewChatSheet { Model, Account, Project }

@Composable
fun rememberNewChatState(
    live: HostLive,
    drafts: DraftStore,
    projectId: String? = null,
): NewChatState {
    val scope = rememberCoroutineScope()
    return remember(live.core) {
        NewChatState(live.core, scope, drafts) { live.connection }.apply {
            this.projectId = projectId
            restore()
        }
    }
}

// A new chat: the agent and project it starts with, and its first message.
@Composable
fun NewChatScreen(
    live: HostLive,
    hostName: String,
    state: NewChatState,
    parts: NewChatParts,
    onSessionCreated: (hostId: String, sessionId: String, first: NewChatStarted) -> Unit,
    onAttach: () -> Unit,
    onStashPrompt: (NewChatKept) -> Unit,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    hostIcon: ImageVector = PhoneIcons.Laptop,
    hostOnline: Boolean = true,
    hostConnecting: Boolean = false,
    onPickHost: (() -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    val snapshot by live.state.collectAsState()
    val workspace = snapshot.view?.workspace
    val launcher = state.launcher(workspace)
    val project = state.project(workspace)
    val accounts = state.accounts(workspace, launcher)
    val agentLabel = launcher?.let { l -> snapshot.catalog.firstOrNull { it.type == l.provider }?.label ?: l.provider }
    var sheet by rememberSaveable { mutableStateOf<NewChatSheet?>(null) }
    val blocked = blockedBy(snapshot, project)
    val written by remember(state) { derivedStateOf { state.written } }
    val sendable = written && launcher != null && project != null && snapshot.isOpen && !state.starting

    NewChatEffects(live, state, launcher, project, snapshot.isOpen)

    fun start() {
        if (!sendable) return
        haptics.sendMessage()
        scope.launch {
            val made = state.start(launcher, project)
            if (made != null) {
                onSessionCreated(live.core, made.agentId, made)
            } else if (state.problem != null) {
                haptics.errorReject()
            }
        }
    }

    Column(
        modifier
            .fillMaxSize()
            .background(palette.ground)
            .statusBarsPadding()
            .navigationBarsPadding()
            .imePadding(),
    ) {
        NewChatHeader(state, launcher, accounts.size > 1, parts, onBack) { sheet = NewChatSheet.Account }
        NewChatBody(
            state = state,
            workspace = workspace,
            launcher = launcher,
            project = project,
            hostName = hostName,
            hostIcon = hostIcon,
            hostOnline = hostOnline,
            hostConnecting = hostConnecting,
            blocked = blocked,
            parts = parts,
            onPickHost = onPickHost,
            onPickProject = { sheet = NewChatSheet.Project },
            modifier = Modifier.weight(1f),
        )
        NewChatBox(state, launcher, sendable, parts, onAttach, { sheet = NewChatSheet.Model }, ::start) {
            if (state.stashable) onStashPrompt(state.takeForStash())
        }
        NewChatFooter(project = project, state = state)
    }

    NewChatSheets(sheet, state, workspace, launcher, project, accounts, agentLabel.orEmpty(), parts) { sheet = null }
}

@Composable
private fun NewChatBody(
    state: NewChatState,
    workspace: Workspace?,
    launcher: LauncherInfo?,
    project: ProjectInfo?,
    hostName: String,
    hostIcon: ImageVector,
    hostOnline: Boolean,
    hostConnecting: Boolean,
    blocked: String?,
    parts: NewChatParts,
    onPickHost: (() -> Unit)?,
    onPickProject: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val sending = state.sending
    if (sending != null && launcher != null) {
        Column(
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3, Alignment.Bottom),
            modifier = modifier.fillMaxWidth().padding(start = 18.dp, end = 18.dp, bottom = 28.dp),
        ) {
            parts.sending(sending, launcher.provider, state.step ?: "Starting")
        }
    } else {
        NewChatHero(
            project = project,
            hostName = hostName,
            hostIcon = hostIcon,
            hostOnline = hostOnline,
            hostConnecting = hostConnecting,
            locked = state.started != null,
            noAgents = workspace != null && workspace.launchers.isEmpty(),
            problem = state.problem,
            blocked = blocked,
            smartPick = state.smartPick,
            launcher = launcher,
            otherAgents = workspace?.launchers.orEmpty().any { it.provider != launcher?.provider && it.need == null },
            smartPickRow = parts.smartPick,
            onPickHost = onPickHost,
            onPickProject = onPickProject,
            modifier = modifier,
        )
    }
}

@Composable
private fun NewChatFooter(
    project: ProjectInfo?,
    state: NewChatState,
) {
    val git = project?.git
    if (project != null && git != null) {
        NewChatWorktreeFooter(
            branch = git.branch,
            checked = state.worktree(project) || state.inWorktree,
            enabled = !state.starting && !state.inWorktree,
            onToggle = { state.flipWorktree(project) },
        )
    } else {
        Spacer(Modifier.size(8.dp))
    }
}

private fun blockedBy(
    snapshot: HostSnapshot,
    project: ProjectInfo?,
): String? {
    val workspace = snapshot.view?.workspace
    return when {
        !snapshot.isOpen && snapshot.view != null -> "Reconnecting to the host…"
        !snapshot.isOpen -> "Not connected to the host yet."
        workspace != null && project == null -> "No open projects on the host."
        else -> null
    }
}

@Composable
private fun NewChatEffects(
    live: HostLive,
    state: NewChatState,
    launcher: LauncherInfo?,
    project: ProjectInfo?,
    isOpen: Boolean,
) {
    LaunchedEffect(launcher?.id, project?.id, isOpen) {
        state.smartPick = null
        val open = live.connection ?: return@LaunchedEffect
        if (launcher == null || project == null || !isOpen) return@LaunchedEffect
        state.smartPick = quietly { open.call(PhoneCall.SmartPick, SmartPickParams(launcher.id, project.id)) }
    }
    LaunchedEffect(launcher?.provider, project?.id, isOpen) {
        state.routes = emptyList()
        val open = live.connection ?: return@LaunchedEffect
        if (launcher == null || project == null || !isOpen) return@LaunchedEffect
        state.routes =
            quietly {
                open.call(PhoneCall.ModelRoutes, RoutesParams(launcher.provider, project = project.id))
            }.orEmpty()
    }
    LaunchedEffect(state) {
        snapshotFlow { Triple(state.draft.text, state.attachments.map { it.id }, state.chips.map { it.uri }) }
            .collectLatest {
                delay(KEEP_AFTER_MS)
                state.keepAsync()
            }
    }
    DisposableEffect(state) { onDispose { state.keep() } }
}

@Composable
private fun NewChatHeader(
    state: NewChatState,
    launcher: LauncherInfo?,
    manyAccounts: Boolean,
    parts: NewChatParts,
    onBack: () -> Unit,
    onAccount: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s1),
    ) {
        IconActionButton(onClick = onBack, contentDescription = "Back") { BrandMark(PhoneIcons.Back, size = 20.dp) }
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2, Alignment.CenterHorizontally),
            modifier = Modifier.weight(1f),
        ) {
            launcher?.let { parts.mark(it.provider, 18.dp) }
            Text("New chat", style = typography.heading, color = palette.ink, maxLines = 1)
        }
        if (manyAccounts && state.started == null) {
            IconActionButton(onClick = onAccount, contentDescription = "Chat settings") {
                BrandMark(PhoneIcons.MoreVertical, size = 20.dp)
            }
        } else {
            Spacer(Modifier.size(44.dp))
        }
    }
}

@Composable
private fun NewChatSheets(
    sheet: NewChatSheet?,
    state: NewChatState,
    workspace: Workspace?,
    launcher: LauncherInfo?,
    project: ProjectInfo?,
    accounts: List<LauncherInfo>,
    agentLabel: String,
    parts: NewChatParts,
    onDismiss: () -> Unit,
) {
    when (sheet) {
        NewChatSheet.Model -> launcher?.let { parts.modelSheet(state, it, onDismiss) }
        NewChatSheet.Account ->
            launcher?.let {
                NewChatAccountSheet(accounts, it, agentLabel, parts.mark, { picked ->
                    state.pickAccount(picked)
                    onDismiss()
                }, onDismiss)
            }
        NewChatSheet.Project ->
            NewChatProjectSheet(workspace?.projects.orEmpty(), project?.id, {
                state.projectId = it.id
                onDismiss()
            }, onDismiss)
        null -> Unit
    }
}

private suspend fun <T> quietly(read: suspend () -> T): T? =
    try {
        read()
    } catch (cancelled: CancellationException) {
        throw cancelled
    } catch (_: Exception) {
        null
    }
